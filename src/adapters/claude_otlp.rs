//! Claude Code OTel 日志适配器（`adapter_version = "claude-code-otlp-0.1"`）。
//!
//! 契约见 `docs/sources/claude_code_otlp.md`：
//! - 输入是 OTLP/JSON 行文件，每行一个 `ExportLogsServiceRequest`；其他信号的行跳过并计数。
//! - 以 scope `com.anthropic.claude_code.events` 与 `service.name` 识别记录；引擎版本取
//!   事件属性 `app.version`，支持范围从 2.1.335 起。账号类属性一律不读。
//! - 锚点是 `session.id`，摘要取会话转录的命名空间；一个文件可含多个会话，导入只读一个。
//! - `api_request` 与 `api_error` 是请求，`tool_result` 与被拒绝的 `tool_decision` 是工具。
//! - 范围导入按请求的 `event.timestamp` 选择；工具随它声明的请求，未声明请求的工具自成
//!   单元；声明的请求不在文件中的工具一直等待，`--finalize` 也不发布。
//! - `event.sequence` 只作诊断线索，从不证明送达完整。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::{Map, Value};

use super::claude_transcript::Pending;
use super::parse_rfc3339_to_epoch_ms;
use crate::identity::{CLAUDE_OTLP, OtlpRecord, PublicAnchor, RecordKey};
use crate::schema::{
    Completeness, CostBasis, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload,
    MetricMode, MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
};

pub const SOURCE_NAME: &str = CLAUDE_OTLP;
pub const ADAPTER_VERSION: &str = "claude-code-otlp-0.1";
/// The oldest Claude Code engine this source supports.
pub const MIN_ENGINE: (u64, u64, u64) = (2, 1, 335);
/// The instrumentation scope of Claude Code log events.
pub const EVENT_SCOPE: &str = "com.anthropic.claude_code.events";
/// The `service.name` values of Claude Code: terminal, `-p` and SDK, and
/// Desktop.
pub const SERVICE_NAMES: [&str; 2] = ["claude-code", "claude-code-desktop"];

/// Which requests an import selects, and whether the file has stopped
/// growing.
#[derive(Clone, Copy, Debug, Default)]
pub struct OtlpFilter {
    /// The earliest start point selected, inclusive.
    pub since_ms: Option<i64>,
    /// The latest start point selected, inclusive.
    pub until_ms: Option<i64>,
    pub finalize: bool,
}

impl OtlpFilter {
    fn selects(&self, at: i64) -> bool {
        self.since_ms.is_none_or(|since| at >= since)
            && self.until_ms.is_none_or(|until| at <= until)
    }
}

/// What an import reports beside its records.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Diagnostics {
    /// Lines of other OTLP signals, which are not read.
    pub skipped_signal_lines: usize,
    /// Event numbers that a process skipped or repeated, across the file:
    /// a hint of lost events, never a coverage verdict.
    pub suspected_lost_events: u64,
    /// Requests that state neither `request_id` nor `client_request_id`.
    pub unidentified_requests: usize,
    /// Tools whose request never arrived, left unpublished by `--finalize`.
    pub orphan_tools: usize,
}

/// What one import of an OTel log publishes, and what it leaves pending.
#[derive(Debug, Default)]
pub struct Parsed {
    pub preview: super::preview::Evidence,
    pub events: Vec<EventEnvelope>,
    pub pending: Pending,
    pub diagnostics: Diagnostics,
}

fn foreign(line: usize, what: &str) -> String {
    format!(
        "第 {line} 行不是 Claude Code OTel 日志事件（{what}），无法按 OTel 日志导入 (unsupported_claude_code_log)"
    )
}

/// The value of an OTLP `AnyValue`, as JSON.
fn any_value(value: &Value) -> Value {
    let Some(object) = value.as_object() else {
        return Value::Null;
    };
    if let Some(text) = object.get("stringValue") {
        return text.clone();
    }
    if let Some(flag) = object.get("boolValue") {
        return flag.clone();
    }
    if let Some(number) = object.get("intValue") {
        // OTLP/JSON writes a 64-bit integer as a string or as a number.
        return match number {
            Value::String(text) => text
                .parse::<i64>()
                .map_or_else(|_| number.clone(), Value::from),
            other => other.clone(),
        };
    }
    if let Some(number) = object.get("doubleValue") {
        return number.clone();
    }
    if let Some(array) = object.get("arrayValue") {
        return Value::Array(
            array
                .get("values")
                .and_then(Value::as_array)
                .map(|values| values.iter().map(any_value).collect())
                .unwrap_or_default(),
        );
    }
    Value::Null
}

