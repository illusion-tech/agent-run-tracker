//! Durable registration evidence. A transfer of control can precede the
//! first measured request and any later delivery receipt.
use crate::{
    identity::PublicAnchor,
    schema::{EventEnvelope, EventPayload, ExecutionFact},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Inclusive interval in a named upstream stream. Both references are
/// opaque. The source is stable across snapshots of the same stream.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interval {
    pub source: PublicAnchor,
    pub first: u64,
    pub last: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Ended,
    Sealed,
    RangePending,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum Origin {
    Handoff {
        previous: String,
        previous_start: PublicAnchor,
        previous_session: PublicAnchor,
        previous_month: String,
        confirmation: PublicAnchor,
        disposition: Disposition,
        /// What was known about the outgoing session at transfer.
        interval: Option<Interval>,
    },
    Backfill {
        interval: Interval,
        source_digest: PublicAnchor,
        work_started_at_ms: Option<i64>,
        work_ended_at_ms: Option<i64>,
        output_oid: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registration {
    pub dataset: String,
    pub task_id: String,
    pub year_month: String,
    pub start: PublicAnchor,
    pub registered_at_ms: i64,
    pub evidence: PublicAnchor,
    pub session: PublicAnchor,
    pub proof: PublicAnchor,
    pub origin: Origin,
}

impl Registration {
    pub fn previous(&self) -> Option<&str> {
        match &self.origin {
            Origin::Handoff { previous, .. } => Some(previous),
            Origin::Backfill { .. } => None,
        }
    }

    pub(crate) fn valid(&self) -> bool {
        if crate::layout::validate_repo_key(&self.dataset).is_err()
            || crate::layout::validate_year_month(&self.year_month).is_err()
            || crate::work_item::parse_work_item(&self.task_id).is_err()
            || self.registered_at_ms < 0
        {
            return false;
        }
        match &self.origin {
            Origin::Handoff {
                previous,
                previous_month,
                previous_session,
                disposition,
                interval,
                ..
            } => {
                crate::run_id::validate_run_id(previous).is_ok()
                    && crate::layout::validate_year_month(previous_month).is_ok()
                    && *previous_session != self.session
                    && interval
                        .as_ref()
                        .is_none_or(|r| r.first <= r.last && r.source == *previous_session)
                    && match disposition {
                        Disposition::Ended => true,
                        Disposition::Sealed => interval.is_some(),
                        Disposition::RangePending => interval.is_none(),
                    }
            }
            Origin::Backfill {
                interval,
                work_started_at_ms: start,
                work_ended_at_ms: end,
                output_oid,
                ..
            } => {
                interval.source == self.session
                    && interval.first > 0
                    && interval.first <= interval.last
                    && start
                        .iter()
                        .chain(end)
                        .all(|&ms| (0..=self.registered_at_ms).contains(&ms))
                    && start.zip(*end).is_none_or(|(a, b)| a <= b)
                    && output_oid.as_deref().is_none_or(|oid| {
                        crate::commit_oid::normalize_full_oid(oid).as_deref() == Some(oid)
                    })
            }
        }
    }

    pub(crate) fn check_dataset(
        &self,
        key: &str,
        datasets: Option<&crate::work_item::Datasets>,
    ) -> Result<(), &'static str> {
        if self.dataset != key
            || crate::work_item::work_item_violation(datasets, key, &self.task_id).is_some()
        {
            return Err("registration_dataset_mismatch");
        }
        Ok(())
    }
}

pub fn fact(e: &EventEnvelope) -> Option<&Registration> {
    match &e.payload {
        EventPayload::ExecutionEvidence {
            fact: ExecutionFact::RunRegistration(f),
        } => Some(f),
        _ => None,
    }
}

/// Check the complete set, so the order of files or of runs in a batch
/// does not choose an owner. A returning executor takes a new Run ID.
pub(crate) fn check(
    headers: &BTreeMap<String, crate::attribution::Header>,
    tasks: &BTreeMap<String, BTreeSet<String>>,
) -> Result<(), &'static str> {
    let mut evidence = BTreeSet::new();
    let mut next = BTreeMap::new();
    let mut intervals = BTreeMap::<_, Vec<_>>::new();
    for (id, header) in headers {
        let Some(r) = header.registration.as_ref() else {
            continue;
        };
        if !r.valid()
            || header.start.as_ref() != Some(&r.start)
            || header.registered != Some(r.registered_at_ms)
            || header.parent.is_some()
            || !tasks[id].contains(&r.task_id)
            || !evidence.insert(&r.evidence)
        {
            return Err("invalid_run_registration");
        }
        match &r.origin {
            Origin::Handoff {
                previous,
                previous_start,
                previous_session,
                previous_month,
                disposition,
                ..
            } => {
                let prior = headers.get(previous).ok_or("missing_handoff_predecessor")?;
                if prior.start.as_ref() != Some(previous_start)
                    || prior.parent.is_some()
                    || !tasks[previous].contains(&r.task_id)
                    || prior.registration.as_ref().is_some_and(|old| {
                        old.year_month != *previous_month
                            || old.dataset != r.dataset
                            || old.session != *previous_session
                    })
                    || (*disposition == Disposition::Ended && !prior.ended)
                    || next.insert(previous, id).is_some()
                {
                    return Err("invalid_run_handoff");
                }
            }
            Origin::Backfill {
                interval,
                output_oid,
                ..
            } => {
                if output_oid
                    .as_ref()
                    .is_some_and(|oid| !header.linked_commits.contains(oid))
                {
                    return Err("missing_commit_receipt");
                }
                intervals
                    .entry(&interval.source)
                    .or_default()
                    .push((interval.first, interval.last));
            }
        }
    }
    for ranges in intervals.values_mut() {
        ranges.sort_unstable();
        if ranges.windows(2).any(|r| r[0].1 >= r[1].0) {
            return Err("backfill_overlap");
        }
    }
    let mut seen = BTreeSet::new();
    for &start in next.keys() {
        let mut path = BTreeSet::new();
        let mut cursor = start;
        while !seen.contains(cursor) {
            if !path.insert(cursor) {
                return Err("handoff_cycle");
            }
            let Some(&successor) = next.get(cursor) else {
                break;
            };
            cursor = successor;
        }
        seen.extend(path);
    }
    Ok(())
}

/// Locate a confirmed proof without inventing an ID or consulting a cache.
/// Call again under the data-repository lock before committing a new Run.
pub fn lookup(
    root: &std::path::Path,
    dataset: &str,
    evidence: &PublicAnchor,
) -> Result<Option<(String, Registration)>, &'static str> {
    let mut existing = None;
    for file in crate::layout::existing_runs(root, dataset)? {
        let text = std::fs::read_to_string(&file).map_err(|_| "unreadable_member_run")?;
        let mut records = vec![];
        let mut matched = false;
        for line in text.lines().filter(|s| !s.trim().is_empty()) {
            let e: EventEnvelope = serde_json::from_str(line).map_err(|_| "invalid_member_run")?;
            if let Some(r) = fact(&e)
                && &r.evidence == evidence
            {
                if existing.is_some()
                    || !matches!(r.origin, Origin::Backfill { .. })
                    || dataset != r.dataset
                    || file.file_stem().and_then(|s| s.to_str()) != Some(&e.run_id)
                    || file
                        .parent()
                        .and_then(std::path::Path::file_name)
                        .and_then(|s| s.to_str())
                        != Some(&r.year_month)
                {
                    return Err("registration_evidence_conflict");
                }
                existing = Some((e.run_id.clone(), r.clone()));
                matched = true;
            }
            records.push(e);
        }
        if matched {
            let id = &records[0].run_id;
            if records.iter().any(|e| &e.run_id != id) {
                return Err("invalid_member_run");
            }
            crate::attribution::preflight_append(root, dataset, id, &[], records.iter())?;
        }
    }
    Ok(existing)
}
