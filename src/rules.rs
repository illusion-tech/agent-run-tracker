//! The rule set that the writer and `art validate` share.
//!
//! - Record rules check one record. Each rule runs on its own and reports a
//!   stable code, so one violation never hides another.
//! - [`RunChecker`] checks the records of one Run file against each other.
//! - [`ClaimRegistry`] checks claims across the whole data repository.
//!
//! A batch that the writer accepts passes these rules together with the
//! records it joins, so it also passes `art validate`.

use std::collections::{HashMap, hash_map::Entry};
use std::fmt;
use std::path::{Path, PathBuf};

use crate::adapters::codex::{
    desktop_request_identity, desktop_request_with_metadata, validate_desktop_usage_history,
};
use crate::identity::{
    ArtCliEvent, Claim, CopilotRecord, DesktopRecord, McodePart, OpencodePart, OtlpRecord,
    PublicAnchor, RecordKey, SessionEventRecord, TranscriptRecord, ZcodePart, retired_source,
};
use crate::redaction::check_public_redaction;
use crate::schema::{
    Completeness, CounterStreamKey, CoverageProof, DesktopCreditKind, EVENT_SCHEMA_VERSION,
    EventEnvelope, EventPayload, MetricMode, MetricScope, Provenance, UNSEPARATED_TURN_USAGE,
    upgrade_hint,
};

/// One broken invariant, with a stable code for tooling and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    pub code: &'static str,
    pub message: String,
}

