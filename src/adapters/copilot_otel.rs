//! Reader for Copilot CLI's local OTel file exporter.
//!
//! This probe accepts the flattened JSON-lines format emitted by Copilot
//! 1.0.125 (`span` and `metric` records). Inspect mode emits only diagnostics;
//! explicit ingest emits canonical accounting facts under the one-source
//! contract.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use crate::copilot::{
    COPILOT_SESSION, CallAlias, CopilotCallKey, CopilotToolKey, CopilotUnitKey, FieldEvidenceId,
    FieldEvidenceValue, FieldSemantic, KeyScheme, NumericConstraint, PrimaryMeter,
    PrimaryRegistration, UnitKind,
};
use crate::identity::{CopilotRecord, PublicAnchor, RecordKey};
use crate::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload, MetricMode,
    MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
};

pub const SOURCE_NAME: &str = "copilot_otel";
pub const ADAPTER_VERSION: &str = "copilot-otel-0.1";
pub const SERVICE_NAME: &str = "github-copilot";
pub const INSTRUMENTATION_SCOPE: &str = "github.copilot";

/// A sanitized overview of one Copilot OTel file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Diagnostics {
    pub adapter_version: &'static str,
    pub records: usize,
    pub spans: usize,
    pub metrics: usize,
    pub unsupported_records: usize,
    pub foreign_records: usize,
    pub chat_spans: usize,
    pub invoke_agent_spans: usize,
    pub tool_spans: usize,
    pub source_sessions: usize,
    pub response_id_calls: usize,
    pub trace_span_fallback_calls: usize,
    pub canonical_call_candidates: usize,
    pub repeated_interaction_ids: usize,
    pub content_attributes: usize,
    pub pending_calls: usize,
    pub pending_tools: usize,
    pub first_pending_offset: Option<u64>,
    /// Chat spans that continue a previous response (retry/continuation
    /// evidence), distinct from an independent call.
    pub continuation_chats: usize,
    /// Root and subagent `invoke_agent` spans observed.
    pub root_invocations: usize,
    pub subagent_invocations: usize,
    /// Distinct agent definition and instance IDs observed.
    pub agent_definitions: usize,
    pub agent_instances: usize,
    /// Spans whose terminal evidence is an error or cancellation.
    pub error_spans: usize,
    pub cancelled_spans: usize,
    /// Spans that ended without terminal evidence: neither OK, an exit code,
    /// a finish reason, an error, nor a cancellation. The App writes
    /// `status.code = UNSET` for successful non-shell tools, so this stays
    /// distinct from `error_spans`.
    pub unknown_spans: usize,
    pub calls: Vec<CallSummary>,
}

/// One call shown by inspect, without raw IDs or content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CallSummary {
    pub model_resolution: ModelResolution,
    pub status: TerminalStatus,
    pub usage: NormalizedUsage,
    pub has_conversation_id: bool,
    pub has_response_id: bool,
    pub has_trace_span_id: bool,
    pub has_interaction_id: bool,
    pub has_service_request_id: bool,
}

/// Whether requested and resolved model evidence differ, without exposing
/// free-form model strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelResolution {
    Missing,
    RequestedOnly,
    ResolvedOnly,
    Same,
    Different,
}

/// Terminal state derived from end time, explicit error and response finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalStatus {
    Pending,
    Succeeded,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Clone, Debug)]
struct Call {
    conversation: Option<String>,
    interaction: Option<String>,
    response: Option<String>,
    trace: String,
    span: String,
    parent_span: Option<String>,
    /// Byte offset of the span's line, used to stop the watcher cursor at
    /// the earliest pending evidence of the retained session.
    offset: u64,
    started_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
    requested_model: Option<String>,
    resolved_model: Option<String>,
    service_request: Option<String>,
    usage: NormalizedUsage,
    status: TerminalStatus,
}

#[derive(Clone, Debug)]
struct Invocation {
    conversation: Option<String>,
    trace: String,
    span: String,
    /// The span that invoked this agent. A subagent invocation names the
    /// parent `execute_tool task` span, which lives in the parent trace.
    parent_span: Option<String>,
    root: bool,
    /// Byte offset of the span's line.
    offset: u64,
}

#[derive(Clone, Debug)]
struct ToolExecution {
    conversation: Option<String>,
    trace: String,
    span: String,
    parent_span: Option<String>,
    /// Byte offset of the span's line, used to stop the watcher cursor at
    /// the earliest pending evidence of the retained session.
    offset: u64,
    tool_call_id: Option<String>,
    tool_name: Option<String>,
    tool_category: Option<String>,
    model_call_span: Option<String>,
    model_call_response: Option<String>,
    /// The published request that each of the two names leads to, where this
    /// text does not hold it as finished.
    known_span: Option<Request>,
    known_response: Option<Request>,
    published: Published,
    started_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
    /// Whether the trace leads to a verified root in this text.
    verified: bool,
    /// What the span itself states.
    ended: TerminalStatus,
    /// `ended`, or pending while an import cannot take the tool.
    status: TerminalStatus,
}

/// The `request_id` of a request and its scope, which its tools take.
type Request = (String, MetricScope);

/// What the Run holds of a tool call.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Published {
    #[default]
    No,
    WithRequest,
    WithoutRequest,
}

/// A parsed file whose raw identifiers remain private to the reader.
#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub diagnostics: Diagnostics,
    calls: Vec<Call>,
    invocations: Vec<Invocation>,
    tools: Vec<ToolExecution>,
    agent_definitions: BTreeSet<String>,
    agent_instances: BTreeSet<String>,
    /// Whether the Run already holds this session, so that it can take a tool
    /// without a request beside it.
    registered: bool,
}

impl Parsed {
    /// Recompute the diagnostics that depend on the retained spans.
    fn recompute(&mut self) {
        self.diagnostics.chat_spans = self.calls.len();
        self.diagnostics.invoke_agent_spans = self.invocations.len();
        self.diagnostics.tool_spans = self.tools.len();
        self.diagnostics.root_invocations = self
            .invocations
            .iter()
            .filter(|invocation| invocation.root)
            .count();
        self.diagnostics.subagent_invocations = self
            .invocations
            .iter()
            .filter(|invocation| !invocation.root)
            .count();
        self.diagnostics.source_sessions = self.unique_source_sessions();
        self.diagnostics.response_id_calls = self.unique_response_ids();
        self.diagnostics.trace_span_fallback_calls = self
            .calls
            .iter()
            .filter(|call| call.response.is_none())
            .count();
        self.diagnostics.canonical_call_candidates = self.unique_call_identities().len();
        self.diagnostics.pending_calls = self
            .calls
            .iter()
            .filter(|call| matches!(call.status, TerminalStatus::Pending))
            .count();
        self.diagnostics.pending_tools = self
            .tools
            .iter()
            .filter(|tool| matches!(tool.status, TerminalStatus::Pending))
            .count();
        let (mut error_spans, mut unknown_spans, mut cancelled_spans) = (0, 0, 0);
        for status in self
            .calls
            .iter()
            .map(|call| call.status)
            .chain(self.tools.iter().map(|tool| tool.status))
        {
            match status {
                TerminalStatus::Failed => error_spans += 1,
                TerminalStatus::Unknown => unknown_spans += 1,
                TerminalStatus::Cancelled => cancelled_spans += 1,
                TerminalStatus::Pending | TerminalStatus::Succeeded => {}
            }
        }
        self.diagnostics.error_spans = error_spans;
        self.diagnostics.unknown_spans = unknown_spans;
        self.diagnostics.cancelled_spans = cancelled_spans;
    }

    /// Merge another parse of the same session into this one.
    ///
    /// A rotated file may still hold the pending evidence of the previous
    /// generation, and a late root in the next generation closes it, so the
    /// watcher merges both parses before building the facts.
    pub fn merge(&mut self, other: Parsed) {
        self.calls.extend(other.calls);
        self.tools.extend(other.tools);
        self.invocations.extend(other.invocations);
        self.agent_definitions.extend(other.agent_definitions);
        self.agent_instances.extend(other.agent_instances);
        self.diagnostics.records += other.diagnostics.records;
        self.diagnostics.spans += other.diagnostics.spans;
        self.diagnostics.metrics += other.diagnostics.metrics;
        self.diagnostics.content_attributes += other.diagnostics.content_attributes;
        self.recompute();
    }

    /// Keep only the spans of one source session.
    ///
    /// The App writes one append-only OTel file that accumulates several
    /// sessions, while an explicit import still accepts exactly one. The
    /// caller names the session it wants; the remaining spans are dropped
    /// rather than rejected.
    pub fn retain_session(&mut self, session_id: &str) {
        let belongs = |conversation: Option<&str>| conversation == Some(session_id);
        self.calls
            .retain(|call| belongs(call.conversation.as_deref()));
        self.tools
            .retain(|tool| belongs(tool.conversation.as_deref()));
        self.invocations
            .retain(|invocation| belongs(invocation.conversation.as_deref()));
        self.diagnostics.chat_spans = self.calls.len();
        self.diagnostics.invoke_agent_spans = self.invocations.len();
        self.diagnostics.tool_spans = self.tools.len();
        self.diagnostics.root_invocations = self
            .invocations
            .iter()
            .filter(|invocation| invocation.root)
            .count();
        self.diagnostics.subagent_invocations = self
            .invocations
            .iter()
            .filter(|invocation| !invocation.root)
            .count();
        self.diagnostics.source_sessions = self.unique_source_sessions();
        self.diagnostics.response_id_calls = self.unique_response_ids();
        self.diagnostics.trace_span_fallback_calls = self
            .calls
            .iter()
            .filter(|call| call.response.is_none())
            .count();
        self.diagnostics.canonical_call_candidates = self.unique_call_identities().len();
        self.diagnostics.first_pending_offset = None;
        self.diagnostics.pending_calls = self
            .calls
            .iter()
            .filter(|call| matches!(call.status, TerminalStatus::Pending))
            .count();
        self.diagnostics.pending_tools = self
            .tools
            .iter()
            .filter(|tool| matches!(tool.status, TerminalStatus::Pending))
            .count();
        // Recompute the watermark over the retained session only: a pending
        // span of another session must not pin the cursor forever.
        self.diagnostics.first_pending_offset = self
            .calls
            .iter()
            .filter(|call| matches!(call.status, TerminalStatus::Pending))
            .map(|call| call.offset)
            .chain(
                self.tools
                    .iter()
                    .filter(|tool| matches!(tool.status, TerminalStatus::Pending))
                    .map(|tool| tool.offset),
            )
            .min();
        let (mut error_spans, mut unknown_spans, mut cancelled_spans) = (0, 0, 0);
        for status in self
            .calls
            .iter()
            .map(|call| call.status)
            .chain(self.tools.iter().map(|tool| tool.status))
        {
            match status {
                TerminalStatus::Failed => error_spans += 1,
                TerminalStatus::Unknown => unknown_spans += 1,
                TerminalStatus::Cancelled => cancelled_spans += 1,
                TerminalStatus::Pending | TerminalStatus::Succeeded => {}
            }
        }
        self.diagnostics.error_spans = error_spans;
        self.diagnostics.unknown_spans = unknown_spans;
        self.diagnostics.cancelled_spans = cancelled_spans;
    }

