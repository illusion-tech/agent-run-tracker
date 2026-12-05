//! Codex JSONL 格式识别与 CLI 适配。Desktop 会话由单独的适配器处理。
//!
//! 关键边界处理：
//! - Codex JSONL 事件无原生全局唯一事件 ID，`item.id`（如 `item_0`）在同一进程内被
//!   `item.started` / `item.completed` 复用且重启进程后重新从 `item_0` 编号；
//!   因此以 `(source, producer_instance_id, byte_offset)` 固化 `ingest_event_id`，
//!   与实体 `native_item_id` 严格分离。
//! - `turn.completed` 上报的是会话累计快照（`metric_mode = CumulativeSnapshot`），
//!   必须携带完整 `CounterStreamKey` 交给归并器按独立计数流求差，且不被当作单次模型请求计入请求数。
//! - 仅将真实工具事件（如 `command_execution` / `mcp_tool_call` / `file_change` / `web_search`）
//!   计为工具调用，跳过 `agent_message`、`reasoning` 等非工具项。
//! - 缺失时间戳绝不填 `0`，且必须降级 `completeness = Partial`（`gap_reason = "missing_timestamp"`）。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::BufRead;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::schema::{
    Completeness, CounterStreamKey, EffortTriple, EventEnvelope, EventPayload, MetricMode,
    MetricScope, NormalizedUsage, Provenance, RunStatus, SCHEMA_VERSION, ToolStatus,
};

pub const SOURCE_NAME: &str = "codex_cli_jsonl";
pub const ADAPTER_VERSION: &str = "codex-jsonl-0.2";

mod desktop;
mod projection;
mod totals;
pub use desktop::SOURCE_NAME as DESKTOP_SOURCE;
pub(crate) use totals::complete_summary_usage;
pub(crate) const DESKTOP_COVERAGE_SUFFIX: &str = ":coverage:";
pub(crate) const DESKTOP_COVERAGE_CONFIRMATION_SUFFIX: &str = ":coverage-confirmed:";
pub(crate) const DESKTOP_METADATA_SUFFIX: &str = ":metadata:";

pub(crate) fn desktop_request_identity(event: &EventEnvelope) -> Option<(u64, i64)> {
    let EventPayload::RequestCompleted {
        request_id,
        provenance,
        ..
    } = &event.payload
    else {
        return None;
    };
    if provenance.source != DESKTOP_SOURCE || provenance.scope != MetricScope::Request {
        return None;
    }
    let base = request_id.strip_prefix(&format!("{}:", event.run_id))?;
    let position = base.strip_prefix(&format!(
        "{DESKTOP_SOURCE}:{}:ord:",
        provenance.producer_instance_id
    ))?;
    let ordinal: u64 = position.parse().ok()?;
    if ordinal.to_string() != position {
        return None;
    }
    if base == event.ingest_event_id {
        return Some((ordinal, 0));
    }
    let revision_text = event
        .ingest_event_id
        .strip_prefix(base)?
        .strip_prefix(DESKTOP_METADATA_SUFFIX)?;
    let revision: i64 = revision_text.parse().ok()?;
    (u64::try_from(revision).ok()? > ordinal && revision.to_string() == revision_text)
        .then_some((ordinal, revision))
}

pub(crate) fn desktop_request_with_metadata(
    previous: &EventEnvelope,
    current: &EventEnvelope,
) -> Option<EventEnvelope> {
    let mut revised = previous.clone();
    let (
        EventPayload::RequestCompleted {
            model_id,
            raw_model_id,
            effort,
            provenance,
            ..
        },
        EventPayload::RequestCompleted {
            model_id: current_model,
            raw_model_id: current_raw,
            effort: current_effort,
            provenance: current_provenance,
            ..
        },
    ) = (&mut revised.payload, &current.payload)
    else {
        return None;
    };
    model_id.clone_from(current_model);
    raw_model_id.clone_from(current_raw);
    effort.clone_from(current_effort);
    provenance
        .gap_reason
        .clone_from(&current_provenance.gap_reason);
    revised.ingest_event_id.clone_from(&current.ingest_event_id);
    Some(revised)
}

pub(crate) fn validate_desktop_usage_history(events: &[EventEnvelope]) -> Result<(), String> {
    projection::validate_history(events)
}