fn attributes(list: Option<&Value>) -> Map<String, Value> {
    list.and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let key = item.get("key")?.as_str()?;
                    Some((
                        key.to_owned(),
                        item.get("value").map_or(Value::Null, any_value),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// One log event of Claude Code.
#[derive(Clone, Debug, PartialEq)]
struct Event {
    line: usize,
    name: String,
    session: String,
    at_ms: i64,
    sequence: u64,
    attrs: Map<String, Value>,
}

impl Event {
    fn text(&self, key: &str) -> Option<&str> {
        self.attrs
            .get(key)
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
    }

    fn number(&self, key: &str) -> Option<f64> {
        match self.attrs.get(key)? {
            Value::Number(n) => n.as_f64(),
            Value::String(text) => text.parse().ok(),
            _ => None,
        }
    }

    fn count(&self, key: &str) -> Option<u64> {
        match self.attrs.get(key)? {
            Value::Number(n) => n.as_u64(),
            Value::String(text) => text.parse().ok(),
            _ => None,
        }
    }

    fn scope(&self) -> MetricScope {
        if self.text("agent_id").is_some() {
            MetricScope::RunTree
        } else {
            MetricScope::RunSelf
        }
    }

    /// When the event's call started: its time less its duration.
    fn started_at_ms(&self) -> Option<i64> {
        let duration = i64::try_from(self.count("duration_ms")?).ok()?;
        self.at_ms.checked_sub(duration)
    }
}

fn engine(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.').map(|part| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u64>().ok()
    });
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// Read every log event of a file of OTLP/JSON lines, judging the whole
/// file.
fn read_events(raw: &str, diagnostics: &mut Diagnostics) -> Result<Vec<Event>, String> {
    let mut events = Vec::new();
    for (idx, line) in raw.lines().enumerate() {
        let line_no = idx + 1;
        if line.trim().is_empty() {
            continue;
        }
        let doc: Value = serde_json::from_str(line)
            .map_err(|err| format!("第 {line_no} 行不是 JSON: {err} (invalid_json)"))?;
        let Some(resource_logs) = doc.get("resourceLogs") else {
            if doc.get("resourceMetrics").is_some() || doc.get("resourceSpans").is_some() {
                diagnostics.skipped_signal_lines += 1;
                continue;
            }
            return Err(foreign(line_no, "缺少 resourceLogs"));
        };
        for resource_log in resource_logs.as_array().into_iter().flatten() {
            let resource = attributes(
                resource_log
                    .get("resource")
                    .and_then(|r| r.get("attributes")),
            );
            let service = resource.get("service.name").and_then(Value::as_str);
            for scope_log in resource_log
                .get("scopeLogs")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                let scope = scope_log
                    .get("scope")
                    .and_then(|s| s.get("name"))
                    .and_then(Value::as_str);
                for record in scope_log
                    .get("logRecords")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                {
                    if scope != Some(EVENT_SCOPE)
                        || !service.is_some_and(|s| SERVICE_NAMES.contains(&s))
                    {
                        return Err(foreign(
                            line_no,
                            &format!(
                                "scope `{}`、service.name `{}`",
                                scope.unwrap_or("缺失"),
                                service.unwrap_or("缺失")
                            ),
                        ));
                    }
                    events.push(event_of(line_no, record)?);
                }
            }
        }
    }
    Ok(events)
}

fn event_of(line: usize, record: &Value) -> Result<Event, String> {
    let attrs = attributes(record.get("attributes"));
    let text = |key: &str| {
        attrs
            .get(key)
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
    };
    let name = text("event.name").ok_or_else(|| foreign(line, "缺少 event.name"))?;
    let at_ms = text("event.timestamp")
        .and_then(parse_rfc3339_to_epoch_ms)
        .ok_or_else(|| foreign(line, "缺少 event.timestamp"))?;
    let sequence = match attrs.get("event.sequence") {
        Some(Value::Number(n)) => n.as_u64(),
        Some(Value::String(t)) => t.parse().ok(),
        _ => None,
    }
    .ok_or_else(|| foreign(line, "缺少 event.sequence"))?;
    let session = text("session.id").ok_or_else(|| {
        format!(
            "第 {line} 行的 `{name}` 事件缺少 session.id，请勿设置 OTEL_METRICS_INCLUDE_SESSION_ID=false (missing_session_id)"
        )
    })?;
    let version = text("app.version").ok_or_else(|| {
        format!(
            "第 {line} 行的 `{name}` 事件缺少 app.version，采集时须设置 OTEL_METRICS_INCLUDE_VERSION=true (missing_engine_version)"
        )
    })?;
    if engine(version).is_none_or(|v| v < MIN_ENGINE) {
        let (a, b, c) = MIN_ENGINE;
        return Err(format!(
            "第 {line} 行由 Claude Code 引擎 {version} 写出，支持范围从 {a}.{b}.{c} 起 (unsupported_engine_version)"
        ));
    }
    Ok(Event {
        line,
        name: name.trim_start_matches("claude_code.").to_owned(),
        session: session.to_owned(),
        at_ms,
        sequence,
        attrs,
    })
}

/// Event numbers that each process seems to skip or repeat, per session in
/// time order. A smaller number starts another process.
fn suspected_losses(events: &[Event]) -> u64 {
    let mut by_session: BTreeMap<&str, Vec<(i64, u64)>> = BTreeMap::new();
    for event in events {
        by_session
            .entry(&event.session)
            .or_default()
            .push((event.at_ms, event.sequence));
    }
    let mut lost = 0;
    for numbers in by_session.values_mut() {
        numbers.sort_unstable();
        for pair in numbers.windows(2) {
            let (previous, next) = (pair[0].1, pair[1].1);
            if next == previous {
                lost += 1;
            } else if next > previous + 1 {
                lost += next - previous - 1;
            }
        }
    }
    lost
}

/// Parse the events of one session from a file of OTLP/JSON lines.
///
/// # Errors
/// Fails before writes when the file holds a foreign record, an event
/// without `session.id` or `app.version`, an engine older than
/// [`MIN_ENGINE`], several sessions and no `--source-anchor`, two
/// different records under one identity, or a range that ends before it
/// starts.
pub fn parse(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    raw: &str,
    filter: &OtlpFilter,
) -> Result<Parsed, String> {
    super::claude_transcript::check_range(filter.since_ms, filter.until_ms)?;
    let mut diagnostics = Diagnostics::default();
    let mut events = read_events(raw, &mut diagnostics)?;
    // A resent batch repeats its events as they were: one event each.
    let mut unique: Vec<Event> = Vec::with_capacity(events.len());
    events.sort_by_key(|e| (e.at_ms, e.sequence, e.line));
    for event in events {
        let same = |seen: &Event| {
            seen.session == event.session
                && seen.sequence == event.sequence
                && seen.at_ms == event.at_ms
                && seen.name == event.name
                && seen.attrs == event.attrs
        };
        if !unique
            .iter()
            .rev()
            .take_while(|s| s.at_ms == event.at_ms)
            .any(same)
        {
            unique.push(event);
        }
    }
    diagnostics.suspected_lost_events = suspected_losses(&unique);

    let sessions: BTreeSet<&str> = unique.iter().map(|e| e.session.as_str()).collect();
    let session = match source_anchor {
        Some(explicit) => {
            if !sessions.is_empty() && !sessions.contains(explicit) {
                return Err(
                    "--source-anchor 与日志中的任何会话 ID 都不一致 (source_anchor_mismatch)"
                        .into(),
                );
            }
            Some(explicit.to_owned())
        }
        None if sessions.len() > 1 => {
            return Err(format!(
                "日志包含 {} 个会话，请用 --source-anchor 指定要导入的 session.id (multiple_source_anchors)",
                sessions.len()
            ));
        }
        None => sessions.iter().next().map(|s| (*s).to_owned()),
    };
    let Some(session) = session else {
        return Ok(Parsed {
            diagnostics,
            ..Parsed::default()
        });
    };
    let anchor = PublicAnchor::derive(SOURCE_NAME, &session);
    let ctx = Context {
        run_id,
        producer_instance_id,
        anchor: &anchor,
    };
    let selected: Vec<&Event> = unique.iter().filter(|e| e.session == session).collect();

    // Requests, by identity, and the request IDs they answer to.
    let mut requests: BTreeMap<String, (&Event, RecordKey)> = BTreeMap::new();
    let mut request_ids: HashMap<&str, String> = HashMap::new();
    for event in &selected {
        let key = match event.name.as_str() {
            "api_request" => event
                .text("request_id")
                .map(|id| OtlpRecord::Request(id.to_owned()))
                .or_else(|| {
                    event
                        .text("client_request_id")
                        .map(|id| OtlpRecord::ClientRequest(id.to_owned()))
                }),
            "api_error" => event
                .text("client_request_id")
                .map(|id| OtlpRecord::Error(id.to_owned()))
                .or_else(|| {
                    event
                        .text("request_id")
                        .map(|id| OtlpRecord::ErrorRequest(id.to_owned()))
                }),
            _ => continue,
        };
        let Some(key) = key.map(RecordKey::ClaudeOtlp) else {
            diagnostics.unidentified_requests += 1;
            continue;
        };
        let id = key.encode();
        if let Some((seen, _)) = requests.get(&id) {
            if seen.attrs != event.attrs {
                return Err(conflict(&id, seen.line, event.line));
            }
            continue;
        }
        if let Some(request_id) = event.text("request_id") {
            request_ids.entry(request_id).or_insert_with(|| id.clone());
        }
        requests.insert(id, (event, key));
    }

    // Tools, by `tool_use_id`: the result, else the decision.
    let mut results: BTreeMap<&str, &Event> = BTreeMap::new();
    let mut decisions: BTreeMap<&str, &Event> = BTreeMap::new();
    for event in &selected {
        let slot = match event.name.as_str() {
            "tool_result" => &mut results,
            "tool_decision" => &mut decisions,
            _ => continue,
        };
        let Some(id) = event.text("tool_use_id") else {
            continue;
        };
        if let Some(seen) = slot.get(id) {
            if seen.attrs != event.attrs {
                return Err(conflict(id, seen.line, event.line));
            }
            continue;
        }
        slot.insert(id, event);
    }

    let mut out = Vec::new();
    let mut pending = Pending::default();
    let mut preview = super::preview::Evidence::default();
    if !selected.is_empty() {
        preview.observe_session(&session);
    }
    for (event, key) in requests.values() {
        if filter.selects(event.at_ms) {
            preview.observe_version(event.text("app.version"));
            preview.time(Some(event.at_ms));
            out.push(ctx.request(event, key));
        }
    }
    let tool_ids: BTreeSet<&str> = results.keys().chain(decisions.keys()).copied().collect();
    for id in tool_ids {
        let result = results.get(id).copied();
        let decision = decisions.get(id).copied();
        let Some(first) = result.or(decision) else {
            continue;
        };
        let named = result
            .and_then(|e| e.text("request_id"))
            .or_else(|| decision.and_then(|e| e.text("request_id")));
        // A tool follows the request it names; a tool that names none is a
        // unit of its own, at its own time.
        let (start, request) = match named {
            None => (first.at_ms, None),
            Some(request_id) => match request_ids.get(request_id) {
                Some(request) => (requests[request].0.at_ms, Some(&requests[request].1)),
                None => {
                    // Its request has not arrived: no range selects it, and
                    // `--finalize` never does.
                    if filter.finalize {
                        diagnostics.orphan_tools += 1;
                    } else {
                        pending.pending_tools += 1;
                    }
                    continue;
                }
            },
        };
        if !filter.selects(start) {
            continue;
        }
        let rejected = decision.is_some_and(|d| d.text("decision") == Some("reject"));
        let status = match result {
            Some(result) => Some(if result.text("success") == Some("false") {
                ToolStatus::Failed
            } else {
                ToolStatus::Succeeded
            }),
            None if rejected => Some(ToolStatus::Cancelled),
            None if filter.finalize => Some(ToolStatus::Unknown),
            None => None,
        };
        match status {
            Some(status) => {
                out.push(ctx.tool(id, result.unwrap_or(first), result, status, request))
            }
            None => pending.pending_tools += 1,
        }
    }
    Ok(Parsed {
        preview,
        events: out,
        pending,
        diagnostics,
    })
}

fn conflict(id: &str, first: usize, second: usize) -> String {
    format!("第 {first} 行与第 {second} 行以同一身份 `{id}` 记载了不同内容 (conflicting_record)")
}

struct Context<'a> {
    run_id: &'a str,
    producer_instance_id: &'a str,
    anchor: &'a PublicAnchor,
}

