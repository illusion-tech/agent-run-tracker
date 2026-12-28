//! Request membership is independent of usage, latency, and Run status.
//!
//! One accumulator covers exactly one population at one cutoff. Resolve
//! aliases and apply verified supersessions *before* feeding it active
//! facts. Rebuild for another cutoff. No input list is trusted by the CLI.

pub mod tokens;

use std::collections::BTreeSet;

use serde::Serialize;

use crate::identity::{CODEX_CLI, CODEX_DESKTOP, RecordKey};
use crate::schema::{EventEnvelope, EventPayload, MetricMode, MetricScope};

/// Why the observed set cannot be reported as an exact count.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestGap {
    MissingManifest,
    MissingT3Turn,
    MissingCompactionResponse,
    ConflictingManifests,
    MissingMembers,
    UnexpectedMembers,
    UnresolvedIdentity,
    InvalidManifest,
}

/// The opaque population reference includes the source instance, native
/// threads, branches and membership boundaries. A cutoff is independent
/// of the time at which an observation arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestScope<'a> {
    pub population: &'a str,
    pub cutoff: &'a str,
}

/// Only these independently established source contracts can close a set.
/// There is deliberately no constructor from an aggregate or log row count.
#[derive(Clone, Copy, Debug)]
pub enum CompleteMembership<'a> {
    UpstreamList(&'a [&'a str]),
    GapFreeInterval(&'a [&'a str]),
}

/// An active proof supplied by a trusted reader after checking exhaustion,
/// child and compaction coverage, auxiliary exclusions and supersessions.
/// It cannot be deserialized from an unverified CLI file.
#[derive(Clone, Copy, Debug)]
pub struct VerifiedManifest<'a> {
    pub scope: RequestScope<'a>,
    pub members: CompleteMembership<'a>,
}

/// Safe to print. Native member identifiers remain local to the calculation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestCounts {
    pub observed_request_count: usize,
    pub exact_request_count: Option<usize>,
    pub request_count_known: bool,
    pub gaps: Vec<RequestGap>,
}

impl Default for RequestCounts {
    fn default() -> Self {
        RequestCoverage::default().resolve()
    }
}

impl RequestCounts {
    pub(crate) fn mark_incomplete(&mut self) {
        self.request_count_known = false;
        self.exact_request_count = None;
        if !self.gaps.contains(&RequestGap::MissingManifest) {
            self.gaps.insert(0, RequestGap::MissingManifest);
        }
    }
}

/// Independently witnessed occurrences in one selected population.
#[derive(Debug, Default)]
pub struct RequestCoverage {
    seen: BTreeSet<String>,
    unresolved: bool,
}

/// One closed Run. Expected members are translated to native record
/// identities only through bindings in that same Run. Absent members
/// remain opaque references and cannot equal a native record key.
#[derive(Debug, Default)]
pub(crate) struct RunProof {
    pub requires_manifest: bool,
    pub unmeasured: bool,
    pub missing_turn: bool,
    pub missing_compaction: bool,
    pub manifests: Vec<BTreeSet<String>>,
}

impl RequestCoverage {
    /// A witnessed occurrence, including failures, retries, zero and unknown usage.
    pub fn observe(&mut self, member: &str) {
        if member.trim().is_empty() {
            self.unresolved();
        } else if !self.seen.contains(member) {
            self.seen.insert(member.to_owned());
        }
    }

    /// Count only validated, native request records. Entity keys include
    /// their native namespace, but not the Run storing the record.
    pub(crate) fn observe_record(&mut self, key: &str) {
        match RecordKey::decode(key) {
            Ok(RecordKey::CodexCli { .. }) => {} // exec reports turns
            Ok(record) if record.names_turn() => {}
            Ok(record) if record.names_request() => self.observe(&record.described().encode()),
            _ => self.unresolved(),
        }
    }

    /// Stored entities carry a Run prefix for the owning file. This
    /// prefix is not part of the canonical native member.
    pub(crate) fn observe_entity(&mut self, id: &str) {
        match id.split_once(':') {
            Some((_, key)) => self.observe_record(key),
            None => self.unresolved(),
        }
    }

    /// The union of distinct populations carries occurrences only. Even
    /// exhaustive local claims cannot prove a different population closed.
    pub(crate) fn include_observations(&mut self, other: &Self) {
        self.seen.extend(other.seen.iter().cloned());
        self.unresolved |= other.unresolved;
    }

    /// Mark an occurrence whose identity or overlap has not been resolved.
    pub fn unresolved(&mut self) {
        self.unresolved = true;
    }

    /// The result when the reader has no independent proof.
    pub fn resolve(&self) -> RequestCounts {
        self.counts(vec![RequestGap::MissingManifest])
    }