/// Inclusive Desktop positions. A tool belongs to the position of its call.
#[derive(Debug, Default)]
pub struct DesktopFilter {
    pub from_ordinal: Option<u64>,
    pub to_ordinal: Option<u64>,
    pub finalize: bool,
}

impl DesktopFilter {
    fn after_range(&self, ordinal: u64) -> bool {
        self.to_ordinal.is_some_and(|max| ordinal > max)
    }

    fn includes(&self, ordinal: u64) -> bool {
        !self.after_range(ordinal) && ordinal >= self.from_ordinal.unwrap_or(0)
    }
}

/// Non-sensitive diagnostics shared by preview and import.
#[derive(Debug, Default, Serialize)]
pub struct Diagnostics {
    pub source: Option<&'static str>,
    pub first_ordinal: Option<u64>,
    pub last_ordinal: Option<u64>,
    pub pending_tools: usize,
    pub incomplete_tail: bool,
    pub usage_summaries: usize,
    pub gap_reasons: BTreeSet<String>,
    #[serde(skip)]
    snapshot_audit: Option<totals::SnapshotAudit>,
    #[serde(skip)]
    desktop_totals: Option<totals::Totals>,
    #[serde(skip)]
    desktop_tool_ordinals: BTreeSet<u64>,
    #[serde(skip)]
    desktop_requests: BTreeMap<u64, EventEnvelope>,
}

