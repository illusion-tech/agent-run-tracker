//! Independent observations about an existing request or a closed Run.
//! A subject joins sources without changing either the native record or its owner.
use crate::{
    adapters::codex,
    execution::{CODEX, HostedMember},
    identity::PublicAnchor,
    schema::{EventEnvelope, EventPayload, ExecutionFact, NormalizedUsage},
};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
pub mod planner;

/// A verified client choice does not establish the serving model. Keep
/// the sampling and history contracts separate from process metering.
pub const CODEX_SAMPLING_VERSIONS: &[&str] = &["0.179.0", "0.180.0"];
pub const CODEX_HISTORY_VERSIONS: &[&str] = &["0.179.0", "0.180.0"];

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Selection {
    pub configured: Option<String>,
    pub requested: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sampling {
    pub subject: PublicAnchor,
    pub configured: Option<String>,
    pub requested: Option<String>,
}

/// Subset of a provider Responses object. Never retain the native response
/// ID, generated content, account, prompt, or a billed amount.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub subject: PublicAnchor,
    pub model: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub cached_tokens: Option<u64>,
    pub reasoning_tokens: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GeminiResponse {
    pub subject: PublicAnchor,
    pub response: PublicAnchor,
    pub model: String,
}

impl Response {
    pub fn usage(&self) -> NormalizedUsage {
        NormalizedUsage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_input_tokens: self.cached_tokens,
            reasoning_output_tokens: self.reasoning_tokens,
            ..Default::default()
        }
    }
}

/// The v1 inventory covers all agents and compactions of the closed Run
/// and excludes auxiliary calls. Its sorted members are expectations only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Inventory {
    pub inventory: PublicAnchor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supersedes: Option<PublicAnchor>,
    pub root_thread: PublicAnchor,
    pub started_at_ms: i64,
    pub ended_at_ms: i64,
    pub members: Vec<PublicAnchor>,
}

pub fn instance(runtime: &str, id: &str) -> PublicAnchor {
    PublicAnchor::derive(&format!("art-instance-v1/{runtime}"), id)
}

pub fn codex_response(thread: &str, id: &str) -> PublicAnchor {
    let pair = serde_json::to_string(&(thread, id)).expect("two strings");
    PublicAnchor::derive("art-codex-response-v1", &pair)
}

pub fn subject(instance: &PublicAnchor, session: &PublicAnchor, request: &str) -> PublicAnchor {
    let scoped = serde_json::to_string(&(instance, session, request)).expect("opaque strings");
    PublicAnchor::derive("art-request-subject-v1", &scoped)
}

impl HostedMember {
    pub fn subject(&self) -> PublicAnchor {
        subject(
            &self.instance,
            &self.session,
            self.response
                .as_ref()
                .map_or(&self.record_id, PublicAnchor::as_str),
        )
    }
}

pub(crate) fn host_fact(event: &EventEnvelope) -> Option<&ExecutionFact> {
    match &event.payload {
        EventPayload::ExecutionEvidence {
            fact: f @ ExecutionFact::Outcome(o),
        } if matches!(o.as_ref(), crate::outcomes::Fact::T3Run(_)) => Some(f),
        EventPayload::ExecutionEvidence { fact }
            if !matches!(
                fact,
                ExecutionFact::RootRuntimeDeclared(_)
                    | ExecutionFact::BackfillImport(_)
                    | ExecutionFact::HostedBackfillImport(_)
                    | ExecutionFact::RunRegistration(_)
                    | ExecutionFact::CodexMeter(_)
                    | ExecutionFact::Outcome(_)
                    | ExecutionFact::MemberChange(_)
                    | ExecutionFact::WorkResult(_)
            ) =>
        {
            Some(fact)
        }
        _ => None,
    }
}