    /// Whether any span of `session_id` is present in the file.
    ///
    /// A multi-session file holds the hook's session alongside others, so
    /// the whole-file match cannot answer this on its own.
    pub fn contains_session(&self, session_id: &str) -> bool {
        self.calls
            .iter()
            .any(|call| call.conversation.as_deref() == Some(session_id))
            || self
                .tools
                .iter()
                .any(|tool| tool.conversation.as_deref() == Some(session_id))
            || self
                .invocations
                .iter()
                .any(|invocation| invocation.conversation.as_deref() == Some(session_id))
    }

    /// Whether the file holds at least one finished chat call.
    pub fn has_final_calls(&self) -> bool {
        self.calls
            .iter()
            .any(|call| call.status != TerminalStatus::Pending)
    }

    /// Whether [`Parsed::events`] has a fact to build: a finished call, or a
    /// finished tool of a session that the Run already holds.
    ///
    /// A watcher that finds neither must wait for the next round instead of
    /// failing the run.
    pub fn is_importable(&self) -> bool {
        self.has_final_calls()
            || (self.registered
                && self
                    .tools
                    .iter()
                    .any(|tool| tool.status != TerminalStatus::Pending))
    }

    /// Decide for every tool whether an import can take it now, and with which
    /// request.
    ///
    /// A published call never changes, so a tool is taken only once neither of
    /// the names it states can be settled any better later. `published` looks
    /// a record of the Run up by its `ingest_event_id`. `incomplete` states
    /// that a part of the session cannot be read now and may come back. For
    /// each name, in this order:
    ///
    /// 1. A finished call of this text is the request.
    /// 2. A request that the Run holds under this name is the request. Its
    ///    file need not be here, and neither does the root of the tool.
    /// 3. A call of this text that has not finished will be: the tool waits.
    /// 4. Otherwise the request is missing. The tool waits while the text is
    ///    incomplete, and is taken without this name when it is not.
    ///
    /// A call that is published without a request stays so and waits for
    /// nothing. It is taken for the writer to compare the rest of it.
    pub fn settle_tools<'r>(
        &mut self,
        incomplete: bool,
        published: impl Fn(&str) -> Option<&'r EventEnvelope>,
    ) {
        let mut tools = std::mem::take(&mut self.tools);
        for tool in &mut tools {
            // Whether this text holds the named call, and as finished.
            let here = |names: &dyn Fn(&Call) -> bool| {
                self.calls
                    .iter()
                    .filter(|call| call.conversation == tool.conversation && names(call))
                    .map(|call| call.status != TerminalStatus::Pending)
                    .max()
            };
            let span = tool.model_call_span.as_deref();
            let response = tool.model_call_response.as_deref();
            // A span ID is unique only within its trace.
            let span_here =
                span.and_then(|span| here(&|call| call.trace == tool.trace && call.span == span));
            let response_here = response
                .and_then(|response| here(&|call| call.response.as_deref() == Some(response)));
            let known = tool
                .conversation
                .as_deref()
                .map(|session| PublishedSession::new(session, &published));
            let known_span = span
                .filter(|_| span_here != Some(true))
                .zip(known.as_ref())
                .and_then(|(span, known)| known.request_of_span(&tool.trace, span));
            let known_response = response
                .filter(|_| response_here != Some(true))
                .zip(known.as_ref())
                .and_then(|(response, known)| known.request_of_response(response));
            let open = |here: Option<bool>, known: &Option<Request>| match here {
                Some(true) => false,
                Some(false) => known.is_none(),
                None => known.is_none() && incomplete,
            };
            let waits = (span.is_some() && open(span_here, &known_span))
                || (response.is_some() && open(response_here, &known_response));
            let is_known = known_span.is_some() || known_response.is_some();
            tool.published = known
                .zip(tool.tool_call_id.as_deref())
                .map_or(Published::No, |(known, id)| known.tool(id));
            let taken = if tool.published == Published::WithoutRequest {
                tool.verified
            } else {
                !waits && (tool.verified || is_known)
            };
            tool.status = if taken {
                tool.ended
            } else {
                TerminalStatus::Pending
            };
            tool.known_span = known_span;
            tool.known_response = known_response;
        }
        self.tools = tools;
        self.registered = self
            .unique_source_session()
            .is_ok_and(|session| PublishedSession::new(&session, &published).is_registered());
        self.recompute();
    }

    pub fn unique_response_ids(&self) -> usize {
        self.calls
            .iter()
            .filter_map(|call| call.response.as_deref())
            .collect::<BTreeSet<_>>()
            .len()
    }

    /// Reuse the session's public primary registration instead of claiming it
    /// again from another Run.
    ///
    /// # Errors
    /// Rejects malformed existing JSONL or a different primary/key scheme for the
    /// same source session.
    pub fn reconcile_existing_primary(
        events: &mut Vec<EventEnvelope>,
        existing_run_files: &[String],
    ) -> Result<(), String> {
        let Some(index) = events
            .iter()
            .position(|event| matches!(event.payload, EventPayload::CopilotPrimary { .. }))
        else {
            return Ok(());
        };
        let candidate = events[index].clone();
        let mut held = None;
        for contents in existing_run_files {
            for (line, raw) in contents.lines().enumerate() {
                if raw.trim().is_empty() {
                    continue;
                }
                let existing: EventEnvelope = serde_json::from_str(raw).map_err(|err| {
                    format!("已有 Copilot Run 文件第 {} 行无法解析: {err}", line + 1)
                })?;
                if let EventPayload::CopilotPrimary {
                    primary_meter,
                    key_scheme,
                    provenance,
                } = &existing.payload
                {
                    let Some(anchor) = &provenance.source_anchor else {
                        return Err("已有 Copilot primary 缺少 source_anchor".into());
                    };
                    if candidate.source_anchor() == Some(anchor.as_str()) {
                        held.get_or_insert((*primary_meter, *key_scheme));
                        if held != Some((*primary_meter, *key_scheme)) {
                            return Err(
                                "同一 session 的公开 primary registration 不一致 (copilot_primary_conflict)"
                                    .into(),
                            );
                        }
                    }
                }
            }
        }
        let Some((meter, scheme)) = held else {
            return Ok(());
        };
        let EventPayload::CopilotPrimary {
            primary_meter,
            key_scheme,
            ..
        } = &candidate.payload
        else {
            unreachable!("the index was selected from a Copilot primary payload");
        };
        if (*primary_meter, *key_scheme) != (meter, scheme) {
            return Err(
                "同一 Copilot session 已登记另一 primary meter/key scheme (copilot_primary_conflict)"
                    .into(),
            );
        }
        events.remove(index);
        Ok(())
    }

    pub fn unique_source_sessions(&self) -> usize {
        self.source_sessions().len()
    }

    /// Every source session the parsed spans name, sorted.
    ///
    /// A generation that holds only a late `invoke_agent` root still names
    /// its session, even though it holds no chat call.
    pub fn source_sessions(&self) -> Vec<String> {
        self.calls
            .iter()
            .filter_map(|call| call.conversation.as_deref())
            .chain(
                self.invocations
                    .iter()
                    .filter_map(|invocation| invocation.conversation.as_deref()),
            )
            .chain(
                self.tools
                    .iter()
                    .filter_map(|tool| tool.conversation.as_deref()),
            )
            .map(str::to_owned)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect()
    }

    fn unique_call_identities(&self) -> BTreeSet<String> {
        self.calls
            .iter()
            .map(|call| match &call.response {
                Some(response) => format!("response:{response}"),
                None => format!("trace-span:{}:{}", call.trace, call.span),
            })
            .collect()
    }

    pub fn call_count(&self) -> usize {
        self.calls.len()
    }

    /// The byte offset of every line that a later import of this text still
    /// needs, ascending: the pending calls, the tools that are pending or that
    /// a text without anything to import leaves, unless they are published,
    /// and the spans that verify the invocation of each.
    ///
    /// Used to map each of them back to the generation that holds it when the
    /// parse input was a concatenation of several generations.
    pub fn pending_offsets(&self) -> Vec<u64> {
        let importable = self.is_importable();
        let calls = self
            .calls
            .iter()
            .filter(|call| call.status == TerminalStatus::Pending)
            .map(|call| (call.offset, call.trace.as_str()));
        let tools = self
            .tools
            .iter()
            .filter(|tool| tool.published == Published::No)
            .filter(|tool| !importable || tool.status == TerminalStatus::Pending)
            .map(|tool| (tool.offset, tool.trace.as_str()));
        let mut out = BTreeSet::new();
        let mut traces = BTreeSet::new();
        for (offset, trace) in calls.chain(tools) {
            out.insert(offset);
            if traces.insert(trace) {
                out.extend(self.ownership_offsets(trace));
            }
        }
        out.into_iter().collect()
    }

    /// The single source session of the file, or an error when it holds
    /// none or several.
    ///
    /// # Errors
    /// Rejects a file with no session or more than one source session.
    pub fn unique_source_session(&self) -> Result<String, String> {
        let sessions = self.source_sessions();
        if sessions.is_empty() {
            return Err(
                "Copilot OTel 文件没有受支持的 span，未生成计量事实 (copilot_missing_chat)".into(),
            );
        }
        if sessions.len() != 1 {
            return Err(format!(
                "Copilot OTel 导入一次只接受一个 source session，实际为 {} 个 (copilot_multiple_source_sessions)",
                sessions.len()
            ));
        }
        Ok(sessions
            .into_iter()
            .next()
            .expect("the preceding check proves one source session"))
    }

    /// The one source session of an explicit import.
    ///
    /// # Errors
    /// Rejects a file with no chat call or more than one source session.
    pub fn source_anchor(&self) -> Result<PublicAnchor, String> {
        if self.calls.is_empty() {
            return Err(
                "Copilot OTel 文件没有受支持的 chat span，未生成计量事实 (copilot_missing_chat)"
                    .into(),
            );
        }
        let sessions: BTreeSet<&str> = self
            .calls
            .iter()
            .map(|call| {
                call.conversation.as_deref().ok_or(
                    "Copilot chat span 缺少 gen_ai.conversation.id (copilot_missing_source_session)",
                )
            })
            .collect::<Result<_, _>>()?;
        if sessions.len() != 1 {
            return Err(format!(
                "Copilot OTel 导入一次只接受一个 source session，实际为 {} 个 (copilot_multiple_source_sessions)",
                sessions.len()
            ));
        }
        let session = *sessions
            .first()
            .expect("the preceding check proves one source session");
        Ok(PublicAnchor::derive(COPILOT_SESSION, session))
    }

    /// Whether the file's one source session equals `session_id`.
    ///
    /// `None` means the file holds no chat call yet, so there is nothing to
    /// compare against.
    pub fn session_matches(&self, session_id: &str) -> Option<bool> {
        let sessions: BTreeSet<&str> = self
            .calls
            .iter()
            .filter_map(|call| call.conversation.as_deref())
            .collect();
        if sessions.is_empty() {
            return None;
        }
        if sessions.len() != 1 {
            return Some(false);
        }
        sessions
            .first()
            .copied()
            .map(|session| session == session_id)
    }

    /// The span's trace and line, from any record that owns that span.
    ///
    /// A subagent invocation names the parent `execute_tool task` span, so a
    /// span may belong to an invocation, a chat call or a tool execution.
    fn span_line(&self, span: &str) -> Option<(&str, u64)> {
        if let Some(invocation) = self
            .invocations
            .iter()
            .find(|invocation| invocation.span == span)
        {
            return Some((invocation.trace.as_str(), invocation.offset));
        }
        if let Some(call) = self.calls.iter().find(|call| call.span == span) {
            return Some((call.trace.as_str(), call.offset));
        }
        self.tools
            .iter()
            .find(|tool| tool.span == span)
            .map(|tool| (tool.trace.as_str(), tool.offset))
    }

    /// The span that started the subagent whose trace is `trace`, as far as
    /// this text states it.
    fn parent_line(&self, trace: &str) -> Option<(&str, u64)> {
        let parent_span = self
            .invocations
            .iter()
            .find(|invocation| invocation.trace == trace && !invocation.root)
            .and_then(|invocation| invocation.parent_span.as_deref())?;
        self.span_line(parent_span)
    }

    /// The lines that [`Parsed::owning_root`] reads for a span of `trace`,
    /// also when they do not lead to a root yet.
    fn ownership_offsets(&self, trace: &str) -> Vec<u64> {
        let parent = self.parent_line(trace);
        self.invocations
            .iter()
            .filter(|invocation| {
                invocation.trace == trace
                    || parent.is_some_and(|(parent_trace, _)| invocation.trace == parent_trace)
            })
            .map(|invocation| invocation.offset)
            .chain(parent.map(|(_, offset)| offset))
            .collect()
    }

    /// The one verified root invocation that owns `trace`.
    ///
    /// A subagent trace has no root of its own: its `invoke_agent` names the
    /// parent `execute_tool task` span, which lives in the parent trace, so
    /// the parent trace's root invocation owns the subagent's calls and
    /// tools. A trace with no verified root, or one whose parent chain does
    /// not resolve, returns `None` and the caller rejects the file.
    fn owning_root(&self, trace: &str, conversation: Option<&str>) -> Option<&Invocation> {
        let roots: Vec<&Invocation> = self
            .invocations
            .iter()
            .filter(|invocation| {
                invocation.root
                    && invocation.trace == trace
                    && invocation.conversation.as_deref() == conversation
            })
            .collect();
        if let [only] = roots.as_slice() {
            return Some(only);
        }
        if !roots.is_empty() {
            return None;
        }
        let (parent_trace, _) = self.parent_line(trace)?;
        let parent_roots: Vec<&Invocation> = self
            .invocations
            .iter()
            .filter(|invocation| {
                invocation.root
                    && invocation.trace == parent_trace
                    && invocation.conversation.as_deref() == conversation
            })
            .collect();
        match parent_roots.as_slice() {
            [only] => Some(only),
            _ => None,
        }
    }

    /// The key scheme already registered for `anchor`, when one exists.
    ///
    /// # Errors
    /// Rejects malformed existing JSONL or an inconsistent registration.
    pub fn existing_key_scheme(
        existing_run_files: &[String],
        anchor: &PublicAnchor,
    ) -> Result<Option<KeyScheme>, String> {
        let mut held: Option<KeyScheme> = None;
        for contents in existing_run_files {
            for (line, raw) in contents.lines().enumerate() {
                if raw.trim().is_empty() {
                    continue;
                }
                let existing: EventEnvelope = serde_json::from_str(raw).map_err(|err| {
                    format!("已有 Copilot Run 文件第 {} 行无法解析: {err}", line + 1)
                })?;
                let EventPayload::CopilotPrimary {
                    key_scheme,
                    provenance,
                    ..
                } = &existing.payload
                else {
                    continue;
                };
                let Some(existing_anchor) = &provenance.source_anchor else {
                    return Err("已有 Copilot primary 缺少 source_anchor".into());
                };
                if existing_anchor != anchor.as_str() {
                    continue;
                }
                match held {
                    None => held = Some(*key_scheme),
                    Some(previous) if previous != *key_scheme => {
                        return Err(
                            "同一 session 的公开 primary registration 不一致 (copilot_primary_conflict)"
                                .into(),
                        );
                    }
                    Some(_) => {}
                }
            }
        }
        Ok(held)
    }

    /// Build the canonical accounting events of one explicit OTel import.
    ///
    /// This reader requires one source session and one verified root
    /// `invoke_agent` per chat trace. It never infers ownership from a
    /// currently active Run: the caller supplies the explicit Run and the
    /// writer atomically claims every unit start.
    ///
    /// `existing_key_scheme` is the scheme already registered for the source
    /// session, when one exists. Reusing it is what keeps a growing log
    /// importable: a later batch may hold a call without a response ID, and
    /// reselecting the scheme per batch would conflict with the registration.
    ///
    /// # Errors
    /// Rejects multiple sessions, content capture, missing source identity,
    /// calls without a verifiable invocation parent, or invalid evidence.
    pub fn events(
        &self,
        run_id: &str,
        producer_instance_id: &str,
    ) -> Result<Vec<EventEnvelope>, String> {
        self.events_with_key_scheme(run_id, producer_instance_id, None)
    }

    /// Build the events, reusing a key scheme the session already registered.
    ///
    /// # Errors
    /// See [`Parsed::events`].
    pub fn events_with_key_scheme(
        &self,
        run_id: &str,
        producer_instance_id: &str,
        existing_key_scheme: Option<KeyScheme>,
    ) -> Result<Vec<EventEnvelope>, String> {
        if self.diagnostics.content_attributes != 0 {
            return Err("Copilot OTel 文件启用了内容捕获，显式导入拒绝处理敏感属性 (copilot_content_capture)".into());
        }
        let final_calls: Vec<&Call> = self
            .calls
            .iter()
            .filter(|call| call.status != TerminalStatus::Pending)
            .collect();
        if !self.is_importable() {
            return Err(
                "Copilot OTel 文件没有已完成的 chat span，未生成计量事实 (copilot_no_final_chat)"
                    .into(),
            );
        }
        let sessions: BTreeSet<&str> = final_calls
            .iter()
            .map(|call| {
                call.conversation.as_deref().ok_or(
                    "Copilot chat span 缺少 gen_ai.conversation.id (copilot_missing_source_session)",
                )
            })
            .collect::<Result<_, _>>()?;
        if sessions.len() > 1 {
            return Err(format!(
                "Copilot OTel 导入一次只接受一个 source session，实际为 {} 个 (copilot_multiple_source_sessions)",
                sessions.len()
            ));
        }
        let source_session = match sessions.first() {
            Some(session) => (*session).to_owned(),
            None => self.unique_source_session()?,
        };
        let source_session = source_session.as_str();
        let anchor = PublicAnchor::derive(COPILOT_SESSION, source_session);
        // A session can grow, and a legal request may lack a response ID (a
        // failed call still has a trace and span). The first registration
        // therefore uses the trace/span scheme, the only one that covers every
        // legal request, and a later batch reuses it instead of reselecting.
        let key_scheme = existing_key_scheme.unwrap_or(KeyScheme::OtelTraceSpanV1);
        let registration = PrimaryRegistration::new(anchor.clone(), PrimaryMeter::Otel, key_scheme)
            .map_err(|err| err.to_string())?;

        let mut events = Vec::new();
        events.push(event(
            run_id,
            RecordKey::Copilot {
                anchor: anchor.clone(),
                record: CopilotRecord::Primary,
            },
            EventPayload::CopilotPrimary {
                primary_meter: PrimaryMeter::Otel,
                key_scheme,
                provenance: provenance(
                    producer_instance_id,
                    &anchor,
                    MetricScope::SessionTotal,
                    Completeness::Complete,
                    None,
                ),
            },
        ));

        let mut owned_units = BTreeSet::new();
        let mut calls_by_span: BTreeMap<(&str, &str), Request> = BTreeMap::new();
        let mut calls_by_response: BTreeMap<String, Request> = BTreeMap::new();
        for call in &final_calls {
            let Some(invocation) = self.owning_root(&call.trace, call.conversation.as_deref())
            else {
                return Err(
                    "Copilot chat trace 缺少可验证的 root invoke_agent (copilot_unverified_invocation)"
                        .into(),
                );
            };
            let unit = CopilotUnitKey::new(
                anchor.clone(),
                UnitKind::AgentInvocation,
                &format!("{}:{}", invocation.trace, invocation.span),
            )
            .map_err(|err| err.to_string())?;
            if owned_units.insert(unit.digest().as_str().to_owned()) {
                let key = RecordKey::Copilot {
                    anchor: anchor.clone(),
                    record: CopilotRecord::UnitOwnership {
                        unit: unit.digest().as_str().to_owned(),
                    },
                };
                events.push(event(
                    run_id,
                    key,
                    EventPayload::CopilotUnitOwnership {
                        unit_digest: unit.digest().as_str().to_owned(),
                        unit_kind: UnitKind::AgentInvocation,
                        provenance: provenance(
                            producer_instance_id,
                            &anchor,
                            MetricScope::RunSelf,
                            Completeness::Complete,
                            None,
                        ),
                    },
                ));
            }

            let call_key = match key_scheme {
                KeyScheme::OtelResponseIdV1 => {
                    let response = call.response.as_deref().ok_or(
                        "Copilot chat 已登记 response-ID scheme，但该请求缺少 response ID (copilot_key_scheme_insufficient)",
                    )?;
                    CopilotCallKey::otel_response(&registration, response)
                }
                KeyScheme::OtelTraceSpanV1 => {
                    CopilotCallKey::otel_trace_span(&registration, &call.trace, &call.span)
                }
                KeyScheme::JournalAccountingV1 => {
                    unreachable!("OTel import cannot select a non-OTel key scheme")
                }
            }
            .map_err(|err| err.to_string())?;
            let record = RecordKey::Copilot {
                anchor: anchor.clone(),
                record: CopilotRecord::Call {
                    call: call_key.digest().as_str().to_owned(),
                },
            };
            let request_id = record.entity(run_id);
            let scope = if call.parent_span.as_deref() == Some(invocation.span.as_str()) {
                MetricScope::RunSelf
            } else {
                MetricScope::RunTree
            };
            let status = match call.status {
                TerminalStatus::Succeeded => RunStatus::Succeeded,
                TerminalStatus::Failed => RunStatus::Failed,
                TerminalStatus::Cancelled => RunStatus::Cancelled,
                TerminalStatus::Pending | TerminalStatus::Unknown => RunStatus::Incomplete,
            };
            let latency = call
                .started_at_ms
                .zip(call.ended_at_ms)
                .and_then(|(start, end)| u64::try_from(end.checked_sub(start)?).ok());
            events.push(event(
                run_id,
                record.clone(),
                EventPayload::RequestCompleted {
                    request_id: request_id.clone(),
                    native_message_id: None,
                    raw_model_id: call
                        .resolved_model
                        .clone()
                        .or_else(|| call.requested_model.clone())
                        .unwrap_or_else(|| "unknown".into()),
                    effort: EffortTriple::default(),
                    status,
                    started_at_ms: call.started_at_ms,
                    ended_at_ms: call.ended_at_ms,
                    request_latency_ms: latency,
                    run_api_duration_ms: None,
                    run_duration_ms: None,
                    usage: call.usage.clone(),
                    observed_usage: None,
                    raw_usage: None,
                    cost_usd: None,
                    cost_basis: None,
                    counter_stream: None,
                    provenance: provenance(
                        producer_instance_id,
                        &anchor,
                        scope,
                        Completeness::Partial,
                        Some("otel_delivery_unconfirmed"),
                    ),
                },
            ));
            if let Some(existing) =
                calls_by_span.insert((&call.trace, &call.span), (request_id.clone(), scope))
                && existing != (request_id.clone(), scope)
            {
                return Err(
                    "Copilot chat span ID 在同一文件中重复但指向多个事实 (copilot_duplicate_span_id)"
                        .into(),
                );
            }
            if let Some(response) = call.response.as_deref()
                && let Some(existing) =
                    calls_by_response.insert(response.to_owned(), (request_id.clone(), scope))
                && existing != (request_id.clone(), scope)
            {
                return Err(
                    "Copilot response ID 在同一文件中重复但指向多个事实 (copilot_duplicate_response_id)"
                        .into(),
                );
            }

            let channel_record = format!("otel:chat:{}:{}", call.trace, call.span);
            let evidence_target = EvidenceTarget {
                run_id,
                producer: producer_instance_id,
                anchor: &anchor,
                call: &call_key,
                channel_record: &channel_record,
            };
            push_model_evidence(
                &mut events,
                &evidence_target,
                FieldSemantic::RequestedModel,
                call.requested_model.as_deref(),
            )?;
            push_model_evidence(
                &mut events,
                &evidence_target,
                FieldSemantic::ResolvedModel,
                call.resolved_model.as_deref(),
            )?;
            for (field, value) in numeric_usage(&call.usage) {
                push_numeric_evidence(&mut events, &evidence_target, field, value);
            }

            let alias = match key_scheme {
                KeyScheme::OtelResponseIdV1 => {
                    CallAlias::trace_span(&anchor, &call.trace, &call.span)
                }
                KeyScheme::OtelTraceSpanV1 => {
                    if let Some(response) = call.response.as_deref() {
                        CallAlias::response_id(&anchor, response)
                    } else {
                        continue;
                    }
                }
                KeyScheme::JournalAccountingV1 => {
                    unreachable!("OTel import cannot select a non-OTel alias")
                }
            }
            .map_err(|err| err.to_string())?;
            events.push(event(
                run_id,
                RecordKey::Copilot {
                    anchor: anchor.clone(),
                    record: CopilotRecord::Alias {
                        alias: alias.digest().as_str().to_owned(),
                    },
                },
                EventPayload::CopilotCallAlias {
                    call_digest: call_key.digest().as_str().to_owned(),
                    alias_namespace: alias.namespace().to_owned(),
                    alias_digest: alias.digest().as_str().to_owned(),
                    provenance: provenance(
                        producer_instance_id,
                        &anchor,
                        MetricScope::Request,
                        Completeness::Complete,
                        None,
                    ),
                },
            ));
        }

        for tool in &self.tools {
            if tool.status == TerminalStatus::Pending {
                continue;
            }
            if tool.conversation.as_deref() != Some(source_session) {
                return Err(
                    "Copilot execute_tool 的 source session 与所选会话不一致 (copilot_tool_source_session_mismatch)"
                        .into(),
                );
            }
            let tool_call_id = tool.tool_call_id.as_deref().ok_or(
                "Copilot execute_tool 缺少 gen_ai.tool.call.id (copilot_missing_tool_call_id)",
            )?;
            let tool_name = tool
                .tool_name
                .as_deref()
                .ok_or("Copilot execute_tool 缺少 gen_ai.tool.name (copilot_missing_tool_name)")?;
            let from_span = tool
                .model_call_span
                .as_deref()
                .and_then(|span| calls_by_span.get(&(tool.trace.as_str(), span)))
                .or(tool.known_span.as_ref());
            let from_response = tool
                .model_call_response
                .as_deref()
                .and_then(|response| calls_by_response.get(response))
                .or(tool.known_response.as_ref());
            if let (Some(left), Some(right)) = (from_span, from_response)
                && left.0 != right.0
            {
                return Err(
                    "Copilot tool 的 model_call span/response 指向不同 request (copilot_tool_request_conflict)"
                        .into(),
                );
            }
            let relation = from_response
                .or(from_span)
                .filter(|_| tool.published != Published::WithoutRequest);
            let scope = if let Some((_, scope)) = relation {
                *scope
            } else {
                let Some(root) = self.owning_root(&tool.trace, tool.conversation.as_deref()) else {
                    return Err(
                        "Copilot execute_tool 缺少可验证的 root invoke_agent (copilot_unverified_tool_invocation)"
                            .into(),
                    );
                };
                if tool.parent_span.as_deref() == Some(root.span.as_str()) {
                    MetricScope::RunSelf
                } else {
                    MetricScope::RunTree
                }
            };
            let tool_key =
                CopilotToolKey::tool_call(&anchor, tool_call_id).map_err(|err| err.to_string())?;
            let record = RecordKey::Copilot {
                anchor: anchor.clone(),
                record: CopilotRecord::Tool {
                    tool: tool_key.digest().as_str().to_owned(),
                },
            };
            let status = match tool.status {
                TerminalStatus::Succeeded => ToolStatus::Succeeded,
                TerminalStatus::Failed => ToolStatus::Failed,
                TerminalStatus::Cancelled => ToolStatus::Cancelled,
                TerminalStatus::Pending | TerminalStatus::Unknown => ToolStatus::Unknown,
            };
            events.push(event(
                run_id,
                record.clone(),
                EventPayload::ToolCallCompleted {
                    tool_call_id: record.entity(run_id),
                    native_item_id: None,
                    request_id: relation.map(|(request, _)| request.clone()),
                    parent_tool_call_id: None,
                    tool_name: tool_name.to_owned(),
                    tool_category: tool
                        .tool_category
                        .clone()
                        .unwrap_or_else(|| "unknown".into()),
                    status,
                    attempt_count: 1,
                    started_at_ms: tool.started_at_ms,
                    ended_at_ms: tool.ended_at_ms,
                    provenance: provenance(
                        producer_instance_id,
                        &anchor,
                        scope,
                        if status == ToolStatus::Unknown {
                            Completeness::Partial
                        } else {
                            Completeness::Complete
                        },
                        (status == ToolStatus::Unknown).then_some("interrupted_usage"),
                    ),
                },
            ));
        }
        Ok(events)
    }
}

