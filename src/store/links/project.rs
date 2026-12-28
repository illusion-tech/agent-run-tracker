//! Resolve only explicitly named facts. Labels do not add observations to a Task.
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

use super::record::{Kind, Link, Record, Scope, Source};
use super::{Result, digest};
use crate::store::{
    RecordKind, RunFilter, TelemetryDb,
    breakdown::{Amount, timing::Timeline},
    details::RunInfo,
};
use crate::usage::Bounds;

#[derive(Debug, Serialize)]
pub struct Candidate {
    pub reference: Option<String>,
    pub kind: RecordKind,
    pub model_id: Option<String>,
    pub reason: Option<&'static str>,
    #[serde(flatten)]
    pub amount: Amount,
}

// Only the projected candidate and bounds participate in the v1 digest.
// A report may prove a tighter subtotal from the same selected facts.
#[derive(Serialize)]
struct Unit {
    candidate: Candidate,
    bounds: Bounds,
    tree: bool,
    #[serde(skip)]
    reported: Option<Box<Bounds>>,
}

impl Unit {
    fn reported(&self) -> Bounds {
        self.reported.as_deref().copied().unwrap_or(self.bounds)
    }

    fn into_candidate(mut self) -> Candidate {
        self.candidate.amount = Amount::from_bounds(self.reported());
        self.candidate
    }
}

struct Run {
    info: RunInfo,
    units: BTreeMap<String, Unit>,
}

pub(super) struct Evidence {
    dataset: String,
    task: String,
    runs: BTreeMap<String, Run>,
    rounds: BTreeMap<u64, Option<u32>>,
}

impl Evidence {
    pub fn read(db: &TelemetryDb, record: &Record, focus: Option<&str>) -> Result<Self> {
        let mut runs = BTreeMap::new();
        let mut rounds = BTreeMap::new();
        let mut targets: BTreeSet<_> = record.links.iter().map(|l| l.run.as_str()).collect();
        targets.extend(focus);
        for info in db
            .run_rows(Some(&record.task_id), None, RunFilter::default())
            .map_err(|_| "read_failed")?
        {
            let id = &info.row.run_id;
            let mut units = BTreeMap::new();
            if targets.contains(id.as_str()) {
                for m in db.binding_measurements(id).map_err(|_| "read_failed")? {
                    let key = super::request_ref(id, &m.request_id);
                    let bounds = m.row.usage.unwrap_or_default();
                    let amount = Amount::from_bounds(bounds);
                    let reason = if m.row.scope.is_tree() {
                        Some("tree_scope")
                    } else if m.kind == RecordKind::Snapshot {
                        Some("indivisible_counter")
                    } else if matches!(m.kind, RecordKind::Summary | RecordKind::Turn) {
                        Some("summary_scope")
                    } else if !m.splittable {
                        Some("unstable_request")
                    } else if amount.tokens.is_none() {
                        Some("incomplete_request")
                    } else {
                        None
                    };
                    let candidate = Candidate {
                        reference: reason.is_none().then(|| key.clone()),
                        kind: m.kind,
                        model_id: m.model.map(|v| v.id),
                        amount,
                        reason,
                    };
                    if units
                        .insert(
                            key,
                            Unit {
                                candidate,
                                bounds,
                                tree: m.row.scope.is_tree(),
                                reported: m.reported,
                            },
                        )
                        .is_some()
                    {
                        return Err("ambiguous_request");
                    }
                }
            }
            runs.insert(id.clone(), Run { info, units });
        }
        for link in &record.links {
            let Source::GithubReview { pr, .. } = link.source else {
                continue;
            };
            if rounds.contains_key(&pr) {
                continue;
            }
            let count=db.conn.query_row(
                "SELECT review_rework_rounds FROM pr_reviews WHERE repo=?1 AND pr_number=?2 AND task_id=?3",
                rusqlite::params![record.repo,pr,record.task_id],|r|r.get(0))
                .optional().map_err(|_|"read_failed")?;
            if let Some(count) = count {
                rounds.insert(pr, count);
            }
        }
        Ok(Self {
            dataset: record.repo.clone(),
            task: record.task_id.clone(),
            runs,
            rounds,
        })
    }

    pub fn candidates(mut self, id: &str) -> Result<Vec<Candidate>> {
        let run = self.runs.remove(id).ok_or("missing_run")?;
        Ok(run.units.into_values().map(Unit::into_candidate).collect())
    }

