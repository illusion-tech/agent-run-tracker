//! Claude Code OTel / Agent SDK 事件适配器（`adapter_version = "claude-code-0.1"`）。
//!
//! 关键边界处理：
//! - Claude Code OTel 的 `input_tokens` 排除缓存读取与缓存创建，归一化时必须补齐：
//!   `normalized.input_tokens = uncached_input + cache_read + cache_creation`。
//! - 并行工具调用共享同一 `native_message_id` 时保留 `native_message_id`，供归并层
//!   按 `(run_id, native_message_id)` 去重只计一次请求 token。
//! - 显式区分 `scope = RunSelf`（排除子 Agent）与 `scope = RunTree`（含子 Agent 的 `modelUsage`）。

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::schema::{
    Completeness, CostBasis, CounterStreamKey, EffortTriple, EventEnvelope, EventPayload,
    MetricMode, MetricScope, NormalizedUsage, Provenance, RunStatus, SCHEMA_VERSION,
};

pub const SOURCE_NAME: &str = "claude_code_otel";
pub const ADAPTER_VERSION: &str = "claude-code-0.1";

#[derive(Debug, Deserialize)]
pub struct ClaudeCodeRecord {
    #[serde(default)]
    pub event_id: Option<String>,
    #[serde(default)]
    pub message_id: Option<String>,
    pub model: String,
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub query_source: Option<String>,
    #[serde(default)]
    pub started_at_ms: Option<i64>,
    #[serde(default)]
    pub ended_at_ms: Option<i64>,
    /// Claude Code OTel 的未缓存输入 token（不含 cache_read 与 cache_creation）。
    pub uncached_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_read_input_tokens: Option<u64>,
    #[serde(default)]
    pub cache_creation_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    #[serde(default)]
    pub reasoning_output_tokens: Option<u64>,
    #[serde(default)]
    pub includes_subagents: bool,
    #[serde(default)]
    pub is_cumulative: bool,
    #[serde(default)]
    pub missing_initial_baseline: bool,
    #[serde(default)]
    pub start_time_unix_nano: Option<String>,
    #[serde(default)]
    pub estimated_cost_usd: Option<f64>,
}

/// 解析 Claude Code OTel / SDK JSONL 记录，输出归一化后的契约 v1 事件。
pub fn parse_claude_code_jsonl(
    run_id: &str,
    session_id: &str,
    producer_instance_id: &str,
    jsonl_content: &str,
) -> Result<Vec<EventEnvelope>, String> {
    let mut events = Vec::new();
    let mut byte_offset: usize = 0;
    let mut seq: u64 = 0;

    for raw_line in jsonl_content.split_inclusive('\n') {
        let current_offset = byte_offset;
        byte_offset += raw_line.len();
        let trimmed = raw_line.trim();
        if trimmed.is_empty() {
            continue;
        }
        seq += 1;
        let rec: ClaudeCodeRecord = serde_json::from_str(trimmed)
            .map_err(|err| format!("Claude Code JSONL 偏移 {current_offset} 解析失败: {err}"))?;

        let normalized_input = match (
            rec.uncached_input_tokens,
            rec.cache_read_input_tokens,
            rec.cache_creation_input_tokens,
        ) {
            (None, None, None) => None,
            (u, r, w) => Some(u.unwrap_or(0) + r.unwrap_or(0) + w.unwrap_or(0)),
        };

        let usage = NormalizedUsage {
            input_tokens: normalized_input,
            cache_read_input_tokens: rec.cache_read_input_tokens,
            cache_write_input_tokens: rec.cache_creation_input_tokens,
            output_tokens: rec.output_tokens,
            reasoning_output_tokens: rec.reasoning_output_tokens,
        };
        usage.validate_subset_invariants()?;

        let raw_usage = serde_json::json!({
            "uncached_input_tokens": rec.uncached_input_tokens,
            "cache_read_input_tokens": rec.cache_read_input_tokens,
            "cache_creation_input_tokens": rec.cache_creation_input_tokens,
            "output_tokens": rec.output_tokens,
            "reasoning_output_tokens": rec.reasoning_output_tokens,
        });

        let scope = if rec.includes_subagents {
            MetricScope::RunTree
        } else {
            MetricScope::RunSelf
        };
        let metric_mode = if rec.is_cumulative {
            MetricMode::CumulativeSnapshot
        } else {
            MetricMode::Delta
        };

        let counter_stream = if rec.is_cumulative {
            let mut dims = BTreeMap::new();
            dims.insert("model".to_string(), rec.model.clone());
            if let Some(ref eff) = rec.effort {
                dims.insert("effort".to_string(), eff.clone());
            }
            if let Some(ref qs) = rec.query_source {
                dims.insert("query_source".to_string(), qs.clone());
            }
            Some(Box::new(CounterStreamKey {
                source: SOURCE_NAME.to_string(),
                producer_instance_id: producer_instance_id.to_string(),
                scope: if rec.includes_subagents {
                    "run_tree".to_string()
                } else {
                    "run_self".to_string()
                },
                owner_id: session_id.to_string(),
                metric_name: "claude_code.token.usage".to_string(),
                dimensions_canonical: dims,
                counter_start_time: rec.start_time_unix_nano.unwrap_or_else(|| "0".to_string()),
            }))
        } else {
            None
        };

        let ingest_event_id = match &rec.event_id {
            Some(native) => format!("{SOURCE_NAME}:{producer_instance_id}:id:{native}"),
            None => format!("{SOURCE_NAME}:{producer_instance_id}:off:{current_offset}"),
        };

        let latency_ms = match (rec.started_at_ms, rec.ended_at_ms) {
            (Some(s), Some(e)) if e >= s => Some(u64::try_from(e - s).unwrap_or(0)),
            _ => None,
        };
        let mut gap_reasons: Vec<&str> = Vec::new();
        if rec.missing_initial_baseline {
            gap_reasons.push("missing_initial_baseline");
        }
        if rec.started_at_ms.is_none() || rec.ended_at_ms.is_none() {
            gap_reasons.push("missing_timestamp");
        }
        let (completeness, gap_reason) = if gap_reasons.is_empty() {
            (Completeness::Complete, None)
        } else {
            (Completeness::Partial, Some(gap_reasons.join(",")))
        };

        events.push(EventEnvelope {
            schema_version: SCHEMA_VERSION,
            ingest_event_id,
            native_event_id: rec.event_id,
            run_id: run_id.to_string(),
            recorded_at_ms: rec.ended_at_ms,
            payload: EventPayload::RequestCompleted {
                request_id: format!("{run_id}:{producer_instance_id}:req:{seq}"),
                native_message_id: rec.message_id,
                model_id: rec.model.clone(),
                raw_model_id: rec.model,
                effort: EffortTriple {
                    configured_effort: rec.effort.clone(),
                    requested_effort: rec.effort,
                    reported_effort: None,
                },
                status: RunStatus::Succeeded,
                started_at_ms: rec.started_at_ms,
                ended_at_ms: rec.ended_at_ms,
                request_latency_ms: latency_ms,
                usage,
                raw_usage: Some(raw_usage),
                cost_usd: rec.estimated_cost_usd,
                cost_basis: rec.estimated_cost_usd.map(|_| CostBasis::SdkEstimated),
                counter_stream,
                provenance: Provenance {
                    source: SOURCE_NAME.to_string(),
                    producer_instance_id: producer_instance_id.to_string(),
                    metric_mode,
                    scope,
                    completeness,
                    gap_reason,
                    adapter_version: ADAPTER_VERSION.to_string(),
                },
            },
        });
    }

    Ok(events)
}
