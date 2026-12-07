//! Google Antigravity Desktop / CLI / IDE 本地转录日志适配器
//! (`adapter_version = "antigravity-transcript-0.1"`)。
//!
//! 输入格式：`<app-data-dir>/brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl`
//! （同时兼容紧凑版 `transcript.jsonl`）。
//!
//! 关键边界与不变量处理：
//! - `PLANNER_RESPONSE.input_tokens` 为未命中缓存的新增输入，不含 `cache_read_tokens`；
//!   归一化时必须补齐 `normalized.input_tokens = uncached + cache_read + cache_write`，
//!   保证 `cache_read_input_tokens <= input_tokens` 与 `cache_write_input_tokens <= input_tokens`。
//! - `cache_write_input_tokens` 与 `reasoning_output_tokens` 在当前转录格式中未拆分时严格保留 `None`，
//!   绝不填 `0`。
//! - `model_id` 与 `effort` 归一化：从 `PLANNER_RESPONSE.model`（如 `gemini-4-neon-medium`）
//!   拆出 `requested_effort` 并将基础模型名规范化为 `provider/model`（如 `google/gemini-4-neon`）；
//!   同时追踪 `USER_INPUT` 中 `<USER_SETTINGS_CHANGE>` 的 `Model Selection` 以填充 `configured_effort`。
//! - `request_latency_ms` 采用秒级近似：对包含 `tool_calls` 的 `PLANNER_RESPONSE`，以紧随其后的首个
//!   `GENERIC` 工具步骤的开始时间作为响应结束时刻；无工具调用的末轮无结束时间戳，保留 `None`
//!   并标记 `completeness = Partial`（`gap_reason = "missing_response_end_timestamp"`）。
//! - 工具调用保留全部逻辑调用，其中 `update_focus` / `update_steps` 归类为 `tool_category = "ui_status"`。
//! - 单个转录文件只覆盖当前会话自身（子 Agent 拥有独立 `conversationId` 与转录文件），
//!   因此 `metric_mode = Delta`、`scope = RunSelf`。
//! - `ingest_event_id` 锚定到 `(SOURCE_NAME, 源锚点, step_index)`，与字节偏移和 producer 解耦，
//!   重复追加导入幂等。源锚点为上游会话 ID（由调用方从转录目录或 `--source-anchor` 提供）。
//! - 解析期仅提取白名单数值与枚举元数据，立即丢弃 `content` / `thinking` / `tool_calls[].args`，
//!   确保通过公开数据仓脱敏红线。

use std::path::Path;

use serde::Deserialize;
use serde_json::Value;

use crate::adapters::{AnchorResolver, parse_rfc3339_to_epoch_ms};
use crate::identity::{ANTIGRAVITY, AntigravityPart, RecordKey};
use crate::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload, MetricMode,
    MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
};

pub const SOURCE_NAME: &str = ANTIGRAVITY;
pub const ADAPTER_VERSION: &str = "antigravity-transcript-0.2";

const KNOWN_EFFORT_SUFFIXES: &[&str] = &["minimal", "medium", "xhigh", "high", "low"];

/// 长会话按 `PLANNER_RESPONSE` 请求步骤切分导入范围与尾部最终化策略的可选配置。
///
/// 过滤条件以 `PLANNER_RESPONSE` 的 `step_index` / `created_at_ms` 为选择单位：
/// 命中范围的请求会连同其配对的关联工具调用（`GENERIC`）作为整组一起导入（即使某关联工具
/// 的 `step_index` 或时间戳跨过上界），保证请求与工具归属完整。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AntigravityFilter {
    /// 仅包含 `PLANNER_RESPONSE.step_index >= from_step` 的请求组（含边界）。
    pub from_step: Option<u64>,
    /// 仅包含 `PLANNER_RESPONSE.step_index <= to_step` 的请求组（含边界）。
    pub to_step: Option<u64>,
    /// 仅包含 `PLANNER_RESPONSE.created_at_ms >= since_ms` 的请求组（含边界）。
    pub since_ms: Option<i64>,
    /// 仅包含 `PLANNER_RESPONSE.created_at_ms <= until_ms` 的请求组（含边界）。
    pub until_ms: Option<i64>,
    /// 是否将文件末尾仍缺少部分/全部工具结果的 `PLANNER_RESPONSE` 视为已终结并落盘
    /// （默认 `false`：对仍在增长的尾部暂缓提交，避免追加重导时发生内容冲突或工具双计；
    /// 仅在确认会话已中止、不再有日志追加时设为 `true`）。
    pub finalize: bool,
}

