//! Claude Code OTel / Agent SDK / CLI `stream-json` 事件适配器（`adapter_version = "claude-code-0.2"`）。
//!
//! 关键边界处理：
//! - 同时兼容两种真实输入形态：
//!   1. `claude -p --output-format=stream-json --verbose` 原生 JSONL 事件流（含 `system` /
//!      `assistant` / `user` / `rate_limit_event` / `result`）；
//!   2. 扁平 OTel / Agent SDK 规范化 JSONL 记录（`ClaudeCodeRecord`）。
//! - Claude Code 的 `input_tokens` 排除缓存读取与缓存创建，归一化时必须补齐：
//!   `normalized.input_tokens = uncached_input + cache_read + cache_creation`。
//! - `stream-json` 中同一 `message.id` 会因 thinking/text/tool_use 多块重复出现且流式中间块
//!   `output_tokens` 仅为部分值；存在 `result` 事件时以 `result.modelUsage`（`scope = RunTree`）
//!   作为权威用量，避免流式快照与最终汇总双计；无 `result` 事件时回退按 `message.id` 去重并降级
//!   `completeness = Partial`。
//! - 仅将 `assistant` 内容块中的 `tool_use`（匹配 `user` 的 `tool_result`）计为真实工具调用，
//!   跳过 `thinking`、`text`、`system/init`、`rate_limit_event` 等非工具事件，绝不泄露本地路径或正文。
//! - 显式区分 `scope = RunSelf`（排除子 Agent）与 `scope = RunTree`（含子 Agent 的 `modelUsage`）。

use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use serde_json::Value;

use crate::schema::{
    Completeness, CostBasis, CounterStreamKey, EffortTriple, EventEnvelope, EventPayload,
    MetricMode, MetricScope, NormalizedUsage, Provenance, RunStatus, SCHEMA_VERSION, ToolStatus,
};

pub const SOURCE_NAME: &str = "claude_code_otel";
pub const STREAM_JSON_SOURCE_NAME: &str = "claude_code_stream_json";
pub const ADAPTER_VERSION: &str = "claude-code-0.2";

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

/// 将 RFC 3339 时间戳（如 `2026-12-03T12:36:58.123Z` 或带 `±HH:MM` 偏移）解析为 Unix 毫秒。
pub(crate) fn parse_rfc3339_to_epoch_ms(input: &str) -> Option<i64> {
    let bytes = input.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    let year: i64 = input.get(0..4)?.parse().ok()?;
    if bytes.get(4).copied()? != b'-' {
        return None;
    }
    let month: u32 = input.get(5..7)?.parse().ok()?;
    if bytes.get(7).copied()? != b'-' {
        return None;
    }
    let day: u32 = input.get(8..10)?.parse().ok()?;
    let sep = bytes.get(10).copied()?;
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let hour: u32 = input.get(11..13)?.parse().ok()?;
    if bytes.get(13).copied()? != b':' {
        return None;
    }
    let minute: u32 = input.get(14..16)?.parse().ok()?;
    if bytes.get(16).copied()? != b':' {
        return None;
    }
    let second: u32 = input.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut idx = 19usize;
    let mut millis: i64 = 0;
    if bytes.get(idx).copied() == Some(b'.') {
        idx += 1;
        let frac_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        let frac = &input[frac_start..idx];
        if frac.is_empty() {
            return None;
        }
        let mut scaled = 0i64;
        for (pos, ch) in frac.bytes().take(3).enumerate() {
            let digit = i64::from(ch - b'0');
            scaled += digit * [100, 10, 1][pos];
        }
        millis = scaled;
    }

    let tz_offset_secs: i64 = match bytes.get(idx).copied()? {
        b'Z' | b'z' => {
            if idx + 1 != bytes.len() {
                return None;
            }
            0
        }
        sign @ (b'+' | b'-') => {
            let rest = input.get(idx + 1..)?;
            let (tz_h, tz_m) = if rest.len() == 5 && rest.as_bytes()[2] == b':' {
                (
                    rest[0..2].parse::<i64>().ok()?,
                    rest[3..5].parse::<i64>().ok()?,
                )
            } else if rest.len() == 4 {
                (
                    rest[0..2].parse::<i64>().ok()?,
                    rest[2..4].parse::<i64>().ok()?,
                )
            } else {
                return None;
            };
            if tz_h > 23 || tz_m > 59 {
                return None;
            }
            let secs = tz_h * 3600 + tz_m * 60;
            if sign == b'+' { secs } else { -secs }
        }
        _ => return None,
    };

    // Howard Hinnant's days_from_civil algorithm (Unix epoch 1970-01-01 = 0).
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    let total_secs =
        days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
            - tz_offset_secs;
    Some(total_secs * 1000 + millis)
}