impl Diagnostics {
    /// Check usage already published for the same private source before appending.
    /// Only the current Run and producer can replay an already published event.
    ///
    /// # Errors
    /// A conflict that requires retracting published usage cannot be fixed by
    /// appending another usage event.
    pub fn check_existing_usage(
        &self,
        source_producers: &BTreeSet<String>,
        replay_producer: Option<&str>,
        existing: &str,
    ) -> Result<(), String> {
        let Some(audit) = &self.snapshot_audit else {
            return Ok(());
        };
        let events = projection::read_run(existing)?;
        let revised_producers: BTreeSet<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::DesktopUsage { provenance, .. }
                    if provenance.source == DESKTOP_SOURCE =>
                {
                    Some(provenance.producer_instance_id.as_str())
                }
                _ => None,
            })
            .collect();
        for event in &events {
            let EventPayload::RequestCompleted {
                usage, provenance, ..
            } = &event.payload
            else {
                continue;
            };
            let producer = &provenance.producer_instance_id;
            if provenance.source != DESKTOP_SOURCE
                || !source_producers.contains(producer)
                || provenance.scope == MetricScope::RunSelf
                    && revised_producers.contains(producer.as_str())
            {
                continue;
            }
            let ordinal = if provenance.scope == MetricScope::Request {
                desktop_request_identity(event).map(|(ordinal, _)| ordinal)
            } else {
                event
                    .ingest_event_id
                    .strip_prefix(&format!("{DESKTOP_SOURCE}:{producer}:ord:"))
                    .and_then(|n| n.parse().ok())
            };
            if let Some(ordinal) = ordinal
                && audit.conflicts(
                    ordinal,
                    usage,
                    provenance.scope,
                    replay_producer == Some(producer.as_str()),
                )
            {
                return Err(format!(
                    "Codex Desktop 序号 {ordinal} 的已保存用量与当前导入重叠 (ambiguous_usage_overlap)"
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Deserialize)]
struct CodexLine {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    timestamp_ms: Option<i64>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    usage: Option<CodexUsage>,
    #[serde(default)]
    item: Option<CodexItem>,
    #[serde(default)]
    missing_initial_baseline: bool,
}

#[derive(Debug, Default, Deserialize)]
struct CodexUsage {
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    #[serde(default, alias = "cache_creation_input_tokens")]
    cache_write_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    reasoning_output_tokens: Option<u64>,
}

impl From<CodexUsage> for NormalizedUsage {
    fn from(u: CodexUsage) -> Self {
        Self {
            input_tokens: u.input_tokens,
            cache_read_input_tokens: u.cached_input_tokens,
            cache_write_input_tokens: u.cache_write_input_tokens,
            output_tokens: u.output_tokens,
            reasoning_output_tokens: u.reasoning_output_tokens,
        }
    }
}

#[derive(Debug, Deserialize)]
struct CodexItem {
    id: String,
    #[serde(rename = "type", default)]
    item_type: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    tool_name: Option<String>,
    #[serde(default)]
    tool_category: Option<String>,
    #[serde(default)]
    status: Option<String>,
}

fn is_real_tool_item(item: &CodexItem) -> bool {
    match item.item_type.as_deref() {
        Some(
            "agent_message" | "reasoning" | "message" | "assistant_message" | "user_message"
            | "thought" | "plan" | "error",
        ) => false,
        Some(
            "command_execution" | "mcp_tool_call" | "file_change" | "web_search" | "tool_call"
            | "function_call",
        ) => true,
        _ => item.tool_name.is_some() || item.name.is_some(),
    }
}

/// 识别并解析一份完整的 Codex CLI 或 Desktop JSONL 文本。
///
/// `producer_instance_id` 在采集落盘时固化（同一份日志重复导入时保持一致，
/// 恢复会话的新进程生成新值），避免重启后 `item_0` 冲突。
pub fn parse_codex_jsonl(
    run_id: &str,
    session_id: &str,
    producer_instance_id: &str,
    counter_start_time: &str,
    jsonl_content: &str,
) -> Result<Vec<EventEnvelope>, String> {
    read_codex_jsonl(
        run_id,
        session_id,
        producer_instance_id,
        counter_start_time,
        jsonl_content.as_bytes(),
        &DesktopFilter::default(),
    )
    .map(|(events, _)| events)
}

/// Read one producer's log. Keep the prefix available for context and baselines.
///
/// # Errors
/// Rejects unknown/mixed formats, invalid positions, malformed records and
/// inconsistent usage. Diagnostics never quote source data.
pub fn read_codex_jsonl(
    run_id: &str,
    session_id: &str,
    producer_instance_id: &str,
    counter_start_time: &str,
    reader: impl BufRead,
    filter: &DesktopFilter,
) -> Result<(Vec<EventEnvelope>, Diagnostics), String> {
    read_jsonl(
        run_id,
        session_id,
        producer_instance_id,
        counter_start_time,
        reader,
        filter,
        false,
    )
}

/// Read native records for import. Snapshot usage is projected after the Run
/// lock is held and the previously admitted ranges are known.
///
/// # Errors
/// Rejects malformed, mixed or unsupported source records.
pub fn read_codex_for_import(
    run_id: &str,
    session_id: &str,
    producer_instance_id: &str,
    counter_start_time: &str,
    reader: impl BufRead,
    filter: &DesktopFilter,
) -> Result<(Vec<EventEnvelope>, Diagnostics), String> {
    read_jsonl(
        run_id,
        session_id,
        producer_instance_id,
        counter_start_time,
        reader,
        filter,
        true,
    )
}

fn read_jsonl(
    run_id: &str,
    session_id: &str,
    producer_instance_id: &str,
    counter_start_time: &str,
    mut reader: impl BufRead,
    filter: &DesktopFilter,
    defer_usage: bool,
) -> Result<(Vec<EventEnvelope>, Diagnostics), String> {
    if matches!((filter.from_ordinal, filter.to_ordinal), (Some(from), Some(to)) if from > to) {
        return Err("--from-ordinal 不能大于 --to-ordinal".into());
    }
    let mut diagnostics = Diagnostics::default();
    let mut desktop = desktop::Rollout::new(run_id, producer_instance_id, filter);
    let mut events = Vec::new();
    let mut turn_started_ms: Option<i64> = None;
    let mut item_started_ms: HashMap<String, i64> = HashMap::new();
    let mut turn_seq: u64 = 0;

    let mut byte_offset: u64 = 0;
    let mut lines = 0;
    let mut raw_line = String::new();
    loop {
        raw_line.clear();
        if reader
            .read_line(&mut raw_line)
            .map_err(|_| "无法读取 Codex JSONL")?
            == 0
        {
            break;
        }
        let current_offset = byte_offset;
        byte_offset += super::line_span(&raw_line) as u64;
        let trimmed = raw_line.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            continue;
        }
        lines += 1;
        // A growing log can end partway through the next record. Never ignore
        // a malformed newline-terminated record or echo serde's input values.
        let line: desktop::Line = match serde_json::from_str(trimmed) {
            Ok(line) => line,
            Err(e)
                if e.is_eof()
                    && !raw_line.ends_with('\n')
                    && !filter.finalize
                    && diagnostics.source.is_some() =>
            {
                diagnostics.incomplete_tail = true;
                break;
            }
            Err(_) => return Err(format!("Codex JSONL 偏移 {current_offset} 格式无效")),
        };
        let source = match line.kind.as_deref() {
            Some(
                "thread.started" | "turn.started" | "turn.completed" | "turn.failed"
                | "item.started" | "item.updated" | "item.completed" | "error",
            ) => SOURCE_NAME,
            Some(
                "session_meta" | "turn_context" | "token_usage_record" | "event_msg"
                | "response_item" | "compacted" | "world_state",
            ) => DESKTOP_SOURCE,
            _ => {
                desktop.note_position(&line, lines - 1)?;
                continue;
            }
        };
        if diagnostics
            .source
            .is_some_and(|previous| previous != source)
        {
            return Err("同一日志混用了 Codex CLI 和 Desktop 格式".into());
        }
        diagnostics.source = Some(source);
        if source == DESKTOP_SOURCE {
            desktop.read(line, lines - 1)?;
            continue;
        }
        if filter.from_ordinal.is_some() || filter.to_ordinal.is_some() || filter.finalize {
            return Err("Codex 序号筛选与 --finalize 仅适用于 Desktop 日志".into());
        }
        let parsed: CodexLine = serde_json::from_str(trimmed)
            .map_err(|_| format!("Codex CLI 偏移 {current_offset} 字段无效"))?;
        if parsed.kind.starts_with("item.") && parsed.item.is_none() {
            return Err(format!("Codex CLI 偏移 {current_offset} 缺少 item"));
        }
        let ts = parsed.timestamp_ms;

        match parsed.kind.as_str() {
            "turn.started" => {
                turn_started_ms = ts;
            }
            "turn.completed" => {
                turn_seq += 1;
                let started_at = turn_started_ms.take().or(ts);
                let ended_at = ts;
                let latency_ms = match (started_at, ended_at) {
                    (Some(s), Some(e)) if e >= s => Some(u64::try_from(e - s).unwrap_or(0)),
                    _ => None,
                };
                let raw_model = parsed.model.unwrap_or_else(|| "unknown".to_string());
                let raw_usage_val: Option<Value> = parsed.usage.as_ref().map(|u| {
                    serde_json::json!({
                        "input_tokens": u.input_tokens,
                        "cached_input_tokens": u.cached_input_tokens,
                        "cache_write_input_tokens": u.cache_write_input_tokens,
                        "output_tokens": u.output_tokens,
                        "reasoning_output_tokens": u.reasoning_output_tokens,
                    })
                });
                let usage: NormalizedUsage = parsed.usage.unwrap_or_default().into();
                usage.validate_subset_invariants()?;

                let mut dims = BTreeMap::new();
                dims.insert("model".to_string(), raw_model.clone());
                if let Some(ref eff) = parsed.effort {
                    dims.insert("effort".to_string(), eff.clone());
                }

                let stream_key = CounterStreamKey {
                    source: SOURCE_NAME.to_string(),
                    producer_instance_id: producer_instance_id.to_string(),
                    scope: "session_total".to_string(),
                    owner_id: session_id.to_string(),
                    metric_name: "turn.completed.usage".to_string(),
                    dimensions_canonical: dims,
                    counter_start_time: counter_start_time.to_string(),
                };

                let mut gap_reasons: Vec<&str> = Vec::new();
                if parsed.missing_initial_baseline {
                    gap_reasons.push("missing_initial_baseline");
                }
                if ts.is_none() {
                    gap_reasons.push("missing_timestamp");
                }
                let (completeness, gap_reason) = if gap_reasons.is_empty() {
                    (Completeness::Complete, None)
                } else {
                    (Completeness::Partial, Some(gap_reasons.join(",")))
                };

                events.push(EventEnvelope {
                    schema_version: SCHEMA_VERSION,
                    ingest_event_id: format!(
                        "{SOURCE_NAME}:{producer_instance_id}:off:{current_offset}"
                    ),
                    native_event_id: None,
                    run_id: run_id.to_string(),
                    recorded_at_ms: ts,
                    payload: EventPayload::RequestCompleted {
                        request_id: format!("{run_id}:{producer_instance_id}:turn:{turn_seq}"),
                        native_message_id: None,
                        model_id: raw_model.clone(),
                        raw_model_id: raw_model,
                        effort: EffortTriple {
                            configured_effort: parsed.effort.clone(),
                            requested_effort: parsed.effort,
                            reported_effort: None,
                        },
                        status: RunStatus::Succeeded,
                        started_at_ms: started_at,
                        ended_at_ms: ended_at,
                        request_latency_ms: latency_ms,
                        run_api_duration_ms: None,
                        usage,
                        raw_usage: raw_usage_val,
                        cost_usd: None,
                        cost_basis: None,
                        counter_stream: Some(Box::new(stream_key)),
                        provenance: Provenance {
                            source: SOURCE_NAME.to_string(),
                            producer_instance_id: producer_instance_id.to_string(),
                            metric_mode: MetricMode::CumulativeSnapshot,
                            scope: MetricScope::SessionTotal,
                            completeness,
                            gap_reason,
                            adapter_version: ADAPTER_VERSION.to_string(),
                        },
                    },
                });
            }
            "item.started" => {
                if let Some(item) = parsed.item
                    && is_real_tool_item(&item)
                    && let Some(t) = ts
                {
                    item_started_ms.insert(item.id, t);
                }
            }
            "item.completed" => {
                if let Some(item) = parsed.item {
                    if !is_real_tool_item(&item) {
                        continue;
                    }
                    let started_at = item_started_ms.remove(&item.id).or(ts);
                    let ended_at = ts;
                    let status = match item.status.as_deref() {
                        Some("failed") => ToolStatus::Failed,
                        Some("cancelled") => ToolStatus::Cancelled,
                        Some("timeout") => ToolStatus::TimedOut,
                        _ => ToolStatus::Succeeded,
                    };
                    let (completeness, gap_reason) = if started_at.is_none() || ended_at.is_none() {
                        (Completeness::Partial, Some("missing_timestamp".to_string()))
                    } else {
                        (Completeness::Complete, None)
                    };
                    let tool_name = item
                        .tool_name
                        .or(item.name)
                        .or_else(|| item.item_type.clone())
                        .unwrap_or_else(|| "unknown_tool".to_string());
                    let tool_category = item
                        .tool_category
                        .or(item.item_type)
                        .unwrap_or_else(|| "shell".to_string());
                    events.push(EventEnvelope {
                        schema_version: SCHEMA_VERSION,
                        ingest_event_id: format!(
                            "{SOURCE_NAME}:{producer_instance_id}:off:{current_offset}"
                        ),
                        native_event_id: None,
                        run_id: run_id.to_string(),
                        recorded_at_ms: ts,
                        payload: EventPayload::ToolCallCompleted {
                            tool_call_id: format!(
                                "{run_id}:{producer_instance_id}:{}:{current_offset}",
                                item.id
                            ),
                            native_item_id: Some(item.id),
                            request_id: None,
                            parent_tool_call_id: None,
                            tool_name,
                            tool_category,
                            status,
                            attempt_count: 1,
                            started_at_ms: started_at,
                            ended_at_ms: ended_at,
                            provenance: Provenance {
                                source: SOURCE_NAME.to_string(),
                                producer_instance_id: producer_instance_id.to_string(),
                                metric_mode: MetricMode::Delta,
                                scope: MetricScope::RunSelf,
                                completeness,
                                gap_reason,
                                adapter_version: ADAPTER_VERSION.to_string(),
                            },
                        },
                    });
                }
            }
            _ => {}
        }
    }

    if lines > 0
        && (diagnostics.source.is_none()
            || (diagnostics.source == Some(DESKTOP_SOURCE) && !desktop.recognized()))
    {
        return Err(
            "不支持的 Codex 日志格式 (unsupported_codex_format)，需要 CLI 或 Desktop JSONL".into(),
        );
    }
    if diagnostics.source == Some(DESKTOP_SOURCE) {
        desktop.finish(&mut events, &mut diagnostics, defer_usage)?;
    }
    Ok((events, diagnostics))
}