impl AntigravityFilter {
    fn matches(&self, step_index: u64, created_at_ms: Option<i64>) -> bool {
        if let Some(min_step) = self.from_step
            && step_index < min_step
        {
            return false;
        }
        if let Some(max_step) = self.to_step
            && step_index > max_step
        {
            return false;
        }
        if self.since_ms.is_some() || self.until_ms.is_some() {
            let Some(ts) = created_at_ms else {
                return false;
            };
            if let Some(since) = self.since_ms
                && ts < since
            {
                return false;
            }
            if let Some(until) = self.until_ms
                && ts > until
            {
                return false;
            }
        }
        true
    }
}

#[derive(Debug, Deserialize)]
struct RawTranscriptLine {
    step_index: u64,
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    input_tokens: Option<u64>,
    #[serde(default, alias = "cache_read_input_tokens")]
    cache_read_tokens: Option<u64>,
    #[serde(
        default,
        alias = "cache_creation_input_tokens",
        alias = "cache_write_input_tokens"
    )]
    cache_write_tokens: Option<u64>,
    #[serde(default)]
    output_tokens: Option<u64>,
    #[serde(default, alias = "thinking_tokens", alias = "reasoning_tokens")]
    reasoning_output_tokens: Option<u64>,
    #[serde(default)]
    tool_calls: Option<Vec<RawToolCall>>,
    #[serde(default)]
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawToolCall {
    name: String,
}

#[derive(Debug)]
enum ParsedStepKind {
    UserInput {
        /// 若该条用户输入包含 `Model Selection` 设置变更，则 `Some(Some(effort))` 表示切换到指定档位，
        /// `Some(None)` 表示切换到无显式档位的模型，`None` 表示无设置变更。
        configured_effort_change: Option<Option<String>>,
    },
    PlannerResponse {
        status: Option<String>,
        model: Option<String>,
        input_tokens: Option<u64>,
        cache_read_tokens: Option<u64>,
        cache_write_tokens: Option<u64>,
        output_tokens: Option<u64>,
        reasoning_output_tokens: Option<u64>,
        tool_names: Vec<String>,
    },
    Generic {
        status: Option<String>,
        header_created_at_ms: Option<i64>,
        header_completed_at_ms: Option<i64>,
        command_failed: bool,
    },
    Other,
}

#[derive(Debug)]
struct ParsedStep {
    step_index: u64,
    created_at_ms: Option<i64>,
    kind: ParsedStepKind,
}

/// Antigravity stores each conversation under `brain/<conversation-id>/`
/// with its transcript in `.system_generated/logs/`.
fn conversation_id(file: &Path) -> Option<String> {
    let logs = file.parent()?;
    let generated = logs.parent()?;
    let conversation = generated.parent()?;
    let is_layout = logs.file_name()? == "logs"
        && generated.file_name()? == ".system_generated"
        && conversation.parent()?.file_name()? == "brain";
    is_layout
        .then(|| conversation.file_name()?.to_str().map(str::to_owned))
        .flatten()
}

/// 从转录文件的规范化路径读取原生 conversation ID，并按与其他适配器相同的规则核对
/// `--source-anchor`。目录外的副本须显式给出锚点。
///
/// # Errors
/// 显式锚点与目录中的 conversation ID 矛盾时返回 `source_anchor_mismatch`。
pub fn resolve_source_anchor(
    file: &Path,
    explicit: Option<&str>,
) -> Result<Option<String>, String> {
    let resolved = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    let mut resolver = AnchorResolver::new(SOURCE_NAME, explicit);
    match conversation_id(&resolved) {
        Some(native) => {
            resolver.observe(&native)?;
            Ok(Some(native))
        }
        None => Ok(explicit.map(str::to_owned)),
    }
}

