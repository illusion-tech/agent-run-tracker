//! Codex JSONL 格式识别与 CLI 适配。Desktop 会话由单独的适配器处理。
//!
//! 关键边界处理：
//! - Codex JSONL 事件无原生全局唯一事件 ID，`item.id`（如 `item_0`）在同一进程内被
//!   `item.started` / `item.completed` 复用且重启进程后重新从 `item_0` 编号；
//!   因此以 `(source, 源锚点, 逻辑记录序号)` 固化 `ingest_event_id`，源锚点取自
//!   `thread.started.thread_id` 或显式 `--source-anchor`，与实体 `native_item_id` 严格分离。
//! - `turn.completed` 上报的是会话累计快照（`metric_mode = CumulativeSnapshot`），
//!   必须携带完整 `CounterStreamKey` 交给归并器按独立计数流求差，且不被当作单次模型请求计入请求数。
//! - 仅将真实工具事件（如 `command_execution` / `mcp_tool_call` / `file_change` / `web_search`）
//!   计为工具调用，跳过 `agent_message`、`reasoning` 等非工具项。
//! - 缺失时间戳绝不填 `0`，且必须降级 `completeness = Partial`（`gap_reason = "missing_timestamp"`）。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::BufRead;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::AnchorResolver;
use crate::identity::{CODEX_CLI, DesktopRecord, ExecutionDigest, PublicAnchor, RecordKey};
use crate::schema::{
    Completeness, CounterStreamKey, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope,
    EventPayload, MetricMode, MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
};

pub const SOURCE_NAME: &str = CODEX_CLI;
pub const ADAPTER_VERSION: &str = "codex-jsonl-0.3";
/// Legacy refusal for a nonempty file that matches neither Codex format.
pub const UNSUPPORTED_FORMAT: &str =
    "不支持的 Codex 日志格式 (unsupported_codex_format)，需要 CLI 或 Desktop JSONL";
pub(crate) const DESKTOP_USAGE_VERSION: &str = "codex-desktop-0.4";

mod desktop;
mod projection;
pub(crate) mod tools;
mod totals;
pub(crate) use desktop::model_label;
pub use desktop::{HistoryHeader, SOURCE_NAME as DESKTOP_SOURCE, breaks_history};
pub use tools::VERSION as DESKTOP_TOOLS_VERSION;
pub(crate) use totals::complete_summary_usage;

/// The ordinal and revision of a Desktop response record, from its decoded
/// identity. The revision is zero for the response's own record.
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
    let key = RecordKey::decode(&event.ingest_event_id).ok()?;
    if *request_id != key.entity(&event.run_id) {
        return None;
    }
    match key {
        RecordKey::CodexDesktop {
            record: DesktopRecord::Position(ordinal),
            ..
        } => Some((ordinal, 0)),
        RecordKey::CodexDesktop {
            record: DesktopRecord::Revision { ordinal, revision },
            ..
        } if revision > ordinal => Some((ordinal, i64::try_from(revision).ok()?)),
        _ => None,
    }
}

/// The native ordinal of a Desktop record of `anchor` at one position.
pub(crate) fn desktop_position(event: &EventEnvelope, anchor: &str) -> Option<u64> {
    match RecordKey::decode(&event.ingest_event_id).ok()? {
        RecordKey::CodexDesktop {
            anchor: own,
            record: DesktopRecord::Position(ordinal),
        } if own.as_str() == anchor => Some(ordinal),
        _ => None,
    }
}

