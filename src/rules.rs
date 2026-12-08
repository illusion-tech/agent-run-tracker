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
    ArtCliEvent, Claim, ClaudeRecord, DesktopRecord, Locator, PublicAnchor, RecordKey, SummaryPart,
    TranscriptRecord,
};
use crate::redaction::check_public_redaction;
use crate::schema::{
    CounterStreamKey, DesktopCreditKind, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload,
    MetricMode, MetricScope, Provenance,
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
    native_binding,
    entity_binding,
    record_kind,
    usage_invariants,
    cost_estimate,
    summary_record_shape,
    attempt_count,
    desktop_usage_shape,
];

/// Every violation of the record rules by one record.
pub fn record_violations(event: &EventEnvelope) -> Vec<Violation> {
    violations_of(event, RECORD_RULES)
}

/// The record rules that decide what a record means. The projection applies
/// them; redaction never changes a projected value, so it is left to the
/// writer and `validate`.
pub(crate) fn projection_violations(event: &EventEnvelope) -> Vec<Violation> {
    let rules: Vec<RecordRule> = RECORD_RULES
        .iter()
        .copied()
        .filter(|rule| !std::ptr::fn_addr_eq(*rule, redaction as RecordRule))
        .collect();
    violations_of(event, &rules)
}

fn violations_of(event: &EventEnvelope, rules: &[RecordRule]) -> Vec<Violation> {
    let mut out = Vec::new();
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
                "schema_version {} 不受支持，当前为 {EVENT_SCHEMA_VERSION}；请从原始日志重新采集该 Run",
                event.schema_version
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
    if provenance.metric_mode != MetricMode::CumulativeSnapshot {
        return CounterClass::NotCounter;
    }
    let mut broken = Vec::new();
    counter_stream_anchor(event, None, &mut broken);
    counter_shape(event, None, &mut broken);
    match counter_stream.as_deref() {
        Some(key) if broken.is_empty() => {
            serde_json::to_string(key).map_or(CounterClass::Suspect, CounterClass::Stream)
        }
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
    let (record, otel) = match key {
        RecordKey::ClaudeStream(record) => (record, false),
        RecordKey::ClaudeOtel(record) => (record, true),
        RecordKey::ClaudeTranscript(record) => {
            // A message is named by its message ID; an attempt and a tool by
            // their native event IDs.
            let bound = match record {
                TranscriptRecord::Message(id) => {
                    message_id == Some(id.as_str()) && native.is_none()
                }
                TranscriptRecord::Attempt(id) | TranscriptRecord::Tool(id) => {
                    native == Some(id.as_str()) && message_id.is_none()
                }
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
            return;
        }
        _ => return,
    };
    let bound = match record {
        ClaudeRecord::Event { locator } | ClaudeRecord::Summary { locator, .. } => match locator {
            Locator::Native(id) => native == Some(id.as_str()),
            // Ordinals locate only records without a native event ID.
            Locator::Ordinal { .. } => native.is_none(),
        },
        ClaudeRecord::Tool(id) => native == Some(id.as_str()),
        ClaudeRecord::Message(id) => message_id == Some(id.as_str()) && (!otel || native.is_none()),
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
            DesktopRecord::Position(_) => matches!(
                payload,
                EventPayload::RequestCompleted { .. } | EventPayload::ToolCallCompleted { .. }
            ),
        },
        RecordKey::ClaudeStream(ClaudeRecord::Tool(_)) => {
            matches!(payload, EventPayload::ToolCallCompleted { .. })
        }
        RecordKey::ClaudeStream(_) | RecordKey::ClaudeOtel(_) => {
            matches!(payload, EventPayload::RequestCompleted { .. })
        }
        RecordKey::ClaudeTranscript(TranscriptRecord::Tool(_)) => {
            matches!(payload, EventPayload::ToolCallCompleted { .. })
        }
        RecordKey::ClaudeTranscript(_) => {
            matches!(payload, EventPayload::RequestCompleted { .. })
        }
        RecordKey::CodexCli { .. } | RecordKey::Antigravity { .. } => matches!(
            payload,
            EventPayload::RequestCompleted { .. } | EventPayload::ToolCallCompleted { .. }
        ),
        RecordKey::ArtCli { run: owner, event } => {
            owner == run
                && matches!(
                    (event, payload),
                    (ArtCliEvent::RunStarted, EventPayload::RunStarted { .. })
                        | (ArtCliEvent::RunEnded, EventPayload::RunEnded { .. })
                        | (
                            ArtCliEvent::CommitLinked { .. },
                            EventPayload::CommitLinked { .. }
                        )
                )
        }
    };
    if !fits {
        out.push(Violation::new(
            "identity_kind_mismatch",
            format!("记录身份 `{}` 与记录类别不符", event.ingest_event_id),
        ));
    }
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

/// A cost is an estimate in USD: finite and never negative, so the costs
/// that the parts of a unit state prove a lower bound of its cost.
fn cost_estimate(event: &EventEnvelope, _: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let cost = match &event.payload {
        EventPayload::RequestCompleted { cost_usd, .. }
        | EventPayload::RunEnded { cost_usd, .. } => *cost_usd,
        _ => None,
    };
    if cost.is_some_and(|cost| !cost.is_finite() || cost < 0.0) {
        out.push(Violation::new(
            "invalid_cost",
            "cost_usd 必须是有限的非负估算金额",
        ));
    }
}

/// A record of a stream summary states exactly the fields its identity
/// names, in the form of its part, so no value of it is accepted and then
/// dropped, and it is never also a per-message record.
fn summary_record_shape(event: &EventEnvelope, key: Option<&RecordKey>, out: &mut Vec<Violation>) {
    let Some((part, fields)) = key.and_then(RecordKey::summary) else {
        return;
    };
    let EventPayload::RequestCompleted {
        native_message_id,
        started_at_ms,
        ended_at_ms,
        provenance,
        usage,
        model_id,
        counter_stream,
        ..
    } = &event.payload
    else {
        out.push(Violation::new(
            "invalid_unit_record",
            "摘要记录必须是请求记录",
        ));
        return;
    };
    // A per-model fact names its model in its identity: the record states
    // the same model, and a running total reads the counter of that model.
    let named = match part {
        SummaryPart::Model(model) | SummaryPart::ModelTotal(model) => Some(model),
        _ => None,
    };
    if named.is_some_and(|model| model != model_id) {
        out.push(Violation::new(
            "invalid_unit_record",
            "按模型的摘要记录声明的模型必须与其身份中的模型一致",
        ));
    }
    // A running total reads exactly the canonical counter of its part in
    // its session; any other summary record reads no counter.
    let expected = event
        .source_anchor()
        .and_then(|anchor| part.counter_stream(anchor));
    let fits = match &expected {
        Some(key) => counter_stream.as_deref() == Some(key),
        None => !part.is_cumulative() && counter_stream.is_none(),
    };
    if !fits {
        out.push(Violation::new(
            "invalid_unit_record",
            "累计摘要记录的计数流键必须与其部分和会话决定的规范键完全一致，其他摘要记录不得带计数流",
        ));
    }
    let stated = crate::observation_unit::disclosed(event)
        .into_iter()
        .map(|(field, _)| field);
    if crate::identity::Disclosed::of(stated) != fields {
        out.push(Violation::new(
            "invalid_unit_record",
            "摘要记录陈述的字段必须与身份中的字段集一致",
        ));
    }
    // Claude Code never states an input total, so no summary record can
    // disclose one; its identity could not name it.
    if usage.input_tokens.is_some() {
        out.push(Violation::new(
            "invalid_unit_record",
            "摘要记录不得披露输入总量 input_tokens，Claude Code 只披露输入分项",
        ));
    }
    if native_message_id.is_some() {
        out.push(Violation::new(
            "invalid_unit_record",
            "摘要记录属于其摘要的观测单元，不得携带 native_message_id",
        ));
    }
    if started_at_ms.is_some() || event.recorded_at_ms != *ended_at_ms {
        out.push(Violation::new(
            "invalid_unit_record",
            "摘要记录只陈述写入时间，开始时间由投影从时长推出",
        ));
    }
    let cumulative = provenance.metric_mode == MetricMode::CumulativeSnapshot;
    let shape = match part {
        SummaryPart::Turn => provenance.scope == MetricScope::RunSelf,
        SummaryPart::Message(_) => matches!(
            provenance.scope,
            MetricScope::RunSelf | MetricScope::RunTree
        ),
        SummaryPart::Model(_)
        | SummaryPart::ModelTotal(_)
        | SummaryPart::CostTotal
        | SummaryPart::Time => provenance.scope == MetricScope::RunTree,
    } && cumulative == part.is_cumulative();
    if !shape {
        out.push(Violation::new(
            "invalid_unit_record",
            "摘要记录的统计范围或计量方式与其部分不符",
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
        ..
    } = &event.payload
    else {
        return;
    };
    let broken = ranges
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
            "Codex Desktop 用量修订的选区或计入项无效",
        ));
    }
}

/// Checks the records of one Run file against each other, in file order.
pub struct RunChecker {
    run_id: String,
    identities: HashMap<String, EventEnvelope>,
    desktop_requests: HashMap<String, EventEnvelope>,
    desktop_revisions: Vec<EventEnvelope>,
    evidence: Vec<(usize, EventEnvelope)>,
    facts: HashMap<String, FactRecords>,
    violations: Vec<(usize, Violation)>,
}

/// The usage records of one observation unit in a Run.
#[derive(Default)]
struct FactRecords {
    /// The line of the first disclosure.
    first: usize,
    disclosures: Vec<
        Vec<(
            crate::identity::SummaryField,
            crate::observation_unit::FactValue,
        )>,
    >,
}

impl RunChecker {
    pub fn new(run_id: &str) -> Self {
        Self {
            run_id: run_id.to_owned(),
            identities: HashMap::new(),
            desktop_requests: HashMap::new(),
            desktop_revisions: Vec::new(),
            evidence: Vec::new(),
            facts: HashMap::new(),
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
        if let EventPayload::RequestCompleted {
            request_id,
            provenance,
            ..
        } = &event.payload
            && provenance.scope == MetricScope::Request
            && provenance.source == crate::identity::CODEX_DESKTOP
        {
            let consistent = desktop_request_identity(event).is_some()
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
        if let Ok(key) = RecordKey::decode(&event.ingest_event_id)
            && let Some(fact) = key.fact()
        {
            self.facts
                .entry(fact)
                .or_insert_with(|| FactRecords {
                    first: line,
                    disclosures: Vec::new(),
                })
                .disclosures
                .push(crate::observation_unit::disclosed(event));
        }
        match &event.payload {
            EventPayload::DesktopUsage { .. } => self.desktop_revisions.push(event.clone()),
            EventPayload::SourceAnchorEvidence { .. } => self.evidence.push((line, event.clone())),
            _ => {}
        }
        self.violations
            .extend(found.into_iter().map(|violation| (line, violation)));
    }

    /// The violations found, by line.
    pub fn finish(mut self) -> Vec<(usize, Violation)> {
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
        let mut facts: Vec<_> = std::mem::take(&mut self.facts).into_iter().collect();
        facts.sort_by(|a, b| a.0.cmp(&b.0));
        for (fact, records) in facts {
            let merged =
                crate::observation_unit::merge(records.disclosures.iter().map(Vec::as_slice));
            if !merged.conflicts.is_empty() {
                self.violations.push((
                    records.first,
                    Violation::new(
                        "fact_disclosure_conflict",
                        format!(
                            "摘要事实 `{fact}` 的副本对同一字段披露了不同的值: {:?}",
                            merged.conflicts
                        ),
                    ),
                ));
            }
        }
        if let Err(err) = validate_desktop_usage_history(&self.desktop_revisions) {
            self.violations
                .push((0, Violation::new("invalid_desktop_usage", err)));
        }
        self.violations
    }
}

/// Claims across the whole data repository. A record claim appears once; a
/// message claim may repeat within one Run file and never across two.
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
