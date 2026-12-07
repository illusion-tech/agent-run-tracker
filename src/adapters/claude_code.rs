//! Claude Code OTel / Agent SDK / CLI `stream-json` 事件适配器（`adapter_version = "claude-code-0.4"`）。
//!
//! 关键边界处理：
//! - 同时兼容两种真实输入形态：
//!   1. `claude -p --output-format=stream-json --verbose` 原生 JSONL 事件流（含 `system` /
//!      `assistant` / `user` / `rate_limit_event` / `result`）；
//!   2. 扁平 OTel / Agent SDK 规范化 JSONL 记录（`ClaudeCodeRecord`）。
//! - Claude Code 的 `input_tokens` 排除缓存读取与缓存创建：适配器只记录三个输入分项，
//!   输入总量由投影按来源语义推出。
//! - `stream-json` 中同一 `message.id` 会因 thinking/text/tool_use 多块重复出现，流式中间块
//!   的用量只是部分值。`result` 事件按字段契约发布其事实（`docs/adapters.md` 1.2 节），每条
//!   消息的最后一次快照都作为消息事实发布；没有 `result` 事件时（会话重置处或 `--finalize`），
//!   按 `message.id` 保留最后一次快照并降级为 `completeness = Partial`。两种形态领取同一条上游
//!   消息，同一消息在其 Run 内只计一次。
//! - 仅将 `assistant` 内容块中的 `tool_use`（匹配 `user` 的 `tool_result`）计为真实工具调用，
//!   跳过 `thinking`、`text`、`system/init`、`rate_limit_event` 等非工具事件，绝不泄露本地路径或正文。
//! - 显式区分 `scope = RunSelf`（本轮顶层循环）与 `scope = RunTree`（含子 Agent 的用量）。
//! - 身份取自原生事件 `uuid`、`message.id` 与 `tool_use` ID；缺少原生 ID 的记录以源锚点
//!   （上游 `session_id` 或显式 `--source-anchor`）加逻辑记录序号标识，不含 producer 与字节偏移。

use std::collections::{BTreeMap, HashMap};

use serde::Deserialize;
use serde_json::Value;

use crate::schema::{
    Completeness, CostBasis, CounterStreamKey, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope,
    EventPayload, MetricMode, MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
};

use super::AnchorResolver;
use crate::identity::{
    CLAUDE_OTEL, CLAUDE_STREAM, ClaudeRecord, Disclosed, Locator, PublicAnchor, RecordKey,
    SummaryField, SummaryPart,
};

pub const SOURCE_NAME: &str = CLAUDE_OTEL;
pub const STREAM_JSON_SOURCE_NAME: &str = CLAUDE_STREAM;
pub const ADAPTER_VERSION: &str = "claude-code-0.4";

#[derive(Debug, Deserialize)]
pub struct ClaudeCodeRecord {
    #[serde(default)]
    pub event_id: Option<String>,
    /// Upstream session ID (OTel `session.id`), used as the source anchor.
    #[serde(default, alias = "session.id")]
    pub session_id: Option<String>,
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

use crate::adapters::parse_rfc3339_to_epoch_ms;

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
    usage: NormalizedUsage,
    raw_usage: Value,
    is_subagent: bool,
}

/// Locates one record: by its native ID, or by the source anchor and its
/// logical record ordinal.
fn locator(
    native: Option<&str>,
    anchor: &Result<PublicAnchor, String>,
    ordinal: usize,
) -> Result<Locator, String> {
    Ok(match native {
        Some(id) => Locator::Native(id.to_owned()),
        None => Locator::Ordinal {
            anchor: anchor.clone()?,
            ordinal: u64::try_from(ordinal).unwrap_or(u64::MAX),
        },
    })
}

fn tool_key(native: &str) -> RecordKey {
    RecordKey::ClaudeStream(ClaudeRecord::Tool(native.to_owned()))
}

/// Records of the turn that is still open: streamed assistant snapshots that
/// may still change, and tool calls without results. A terminal `result`
/// closes the turn it ends; `--finalize` closes the last open turn of a log
/// that stopped growing.
#[derive(Default)]
struct OpenTurn {
    tools: HashMap<String, PendingToolUse>,
    snapshots: Vec<FallbackAssistantMsg>,
    snapshot_index: HashMap<String, usize>,
}