    // Bind just the selected evidence. A later, unrelated request must not
    // disturb an existing selection. Whole Runs deliberately bind more.
    pub fn binding(&self, link: &Link) -> Result<String> {
        if let Some(prev) = link.previous_run.as_ref()
            && !self.runs.contains_key(prev)
        {
            return Err("missing_predecessor");
        }
        match &link.source {
            Source::GithubReview { pr, round, .. } => {
                if self
                    .rounds
                    .get(pr)
                    .ok_or("missing_pr")?
                    .is_some_and(|n| *round > n)
                {
                    return Err("invalid_round");
                }
            }
            Source::IndependentReview { run, .. }
                if self
                    .runs
                    .get(run)
                    .is_none_or(|r| r.info.row.role != "review" || r.info.row.status.is_none()) =>
            {
                return Err("missing_review");
            }
            _ => {}
        }
        let Run { info, units } = self.runs.get(&link.run).ok_or("missing_run")?;
        if info.row.status.is_none() {
            return Err("open_run");
        }
        let anchor = (
            &self.dataset,
            &self.task,
            &link.id,
            link.kind,
            &link.source,
            &link.previous_run,
            &link.run,
            &link.scope,
            &info.row.task_ids,
            &info.parent_run_id,
            &info.harness_id,
        );
        match &link.scope {
            Scope::Run {} => digest(&(
                anchor,
                info.binding_missing_usage,
                info.started_at_ms,
                info.ended_at_ms,
                info.row.wall_time_ms,
                &info.row.status,
                units,
            )),
            Scope::Requests { refs } => {
                let mut selected = Vec::new();
                for key in refs {
                    let unit = units.get(key).ok_or("unbound_request")?;
                    if let Some(code) = unit.candidate.reason {
                        return Err(code);
                    }
                    selected.push(unit);
                }
                digest(&(anchor, selected))
            }
            Scope::Unmeasured {} => digest(&anchor),
        }
    }

    /// A whole redo can contribute a subtotal even when its individual
    /// request members are not comparable with request-level retries.
    pub(super) fn retry_members(&self, link: &Link) -> Option<BTreeMap<String, u64>> {
        if self.issue(link).is_some() {
            return None;
        }
        let run = &self.runs[&link.run];
        match &link.scope {
            Scope::Requests { refs } => refs
                .iter()
                .map(|key| {
                    Some((
                        key.clone(),
                        Amount::from_bounds(run.units.get(key)?.reported()).tokens?,
                    ))
                })
                .collect(),
            Scope::Run {} => {
                if run.info.missing_usage || run.units.is_empty() {
                    return None;
                }
                // A whole Run may also contain verified native request
                // deltas outside the v1 selectable scope. Require a matching
                // individually measured amount at the outcome join.
                run.units
                    .iter()
                    .map(|(key, u)| {
                        if u.tree || u.candidate.kind != RecordKind::Request {
                            return None;
                        }
                        Some((key.clone(), Amount::from_bounds(u.reported()).tokens?))
                    })
                    .collect()
            }
            Scope::Unmeasured {} => None,
        }
    }
    pub(super) fn issue(&self, link: &Link) -> Option<&'static str> {
        if self.binding(link).ok().as_ref() != link.binding.as_ref() {
            Some("stale_selection")
        } else if self.runs[&link.run].info.row.shared {
            Some("shared_run")
        } else if matches!(link.scope, Scope::Unmeasured {}) {
            Some("unmeasured")
        } else {
            None
        }
    }

    pub fn subtotal(&self, link: &Link, clock: bool) -> Subtotal {
        let mut selection = Selection::default();
        selection.include(link, self.issue(link));
        selection.sum(self, clock)
    }

    pub fn summarize(&self, record: &Record, clock: bool) -> Totals {
        let mut repair = Selection::default();
        let mut retry = Selection::default();
        let mut union = Selection::default();
        let mut stale = Vec::new();
        let mut unmeasured = 0;
        let revoked = record.revoked();
        for link in record.links.iter().filter(|l| !l.revoked(&revoked)) {
            let issue = self.issue(link);
            if issue == Some("stale_selection") {
                stale.push(link.id.clone());
            }
            unmeasured += usize::from(issue.is_some());
            match link.kind {
                Kind::Repair => repair.include(link, issue),
                Kind::Retry => retry.include(link, issue),
            }
            union.include(link, issue);
        }
        let both = repair.intersection(&retry);
        Totals {
            repair: repair.sum(self, clock),
            retry: retry.sum(self, clock),
            both: both.sum(self, clock),
            union: union.sum(self, clock),
            unmeasured_links: unmeasured,
            stale,
        }
    }
}

#[derive(Debug, Serialize, Default)]
pub struct Subtotal {
    #[serde(flatten)]
    pub amount: Amount,
    pub wall_ms: Option<u64>,
    pub observed_wall_ms: Option<u64>,
    pub union_ms: Option<u64>,
    pub reasons: BTreeSet<&'static str>,
}

#[derive(Debug, Serialize)]
pub struct Totals {
    pub repair: Subtotal,
    pub retry: Subtotal,
    pub both: Subtotal,
    pub union: Subtotal,
    pub unmeasured_links: usize,
    pub stale: Vec<String>,
}

