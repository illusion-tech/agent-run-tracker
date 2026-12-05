//! Projection of a single Desktop rollout. Native IDs are transient join keys.
//! No free-form message, call input or result body enters an ART event.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde::Deserialize;
use serde_json::value::RawValue;

use crate::adapters::parse_rfc3339_to_epoch_ms;
use crate::redaction::looks_like_secret_token;
use crate::schema::{
    Completeness, EffortTriple, EventEnvelope, EventPayload, MetricMode, MetricScope,
    NormalizedUsage, Provenance, RunStatus, SCHEMA_VERSION, ToolStatus,
};

use super::totals::Totals;
use super::{CodexUsage, DesktopFilter, Diagnostics};

pub const SOURCE_NAME: &str = "codex_desktop_jsonl";
const ADAPTER_VERSION: &str = "codex-desktop-0.1";

#[derive(Deserialize)]
pub(super) struct Line<'a> {
    #[serde(rename = "type")]
    pub kind: Option<String>,
    ordinal: Option<u64>,
    timestamp_ms: Option<i64>,
    #[serde(borrow)]
    timestamp: Option<&'a RawValue>,
    #[serde(borrow)]
    payload: Option<&'a RawValue>,
    #[serde(default)]
    missing_initial_baseline: bool,
}

#[derive(Deserialize)]
struct Session {
    id: Option<String>,
    #[serde(default)]
    missing_initial_baseline: bool,
}

#[derive(Clone, Default, Deserialize)]
struct Context {
    turn_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

#[derive(Deserialize)]
struct Response {
    thread_id: Option<String>,
    turn_id: Option<String>,
    response_id: Option<String>,
    usage: Option<CodexUsage>,
}

#[derive(Deserialize)]
struct Item {
    #[serde(rename = "type")]
    kind: String,
    name: Option<String>,
    call_id: Option<String>,
    status: Option<String>,
    success: Option<bool>,
}

#[derive(Deserialize)]
struct Message<'a> {
    #[serde(rename = "type")]
    kind: String,
    #[serde(borrow)]
    info: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Counts {
    total_token_usage: Option<CodexUsage>,
}

fn decode<'a, T: Deserialize<'a>>(value: &'a RawValue, ordinal: u64) -> Result<T, String> {
    serde_json::from_str(value.get()).map_err(|_| format!("Codex Desktop 序号 {ordinal} 字段无效"))
}

// Only short symbolic metadata may leave the parser. In particular, an
// absolute or relative path, address or multiword command is never a label.
fn label(value: &str) -> Result<(), String> {
    let safe = !value.is_empty()
        && value.len() <= 128
        && !value.starts_with('.')
        && !looks_like_secret_token(value)
        && !value.as_bytes().windows(36).any(|w| {
            w.iter().enumerate().all(|(i, b)| {
                if matches!(i, 8 | 13 | 18 | 23) {
                    *b == b'-'
                } else {
                    b.is_ascii_hexdigit()
                }
            })
        })
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    if !safe {
        return Err("Codex Desktop 名称或生产者标识不安全".into());
    }
    Ok(())
}

#[derive(Clone, Copy)]
struct Position {
    ordinal: u64,
    ms: Option<i64>,
}

struct Call {
    at: Position,
    name: String,
    kind: String,
}

pub(super) struct Rollout<'a> {
    run: &'a str,
    producer: &'a str,
    filter: &'a DesktopFilter,
    first: Option<u64>,
    last: Option<u64>,
    numbered: Option<bool>,
    recognized: bool,
    resumed: bool,
    session: Option<String>,
    thread: Option<String>,
    context: Context,
    contexts: HashMap<String, Context>,
    responses: HashMap<String, NormalizedUsage>,
    calls: BTreeMap<String, Call>,
    call_ids: HashSet<String>,
    totals: Totals,
}

impl<'a> Rollout<'a> {
    pub(super) fn new(run: &'a str, producer: &'a str, filter: &'a DesktopFilter) -> Self {
        Self {
            run,
            producer,
            filter,
            first: None,
            last: None,
            numbered: None,
            recognized: false,
            resumed: false,
            session: None,
            thread: None,
            context: Context::default(),
            contexts: HashMap::new(),
            responses: HashMap::new(),
            calls: BTreeMap::new(),
            call_ids: HashSet::new(),
            totals: Totals::default(),
        }
    }