/// The records of one session that a Run already holds.
struct PublishedSession<'p, F> {
    anchor: PublicAnchor,
    published: &'p F,
}

impl<'p, 'r, F: Fn(&str) -> Option<&'r EventEnvelope>> PublishedSession<'p, F> {
    fn new(session: &str, published: &'p F) -> Self {
        Self {
            anchor: PublicAnchor::derive(COPILOT_SESSION, session),
            published,
        }
    }

    fn record(&self, record: CopilotRecord) -> Option<&'r EventPayload> {
        let key = RecordKey::Copilot {
            anchor: self.anchor.clone(),
            record,
        };
        (self.published)(&key.encode()).map(|event| &event.payload)
    }

    fn is_registered(&self) -> bool {
        self.record(CopilotRecord::Primary).is_some()
    }

    fn tool(&self, tool_call_id: &str) -> Published {
        let Ok(key) = CopilotToolKey::tool_call(&self.anchor, tool_call_id) else {
            return Published::No;
        };
        let tool = CopilotRecord::Tool {
            tool: key.digest().as_str().to_owned(),
        };
        match self.record(tool) {
            Some(EventPayload::ToolCallCompleted {
                request_id: Some(_),
                ..
            }) => Published::WithRequest,
            Some(EventPayload::ToolCallCompleted {
                request_id: None, ..
            }) => Published::WithoutRequest,
            _ => Published::No,
        }
    }

    /// A tool names a span of its own trace: a span ID is unique only there.
    fn request_of_span(&self, trace: &str, span: &str) -> Option<Request> {
        self.request(
            CopilotCallKey::otel_trace_span(
                &self.registration(KeyScheme::OtelTraceSpanV1)?,
                trace,
                span,
            )
            .ok(),
            CallAlias::trace_span(&self.anchor, trace, span).ok(),
        )
    }

    fn request_of_response(&self, response: &str) -> Option<Request> {
        self.request(
            CopilotCallKey::otel_response(
                &self.registration(KeyScheme::OtelResponseIdV1)?,
                response,
            )
            .ok(),
            CallAlias::response_id(&self.anchor, response).ok(),
        )
    }

    fn registration(&self, scheme: KeyScheme) -> Option<PrimaryRegistration> {
        PrimaryRegistration::new(self.anchor.clone(), PrimaryMeter::Otel, scheme).ok()
    }

    /// The request that is published under `key`, or to which `alias` leads.
    /// The scheme of the session decides which of the two its records hold.
    fn request(&self, key: Option<CopilotCallKey>, alias: Option<CallAlias>) -> Option<Request> {
        let aliased = alias.and_then(|alias| {
            let alias = CopilotRecord::Alias {
                alias: alias.digest().as_str().to_owned(),
            };
            match self.record(alias)? {
                EventPayload::CopilotCallAlias { call_digest, .. } => Some(call_digest.clone()),
                _ => None,
            }
        });
        key.map(|key| key.digest().as_str().to_owned())
            .into_iter()
            .chain(aliased)
            .find_map(|call| match self.record(CopilotRecord::Call { call })? {
                EventPayload::RequestCompleted {
                    request_id,
                    provenance,
                    ..
                } => Some((request_id.clone(), provenance.scope)),
                _ => None,
            })
    }
}

