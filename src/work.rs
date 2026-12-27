//! Independent evidence about a bounded output. The original member keys
//! never become new measurements. Handoffs describe work already recorded,
//! not a change to a working tree's active Run.
use crate::{
    attribution::{Run, Value},
    identity::{PublicAnchor, RecordKey},
    schema::{EventEnvelope, EventPayload, ExecutionFact},
    work_item::{Datasets, parse_work_item, work_item_violation},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, &'static str>;

pub(crate) const KEYS: &[&str] = &[
    "kind",
    "dataset",
    "task_id",
    "output",
    "records",
    "occurred_at_ms",
    "evidence",
    "claim",
    "snapshot",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Research,
    Implementation,
    Review,
    Repair,
    Verification,
    Triage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Delivered,
    Partial,
    NotDelivered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Adoption {
    Adopted,
    Partial,
    NotAdopted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Pass,
    Changes,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Member {
    pub record_id: String,
    pub origin: PublicAnchor,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Endpoint {
    pub run_id: String,
    pub start: PublicAnchor,
    pub member: Member,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Claim {
    Delivery {
        status: Delivery,
    },
    Adoption {
        status: Adoption,
    },
    /// Independence requires an affirmative external attestation and a
    /// distinct, evidenced reviewer. Either may be withdrawn by later facts.
    Acceptance {
        verdict: Verdict,
        reviewer: Endpoint,
        independent: Option<bool>,
    },
    Handoff {
        next: Endpoint,
    },
}

impl Claim {
    pub fn endpoint(&self) -> Option<&Endpoint> {
        match self {
            Self::Acceptance { reviewer, .. } => Some(reviewer),
            Self::Handoff { next } => Some(next),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    pub dataset: String,
    pub task_id: String,
    pub output: PublicAnchor,
    pub records: Vec<Member>,
    pub occurred_at_ms: i64,
    pub evidence: PublicAnchor,
    pub claim: Claim,
    pub snapshot: PublicAnchor,
}

impl Fact {
    pub(crate) fn valid(&self) -> bool {
        crate::layout::validate_repo_key(&self.dataset).is_ok()
            && parse_work_item(&self.task_id).is_ok()
            && self.occurred_at_ms >= 0
            && !self.records.is_empty()
            && self
                .records
                .windows(2)
                .all(|w| w[0].record_id < w[1].record_id)
            && self
                .records
                .iter()
                .all(|m| RecordKey::decode(&m.record_id).is_ok())
            && self.claim.endpoint().is_none_or(|end| {
                crate::run_id::validate_run_id(&end.run_id).is_ok()
                    && RecordKey::decode(&end.member.record_id).is_ok()
            })
    }
    pub(crate) fn check_dataset(&self, key: &str, datasets: Option<&Datasets>) -> Result<()> {
        if key != self.dataset || work_item_violation(datasets, key, &self.task_id).is_some() {
            return Err("work_item_elsewhere");
        }
        Ok(())
    }
}

pub fn fact(e: &EventEnvelope) -> Option<&Fact> {
    match &e.payload {
        EventPayload::ExecutionEvidence {
            fact: ExecutionFact::WorkResult(f),
        } => Some(f),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    pub key: String,
    pub recorded_at_ms: i64,
    pub fact: Fact,
}

impl Run {
    pub(crate) fn assigned(&self, owner: &str, id: &str, task: &str) -> bool {
        if !self.seeds.contains_key(id) {
            return false;
        }
        matches!(&self.cursors(owner,id)[0].value,Value::Tasks{tasks,shared}
            if (*shared||tasks.len()==1) && tasks.iter().any(|t|t==task))
    }

    pub(crate) fn observe_work(&mut self, e: &EventEnvelope, f: &Fact) -> Result<()> {
        let at = e.recorded_at_ms.ok_or("missing_work_time")?;
        if !f.valid()
            || self.header.start.is_none()
            || f.occurred_at_ms > at
            || f.records.iter().any(|m| {
                !self.assigned(&e.run_id, &m.record_id, &f.task_id)
                    || self.seeds[&m.record_id].origin != m.origin
            })
        {
            return Err("invalid_work_scope");
        }
        self.affected.insert(f.task_id.clone());
        self.results.push(Observation {
            key: e.ingest_event_id.clone(),
            recorded_at_ms: at,
            fact: f.clone(),
        });
        Ok(())
    }
}

/// Checked after all files have been read, independent of their order.
/// Keep immutable references resolvable after a later assignment correction.
#[derive(Default)]
pub(crate) struct Graph {
    records: BTreeSet<[u8; 32]>,
    results: Vec<(String, Fact)>,
    responses: Vec<(PublicAnchor, PublicAnchor)>,
}

/// Fixed-size index for cross-file references. A target must have been
/// individually assigned to this task at least once. An item in a pool
/// is insufficient. No whole request or reversible reference is retained.
pub(crate) fn witness(owner: &str, record: &str, origin: &PublicAnchor, task: &str) -> [u8; 32] {
    let mut digest = Sha256::new();
    for part in [owner, record, origin.as_str(), task] {
        digest.update((part.len() as u64).to_be_bytes());
        digest.update(part.as_bytes());
    }
    digest.finalize().into()
}

impl Graph {
    pub fn add(&mut self, id: &str, run: &Run) {
        run.register_witnesses(id, &mut self.records);
        self.results
            .extend(run.results.iter().map(|o| (id.to_owned(), o.fact.clone())));
        self.responses.extend(run.responses.iter().cloned());
    }

    pub fn check(&self, headers: &BTreeMap<String, crate::attribution::Header>) -> Result<()> {
        let mut answers = BTreeMap::new();
        let mut steps = BTreeMap::new();
        for (response, subject) in &self.responses {
            if answers
                .insert(response, subject)
                .is_some_and(|s| s != subject)
                || steps
                    .insert(subject, response)
                    .is_some_and(|r| r != response)
            {
                return Err("conflicting_response_binding");
            }
        }
        let mut scopes = BTreeMap::new();
        let mut evidence = BTreeSet::new();
        let mut successors = BTreeMap::new();
        let mut predecessors = BTreeMap::new();
        for (owner, f) in &self.results {
            if !evidence.insert(&f.evidence)
                || scopes
                    .insert((&f.task_id, &f.output), (owner, &f.records))
                    .is_some_and(|old| old != (owner, &f.records))
            {
                return Err("conflicting_work_scope");
            }
            let Some(end) = f.claim.endpoint() else {
                continue;
            };
            let target = &end.run_id;
            let header = headers.get(target).ok_or("missing_work_endpoint")?;
            if header.start.as_ref() != Some(&end.start)
                || !self.records.contains(&witness(
                    target,
                    &end.member.record_id,
                    &end.member.origin,
                    &f.task_id,
                ))
            {
                return Err("invalid_work_endpoint");
            }
            if matches!(f.claim, Claim::Handoff { .. })
                && (owner == target
                    || header.parent.as_ref() == Some(owner)
                    || headers[owner].parent.as_ref() == Some(target)
                    || successors
                        .insert((&f.task_id, owner), target)
                        .is_some_and(|r| r != target)
                    || predecessors
                        .insert((&f.task_id, target), owner)
                        .is_some_and(|r| r != owner))
            {
                return Err("invalid_handoff");
            }
        }
        let mut done = BTreeSet::new();
        for &(task, start) in successors.keys() {
            let mut path = BTreeSet::new();
            let mut cursor = start;
            while !done.contains(&(task, cursor)) {
                if !path.insert((task, cursor)) {
                    return Err("handoff_cycle");
                }
                let Some(next) = successors.get(&(task, cursor)) else {
                    break;
                };
                cursor = next;
            }
            done.extend(path);
        }
        Ok(())
    }
}
