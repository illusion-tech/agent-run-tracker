//! Durable registration evidence. A transfer of control can precede the
//! first measured request and any later delivery receipt.
use crate::{
    identity::PublicAnchor,
    schema::{EventEnvelope, EventPayload, ExecutionFact},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// The session identity shared by registration and the selected source.
/// Request keys keep their own adapter-specific anchor namespaces.
pub fn session_anchor(native: &str) -> PublicAnchor {
    PublicAnchor::derive("art-session-v1", native)
}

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

    /// Ordinary starts need not declare their storage month. Verify the
    /// outgoing file's actual location even for those historical starts.
    pub(crate) fn check_location(&self, path: &std::path::Path) -> Result<(), &'static str> {
        let error = "registration_month_mismatch";
        let month = path.parent().ok_or(error)?;
        if month.file_name().and_then(|m| m.to_str()) != Some(&self.year_month) {
            return Err(error);
        }
        if let Origin::Handoff {
            previous_month,
            previous,
            ..
        } = &self.origin
        {
            crate::layout::validate_year_month(previous_month).map_err(|_| error)?;
            crate::run_id::validate_run_id(previous).map_err(|_| error)?;
            let prior = month
                .parent()
                .ok_or(error)?
                .join(previous_month)
                .join(format!("{previous}.jsonl"));
            if !prior.is_file() {
                return Err(error);
            }
        }
        Ok(())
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

/// A public receipt for a batch parsed from the bytes held by one
/// retrospective registration. Record digests are independent of producer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackfillImport {
    pub registration: PublicAnchor,
    pub records: Vec<PublicAnchor>,
}

impl BackfillImport {
    pub(crate) fn valid(&self) -> bool {
        !self.records.is_empty() && self.records.windows(2).all(|w| w[0] < w[1])
    }
}

/// A native row contributing metadata to a different request row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostedPosition {
    pub line: u64,
    pub position: u64,
}

/// One physical JSONL row and the corresponding native request. These
/// coordinates are independent of the T3 launch ordinal.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostedRecord {
    pub line: u64,
    pub position: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<HostedPosition>,
    pub record: PublicAnchor,
    pub member: PublicAnchor,
}