fn event(run_id: &str, key: RecordKey, payload: EventPayload) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: key.encode(),
        native_event_id: None,
        run_id: run_id.to_owned(),
        recorded_at_ms: None,
        payload,
    }
}

fn provenance(
    producer_instance_id: &str,
    anchor: &PublicAnchor,
    scope: MetricScope,
    completeness: Completeness,
    gap_reason: Option<&str>,
) -> Provenance {
    Provenance {
        source: COPILOT_SESSION.into(),
        producer_instance_id: producer_instance_id.to_owned(),
        source_anchor: Some(anchor.to_string()),
        metric_mode: MetricMode::Delta,
        scope,
        completeness,
        gap_reason: gap_reason.map(str::to_owned),
        adapter_version: ADAPTER_VERSION.into(),
    }
}

fn numeric_usage(usage: &NormalizedUsage) -> [(FieldSemantic, Option<u64>); 5] {
    [
        (FieldSemantic::InputTokens, usage.input_tokens),
        (FieldSemantic::OutputTokens, usage.output_tokens),
        (
            FieldSemantic::CacheReadTokens,
            usage.cache_read_input_tokens,
        ),
        (
            FieldSemantic::CacheWriteTokens,
            usage.cache_write_input_tokens,
        ),
        (
            FieldSemantic::ReasoningTokens,
            usage.reasoning_output_tokens,
        ),
    ]
}