    /// Close a union only if every included population has its own
    /// unambiguous enumeration. Never pool conflicting inventories or
    /// let a matching sibling supply the missing proof of another Run.
    pub(crate) fn for_runs<'a>(
        &self,
        runs: impl IntoIterator<Item = &'a RunProof>,
    ) -> RequestCounts {
        self.for_runs_with_differences(runs, |_, _| {})
    }

    /// Report distinct affected members along with the proof without
    /// exposing identifiers or changing the public RequestCounts format.
    pub(crate) fn for_runs_with_differences<'a>(
        &self,
        runs: impl IntoIterator<Item = &'a RunProof>,
        differences: impl FnOnce(usize, usize),
    ) -> RequestCounts {
        let mut complete = true;
        let mut any = false;
        let mut expected = BTreeSet::new();
        let mut conflict = false;
        let (mut missing_turn, mut missing_compaction) = (false, false);
        for run in runs {
            missing_turn |= run.missing_turn;
            missing_compaction |= run.missing_compaction;
            let Some((first, rest)) = run.manifests.split_first() else {
                complete = false;
                continue;
            };
            any = true;
            conflict |= rest.iter().any(|other| first != other);
            expected.extend(first.iter().map(String::as_str));
        }
        let mut gaps = Vec::new();
        if missing_turn {
            gaps.push(RequestGap::MissingT3Turn);
        }
        if missing_compaction {
            gaps.push(RequestGap::MissingCompactionResponse);
        }
        if !complete || !any {
            gaps.push(RequestGap::MissingManifest);
        }
        if conflict {
            gaps.push(RequestGap::ConflictingManifests);
        } else {
            let missing = expected
                .iter()
                .filter(|name| !self.seen.contains(**name))
                .count();
            let unexpected = if any && complete {
                self.seen
                    .iter()
                    .filter(|id| !expected.contains(id.as_str()))
                    .count()
            } else {
                0
            };
            differences(missing, unexpected);
            if missing > 0 {
                gaps.push(RequestGap::MissingMembers);
            }
            if unexpected > 0 {
                gaps.push(RequestGap::UnexpectedMembers);
            }
        }
        self.counts(gaps)
    }

    /// Compare every active claim at the selected cutoff before comparing
    /// to observations. A matching claim cannot hide a conflicting claim.
    pub fn reconcile(
        &self,
        selection: RequestScope<'_>,
        proofs: &[VerifiedManifest<'_>],
    ) -> RequestCounts {
        let mut expected = None;
        let mut conflict = false;
        let mut invalid =
            selection.population.trim().is_empty() || selection.cutoff.trim().is_empty();
        for proof in proofs.iter().filter(|proof| proof.scope == selection) {
            let (CompleteMembership::UpstreamList(members)
            | CompleteMembership::GapFreeInterval(members)) = proof.members;
            let names: BTreeSet<_> = members.iter().copied().collect();
            if names.iter().any(|key| key.trim().is_empty()) {
                invalid = true;
                continue;
            }
            if let Some(active) = &expected {
                conflict |= *active != names;
            } else {
                expected = Some(names);
            }
        }
        let mut gaps = Vec::new();
        if invalid {
            gaps.push(RequestGap::InvalidManifest);
        }
        match expected {
            None => gaps.push(RequestGap::MissingManifest),
            Some(_) if conflict => gaps.push(RequestGap::ConflictingManifests),
            Some(expected) => {
                if expected.iter().any(|key| !self.seen.contains(*key)) {
                    gaps.push(RequestGap::MissingMembers);
                }
                if self.seen.iter().any(|key| !expected.contains(key.as_str())) {
                    gaps.push(RequestGap::UnexpectedMembers);
                }
            }
        }
        self.counts(gaps)
    }

    fn counts(&self, mut gaps: Vec<RequestGap>) -> RequestCounts {
        if self.unresolved {
            gaps.push(RequestGap::UnresolvedIdentity);
        }
        let observed_request_count = self.seen.len();
        let exact_request_count = gaps.is_empty().then_some(observed_request_count);
        RequestCounts {
            observed_request_count,
            exact_request_count,
            request_count_known: exact_request_count.is_some(),
            gaps,
        }
    }
}

/// Observe a selected native input. No current adapter guarantees an
/// exhaustive enumeration for the selected population.
pub fn selected(events: &[EventEnvelope]) -> RequestCoverage {
    let mut members = RequestCoverage::default();
    for event in events {
        let EventPayload::RequestCompleted { provenance, .. } = &event.payload else {
            continue;
        };
        if provenance.metric_mode != MetricMode::Delta
            || provenance.source == CODEX_CLI
            || (provenance.source == CODEX_DESKTOP && provenance.scope != MetricScope::Request)
        {
            continue;
        }
        members.observe_record(&event.ingest_event_id);
    }
    members
}