pub(crate) fn valid(fact: &ExecutionFact) -> bool {
    let label = |value: &String| codex::model_label(value).is_ok();
    match fact {
        ExecutionFact::CodexMeter(f) => f.valid(),
        ExecutionFact::Outcome(f) => f.valid(),
        ExecutionFact::MemberChange(c) => c.valid(),
        ExecutionFact::WorkResult(f) => f.valid(),
        ExecutionFact::RunRegistration(r) => r.valid(),
        ExecutionFact::BackfillImport(i) => i.valid(),
        ExecutionFact::HostedBackfillImport(i) => i.valid(),
        ExecutionFact::PlannerBinding(_) => true,
        ExecutionFact::PlannerOrigin(o) => {
            (o.interval.is_some() || !o.tools.is_empty()) && o.tools.windows(2).all(|w| w[0] < w[1])
        }
        ExecutionFact::PlannerUsage(u) => u.valid(),
        ExecutionFact::GeminiResponse(r) => label(&r.model),
        ExecutionFact::CodexSampling(s) => {
            (s.configured.is_some() || s.requested.is_some())
                && s.configured.as_ref().is_none_or(label)
                && s.requested.as_ref().is_none_or(label)
        }
        ExecutionFact::OpenaiResponse(r) => {
            let usage = r.usage();
            let fields = crate::usage::fields(&usage);
            (r.model.is_some() || fields.iter().any(Option::is_some))
                && r.model.as_ref().is_none_or(label)
                && fields.iter().flatten().all(|&n| i64::try_from(n).is_ok())
                && usage.validate_subset_invariants().is_ok()
        }
        ExecutionFact::RunInventory(i) => {
            i.started_at_ms <= i.ended_at_ms && i.members.windows(2).all(|w| w[0] < w[1])
        }
        _ => false,
    }
}

/// Late receipts must bind to an actual request. Only inventories may
/// name absent members. They never authorize manufacturing a measurement.
pub(crate) fn check_targets(
    records: &HashMap<String, EventEnvelope>,
    subjects: &HashMap<PublicAnchor, &HostedMember>,
    root: Option<&PublicAnchor>,
) -> Result<(), &'static str> {
    let mut start = None;
    let mut end = None;
    for event in records.values() {
        match &event.payload {
            EventPayload::RunStarted { started_at_ms, .. } => start = Some(*started_at_ms),
            EventPayload::RunEnded { ended_at_ms, .. } => end = Some(*ended_at_ms),
            _ => {}
        }
    }
    let mut inventory_root = root.cloned();
    let mut inventories = HashMap::new();
    let mut updates = HashMap::new();
    for event in records.values() {
        match host_fact(event) {
            Some(ExecutionFact::CodexSampling(s)) => {
                let member = subjects.get(&s.subject).ok_or("missing_hosted_member")?;
                let Some(EventEnvelope {
                    payload: EventPayload::RequestCompleted { raw_model_id, .. },
                    ..
                }) = records.get(&member.record_id)
                else {
                    return Err("missing_hosted_member");
                };
                if member.runtime_id != CODEX
                    || !member
                        .runtime_version
                        .as_deref()
                        .is_some_and(|v| CODEX_SAMPLING_VERSIONS.contains(&v))
                    || s.requested.as_ref().or(s.configured.as_ref()) != Some(raw_model_id)
                {
                    return Err("invalid_sampling_source");
                }
            }
            Some(ExecutionFact::PlannerUsage(u)) => {
                updates.insert(u.identity(), u.as_ref());
            }
            Some(ExecutionFact::OpenaiResponse(r)) => {
                if !subjects
                    .get(&r.subject)
                    .is_some_and(|m| m.runtime_id == CODEX && m.response.is_some())
                {
                    return Err("missing_hosted_member");
                }
            }
            Some(ExecutionFact::RunInventory(i))
                if start != Some(i.started_at_ms)
                    || end != Some(i.ended_at_ms)
                    || inventory_root.get_or_insert_with(|| i.root_thread.clone())
                        != &i.root_thread
                    || event.recorded_at_ms.is_none_or(|t| t < i.ended_at_ms) =>
            {
                return Err("invalid_inventory_scope");
            }
            Some(ExecutionFact::RunInventory(i))
                if inventories
                    .insert(&i.inventory, i.supersedes.as_ref())
                    .is_some() =>
            {
                return Err("conflicting_inventory_identity");
            }
            _ => {}
        }
    }
    planner::check_bindings(records, subjects)?;
    planner::check(records, subjects, &updates)?;
    // Check the entire predecessor chain on replay as well as on import.
    // Competing tips remain independent evidence, never last-write-wins.
    let mut done = std::collections::HashSet::new();
    for id in inventories.keys() {
        let mut path = std::collections::HashSet::new();
        let mut cursor = Some(*id);
        while let Some(current) = cursor {
            if done.contains(current) {
                break;
            }
            if !path.insert(current) {
                return Err("cyclic_inventory_revision");
            }
            cursor = *inventories
                .get(current)
                .ok_or("unknown_inventory_predecessor")?;
        }
        done.extend(path);
    }
    Ok(())
}