impl OpenTurn {
    /// Keep only the last snapshot of each streamed message.
    fn observe_snapshot(&mut self, snapshot: FallbackAssistantMsg) {
        if let Some(&idx) = self.snapshot_index.get(&snapshot.message_id) {
            self.snapshots[idx] = snapshot;
        } else {
            self.snapshot_index
                .insert(snapshot.message_id.clone(), self.snapshots.len());
            self.snapshots.push(snapshot);
        }
    }

    /// A `result` ends the turn: calls still open will not receive their
    /// results. Returns the last snapshot of each message, which the result
    /// publishes as facts of its own where its turn usage does not count it.
    fn close_by_result(
        &mut self,
        ctx: &StreamContext<'_>,
    ) -> (Vec<FallbackAssistantMsg>, Vec<EventEnvelope>) {
        self.snapshot_index.clear();
        (
            std::mem::take(&mut self.snapshots),
            drain_open_tools(ctx, &mut self.tools),
        )
    }

    /// Publish what the open turn observed as partial records.
    fn finalize(mut self, ctx: &StreamContext<'_>) -> Vec<EventEnvelope> {
        let mut events: Vec<EventEnvelope> = std::mem::take(&mut self.snapshots)
            .into_iter()
            .map(|msg| ctx.unfinished_message(msg))
            .collect();
        events.extend(drain_open_tools(ctx, &mut self.tools));
        events
    }
}

/// What every record of one stream-json log shares.
struct StreamContext<'a> {
    run_id: &'a str,
    producer_instance_id: &'a str,
    anchor: Option<PublicAnchor>,
}

impl StreamContext<'_> {
    fn provenance(
        &self,
        scope: MetricScope,
        completeness: Completeness,
        gap_reason: Option<String>,
    ) -> Provenance {
        Provenance {
            source: STREAM_JSON_SOURCE_NAME.to_string(),
            producer_instance_id: self.producer_instance_id.to_string(),
            source_anchor: self.anchor.as_ref().map(ToString::to_string),
            metric_mode: MetricMode::Delta,
            scope,
            completeness,
            gap_reason,
            adapter_version: ADAPTER_VERSION.to_string(),
        }
    }

    /// The last snapshot of a message whose turn never reported a result.
    fn unfinished_message(&self, msg: FallbackAssistantMsg) -> EventEnvelope {
        // The native message ID identifies a request across its streamed chunks.
        let key = RecordKey::ClaudeStream(ClaudeRecord::Message(msg.message_id.clone()));
        let mut gap_reasons = vec!["missing_result_event"];
        if msg.timestamp_ms.is_none() {
            gap_reasons.push("missing_timestamp");
        }
        let scope = if msg.is_subagent {
            MetricScope::RunTree
        } else {
            MetricScope::RunSelf
        };
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: msg.event_uuid,
            run_id: self.run_id.to_string(),
            recorded_at_ms: msg.timestamp_ms,
            payload: EventPayload::RequestCompleted {
                request_id: key.entity(self.run_id),
                native_message_id: Some(msg.message_id),
                model_id: msg.model.clone(),
                raw_model_id: msg.model,
                effort: EffortTriple::default(),
                status: RunStatus::Succeeded,
                started_at_ms: msg.timestamp_ms,
                ended_at_ms: msg.timestamp_ms,
                request_latency_ms: None,
                run_duration_ms: None,
                run_api_duration_ms: None,
                usage: msg.usage,
                raw_usage: Some(Box::new(msg.raw_usage)),
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: self.provenance(
                    scope,
                    Completeness::Partial,
                    Some(gap_reasons.join(",")),
                ),
            },
        }
    }
}

