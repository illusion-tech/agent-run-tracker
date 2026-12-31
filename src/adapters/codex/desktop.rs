//! Projection of a single Desktop rollout. Native IDs are transient join keys.
//! No free-form message, call input or result body enters an ART event.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::{Deserialize, de::IgnoredAny};
use serde_json::value::RawValue;

use crate::adapters::{AnchorResolver, parse_rfc3339_to_epoch_ms};
use crate::identity::{CODEX_DESKTOP, DesktopRecord, PublicAnchor, RecordKey};
use crate::redaction::looks_like_secret_token;
use crate::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload, MetricMode,
    MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
};

use super::totals::{INCOMPLETE_FIELDS, Totals};
use super::{CodexUsage, DesktopFilter, Diagnostics, HostedScope, HostedTools};

mod child;
mod code_mode;
mod hosted;

pub const SOURCE_NAME: &str = CODEX_DESKTOP;
pub const ADAPTER_VERSION: &str = "codex-desktop-0.1";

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
    session_id: Option<String>,
    parent_thread_id: Option<String>,
    cli_version: Option<serde_json::Value>,
    #[serde(default)]
    missing_initial_baseline: bool,
}

/// Strict, input-only metadata for a guarded launch or a direct replay
/// relying on that launch. Older Desktop logs can still be read without it.
#[derive(Deserialize)]
pub struct HistoryHeader {
    pub id: String,
    pub session_id: Option<String>,
    pub parent_thread_id: Option<String>,
    pub cli_version: Option<serde_json::Value>,
    pub history_base: Option<crate::execution::HistoryBase>,
    #[serde(default)]
    missing_initial_baseline: bool,
    forked_from_ordinal_exclusive: Option<u64>,
    forked_from_id: Option<String>,
}

impl HistoryHeader {
    /// Direct imports have no independent launch. Only the native root or
    /// a thread with that root as its immediate parent can use a binding.
    fn direct_base(payload: &RawValue, ordinal: u64) -> Option<crate::execution::HistoryBase> {
        let header: Self = serde_json::from_str(payload.get()).ok()?;
        let root = header.session_id.as_ref().unwrap_or(&header.id);
        if !header.valid_at(ordinal)
            || header.parent_thread_id.as_ref() != (root != &header.id).then_some(root)
        {
            return None;
        }
        header.history_base
    }

    pub fn valid_at(&self, ordinal: u64) -> bool {
        !self.missing_initial_baseline
            && self.forked_from_ordinal_exclusive.is_none()
            && self.forked_from_id.is_none()
            && self.history_base.as_ref().is_none_or(|base| {
                base.end_ordinal_exclusive == ordinal
                    && self
                        .cli_version
                        .as_ref()
                        .and_then(|v| v.as_str())
                        .is_some_and(|v| crate::observations::CODEX_HISTORY_VERSIONS.contains(&v))
            })
    }
}

/// A rollback invalidates earlier positions even outside the selected range.
pub fn breaks_history(kind: &str, missing_initial_baseline: bool) -> bool {
    missing_initial_baseline || kind == "thread_rolled_back"
}

#[derive(Clone, Default, Deserialize)]
struct Context {
    #[serde(skip)]
    ordinal: u64,
    turn_id: Option<String>,
    model: Option<String>,
    effort: Option<String>,
}

#[derive(Deserialize)]
struct Response {
    session_id: Option<String>,
    thread_id: Option<String>,
    parent_thread_id: Option<String>,
    turn_id: Option<String>,
    response_id: Option<String>,
    model: Option<String>,
    usage: Option<CodexUsage>,
}

struct ResponseMetadata {
    ordinal: u64,
    model: Option<String>,
    turn_id: Option<String>,
    turn_context: Option<Context>,
}

struct ObservedResponse {
    at: Position,
    last_ordinal: u64,
    usage: NormalizedUsage,
    identified: bool,
    // Only an explicitly identified native launch can attest a T3 binding.
    matches_launch: bool,
    fallback_context: Option<Context>,
    records: Vec<ResponseMetadata>,
}

impl ObservedResponse {
    /// Agreement checks inspect every value but select the first. Record
    /// only its source, including the response that linked a turn context.
    fn context_values<'a>(
        &'a self,
        field: fn(&Context) -> Option<&String>,
        dependencies: &mut BTreeSet<u64>,
    ) -> impl Iterator<Item = &'a str> {
        self.records
            .iter()
            .filter_map(move |r| {
                let context = r.turn_context.as_ref()?;
                Some((field(context)?.as_str(), r.ordinal, context.ordinal))
            })
            .enumerate()
            .map(move |(index, (value, request, context))| {
                if index == 0 {
                    dependencies.extend([request, context]);
                }
                value
            })
    }

    fn fallback<'a>(
        &'a self,
        turn: Option<&str>,
        field: fn(&Context) -> Option<&String>,
        dependencies: &mut BTreeSet<u64>,
    ) -> Option<&'a str> {
        let context = self.fallback_context.as_ref()?;
        let value = field(context)?;
        if turn.is_some_and(|t| context.turn_id.as_deref() != Some(t)) {
            // A later explicit turn can also remove a fallback value.
            let source = self.records.iter().find(|r| r.turn_id.is_some())?;
            dependencies.insert(source.ordinal);
            return None;
        }
        dependencies.insert(context.ordinal);
        Some(value)
    }
}