#[derive(Debug)]
struct PendingToolUse {
    id: String,
    name: String,
    started_at_ms: Option<i64>,
    offset: usize,
}

#[derive(Debug)]
struct FallbackAssistantMsg {
    message_id: String,
    event_uuid: Option<String>,
    model: String,
    timestamp_ms: Option<i64>,
    offset: usize,
    usage: NormalizedUsage,
    raw_usage: Value,
    is_subagent: bool,
}

/// 解析 Claude Code OTel / SDK / CLI `stream-json` JSONL 记录，输出归一化后的契约 v1 事件。
pub fn parse_claude_code_jsonl(
    run_id: &str,
    session_id: &str,
    producer_instance_id: &str,
    jsonl_content: &str,
) -> Result<Vec<EventEnvelope>, String> {
    let mut parsed_lines: Vec<(usize, Value)> = Vec::new();
    let mut byte_offset: usize = 0;
    let mut is_stream_json = false;

    for raw_line in jsonl_content.split_inclusive('\n') {
        let current_offset = byte_offset;
        byte_offset += raw_line.len();
        let trimmed = raw_line.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            continue;
        }
        let val: Value = serde_json::from_str(trimmed)
            .map_err(|err| format!("Claude Code JSONL 偏移 {current_offset} 解析失败: {err}"))?;
        if val.get("type").and_then(Value::as_str).is_some() {
            is_stream_json = true;
        }
        parsed_lines.push((current_offset, val));
    }

    if is_stream_json {
        parse_stream_json_events(run_id, producer_instance_id, &parsed_lines)
    } else {
        parse_flat_otel_records(run_id, session_id, producer_instance_id, &parsed_lines)
    }
}