/// 解析 Antigravity `transcript_full.jsonl`（或 `transcript.jsonl`）全文，产出脱敏契约 v2 事件。
pub fn parse_antigravity_jsonl(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    jsonl_content: &str,
) -> Result<Vec<EventEnvelope>, String> {
    parse_antigravity_jsonl_with_filter(
        run_id,
        producer_instance_id,
        source_anchor,
        jsonl_content,
        &AntigravityFilter::default(),
    )
}

/// 按可选步号/时间窗口过滤并解析 Antigravity 转录 JSONL。
pub fn parse_antigravity_jsonl_with_filter(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    jsonl_content: &str,
    filter: &AntigravityFilter,
) -> Result<Vec<EventEnvelope>, String> {
    let anchor_result = AnchorResolver::new(SOURCE_NAME, source_anchor).public();
    let mut steps = Vec::new();
    let mut byte_offset: usize = 0;

    for raw_line in jsonl_content.split_inclusive('\n') {
        let current_offset = byte_offset;
        byte_offset += raw_line.len();
        let trimmed = raw_line.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            continue;
        }
        let parsed: RawTranscriptLine = serde_json::from_str(trimmed).map_err(|err| {
            format!("Antigravity transcript JSONL 偏移 {current_offset} 解析失败: {err}")
        })?;

        let created_at_ms = parsed
            .created_at
            .as_deref()
            .and_then(parse_rfc3339_to_epoch_ms);

        let kind = match parsed.kind.as_str() {
            "USER_INPUT" => ParsedStepKind::UserInput {
                configured_effort_change: parsed
                    .content
                    .as_deref()
                    .and_then(extract_configured_effort_change),
            },
            "PLANNER_RESPONSE" => ParsedStepKind::PlannerResponse {
                status: parsed.status,
                model: parsed.model,
                input_tokens: parsed.input_tokens,
                cache_read_tokens: parsed.cache_read_tokens,
                cache_write_tokens: parsed.cache_write_tokens,
                output_tokens: parsed.output_tokens,
                reasoning_output_tokens: parsed.reasoning_output_tokens,
                tool_names: parsed
                    .tool_calls
                    .unwrap_or_default()
                    .into_iter()
                    .map(|tc| tc.name)
                    .collect(),
            },
            "GENERIC" => {
                let (header_created_at_ms, header_completed_at_ms, command_failed) = parsed
                    .content
                    .as_deref()
                    .map(extract_generic_tool_metadata)
                    .unwrap_or((None, None, false));
                ParsedStepKind::Generic {
                    status: parsed.status,
                    header_created_at_ms,
                    header_completed_at_ms,
                    command_failed,
                }
            }
            _ => ParsedStepKind::Other,
        };

        steps.push(ParsedStep {
            step_index: parsed.step_index,
            created_at_ms,
            kind,
        });
    }

    let mut events = Vec::new();
    let mut active_configured_effort: Option<String> = None;
    let mut idx = 0usize;

    while idx < steps.len() {
        match &steps[idx].kind {
            ParsedStepKind::UserInput {
                configured_effort_change,
            } => {
                if let Some(new_eff) = configured_effort_change {
                    active_configured_effort = new_eff.clone();
                }
                idx += 1;
            }
            ParsedStepKind::PlannerResponse {
                status,
                model,
                input_tokens,
                cache_read_tokens,
                cache_write_tokens,
                output_tokens,
                reasoning_output_tokens,
                tool_names,
            } => {
                let planner_step = steps[idx].step_index;
                let planner_started_at_ms = steps[idx].created_at_ms;

                // 收集紧随其后、与本轮 tool_calls 一一对应的连续 GENERIC 步骤。
                let mut paired_generics: Vec<usize> = Vec::with_capacity(tool_names.len());
                let mut lookahead = idx + 1;
                while paired_generics.len() < tool_names.len() && lookahead < steps.len() {
                    if matches!(steps[lookahead].kind, ParsedStepKind::Generic { .. }) {
                        paired_generics.push(lookahead);
                        lookahead += 1;
                    } else {
                        break;
                    }
                }

                // 若该请求位于文件末尾且仍缺少部分/全部工具结果（且未显式 --finalize），
                // 说明日志可能仍在增长：暂缓固化，待工具结果补齐或后续步骤到达后再落盘，
                // 避免重导时触发 ingest_event_id 内容冲突或 dangling_tool 双计。
                let is_inflight_tail =
                    paired_generics.len() < tool_names.len() && lookahead == steps.len();
                if is_inflight_tail && !filter.finalize {
                    idx = lookahead;
                    continue;
                }

                if !filter.matches(planner_step, planner_started_at_ms) {
                    idx = lookahead;
                    continue;
                }

                let raw_model_id = model
                    .clone()
                    .filter(|m| !m.trim().is_empty())
                    .unwrap_or_else(|| "unknown".to_string());
                let (model_id, requested_effort) = normalize_model_and_effort(&raw_model_id);

                // 仅当基本未缓存输入分量 `input_tokens` 已知时，才可构造完整输入总量；
                // 若 `input_tokens` 缺失，绝不将 `cache_read_tokens` 子集充当完整总量。
                let normalized_input = input_tokens
                    .map(|u| u + cache_read_tokens.unwrap_or(0) + cache_write_tokens.unwrap_or(0));
                let usage = NormalizedUsage {
                    input_tokens: normalized_input,
                    uncached_input_tokens: None,
                    cache_read_input_tokens: *cache_read_tokens,
                    cache_write_input_tokens: *cache_write_tokens,
                    output_tokens: *output_tokens,
                    reasoning_output_tokens: *reasoning_output_tokens,
                };
                usage.validate_subset_invariants()?;

                let raw_usage: Option<Value> = if input_tokens.is_some()
                    || cache_read_tokens.is_some()
                    || cache_write_tokens.is_some()
                    || output_tokens.is_some()
                    || reasoning_output_tokens.is_some()
                {
                    Some(serde_json::json!({
                        "input_tokens": input_tokens,
                        "cache_read_tokens": cache_read_tokens,
                        "cache_write_tokens": cache_write_tokens,
                        "output_tokens": output_tokens,
                        "reasoning_output_tokens": reasoning_output_tokens,
                    }))
                } else {
                    None
                };

                // 秒级近似：带工具调用的请求，以紧随其后的首个 GENERIC 的开始时间作为模型响应结束时间。
                let planner_ended_at_ms = paired_generics
                    .iter()
                    .filter_map(|&g_idx| match &steps[g_idx].kind {
                        ParsedStepKind::Generic {
                            header_created_at_ms,
                            ..
                        } => header_created_at_ms.or(steps[g_idx].created_at_ms),
                        _ => None,
                    })
                    .min();

                let request_latency_ms = match (planner_started_at_ms, planner_ended_at_ms) {
                    (Some(s), Some(e)) if e >= s => Some(u64::try_from(e - s).unwrap_or(0)),
                    _ => None,
                };

                let mut gap_reasons: Vec<&str> = Vec::new();
                if planner_started_at_ms.is_none() {
                    gap_reasons.push("missing_timestamp");
                }
                if planner_ended_at_ms.is_none() {
                    gap_reasons.push("missing_response_end_timestamp");
                }
                if usage.input_tokens.is_none() || usage.output_tokens.is_none() {
                    gap_reasons.push("missing_usage");
                }
                let (req_completeness, req_gap_reason) = if gap_reasons.is_empty() {
                    (Completeness::Complete, None)
                } else {
                    (Completeness::Partial, Some(gap_reasons.join(",")))
                };

                let anchor = anchor_result.clone()?;
                let request_key = RecordKey::Antigravity {
                    anchor: anchor.clone(),
                    step: planner_step,
                    part: AntigravityPart::Request,
                };
                let request_id = request_key.entity(run_id);

                events.push(EventEnvelope {
                    schema_version: EVENT_SCHEMA_VERSION,
                    ingest_event_id: request_key.encode(),
                    native_event_id: None,
                    run_id: run_id.to_string(),
                    recorded_at_ms: planner_ended_at_ms.or(planner_started_at_ms),
                    payload: EventPayload::RequestCompleted {
                        request_id: request_id.clone(),
                        // Antigravity 转录无跨文件全局原生消息 ID，保持 None 以依赖
                        // (run_id, request_id) / ingest_event_id 独立身份，避免多来源同 step_index 碰撞。
                        native_message_id: None,
                        model_id,
                        raw_model_id,
                        effort: EffortTriple {
                            configured_effort: active_configured_effort.clone(),
                            requested_effort,
                            reported_effort: None,
                        },
                        status: map_run_status(status.as_deref()),
                        started_at_ms: planner_started_at_ms,
                        ended_at_ms: planner_ended_at_ms,
                        request_latency_ms,
                        run_api_duration_ms: None,
                        run_duration_ms: None,
                        usage,
                        raw_usage: raw_usage.map(Box::new),
                        cost_usd: None,
                        cost_basis: None,
                        counter_stream: None,
                        provenance: Provenance {
                            source: SOURCE_NAME.to_string(),
                            producer_instance_id: producer_instance_id.to_string(),
                            source_anchor: Some(anchor.to_string()),
                            metric_mode: MetricMode::Delta,
                            scope: MetricScope::RunSelf,
                            completeness: req_completeness,
                            gap_reason: req_gap_reason,
                            adapter_version: ADAPTER_VERSION.to_string(),
                        },
                    },
                });

                for (tool_idx, tool_name) in tool_names.iter().enumerate() {
                    let tool_category = classify_tool_category(tool_name).to_string();
                    let index = u64::try_from(tool_idx).unwrap_or(u64::MAX);
                    if let Some(&g_idx) = paired_generics.get(tool_idx) {
                        let g_step = steps[g_idx].step_index;
                        let tool_key = RecordKey::Antigravity {
                            anchor: anchor.clone(),
                            step: g_step,
                            part: AntigravityPart::Tool { index },
                        };
                        let g_created = steps[g_idx].created_at_ms;
                        let (g_status, header_created, header_completed, command_failed) =
                            match &steps[g_idx].kind {
                                ParsedStepKind::Generic {
                                    status,
                                    header_created_at_ms,
                                    header_completed_at_ms,
                                    command_failed,
                                } => (
                                    status.as_deref(),
                                    *header_created_at_ms,
                                    *header_completed_at_ms,
                                    *command_failed,
                                ),
                                _ => unreachable!(),
                            };

                        let started_at_ms = header_created.or(g_created);
                        let ended_at_ms = header_completed;
                        let tool_status = map_tool_status(g_status, command_failed);
                        let (completeness, gap_reason) =
                            if started_at_ms.is_none() || ended_at_ms.is_none() {
                                (Completeness::Partial, Some("missing_timestamp".to_string()))
                            } else {
                                (Completeness::Complete, None)
                            };

                        events.push(EventEnvelope {
                            schema_version: EVENT_SCHEMA_VERSION,
                            ingest_event_id: tool_key.encode(),
                            native_event_id: None,
                            run_id: run_id.to_string(),
                            recorded_at_ms: ended_at_ms.or(started_at_ms),
                            payload: EventPayload::ToolCallCompleted {
                                tool_call_id: tool_key.entity(run_id),
                                native_item_id: Some(format!(
                                    "step:{planner_step}:tool:{tool_idx}"
                                )),
                                request_id: Some(request_id.clone()),
                                parent_tool_call_id: None,
                                tool_name: tool_name.clone(),
                                tool_category,
                                status: tool_status,
                                attempt_count: 1,
                                started_at_ms,
                                ended_at_ms,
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
                    } else {
                        // 工具调用缺少对应的 GENERIC 结果（如会话中断或日志截断），保留 partial 事实。
                        let tool_key = RecordKey::Antigravity {
                            anchor: anchor.clone(),
                            step: planner_step,
                            part: AntigravityPart::DanglingTool { index },
                        };
                        events.push(EventEnvelope {
                            schema_version: EVENT_SCHEMA_VERSION,
                            ingest_event_id: tool_key.encode(),
                            native_event_id: None,
                            run_id: run_id.to_string(),
                            recorded_at_ms: planner_started_at_ms,
                            payload: EventPayload::ToolCallCompleted {
                                tool_call_id: tool_key.entity(run_id),
                                native_item_id: Some(format!(
                                    "step:{planner_step}:tool:{tool_idx}"
                                )),
                                request_id: Some(request_id.clone()),
                                parent_tool_call_id: None,
                                tool_name: tool_name.clone(),
                                tool_category,
                                status: ToolStatus::Cancelled,
                                attempt_count: 1,
                                started_at_ms: None,
                                ended_at_ms: None,
                                provenance: Provenance {
                                    source: SOURCE_NAME.to_string(),
                                    producer_instance_id: producer_instance_id.to_string(),
                                    source_anchor: Some(anchor.to_string()),
                                    metric_mode: MetricMode::Delta,
                                    scope: MetricScope::RunSelf,
                                    completeness: Completeness::Partial,
                                    gap_reason: Some("missing_tool_result".to_string()),
                                    adapter_version: ADAPTER_VERSION.to_string(),
                                },
                            },
                        });
                    }
                }

                idx = lookahead;
            }
            _ => {
                idx += 1;
            }
        }
    }

    Ok(events)
}

/// 将 Antigravity 原生模型字符串拆分为规范 `model_id` 与 `requested_effort`。
///
/// 示例：
/// - `gemini-4-neon-medium` -> `("google/gemini-4-neon", Some("medium"))`
/// - `google/gemini-4-neon-high` -> `("google/gemini-4-neon", Some("high"))`
/// - `gemini-4-neon` -> `("google/gemini-4-neon", None)`
/// - `claude-sonnet-4-5-high` -> `("anthropic/claude-sonnet-4-5", Some("high"))`
pub fn normalize_model_and_effort(raw_model: &str) -> (String, Option<String>) {
    let trimmed = raw_model.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("unknown") {
        return ("unknown".to_string(), None);
    }

    let lower = trimmed.to_ascii_lowercase();
    let mut base = lower.as_str();
    let mut effort: Option<String> = None;

    for &suffix in KNOWN_EFFORT_SUFFIXES {
        if let Some(stripped) = base.strip_suffix(suffix).and_then(|s| s.strip_suffix('-'))
            && !stripped.is_empty()
        {
            base = stripped;
            effort = Some(suffix.to_string());
            break;
        }
    }

    let canonical = if base.contains('/') {
        base.to_string()
    } else if base.starts_with("gemini-") || base.starts_with("gemma-") {
        format!("google/{base}")
    } else if base.starts_with("claude-") {
        format!("anthropic/{base}")
    } else if base.starts_with("gpt-")
        || base.starts_with("o1")
        || base.starts_with("o3")
        || base.starts_with("o4")
    {
        format!("openai/{base}")
    } else {
        base.to_string()
    };

    (canonical, effort)
}

/// 仅从 `USER_INPUT.content` 明确的系统 `<USER_SETTINGS_CHANGE>...</USER_SETTINGS_CHANGE>`
/// 块中提取 `Model Selection` 的显式 effort 档位（跳过 `<USER_REQUEST>...</USER_REQUEST>` 正文）。
///
/// 返回：
/// - `None`：本条输入不包含系统设置变更块或不含 `Model Selection` 变更；
/// - `Some(Some(effort))`：切换到带已知 effort 档位的模型（如 `Gemini 2.5 Pro (High)`）；
/// - `Some(None)`：切换到无显式 effort 档位的模型。
fn extract_configured_effort_change(content: &str) -> Option<Option<String>> {
    const OPEN_TAG: &str = "<USER_SETTINGS_CHANGE>";
    const CLOSE_TAG: &str = "</USER_SETTINGS_CHANGE>";
    const USER_REQ_CLOSE: &str = "</USER_REQUEST>";
    const MARKER: &str = "The user changed setting `Model Selection` from ";

    // 系统附加的 `<USER_SETTINGS_CHANGE>` 始终位于 `</USER_REQUEST>` 之后；
    // 若存在 `</USER_REQUEST>`，只扫描其后区域，防止用户正文中引用日志或粘贴标签误触发。
    let search_scope = match content.rfind(USER_REQ_CLOSE) {
        Some(pos) => &content[pos + USER_REQ_CLOSE.len()..],
        None => content,
    };

    let mut last_change: Option<Option<String>> = None;
    let mut cursor = search_scope;

    while let Some(open_pos) = cursor.find(OPEN_TAG) {
        let after_open = &cursor[open_pos + OPEN_TAG.len()..];
        let Some(close_pos) = after_open.find(CLOSE_TAG) else {
            break;
        };
        let block = &after_open[..close_pos];
        cursor = &after_open[close_pos + CLOSE_TAG.len()..];

        for line in block.lines() {
            let Some(pos) = line.find(MARKER) else {
                continue;
            };
            let rest = &line[pos + MARKER.len()..];
            let Some(to_pos) = rest.find(" to ") else {
                continue;
            };
            let after_to = &rest[to_pos + 4..];
            // 仅在句末标点（`. ` 或行尾 `.`）处截断，保留模型名中的版本小数点（如 `Gemini 2.5 Pro`）。
            let sentence = after_to
                .find(". ")
                .map(|i| &after_to[..i])
                .unwrap_or(after_to);
            let target = sentence.trim().trim_end_matches('.').trim();
            let parsed_effort = target.rfind('(').and_then(|open| {
                let after = &target[open + 1..];
                let close = after.find(')')?;
                let candidate = after[..close].trim().to_ascii_lowercase();
                if KNOWN_EFFORT_SUFFIXES.contains(&candidate.as_str()) {
                    Some(candidate)
                } else {
                    None
                }
            });
            last_change = Some(parsed_effort);
        }
    }

    last_change
}

/// 仅从 `GENERIC` 内容头部提取 `Created At` / `Completed At` 时间戳与命令退出状态，
/// 绝不保留正文内容。
fn extract_generic_tool_metadata(content: &str) -> (Option<i64>, Option<i64>, bool) {
    let mut created_at_ms: Option<i64> = None;
    let mut completed_at_ms: Option<i64> = None;
    let mut saw_completed_header = false;
    let mut command_failed = false;

    for line in content.lines().take(16) {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(ts_str) = trimmed.strip_prefix("Created At:") {
            if created_at_ms.is_none() {
                created_at_ms = parse_rfc3339_to_epoch_ms(ts_str.trim());
            }
            continue;
        }
        if let Some(ts_str) = trimmed.strip_prefix("Completed At:") {
            if completed_at_ms.is_none() {
                completed_at_ms = parse_rfc3339_to_epoch_ms(ts_str.trim());
            }
            saw_completed_header = true;
            continue;
        }
        if saw_completed_header {
            if let Some(code_rest) = trimmed.strip_prefix("Command exited with code ") {
                let code_str = code_rest.trim_end_matches('.');
                if let Ok(code) = code_str.parse::<i32>()
                    && code != 0
                {
                    command_failed = true;
                }
            }
            // 只检查紧邻 Completed At 头部的首条正文行，避免误判 read_file 读取到的代码文本。
            break;
        }
    }

    (created_at_ms, completed_at_ms, command_failed)
}

fn map_run_status(status: Option<&str>) -> RunStatus {
    match status.map(str::to_ascii_uppercase).as_deref() {
        Some("DONE" | "COMPLETED" | "SUCCEEDED") | None => RunStatus::Succeeded,
        Some("ERROR" | "FAILED") => RunStatus::Failed,
        Some("CANCELLED" | "CANCELED") => RunStatus::Cancelled,
        Some("ABORTED") => RunStatus::Aborted,
        Some(_) => RunStatus::Incomplete,
    }
}

fn map_tool_status(status: Option<&str>, command_failed: bool) -> ToolStatus {
    match status.map(str::to_ascii_uppercase).as_deref() {
        Some("CANCELLED" | "CANCELED") => ToolStatus::Cancelled,
        Some("TIMEOUT" | "TIMED_OUT") => ToolStatus::TimedOut,
        Some("ERROR" | "FAILED") => ToolStatus::Failed,
        _ if command_failed => ToolStatus::Failed,
        _ => ToolStatus::Succeeded,
    }
}

fn classify_tool_category(tool_name: &str) -> &'static str {
    match tool_name {
        "read_file" | "view_file" | "view_file_outline" | "view_code_item" | "list_dir" => {
            "file_read"
        }
        "write_file"
        | "edit_file"
        | "write_to_file"
        | "replace_file_content"
        | "multi_replace_file_content" => "file_write",
        "run_command" | "manage_task" | "command_status" | "send_command_input" => "shell_exec",
        "search_web" | "search_marketplace" | "grep_search" | "find_by_name"
        | "read_url_content" => "search",
        "invoke_subagent" | "define_subagent" | "manage_subagents" | "send_message" | "swarm"
        | "run_workflow" => "subagent_spawn",
        "call_mcp_tool" | "list_resources" | "read_resource" => "mcp_call",
        "update_focus" | "update_steps" => "ui_status",
        _ => "antigravity_tool",
    }
}