#[derive(Deserialize)]
struct Item<'a> {
    namespace: Option<IgnoredAny>,
    #[serde(borrow)]
    arguments: Option<&'a RawValue>,
    #[serde(borrow)]
    output: Option<&'a RawValue>,
    #[serde(rename = "type")]
    kind: String,
    name: Option<String>,
    id: Option<String>,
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

#[derive(Deserialize)]
struct Compacted {
    compaction_response_id: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct McpEnd {
    call_id: String,
    result: McpResult,
}

#[derive(Deserialize)]
enum McpResult {
    Ok(McpSuccess),
    Err(IgnoredAny),
}

#[derive(Deserialize)]
struct McpSuccess {
    #[serde(alias = "isError")]
    is_error: Option<bool>,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum UsageKind {
    Response,
    SnapshotSummary,
}

struct Call {
    at: Position,
    name: String,
    kind: String,
    started_at_ms: Option<i64>,
    outcome: Option<Outcome>,
    unsupported: bool,
}

impl Call {
    fn settle(&mut self, at: Position, status: ToolStatus) -> Result<(), String> {
        match self.outcome {
            Some(previous) if status == ToolStatus::Unknown || status == previous.status => {}
            Some(previous) if previous.status != ToolStatus::Unknown => {
                return Err(format!(
                    "Codex Desktop 序号 {} 工具结果状态冲突",
                    at.ordinal
                ));
            }
            _ => {
                self.outcome = Some(Outcome {
                    status,
                    ended_at_ms: at.ms,
                })
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct Outcome {
    status: ToolStatus,
    ended_at_ms: Option<i64>,
}

struct ToolResult {
    at: Position,
    call_id: String,
    call_kind: &'static str,
    status: ToolStatus,
    requires_call: bool,
    pending: bool,
    poll: bool,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum ToolKey {
    Call(String),
    WebSearch(String),
    Position(u64),
}

impl ToolKey {
    /// The common identity survives a change in ordinal. A scoped T3
    /// attempt still has its own provider, session and thread identity.
    fn desktop_call(&self, thread: &PublicAnchor) -> Option<PublicAnchor> {
        let (namespace, id) = match self {
            Self::Call(id) => ("call", id),
            Self::WebSearch(id) => ("search", id),
            Self::Position(_) => return None,
        };
        Some(PublicAnchor::derive(
            "codex-desktop-tool-v1",
            &format!("{thread}:{namespace}:{id}"),
        ))
    }
}

pub(super) struct Rollout<'a> {
    preview: crate::adapters::preview::Evidence,
    run: &'a str,
    producer: &'a str,
    anchor: AnchorResolver,
    /// Resolved in `finish`, before any record is built.
    public_anchor: Option<PublicAnchor>,
    filter: &'a DesktopFilter,
    first: Option<u64>,
    last: Option<u64>,
    numbered: Option<bool>,
    history_base: Option<crate::execution::HistoryBase>,
    inherited: Option<child::Prefix>,
    /// A response may fill in missing metadata for reporting, never for a binding.
    launch_parent: Option<String>,
    recognized: bool,
    resumed: bool,
    session: Option<String>,
    /// A root session may be shared by several different native threads.
    native_session: Option<String>,
    thread: Option<String>,
    parent_thread: Option<String>,
    context: Context,
    contexts: HashMap<String, Context>,
    response_ids: HashMap<String, usize>,
    compactions: Vec<(u64, String)>,
    responses: Vec<ObservedResponse>,
    calls: BTreeMap<ToolKey, Call>,
    tool_results: Vec<ToolResult>,
    result_ordinals: BTreeSet<u64>,
    hosted: Option<HostedScope>,
    observations: hosted::Results,
    code_mode: Option<code_mode::Cells>,
    snapshots: BTreeMap<u64, (Position, Context)>,
    totals: Totals,
}

impl<'a> Rollout<'a> {
    pub(super) fn new(
        run: &'a str,
        producer: &'a str,
        explicit_anchor: Option<&str>,
        filter: &'a DesktopFilter,
        hosted: Option<HostedScope>,
    ) -> Self {
        Self {
            preview: crate::adapters::preview::Evidence::default(),
            run,
            producer,
            anchor: AnchorResolver::new(SOURCE_NAME, explicit_anchor),
            public_anchor: None,
            filter,
            first: None,
            last: None,
            numbered: None,
            history_base: None,
            inherited: None,
            launch_parent: None,
            recognized: false,
            resumed: false,
            session: None,
            native_session: None,
            thread: None,
            parent_thread: None,
            context: Context::default(),
            contexts: HashMap::new(),
            response_ids: HashMap::new(),
            compactions: Vec::new(),
            responses: Vec::new(),
            calls: BTreeMap::new(),
            tool_results: Vec::new(),
            result_ordinals: BTreeSet::new(),
            hosted,
            observations: hosted::Results::default(),
            code_mode: None,
            snapshots: BTreeMap::new(),
            totals: Totals::default(),
        }
    }

    pub(super) fn recognized(&self) -> bool {
        self.recognized
    }

    pub(super) fn note_position(&mut self, line: &Line<'_>, index: u64) -> Result<u64, String> {
        let ordinal = line.ordinal.unwrap_or(index);
        // Also see unrecognized top-level records skipped by the adapter.
        if line
            .kind
            .as_deref()
            .is_none_or(|kind| breaks_history(kind, line.missing_initial_baseline))
        {
            self.history_base = None;
        }
        if (self.inherited.is_some()
            && (line.ordinal != Some(index)
                || (index == 1 && line.kind.as_deref() != Some("session_meta"))))
            || self.numbered.is_some_and(|v| v != line.ordinal.is_some())
            || self.last.is_some_and(|last| ordinal <= last)
        {
            return Err("Codex Desktop ordinal 必须全程存在且严格递增，或全程省略".into());
        }
        self.numbered = Some(line.ordinal.is_some());
        self.first.get_or_insert(ordinal);
        self.last = Some(ordinal);
        if self.filter.includes(ordinal) {
            self.preview.position(ordinal);
        }
        Ok(ordinal)
    }

    pub(super) fn read(&mut self, line: Line<'_>, index: u64) -> Result<(), String> {
        let ordinal = self.note_position(&line, index)?;
        let kind = line.kind.as_deref().unwrap_or_default();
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
        let payload = line
            .payload
            .filter(|p| p.get().starts_with('{'))
            .ok_or_else(|| format!("Codex Desktop 序号 {ordinal} 缺少对象 payload"))?;
        if let Some(prefix) = &mut self.inherited
            && prefix.observe(ordinal, kind, payload)?
        {
            // Keep the original ordinals. No parent context, tools, results,
            // counters or compaction references enter the child projection.
            return Ok(());
        }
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
                if index == 0 && self.hosted.as_ref().is_some_and(|h| h.log.is_none()) {
                    self.inherited = child::Prefix::read(payload, line.ordinal, self.filter)?;
                }
                let version = session.cli_version.as_ref().and_then(|v| v.as_str());
                // Unknown metadata remains readable, but cannot attest a
                // rollback response. A suffix has one numbered header.
                self.history_base =
                    if index == 0 && line.ordinal.is_some() && !line.missing_initial_baseline {
                        self.launch_parent.clone_from(&session.parent_thread_id);
                        HistoryHeader::direct_base(payload, ordinal)
                    } else {
                        None
                    };
                if self.hosted.is_some() && version == Some("0.180.0") {
                    self.code_mode = Some(code_mode::Cells::default());
                }
                self.preview.observe_version(
                    session
                        .cli_version
                        .as_ref()
                        .map(|v| v.as_str().unwrap_or_default()),
                );
                self.resumed |= session.missing_initial_baseline;
                // Modern logs distinguish the shared session from this
                // thread. Keep the historical id anchor for older logs.
                if let Some(root) = session.session_id {
                    if self.session.is_none()
                        && self.native_session.is_some()
                        && session.id.as_ref().is_some_and(|id| id != &root)
                    {
                        return Err("Codex Desktop 迟到的线程信息不能迁移已识别的来源 (late_thread_identity)".into());
                    }
                    check_session(&mut self.native_session, Some(root), self.producer)?;
                    check_session(&mut self.thread, session.id.clone(), self.producer)?;
                    check_session(
                        &mut self.parent_thread,
                        session.parent_thread_id,
                        self.producer,
                    )?;
                } else {
                    check_session(&mut self.native_session, session.id.clone(), self.producer)?;
                }
                check_session(&mut self.session, session.id, self.producer)?;
            }
            "turn_context" => {
                self.context = decode(payload, ordinal)?;
                self.context.ordinal = ordinal;
                if let Some(id) = &self.context.turn_id {
                    self.contexts.insert(id.clone(), self.context.clone());
                }
            }
            "token_usage_record" => self.response(at, decode(payload, ordinal)?)?,
            "compacted" => {
                // Older markers may have no usable ID. They supply no usage.
                if let Some(serde_json::Value::String(id)) =
                    decode::<Compacted>(payload, ordinal)?.compaction_response_id
                    && !id.trim().is_empty()
                {
                    self.compactions.push((ordinal, id));
                }
            }
            "event_msg" => self.message(at, decode(payload, ordinal)?, payload)?,
            "response_item" => self.item(at, decode(payload, ordinal)?)?,
            _ => {}
        }
        Ok(())
    }

    fn response(&mut self, at: Position, response: Response) -> Result<(), String> {
        let ordinal = at.ordinal;
        // An inferred session or thread may suffice for ordinary Desktop
        // reporting, but cannot attest a guarded response on a branch.
        let matches_launch = response.session_id == self.native_session
            && response.thread_id == self.session
            && (response.parent_thread_id.is_none()
                || response.parent_thread_id == self.launch_parent);
        check_session(&mut self.native_session, response.session_id, self.producer)?;
        // A thread ID is not proven equal to the session ID; keep it a separate check.
        check_session(&mut self.thread, response.thread_id, self.producer)?;
        check_session(
            &mut self.parent_thread,
            response.parent_thread_id,
            self.producer,
        )?;
        let usage: NormalizedUsage = response.usage.unwrap_or_default().into();
        usage.validate_subset_invariants()?;
        let turn_id = response.turn_id.filter(|id| !id.is_empty());
        let metadata = ResponseMetadata {
            ordinal,
            model: response.model,
            turn_context: turn_id
                .as_ref()
                .and_then(|id| self.contexts.get(id))
                .cloned(),
            turn_id,
        };
        let response_id = response.response_id.filter(|id| !id.is_empty());
        let identified = response_id.is_some();
        if let Some(id) = response_id {
            if let Some(&index) = self.response_ids.get(&id) {
                let previous = &mut self.responses[index];
                if previous.usage != usage {
                    return Err(format!("Codex Desktop 序号 {ordinal} 重复响应的用量冲突"));
                }
                previous.last_ordinal = ordinal;
                previous.records.push(metadata);
                return Ok(());
            }
            self.response_ids.insert(id, self.responses.len());
        }
        self.totals.response(ordinal, usage.clone())?;
        self.responses.push(ObservedResponse {
            at,
            last_ordinal: ordinal,
            usage,
            identified,
            matches_launch,
            fallback_context: metadata.turn_id.is_none().then(|| self.context.clone()),
            records: vec![metadata],
        });
        Ok(())
    }

    fn request_event(
        &self,
        response: &ObservedResponse,
    ) -> Result<(EventEnvelope, BTreeSet<u64>), String> {
        let ordinal = response.at.ordinal;
        let mut dependencies = BTreeSet::new();
        let explicit_model = agreeing_models(
            response.records.iter().filter_map(|r| r.model.as_deref()),
            ordinal,
        )?;
        let explicit_turn = agreeing_metadata(
            response.records.iter().filter_map(|r| r.turn_id.as_deref()),
            ordinal,
            "所属 turn",
        )?;
        let effort = agreeing_metadata(
            response.context_values(|c| c.effort.as_ref(), &mut dependencies),
            ordinal,
            "effort",
        )?
        .or_else(|| response.fallback(explicit_turn, |c| c.effort.as_ref(), &mut dependencies));
        let mut context = Context {
            effort: effort.map(str::to_owned),
            ..Context::default()
        };
        if let Some(source) = response.records.iter().find(|r| r.model.is_some()) {
            dependencies.insert(source.ordinal);
        } else {
            context.model = agreeing_models(
                response.context_values(|c| c.model.as_ref(), &mut dependencies),
                ordinal,
            )?
            .or_else(|| response.fallback(explicit_turn, |c| c.model.as_ref(), &mut dependencies))
            .map(str::to_owned);
        }
        let mut gaps = Vec::new();
        if !response.identified {
            gaps.push("missing_response_id");
        }
        gaps.push("missing_request_latency");
        let mut event = self.usage_event(
            response.at,
            response.usage.clone(),
            &context,
            explicit_model,
            UsageKind::Response,
            gaps,
        )?;
        if response.last_ordinal > ordinal {
            i64::try_from(response.last_ordinal).map_err(|_| "Codex Desktop 响应修订序号溢出")?;
            event.ingest_event_id = self
                .key(DesktopRecord::Revision {
                    ordinal,
                    revision: response.last_ordinal,
                })
                .encode();
        }
        dependencies.remove(&ordinal);
        Ok((event, dependencies))
    }

    fn message(
        &mut self,
        at: Position,
        msg: Message<'_>,
        payload: &RawValue,
    ) -> Result<(), String> {
        let ordinal = at.ordinal;
        if breaks_history(&msg.kind, false) {
            self.history_base = None;
        }
        self.recognized |= matches!(
            msg.kind.as_str(),
            "token_count"
                | "task_started"
                | "task_complete"
                | "turn_aborted"
                | "user_message"
                | "agent_message"
                | "agent_reasoning"
                | "mcp_tool_call_end"
        );
        if let Some(cells) = &mut self.code_mode {
            match msg.kind.as_str() {
                "task_started" => cells.turn = ordinal,
                "task_complete" | "turn_aborted" => cells.turn = 0,
                _ => (),
            }
        }
        if msg.kind == "token_count"
            && let Some(info) = msg.info
            && let Some(total) = decode::<Counts>(info, ordinal)?.total_token_usage
        {
            let fresh = self.first == Some(0)
                && (self.numbered == Some(true) || self.session.is_some())
                && !self.resumed;
            self.totals.snapshot(ordinal, total.into(), fresh)?;
            self.snapshots.insert(ordinal, (at, self.context.clone()));
        }
        if msg.kind == "mcp_tool_call_end" {
            let end: McpEnd = decode(payload, ordinal)?;
            let status = match end.result {
                McpResult::Ok(result) if !result.is_error.unwrap_or(false) => ToolStatus::Succeeded,
                _ => ToolStatus::Failed,
            };
            self.tool_results.push(ToolResult {
                at,
                call_id: end.call_id,
                call_kind: "function_call",
                status,
                requires_call: false,
                pending: false,
                poll: false,
            });
        }
        Ok(())
    }

    fn item(&mut self, at: Position, item: Item<'_>) -> Result<(), String> {
        let ordinal = at.ordinal;
        if let Some(cells) = &mut self.code_mode {
            cells.observe(ordinal, &item);
        }
        let selected = self.filter.includes(ordinal);
        match item.kind.as_str() {
            "message" | "reasoning" => self.recognized = true,
            "function_call" | "custom_tool_call" => {
                self.recognized = true;
                let key = match item.call_id.filter(|id| !id.is_empty()) {
                    Some(id) => ToolKey::Call(id),
                    // Preserve the reason for the guarded CLI. Its projection
                    // rejects positional keys before authorizing this batch.
                    None if selected && self.hosted.is_some() => ToolKey::Position(ordinal),
                    None => return Err(format!("Codex Desktop 序号 {ordinal} 缺少 call_id")),
                };
                let name = item.name.unwrap_or_else(|| item.kind.clone());
                if selected && self.hosted.is_none() {
                    label(&name)?;
                }
                let call = Call {
                    at,
                    name,
                    kind: item.kind,
                    started_at_ms: at.ms,
                    outcome: None,
                    unsupported: false,
                };
                self.insert_call(key, call)?;
            }
            "function_call_output" | "custom_tool_call_output" => {
                self.recognized = true;
                let Some(id) = item.call_id else {
                    return missing_tool_call(ordinal, selected);
                };
                let pending = matches!(
                    item.status.as_deref(),
                    Some("in_progress" | "running" | "queued" | "pending")
                );
                if pending && item.success.is_some() {
                    return Err(format!("Codex Desktop 序号 {ordinal} 工具结果状态冲突"));
                }
                let status = tool_status(item.status.as_deref(), item.success, ordinal)?;
                let call_kind = if item.kind == "function_call_output" {
                    "function_call"
                } else {
                    "custom_tool_call"
                };
                self.tool_results.push(ToolResult {
                    at,
                    call_id: id,
                    call_kind,
                    status,
                    requires_call: true,
                    pending,
                    poll: false,
                });
            }
            "web_search_call" => {
                self.recognized = true;
                self.web_search(at, item)?;
            }
            "local_shell_call" | "tool_search_call" | "image_generation_call" => {
                self.recognized = true;
                let key = if item.kind == "local_shell_call" || self.hosted.is_some() {
                    item.call_id
                        .or(item.id)
                        .filter(|id| !id.is_empty())
                        .map_or(ToolKey::Position(ordinal), ToolKey::Call)
                } else {
                    ToolKey::Position(ordinal)
                };
                self.insert_call(
                    key,
                    Call {
                        at,
                        name: item.kind.clone(),
                        kind: item.kind,
                        started_at_ms: None,
                        outcome: Some(Outcome {
                            status: ToolStatus::Unknown,
                            ended_at_ms: None,
                        }),
                        unsupported: true,
                    },
                )?;
            }
            _ => {}
        }
        Ok(())
    }

    fn insert_call(&mut self, key: ToolKey, call: Call) -> Result<(), String> {
        let ordinal = call.at.ordinal;
        if self.calls.insert(key, call).is_some() {
            return Err(format!("Codex Desktop 序号 {ordinal} 调用标识冲突"));
        }
        Ok(())
    }

    fn settle_tool_results(&mut self) -> Result<(), String> {
        if let Some(cells) = &self.code_mode {
            cells.settle(&self.calls, &mut self.tool_results, &mut self.observations)?;
        }
        for result in self.tool_results.drain(..) {
            let ordinal = result.at.ordinal;
            let Some(call) = self.calls.get_mut(&ToolKey::Call(result.call_id)) else {
                missing_tool_call(
                    ordinal,
                    result.requires_call && self.filter.includes(ordinal),
                )?;
                continue;
            };
            if call.kind == result.call_kind {
                if result.poll {
                    continue;
                }
                if self.hosted.is_some() {
                    self.observations
                        .add(call, result.at, result.status, result.pending);
                } else if !result.pending {
                    call.settle(result.at, result.status)?;
                    if self.filter.includes(call.at.ordinal) {
                        self.result_ordinals.insert(ordinal);
                    }
                }
            } else if result.requires_call
                && !(call.kind == "local_shell_call" && result.call_kind == "function_call")
            {
                return Err(format!("Codex Desktop 序号 {ordinal} 工具结果类型冲突"));
            }
        }
        Ok(())
    }

    fn web_search(&mut self, at: Position, item: Item<'_>) -> Result<(), String> {
        let id = item.id.filter(|id| !id.is_empty());
        let running = matches!(
            item.status.as_deref(),
            Some("in_progress" | "queued" | "searching" | "pending" | "running")
        );
        // Result flags must agree with the state even for a positional
        // search that has no ID to match a later result.
        if running && item.success.is_some() {
            return Err(format!(
                "Codex Desktop 序号 {} 工具结果状态冲突",
                at.ordinal
            ));
        }
        let pending = id.is_some()
            && (running
                || (self.hosted.is_none() && item.status.is_none() && item.success.is_none()));
        let key = id.map_or(ToolKey::Position(at.ordinal), ToolKey::WebSearch);
        let status = match item.status.as_deref() {
            Some("completed") => Some("succeeded"),
            status => status,
        };
        let status = tool_status(status, item.success, at.ordinal)?;

        if let Some(call) = self.calls.get_mut(&key) {
            if self.hosted.is_some() {
                self.observations.add(call, at, status, pending);
            } else if !pending {
                call.settle(at, status)?;
                if self.filter.includes(call.at.ordinal) {
                    self.result_ordinals.insert(at.ordinal);
                }
            }
        } else if self.hosted.is_some() || !self.filter.after_range(at.ordinal) {
            // The guarded reader checks ID reuse across the selection boundary.
            self.insert_call(
                key,
                Call {
                    at,
                    name: "web_search".into(),
                    kind: "web_search_call".into(),
                    started_at_ms: None,
                    outcome: (!pending).then_some(Outcome {
                        status,
                        ended_at_ms: at.ms.filter(|_| status != ToolStatus::Unknown),
                    }),
                    unsupported: false,
                },
            )?;
        }
        Ok(())
    }

    fn key(&self, record: DesktopRecord) -> RecordKey {
        RecordKey::CodexDesktop {
            anchor: self
                .public_anchor
                .clone()
                .expect("the anchor is resolved before records are built"),
            record,
        }
    }

    fn id(&self, at: Position) -> String {
        self.key(DesktopRecord::Position(at.ordinal)).encode()
    }

    fn envelope(&self, at: Position, payload: EventPayload) -> EventEnvelope {
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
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
            source_anchor: self.public_anchor.as_ref().map(ToString::to_string),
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
        response_model: Option<&str>,
        kind: UsageKind,
        mut gaps: Vec<&str>,
    ) -> Result<EventEnvelope, String> {
        let raw = response_model
            .or(context.model.as_deref())
            .unwrap_or("unknown");
        model_label(raw)?;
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
        let key = self.key(match kind {
            UsageKind::SnapshotSummary if !self.filter.includes(at.ordinal) => {
                DesktopRecord::Coverage {
                    ordinal: at.ordinal,
                    run: self.run.to_owned(),
                }
            }
            _ => DesktopRecord::Position(at.ordinal),
        });
        let ingest_event_id = key.encode();
        let scope = match kind {
            UsageKind::Response => MetricScope::Request,
            UsageKind::SnapshotSummary => MetricScope::RunSelf,
        };
        let mut event = self.envelope(
            at,
            EventPayload::RequestCompleted {
                observed_usage: None,
                request_id: key.entity(self.run),
                native_message_id: None,
                raw_model_id: raw.to_owned(),
                effort: EffortTriple {
                    configured_effort: context.effort.clone(),
                    ..EffortTriple::default()
                },
                status: RunStatus::Succeeded,
                started_at_ms: None,
                ended_at_ms: at.ms,
                request_latency_ms: None,
                run_duration_ms: None,
                run_api_duration_ms: None,
                usage,
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: self.provenance(scope, &gaps),
            },
        );
        event.ingest_event_id = ingest_event_id;
        Ok(event)
    }

    fn tool_event(&self, key: &ToolKey, call: &Call) -> EventEnvelope {
        let digest = self
            .public_anchor
            .as_ref()
            .filter(|_| !call.unsupported)
            .and_then(|thread| key.desktop_call(thread))
            .map(|call| call.to_string());
        let mut outcome = call.outcome.unwrap_or(Outcome {
            status: if self.filter.finalize {
                ToolStatus::Unknown
            } else {
                ToolStatus::Pending
            },
            ended_at_ms: None,
        });
        if outcome.status == ToolStatus::Unknown {
            // Merely seeing text does not establish an execution end.
            outcome.ended_at_ms = None;
        }
        let mut gaps = super::tools::gaps(
            outcome.status,
            call.outcome.is_none(),
            call.started_at_ms,
            outcome.ended_at_ms,
        );
        if call.unsupported {
            gaps.insert(0, "unsupported_tool_type");
        }
        let mut provenance = self.provenance(MetricScope::RunSelf, &gaps);
        if digest.is_some() {
            provenance.adapter_version = super::tools::VERSION.into();
        }
        self.envelope(
            call.at,
            EventPayload::ToolCallCompleted {
                tool_call_id: self
                    .key(DesktopRecord::Position(call.at.ordinal))
                    .entity(self.run),
                native_item_id: digest,
                request_id: None,
                parent_tool_call_id: None,
                tool_name: call.name.clone(),
                tool_category: call.kind.clone(),
                status: outcome.status,
                attempt_count: 1,
                started_at_ms: call.started_at_ms,
                ended_at_ms: outcome.ended_at_ms,
                provenance,
            },
        )
    }

    pub(super) fn finish(
        mut self,
        events: &mut Vec<EventEnvelope>,
        diag: &mut Diagnostics,
        defer_usage: bool,
        commands: &[(u64, ToolStatus)],
    ) -> Result<(), String> {
        if self.parent_thread.is_some() && self.parent_thread == self.thread {
            return Err("Codex Desktop 线程不能是自己的父线程 (invalid_parent_thread)".into());
        }
        // Never silently move an unqualified response to a sibling thread.
        // For a modern file session_meta.id is the native thread key.
        if let Some(native) = self.session.as_ref().or(self.native_session.as_ref()) {
            self.anchor.observe(native)?;
        }
        if let Some(id) = self.anchor.selected() {
            self.preview.observe_session(id);
        }
        match self.anchor.public() {
            Ok(anchor) => {
                diag.source_anchor = Some(anchor.to_string());
                diag.cli_thread = self.anchor.alias(super::SOURCE_NAME);
                self.public_anchor = Some(anchor);
            }
            Err(err)
                if !self.responses.is_empty()
                    || !self.calls.is_empty()
                    || self
                        .compactions
                        .iter()
                        .any(|(ordinal, _)| self.filter.includes(*ordinal))
                    || !self.snapshots.is_empty() =>
            {
                return Err(err);
            }
            Err(_) => {}
        }
        self.settle_tool_results()?;
        for &(ordinal, status) in commands {
            self.observations.command(ordinal, status);
        }
        if let Some(prefix) = self.inherited.take() {
            diag.child_history = Some(prefix.finish(&self.compactions, self.filter));
        }
        for (ordinal, id) in &self.compactions {
            let response = self.response_ids.get(id);
            if let Some(&index) = response {
                self.totals.compaction(self.responses[index].at.ordinal);
            }
            if let Some(anchor) = &self.public_anchor {
                diag.compaction_markers.push(super::CompactionMarker {
                    ordinal: *ordinal,
                    response: crate::observations::codex_response(anchor.as_str(), id),
                    matched: response.is_some(),
                });
            }
        }
        for response in &self.responses {
            let (event, dependencies) = self.request_event(response)?;
            if self.filter.includes(response.at.ordinal) {
                if !dependencies.is_empty() {
                    diag.request_dependencies
                        .insert(response.at.ordinal, dependencies);
                }
                {
                    let configured = agreeing_models(
                        response
                            .records
                            .iter()
                            .filter_map(|r| r.turn_context.as_ref()?.model.as_deref()),
                        response.at.ordinal,
                    )
                    .ok()
                    .flatten()
                    .or_else(|| {
                        response
                            .records
                            .iter()
                            .all(|r| r.turn_context.is_none())
                            .then(|| response.fallback_context.as_ref()?.model.as_deref())
                            .flatten()
                    })
                    .filter(|m| model_label(m).is_ok())
                    .map(str::to_owned);
                    let requested = agreeing_models(
                        response
                            .records
                            .iter()
                            .filter_map(|r| r.model.as_deref())
                            .filter(|m| !m.is_empty()),
                        response.at.ordinal,
                    )?
                    .map(str::to_owned);
                    if configured.is_some() || requested.is_some() {
                        diag.sampling.insert(
                            response.at.ordinal,
                            crate::observations::Selection {
                                configured,
                                requested,
                            },
                        );
                    }
                }
                events.push(event.clone());
            }
            if defer_usage || self.hosted.is_some() {
                diag.desktop_requests.insert(response.at.ordinal, event);
            }
        }
        diag.first_ordinal = self.first;
        diag.last_ordinal = self.last;
        // A standalone read also needs a coverage record when a response
        // is missing, even if there is no residual snapshot usage to emit.
        let missing_compaction = diag
            .compaction_markers
            .iter()
            .any(|marker| !marker.matched && self.filter.includes(marker.ordinal));
        if missing_compaction && diag.child_history.is_some() {
            diag.gap_reasons
                .insert("missing_compaction_response".into());
        }
        // A child records references on its history evidence. A Desktop
        // usage revision would be an unbound measurement on a hosted Run.
        let needs_coverage = missing_compaction && diag.child_history.is_none();
        if !defer_usage && !needs_coverage {
            let projection = self.totals.project(self.first.unwrap_or(0), self.filter)?;
            diag.snapshot_audit = projection.audit;
            for summary in projection.summaries {
                let (at, context) = self
                    .snapshots
                    .get(&summary.ordinal)
                    .ok_or("累计用量归并结果缺少来源快照")?;
                let mut gaps = vec!["missing_response_records"];
                if summary.missing_baseline {
                    gaps.push("missing_initial_baseline");
                }
                if summary.unattributed {
                    gaps.push("unattributed_snapshot_usage");
                }
                gaps.extend(
                    INCOMPLETE_FIELDS
                        .into_iter()
                        .zip(summary.incomplete)
                        .filter_map(|(reason, partial)| partial.then_some(reason)),
                );
                events.push(self.usage_event(
                    *at,
                    summary.usage,
                    context,
                    None,
                    UsageKind::SnapshotSummary,
                    gaps,
                )?);
            }
        }
        diag.preview = std::mem::take(&mut self.preview);
        if let (Some(base), Some(session)) = (self.history_base.take(), &self.native_session) {
            diag.history_base = Some((base, PublicAnchor::derive(SOURCE_NAME, session)));
        }
        if (self.hosted.is_some() || diag.history_base.is_some())
            && let Some(thread) = self.thread.as_ref().or(self.session.as_ref())
        {
            for (id, &index) in &self.response_ids {
                let response = &self.responses[index];
                if self.hosted.is_none() && !response.matches_launch {
                    continue;
                }
                diag.hosted_responses.insert(
                    response.at.ordinal,
                    crate::observations::codex_response(thread, id),
                );
            }
        }
        if let Some(scope) = &self.hosted {
            diag.hosted_tools = self.project_tools(scope, diag);
        } else {
            let mut counts = super::tools::Counts::default();
            for (key, call) in &self.calls {
                if self.filter.includes(call.at.ordinal) {
                    let event = self.tool_event(key, call);
                    counts.observe(&event);
                    events.push(event);
                    diag.desktop_tool_ordinals.insert(call.at.ordinal);
                }
            }
            diag.pending_tools = counts.pending;
            diag.native_tools = Some(counts);
            diag.desktop_result_ordinals = self.result_ordinals;
        }
        for ev in events.iter() {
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
        // Reuse the same measurements under the hosted writer lock. The
        // catalog reserves tool positions through scoped outcome facts.
        if defer_usage || needs_coverage || self.hosted.is_some() {
            diag.desktop_totals = Some(self.totals);
            if !defer_usage
                && needs_coverage
                && let Some(revision) =
                    diag.prepare_desktop_usage(self.filter, self.run, "", events)?
            {
                events.push(revision);
            }
        }
        Ok(())
    }
}

/// A model name is a safe label, or two safe labels joined by one `/`: a
/// provider and its model, such as `moonshotai/kimi-k3`.
pub(crate) fn model_label(value: &str) -> Result<(), String> {
    match value.split_once('/') {
        Some((provider, model)) if !model.contains('/') => {
            label(provider)?;
            label(model)
        }
        _ => label(value),
    }
}

/// Whether two Desktop model names name one model: equal, or `gpt-…` and
/// the same name under `openai/`. The rule is fixed, never the registry's,
/// so a replay matches its record whatever the registry holds. Records keep
/// the name as Desktop first wrote it.
pub(crate) fn same_desktop_model(a: &str, b: &str) -> bool {
    let bare = |name: &str| {
        name.strip_prefix("openai/")
            .filter(|rest| rest.starts_with("gpt-"))
            .unwrap_or(name)
            .to_owned()
    };
    a == b || (bare(a) == bare(b) && bare(a).starts_with("gpt-"))
}

/// The model that the records of one response agree on: the first name, when
/// every other names the same model.
fn agreeing_models<'a>(
    values: impl IntoIterator<Item = &'a str>,
    ordinal: u64,
) -> Result<Option<&'a str>, String> {
    let mut values = values.into_iter();
    let first = values.next();
    if let Some(first) = first
        && values.any(|value| !same_desktop_model(value, first))
    {
        return Err(format!("Codex Desktop 序号 {ordinal} 重复响应的模型冲突"));
    }
    Ok(first)
}

fn agreeing_metadata<'a>(
    values: impl IntoIterator<Item = &'a str>,
    ordinal: u64,
    field: &str,
) -> Result<Option<&'a str>, String> {
    let mut values = values.into_iter();
    let first = values.next();
    if values.any(|value| Some(value) != first) {
        return Err(format!(
            "Codex Desktop 序号 {ordinal} 重复响应的{field}冲突"
        ));
    }
    Ok(first)
}

fn missing_tool_call(ordinal: u64, selected: bool) -> Result<(), String> {
    if selected {
        return Err(format!(
            "Codex Desktop 序号 {ordinal} 工具结果缺少对应调用，请保留日志前缀"
        ));
    }
    Ok(())
}

fn tool_status(
    status: Option<&str>,
    success: Option<bool>,
    ordinal: u64,
) -> Result<ToolStatus, String> {
    let explicit = match status {
        Some("timeout" | "timed_out") => ToolStatus::TimedOut,
        Some("cancelled" | "canceled") => ToolStatus::Cancelled,
        Some("failed" | "error") => ToolStatus::Failed,
        Some("succeeded" | "success") => ToolStatus::Succeeded,
        _ => ToolStatus::Unknown,
    };
    match (explicit, success) {
        (ToolStatus::Unknown, Some(true)) => Ok(ToolStatus::Succeeded),
        (ToolStatus::Unknown, Some(false)) => Ok(ToolStatus::Failed),
        (known, Some(ok)) if ok != (known == ToolStatus::Succeeded) => {
            Err(format!("Codex Desktop 序号 {ordinal} 工具结果状态冲突"))
        }
        (status, _) => Ok(status),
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