struct EvidenceTarget<'a> {
    run_id: &'a str,
    producer: &'a str,
    anchor: &'a PublicAnchor,
    call: &'a CopilotCallKey,
    channel_record: &'a str,
}

fn push_model_evidence(
    events: &mut Vec<EventEnvelope>,
    target: &EvidenceTarget<'_>,
    field: FieldSemantic,
    model: Option<&str>,
) -> Result<(), String> {
    let Some(model) = model else {
        return Ok(());
    };
    push_field_evidence(
        events,
        target,
        field,
        FieldEvidenceValue::text(model).map_err(|err| err.to_string())?,
    );
    Ok(())
}

fn push_numeric_evidence(
    events: &mut Vec<EventEnvelope>,
    target: &EvidenceTarget<'_>,
    field: FieldSemantic,
    value: Option<u64>,
) {
    let Some(value) = value else {
        return;
    };
    push_field_evidence(
        events,
        target,
        field,
        FieldEvidenceValue::numeric(NumericConstraint::exact(value)),
    );
}

fn push_field_evidence(
    events: &mut Vec<EventEnvelope>,
    target: &EvidenceTarget<'_>,
    field: FieldSemantic,
    value: FieldEvidenceValue,
) {
    let evidence = FieldEvidenceId::derive(target.call, "otel", target.channel_record, field);
    events.push(event(
        target.run_id,
        RecordKey::Copilot {
            anchor: target.anchor.clone(),
            record: CopilotRecord::FieldEvidence {
                call: target.call.digest().as_str().to_owned(),
                evidence: evidence.as_str().to_owned(),
            },
        },
        EventPayload::CopilotFieldEvidence {
            call_digest: target.call.digest().as_str().to_owned(),
            evidence_digest: evidence.as_str().to_owned(),
            field,
            value,
            provenance: provenance(
                target.producer,
                target.anchor,
                MetricScope::Request,
                Completeness::Complete,
                None,
            ),
        },
    ));
}