/// The usage that a Claude Code record discloses. Claude Code reports input
/// in three disjoint categories and never an input total, so the total stays
/// undisclosed: the projection derives it under the partition semantics of
/// the source, after attribution ([`crate::usage::Bounds::close`]).
fn claude_usage(
    uncached: Option<u64>,
    cache_read: Option<u64>,
    cache_write: Option<u64>,
    output: Option<u64>,
    reasoning: Option<u64>,
) -> (NormalizedUsage, Value) {
    let usage = NormalizedUsage {
        input_tokens: None,
        uncached_input_tokens: uncached,
        cache_read_input_tokens: cache_read,
        cache_write_input_tokens: cache_write,
        output_tokens: output,
        reasoning_output_tokens: reasoning,
    };
    let raw_usage = serde_json::json!({
        "uncached_input_tokens": uncached,
        "cache_read_input_tokens": cache_read,
        "cache_creation_input_tokens": cache_write,
        "output_tokens": output,
        "reasoning_output_tokens": reasoning,
    });
    (usage, raw_usage)
}

/// One record of a stream summary (`result`) under the field contract of
/// Claude Code (adapters section 1.2):
///
/// - `usage` counts only the turn's top-level agent loop, as a delta;
/// - the last streamed usage of each message: of a subagent, which `usage`
///   does not count, and of the top-level loop, which proves field by field
///   a lower bound of `usage`;
/// - `model_usage_since_last_result` states each model's usage and cost
///   since the previous summary of the process, subagents included;
/// - `modelUsage` and `total_cost_usd` are running totals of the call,
///   subagents included, carried over when a session resumes; they are
///   published as cumulative readings beside any delta, each under a fact
///   of its own;
/// - the timestamp, `duration_ms` and `duration_api_ms` are kept as stated.
struct SummaryRecord {
    part: SummaryPart,
    /// `run_tree` for a message of a subagent.
    subagent: bool,
    /// The model of a message, which its identity does not name.
    model: Option<String>,
    usage: NormalizedUsage,
    raw_usage: Value,
    cost_usd: Option<f64>,
    ended_at_ms: Option<i64>,
    duration_ms: Option<u64>,
    api_duration_ms: Option<u64>,
}

impl SummaryRecord {
    fn new(part: SummaryPart) -> Self {
        Self {
            part,
            subagent: false,
            model: None,
            usage: NormalizedUsage::default(),
            raw_usage: Value::Null,
            cost_usd: None,
            ended_at_ms: None,
            duration_ms: None,
            api_duration_ms: None,
        }
    }

    /// The fields this record states, which its identity names.
    fn disclosed(&self) -> Disclosed {
        use SummaryField as F;
        let u = &self.usage;
        Disclosed::of(
            [
                (F::Uncached, u.uncached_input_tokens.is_some()),
                (F::CacheRead, u.cache_read_input_tokens.is_some()),
                (F::CacheWrite, u.cache_write_input_tokens.is_some()),
                (F::Output, u.output_tokens.is_some()),
                (F::Reasoning, u.reasoning_output_tokens.is_some()),
                (F::Cost, self.cost_usd.is_some()),
                (F::Timestamp, self.ended_at_ms.is_some()),
                (F::Duration, self.duration_ms.is_some()),
                (F::ApiDuration, self.api_duration_ms.is_some()),
            ]
            .into_iter()
            .filter_map(|(field, stated)| stated.then_some(field)),
        )
    }

    fn with_usage(mut self, (usage, raw): (NormalizedUsage, Value)) -> Self {
        self.usage = usage;
        self.raw_usage = raw;
        self
    }

    fn has_tokens(&self) -> bool {
        crate::usage::fields(&self.usage)
            .iter()
            .any(Option::is_some)
    }
}

/// The token usage a `modelUsage` entry states.
fn model_entry_usage(entry: &Value) -> (NormalizedUsage, Value) {
    let field = |name: &str| entry.get(name).and_then(Value::as_u64);
    claude_usage(
        field("inputTokens"),
        field("cacheReadInputTokens"),
        field("cacheCreationInputTokens"),
        field("outputTokens"),
        field("thinkingTokens"),
    )
}