    pub(super) fn recognized(&self) -> bool {
        self.recognized
    }

    pub(super) fn note_position(&mut self, line: &Line<'_>, index: u64) -> Result<u64, String> {
        let ordinal = line.ordinal.unwrap_or(index);
        if self.numbered.is_some_and(|v| v != line.ordinal.is_some())
            || self.last.is_some_and(|last| ordinal <= last)
        {
            return Err("Codex Desktop ordinal 必须全程存在且严格递增，或全程省略".into());
        }
        self.numbered = Some(line.ordinal.is_some());
        self.first.get_or_insert(ordinal);
        self.last = Some(ordinal);
        Ok(ordinal)
    }

    pub(super) fn read(
        &mut self,
        line: Line<'_>,
        index: u64,
        events: &mut Vec<EventEnvelope>,
    ) -> Result<(), String> {
        let ordinal = self.note_position(&line, index)?;
        let kind = line.kind.as_deref().unwrap_or_default();
        let past_end = self.filter.to_ordinal.is_some_and(|max| ordinal > max);
        let selected = !past_end && ordinal >= self.filter.from_ordinal.unwrap_or(0);
        self.resumed |= line.missing_initial_baseline;
        if !self.recognized {
            label(self.producer)?;
            self.recognized = matches!(
                kind,
                "session_meta"
                    | "turn_context"
                    | "token_usage_record"
                    | "compacted"
                    | "world_state"
            );
        }
        // A result can arrive after the upper bound. It belongs to its call.
        if past_end && self.recognized && (kind != "response_item" || self.calls.is_empty()) {
            return Ok(());
        }
        let payload = line
            .payload
            .filter(|p| p.get().starts_with('{'))
            .ok_or_else(|| format!("Codex Desktop 序号 {ordinal} 缺少对象 payload"))?;
        let at = Position {
            ordinal,
            ms: line.timestamp_ms.or_else(|| {
                let raw = line.timestamp?.get();
                parse_rfc3339_to_epoch_ms(raw.strip_prefix('"')?.strip_suffix('"')?)
            }),
        };
        match kind {
            "session_meta" => {
                let session: Session = decode(payload, ordinal)?;
                self.resumed |= session.missing_initial_baseline;
                check_session(&mut self.session, session.id, self.producer)?;
            }
            "turn_context" => {
                self.context = decode(payload, ordinal)?;
                if let Some(id) = &self.context.turn_id {
                    self.contexts.insert(id.clone(), self.context.clone());
                }
            }
            "token_usage_record" => {
                events.extend(self.response(at, decode(payload, ordinal)?, selected)?)
            }
            "event_msg" => events.extend(self.message(at, decode(payload, ordinal)?, selected)?),
            "response_item" => events.extend(self.item(at, decode(payload, ordinal)?, selected)?),
            _ => {}
        }
        Ok(())
    }

    fn response(
        &mut self,
        at: Position,
        response: Response,
        selected: bool,
    ) -> Result<Option<EventEnvelope>, String> {
        let ordinal = at.ordinal;
        check_session(&mut self.thread, response.thread_id, self.producer)?;
        let usage: NormalizedUsage = response.usage.unwrap_or_default().into();
        usage.validate_subset_invariants()?;
        let mut gaps = Vec::new();
        if let Some(id) = response.response_id.filter(|id| !id.is_empty()) {
            if let Some(seen) = self.responses.get(&id) {
                if seen != &usage {
                    return Err(format!("Codex Desktop 序号 {ordinal} 重复响应的用量冲突"));
                }
                return Ok(None);
            }
            self.responses.insert(id, usage.clone());
        } else {
            gaps.push("missing_response_id");
        }
        self.totals.account(&usage)?;
        if selected {
            gaps.push("missing_request_latency");
            let unknown = Context::default();
            let context = match &response.turn_id {
                Some(id) if self.context.turn_id.is_some() => {
                    self.contexts.get(id).unwrap_or(&unknown)
                }
                _ => &self.context,
            };
            return self
                .usage_event(at, usage, context, MetricScope::Request, gaps)
                .map(Some);
        }
        Ok(None)
    }

