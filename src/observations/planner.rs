//! Later snapshots of one immutable Antigravity planner step. Only the
//! native adapter supplies counters. A launch witness may identify an
//! upstream revision, but it cannot supply a replacement amount.
use super::*;
use crate::usage::{self, Fields};
use std::collections::BTreeSet;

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
        self.fields[usage::UNCACHED].is_none()
            && self.fields.iter().any(Option::is_some)
            && self
                .fields
                .iter()
                .flatten()
                .all(|&x| i64::try_from(x).is_ok())
            && usage::usage_of(self.fields)
                .validate_subset_invariants()
                .is_ok()
            && self.revision.as_ref().is_none_or(|r| r.sequence > 0)
    }
}

pub(super) fn check(
    records: &HashMap<String, EventEnvelope>,
    subjects: &HashMap<PublicAnchor, &HostedMember>,
    updates: &HashMap<PublicAnchor, &PlannerUsage>,
) -> Result<(), &'static str> {
    for item in updates.values() {
        let binding = subjects
            .get(&item.subject)
            .filter(|m| m.runtime_id == crate::execution::ANTIGRAVITY_RUNTIME)
            .ok_or("missing_hosted_member")?;
        let Some(EventEnvelope {
            payload: EventPayload::RequestCompleted { usage, .. },
            ..
        }) = records.get(&binding.record_id)
        else {
            return Err("missing_hosted_member");
        };
        let original = usage::fields(usage);
        let Some(revision) = &item.revision else {
            if original == item.fields {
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
pub(crate) fn active(updates: Vec<PlannerUsage>) -> (bool, impl Iterator<Item = Fields>) {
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
            .filter(move |u| !retired.contains(&u.identity()))
            .map(|u| u.fields),
    )
}
