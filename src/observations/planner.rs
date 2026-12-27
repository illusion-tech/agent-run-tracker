//! Later snapshots of one immutable hosted request. Only the
//! native adapter supplies counters. A launch witness may identify an
//! upstream revision, but it cannot supply a replacement amount.
use super::*;
use crate::usage::{self, Bounds, Fields, Semantics};
use std::collections::BTreeSet;

/// Native identity is useful before an independent provider model receipt.
/// Use the same instance-scoped reference for either source. The bound
/// subject already includes the native session and the planner step.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    pub subject: PublicAnchor,
    pub response: PublicAnchor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send: Option<PublicAnchor>,
}

/// The tool key deliberately excludes the planner step. Otherwise a
/// moved call could be charged twice when the response ID disappears.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub subject: PublicAnchor,
    pub interval: Option<PublicAnchor>,
    pub tools: Vec<PublicAnchor>,
}

pub(crate) fn origin(event: &EventEnvelope) -> Option<&Origin> {
    match host_fact(event)? {
        ExecutionFact::PlannerOrigin(o) => Some(o),
        _ => None,
    }
}

pub fn response(instance: &str, id: &str) -> PublicAnchor {
    let key = serde_json::to_string(&(instance, id)).expect("two strings");
    PublicAnchor::derive("art-gemini-response-v1", &key)
}

pub(crate) fn binding(event: &EventEnvelope) -> Option<(&PublicAnchor, Option<&PublicAnchor>)> {
    match host_fact(event)? {
        ExecutionFact::PlannerBinding(b) => Some((&b.response, b.send.as_ref())),
        ExecutionFact::GeminiResponse(r) => Some((&r.response, None)),
        _ => None,
    }
}