/// The records of one stream summary, each stating only what upstream
/// discloses: one record per fact it states. A summary that discloses no
/// token field publishes no token record.
fn summary_records(obj: &Value, ts_ms: Option<i64>) -> Vec<SummaryRecord> {
    let mut out = Vec::new();
    if let Some(usage_obj) = obj.get("usage").and_then(Value::as_object) {
        let field = |name: &str| usage_obj.get(name).and_then(Value::as_u64);
        let turn = SummaryRecord::new(SummaryPart::Turn).with_usage(claude_usage(
            field("input_tokens"),
            field("cache_read_input_tokens"),
            field("cache_creation_input_tokens"),
            field("output_tokens"),
            usage_obj
                .get("output_tokens_details")
                .and_then(|d| d.get("thinking_tokens"))
                .and_then(Value::as_u64),
        ));
        if turn.has_tokens() {
            out.push(turn);
        }
    }
    // Per model: the delta since the previous summary, and the running
    // totals, each a fact of its own.
    for (name, part, at) in [
        (
            "model_usage_since_last_result",
            SummaryPart::Model as fn(String) -> SummaryPart,
            None,
        ),
        ("modelUsage", SummaryPart::ModelTotal, ts_ms),
    ] {
        let Some(models) = obj.get(name).and_then(Value::as_object) else {
            continue;
        };
        let mut entries: Vec<(&String, &Value)> = models.iter().collect();
        entries.sort_by(|a, b| a.0.cmp(b.0));
        for (model, entry) in entries {
            let mut record =
                SummaryRecord::new(part(model.clone())).with_usage(model_entry_usage(entry));
            record.cost_usd = entry.get("costUSD").and_then(Value::as_f64);
            if !record.has_tokens() && record.cost_usd.is_none() {
                continue;
            }
            // A reading is ordered by when it was written.
            record.ended_at_ms = at;
            out.push(record);
        }
    }
    if let Some(cost) = obj.get("total_cost_usd").and_then(Value::as_f64) {
        let mut record = SummaryRecord::new(SummaryPart::CostTotal);
        record.cost_usd = Some(cost);
        record.ended_at_ms = ts_ms;
        out.push(record);
    }
    let mut time = SummaryRecord::new(SummaryPart::Time);
    time.ended_at_ms = ts_ms;
    time.duration_ms = obj.get("duration_ms").and_then(Value::as_u64);
    time.api_duration_ms = obj.get("duration_api_ms").and_then(Value::as_u64);
    if !time.disclosed().is_empty() {
        out.push(time);
    }
    out
}

/// 解析 Claude Code OTel / SDK / CLI `stream-json` JSONL 记录，输出归一化后的契约 v2 事件。
///
/// `source_anchor` 仅在日志不含上游 `session_id` 时需要。`stream-json` 中仍在流式更新的
/// assistant 快照和未闭合的工具调用要等到 `result` 或 `finalize` 才发布，避免把可变的中间
/// 观测写成不可变记录。
pub fn parse_claude_code_jsonl(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    finalize: bool,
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

    if !is_stream_json {
        let anchor = resolve_anchor(SOURCE_NAME, source_anchor, None, &parsed_lines)?;
        return parse_flat_otel_records(run_id, producer_instance_id, &anchor, &parsed_lines);
    }
    // A conversation reset ends one upstream session and starts the one it
    // names: each part of the stream is a log of its own session, and the
    // session that was reset has ended.
    let mut events = Vec::new();
    let segments = reset_segments(&parsed_lines);
    let last = segments.len() - 1;
    for (k, (started_by, lines)) in segments.into_iter().enumerate() {
        let explicit = if k == 0 { source_anchor } else { None };
        let anchor = resolve_anchor(STREAM_JSON_SOURCE_NAME, explicit, started_by, lines)?;
        events.extend(parse_stream_json_events(
            run_id,
            producer_instance_id,
            &anchor,
            finalize || k < last,
            lines,
        )?);
    }
    Ok(events)
}