impl Context<'_> {
    fn provenance(&self, scope: MetricScope, gaps: &[&str]) -> Provenance {
        Provenance {
            source: SOURCE_NAME.to_owned(),
            producer_instance_id: self.producer_instance_id.to_owned(),
            source_anchor: Some(self.anchor.to_string()),
            metric_mode: MetricMode::Delta,
            scope,
            completeness: if gaps.is_empty() {
                Completeness::Complete
            } else {
                Completeness::Partial
            },
            gap_reason: (!gaps.is_empty()).then(|| gaps.join(",")),
            adapter_version: ADAPTER_VERSION.to_owned(),
        }
    }

    fn request(&self, event: &Event, key: &RecordKey) -> EventEnvelope {
        let RecordKey::ClaudeOtlp(record) = key else {
            unreachable!("an OTel request has an OTel identity");
        };
        let native = match record {
            OtlpRecord::Request(id)
            | OtlpRecord::ClientRequest(id)
            | OtlpRecord::Error(id)
            | OtlpRecord::ErrorRequest(id)
            | OtlpRecord::Tool(id) => id.clone(),
        };
        let failed = matches!(record, OtlpRecord::Error(_) | OtlpRecord::ErrorRequest(_));
        let mut gaps = Vec::new();
        let (usage, raw_usage) = if failed {
            gaps.push("missing_usage");
            (NormalizedUsage::default(), None)
        } else {
            let usage = NormalizedUsage {
                input_tokens: None,
                uncached_input_tokens: event.count("input_tokens"),
                cache_read_input_tokens: event.count("cache_read_tokens"),
                cache_write_input_tokens: event.count("cache_creation_tokens"),
                output_tokens: event.count("output_tokens"),
                reasoning_output_tokens: None,
            };
            if [
                usage.uncached_input_tokens,
                usage.cache_read_input_tokens,
                usage.cache_write_input_tokens,
                usage.output_tokens,
            ]
            .iter()
            .any(Option::is_none)
            {
                gaps.push("missing_usage");
            }
            let raw = serde_json::json!({
                "input_tokens": usage.uncached_input_tokens,
                "cache_read_tokens": usage.cache_read_input_tokens,
                "cache_creation_tokens": usage.cache_write_input_tokens,
                "output_tokens": usage.output_tokens,
            });
            (usage, Some(Box::new(raw)))
        };
        let cost_usd = if failed {
            None
        } else {
            event
                .number("cost_usd")
                .filter(|c| c.is_finite() && *c >= 0.0)
        };
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(native),
            run_id: self.run_id.to_owned(),
            recorded_at_ms: Some(event.at_ms),
            payload: EventPayload::RequestCompleted {
                request_id: key.entity(self.run_id),
                native_message_id: None,
                raw_model_id: event.text("model").unwrap_or("unknown").to_owned(),
                effort: EffortTriple {
                    configured_effort: None,
                    requested_effort: event.text("effort").map(ToOwned::to_owned),
                    reported_effort: None,
                },
                status: if failed {
                    RunStatus::Failed
                } else {
                    RunStatus::Succeeded
                },
                started_at_ms: event.started_at_ms(),
                ended_at_ms: Some(event.at_ms),
                request_latency_ms: event.count("duration_ms"),
                run_duration_ms: None,
                run_api_duration_ms: None,
                usage,
                observed_usage: None,
                raw_usage,
                cost_basis: cost_usd.map(|_| CostBasis::SdkEstimated),
                cost_usd,
                counter_stream: None,
                provenance: self.provenance(event.scope(), &gaps),
            },
        }
    }

    fn tool(
        &self,
        id: &str,
        event: &Event,
        result: Option<&Event>,
        status: ToolStatus,
        request: Option<&RecordKey>,
    ) -> EventEnvelope {
        let key = RecordKey::ClaudeOtlp(OtlpRecord::Tool(id.to_owned()));
        let gaps: &[&str] = if status == ToolStatus::Unknown {
            &["missing_tool_result"]
        } else {
            &[]
        };
        let (started_at_ms, ended_at_ms) = match result {
            Some(result) => (result.started_at_ms(), Some(result.at_ms)),
            None => (None, None),
        };
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(id.to_owned()),
            run_id: self.run_id.to_owned(),
            recorded_at_ms: Some(event.at_ms),
            payload: EventPayload::ToolCallCompleted {
                tool_call_id: key.entity(self.run_id),
                native_item_id: Some(id.to_owned()),
                request_id: request.map(|r| r.entity(self.run_id)),
                parent_tool_call_id: None,
                tool_name: event.text("tool_name").unwrap_or("unknown").to_owned(),
                tool_category: "claude_tool".to_owned(),
                status,
                attempt_count: 1,
                started_at_ms,
                ended_at_ms,
                provenance: self.provenance(event.scope(), gaps),
            },
        }
    }
}