    fn message(
        &mut self,
        at: Position,
        msg: Message<'_>,
        selected: bool,
    ) -> Result<Option<EventEnvelope>, String> {
        let ordinal = at.ordinal;
        self.recognized |= matches!(
            msg.kind.as_str(),
            "token_count"
                | "task_started"
                | "task_complete"
                | "turn_aborted"
                | "user_message"
                | "agent_message"
                | "agent_reasoning"
        );
        if msg.kind == "token_count"
            && let Some(info) = msg.info
            && let Some(total) = decode::<Counts>(info, ordinal)?.total_token_usage
        {
            let fresh = self.first == Some(0)
                && self.filter.from_ordinal.unwrap_or(0) == 0
                && (self.numbered == Some(true) || self.session.is_some())
                && !self.resumed;
            if let Some((delta, missing)) = self.totals.snapshot(total.into(), fresh, selected)? {
                let mut gaps = vec!["missing_response_records"];
                if missing {
                    gaps.push("missing_initial_baseline");
                }
                return self
                    .usage_event(at, delta, &self.context, MetricScope::RunSelf, gaps)
                    .map(Some);
            }
        }
        Ok(None)
    }

    fn item(
        &mut self,
        at: Position,
        item: Item,
        selected: bool,
    ) -> Result<Option<EventEnvelope>, String> {
        let ordinal = at.ordinal;
        match item.kind.as_str() {
            "message" | "reasoning" => self.recognized = true,
            "function_call" | "custom_tool_call" => {
                self.recognized = true;
                let id = item
                    .call_id
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| format!("Codex Desktop 序号 {ordinal} 缺少 call_id"))?;
                if !self.call_ids.insert(id.clone()) {
                    return Err(format!("Codex Desktop 序号 {ordinal} 调用标识冲突"));
                }
                if !selected {
                    return Ok(None);
                }
                let name = item.name.unwrap_or_else(|| item.kind.clone());
                label(&name)?;
                let call = Call {
                    at,
                    name,
                    kind: item.kind,
                };
                self.calls.insert(id, call);
            }
            "function_call_output" | "custom_tool_call_output" => {
                self.recognized = true;
                if selected
                    && item
                        .call_id
                        .as_ref()
                        .is_none_or(|id| !self.call_ids.contains(id))
                {
                    return Err(format!(
                        "Codex Desktop 序号 {ordinal} 工具结果缺少对应调用，请保留日志前缀"
                    ));
                }
                if let Some(call) = item.call_id.as_ref().and_then(|id| self.calls.remove(id)) {
                    if item.kind.strip_suffix("_output") != Some(call.kind.as_str()) {
                        return Err(format!("Codex Desktop 序号 {ordinal} 工具结果类型冲突"));
                    }
                    return Ok(Some(self.tool_event(call, Some((at, item)))));
                }
            }
            _ => {}
        }
        Ok(None)
    }

    fn id(&self, at: Position) -> String {
        format!("{SOURCE_NAME}:{}:ord:{}", self.producer, at.ordinal)
    }

    fn envelope(&self, at: Position, payload: EventPayload) -> EventEnvelope {
        EventEnvelope {
            schema_version: SCHEMA_VERSION,
            ingest_event_id: self.id(at),
            native_event_id: None,
            run_id: self.run.to_owned(),
            recorded_at_ms: at.ms,
            payload,
        }
    }

    fn provenance(&self, scope: MetricScope, gaps: &[&str]) -> Provenance {
        Provenance {
            source: SOURCE_NAME.into(),
            producer_instance_id: self.producer.to_owned(),
            metric_mode: MetricMode::Delta,
            scope,
            completeness: if gaps.is_empty() {
                Completeness::Complete
            } else {
                Completeness::Partial
            },
            gap_reason: (!gaps.is_empty()).then(|| gaps.join(",")),
            adapter_version: ADAPTER_VERSION.into(),
        }
    }

    fn usage_event(
        &self,
        at: Position,
        usage: NormalizedUsage,
        context: &Context,
        scope: MetricScope,
        mut gaps: Vec<&str>,
    ) -> Result<EventEnvelope, String> {
        let raw = context.model.as_deref().unwrap_or("unknown");
        label(raw.strip_prefix("openai/").unwrap_or(raw))?;
        if let Some(effort) = &context.effort {
            label(effort)?;
        }
        if raw == "unknown" {
            gaps.push("missing_model");
        }
        if usage.input_tokens.is_none() || usage.output_tokens.is_none() {
            gaps.push("missing_usage");
        }
        if at.ms.is_none() {
            gaps.push("missing_timestamp");
        }
        Ok(self.envelope(
            at,
            EventPayload::RequestCompleted {
                request_id: format!("{}:{}", self.run, self.id(at)),
                native_message_id: None,
                model_id: if raw.starts_with("gpt-") {
                    format!("openai/{raw}")
                } else {
                    raw.to_owned()
                },
                raw_model_id: raw.to_owned(),
                effort: EffortTriple {
                    configured_effort: context.effort.clone(),
                    ..EffortTriple::default()
                },
                status: RunStatus::Succeeded,
                started_at_ms: None,
                ended_at_ms: at.ms,
                request_latency_ms: None,
                run_api_duration_ms: None,
                usage,
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: self.provenance(scope, &gaps),
            },
        ))
    }

    fn tool_event(&self, call: Call, result: Option<(Position, Item)>) -> EventEnvelope {
        let mut gaps = Vec::new();
        // "completed" on a response item describes model generation. Only an
        // explicit outcome on the result is evidence of tool success/failure.
        let (end, status) = if let Some((at, item)) = result {
            let status = match (item.status.as_deref(), item.success) {
                (Some("timeout" | "timed_out"), _) => ToolStatus::TimedOut,
                (Some("cancelled" | "canceled"), _) => ToolStatus::Cancelled,
                (Some("failed" | "error"), _) | (_, Some(false)) => ToolStatus::Failed,
                (Some("succeeded" | "success"), _) | (_, Some(true)) => ToolStatus::Succeeded,
                _ => ToolStatus::Unknown,
            };
            (at.ms, status)
        } else {
            gaps.push("missing_tool_result");
            (None, ToolStatus::Unknown)
        };
        if status == ToolStatus::Unknown {
            gaps.push("unknown_tool_status");
        }
        if call.at.ms.is_none() || end.is_none() {
            gaps.push("missing_timestamp");
        } else if end < call.at.ms {
            gaps.push("invalid_tool_interval");
        }
        self.envelope(
            call.at,
            EventPayload::ToolCallCompleted {
                tool_call_id: format!("{}:{}", self.run, self.id(call.at)),
                native_item_id: None,
                request_id: None,
                parent_tool_call_id: None,
                tool_name: call.name,
                tool_category: call.kind,
                status,
                attempt_count: 1,
                started_at_ms: call.at.ms,
                ended_at_ms: end,
                provenance: self.provenance(MetricScope::RunSelf, &gaps),
            },
        )
    }

    pub(super) fn finish(
        mut self,
        events: &mut Vec<EventEnvelope>,
        diag: &mut Diagnostics,
    ) -> Result<(), String> {
        self.totals.finish()?;
        diag.first_ordinal = self.first;
        diag.last_ordinal = self.last;
        if self.filter.finalize {
            for (_, call) in std::mem::take(&mut self.calls) {
                events.push(self.tool_event(call, None));
            }
        }
        diag.pending_tools = self.calls.len();
        for ev in events {
            let provenance = match &ev.payload {
                EventPayload::RequestCompleted { provenance, .. } => {
                    diag.usage_summaries += usize::from(provenance.scope == MetricScope::RunSelf);
                    provenance
                }
                EventPayload::ToolCallCompleted { provenance, .. } => provenance,
                _ => continue,
            };
            if let Some(reasons) = &provenance.gap_reason {
                diag.gap_reasons
                    .extend(reasons.split(',').map(str::to_owned));
            }
        }
        Ok(())
    }
}

fn check_session(
    seen: &mut Option<String>,
    id: Option<String>,
    producer: &str,
) -> Result<(), String> {
    if let Some(id) = id {
        if seen.as_ref().is_some_and(|s| *s != id) || producer == id {
            return Err("请使用单份 Codex Desktop 会话和独立的 ART 生产者标识".into());
        }
        *seen = Some(id);
    }
    Ok(())
}