pub(crate) fn desktop_request_with_metadata(
    previous: &EventEnvelope,
    current: &EventEnvelope,
) -> Option<EventEnvelope> {
    let mut revised = previous.clone();
    let (
        EventPayload::RequestCompleted {
            raw_model_id,
            effort,
            provenance,
            ..
        },
        EventPayload::RequestCompleted {
            raw_model_id: current_raw,
            effort: current_effort,
            provenance: current_provenance,
            ..
        },
    ) = (&mut revised.payload, &current.payload)
    else {
        return None;
    };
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

/// Public source anchor that groups records of one upstream source.
pub(crate) fn source_anchor(provenance: &Provenance) -> &str {
    provenance.source_anchor.as_deref().unwrap_or_default()
}

/// Scope supplied by an independently checked launch. Never persisted as raw IDs.
pub struct HostedScope {
    pub scope: PublicAnchor,
    pub log: Option<PublicAnchor>,
}

enum ReadMode<'a> {
    Project,
    Defer,
    Hosted(HostedScope, &'a [(u64, ToolStatus)]),
}

#[derive(Debug, Default)]
pub struct HostedTools {
    pub nonterminal_polls: usize,
    pub facts: Vec<crate::outcomes::Fact>,
    pub attempts: usize,
    pub unknown: usize,
    pub conflicts: usize,
}

/// Keep the marker even after a match. A later import must be able to
/// distinguish a resolved reference from a lost one without raw IDs.
#[derive(Debug)]
struct CompactionMarker {
    ordinal: u64,
    response: PublicAnchor,
    matched: bool,
}

/// Non-sensitive diagnostics shared by preview and import.
#[derive(Debug, Default, Serialize)]
pub struct Diagnostics {
    /// A guarded projection still needs the matching independent delegation.
    #[serde(skip)]
    pub child_history: Option<crate::outcomes::CodexChildHistory>,
    /// Captured before the compatibility label falls back to turn context.
    #[serde(skip)]
    pub sampling: BTreeMap<u64, crate::observations::Selection>,
    /// Selected request ordinal to other native rows that supplied its
    /// merged model or effort. Used only for local source-interval checks.
    #[serde(skip)]
    pub request_dependencies: BTreeMap<u64, BTreeSet<u64>>,
    #[serde(skip)]
    pub preview: super::preview::Evidence,
    pub source: Option<&'static str>,
    pub first_ordinal: Option<u64>,
    pub last_ordinal: Option<u64>,
    pub pending_tools: usize,
    /// Counts of selected direct Desktop initiations, partitioned by evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_tools: Option<tools::Counts>,
    /// Only a guarded native read supplies scoped attempts in place of legacy tools.
    #[serde(skip)]
    pub hosted_tools: Option<HostedTools>,
    pub incomplete_tail: bool,
    pub usage_summaries: usize,
    pub gap_reasons: BTreeSet<String>,
    /// Public source anchor; absent for an empty log.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_anchor: Option<String>,
    #[serde(skip)]
    pub cli_thread: Option<PublicAnchor>,
    #[serde(skip)]
    reverted: bool,
    #[serde(skip)]
    producer_instance_id: String,
    #[serde(skip)]
    snapshot_audit: Option<totals::SnapshotAudit>,
    #[serde(skip)]
    desktop_totals: Option<totals::Totals>,
    #[serde(skip)]
    compaction_markers: Vec<CompactionMarker>,
    #[serde(skip)]
    desktop_tool_ordinals: BTreeSet<u64>,
    /// Results folded into selected direct calls, including those beyond the range.
    #[serde(skip)]
    desktop_result_ordinals: BTreeSet<u64>,
    /// Only an existing tool can use a matched suffix request as context.
    #[serde(skip)]
    tool_replay: bool,
    #[serde(skip)]
    history_base: Option<(crate::execution::HistoryBase, PublicAnchor)>,
    #[serde(skip)]
    desktop_requests: BTreeMap<u64, EventEnvelope>,
    // Whole-file native join, including positions outside this selection.
    #[serde(skip)]
    hosted_responses: BTreeMap<u64, PublicAnchor>,
}

impl Diagnostics {
    /// Local comparison of the counter readings and response evidence up
    /// through a selected Desktop range, including its cumulative baseline.
    /// A difference can be material even when the projected delta is equal.
    pub fn counter_evidence(&self, filter: &DesktopFilter) -> Option<PublicAnchor> {
        Some(
            self.desktop_totals
                .as_ref()?
                .prefix(filter.to_ordinal.unwrap_or(u64::MAX)),
        )
    }

    /// Check usage already published for the same upstream source before appending.
    /// Only the current Run can replay an already published event.
    ///
    /// # Errors
    /// A conflict that requires retracting published usage cannot be fixed by
    /// appending another usage event.
    pub fn check_existing_usage(&self, replay: bool, existing: &str) -> Result<(), String> {
        let Some(anchor) = self.source_anchor.as_deref() else {
            return Ok(());
        };
        let Some(audit) = &self.snapshot_audit else {
            return Ok(());
        };
        self.check_usage_records(replay, &projection::read_run(existing)?, anchor, audit)
    }

    fn check_usage_records(
        &self,
        replay: bool,
        events: &[EventEnvelope],
        anchor: &str,
        audit: &totals::SnapshotAudit,
    ) -> Result<(), String> {
        let revised = events.iter().any(|event| {
            matches!(&event.payload, EventPayload::DesktopUsage { provenance, .. }
                if provenance.source == DESKTOP_SOURCE && source_anchor(provenance) == anchor)
        });
        for event in events {
            let EventPayload::RequestCompleted {
                usage, provenance, ..
            } = &event.payload
            else {
                continue;
            };
            if provenance.source != DESKTOP_SOURCE
                || source_anchor(provenance) != anchor
                || provenance.scope == MetricScope::RunSelf && revised
            {
                continue;
            }
            let ordinal = if provenance.scope == MetricScope::Request {
                desktop_request_identity(event).map(|(ordinal, _)| ordinal)
            } else {
                desktop_position(event, anchor)
            };
            if let Some(ordinal) = ordinal
                && audit.conflicts(ordinal, usage, provenance.scope, replay)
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
    thread_id: Option<String>,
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
            uncached_input_tokens: None,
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
/// 身份只取决于源锚点与逻辑记录序号；`producer_instance_id` 仅作溯源元数据。
pub fn parse_codex_jsonl(
    run_id: &str,
    execution_id: Option<&str>,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    counter_start_time: &str,
    jsonl_content: &str,
) -> Result<Vec<EventEnvelope>, String> {
    read_codex_jsonl(
        run_id,
        execution_id,
        producer_instance_id,
        source_anchor,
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
    execution_id: Option<&str>,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    counter_start_time: &str,
    reader: impl BufRead,
    filter: &DesktopFilter,
) -> Result<(Vec<EventEnvelope>, Diagnostics), String> {
    read_jsonl(
        run_id,
        execution_id,
        (producer_instance_id, source_anchor),
        counter_start_time,
        reader,
        filter,
        ReadMode::Project,
    )
}

/// Read native records for import. Snapshot usage is projected after the Run
/// lock is held and the previously admitted ranges are known.
///
/// # Errors
/// Rejects malformed, mixed or unsupported source records.
pub fn read_codex_for_import(
    run_id: &str,
    execution_id: Option<&str>,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    counter_start_time: &str,
    reader: impl BufRead,
    filter: &DesktopFilter,
) -> Result<(Vec<EventEnvelope>, Diagnostics), String> {
    read_jsonl(
        run_id,
        execution_id,
        (producer_instance_id, source_anchor),
        counter_start_time,
        reader,
        filter,
        ReadMode::Defer,
    )
}

/// Project native usage and tool observations for a bounded hosted selection.
/// The caller must verify the launch against the same snapshot before writing.
///
/// # Errors
/// Rejects the same malformed inputs as the ordinary Desktop reader.
pub fn read_hosted(
    run_id: &str,
    producer: &str,
    anchor: Option<&str>,
    reader: impl BufRead,
    filter: &DesktopFilter,
    scope: HostedScope,
) -> Result<(Vec<EventEnvelope>, Diagnostics), String> {
    read_hosted_with_commands(run_id, producer, anchor, reader, filter, scope, &[])
}

/// Project a hosted selection with command results verified by the turn reader.
/// Each position identifies the original invocation in the same snapshot.
///
/// # Errors
/// Rejects the same malformed inputs as [`read_hosted`].
pub fn read_hosted_with_commands(
    run_id: &str,
    producer: &str,
    anchor: Option<&str>,
    reader: impl BufRead,
    filter: &DesktopFilter,
    scope: HostedScope,
    commands: &[(u64, ToolStatus)],
) -> Result<(Vec<EventEnvelope>, Diagnostics), String> {
    read_jsonl(
        run_id,
        None,
        (producer, anchor),
        "0",
        reader,
        filter,
        ReadMode::Hosted(scope, commands),
    )
}

/// `source` is the provenance producer and the explicit source anchor, if any.
fn read_jsonl(
    run_id: &str,
    execution_id: Option<&str>,
    (producer_instance_id, source_anchor): (&str, Option<&str>),
    counter_start_time: &str,
    mut reader: impl BufRead,
    filter: &DesktopFilter,
    mode: ReadMode<'_>,
) -> Result<(Vec<EventEnvelope>, Diagnostics), String> {
    if matches!((filter.from_ordinal, filter.to_ordinal), (Some(from), Some(to)) if from > to) {
        return Err("--from-ordinal 不能大于 --to-ordinal".into());
    }
    let mut diagnostics = Diagnostics {
        producer_instance_id: producer_instance_id.to_owned(),
        ..Diagnostics::default()
    };
    let defer_usage = matches!(mode, ReadMode::Defer);
    let (hosted, commands) = match mode {
        ReadMode::Hosted(scope, commands) => (Some(scope), commands),
        _ => (None, &[][..]),
    };
    diagnostics.reverted = hosted.as_ref().is_some_and(|h| h.log.is_some());
    let mut desktop =
        desktop::Rollout::new(run_id, producer_instance_id, source_anchor, filter, hosted);
    let mut anchor = AnchorResolver::new(SOURCE_NAME, source_anchor);
    // Standard output carries no execution evidence of its own: a resumed
    // thread starts a new stream at record 0, so the caller names it.
    let execution = execution_id
        .filter(|id| !id.is_empty())
        .map(|id| ExecutionDigest::derive(SOURCE_NAME, id));
    let require_execution = || {
        execution.clone().ok_or_else(|| {
            "Codex CLI 输出缺少执行实例标识，请使用 --execution-id (missing_execution_id)"
                .to_owned()
        })
    };
    let mut events = Vec::new();
    let mut turn_started_ms: Option<i64> = None;
    let mut item_started_ms: HashMap<String, i64> = HashMap::new();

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
        byte_offset += raw_line.len() as u64;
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
            if execution.is_some() {
                return Err("--execution-id 仅适用于 Codex CLI 输出".into());
            }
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

        // Logical record ordinal: nonblank records from the start of the log.
        let ordinal = lines - 1;
        match parsed.kind.as_str() {
            "thread.started" => {
                anchor.observe(parsed.thread_id.as_deref().unwrap_or_default())?;
            }
            "turn.started" => {
                turn_started_ms = ts;
            }
            "turn.completed" => {
                let desktop_thread = anchor.alias(DESKTOP_SOURCE);
                let anchor = anchor.public()?;
                let key = RecordKey::CodexCli {
                    anchor: anchor.clone(),
                    execution: require_execution()?,
                    ordinal,
                };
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

                let stream_key = CounterStreamKey {
                    desktop_thread,
                    source: SOURCE_NAME.to_string(),
                    source_anchor: anchor.to_string(),
                    scope: "session_total".to_string(),
                    // The upstream thread owns the counter across executions.
                    owner_id: anchor.to_string(),
                    metric_name: "turn.completed.usage".to_string(),
                    // Codex keeps one cumulative counter per thread. A model or
                    // effort change does not start another counter; the net
                    // increase goes to the model and effort of its reading.
                    dimensions_canonical: BTreeMap::new(),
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
                    schema_version: EVENT_SCHEMA_VERSION,
                    ingest_event_id: key.encode(),
                    native_event_id: None,
                    run_id: run_id.to_string(),
                    recorded_at_ms: ts,
                    payload: EventPayload::RequestCompleted {
                        observed_usage: None,
                        request_id: key.entity(run_id),
                        native_message_id: None,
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
                        run_duration_ms: None,
                        run_api_duration_ms: None,
                        usage,
                        raw_usage: raw_usage_val.map(Box::new),
                        cost_usd: None,
                        cost_basis: None,
                        counter_stream: Some(Box::new(stream_key)),
                        provenance: Provenance {
                            source: SOURCE_NAME.to_string(),
                            producer_instance_id: producer_instance_id.to_string(),
                            source_anchor: Some(anchor.to_string()),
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
                    let anchor = anchor.public()?;
                    let key = RecordKey::CodexCli {
                        anchor: anchor.clone(),
                        execution: require_execution()?,
                        ordinal,
                    };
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
                        schema_version: EVENT_SCHEMA_VERSION,
                        ingest_event_id: key.encode(),
                        native_event_id: None,
                        run_id: run_id.to_string(),
                        recorded_at_ms: ts,
                        payload: EventPayload::ToolCallCompleted {
                            tool_call_id: key.entity(run_id),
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
                                source_anchor: Some(anchor.to_string()),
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
        return Err(UNSUPPORTED_FORMAT.into());
    }
    if diagnostics.source == Some(SOURCE_NAME) {
        if let Some(id) = anchor.selected() {
            diagnostics.preview.observe_session(id);
        }
        diagnostics.source_anchor = anchor.public().ok().map(|anchor| anchor.to_string());
    }
    if diagnostics.source == Some(DESKTOP_SOURCE) {
        desktop.finish(&mut events, &mut diagnostics, defer_usage, commands)?;
    }
    Ok((events, diagnostics))
}
