//! Codex CLI JSONL 事件流适配器（`adapter_version = "codex-jsonl-0.2"`）。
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

use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use serde_json::Value;

use crate::schema::{
    Completeness, CounterStreamKey, EffortTriple, EventEnvelope, EventPayload, MetricMode,
    MetricScope, NormalizedUsage, Provenance, RunStatus, SCHEMA_VERSION, ToolStatus,
};

pub const SOURCE_NAME: &str = "codex_cli_jsonl";
pub const ADAPTER_VERSION: &str = "codex-jsonl-0.2";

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

#[derive(Debug, Deserialize)]
struct CodexUsage {
    input_tokens: Option<u64>,
    cached_input_tokens: Option<u64>,
    #[serde(default, alias = "cache_creation_input_tokens")]
    cache_write_input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    reasoning_output_tokens: Option<u64>,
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

/// 解析 Codex CLI JSONL 文本，产出脱敏后的契约 v1 事件列表。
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
    let mut events = Vec::new();
    let mut turn_started_ms: Option<i64> = None;
    let mut item_started_ms: HashMap<String, i64> = HashMap::new();
    let mut turn_seq: u64 = 0;

    let mut byte_offset: usize = 0;
    for raw_line in jsonl_content.split_inclusive('\n') {
        let current_offset = byte_offset;
        byte_offset += super::line_span(raw_line);
        let trimmed = raw_line.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: CodexLine = serde_json::from_str(trimmed)
            .map_err(|err| format!("Codex JSONL 偏移 {current_offset} 解析失败: {err}"))?;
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
                let usage = match parsed.usage {
                    Some(u) => NormalizedUsage {
                        input_tokens: u.input_tokens,
                        cache_read_input_tokens: u.cached_input_tokens,
                        cache_write_input_tokens: u.cache_write_input_tokens,
                        output_tokens: u.output_tokens,
                        reasoning_output_tokens: u.reasoning_output_tokens,
                    },
                    None => NormalizedUsage::default(),
                };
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

    Ok(events)
}