impl HostedRecord {
    pub fn new(line: u64, position: u64, host: &crate::execution::HostedMember) -> Self {
        Self {
            line,
            position,
            dependencies: Vec::new(),
            record: host.record_digest.clone(),
            member: PublicAnchor::derive(
                "art-backfill-member-v1",
                &serde_json::to_string(host).expect("typed host binding"),
            ),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostedReader {
    Codex,
    Antigravity,
}

/// The source is the native request anchor, including a child's own
/// thread. The digest commits to the exact, unnormalized physical lines.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostedBackfillImport {
    pub registration: PublicAnchor,
    pub interval: Interval,
    pub source_digest: PublicAnchor,
    pub reader: HostedReader,
    pub records: Vec<HostedRecord>,
}

impl HostedBackfillImport {
    pub(crate) fn valid(&self) -> bool {
        if self.interval.first == 0 || self.records.is_empty() {
            return false;
        }
        let range = self.interval.first..=self.interval.last;
        let mut positions = BTreeMap::new();
        let mut last = 0;
        for row in &self.records {
            if row.line <= last || !range.contains(&row.line) {
                return false;
            }
            last = row.line;
            positions.insert(row.line, row.position);
        }
        let requests = positions.clone();
        for row in &self.records {
            let mut previous = 0;
            for d in &row.dependencies {
                // Several requests may draw on the same turn context.
                if self.reader != HostedReader::Codex
                    || d.line <= previous
                    || !range.contains(&d.line)
                    || requests.contains_key(&d.line)
                    || positions
                        .insert(d.line, d.position)
                        .is_some_and(|p| p != d.position)
                {
                    return false;
                }
                previous = d.line;
            }
        }
        positions.values().is_sorted_by(|a, b| a < b)
    }

    fn matches(
        &self,
        registration: &Registration,
        hosts: &BTreeMap<String, crate::execution::HostedMember>,
    ) -> bool {
        use crate::identity::{AntigravityPart, DesktopRecord, RecordKey};
        let Origin::Backfill {
            interval,
            source_digest,
            ..
        } = &registration.origin
        else {
            return false;
        };
        self.records.iter().all(|row| {
            let anchor = self.interval.source.clone();
            let key = match self.reader {
                HostedReader::Codex => RecordKey::CodexDesktop {
                    anchor,
                    record: DesktopRecord::Position(row.position),
                },
                HostedReader::Antigravity => RecordKey::Antigravity {
                    anchor,
                    step: row.position,
                    part: AntigravityPart::Request,
                },
            };
            let Some(host) = hosts.get(&key.encode()) else {
                return false;
            };
            let binding = HostedRecord::new(row.line, row.position, host);
            if row.record != binding.record || row.member != binding.member {
                return false;
            }
            if host.agent_ref == "root" {
                self.interval.first == interval.first
                    && self.interval.last == interval.last
                    && self.source_digest == *source_digest
            } else {
                host.delegation.is_some() && self.source_digest != *source_digest
            }
        })
    }
}

/// Count persisted measurement records, independently of request counts
/// and token completeness. Unbound records never inherit a later receipt.
#[derive(Default, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct BackfillCoverage {
    pub verified_records: usize,
    pub unverified_records: usize,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub hosted_sources: BTreeMap<PublicAnchor, usize>,
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Imports {
    registration: Option<PublicAnchor>,
    outstanding: BTreeSet<PublicAnchor>,
    coverage: BackfillCoverage,
}

pub fn measurement(e: &EventEnvelope) -> bool {
    matches!(
        &e.payload,
        EventPayload::RequestCompleted { .. }
            | EventPayload::ToolCallCompleted { .. }
            | EventPayload::DesktopUsage { .. }
            | EventPayload::CopilotFieldEvidence { .. }
            | EventPayload::ExecutionEvidence {
                fact: ExecutionFact::CodexMeter(_)
                    | ExecutionFact::OpenaiResponse(_)
                    | ExecutionFact::PlannerUsage(_)
                    | ExecutionFact::GeminiResponse(_)
            }
    )
}

impl Imports {
    pub(crate) fn observe(
        &mut self,
        e: &EventEnvelope,
        registration: Option<&Registration>,
        hosts: &BTreeMap<String, crate::execution::HostedMember>,
    ) -> Result<(), &'static str> {
        use crate::execution::record_digest;
        if let EventPayload::ExecutionEvidence {
            fact: ExecutionFact::HostedBackfillImport(f),
        } = &e.payload
        {
            if !f.valid()
                || Some(&f.registration) != self.registration.as_ref()
                || !registration.is_some_and(|r| f.matches(r, hosts))
                || !f.records.iter().all(|r| self.outstanding.remove(&r.record))
            {
                return Err("invalid_hosted_backfill_import");
            }
            *self
                .coverage
                .hosted_sources
                .entry(f.interval.source.clone())
                .or_default() += f.records.len();
            self.coverage.verified_records += f.records.len();
            self.coverage.unverified_records -= f.records.len();
        } else if let EventPayload::ExecutionEvidence {
            fact: ExecutionFact::BackfillImport(f),
        } = &e.payload
        {
            if !f.valid()
                || Some(&f.registration) != self.registration.as_ref()
                || !f.records.iter().all(|d| self.outstanding.remove(d))
            {
                return Err("invalid_backfill_import");
            }
            self.coverage.verified_records += f.records.len();
            self.coverage.unverified_records -= f.records.len();
        } else if fact(e).is_some_and(|r| matches!(r.origin, Origin::Backfill { .. })) {
            self.registration = Some(record_digest(e));
        } else if measurement(e) {
            // An out-of-order or pre-receipt measurement remains unverified.
            self.coverage.unverified_records += 1;
            if self.registration.is_some() {
                self.outstanding.insert(record_digest(e));
            }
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

/// Direct, request-level source timestamps only. A mixed clock or absent
/// source identity cannot establish a duration. No receipt is itself a request.
#[derive(Default)]
pub(crate) struct Sample {
    requests: usize,
    timed: usize,
    first: Option<i64>,
    last: Option<i64>,
    source: Option<(String, String)>,
    incompatible: bool,
}

impl Sample {
    pub(crate) fn observe(
        &mut self,
        source: String,
        anchor: Option<String>,
        started_at_ms: Option<i64>,
        ended_at_ms: Option<i64>,
        recorded_at_ms: Option<i64>,
    ) {
        self.requests += 1;
        let Some(anchor) = anchor else {
            self.incompatible = true;
            return;
        };
        let source = (source, anchor);
        if self.source.get_or_insert_with(|| source.clone()) != &source {
            self.incompatible = true
        }
        // Some providers supply just an observation instant. Never fill
        // missing provider time with ART's registration or import time.
        let first = started_at_ms.or(ended_at_ms).or(recorded_at_ms);
        let last = ended_at_ms.or(recorded_at_ms).or(started_at_ms);
        if let (Some(a), Some(b)) = (first, last) {
            if b < a {
                self.incompatible = true;
                return;
            }
            self.timed += 1;
            self.first = Some(self.first.map_or(a, |x| x.min(a)));
            self.last = Some(self.last.map_or(b, |x| x.max(b)));
        }
    }
}

/// The registration interval and source observations are distinct from
/// tool activity (metric coverage) and the delivery clock (cohort acceptance).
#[derive(Default, Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Timing {
    pub registered_at_ms: Option<i64>,
    pub closed_at_ms: Option<i64>,
    pub registration_elapsed_ms: Option<u64>,
    pub observed_requests: usize,
    pub timed_requests: usize,
    pub first_observed_at_ms: Option<i64>,
    pub last_observed_at_ms: Option<i64>,
    pub observation_span_ms: Option<u64>,
    pub work_started_at_ms: Option<i64>,
    pub work_ended_at_ms: Option<i64>,
    pub work_elapsed_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub registration: Option<Box<Registration>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backfill_coverage: Option<BackfillCoverage>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<String>,
}

impl Timing {
    pub(crate) fn from_header(h: &crate::attribution::Header, s: &Sample) -> Self {
        let registration = h.registration.clone();
        let (work_started_at_ms, work_ended_at_ms) =
            match registration.as_deref().map(|r| &r.origin) {
                Some(Origin::Backfill {
                    work_started_at_ms,
                    work_ended_at_ms,
                    ..
                }) => (*work_started_at_ms, *work_ended_at_ms),
                _ => (None, None),
            };
        let mut diagnostics = vec![];
        let backfill_coverage = h
            .imports
            .registration
            .as_ref()
            .map(|_| h.imports.coverage.clone());
        if backfill_coverage
            .as_ref()
            .is_some_and(|c| c.unverified_records > 0)
        {
            diagnostics.push("unverified_backfill_usage".into());
        }
        let (first, last) = if s.incompatible {
            diagnostics.push("incomparable_source_times".into());
            (None, None)
        } else {
            (s.first, s.last)
        };
        if s.requests >= 2
            && s.timed == s.requests
            && last.zip(h.registered).is_some_and(|(b, r)| b < r)
        {
            diagnostics.push("all_observed_requests_before_registration".into());
        }
        if h.base_oid
            .as_ref()
            .is_some_and(|oid| h.linked_commits.contains(oid))
        {
            diagnostics.push("base_matches_output".into());
        }
        let elapsed = |start: Option<i64>, end: Option<i64>| {
            start
                .zip(end)
                .filter(|(a, b)| a <= b)
                .map(|(a, b)| b.abs_diff(a))
        };
        Self {
            registered_at_ms: h.registered,
            closed_at_ms: h.closed_at_ms,
            registration_elapsed_ms: elapsed(h.registered, h.closed_at_ms),
            observed_requests: s.requests,
            timed_requests: s.timed,
            first_observed_at_ms: first,
            last_observed_at_ms: last,
            observation_span_ms: if s.timed >= 2 {
                elapsed(first, last)
            } else {
                None
            },
            work_started_at_ms,
            work_ended_at_ms,
            work_elapsed_ms: elapsed(work_started_at_ms, work_ended_at_ms),
            diagnostics,
            backfill_coverage,
            registration,
        }
    }

    pub fn retrospective(&self) -> bool {
        self.registration
            .as_deref()
            .is_some_and(|r| matches!(r.origin, Origin::Backfill { .. }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incomparable_or_incomplete_samples_do_not_diagnose_a_late_start() {
        let mut header = crate::attribution::Header::default();
        header.registered = Some(100);
        let mut sample = Sample {
            requests: 3,
            timed: 2,
            first: Some(5),
            last: Some(7),
            ..Sample::default()
        };
        let partial = Timing::from_header(&header, &sample);
        assert_eq!(partial.observation_span_ms, Some(2));
        assert!(partial.diagnostics.is_empty());
        sample.incompatible = true;
        let mixed = Timing::from_header(&header, &sample);
        assert!(mixed.observation_span_ms.is_none());
        assert_eq!(mixed.diagnostics, ["incomparable_source_times"]);
        assert!(mixed.work_elapsed_ms.is_none());
    }
}