fn string<'a>(object: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn count(object: &serde_json::Map<String, Value>, key: &str) -> Option<u64> {
    match object.get(key)? {
        Value::Number(value) => value.as_u64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn signed_number(object: &serde_json::Map<String, Value>, key: &str) -> Option<i64> {
    match object.get(key)? {
        Value::Number(value) => value.as_i64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn time_ms(record: &Value, key: &str) -> Option<i64> {
    let parts = record.get(key)?.as_array()?;
    let seconds = parts.first()?.as_i64()?;
    let nanos = parts.get(1).and_then(Value::as_i64).unwrap_or(0);
    seconds.checked_mul(1_000)?.checked_add(nanos / 1_000_000)
}

fn text_scope(record: &Value) -> Option<&str> {
    record
        .get("instrumentationScope")
        .and_then(|scope| scope.get("name"))
        .and_then(Value::as_str)
}

fn resource_attributes(record: &Value) -> Option<&serde_json::Map<String, Value>> {
    record
        .get("resource")
        .and_then(|resource| resource.get("attributes"))
        .and_then(Value::as_object)
}

fn attributes(record: &Value) -> Option<&serde_json::Map<String, Value>> {
    record.get("attributes").and_then(Value::as_object)
}

fn terminal_status(record: &Value, attrs: &serde_json::Map<String, Value>) -> TerminalStatus {
    let ended = record.get("endTime").is_some();
    if !ended {
        return TerminalStatus::Pending;
    }
    if string(attrs, "error.type").is_some()
        || record
            .get("status")
            .and_then(|status| status.get("code"))
            .and_then(Value::as_i64)
            .is_some_and(|code| code == 2)
    {
        return TerminalStatus::Failed;
    }
    if attrs
        .get("github.copilot.cancelled")
        .or_else(|| attrs.get("gen_ai.cancelled"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return TerminalStatus::Cancelled;
    }
    let status_ok = record
        .get("status")
        .and_then(|status| status.get("code"))
        .and_then(Value::as_i64)
        == Some(1);
    let finish_reason = attrs
        .get("gen_ai.response.finish_reasons")
        .and_then(Value::as_array)
        .is_some_and(|reasons| !reasons.is_empty());
    if status_ok || finish_reason {
        TerminalStatus::Succeeded
    } else {
        TerminalStatus::Unknown
    }
}

fn tool_terminal_status(record: &Value, attrs: &serde_json::Map<String, Value>) -> TerminalStatus {
    if record.get("endTime").is_none() {
        return TerminalStatus::Pending;
    }
    if attrs
        .get("github.copilot.cancelled")
        .or_else(|| attrs.get("gen_ai.cancelled"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return TerminalStatus::Cancelled;
    }
    if let Some(code) = signed_number(attrs, "process.exit.code") {
        return if code == 0 {
            TerminalStatus::Succeeded
        } else {
            TerminalStatus::Failed
        };
    }
    if string(attrs, "error.type").is_some()
        || record
            .get("status")
            .and_then(|status| status.get("code"))
            .and_then(Value::as_i64)
            == Some(2)
    {
        return TerminalStatus::Failed;
    }
    if record
        .get("status")
        .and_then(|status| status.get("code"))
        .and_then(Value::as_i64)
        == Some(1)
    {
        return TerminalStatus::Succeeded;
    }
    TerminalStatus::Unknown
}

fn is_content_key(key: &str) -> bool {
    matches!(
        key,
        "gen_ai.input.messages"
            | "gen_ai.output.messages"
            | "gen_ai.tool.call.arguments"
            | "gen_ai.tool.call.result"
            | "github.copilot.prompt"
            | "github.copilot.response"
    ) || key.ends_with(".input.messages")
        || key.ends_with(".output.messages")
}

fn content_attribute_count(record: &Value, attrs: &serde_json::Map<String, Value>) -> usize {
    let span_attrs = attrs.keys().filter(|key| is_content_key(key)).count();
    let event_attrs = record
        .get("events")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|event| event.get("attributes").and_then(Value::as_object))
        .flat_map(serde_json::Map::keys)
        .filter(|key| is_content_key(key))
        .count();
    span_attrs + event_attrs
}

fn parse_call(record: &Value, attrs: &serde_json::Map<String, Value>, offset: u64) -> Option<Call> {
    if string(attrs, "gen_ai.operation.name") != Some("chat") {
        return None;
    }
    Some(Call {
        conversation: string(attrs, "gen_ai.conversation.id").map(str::to_owned),
        interaction: string(attrs, "github.copilot.interaction_id").map(str::to_owned),
        response: string(attrs, "gen_ai.response.id").map(str::to_owned),
        trace: record.get("traceId")?.as_str()?.to_owned(),
        span: record.get("spanId")?.as_str()?.to_owned(),
        parent_span: record
            .get("parentSpanId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        offset,
        started_at_ms: time_ms(record, "startTime"),
        ended_at_ms: time_ms(record, "endTime"),
        requested_model: string(attrs, "gen_ai.request.model").map(str::to_owned),
        resolved_model: string(attrs, "gen_ai.response.model").map(str::to_owned),
        service_request: string(attrs, "github.copilot.service_request_id").map(str::to_owned),
        usage: NormalizedUsage {
            input_tokens: count(attrs, "gen_ai.usage.input_tokens"),
            cache_read_input_tokens: count(attrs, "gen_ai.usage.cache_read.input_tokens"),
            cache_write_input_tokens: count(attrs, "gen_ai.usage.cache_write.input_tokens"),
            output_tokens: count(attrs, "gen_ai.usage.output_tokens"),
            reasoning_output_tokens: count(attrs, "gen_ai.usage.reasoning.output_tokens"),
            ..Default::default()
        },
        status: terminal_status(record, attrs),
    })
}

fn parse_invocation(
    record: &Value,
    attrs: &serde_json::Map<String, Value>,
    offset: u64,
) -> Option<Invocation> {
    if string(attrs, "gen_ai.operation.name") != Some("invoke_agent") {
        return None;
    }
    Some(Invocation {
        conversation: string(attrs, "gen_ai.conversation.id").map(str::to_owned),
        trace: record.get("traceId")?.as_str()?.to_owned(),
        span: record.get("spanId")?.as_str()?.to_owned(),
        parent_span: record
            .get("parentSpanId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        root: attrs
            .get("gen_ai.agent.invocation.root")
            .and_then(Value::as_bool)
            == Some(true),
        offset,
    })
}

fn parse_tool(
    record: &Value,
    attrs: &serde_json::Map<String, Value>,
    offset: u64,
) -> Option<ToolExecution> {
    if string(attrs, "gen_ai.operation.name") != Some("execute_tool") {
        return None;
    }
    Some(ToolExecution {
        conversation: string(attrs, "gen_ai.conversation.id").map(str::to_owned),
        trace: record.get("traceId")?.as_str()?.to_owned(),
        span: record.get("spanId")?.as_str()?.to_owned(),
        parent_span: record
            .get("parentSpanId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        offset,
        tool_call_id: string(attrs, "gen_ai.tool.call.id").map(str::to_owned),
        tool_name: string(attrs, "gen_ai.tool.name").map(str::to_owned),
        tool_category: string(attrs, "gen_ai.tool.type").map(str::to_owned),
        model_call_span: string(attrs, "github.copilot.model_call.span_id").map(str::to_owned),
        model_call_response: string(attrs, "github.copilot.model_call.response_id")
            .map(str::to_owned),
        known_span: None,
        known_response: None,
        published: Published::No,
        started_at_ms: time_ms(record, "startTime"),
        ended_at_ms: time_ms(record, "endTime"),
        verified: false,
        ended: tool_terminal_status(record, attrs),
        status: tool_terminal_status(record, attrs),
    })
}

fn summary(call: &Call) -> CallSummary {
    CallSummary {
        model_resolution: match (
            call.requested_model.as_deref(),
            call.resolved_model.as_deref(),
        ) {
            (None, None) => ModelResolution::Missing,
            (Some(_), None) => ModelResolution::RequestedOnly,
            (None, Some(_)) => ModelResolution::ResolvedOnly,
            (Some(requested), Some(resolved)) if requested == resolved => ModelResolution::Same,
            (Some(_), Some(_)) => ModelResolution::Different,
        },
        status: call.status,
        usage: call.usage.clone(),
        has_conversation_id: call.conversation.is_some(),
        has_response_id: call.response.is_some(),
        has_trace_span_id: !call.trace.is_empty() && !call.span.is_empty(),
        has_interaction_id: call.interaction.is_some(),
        has_service_request_id: call.service_request.is_some(),
    }
}

/// Parse a local Copilot OTel file for Phase 0 inspection.
///
/// The file may mix spans and metrics. Records from another service or
/// instrumentation scope are counted and ignored.
///
/// # Errors
/// Fails on malformed JSON or an invalid record that looks like a matching
/// Copilot span but lacks a usable object shape. Error messages never include
/// the raw line or attribute map.
pub fn parse(raw: &str) -> Result<Parsed, String> {
    let mut parsed = Parsed {
        diagnostics: Diagnostics {
            adapter_version: ADAPTER_VERSION,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut interactions: BTreeMap<String, usize> = BTreeMap::new();
    let mut trace_first: BTreeMap<String, u64> = BTreeMap::new();
    let mut offset = 0u64;

    for (index, line) in raw.split_inclusive('\n').enumerate() {
        let line_offset = offset;
        offset += line.len() as u64;
        if line.trim().is_empty() {
            continue;
        }
        parsed.diagnostics.records += 1;
        let record: Value = serde_json::from_str(line).map_err(|err| {
            format!(
                "第 {} 行不是有效 JSON: {} (invalid_copilot_otel_json)",
                index + 1,
                err
            )
        })?;
        let signal = record.get("type").and_then(Value::as_str);
        let resource = resource_attributes(&record);
        let matching = text_scope(&record) == Some(INSTRUMENTATION_SCOPE)
            && resource.and_then(|attrs| string(attrs, "service.name")) == Some(SERVICE_NAME);
        if !matching {
            parsed.diagnostics.foreign_records += 1;
            continue;
        }
        match signal {
            Some("span") => {
                parsed.diagnostics.spans += 1;
                if let Some(trace) = record.get("traceId").and_then(Value::as_str) {
                    trace_first.entry(trace.to_owned()).or_insert(line_offset);
                }
                let attrs = attributes(&record).ok_or_else(|| {
                    format!(
                        "第 {} 行的 Copilot span 缺少 attributes (invalid_copilot_otel_span)",
                        index + 1
                    )
                })?;
                parsed.diagnostics.content_attributes += content_attribute_count(&record, attrs);
                match string(attrs, "gen_ai.operation.name") {
                    Some("invoke_agent") => {
                        parsed.diagnostics.invoke_agent_spans += 1;
                        let root = attrs
                            .get("gen_ai.agent.invocation.root")
                            .and_then(Value::as_bool)
                            == Some(true);
                        if root {
                            parsed.diagnostics.root_invocations += 1;
                        } else {
                            parsed.diagnostics.subagent_invocations += 1;
                        }
                        if let Some(definition) = string(attrs, "gen_ai.agent.id")
                            .or_else(|| string(attrs, "gen_ai.agent.name"))
                        {
                            parsed.agent_definitions.insert(definition.to_owned());
                        }
                        if let Some(instance) = string(attrs, "github.copilot.agent.instance_id")
                            .or_else(|| string(attrs, "gen_ai.agent.instance.id"))
                        {
                            parsed.agent_instances.insert(instance.to_owned());
                        }
                        if let Some(invocation) = parse_invocation(&record, attrs, line_offset) {
                            parsed.invocations.push(invocation);
                        }
                    }
                    Some("execute_tool") => {
                        parsed.diagnostics.tool_spans += 1;
                        if let Some(tool) = parse_tool(&record, attrs, line_offset) {
                            match tool.status {
                                TerminalStatus::Failed => {
                                    parsed.diagnostics.error_spans += 1;
                                }
                                TerminalStatus::Cancelled => {
                                    parsed.diagnostics.cancelled_spans += 1;
                                }
                                TerminalStatus::Unknown => {
                                    parsed.diagnostics.unknown_spans += 1;
                                }
                                _ => {}
                            }
                            if tool.status == TerminalStatus::Pending {
                                parsed.diagnostics.pending_tools += 1;
                                if parsed.diagnostics.first_pending_offset.is_none() {
                                    parsed.diagnostics.first_pending_offset = Some(line_offset);
                                }
                            }
                            parsed.tools.push(tool);
                        }
                    }
                    Some("chat") => {
                        let call = parse_call(&record, attrs, line_offset).ok_or_else(|| {
                            format!(
                                "第 {} 行的 chat span 缺少 trace/span identity (invalid_copilot_chat_span)",
                                index + 1
                            )
                        })?;
                        if string(attrs, "gen_ai.request.previous_response.id").is_some() {
                            parsed.diagnostics.continuation_chats += 1;
                        }
                        if let Some(instance) = string(attrs, "github.copilot.agent.instance_id")
                            .or_else(|| string(attrs, "gen_ai.agent.instance.id"))
                        {
                            parsed.agent_instances.insert(instance.to_owned());
                        }
                        match call.status {
                            TerminalStatus::Failed => {
                                parsed.diagnostics.error_spans += 1;
                            }
                            TerminalStatus::Cancelled => {
                                parsed.diagnostics.cancelled_spans += 1;
                            }
                            TerminalStatus::Unknown => {
                                parsed.diagnostics.unknown_spans += 1;
                            }
                            _ => {}
                        }
                        if let Some(interaction) = &call.interaction {
                            *interactions.entry(interaction.clone()).or_default() += 1;
                        }
                        if call.status == TerminalStatus::Pending {
                            parsed.diagnostics.pending_calls += 1;
                            if parsed.diagnostics.first_pending_offset.is_none() {
                                parsed.diagnostics.first_pending_offset = Some(line_offset);
                            }
                        }
                        parsed.calls.push(call);
                    }
                    _ => {}
                }
            }
            Some("metric") => parsed.diagnostics.metrics += 1,
            _ => parsed.diagnostics.unsupported_records += 1,
        }
    }

    // A trace is attributable when it holds a verified root invocation,
    // either its own or the one of the parent trace that a subagent chain
    // resolves to. The App exports the root span only when the invocation
    // ends, so a file captured mid-session holds chat and tool spans whose
    // trace has no root yet; those stay pending and the cursor stops at
    // their first span instead of failing the whole import.
    let mut verified_traces: BTreeSet<String> = BTreeSet::new();
    for call in &parsed.calls {
        if parsed
            .owning_root(&call.trace, call.conversation.as_deref())
            .is_some()
        {
            verified_traces.insert(call.trace.clone());
        }
    }
    for tool in &parsed.tools {
        if parsed
            .owning_root(&tool.trace, tool.conversation.as_deref())
            .is_some()
        {
            verified_traces.insert(tool.trace.clone());
        }
    }
    for call in &mut parsed.calls {
        if !verified_traces.contains(&call.trace) {
            call.status = TerminalStatus::Pending;
        }
    }
    for tool in &mut parsed.tools {
        tool.verified = verified_traces.contains(&tool.trace);
    }
    parsed.settle_tools(false, |_| None);
    let mut error_spans = 0;
    let mut unknown_spans = 0;
    let mut cancelled_spans = 0;
    for status in parsed
        .calls
        .iter()
        .map(|call| call.status)
        .chain(parsed.tools.iter().map(|tool| tool.status))
    {
        match status {
            TerminalStatus::Failed => error_spans += 1,
            TerminalStatus::Unknown => unknown_spans += 1,
            TerminalStatus::Cancelled => cancelled_spans += 1,
            TerminalStatus::Pending | TerminalStatus::Succeeded => {}
        }
    }
    parsed.diagnostics.error_spans = error_spans;
    parsed.diagnostics.unknown_spans = unknown_spans;
    parsed.diagnostics.cancelled_spans = cancelled_spans;
    parsed.diagnostics.pending_calls = parsed
        .calls
        .iter()
        .filter(|call| matches!(call.status, TerminalStatus::Pending))
        .count();
    parsed.diagnostics.pending_tools = parsed
        .tools
        .iter()
        .filter(|tool| matches!(tool.status, TerminalStatus::Pending))
        .count();
    // A tool can be pending in a verified trace, for the request it names.
    let first_tool = parsed
        .tools
        .iter()
        .filter(|tool| tool.status == TerminalStatus::Pending)
        .map(|tool| tool.offset)
        .min();
    if let Some(offset) = parsed
        .calls
        .iter()
        .filter(|call| !verified_traces.contains(&call.trace))
        .filter_map(|call| trace_first.get(call.trace.as_str()))
        .chain(
            parsed
                .tools
                .iter()
                .filter(|tool| !verified_traces.contains(&tool.trace))
                .filter_map(|tool| trace_first.get(tool.trace.as_str())),
        )
        .copied()
        .chain(first_tool)
        .min()
    {
        parsed.diagnostics.first_pending_offset = match parsed.diagnostics.first_pending_offset {
            Some(existing) => Some(existing.min(offset)),
            None => Some(offset),
        };
    }

    parsed.diagnostics.chat_spans = parsed.calls.len();
    parsed.diagnostics.source_sessions = parsed.unique_source_sessions();
    parsed.diagnostics.response_id_calls = parsed.unique_response_ids();
    parsed.diagnostics.trace_span_fallback_calls = parsed
        .calls
        .iter()
        .filter(|call| call.response.is_none())
        .count();
    parsed.diagnostics.canonical_call_candidates = parsed.unique_call_identities().len();
    parsed.diagnostics.repeated_interaction_ids =
        interactions.values().filter(|count| **count > 1).count();
    parsed.diagnostics.agent_definitions = parsed.agent_definitions.len();
    parsed.diagnostics.agent_instances = parsed.agent_instances.len();
    parsed.diagnostics.calls = parsed.calls.iter().map(summary).collect();
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = r#"{"type":"span","traceId":"trace-a","spanId":"span-a","name":"chat model-a","startTime":[1,0],"endTime":[2,0],"attributes":{"gen_ai.operation.name":"chat","gen_ai.request.model":"auto","gen_ai.response.model":"model-a","gen_ai.conversation.id":"session-a","gen_ai.response.id":"call-a","github.copilot.interaction_id":"interaction-a","github.copilot.service_request_id":"service-a","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":10,"gen_ai.usage.cache_read.input_tokens":3,"gen_ai.usage.output_tokens":2},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.125"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.125"}}"#;
    const INVOCATION: &str = r#"{"type":"span","traceId":"trace-a","spanId":"span-root","name":"invoke_agent","startTime":[0,0],"endTime":[3,0],"attributes":{"gen_ai.operation.name":"invoke_agent","gen_ai.conversation.id":"session-a","gen_ai.agent.invocation.root":true},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.125"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.125"}}"#;

    #[test]
    fn parses_one_flattened_file_chat_without_content() {
        let parsed = parse(&format!("{INVOCATION}\n{CHAT}\n")).unwrap();
        assert_eq!(parsed.call_count(), 1);
        assert_eq!(parsed.diagnostics.response_id_calls, 1);
        assert_eq!(
            parsed.diagnostics.calls[0].status,
            TerminalStatus::Succeeded
        );
        assert_eq!(
            parsed.diagnostics.calls[0].model_resolution,
            ModelResolution::Different
        );
        assert_eq!(parsed.diagnostics.calls[0].usage.input_tokens, Some(10));
        assert_eq!(parsed.diagnostics.content_attributes, 0);
    }

    #[test]
    fn a_chat_trace_without_its_root_invocation_stays_pending() {
        let parsed = parse(CHAT).unwrap();
        assert_eq!(parsed.call_count(), 1);
        assert_eq!(parsed.diagnostics.calls[0].status, TerminalStatus::Pending);
        assert_eq!(parsed.diagnostics.pending_calls, 1);
        assert_eq!(parsed.diagnostics.first_pending_offset, Some(0));
        assert_eq!(parsed.diagnostics.error_spans, 0);
        assert_eq!(parsed.diagnostics.unknown_spans, 0);
    }

    #[test]
    fn mixed_signals_and_foreign_products_are_counted_separately() {
        let metric = r#"{"type":"metric","name":"gen_ai.client.inference.duration","dataPoints":[],"resource":{"attributes":{"service.name":"github-copilot"}},"instrumentationScope":{"name":"github.copilot"}}"#;
        let foreign = r#"{"type":"span","attributes":{},"resource":{"attributes":{"service.name":"other"}},"instrumentationScope":{"name":"other"}}"#;
        let parsed = parse(&format!("{CHAT}\n{metric}\n{foreign}\n")).unwrap();
        assert_eq!(parsed.diagnostics.spans, 1);
        assert_eq!(parsed.diagnostics.metrics, 1);
        assert_eq!(parsed.diagnostics.foreign_records, 1);
    }

    #[test]
    fn repeated_interaction_does_not_reduce_distinct_calls() {
        let second = CHAT
            .replace("trace-a", "trace-b")
            .replace("span-a", "span-b")
            .replace("call-a", "call-b");
        let parsed = parse(&format!("{CHAT}\n{second}\n")).unwrap();
        assert_eq!(parsed.call_count(), 2);
        assert_eq!(parsed.unique_response_ids(), 2);
        assert_eq!(parsed.diagnostics.repeated_interaction_ids, 1);
    }

    #[test]
    fn repeated_span_observations_keep_one_call_candidate() {
        let parsed = parse(&format!("{CHAT}\n{CHAT}\n")).unwrap();
        assert_eq!(parsed.diagnostics.chat_spans, 2);
        assert_eq!(parsed.diagnostics.canonical_call_candidates, 1);
    }

    #[test]
    fn content_capture_on_span_events_is_reported_without_echoing_content() {
        let captured = CHAT.replace(
            "\"status\":{\"code\":0},",
            "\"status\":{\"code\":0},\"events\":[{\"name\":\"prompt\",\"attributes\":{\"gen_ai.input.messages\":\"secret\"}}],",
        );
        let parsed = parse(&captured).unwrap();
        assert_eq!(parsed.diagnostics.content_attributes, 1);
        let output = serde_json::to_string(&parsed.diagnostics).unwrap();
        assert!(!output.contains("secret"));
    }

    #[test]
    fn explicit_ingest_builds_one_immutable_call_and_public_evidence() {
        let parsed = parse(&format!("{INVOCATION}\n{CHAT}\n")).unwrap();
        let events = parsed
            .events("run_01kbg8m2q4r6t8v9x0z2b4d6f8", "producer")
            .unwrap();
        assert!(
            events
                .iter()
                .any(|event| matches!(event.payload, EventPayload::CopilotPrimary { .. }))
        );
        assert!(
            events
                .iter()
                .any(|event| matches!(event.payload, EventPayload::CopilotUnitOwnership { .. }))
        );
        let requests: Vec<_> = events
            .iter()
            .filter(|event| matches!(event.payload, EventPayload::RequestCompleted { .. }))
            .collect();
        assert_eq!(requests.len(), 1);
        let public = serde_json::to_string(&events).unwrap();
        assert!(!public.contains("session-a"));
        assert!(!public.contains("call-a"));
        assert!(!public.contains("interaction-a"));
        assert!(!public.contains("trace-a"));
    }

    #[test]
    fn retry_continuation_counts_each_emitted_call_once() {
        let raw = include_str!("../../tests/fixtures/copilot-cli-1.0.125/retry-otel.jsonl");
        let parsed = parse(raw).unwrap();
        assert_eq!(parsed.diagnostics.continuation_chats, 1);
        assert_eq!(parsed.call_count(), 2);
        let events = parsed
            .events("run_01kbg8m2q4r6t8v9x0z2b4d703", "producer")
            .unwrap();
        let mut request_ids: Vec<&str> = events
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::RequestCompleted { request_id, .. } => Some(request_id.as_str()),
                _ => None,
            })
            .collect();
        request_ids.sort_unstable();
        request_ids.dedup();
        assert_eq!(request_ids.len(), 2, "each emitted attempt is one request");
    }

    #[test]
    fn subagent_instances_stay_distinct_from_the_root_invocation() {
        let raw = include_str!("../../tests/fixtures/copilot-cli-1.0.125/subagent-otel.jsonl");
        let parsed = parse(raw).unwrap();
        assert_eq!(parsed.diagnostics.root_invocations, 1);
        assert_eq!(parsed.diagnostics.subagent_invocations, 1);
        assert_eq!(parsed.diagnostics.agent_definitions, 2);
        assert_eq!(parsed.diagnostics.agent_instances, 2);
        assert_eq!(parsed.call_count(), 2);
        let events = parsed
            .events("run_01kbg8m2q4r6t8v9x0z2b4d704", "producer")
            .unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| matches!(event.payload, EventPayload::RequestCompleted { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn app_subagent_trace_is_non_root_and_registers_only_the_agent_name() {
        let raw = include_str!("../../tests/fixtures/copilot-app-1.0.126/subagent-otel.jsonl");
        let parsed = parse(raw).unwrap();
        assert_eq!(parsed.diagnostics.invoke_agent_spans, 2);
        assert_eq!(parsed.diagnostics.root_invocations, 1);
        assert_eq!(parsed.diagnostics.subagent_invocations, 1);
        // The App emits `gen_ai.agent.name` for a subagent and no instance ID,
        // so the definition registers and the instance set stays empty.
        assert_eq!(parsed.diagnostics.agent_definitions, 1);
        assert_eq!(parsed.diagnostics.agent_instances, 0);
        assert_eq!(parsed.call_count(), 2);
        assert_eq!(parsed.diagnostics.tool_spans, 2);
    }

    #[test]
    fn cancelled_call_is_cancelled_not_succeeded() {
        let raw = include_str!("../../tests/fixtures/copilot-cli-1.0.125/abort-otel.jsonl");
        let parsed = parse(raw).unwrap();
        assert_eq!(parsed.diagnostics.cancelled_spans, 1);
        let events = parsed
            .events("run_01kbg8m2q4r6t8v9x0z2b4d705", "producer")
            .unwrap();
        let statuses: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::RequestCompleted { status, .. } => Some(status),
                _ => None,
            })
            .collect();
        assert_eq!(statuses, vec![&RunStatus::Cancelled]);
    }

    #[test]
    fn failed_call_without_usage_still_counts_as_one_unknown_request() {
        let raw = include_str!("../../tests/fixtures/copilot-cli-1.0.125/failed-otel.jsonl");
        let parsed = parse(raw).unwrap();
        assert_eq!(parsed.call_count(), 1);
        assert_eq!(parsed.diagnostics.tool_spans, 1);
        assert_eq!(parsed.diagnostics.calls[0].status, TerminalStatus::Failed);
        let events = parsed
            .events("run_01kbg8m2q4r6t8v9x0z2b4d702", "producer")
            .unwrap();
        let requests: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::RequestCompleted { status, usage, .. } => Some((status, usage)),
                _ => None,
            })
            .collect();
        assert_eq!(requests.len(), 1, "a failed dispatched call is one request");
        assert_eq!(*requests[0].0, RunStatus::Failed);
        assert!(requests[0].1.input_tokens.is_none());
        assert!(requests[0].1.output_tokens.is_none());
        let tools: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::ToolCallCompleted { status, .. } => Some(status),
                _ => None,
            })
            .collect();
        assert_eq!(tools, vec![&ToolStatus::Failed]);
    }

    #[test]
    fn tool_span_uses_verified_tool_id_and_explicit_request_relation() {
        let raw = include_str!("../../tests/fixtures/copilot-cli-1.0.125/tool-otel.jsonl");
        let parsed = parse(raw).unwrap();
        assert_eq!(parsed.call_count(), 2);
        assert_eq!(parsed.diagnostics.tool_spans, 1);
        let events = parsed
            .events("run_01kbg8m2q4r6t8v9x0z2b4d6f8", "producer")
            .unwrap();
        let request_ids: BTreeSet<&str> = events
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::RequestCompleted { request_id, .. } => Some(request_id.as_str()),
                _ => None,
            })
            .collect();
        let tools: Vec<_> = events
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::ToolCallCompleted {
                    request_id, status, ..
                } => Some((request_id.as_deref(), status)),
                _ => None,
            })
            .collect();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].1, &ToolStatus::Succeeded);
        assert!(
            tools[0]
                .0
                .is_some_and(|request| request_ids.contains(request))
        );
    }

    #[test]
    fn only_a_finished_chat_makes_a_file_importable() {
        let run = "run_01kbg8m2q4r6t8v9x0z2b4d706";
        let tool = INVOCATION
            .replace("span-root", "span-tool")
            .replace("invoke_agent", "execute_tool")
            .replace(
                r#""gen_ai.agent.invocation.root":true"#,
                r#""gen_ai.tool.name":"powershell","gen_ai.tool.call.id":"tool-a""#,
            );
        let running = CHAT.replace(r#""endTime":[2,0],"#, "");
        for waiting in [
            format!("{INVOCATION}\n{tool}\n"),
            format!("{INVOCATION}\n{tool}\n{running}\n"),
        ] {
            let parsed = parse(&waiting).unwrap();
            assert_eq!(parsed.diagnostics.pending_tools, 0);
            assert!(!parsed.has_final_calls());
            // The tool and its root are kept for the import that takes them.
            assert_eq!(parsed.pending_offsets()[0], 0);
            let refused = parsed.events(run, "producer").unwrap_err();
            assert!(refused.contains("(copilot_no_final_chat)"), "{refused}");
        }
        let finished = parse(&format!("{INVOCATION}\n{tool}\n{CHAT}\n")).unwrap();
        assert!(finished.has_final_calls());
        assert!(finished.events(run, "producer").is_ok());
    }

    /// A subagent tool is verified over two traces, so holding it keeps the
    /// lines of both.
    #[test]
    fn a_held_tool_is_not_imported_and_keeps_the_lines_that_verify_it() {
        let run = "run_01kbg8m2q4r6t8v9x0z2b4d706";
        let raw = include_str!("../../tests/fixtures/copilot-app-1.0.126/subagent-otel.jsonl");
        let without_request: String = raw
            .split_inclusive('\n')
            .filter(|line| !line.contains(r#""spanId":"span-app-sub-chat""#))
            .collect();
        let tools = |parsed: &Parsed| {
            let events = parsed.events(run, "producer").unwrap();
            events
                .iter()
                .filter(|event| matches!(event.payload, EventPayload::ToolCallCompleted { .. }))
                .count()
        };
        let line = |span: &str| {
            let span = format!(r#""spanId":"{span}""#);
            let before = without_request
                .split_inclusive('\n')
                .take_while(|line| !line.contains(&span));
            before.map(str::len).sum::<usize>() as u64
        };

        let mut parsed = parse(&without_request).unwrap();
        assert_eq!(tools(&parsed), 2);
        assert_eq!(parsed.pending_offsets(), Vec::<u64>::new());
        parsed.settle_tools(true, |_| None);
        assert_eq!(tools(&parsed), 1);
        assert_eq!(parsed.diagnostics.pending_tools, 1);
        let mut needed = [
            "span-app-root",
            "span-app-task",
            "span-app-sub-agent",
            "span-app-sub-tool",
        ]
        .map(line);
        needed.sort_unstable();
        assert_eq!(parsed.pending_offsets(), needed);

        // With its request here, no tool is held.
        let mut whole = parse(raw).unwrap();
        whole.settle_tools(true, |_| None);
        assert_eq!(whole.diagnostics.pending_tools, 0);
    }

    #[test]
    fn a_published_request_stands_only_for_a_tool_that_names_it() {
        let run = "run_01kbg8m2q4r6t8v9x0z2b4d706";
        let raw = include_str!("../../tests/fixtures/copilot-cli-1.0.125/tool-otel.jsonl");
        let request = |events: &[EventEnvelope]| {
            events
                .iter()
                .find_map(|event| match &event.payload {
                    EventPayload::ToolCallCompleted { request_id, .. } => Some(request_id.clone()),
                    _ => None,
                })
                .unwrap()
        };
        let published = parse(raw).unwrap().events(run, "producer").unwrap();
        let known = request(&published);
        assert!(known.is_some());

        let rest: String = raw
            .split_inclusive('\n')
            .filter(|line| !line.contains(r#""spanId":"span-chat-one-fixture""#))
            .collect();
        let other = rest
            .replace(
                r#"model_call.span_id":"span-chat-one-fixture"#,
                r#"model_call.span_id":"span-other"#,
            )
            .replace(
                r#"model_call.response_id":"call-tool-request-one-fixture"#,
                r#"model_call.response_id":"call-other"#,
            );
        assert_ne!(rest, other);
        let find = |id: &str| published.iter().find(|event| event.ingest_event_id == id);
        for (text, expected) in [(&rest, known), (&other, None)] {
            let mut parsed = parse(text).unwrap();
            assert_eq!(request(&parsed.events(run, "producer").unwrap()), None);
            parsed.settle_tools(false, find);
            assert_eq!(request(&parsed.events(run, "producer").unwrap()), expected);
        }

        // One name leads to the published request, the other to one that is
        // here.
        let torn = rest.replace(
            r#"model_call.response_id":"call-tool-request-one-fixture"#,
            r#"model_call.response_id":"call-tool-request-two-fixture"#,
        );
        assert_ne!(rest, torn);
        let mut parsed = parse(&torn).unwrap();
        parsed.settle_tools(false, find);
        let refused = parsed.events(run, "producer").unwrap_err();
        assert!(
            refused.contains("(copilot_tool_request_conflict)"),
            "{refused}"
        );
    }

    /// A tool can be read again when the root of its invocation is gone. A
    /// watcher keeps its line only while the call is not published.
    #[test]
    fn a_published_tool_without_its_root_needs_no_later_round() {
        let raw = include_str!("../../tests/fixtures/copilot-cli-1.0.125/tool-otel.jsonl");
        let lines = |spans: &[&str]| -> String {
            let named = |line: &&str| {
                spans
                    .iter()
                    .any(|span| line.contains(&format!(r#""spanId":"{span}""#)))
            };
            raw.split_inclusive('\n').filter(named).collect()
        };
        let first = lines(&[
            "span-agent-fixture",
            "span-tool-fixture",
            "span-chat-two-fixture",
        ]);
        let published = parse(&first)
            .unwrap()
            .events("run_01kbg8m2q4r6t8v9x0z2b4d706", "producer")
            .unwrap();
        let mut parsed = parse(&lines(&["span-tool-fixture"])).unwrap();
        assert_eq!(parsed.pending_offsets(), [0]);
        parsed.settle_tools(false, |id| {
            published.iter().find(|event| event.ingest_event_id == id)
        });
        assert_eq!(parsed.diagnostics.pending_tools, 1);
        assert_eq!(parsed.pending_offsets(), Vec::<u64>::new());
    }

    #[test]
    fn another_run_reuses_the_public_primary_registration() {
        let parsed = parse(&format!("{INVOCATION}\n{CHAT}\n")).unwrap();
        let mut first = parsed
            .events("run_01kbg8m2q4r6t8v9x0z2b4d6f8", "producer")
            .unwrap();
        let primary = first
            .iter()
            .find(|event| matches!(event.payload, EventPayload::CopilotPrimary { .. }))
            .cloned()
            .unwrap();
        let existing = vec![serde_json::to_string(&primary).unwrap()];
        Parsed::reconcile_existing_primary(&mut first, &existing).unwrap();
        assert!(
            !first
                .iter()
                .any(|event| matches!(event.payload, EventPayload::CopilotPrimary { .. }))
        );
    }
}