/// The anchor of one session's lines: every session ID they name, and the
/// ID a conversation reset gave the session, must agree.
fn resolve_anchor(
    source: &'static str,
    explicit: Option<&str>,
    started_by: Option<&str>,
    lines: &[(usize, Value)],
) -> Result<Result<PublicAnchor, String>, String> {
    let mut resolver = AnchorResolver::new(source, explicit);
    if let Some(native) = started_by {
        resolver.observe(native)?;
    }
    for (_, val) in lines {
        if let Some(native) = val
            .get("session_id")
            .or_else(|| val.get("session.id"))
            .and_then(Value::as_str)
        {
            resolver.observe(native)?;
        }
    }
    Ok(resolver.public())
}

/// The lines of each session in a stream, split after every conversation
/// reset that names the session it starts, with that session's ID.
/// The lines of one session, with the ID a conversation reset gave it.
type Segment<'a> = (Option<&'a str>, &'a [(usize, Value)]);

fn reset_segments(lines: &[(usize, Value)]) -> Vec<Segment<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut started_by = None;
    for (k, (_, val)) in lines.iter().enumerate() {
        let next = (val.get("type").and_then(Value::as_str) == Some("conversation_reset"))
            .then(|| val.get("new_conversation_id").and_then(Value::as_str))
            .flatten()
            .filter(|id| !id.is_empty());
        if let Some(next) = next {
            // The reset itself states nothing to record.
            out.push((started_by, &lines[start..k]));
            start = k + 1;
            started_by = Some(next);
        }
    }
    out.push((started_by, &lines[start..]));
    out
}

/// Publish the tool calls still open as partial records. They share the
/// identity of their closed form, so a result that still arrives later is
/// reported as a conflict instead of being swallowed.
fn drain_open_tools(
    ctx: &StreamContext<'_>,
    pending_tools: &mut HashMap<String, PendingToolUse>,
) -> Vec<EventEnvelope> {
    let mut open: Vec<PendingToolUse> = pending_tools.drain().map(|(_, tool)| tool).collect();
    open.sort_by_key(|t| t.offset);
    open.into_iter()
        .map(|tool| EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: tool_key(&tool.id).encode(),
            native_event_id: Some(tool.id.clone()),
            run_id: ctx.run_id.to_string(),
            recorded_at_ms: tool.started_at_ms,
            payload: EventPayload::ToolCallCompleted {
                tool_call_id: tool_key(&tool.id).entity(ctx.run_id),
                native_item_id: Some(tool.id),
                request_id: None,
                parent_tool_call_id: None,
                tool_name: tool.name,
                tool_category: "claude_tool".to_string(),
                status: ToolStatus::Cancelled,
                attempt_count: 1,
                started_at_ms: tool.started_at_ms,
                ended_at_ms: None,
                provenance: ctx.provenance(
                    MetricScope::RunSelf,
                    Completeness::Partial,
                    Some("missing_tool_result".to_string()),
                ),
            },
        })
        .collect()
}