impl Violation {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

/// Join violations into one diagnostic line.
pub fn describe(violations: &[Violation]) -> String {
    violations
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

type RecordRule = fn(&EventEnvelope, Option<&RecordKey>, &mut Vec<Violation>);

/// Record rules, applied independently to every record.
const RECORD_RULES: &[RecordRule] = &[
    event_version,
    redaction,
    identity_source,
    anchor_format,
    identity_anchor,
    counter_stream_anchor,
    counter_shape,
    observed_usage_shape,
    native_binding,
    entity_binding,
    record_kind,
    copilot_binding,
    usage_invariants,
    cost_estimate,
    cost_basis_pairing,
    attempt_count,
    tool_gap_shape,
    desktop_usage_shape,
    transcript_coverage_shape,
    execution_evidence_shape,
    registered_harness,
];

/// Every violation of the record rules by one record.
pub fn record_violations(event: &EventEnvelope) -> Vec<Violation> {
    violations_of(event, RECORD_RULES)
}

/// The record rules that decide what a record means. The projection applies
/// them; redaction and harness registration never change a projected value,
/// so they are left to the writer and `validate`.
pub(crate) fn projection_violations(event: &EventEnvelope) -> Vec<Violation> {
    let rules: Vec<RecordRule> = RECORD_RULES
        .iter()
        .copied()
        .filter(|rule| {
            !std::ptr::fn_addr_eq(*rule, redaction as RecordRule)
                && !std::ptr::fn_addr_eq(*rule, registered_harness as RecordRule)
                && !std::ptr::fn_addr_eq(*rule, cost_basis_pairing as RecordRule)
        })
        .collect();
    violations_of(event, &rules)
}

/// Why a Run cannot declare `harness_id`: the harness registry does not hold
/// it exactly (`docs/registry.md`), or the registry cannot be loaded. Case
/// variants and hints are named as candidates, never accepted.
pub fn harness_violation(harness_id: &str) -> Option<Violation> {
    let registry = match agent_run_registry::harnesses() {
        Ok(registry) => registry,
        Err(err) => return Some(Violation::new("harness_registry", err.to_string())),
    };
    let unregistered = registry.check(harness_id).err()?;
    let mut message = format!(
        "执行框架 `{harness_id}` 未登记；只接受已登记的 `<发布者>/<产品>/<入口形态>` 精确 ID。请核对实际会话入口，或先按 docs/registry.md 在 ART 登记"
    );
    if !unregistered.candidates.is_empty() {
        message.push_str("；候选（不会自动接受或改写）：");
        message.push_str(&unregistered.candidates.join("、"));
    }
    Some(Violation::new("unregistered_harness", message))
}

fn tool_gap_shape(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    if let EventPayload::RunEnded {
        tool_gaps,
        provenance,
        ..
    } = &event.payload
        && !tool_gaps.is_empty()
        && (provenance.completeness != crate::schema::Completeness::Partial
            || !crate::pending_state::names(
                provenance.gap_reason.as_deref(),
                crate::pending_state::UNRESOLVED_TOOL_RESULTS,
            )
            || !tool_gaps
                .windows(2)
                .all(|pair| pair[0].attempt < pair[1].attempt))
    {
        out.push(Violation::new(
            "invalid_tool_gap_snapshot",
            "工具缺口必须按尝试标识唯一排序并与收尾声明一致",
        ));
    }
}

fn execution_evidence_shape(
    event: &EventEnvelope,
    _: Option<&RecordKey>,
    out: &mut Vec<Violation>,
) {
    use crate::schema::ExecutionFact;
    let EventPayload::ExecutionEvidence { fact } = &event.payload else {
        return;
    };
    let root = match fact {
        ExecutionFact::HostedMember(member) => {
            if !member.valid_shape()
                || event.native_event_id.is_some()
                || event.recorded_at_ms.is_none()
            {
                out.push(Violation::new(
                    "invalid_execution_evidence",
                    "原生记录与执行证据不相符",
                ));
            }
            return;
        }
        ExecutionFact::RootRuntimeDeclared(root) => root,
        other => {
            if !crate::observations::valid(other)
                || event.native_event_id.is_some()
                || event.recorded_at_ms.is_none()
            {
                out.push(Violation::new(
                    "invalid_execution_evidence",
                    "无效的请求补证",
                ));
            }
            return;
        }
    };
    match agent_run_registry::runtimes() {
        Err(err) => out.push(Violation::new("runtime_registry", err.to_string())),
        Ok(registry) if !registry.contains(&root.runtime_id) => {
            out.push(Violation::new(
                "unregistered_runtime",
                "执行声明必须使用已登记的引擎 ID",
            ));
        }
        Ok(_) => {}
    }
    if root
        .runtime_version
        .as_deref()
        .is_some_and(|v| !crate::adapters::preview::valid_version(v))
        || event.native_event_id.is_some()
        || event.recorded_at_ms.is_none()
    {
        out.push(Violation::new(
            "invalid_execution_evidence",
            "根主体的引擎声明格式不合规",
        ));
    }
}

/// A Run's `run_started` names a registered harness.
fn registered_harness(event: &EventEnvelope, _key: Option<&RecordKey>, out: &mut Vec<Violation>) {
    if let EventPayload::RunStarted { harness_id, .. } = &event.payload {
        out.extend(harness_violation(harness_id));
    }
}

fn violations_of(event: &EventEnvelope, rules: &[RecordRule]) -> Vec<Violation> {
    let mut out = Vec::new();
    // A record of a retired source is never read as usage: only the rules
    // that hold for every line apply to it. The writer refuses new ones.
    if retired_source(&event.ingest_event_id).is_some() {
        for rule in rules {
            if std::ptr::fn_addr_eq(*rule, event_version as RecordRule)
                || std::ptr::fn_addr_eq(*rule, redaction as RecordRule)
            {
                rule(event, None, &mut out);
            }
        }
        return out;
    }
    let key = match RecordKey::decode(&event.ingest_event_id) {
        Ok(key) => Some(key),
        Err(err) => {
            out.push(Violation::new("invalid_identity", err.to_string()));
            None
        }
    };
    for rule in rules {
        rule(event, key.as_ref(), &mut out);
    }
    out
}

/// How a request record measures usage. Records that pass the counter shape
/// rule always have one of these forms.
pub(crate) enum Metric<'a> {
    Delta,
    Cumulative(&'a CounterStreamKey),
}

impl<'a> Metric<'a> {
    /// The metric of a request that passed the record rules.
    pub(crate) fn of(
        provenance: &Provenance,
        counter_stream: Option<&'a CounterStreamKey>,
    ) -> Result<Self, String> {
        match (provenance.metric_mode, counter_stream) {
            (MetricMode::Delta, None) => Ok(Self::Delta),
            (MetricMode::CumulativeSnapshot, Some(key)) => Ok(Self::Cumulative(key)),
            _ => Err("记录未通过 counter_stream_shape 规则".to_owned()),
        }
    }
}

/// The record a key names: evidence names the record it corroborates.
fn subject(key: &RecordKey) -> &RecordKey {
    match key {
        RecordKey::AnchorEvidence(record) => record,
        other => other,
    }
}

fn provenance_anchor(event: &EventEnvelope) -> Option<&str> {
    event.source_anchor()
}

fn event_version(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    if event.schema_version != EVENT_SCHEMA_VERSION {
        out.push(Violation::new(
            "unsupported_schema_version",
            format!(
                "schema_version {} 不受支持，当前为 {EVENT_SCHEMA_VERSION}；{}",
                event.schema_version,
                upgrade_hint(event.schema_version)
            ),
        ));
    }
}

fn redaction(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    if let Err(violations) = check_public_redaction(event) {
        out.extend(
            violations
                .into_iter()
                .map(|message| Violation::new("redaction", message)),
        );
    }
}

fn identity_source(event: &EventEnvelope, key: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let (Some(key), Some(provenance)) = (key, event.payload.provenance()) else {
        return;
    };
    if subject(key).source() != provenance.source {
        out.push(Violation::new(
            "identity_source_mismatch",
            format!(
                "记录身份的来源 `{}` 与 provenance.source `{}` 不一致",
                subject(key).source(),
                provenance.source
            ),
        ));
    }
}

fn anchor_format(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    if let Some(anchor) = provenance_anchor(event)
        && let Err(err) = PublicAnchor::parse(anchor)
    {
        out.push(Violation::new("invalid_source_anchor", err.to_string()));
    }
}

fn identity_anchor(event: &EventEnvelope, key: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let Some(named) = key.and_then(|key| subject(key).anchor()) else {
        return;
    };
    if provenance_anchor(event) != Some(named.as_str()) {
        out.push(Violation::new(
            "identity_anchor_mismatch",
            "记录身份中的源锚点必须与 provenance.source_anchor 一致",
        ));
    }
}

fn counter_stream_anchor(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let EventPayload::RequestCompleted {
        counter_stream: Some(stream),
        provenance,
        ..
    } = &event.payload
    else {
        return;
    };
    if PublicAnchor::parse(&stream.source_anchor).is_err()
        || Some(stream.source_anchor.as_str()) != provenance.source_anchor.as_deref()
        || stream.source != provenance.source
    {
        out.push(Violation::new(
            "counter_stream_anchor_mismatch",
            "counter_stream 的来源与锚点必须是合法摘要且与 provenance 一致",
        ));
    }
}

/// What a record is to counter streams.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CounterClass {
    /// Not a cumulative reading.
    NotCounter,
    /// A reading of the stream with this JSON key.
    Stream(String),
    /// A cumulative reading whose stream key breaks the counter rules: it
    /// may be a reading of any stream.
    Suspect,
}

/// Classify a record for counter streams with the counter rules of the
/// rule set. The catalog and the projection's context scan both use it, so
/// they locate and read the same readings.
pub(crate) fn counter_class(event: &EventEnvelope) -> CounterClass {
    let EventPayload::RequestCompleted {
        counter_stream,
        provenance,
        ..
    } = &event.payload
    else {
        return CounterClass::NotCounter;
    };
    if provenance.metric_mode != MetricMode::CumulativeSnapshot
        || retired_source(&event.ingest_event_id).is_some()
    {
        return CounterClass::NotCounter;
    }
    let mut broken = Vec::new();
    counter_stream_anchor(event, None, &mut broken);
    counter_shape(event, None, &mut broken);
    match counter_stream.as_deref() {
        Some(key) if broken.is_empty() => key
            .stream_json()
            .map_or(CounterClass::Suspect, CounterClass::Stream),
        _ => CounterClass::Suspect,
    }
}

/// A cumulative snapshot names its counter stream, a delta does not, and the
/// stream is owned by its upstream anchor.
fn counter_shape(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let EventPayload::RequestCompleted {
        counter_stream,
        provenance,
        ..
    } = &event.payload
    else {
        return;
    };
    if counter_stream
        .as_ref()
        .is_some_and(|k| k.desktop_thread.is_some())
        && provenance.source != crate::identity::CODEX_CLI
    {
        out.push(Violation::new(
            "counter_stream_shape",
            "只有 Codex CLI 可声明原生线程关联",
        ));
    }
    let broken = match (provenance.metric_mode, counter_stream.as_deref()) {
        (MetricMode::Delta, None) => None,
        (MetricMode::Delta, Some(_)) => Some("delta 记录不得带 counter_stream"),
        (MetricMode::CumulativeSnapshot, None) => Some("累计快照必须带 counter_stream 键"),
        (MetricMode::CumulativeSnapshot, Some(stream)) => (stream.owner_id != stream.source_anchor)
            .then_some("counter_stream.owner_id 必须等于其上游锚点"),
    };
    if let Some(message) = broken {
        out.push(Violation::new("counter_stream_shape", message));
    }
}

/// Observed lower bounds belong to a delta record; a cumulative reading is
/// attributed by its counter stream, which reads only `usage`.
fn observed_usage_shape(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    if let EventPayload::RequestCompleted {
        observed_usage: Some(_),
        provenance,
        ..
    } = &event.payload
        && provenance.metric_mode != MetricMode::Delta
    {
        out.push(Violation::new(
            "observed_usage_shape",
            "只有 delta 记录可以带 observed_usage",
        ));
    }
}

/// An identity that names a native ID agrees with the record's native fields.
fn native_binding(event: &EventEnvelope, key: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let Some(key) = key else { return };
    let message_id = match &event.payload {
        EventPayload::RequestCompleted {
            native_message_id, ..
        } => native_message_id.as_deref(),
        _ => None,
    };
    let native = event.native_event_id.as_deref();
    // Only a transcript message is named by its native message ID.
    // Attempts, compactions, tools and OTel records use native event IDs.
    let bound = match key {
        RecordKey::ClaudeTranscript(TranscriptRecord::Message(id)) => {
            message_id == Some(id.as_str()) && native.is_none()
        }
        // A coverage proof names no upstream record.
        RecordKey::ClaudeTranscript(TranscriptRecord::Coverage { .. }) => {
            native.is_none() && message_id.is_none()
        }
        RecordKey::ClaudeTranscript(
            TranscriptRecord::Attempt(id)
            | TranscriptRecord::CompactRequest(id)
            | TranscriptRecord::CompactAttempt(id)
            | TranscriptRecord::Tool(id),
        )
        | RecordKey::ClaudeOtlp(
            OtlpRecord::Request(id)
            | OtlpRecord::ClientRequest(id)
            | OtlpRecord::Error(id)
            | OtlpRecord::ErrorRequest(id)
            | OtlpRecord::Tool(id),
        ) => native == Some(id.as_str()) && message_id.is_none(),
        // A turn is named by the event that ended it.
        RecordKey::ClaudeEvents(
            SessionEventRecord::Turn { result: id, .. } | SessionEventRecord::Tool(id),
        ) => native == Some(id.as_str()) && message_id.is_none(),
        // MCode：请求由上游 responseId 锚定，工具与带 ID 的子调用由自己的调用 ID 锚定。
        // 承载记录的消息 ID 不参与身份，因此不发布 native_message_id。
        RecordKey::Mcode { native_id, part } => match part {
            McodePart::Request | McodePart::Tool | McodePart::ChildTool => {
                native == Some(native_id.as_str()) && message_id.is_none()
            }
            // 没有自己 ID 的子调用不发布原生 ID。
            McodePart::ChildToolAt { .. } => native.is_none() && message_id.is_none(),
        },
        // ZCode：请求由逻辑请求 ID 与尝试序号锚定，工具由自己的调用 ID 锚定；
        // 库不关联请求与消息，因此不发布 native_message_id。
        RecordKey::Zcode { native_id, part } => match part {
            ZcodePart::Request { attempt_index } => {
                native == Some(format!("{native_id}#{attempt_index}").as_str())
                    && message_id.is_none()
            }
            ZcodePart::Tool => native == Some(native_id.as_str()) && message_id.is_none(),
        },
        // OpenCode：请求由消息 ID 锚定，工具由自己的调用 ID 锚定；承载工具的
        // 消息不参与工具的身份，因此不发布 native_message_id。
        RecordKey::Opencode { native_id, .. } => {
            native == Some(native_id.as_str()) && message_id.is_none()
        }
        RecordKey::Copilot { .. } => native.is_none() && message_id.is_none(),
        _ => return,
    };
    if !bound {
        out.push(Violation::new(
            "native_identity_mismatch",
            format!(
                "记录身份 `{}` 与 native_event_id / native_message_id 不一致",
                event.ingest_event_id
            ),
        ));
    }
}

fn entity_binding(event: &EventEnvelope, key: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let Some(key) = key else { return };
    let entity = match &event.payload {
        EventPayload::RequestCompleted { request_id, .. } => request_id,
        EventPayload::ToolCallCompleted { tool_call_id, .. } => tool_call_id,
        _ => return,
    };
    if *entity != key.entity(&event.run_id) {
        out.push(Violation::new(
            "entity_mismatch",
            format!(
                "实体键 `{entity}` 必须是 Run 前缀加所描述记录的身份 `{}`",
                key.entity(&event.run_id)
            ),
        ));
    }
}

/// Each kind of identity names one kind of record.
fn record_kind(event: &EventEnvelope, key: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let Some(key) = key else { return };
    let payload = &event.payload;
    let run = event.run_id.as_str();
    let fits = match key {
        RecordKey::AnchorEvidence(record) => matches!(payload,
            EventPayload::SourceAnchorEvidence { record_id, provenance }
                if *record_id == record.encode() && provenance.source_anchor.is_some()),
        RecordKey::CodexDesktop { record, .. } => match record {
            DesktopRecord::Usage {
                run: owner,
                revision,
            } => matches!(payload,
                EventPayload::DesktopUsage { revision: own, provenance, .. }
                    if owner == run && own == revision && *revision > 0
                        && i64::try_from(*revision).is_ok()
                        && provenance.scope == MetricScope::RunSelf
                        && provenance.metric_mode == MetricMode::Delta),
            DesktopRecord::Coverage { run: owner, .. }
            | DesktopRecord::CoverageConfirmed { run: owner, .. } => {
                owner == run
                    && matches!(payload, EventPayload::RequestCompleted { provenance, .. }
                        if provenance.scope == MetricScope::RunSelf)
            }
            DesktopRecord::Revision { ordinal, revision } => {
                revision > ordinal && matches!(payload, EventPayload::RequestCompleted { .. })
            }
            DesktopRecord::ToolUpdate { stage, .. } => {
                matches!(stage, 1..=3)
                    && crate::adapters::codex::tools::call_key(event).is_some()
                    && crate::adapters::codex::tools::stage(event) == *stage
            }
            DesktopRecord::Response(_) => matches!(
                payload,
                EventPayload::RequestCompleted { provenance, .. }
                    if provenance.scope == MetricScope::Request
                        && provenance.metric_mode == MetricMode::Delta
            ),
            DesktopRecord::Position(_) => matches!(
                payload,
                EventPayload::RequestCompleted { .. } | EventPayload::ToolCallCompleted { .. }
            ),
        },
        RecordKey::ClaudeTranscript(TranscriptRecord::Tool(_)) => {
            matches!(payload, EventPayload::ToolCallCompleted { .. })
        }
        // A proof belongs to the Run its identity names, describes one
        // session and states no usage.
        RecordKey::ClaudeTranscript(TranscriptRecord::Coverage { run: owner, .. }) => {
            owner == run
                && matches!(payload, EventPayload::TranscriptCoverage { provenance, .. }
                    if provenance.source_anchor.is_some()
                        && provenance.scope == MetricScope::RunSelf
                        && provenance.metric_mode == MetricMode::Delta
                        && provenance.gap_reason.is_none())
        }
        RecordKey::ClaudeTranscript(_) => {
            matches!(payload, EventPayload::RequestCompleted { .. })
        }
        RecordKey::ClaudeOtlp(OtlpRecord::Tool(_)) => {
            matches!(payload, EventPayload::ToolCallCompleted { .. })
        }
        RecordKey::ClaudeOtlp(_) => matches!(payload, EventPayload::RequestCompleted { .. }),
        // A turn record states the usage of the model its identity names.
        RecordKey::ClaudeEvents(SessionEventRecord::Turn { model, .. }) => {
            matches!(payload, EventPayload::RequestCompleted { raw_model_id, provenance, .. }
                if raw_model_id == model && provenance.metric_mode == MetricMode::Delta)
        }
        RecordKey::ClaudeEvents(SessionEventRecord::Tool(_)) => {
            matches!(payload, EventPayload::ToolCallCompleted { .. })
        }
        RecordKey::CodexCli { .. } | RecordKey::Antigravity { .. } => matches!(
            payload,
            EventPayload::RequestCompleted { .. } | EventPayload::ToolCallCompleted { .. }
        ),
        // 每种 MCode 记录只对应一种记录类别。
        RecordKey::Mcode { part, .. } => match part {
            McodePart::Request => matches!(payload, EventPayload::RequestCompleted { .. }),
            McodePart::Tool | McodePart::ChildTool | McodePart::ChildToolAt { .. } => {
                matches!(payload, EventPayload::ToolCallCompleted { .. })
            }
        },
        // 每种 ZCode 记录只对应一种记录类别。
        RecordKey::Zcode { part, .. } => match part {
            ZcodePart::Request { .. } => matches!(payload, EventPayload::RequestCompleted { .. }),
            ZcodePart::Tool => matches!(payload, EventPayload::ToolCallCompleted { .. }),
        },
        // 每种 OpenCode 记录只对应一种记录类别。
        RecordKey::Opencode { part, .. } => match part {
            OpencodePart::Request => matches!(payload, EventPayload::RequestCompleted { .. }),
            OpencodePart::Tool => matches!(payload, EventPayload::ToolCallCompleted { .. }),
        },
        RecordKey::Copilot { record, .. } => match record {
            CopilotRecord::Primary => matches!(payload, EventPayload::CopilotPrimary { .. }),
            CopilotRecord::Call { .. } => {
                matches!(payload, EventPayload::RequestCompleted { .. })
            }
            CopilotRecord::Alias { .. } => {
                matches!(payload, EventPayload::CopilotCallAlias { .. })
            }
            CopilotRecord::FieldEvidence { .. } => {
                matches!(payload, EventPayload::CopilotFieldEvidence { .. })
            }
            CopilotRecord::Tool { .. } => {
                matches!(payload, EventPayload::ToolCallCompleted { .. })
            }
            CopilotRecord::UnitOwnership { .. } => {
                matches!(payload, EventPayload::CopilotUnitOwnership { .. })
            }
        },
        RecordKey::ArtCli { run: owner, event } => {
            owner == run
                && match (event, payload) {
                    (ArtCliEvent::RunStarted, EventPayload::RunStarted { .. })
                    | (ArtCliEvent::RunEnded, EventPayload::RunEnded { .. })
                    | (ArtCliEvent::CommitLinked { .. }, EventPayload::CommitLinked { .. }) => true,
                    (
                        ArtCliEvent::ExecutionEvidence { digest },
                        EventPayload::ExecutionEvidence { fact },
                    ) => digest == &fact.digest(run),
                    // A link names the work item its identity names.
                    (
                        ArtCliEvent::TaskLinked { task_id: named },
                        EventPayload::TaskLinked { task_id },
                    ) => named == task_id,
                    _ => false,
                }
        }
    };
    if !fits {
        out.push(Violation::new(
            "identity_kind_mismatch",
            format!("记录身份 `{}` 与记录类别不符", event.ingest_event_id),
        ));
    }
}

/// A transcript coverage proof holds counts and digests only, in one
/// serialization, and its identity carries the digest of what it states
/// (`docs/sources/claude_code_transcript.md`, coverage proof).
fn transcript_coverage_shape(
    event: &EventEnvelope,
    key: Option<&RecordKey>,
    out: &mut Vec<Violation>,
) {
    let EventPayload::TranscriptCoverage { proof, provenance } = &event.payload else {
        return;
    };
    let mut broken = Vec::new();
    let digests = |list: &[String], prefix: &str| {
        list.iter().all(|d| is_coverage_digest(prefix, d))
            && list.windows(2).all(|pair| pair[0] < pair[1])
    };
    let selection = |since: &Option<i64>,
                     until: &Option<i64>,
                     (finalize, cutoff, replaces, after): (&bool, &bool, &Option<i64>, &bool),
                     broken: &mut Vec<&str>| {
        if let (Some(since), Some(until)) = (since, until)
            && since > until
        {
            broken.push("since_ms 不得大于 until_ms");
        }
        // The cutoff of a deferred Run closes a range that finalize read.
        if *cutoff && (until.is_none() || !finalize) {
            broken.push("cutoff 需要 until_ms 与 finalize");
        }
        // A later import reads such a range again, with its upper bound.
        if *after && (*cutoff || until.is_none()) {
            broken.push("after_cutoff 需要 until_ms，且不与 cutoff 同时成立");
        }
        // It closes a range at or before the bound that range had.
        match (cutoff, replaces, until) {
            (false, Some(_), _) => broken.push("replaces_until_ms 只属于 cutoff"),
            (true, Some(replaces), Some(until)) if replaces < until => {
                broken.push("replaces_until_ms 不得早于 until_ms");
            }
            _ => {}
        }
    };
    match proof {
        CoverageProof::Main {
            since_ms,
            until_ms,
            finalize,
            cutoff,
            replaces_until_ms,
            after_cutoff,
            requests,
            unanswered_attempts,
            launched_agents,
            launches,
            finished_launches,
            boundary_segments,
            compaction_calls,
            earlier_compaction_calls,
            engines,
            ..
        } => {
            selection(
                since_ms,
                until_ms,
                (finalize, cutoff, replaces_until_ms, after_cutoff),
                &mut broken,
            );
            if !digests(requests, "req_") {
                broken.push("requests 必须是升序且不重复的 req_ 摘要");
            }
            if usize::try_from(*unanswered_attempts).map_or(true, |n| n > requests.len()) {
                broken.push("unanswered_attempts 不得多于 requests");
            }
            if !digests(launched_agents, "agt_") {
                broken.push("launched_agents 必须是升序且不重复的 agt_ 摘要");
            }
            if !digests(launches, "gen_") || launches.len() < launched_agents.len() {
                broken.push("launches 必须是升序且不重复的 gen_ 摘要，且不少于 launched_agents");
            }
            if !digests(finished_launches, "fin_") || finished_launches.len() > launches.len() {
                broken.push("finished_launches 必须是升序且不重复的 fin_ 摘要，且不多于 launches");
            }
            if compaction_calls
                .as_deref()
                .is_some_and(|calls| !digests(calls, "cal_"))
            {
                broken.push("compaction_calls 必须是 null，或升序且不重复的 cal_ 摘要");
            }
            if !digests(boundary_segments, "seg_") {
                broken.push("boundary_segments 必须是升序且不重复的 seg_ 摘要");
            }
            // Only a lower bound leaves a call out as earlier, only a log
            // that the import read shows one, and an answered one pairs the
            // boundary of each segment.
            let fits = earlier_compaction_calls.iter().all(|earlier| {
                is_coverage_digest("cal_", &earlier.call)
                    && boundary_segments.contains(&earlier.segment)
                    && since_ms.is_some_and(|since| earlier.sent_at_ms < since)
                    && compaction_calls
                        .as_ref()
                        .is_some_and(|calls| !calls.contains(&earlier.call))
                    && earlier_compaction_calls
                        .iter()
                        .any(|call| call.answered && call.segment == earlier.segment)
            });
            if !fits
                || !earlier_compaction_calls
                    .windows(2)
                    .all(|pair| pair[0].call < pair[1].call)
            {
                broken.push(
                    "earlier_compaction_calls 必须按 cal_ 摘要升序且不重复，段在 boundary_segments 中，发出时间早于 since_ms，不在 compaction_calls 中，且每个段至少有一次已答复的调用",
                );
            }
            let entries = engines
                .iter()
                .all(|entry| crate::schema::engine_label(entry).is_some());
            if !entries || !engines.windows(2).all(|pair| pair[0] < pair[1]) {
                broken.push(
                    "engines 必须是升序且不重复的 <entrypoint>@x.y.z 或 <entrypoint>@unknown",
                );
            }
        }
        CoverageProof::Subagent {
            since_ms,
            until_ms,
            finalize,
            cutoff,
            replaces_until_ms,
            after_cutoff,
            agent,
            requests,
            final_replies,
            continues_after_selection,
            ..
        } => {
            selection(
                since_ms,
                until_ms,
                (finalize, cutoff, replaces_until_ms, after_cutoff),
                &mut broken,
            );
            if !digests(requests, "req_") {
                broken.push("requests 必须是升序且不重复的 req_ 摘要");
            }
            if *continues_after_selection && until_ms.is_none() {
                broken.push("continues_after_selection 需要 until_ms");
            }
            if !is_coverage_digest("agt_", agent) {
                broken.push("agent 必须是 agt_ 摘要");
            }
            if !digests(final_replies, "fin_") {
                broken.push("final_replies 必须是升序且不重复的 fin_ 摘要");
            }
        }
        CoverageProof::Compaction {
            since_ms,
            until_ms,
            finalize,
            cutoff,
            replaces_until_ms,
            after_cutoff,
            requests,
            compaction_segments,
            calls,
            ..
        } => {
            selection(
                since_ms,
                until_ms,
                (finalize, cutoff, replaces_until_ms, after_cutoff),
                &mut broken,
            );
            if !digests(requests, "req_") {
                broken.push("requests 必须是升序且不重复的 req_ 摘要");
            }
            let sorted = compaction_segments
                .iter()
                .all(|d| is_coverage_digest("seg_", d))
                && compaction_segments
                    .windows(2)
                    .all(|pair| pair[0] <= pair[1]);
            if !sorted {
                broken.push("compaction_segments 必须是升序的 seg_ 摘要，每次调用一条");
            }
            if compaction_segments.len() > requests.len() {
                broken.push("compaction_segments 不得多于 requests");
            }
            if !digests(calls, "cal_") || calls.len() != requests.len() {
                broken.push("calls 必须是升序且不重复的 cal_ 摘要，每个 request 一条");
            }
        }
    }
    if let (
        Some(RecordKey::ClaudeTranscript(TranscriptRecord::Coverage { digest, .. })),
        Some(anchor),
    ) = (key, provenance.source_anchor.as_deref())
        && *digest != crate::schema::coverage_proof_digest(&event.run_id, anchor, proof)
    {
        broken.push("记录身份中的 cov_ 摘要与 Run、源锚点和证明内容不一致");
    }
    out.extend(
        broken
            .into_iter()
            .map(|message| Violation::new("transcript_coverage_shape", message)),
    );
}

/// A published coverage digest: a prefix and 32 lowercase hex digits.
fn is_coverage_digest(prefix: &str, value: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|hex| {
        hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

fn usage_invariants(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let usage = match &event.payload {
        EventPayload::RequestCompleted { usage, .. } => Some(usage),
        EventPayload::DesktopUsage { usage, .. } => usage.as_ref(),
        _ => None,
    };
    if let Some(Err(err)) = usage.map(crate::schema::NormalizedUsage::validate_subset_invariants) {
        out.push(Violation::new("usage_invariant", err));
    }
}

fn copilot_binding(event: &EventEnvelope, key: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let Some(RecordKey::Copilot { record, .. }) = key else {
        return;
    };
    let valid = match (record, &event.payload) {
        (
            CopilotRecord::Primary,
            EventPayload::CopilotPrimary {
                primary_meter,
                key_scheme,
                ..
            },
        ) => key_scheme.meter() == *primary_meter,
        (
            CopilotRecord::UnitOwnership { unit },
            EventPayload::CopilotUnitOwnership { unit_digest, .. },
        ) => unit == unit_digest,
        (
            CopilotRecord::Alias { alias },
            EventPayload::CopilotCallAlias {
                alias_namespace,
                alias_digest,
                call_digest,
                ..
            },
        ) => {
            alias == alias_digest
                && crate::identity::valid_copilot_digest(call_digest, "call_")
                && matches!(
                    alias_namespace.as_str(),
                    "response_id" | "accounting_usage" | "trace_span"
                )
        }
        (
            CopilotRecord::FieldEvidence { call, evidence },
            EventPayload::CopilotFieldEvidence {
                call_digest,
                evidence_digest,
                field,
                value,
                ..
            },
        ) => {
            call == call_digest
                && evidence == evidence_digest
                && match (field, value) {
                    (
                        numeric_field,
                        crate::copilot::FieldEvidenceValue::Numeric { lower_bound, exact },
                    ) if numeric_field.is_numeric() => {
                        exact.is_none_or(|value| lower_bound == &Some(value))
                            && exact
                                .zip(*lower_bound)
                                .is_none_or(|(exact, lower)| exact >= lower)
                    }
                    (
                        crate::copilot::FieldSemantic::RequestedModel
                        | crate::copilot::FieldSemantic::ResolvedModel,
                        crate::copilot::FieldEvidenceValue::Text { value },
                    ) => !value.trim().is_empty() && !value.chars().any(char::is_control),
                    _ => false,
                }
        }
        (CopilotRecord::Call { .. }, EventPayload::RequestCompleted { .. }) => true,
        (CopilotRecord::Tool { .. }, EventPayload::ToolCallCompleted { .. }) => true,
        _ => true,
    };
    if !valid {
        out.push(Violation::new(
            "copilot_contract_binding",
            "Copilot record identity 与 payload contract 不一致",
        ));
    }
}

/// A cost is an estimate in USD: finite and never negative, so the costs
/// that the parts of a unit state prove a lower bound of its cost.
fn cost_estimate(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let EventPayload::RequestCompleted { cost_usd, .. } = &event.payload else {
        return;
    };
    if cost_usd.is_some_and(|cost| !cost.is_finite() || cost < 0.0) {
        out.push(Violation::new(
            "invalid_cost",
            "cost_usd 必须是有限的非负估算金额",
        ));
    }
}

/// Newly written and validated records must pair `cost_usd` and `cost_basis`.
/// Excluded from `projection_violations` so historical v3 JSONLs with native
/// `cost_usd` and `cost_basis: null` stay readable via `cost_basis = "unknown"`.
fn cost_basis_pairing(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let EventPayload::RequestCompleted {
        cost_usd,
        cost_basis,
        ..
    } = &event.payload
    else {
        return;
    };
    if cost_usd.is_some() != cost_basis.is_some() {
        out.push(Violation::new(
            "invalid_cost",
            "cost_usd 与 cost_basis 必须同时存在或同时为空",
        ));
    }
}

fn attempt_count(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    if let EventPayload::ToolCallCompleted { attempt_count, .. } = &event.payload
        && *attempt_count == 0
    {
        out.push(Violation::new(
            "invalid_attempt_count",
            "attempt_count 包含首次执行，必须 >= 1",
        ));
    }
}

fn desktop_usage_shape(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let EventPayload::DesktopUsage {
        source_last_ordinal,
        ranges,
        credits,
        missing_compaction_responses,
        provenance,
        ..
    } = &event.payload
    else {
        return;
    };
    // The identities are a set, never additive deltas. Historical writers
    // supplied only the reason and cannot be required to enumerate it.
    let declared = crate::pending_state::names(
        provenance.gap_reason.as_deref(),
        "missing_compaction_response",
    );
    let enumerated = !missing_compaction_responses.is_empty();
    let broken = (enumerated
        && (!declared || provenance.completeness != crate::schema::Completeness::Partial))
        || (declared
            && !enumerated
            && provenance.adapter_version == crate::adapters::codex::DESKTOP_USAGE_VERSION)
        || missing_compaction_responses
            .windows(2)
            .any(|pair| pair[0] >= pair[1])
        || missing_compaction_responses.len() as u64 > source_last_ordinal.saturating_add(1)
        || ranges
            .iter()
            .any(|range| range.first > range.last || range.last > *source_last_ordinal)
        || ranges
            .windows(2)
            .any(|pair| pair[1].first <= pair[0].last.saturating_add(1))
        || credits.iter().any(|credit| {
            (credit.kind == DesktopCreditKind::Delta && credit.tokens == 0)
                || (credit.kind == DesktopCreditKind::CounterReading
                    && (credit.interval.first != credit.snapshot
                        || credit.interval.last != credit.snapshot))
                || i64::try_from(credit.tokens).is_err()
                || !credit.interval.includes(credit.snapshot)
                || credit.interval.last > *source_last_ordinal
        });
    if broken {
        out.push(Violation::new(
            "invalid_desktop_usage",
            "Codex Desktop 用量修订的选区、计入项或缺失响应标识无效",
        ));
    }
}

/// How much of a session-event turn a usage record covers.
#[derive(Clone, Copy, PartialEq, Eq)]
enum TurnShare {
    /// All of it, whatever its models.
    Turn,
    /// All that its main loop used: a proven part of a growth that holds more.
    MainLoop,
    /// What its main loop used of one model.
    Model,
    /// Nothing that a report counts: a growth without a proven part.
    Nothing,
}

impl TurnShare {
    fn of(event: &EventEnvelope) -> Self {
        let Some(provenance) = event.payload.provenance() else {
            return Self::Turn;
        };
        let counted = matches!(
            &event.payload,
            EventPayload::RequestCompleted { usage, observed_usage, cost_usd, .. }
                if observed_usage.is_some() || cost_usd.is_some() || *usage != Default::default()
        );
        match provenance.gap_reason.as_deref() {
            _ if provenance.completeness == Completeness::Complete => Self::Model,
            Some(UNSEPARATED_TURN_USAGE) if counted => Self::MainLoop,
            Some(UNSEPARATED_TURN_USAGE) => Self::Nothing,
            _ => Self::Turn,
        }
    }

    /// Whether the usage of one turn can have both records.
    fn joins(self, other: Self) -> bool {
        match (self, other) {
            (Self::Turn, _) | (_, Self::Turn) => false,
            (Self::Nothing, _) | (_, Self::Nothing) => true,
            _ => self == Self::Model && other == Self::Model,
        }
    }
}

/// Checks the records of one Run file against each other, in file order.
pub struct RunChecker {
    run_id: String,
    started: Option<i64>,
    root_declaration: Option<(usize, Option<i64>)>,
    t3: bool,
    hosted_line: Option<usize>,
    identities: HashMap<String, EventEnvelope>,
    desktop_requests: HashMap<String, EventEnvelope>,
    desktop_revisions: Vec<EventEnvelope>,
    evidence: Vec<(usize, EventEnvelope)>,
    /// What the usage records of each session-event turn cover, by its
    /// `result`.
    turns: HashMap<String, Vec<TurnShare>>,
    /// The source of the records of each anchor in the file.
    anchor_sources: HashMap<String, String>,
    /// The line of `run_ended`, once read.
    ended: Option<usize>,
    /// Whether a `task_linked` record was read.
    linked: bool,
    violations: Vec<(usize, Violation)>,
}

impl RunChecker {
    pub fn new(run_id: &str) -> Self {
        Self {
            run_id: run_id.to_owned(),
            started: None,
            root_declaration: None,
            t3: false,
            hosted_line: None,
            identities: HashMap::new(),
            desktop_requests: HashMap::new(),
            desktop_revisions: Vec::new(),
            evidence: Vec::new(),
            turns: HashMap::new(),
            anchor_sources: HashMap::new(),
            ended: None,
            linked: false,
            violations: Vec::new(),
        }
    }

    /// Add the record at `line` (1-based; 0 for records not yet written).
    pub fn push(&mut self, line: usize, event: &EventEnvelope) {
        let mut found = Vec::new();
        if event.run_id != self.run_id {
            found.push(Violation::new(
                "run_id_mismatch",
                format!(
                    "事件 run_id `{}` 与所在 Run `{}` 不一致",
                    event.run_id, self.run_id
                ),
            ));
        }
        match self.identities.entry(event.ingest_event_id.clone()) {
            Entry::Occupied(_) => found.push(Violation::new(
                "duplicate_identity",
                format!("重复的 ingest_event_id `{}`", event.ingest_event_id),
            )),
            Entry::Vacant(slot) => {
                slot.insert(event.clone());
            }
        }
        // A retired record states nothing that other records depend on.
        if retired_source(&event.ingest_event_id).is_some() {
            self.violations
                .extend(found.into_iter().map(|violation| (line, violation)));
            return;
        }
        for (incoming, anchor) in crate::execution::meter_anchors(event) {
            let source = self
                .anchor_sources
                .entry(anchor.to_string())
                .or_insert_with(|| incoming.to_owned());
            if source != incoming {
                found.push(anchor_source_conflict(&anchor, source, incoming));
            }
        }
        if let EventPayload::RequestCompleted {
            request_id,
            provenance,
            ..
        } = &event.payload
            && provenance.scope == MetricScope::Request
            && provenance.source == crate::identity::CODEX_DESKTOP
        {
            let branch = self.t3
                && RecordKey::decode(&event.ingest_event_id).is_ok_and(|key| {
                    matches!(
                        &key,
                        RecordKey::CodexDesktop {
                            record: DesktopRecord::Response(_),
                            ..
                        }
                    ) && key.entity(&event.run_id) == *request_id
                });
            let consistent = (branch || desktop_request_identity(event).is_some())
                && self.desktop_requests.get(request_id).is_none_or(|old| {
                    desktop_request_with_metadata(old, event)
                        .is_some_and(|merged| merged.same_record(event))
                });
            if consistent {
                self.desktop_requests
                    .entry(request_id.clone())
                    .or_insert_with(|| event.clone());
            } else {
                found.push(Violation::new(
                    "desktop_revision_conflict",
                    "Codex Desktop 响应归属修订不一致",
                ));
            }
        }
        // Two records of one turn that cover the same usage count it twice.
        if let Ok(RecordKey::ClaudeEvents(SessionEventRecord::Turn { result, .. })) =
            RecordKey::decode(&event.ingest_event_id)
        {
            let share = TurnShare::of(event);
            let held = self.turns.entry(result.clone()).or_default();
            if held.iter().any(|other| !share.joins(*other)) {
                found.push(Violation::new(
                    "turn_usage_conflict",
                    format!(
                        "以 `{result}` 结束的一轮已有用量记录，两条记录含有同一份用量，不能并存"
                    ),
                ));
            }
            if !held.contains(&share) {
                held.push(share);
            }
        }
        if crate::observations::host_fact(event).is_some() {
            self.hosted_line.get_or_insert(line);
        }
        match &event.payload {
            EventPayload::RunStarted {
                harness_id,
                started_at_ms,
                ..
            } => {
                self.started = Some(*started_at_ms);
                self.t3 |= harness_id == crate::identity::T3_DESKTOP;
            }
            EventPayload::ExecutionEvidence {
                fact: crate::schema::ExecutionFact::RootRuntimeDeclared(_),
            } => {
                if self.started.is_none() || self.ended.is_some() {
                    found.push(Violation::new(
                        "invalid_root_declaration",
                        "根主体声明须随 Run 起点提交",
                    ));
                }
                if self
                    .root_declaration
                    .replace((line, event.recorded_at_ms))
                    .is_some()
                {
                    found.push(Violation::new(
                        "invalid_root_declaration",
                        "根主体已声明执行引擎",
                    ));
                }
            }
            EventPayload::DesktopUsage { .. } => self.desktop_revisions.push(event.clone()),
            EventPayload::SourceAnchorEvidence { .. } => self.evidence.push((line, event.clone())),
            EventPayload::RunEnded { tool_gaps, .. } => {
                if !tool_gaps.is_empty() {
                    let mut before = crate::outcomes::ToolProgress::default();
                    for seen in self.identities.values() {
                        before.observe(seen);
                    }
                    if *tool_gaps != before.gaps()
                        || !tool_gaps.iter().all(|gap| before.witnessed(gap))
                    {
                        found.push(Violation::new(
                            "invalid_tool_gap_snapshot",
                            "收尾的工具缺口与此前同一 Run 的尝试不符",
                        ));
                    }
                }
                self.ended.get_or_insert(line);
            }
            // Work items are linked before the end, so an ended Run never
            // gains one.
            EventPayload::TaskLinked { task_id } => {
                self.linked = true;
                if self.ended.is_some() {
                    found.push(Violation::new(
                        "work_item_after_end",
                        format!("Run 已结束，不能再关联工作项 `{task_id}`"),
                    ));
                }
            }
            _ => {}
        }
        self.violations
            .extend(found.into_iter().map(|violation| (line, violation)));
    }

    /// The violations found, by line.
    pub fn finish(mut self) -> Vec<(usize, Violation)> {
        if let Some((line, at)) = self.root_declaration
            && (self.started.is_none() || at != self.started)
        {
            self.violations.push((
                line,
                Violation::new("invalid_root_declaration", "引擎声明必须与 Run 起点一致"),
            ));
        }
        // Validate the complete set, including held members and facts,
        // for every writer and on cold validation.
        if let Err(code) = crate::adapters::codex::tools::check(self.identities.values()) {
            self.violations
                .push((0, Violation::new(code, "Codex Desktop 工具调用证据不一致")));
        }
        if let Err(code) = crate::outcomes::check_run(&self.identities) {
            self.violations.push((
                0,
                Violation::new(code, "请求或工具结果缺少有效的原始调用或重试前序"),
            ));
        }
        if let Err(code) = crate::codex_meter::check_run(&self.identities) {
            self.violations
                .push((0, Violation::new(code, "Codex 计量范围或进程归属冲突")));
        }
        if (self.t3 || self.hosted_line.is_some())
            && let Err(code) = crate::execution::check_run(self.t3, &self.identities)
        {
            self.violations.push((
                self.hosted_line.unwrap_or(0),
                Violation::new(code, "原生计量须有唯一、可核对的入口与执行归属"),
            ));
        }
        for (line, evidence) in std::mem::take(&mut self.evidence) {
            let EventPayload::SourceAnchorEvidence { record_id, .. } = &evidence.payload else {
                continue;
            };
            match self.identities.get(record_id) {
                None => self.violations.push((
                    line,
                    Violation::new(
                        "invalid_anchor_evidence",
                        format!("锚点佐证引用了本 Run 中不存在的记录 `{record_id}`"),
                    ),
                )),
                Some(record) => {
                    let same_source = record.payload.provenance().map(|p| &p.source)
                        == evidence.payload.provenance().map(|p| &p.source);
                    let agrees = record
                        .source_anchor()
                        .is_none_or(|anchor| Some(anchor) == evidence.source_anchor());
                    if !same_source || !agrees {
                        self.violations.push((
                            line,
                            Violation::new(
                                "invalid_anchor_evidence",
                                format!("锚点佐证与记录 `{record_id}` 的来源或锚点不一致"),
                            ),
                        ));
                    }
                }
            }
        }
        if let Err(err) = validate_desktop_usage_history(&self.desktop_revisions) {
            self.violations
                .push((0, Violation::new("invalid_desktop_usage", err)));
        }
        if let Some(line) = self.ended
            && !self.linked
        {
            self.violations.push((
                line,
                Violation::new(
                    "run_without_work_item",
                    "已结束的 Run 没有关联任何工作项；结束前用 `art run link-task --task <ID>` 关联",
                ),
            ));
        }
        self.violations
    }
}

/// Claims across the whole data repository. A record claim appears once; a
/// message or turn claim may repeat within one Run file and never across two.
#[derive(Default)]
pub struct ClaimRegistry {
    owners: HashMap<String, PathBuf>,
}

impl ClaimRegistry {
    /// Record the claims of one record in `file`.
    pub fn insert(&mut self, claims: &[Claim], file: &Path) -> Vec<Violation> {
        let mut out = Vec::new();
        for claim in claims {
            match self.owners.entry(claim.key()) {
                Entry::Vacant(slot) => {
                    slot.insert(file.to_path_buf());
                }
                Entry::Occupied(owner) => {
                    let same_file = owner.get() == file;
                    if matches!(claim, Claim::Record(_)) && same_file {
                        // Reported by the Run checker as a duplicate identity.
                        continue;
                    }
                    if !same_file {
                        out.push(owned_elsewhere(claim, Some(owner.get())));
                    }
                }
            }
        }
        out
    }
}

/// The sources of each anchor across the whole data repository: the records
/// that share an anchor are of one source.
#[derive(Default)]
pub struct AnchorRegistry {
    sources: HashMap<String, (String, PathBuf)>,
}

impl AnchorRegistry {
    /// Record a record of `source` with `anchor` in `file`. A conflict
    /// within one file is the Run checker's to report.
    pub fn insert(&mut self, source: &str, anchor: &str, file: &Path) -> Option<Violation> {
        match self.sources.entry(anchor.to_owned()) {
            Entry::Vacant(slot) => {
                slot.insert((source.to_owned(), file.to_path_buf()));
                None
            }
            Entry::Occupied(seen) => {
                let (seen_source, seen_file) = seen.get();
                (seen_source != source && seen_file != file)
                    .then(|| anchor_source_conflict(anchor, seen_source, source))
            }
        }
    }
}

/// The violation for records of two sources that share one anchor.
pub fn anchor_source_conflict(anchor: &str, held: &str, other: &str) -> Violation {
    Violation::new(
        "anchor_source_conflict",
        format!(
            "源锚点 `{anchor}` 已有来源 `{held}` 的记录，不能再写入来源 `{other}` 的记录：同一会话只经一个来源导入"
        ),
    )
}

/// The violation for a claim that another Run file already holds.
pub fn owned_elsewhere(claim: &Claim, owner: Option<&Path>) -> Violation {
    let place = owner.map_or(String::new(), |path| format!("（{}）", path.display()));
    Violation::new(
        "record_owned_by_other_run",
        format!(
            "上游记录 `{}` 已归属另一 Run{place}，同一记录只能计入一个 Run",
            claim.describe()
        ),
    )
}