impl Totals {
    pub fn state(&self) -> &'static str {
        if self.union.reasons.contains("no_evidence") {
            "no_active_links"
        } else if !self.stale.is_empty() {
            "stale_selection"
        } else if self
            .union
            .amount
            .tokens
            .or(self.union.amount.observed_tokens)
            .is_some()
            || self.union.wall_ms.or(self.union.observed_wall_ms).is_some()
        {
            "linked_subtotals"
        } else {
            "unmeasured_links"
        }
    }
}

// None denotes the entire Run, Some a set of independently measured requests.
// Keep an empty, proven intersection distinct from an absent category.
#[derive(Default)]
struct Selection<'a> {
    scopes: BTreeMap<&'a str, Option<BTreeSet<&'a str>>>,
    gaps: BTreeSet<&'static str>,
    present: bool,
}

impl<'a> Selection<'a> {
    fn include(&mut self, link: &'a Link, issue: Option<&'static str>) {
        self.present = true;
        if let Some(code) = issue {
            self.gaps.insert(code);
            return;
        }
        match &link.scope {
            Scope::Run {} => {
                self.scopes.insert(&link.run, None);
            }
            Scope::Requests { refs } => {
                if let Some(keys) = self
                    .scopes
                    .entry(&link.run)
                    .or_insert_with(|| Some(BTreeSet::new()))
                {
                    keys.extend(refs.iter().map(String::as_str));
                }
            }
            Scope::Unmeasured {} => {}
        }
    }
    fn intersection(&self, other: &Self) -> Self {
        if !self.present || !other.present {
            return Self::default();
        }
        let mut out = Self {
            present: true,
            gaps: self.gaps.union(&other.gaps).copied().collect(),
            ..Self::default()
        };
        for (&id, left) in &self.scopes {
            let Some(right) = other.scopes.get(id) else {
                continue;
            };
            let part = match (left, right) {
                (None, x) | (x, None) => x.clone(),
                (Some(a), Some(b)) => Some(a.intersection(b).copied().collect()),
            };
            if !part.as_ref().is_some_and(BTreeSet::is_empty) {
                out.scopes.insert(id, part);
            }
        }
        out
    }

    fn sum(&self, evidence: &Evidence, clock: bool) -> Subtotal {
        let mut out = Subtotal {
            reasons: self.gaps.clone(),
            ..Subtotal::default()
        };
        if !self.present {
            out.reasons.insert("no_evidence");
            return out;
        }
        if self.scopes.is_empty() && self.gaps.is_empty() {
            out.amount.tokens = Some(0);
            out.wall_ms = Some(0);
            return out;
        }
        let mut bounds = None::<Bounds>;
        let mut wall = Timeline::default();
        let mut missing_wall = !self.gaps.is_empty();
        let mut missing_tokens = missing_wall;
        for (&id, scope) in &self.scopes {
            let Run { info, units } = &evidence.runs[id];
            if let Some(keys) = scope {
                // Scope membership and uniqueness have already been checked.
                for &key in keys {
                    let reported = units[key].reported();
                    bounds = Some(bounds.map_or(reported, |old| old.add(&reported)));
                }
                missing_wall = true;
                out.reasons.insert("partial_scope");
                continue;
            }
            let mut measured = false;
            for unit in units.values().filter(|u| !u.tree) {
                measured = true;
                let reported = unit.reported();
                bounds = Some(bounds.map_or(reported, |old| old.add(&reported)));
            }
            if !measured || info.missing_usage {
                missing_tokens = true;
                out.reasons
                    .insert(if !measured && units.values().any(|v| v.tree) {
                        "tree_scope"
                    } else {
                        "incomplete_usage"
                    });
            }
            match (info.started_at_ms, info.ended_at_ms, info.row.wall_time_ms) {
                (Some(a), Some(b), Some(ms)) if b >= a && b.abs_diff(a) == ms => {
                    wall.record(id, Some(a), Some(b), Some(ms))
                }
                _ => {
                    missing_wall = true;
                    out.reasons.insert("invalid_interval");
                }
            }
        }
        let timing = wall.finish(clock);
        if missing_wall {
            out.observed_wall_ms = timing.reported_wall_ms;
        } else {
            out.wall_ms = timing.reported_wall_ms;
            out.union_ms = timing.union_ms;
            if let Some(reason) = timing.unavailable_reason {
                out.reasons.insert(reason);
            }
        }
        if let Some(total) = bounds {
            out.amount = Amount::from_bounds(if missing_tokens {
                total.unknown()
            } else {
                total
            });
            if out.amount.tokens.is_none() {
                out.reasons.insert("incomplete_usage");
            }
        }
        out
    }
}