/// Keep both joins one-to-one even across batches. A single send can
/// account for several planner steps, but never for two host launches.
pub(super) fn check_bindings(
    records: &HashMap<String, EventEnvelope>,
    subjects: &HashMap<PublicAnchor, &HostedMember>,
) -> Result<(), &'static str> {
    let mut launches = HashMap::new();
    for event in records.values() {
        if let Some(crate::outcomes::Fact::T3Run(run)) = crate::outcomes::fact(event)
            && run.runtime_id.as_deref() == Some(crate::execution::ANTIGRAVITY_RUNTIME)
        {
            for subject in &run.subjects {
                launches.insert(subject, &run.host_run);
            }
        }
    }
    let mut tools = HashMap::new();
    let mut intervals = HashMap::new();
    let mut segments = HashMap::new();
    let mut owners = HashMap::new();
    for o in records.values().filter_map(origin) {
        if !subjects
            .get(&o.subject)
            .is_some_and(|m| m.runtime_id == crate::execution::ANTIGRAVITY_RUNTIME)
        {
            return Err("missing_hosted_member");
        }
        for tool in &o.tools {
            if tools
                .insert(tool, &o.subject)
                .is_some_and(|id| id != &o.subject)
            {
                return Err("conflicting_response_binding");
            }
        }
        if let Some(interval) = &o.interval {
            if intervals
                .insert(&o.subject, interval)
                .is_some_and(|old| old != interval)
            {
                return Err("conflicting_response_binding");
            }
            if let Some(&host) = launches.get(&o.subject)
                && (segments
                    .insert(host, interval)
                    .is_some_and(|old| old != interval)
                    || owners.insert(interval, host).is_some_and(|old| old != host))
            {
                return Err("invalid_t3_timeline");
            }
        }
    }
    let mut answers = HashMap::new();
    let mut steps = HashMap::new();
    let mut sends = HashMap::new();
    let mut hosts = HashMap::new();
    for event in records.values() {
        let (subject, response, send) = match host_fact(event) {
            Some(ExecutionFact::PlannerBinding(b)) => (&b.subject, &b.response, b.send.as_ref()),
            Some(ExecutionFact::GeminiResponse(r)) => (&r.subject, &r.response, None),
            _ => continue,
        };
        if !subjects
            .get(subject)
            .is_some_and(|m| m.runtime_id == crate::execution::ANTIGRAVITY_RUNTIME)
        {
            return Err("missing_hosted_member");
        }
        if answers
            .insert(response, subject)
            .is_some_and(|old| old != subject)
            || steps
                .insert(subject, response)
                .is_some_and(|old| old != response)
        {
            return Err("conflicting_response_binding");
        }
        if let Some(send) = send {
            let host = *launches.get(subject).ok_or("invalid_t3_timeline")?;
            if hosts.insert(host, send).is_some_and(|old| old != send)
                || sends.insert(send, host).is_some_and(|old| old != host)
            {
                return Err("invalid_t3_timeline");
            }
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Previous {
    Native,
    Observation(PublicAnchor),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub sequence: u64,
    pub replaces: Previous,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlannerUsage {
    pub subject: PublicAnchor,
    pub fields: Fields,
    /// A Claude stream can disclose more than its terminal message.
    /// Keep those lower bounds separate from exact terminal values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed: Option<Fields>,
    pub revision: Option<Revision>,
}

impl PlannerUsage {
    pub fn identity(&self) -> PublicAnchor {
        PublicAnchor::derive(
            "art-planner-usage-v1",
            &serde_json::to_string(self).expect("normalized observation"),
        )
    }

    pub(super) fn valid(&self) -> bool {
        let valid = |values: Fields| {
            values.iter().flatten().all(|&x| i64::try_from(x).is_ok())
                && usage::usage_of(values).validate_subset_invariants().is_ok()
        };
        (self.fields.iter().any(Option::is_some) || self.observed.is_some())
            && valid(self.fields)
            && self
                .observed
                .is_none_or(|row| row.iter().any(Option::is_some) && valid(row))
            && self.revision.as_ref().is_none_or(|r| r.sequence > 0)
    }
}

pub(super) fn check(
    records: &HashMap<String, EventEnvelope>,
    subjects: &HashMap<PublicAnchor, &HostedMember>,
    updates: &HashMap<PublicAnchor, &PlannerUsage>,
) -> Result<(), &'static str> {
    for item in updates.values() {
        let binding = subjects.get(&item.subject).ok_or("missing_hosted_member")?;
        let claude = binding.runtime_id == crate::execution::CLAUDE;
        if (claude
            && (item.fields[usage::INPUT].is_some()
                || item.observed.is_some_and(|v| v[usage::INPUT].is_some())))
            || (!claude && (item.fields[usage::UNCACHED].is_some() || item.observed.is_some()))
            || (item.revision.is_some()
                && binding.runtime_id != crate::execution::ANTIGRAVITY_RUNTIME)
        {
            return Err("invalid_usage_revision");
        }
        let Some(EventEnvelope {
            payload:
                EventPayload::RequestCompleted {
                    usage,
                    observed_usage,
                    ..
                },
            ..
        }) = records.get(&binding.record_id)
        else {
            return Err("missing_hosted_member");
        };
        let original = usage::fields(usage);
        let Some(revision) = &item.revision else {
            if original == item.fields
                && observed_usage.as_deref().map(usage::fields) == item.observed
            {
                return Err("redundant_usage_observation");
            }
            continue;
        };
        let old = match &revision.replaces {
            Previous::Native => original,
            Previous::Observation(key) => {
                let previous = updates.get(key).ok_or("unknown_usage_predecessor")?;
                if previous.subject != item.subject
                    || previous
                        .revision
                        .as_ref()
                        .is_some_and(|r| r.sequence >= revision.sequence)
                {
                    return Err("invalid_usage_revision");
                }
                previous.fields
            }
        };
        // A revision must carry every previously disclosed field. A
        // partial reading can always be added independently instead.
        if old
            .iter()
            .zip(item.fields)
            .any(|(old, new)| old.is_some() && new.is_none())
        {
            return Err("incomplete_usage_revision");
        }
    }
    Ok(())
}

/// Retire only the explicitly named input. Two successors remain peers
/// even when one of them happened to arrive last.
fn active(updates: Vec<PlannerUsage>) -> (bool, impl Iterator<Item = PlannerUsage>) {
    let mut retired = BTreeSet::new();
    let mut native = true;
    for rev in updates.iter().filter_map(|u| u.revision.as_ref()) {
        match &rev.replaces {
            Previous::Native => native = false,
            Previous::Observation(id) => {
                retired.insert(id.clone());
            }
        }
    }
    (
        native,
        updates
            .into_iter()
            .filter(move |u| !retired.contains(&u.identity())),
    )
}

/// Apply identical native revisions, field conflicts and source-specific
/// input constraints to an import preview and its rebuilt projection.
pub fn reconcile(
    mut bounds: Bounds,
    updates: Vec<PlannerUsage>,
    receipts: Vec<Fields>,
    semantics: Semantics,
) -> (Bounds, BTreeSet<&'static str>) {
    let (native, rows) = active(updates);
    if !native {
        bounds = Bounds::default();
    }
    let mut conflict = [false; usage::FIELDS];
    let mut include = |fields: Fields, observed: Option<Fields>| {
        for (i, value) in fields.into_iter().enumerate() {
            bounds.lower[i] = bounds.lower[i]
                .max(value)
                .max(observed.and_then(|row| row[i]));
            if let Some(n) = value {
                match bounds.exact[i] {
                    Some(v) if v != n => conflict[i] = true,
                    None => bounds.exact[i] = Some(n),
                    _ => {}
                }
            }
        }
    };
    for row in rows {
        include(row.fields, row.observed);
    }
    for receipt in receipts {
        include(receipt, None);
    }
    for (i, disputed) in conflict.iter().enumerate() {
        if *disputed {
            bounds.exact[i] = None;
        }
    }
    let (mut closed, withdrawn) = bounds.close(semantics);
    let mut conflicts: BTreeSet<_> = withdrawn.into_iter().collect();
    for (i, disputed) in conflict.iter().enumerate() {
        if *disputed {
            closed.exact[i] = None;
            conflicts.insert(usage::FIELD_NAMES[i]);
        }
    }
    (closed, conflicts)
}