fn parse_stream_json_events(
    run_id: &str,
    producer_instance_id: &str,
    lines: &[(usize, Value)],
) -> Result<Vec<EventEnvelope>, String> {
    let mut events = Vec::new();
    let mut pending_tools: HashMap<String, PendingToolUse> = HashMap::new();
    let mut fallback_messages: Vec<FallbackAssistantMsg> = Vec::new();
    let mut fallback_index: HashMap<String, usize> = HashMap::new();
    let mut saw_result = false;
    let mut init_ts_ms: Option<i64> = None;
    let mut req_seq: u64 = 0;

    for (current_offset, obj) in lines {
        let kind = match obj.get("type").and_then(Value::as_str) {
            Some(k) => k,
            None => continue,
        };
        let ts_ms = obj
            .get("timestamp")
            .or_else(|| obj.get("written_at"))
            .and_then(Value::as_str)
            .and_then(parse_rfc3339_to_epoch_ms);

        match kind {
            "system" => {
                if obj.get("subtype").and_then(Value::as_str) == Some("init")
                    && init_ts_ms.is_none()
                {
                    init_ts_ms = ts_ms;
                }
            }
            "assistant" => {
                let is_subagent = obj
                    .get("parent_tool_use_id")
                    .and_then(Value::as_str)
                    .is_some();
                if let Some(msg) = obj.get("message").and_then(Value::as_object) {
                    if let Some(content) = msg.get("content").and_then(Value::as_array) {
                        for block in content {
                            if block.get("type").and_then(Value::as_str) == Some("tool_use")
                                && let Some(id) = block.get("id").and_then(Value::as_str)
                            {
                                let name = block
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("unknown_tool")
                                    .to_string();
                                pending_tools.insert(
                                    id.to_string(),
                                    PendingToolUse {
                                        id: id.to_string(),
                                        name,
                                        started_at_ms: ts_ms,
                                        offset: *current_offset,
                                    },
                                );
                            }
                        }
                    }

                    if let (Some(msg_id), Some(usage_obj)) = (
                        msg.get("id").and_then(Value::as_str),
                        msg.get("usage").and_then(Value::as_object),
                    ) {
                        let uncached = usage_obj.get("input_tokens").and_then(Value::as_u64);
                        let cache_read = usage_obj
                            .get("cache_read_input_tokens")
                            .and_then(Value::as_u64);
                        let cache_write = usage_obj
                            .get("cache_creation_input_tokens")
                            .and_then(Value::as_u64);
                        let output = usage_obj.get("output_tokens").and_then(Value::as_u64);
                        let reasoning = usage_obj
                            .get("output_tokens_details")
                            .and_then(|d| d.get("thinking_tokens"))
                            .and_then(Value::as_u64);
                        let normalized_input = match (uncached, cache_read, cache_write) {
                            (None, None, None) => None,
                            (u, r, w) => Some(u.unwrap_or(0) + r.unwrap_or(0) + w.unwrap_or(0)),
                        };
                        let usage = NormalizedUsage {
                            input_tokens: normalized_input,
                            cache_read_input_tokens: cache_read,
                            cache_write_input_tokens: cache_write,
                            output_tokens: output,
                            reasoning_output_tokens: reasoning,
                        };
                        usage.validate_subset_invariants()?;
                        let raw_usage = serde_json::json!({
                            "uncached_input_tokens": uncached,
                            "cache_read_input_tokens": cache_read,
                            "cache_creation_input_tokens": cache_write,
                            "output_tokens": output,
                            "reasoning_output_tokens": reasoning,
                        });
                        let model = msg
                            .get("model")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_string();
                        let entry = FallbackAssistantMsg {
                            message_id: msg_id.to_string(),
                            event_uuid: obj
                                .get("uuid")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            model,
                            timestamp_ms: ts_ms,
                            offset: *current_offset,
                            usage,
                            raw_usage,
                            is_subagent,
                        };
                        if let Some(&idx) = fallback_index.get(msg_id) {
                            fallback_messages[idx] = entry;
                        } else {
                            let idx = fallback_messages.len();
                            fallback_index.insert(msg_id.to_string(), idx);
                            fallback_messages.push(entry);
                        }
                    }
                }
            }
            "user" => {
                if let Some(content) = obj
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(Value::as_array)
                {
                    for block in content {
                        if block.get("type").and_then(Value::as_str) == Some("tool_result")
                            && let Some(tool_use_id) =
                                block.get("tool_use_id").and_then(Value::as_str)
                            && let Some(tool) = pending_tools.remove(tool_use_id)
                        {
                            let is_error = block
                                .get("is_error")
                                .and_then(Value::as_bool)
                                .unwrap_or(false);
                            let status = if is_error {
                                ToolStatus::Failed
                            } else {
                                ToolStatus::Succeeded
                            };
                            let (completeness, gap_reason) =
                                if tool.started_at_ms.is_none() || ts_ms.is_none() {
                                    (Completeness::Partial, Some("missing_timestamp".to_string()))
                                } else {
                                    (Completeness::Complete, None)
                                };
                            events.push(EventEnvelope {
                                schema_version: SCHEMA_VERSION,
                                ingest_event_id: format!(
                                    "{STREAM_JSON_SOURCE_NAME}:{producer_instance_id}:tool:{}:off:{current_offset}",
                                    tool.id
                                ),
                                native_event_id: Some(tool.id.clone()),
                                run_id: run_id.to_string(),
                                recorded_at_ms: ts_ms,
                                payload: EventPayload::ToolCallCompleted {
                                    tool_call_id: format!(
                                        "{run_id}:{producer_instance_id}:tool:{}",
                                        tool.id
                                    ),
                                    native_item_id: Some(tool.id),
                                    request_id: None,
                                    parent_tool_call_id: None,
                                    tool_name: tool.name,
                                    tool_category: "claude_tool".to_string(),
                                    status,
                                    attempt_count: 1,
                                    started_at_ms: tool.started_at_ms,
                                    ended_at_ms: ts_ms,
                                    provenance: Provenance {
                                        source: STREAM_JSON_SOURCE_NAME.to_string(),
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
                }
            }
            "result" => {
                saw_result = true;
                let event_uuid = obj
                    .get("uuid")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let duration_ms = obj.get("duration_ms").and_then(Value::as_u64);
                let duration_api_ms = obj.get("duration_api_ms").and_then(Value::as_u64);
                let ended_at_ms = ts_ms;
                let started_at_ms = match (ended_at_ms, duration_ms) {
                    (Some(end), Some(dur)) => end.checked_sub(i64::try_from(dur).unwrap_or(0)),
                    _ => init_ts_ms,
                };
                let status = if obj
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    RunStatus::Failed
                } else {
                    RunStatus::Succeeded
                };
                let (completeness, gap_reason) = if started_at_ms.is_none() || ended_at_ms.is_none()
                {
                    (Completeness::Partial, Some("missing_timestamp".to_string()))
                } else {
                    (Completeness::Complete, None)
                };

                if let Some(model_usage) = obj.get("modelUsage").and_then(Value::as_object)
                    && !model_usage.is_empty()
                {
                    let mut models: Vec<(&String, &Value)> = model_usage.iter().collect();
                    models.sort_by(|a, b| a.0.cmp(b.0));
                    for (model_name, mu) in models {
                        req_seq += 1;
                        let uncached = mu.get("inputTokens").and_then(Value::as_u64);
                        let cache_read = mu.get("cacheReadInputTokens").and_then(Value::as_u64);
                        let cache_write =
                            mu.get("cacheCreationInputTokens").and_then(Value::as_u64);
                        let output = mu.get("outputTokens").and_then(Value::as_u64);
                        let reasoning = mu.get("thinkingTokens").and_then(Value::as_u64);
                        let cost_usd = mu.get("costUSD").and_then(Value::as_f64);
                        let normalized_input = match (uncached, cache_read, cache_write) {
                            (None, None, None) => None,
                            (u, r, w) => Some(u.unwrap_or(0) + r.unwrap_or(0) + w.unwrap_or(0)),
                        };
                        let usage = NormalizedUsage {
                            input_tokens: normalized_input,
                            cache_read_input_tokens: cache_read,
                            cache_write_input_tokens: cache_write,
                            output_tokens: output,
                            reasoning_output_tokens: reasoning,
                        };
                        usage.validate_subset_invariants()?;
                        let raw_usage = serde_json::json!({
                            "uncached_input_tokens": uncached,
                            "cache_read_input_tokens": cache_read,
                            "cache_creation_input_tokens": cache_write,
                            "output_tokens": output,
                            "reasoning_output_tokens": reasoning,
                        });
                        let ingest_event_id = match &event_uuid {
                            Some(id) => format!(
                                "{STREAM_JSON_SOURCE_NAME}:{producer_instance_id}:id:{id}:{model_name}"
                            ),
                            None => format!(
                                "{STREAM_JSON_SOURCE_NAME}:{producer_instance_id}:off:{current_offset}:{model_name}"
                            ),
                        };
                        events.push(EventEnvelope {
                            schema_version: SCHEMA_VERSION,
                            ingest_event_id,
                            native_event_id: event_uuid.clone(),
                            run_id: run_id.to_string(),
                            recorded_at_ms: ended_at_ms,
                            payload: EventPayload::RequestCompleted {
                                request_id: format!(
                                    "{run_id}:{producer_instance_id}:result:{req_seq}"
                                ),
                                native_message_id: None,
                                model_id: model_name.clone(),
                                raw_model_id: model_name.clone(),
                                effort: EffortTriple::default(),
                                status,
                                started_at_ms,
                                ended_at_ms,
                                request_latency_ms: None,
                                run_api_duration_ms: duration_api_ms,
                                usage,
                                raw_usage: Some(raw_usage),
                                cost_usd,
                                cost_basis: cost_usd.map(|_| CostBasis::SdkEstimated),
                                counter_stream: None,
                                provenance: Provenance {
                                    source: STREAM_JSON_SOURCE_NAME.to_string(),
                                    producer_instance_id: producer_instance_id.to_string(),
                                    metric_mode: MetricMode::Delta,
                                    scope: MetricScope::RunTree,
                                    completeness,
                                    gap_reason: gap_reason.clone(),
                                    adapter_version: ADAPTER_VERSION.to_string(),
                                },
                            },
                        });
                    }
                } else if let Some(usage_obj) = obj.get("usage").and_then(Value::as_object) {
                    req_seq += 1;
                    let uncached = usage_obj.get("input_tokens").and_then(Value::as_u64);
                    let cache_read = usage_obj
                        .get("cache_read_input_tokens")
                        .and_then(Value::as_u64);
                    let cache_write = usage_obj
                        .get("cache_creation_input_tokens")
                        .and_then(Value::as_u64);
                    let output = usage_obj.get("output_tokens").and_then(Value::as_u64);
                    let reasoning = usage_obj
                        .get("output_tokens_details")
                        .and_then(|d| d.get("thinking_tokens"))
                        .and_then(Value::as_u64);
                    let cost_usd = obj.get("total_cost_usd").and_then(Value::as_f64);
                    let normalized_input = match (uncached, cache_read, cache_write) {
                        (None, None, None) => None,
                        (u, r, w) => Some(u.unwrap_or(0) + r.unwrap_or(0) + w.unwrap_or(0)),
                    };
                    let usage = NormalizedUsage {
                        input_tokens: normalized_input,
                        cache_read_input_tokens: cache_read,
                        cache_write_input_tokens: cache_write,
                        output_tokens: output,
                        reasoning_output_tokens: reasoning,
                    };
                    usage.validate_subset_invariants()?;
                    let raw_usage = serde_json::json!({
                        "uncached_input_tokens": uncached,
                        "cache_read_input_tokens": cache_read,
                        "cache_creation_input_tokens": cache_write,
                        "output_tokens": output,
                        "reasoning_output_tokens": reasoning,
                    });
                    let ingest_event_id = match &event_uuid {
                        Some(id) => {
                            format!("{STREAM_JSON_SOURCE_NAME}:{producer_instance_id}:id:{id}")
                        }
                        None => format!(
                            "{STREAM_JSON_SOURCE_NAME}:{producer_instance_id}:off:{current_offset}"
                        ),
                    };
                    events.push(EventEnvelope {
                        schema_version: SCHEMA_VERSION,
                        ingest_event_id,
                        native_event_id: event_uuid,
                        run_id: run_id.to_string(),
                        recorded_at_ms: ended_at_ms,
                        payload: EventPayload::RequestCompleted {
                            request_id: format!("{run_id}:{producer_instance_id}:result:{req_seq}"),
                            native_message_id: None,
                            model_id: "unknown".to_string(),
                            raw_model_id: "unknown".to_string(),
                            effort: EffortTriple::default(),
                            status,
                            started_at_ms,
                            ended_at_ms,
                            request_latency_ms: None,
                            run_api_duration_ms: duration_api_ms,
                            usage,
                            raw_usage: Some(raw_usage),
                            cost_usd,
                            cost_basis: cost_usd.map(|_| CostBasis::SdkEstimated),
                            counter_stream: None,
                            provenance: Provenance {
                                source: STREAM_JSON_SOURCE_NAME.to_string(),
                                producer_instance_id: producer_instance_id.to_string(),
                                metric_mode: MetricMode::Delta,
                                scope: MetricScope::RunTree,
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

    // 未收到 `result` 事件时（如进程中断），回退到按 `message.id` 去重的最后一次 assistant 快照并降级为 partial。
    if !saw_result {
        for msg in fallback_messages {
            req_seq += 1;
            let ingest_event_id = match &msg.event_uuid {
                Some(id) => format!("{STREAM_JSON_SOURCE_NAME}:{producer_instance_id}:id:{id}"),
                None => {
                    format!(
                        "{STREAM_JSON_SOURCE_NAME}:{producer_instance_id}:off:{}",
                        msg.offset
                    )
                }
            };
            let mut gap_reasons = vec!["missing_result_event"];
            if msg.timestamp_ms.is_none() {
                gap_reasons.push("missing_timestamp");
            }
            events.push(EventEnvelope {
                schema_version: SCHEMA_VERSION,
                ingest_event_id,
                native_event_id: msg.event_uuid,
                run_id: run_id.to_string(),
                recorded_at_ms: msg.timestamp_ms,
                payload: EventPayload::RequestCompleted {
                    request_id: format!("{run_id}:{producer_instance_id}:assistant:{req_seq}"),
                    native_message_id: Some(msg.message_id),
                    model_id: msg.model.clone(),
                    raw_model_id: msg.model,
                    effort: EffortTriple::default(),
                    status: RunStatus::Succeeded,
                    started_at_ms: msg.timestamp_ms,
                    ended_at_ms: msg.timestamp_ms,
                    request_latency_ms: None,
                    run_api_duration_ms: None,
                    usage: msg.usage,
                    raw_usage: Some(msg.raw_usage),
                    cost_usd: None,
                    cost_basis: None,
                    counter_stream: None,
                    provenance: Provenance {
                        source: STREAM_JSON_SOURCE_NAME.to_string(),
                        producer_instance_id: producer_instance_id.to_string(),
                        metric_mode: MetricMode::Delta,
                        scope: if msg.is_subagent {
                            MetricScope::RunTree
                        } else {
                            MetricScope::RunSelf
                        },
                        completeness: Completeness::Partial,
                        gap_reason: Some(gap_reasons.join(",")),
                        adapter_version: ADAPTER_VERSION.to_string(),
                    },
                },
            });
        }
    }

    // 若存在未闭合的 tool_use（缺 tool_result），输出 partial 记录以保留事实。
    let mut dangling_tools: Vec<PendingToolUse> = pending_tools.into_values().collect();
    dangling_tools.sort_by_key(|t| t.offset);
    for tool in dangling_tools {
        events.push(EventEnvelope {
            schema_version: SCHEMA_VERSION,
            ingest_event_id: format!(
                "{STREAM_JSON_SOURCE_NAME}:{producer_instance_id}:tool:{}:off:{}",
                tool.id, tool.offset
            ),
            native_event_id: Some(tool.id.clone()),
            run_id: run_id.to_string(),
            recorded_at_ms: tool.started_at_ms,
            payload: EventPayload::ToolCallCompleted {
                tool_call_id: format!("{run_id}:{producer_instance_id}:tool:{}", tool.id),
                native_item_id: Some(tool.id),
                request_id: None,
                parent_tool_call_id: None,
                tool_name: tool.name,
                tool_category: "claude_tool".to_string(),
                status: ToolStatus::Cancelled,
                attempt_count: 1,
                started_at_ms: tool.started_at_ms,
                ended_at_ms: None,
                provenance: Provenance {
                    source: STREAM_JSON_SOURCE_NAME.to_string(),
                    producer_instance_id: producer_instance_id.to_string(),
                    metric_mode: MetricMode::Delta,
                    scope: MetricScope::RunSelf,
                    completeness: Completeness::Partial,
                    gap_reason: Some("missing_tool_result".to_string()),
                    adapter_version: ADAPTER_VERSION.to_string(),
                },
            },
        });
    }

    Ok(events)
}

fn parse_flat_otel_records(
    run_id: &str,
    session_id: &str,
    producer_instance_id: &str,
    lines: &[(usize, Value)],
) -> Result<Vec<EventEnvelope>, String> {
    let mut events = Vec::new();
    let mut seq: u64 = 0;

    for (current_offset, val) in lines {
        seq += 1;
        let rec: ClaudeCodeRecord = serde_json::from_value(val.clone())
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
                run_api_duration_ms: None,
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