fn parse_stream_json_events(
    run_id: &str,
    producer_instance_id: &str,
    anchor: &Result<PublicAnchor, String>,
    finalize: bool,
    lines: &[(usize, Value)],
) -> Result<Vec<EventEnvelope>, String> {
    let mut events = Vec::new();
    let mut turn = OpenTurn::default();
    let ctx = StreamContext {
        run_id,
        producer_instance_id,
        anchor: anchor.as_ref().ok().cloned(),
    };
    let public_anchor = ctx.anchor.as_ref().map(ToString::to_string);

    for (ordinal, (current_offset, obj)) in lines.iter().enumerate() {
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
                                turn.tools.insert(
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
                        let (usage, raw_usage) = claude_usage(
                            usage_obj.get("input_tokens").and_then(Value::as_u64),
                            usage_obj
                                .get("cache_read_input_tokens")
                                .and_then(Value::as_u64),
                            usage_obj
                                .get("cache_creation_input_tokens")
                                .and_then(Value::as_u64),
                            usage_obj.get("output_tokens").and_then(Value::as_u64),
                            usage_obj
                                .get("output_tokens_details")
                                .and_then(|d| d.get("thinking_tokens"))
                                .and_then(Value::as_u64),
                        );
                        usage.validate_subset_invariants()?;
                        let model = msg
                            .get("model")
                            .and_then(Value::as_str)
                            .unwrap_or("unknown")
                            .to_string();
                        turn.observe_snapshot(FallbackAssistantMsg {
                            message_id: msg_id.to_string(),
                            event_uuid: obj
                                .get("uuid")
                                .and_then(Value::as_str)
                                .map(ToOwned::to_owned),
                            model,
                            timestamp_ms: ts_ms,
                            usage,
                            raw_usage,
                            is_subagent,
                        });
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
                            && let Some(tool) = turn.tools.remove(tool_use_id)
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
                                schema_version: EVENT_SCHEMA_VERSION,
                                ingest_event_id: tool_key(&tool.id).encode(),
                                native_event_id: Some(tool.id.clone()),
                                run_id: run_id.to_string(),
                                recorded_at_ms: ts_ms,
                                payload: EventPayload::ToolCallCompleted {
                                    tool_call_id: tool_key(&tool.id).entity(run_id),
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
                                        source_anchor: public_anchor.clone(),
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
                // A terminal result ends the turn it reports.
                let (snapshots, open_tools) = turn.close_by_result(&ctx);
                events.extend(open_tools);
                let event_uuid = obj
                    .get("uuid")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let located = locator(event_uuid.as_deref(), anchor, ordinal)?;
                let status = if obj
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                {
                    RunStatus::Failed
                } else {
                    RunStatus::Succeeded
                };
                let mut records = summary_records(obj, ts_ms);
                // Every message the turn streamed is a fact of the summary,
                // under the identity of its upstream message whichever way
                // its turn ends. The turn's usage leaves out subagents: the
                // messages they streamed are what the summary proves of
                // them. A top-level message proves, field by field, what the
                // turn's usage may leave undisclosed.
                records.extend(snapshots.into_iter().map(|msg| {
                    let mut record = SummaryRecord::new(SummaryPart::Message(msg.message_id))
                        .with_usage((msg.usage, msg.raw_usage));
                    record.subagent = msg.is_subagent;
                    record.model = Some(msg.model);
                    record
                }));
                for record in records {
                    record.usage.validate_subset_invariants()?;
                    let fields = record.disclosed();
                    let cumulative = record.part.is_cumulative();
                    let counter_stream = if cumulative {
                        let mut dims = BTreeMap::new();
                        let metric = match &record.part {
                            SummaryPart::ModelTotal(model) => {
                                dims.insert("model".to_owned(), model.clone());
                                "claude_code.result.model_usage"
                            }
                            _ => "claude_code.result.total_cost",
                        };
                        let owner = anchor.clone()?.to_string();
                        Some(Box::new(CounterStreamKey {
                            source: STREAM_JSON_SOURCE_NAME.to_string(),
                            source_anchor: owner.clone(),
                            scope: "run_tree".to_string(),
                            owner_id: owner,
                            metric_name: metric.to_string(),
                            dimensions_canonical: dims,
                            counter_start_time: "0".to_string(),
                        }))
                    } else {
                        None
                    };
                    let model_id = match &record.part {
                        SummaryPart::Model(model) | SummaryPart::ModelTotal(model) => model.clone(),
                        _ => record.model.clone().unwrap_or_else(|| "unknown".to_owned()),
                    };
                    let scope = match record.part {
                        SummaryPart::Turn => MetricScope::RunSelf,
                        SummaryPart::Message(_) if !record.subagent => MetricScope::RunSelf,
                        _ => MetricScope::RunTree,
                    };
                    // A cumulative reading of a summary never states where
                    // its counter started: a resumed session carries the
                    // totals of earlier processes.
                    let (completeness, gap_reason) = if cumulative {
                        (
                            Completeness::Partial,
                            Some("unknown_initial_baseline".to_string()),
                        )
                    } else {
                        (Completeness::Complete, None)
                    };
                    let key = RecordKey::ClaudeStream(ClaudeRecord::Summary {
                        locator: located.clone(),
                        part: record.part.clone(),
                        fields,
                    });
                    events.push(EventEnvelope {
                        schema_version: EVENT_SCHEMA_VERSION,
                        ingest_event_id: key.encode(),
                        native_event_id: event_uuid.clone(),
                        run_id: run_id.to_string(),
                        recorded_at_ms: record.ended_at_ms,
                        payload: EventPayload::RequestCompleted {
                            request_id: key.entity(run_id),
                            native_message_id: None,
                            raw_model_id: model_id.clone(),
                            model_id,
                            effort: EffortTriple::default(),
                            status,
                            started_at_ms: None,
                            ended_at_ms: record.ended_at_ms,
                            request_latency_ms: None,
                            run_duration_ms: record.duration_ms,
                            run_api_duration_ms: record.api_duration_ms,
                            usage: record.usage,
                            raw_usage: (!record.raw_usage.is_null())
                                .then(|| Box::new(record.raw_usage)),
                            cost_usd: record.cost_usd,
                            cost_basis: record.cost_usd.map(|_| CostBasis::SdkEstimated),
                            counter_stream,
                            provenance: Provenance {
                                source: STREAM_JSON_SOURCE_NAME.to_string(),
                                producer_instance_id: producer_instance_id.to_string(),
                                source_anchor: public_anchor.clone(),
                                metric_mode: if cumulative {
                                    MetricMode::CumulativeSnapshot
                                } else {
                                    MetricMode::Delta
                                },
                                scope,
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

    // A growing log publishes nothing mutable. Once it stops growing, the
    // open turn keeps its last snapshots and open tools as partial records.
    if finalize {
        events.extend(turn.finalize(&ctx));
    }

    Ok(events)
}

fn parse_flat_otel_records(
    run_id: &str,
    producer_instance_id: &str,
    anchor: &Result<PublicAnchor, String>,
    lines: &[(usize, Value)],
) -> Result<Vec<EventEnvelope>, String> {
    let mut events = Vec::new();
    let public_anchor = anchor.as_ref().ok().map(ToString::to_string);

    for (ordinal, (current_offset, val)) in lines.iter().enumerate() {
        let rec: ClaudeCodeRecord = serde_json::from_value(val.clone())
            .map_err(|err| format!("Claude Code JSONL 偏移 {current_offset} 解析失败: {err}"))?;

        let (usage, raw_usage) = claude_usage(
            rec.uncached_input_tokens,
            rec.cache_read_input_tokens,
            rec.cache_creation_input_tokens,
            rec.output_tokens,
            rec.reasoning_output_tokens,
        );
        usage.validate_subset_invariants()?;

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
                source_anchor: anchor.clone()?.to_string(),
                scope: if rec.includes_subagents {
                    "run_tree".to_string()
                } else {
                    "run_self".to_string()
                },
                // The upstream session owns the counter; the ART session is attribution only.
                owner_id: anchor.clone()?.to_string(),
                metric_name: "claude_code.token.usage".to_string(),
                dimensions_canonical: dims,
                counter_start_time: rec.start_time_unix_nano.unwrap_or_else(|| "0".to_string()),
            }))
        } else {
            None
        };

        // A delta naming only its message is keyed by the message, so a trimmed copy
        // of the log still finds the same record.
        let key = RecordKey::ClaudeOtel(match (&rec.event_id, &rec.message_id) {
            (None, Some(message)) if !rec.is_cumulative => ClaudeRecord::Message(message.clone()),
            (event, _) => ClaudeRecord::Event {
                locator: locator(event.as_deref(), anchor, ordinal)?,
            },
        });
        let ingest_event_id = key.encode();
        let request_id = key.entity(run_id);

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
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id,
            native_event_id: rec.event_id,
            run_id: run_id.to_string(),
            recorded_at_ms: rec.ended_at_ms,
            payload: EventPayload::RequestCompleted {
                request_id,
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
                run_duration_ms: None,
                run_api_duration_ms: None,
                usage,
                raw_usage: Some(Box::new(raw_usage)),
                cost_usd: rec.estimated_cost_usd,
                cost_basis: rec.estimated_cost_usd.map(|_| CostBasis::SdkEstimated),
                counter_stream,
                provenance: Provenance {
                    source: SOURCE_NAME.to_string(),
                    producer_instance_id: producer_instance_id.to_string(),
                    source_anchor: public_anchor.clone(),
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
