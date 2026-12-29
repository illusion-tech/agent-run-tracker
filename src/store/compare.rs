//! Compare declared plans on one frozen population. Only the manifest can
//! establish an acceptance decision; only the projection can supply usage.

pub mod assessment;
mod cohort;
mod evidence;

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;

use super::{PrReworkSummary, TelemetryDb, breakdown::Amount};
use crate::pricing::{CostEvidence, ReportedCostBasis};
pub use cohort::{Assignment, Cohort, ModelLayer, Plan, Scope};
use cohort::{First, Member, Outcome};
use evidence::{Population, Snapshot};

#[derive(Debug, Serialize)]
pub struct Comparison {
    pub scope: Scope,
    pub groups: Vec<Group>,
    pub all: Row,
    /// Included once in all, never divided between the affected plans.
    pub cross_group: Slice,
    /// Exposure only, excluded even from the all row.
    pub outside: Slice,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pricelist_mismatches: Vec<PricelistMismatch>,
    pub warnings: BTreeSet<&'static str>,
    pub repair_tokens: Option<u64>,
    pub retry_tokens: Option<u64>,
    pub rework_retry_evidence: &'static str,
    pub unavailable: [&'static str; 3],
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct PricelistEntryKey {
    pub effective_date: String,
    pub tier: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PricelistMismatch {
    pub canonical_model: String,
    pub group_entries: BTreeMap<String, Vec<PricelistEntryKey>>,
}

#[derive(Debug, Serialize)]
pub struct Group {
    pub plan: Plan,
    #[serde(flatten)]
    pub row: Row,
}

#[derive(Debug, Serialize, Default)]
pub struct Slice {
    /// This selection's whole Run forest. Direct-only subsets have no
    /// independent inventory and retain the existing direct amounts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub metric_coverage: Option<super::metrics::Coverage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_quality: Option<super::metrics::Quality>,
    #[serde(skip_serializing_if = "super::evidence::ModelEvidence::is_empty")]
    pub model_evidence: super::evidence::ModelEvidence,
    pub request_coverage: crate::request_coverage::RequestCounts,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub warnings: BTreeSet<&'static str>,
    pub runs: usize,
    #[serde(flatten)]
    pub amount: Amount,
    #[serde(flatten)]
    pub cost: CostEvidence,
}

#[derive(Debug, Serialize)]
pub struct Rate {
    pub numerator: u64,
    pub denominator: usize,
    pub lower_bound: bool,
}

#[derive(Debug, Clone, Copy, Serialize)]
pub struct CostRate {
    pub numerator_usd: f64,
    pub denominator: usize,
    pub lower_bound: bool,
}

#[derive(Debug, Default, Serialize)]
pub struct Row {
    pub member_work: super::members::Report,
    pub items: usize,
    pub accepted: usize,
    pub abandoned: usize,
    pub open: usize,
    pub unknown: usize,
    pub first_passed: usize,
    pub first_known: usize,
    pub first_unknown: usize,
    pub not_submitted: usize,
    /// Sorted, measured subset only. Quantiles require a complete denominator.
    pub delivery_ms: Vec<u64>,
    pub p50_ms: Option<u64>,
    pub p90_ms: Option<u64>,
    pub with_runs: usize,
    pub linked_runs: usize,
    pub included: Slice,
    pub per_accepted: Option<Rate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub per_accepted_cost: Option<CostRate>,
    pub failed_or_cancelled: Slice,
    pub abandoned_only: Slice,
    pub no_commit_reviews: Slice,
    pub pr_rework: PrReworkSummary,
    /// Run identities with direct measurements, if any.
    pub observed: BTreeSet<Observed>,
    /// A tree reading does not identify the executing role or Harness.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub tree_observed: BTreeSet<TreeObservation>,
    pub warnings: BTreeSet<&'static str>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct Observed {
    pub role: String,
    pub harness: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub kind: Option<super::RecordKind>,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub struct TreeObservation {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub kind: super::RecordKind,
}

impl Row {
    /// The text view and the rate numerator must describe the same population.
    pub fn analysis_amount(&self) -> Amount {
        let work = &self.member_work;
        if work.revised {
            Amount {
                tokens: work.total_tokens,
                observed_tokens: work
                    .total_tokens
                    .is_none()
                    .then(|| work.assigned.tokens.or(work.assigned.observed_tokens))
                    .flatten()
                    .filter(|_| work.assigned.requests > 0),
            }
        } else {
            self.included.amount
        }
    }
    /// Select the same request population as the amount and the cost.
    pub fn analysis_quality(&self) -> Option<&super::metrics::Quality> {
        if self.member_work.revised {
            Some(&self.member_work.analysis.model_quality)
        } else {
            self.included.model_quality.as_ref()
        }
    }

    pub fn analysis_cost(&self) -> &CostEvidence {
        if self.member_work.revised {
            self.member_work
                .cost_lower_bound
                .as_ref()
                .unwrap_or(&self.member_work.assigned.cost)
        } else {
            &self.included.cost
        }
    }
    fn count(&mut self, m: &Member, clock: bool) {
        self.items += 1;
        match m.outcome {
            Outcome::Accepted => {
                self.accepted += 1;
                if let (true, Some(start), Some(end)) = (clock, m.start_ms, m.outcome_ms) {
                    self.delivery_ms.push(end.abs_diff(start));
                }
            }
            Outcome::Abandoned => self.abandoned += 1,
            Outcome::Open => self.open += 1,
            Outcome::Unknown => self.unknown += 1,
        }
        match m.first {
            First::Pass | First::Changes => {
                self.first_known += 1;
                self.first_passed += usize::from(m.first == First::Pass);
            }
            First::Unknown => self.first_unknown += 1,
            First::NotSubmitted => self.not_submitted += 1,
        }
    }

    fn record_pr(&mut self, rounds: Option<u64>) -> Result<(), String> {
        let pr = &mut self.pr_rework;
        if let Some(n) = rounds {
            pr.zero_round_prs += usize::from(n == 0);
            pr.reworked_prs += usize::from(n > 0);
            pr.observed_rounds = Some(
                pr.observed_rounds
                    .unwrap_or(0)
                    .checked_add(n)
                    .ok_or("rounds overflow")?,
            );
        } else {
            pr.unknown_prs += 1;
        }
        Ok(())
    }

    fn finish(&mut self, mixed_rules: bool) {
        if self.member_work.revised {
            self.warnings.insert("member_scope");
            if self.member_work.unfinished {
                self.warnings.insert("unfinished_run");
            }
            if self.open > 0 || self.warnings.contains("unfinished_run") {
                self.member_work.total_tokens = None;
                self.member_work.exact_request_count = None;
                self.member_work.request_count_known = false;
            }
            if self.member_work.total_tokens.is_none()
                && self.member_work.assigned.cost.has_amounts()
            {
                let mut cost = self.member_work.assigned.cost.clone();
                cost.withhold_exact();
                self.member_work.cost_lower_bound = Some(cost);
            }
            if self.member_work.boundary.requests > 0 {
                self.warnings.insert("member_scope_boundary");
            }
            if self.member_work.analysis.mixed_runtime {
                self.warnings.insert("mixed_runtime");
            }
        }
        self.delivery_ms.sort_unstable();
        if self.items == 0 {
            self.warnings.insert("empty_group");
        }
        if self.open > 0 {
            self.warnings.insert("in_progress");
        }
        if self.unknown > 0 {
            self.warnings.insert("unknown_outcome");
        }
        if self.first_unknown > 0 {
            self.warnings.insert("first_decision_gap");
        }
        if self.delivery_ms.len() != self.accepted {
            self.warnings.insert("delivery_clock_gap");
        }
        if self.pr_rework.unknown_prs > 0 {
            self.warnings.insert("unknown_pr_rounds");
        }
        if mixed_rules {
            self.warnings.insert("acceptance_rule_mismatch");
            self.delivery_ms.clear();
            return;
        }
        if self.unknown > 0 {
            return;
        }
        if self.accepted == 0 {
            self.warnings.insert("no_accepted_items");
            return;
        }
        if self.delivery_ms.len() == self.accepted {
            self.p50_ms = Some(self.delivery_ms[self.accepted.div_ceil(2) - 1]);
            self.p90_ms = Some(self.delivery_ms[self.accepted - self.accepted / 10 - 1]);
        }
        let a = self.analysis_amount();
        self.per_accepted = a.tokens.or(a.observed_tokens).map(|n| Rate {
            numerator: n,
            denominator: self.accepted,
            lower_bound: a.tokens.is_none(),
        });
        let c = self.analysis_cost();
        if let Some(basis) = c.cost_basis
            && basis != ReportedCostBasis::Mixed
            && let Some(usd) = c.estimated_cost_usd.or(c.observed_estimated_cost_usd)
        {
            self.per_accepted_cost = Some(CostRate {
                numerator_usd: usd,
                denominator: self.accepted,
                lower_bound: c.estimated_cost_usd.is_none(),
            });
        }
    }
}

impl TelemetryDb {
    /// Project a frozen repository and compare its declared work items within
    /// the same transaction, including when another process shares the cache.
    ///
    /// # Errors
    /// Returns an error for an inconsistent snapshot or a projection failure.
    pub fn compare_repo_dir(&mut self, dir: &Path, cohort: Cohort) -> Result<Comparison, String> {
        let Cohort(cohort) = cohort;
        if crate::layout::repo_location(dir)?.1 != cohort.scope.dataset {
            return Err("dataset mismatch".into());
        }
        self.atomically(|db| {
            let mut snapshot = Snapshot::new(cohort.scope.cutoff_ms);
            db.reload_repo_dir(dir, |event, local| snapshot.observe(event, local))?;
            if snapshot.late {
                return Err("snapshot after cutoff".into());
            }
            db.compare(cohort, snapshot)
        })
    }

    fn compare(&self, cohort: cohort::Manifest, snapshot: Snapshot) -> Result<Comparison, String> {
        let mut all = Row::default();
        let mut warnings = BTreeSet::new();
        let mut rows: Vec<Row> = cohort.groups.iter().map(|_| Row::default()).collect();
        let indices: BTreeMap<_, _> = cohort
            .groups
            .iter()
            .enumerate()
            .map(|(i, g)| (g.id.as_str(), i))
            .collect();
        let mut tasks = BTreeMap::new();
        let mut ages = vec![Vec::new(); rows.len()];
        for m in &cohort.members {
            let i = indices[m.group.as_str()];
            tasks.insert(m.task_id.as_str(), (i, m));
            ages[i].push(m.entry_ms);
            for row in [&mut all, &mut rows[i]] {
                row.count(m, cohort.scope.clock.is_some());
            }
        }
        // Equal empirical follow-up distributions can have different sample sizes.
        for times in &mut ages {
            times.sort_unstable();
        }
        let mut populations = ages.iter().filter(|v| !v.is_empty());
        if let Some(first) = populations.next()
            && populations.any(|v| !same_distribution(first, v))
        {
            warnings.insert("different_follow_up");
        }
        let active: Vec<_> = cohort
            .groups
            .iter()
            .zip(&rows)
            .filter(|(_, r)| r.items > 0)
            .map(|(g, _)| g)
            .collect();
        let mixed_basis = active
            .windows(2)
            .any(|p| p[0].token_basis != p[1].token_basis);
        let mixed_rules = active
            .windows(2)
            .any(|p| p[0].acceptance_rule != p[1].acceptance_rule);
        if mixed_basis {
            warnings.insert("token_basis_mismatch");
        }
        if mixed_rules {
            warnings.insert("acceptance_rule_mismatch");
        }

        let (mut cross_group, mut outside) = (Slice::default(), Slice::default());
        if !tasks.is_empty() {
            // repo + pr_number is the projection primary key. A join with
            // Run or commit links here would multiply a PR's rounds.
            let mut stmt = self.conn.prepare("SELECT task_id, review_rework_rounds FROM pr_reviews WHERE task_id IS NOT NULL")
                .map_err(|e| e.to_string())?;
            let prs = stmt
                .query_map([], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, Option<u64>>(1)?))
                })
                .map_err(|e| e.to_string())?;
            for pr in prs {
                let (key, rounds) = pr.map_err(|e| e.to_string())?;
                if let Some(&(i, _)) = tasks.get(key.as_str()) {
                    all.record_pr(rounds)?;
                    rows[i].record_pr(rounds)?;
                }
            }
            let runs = self.run_rows(None, None, super::RunFilter::default())?;
            let population = Population::load(self, &runs, &tasks, &snapshot)?;
            (cross_group, outside) =
                population.summarize(self, &mut all, &mut rows, mixed_basis)?;
        }
        if mixed_basis {
            all.warnings.insert("token_basis_mismatch");
        }
        // Membership is evaluated at the same cutoff. A boundary may be
        // internal to the whole cohort but external to either subgroup.
        let mut grouped = vec![Vec::new(); rows.len()];
        let mut union = Vec::new();
        for (id, (idx, _)) in &tasks {
            union.push((*id).to_owned());
            grouped[*idx].push((*id).to_owned());
        }
        let entries = tasks
            .iter()
            .map(|(task, (_, m))| (*task, m.entry_ms))
            .collect();
        let project = |group: &[String], plan| {
            self.select_members(
                group,
                false,
                Default::default(),
                Some(super::members::CohortScope {
                    plan,
                    entries: &entries,
                    earliest: &snapshot.earliest,
                }),
            )
        };
        all.member_work = project(&union, None)?;
        for ((group, row), plan) in grouped.iter().zip(&mut rows).zip(&cohort.groups) {
            row.member_work = project(group, Some(plan))?;
            all.member_work.revised |= row.member_work.revised;
        }
        // Do not compare a neighboring plan's historical label estimate
        // with a member-only numerator in the same study.
        if all.member_work.revised {
            for row in &mut rows {
                row.member_work.revised = true;
            }
        }
        let basis_set: BTreeSet<_> = rows
            .iter()
            .filter_map(|r| r.analysis_cost().cost_basis)
            .collect();
        if basis_set.contains(&ReportedCostBasis::Mixed)
            || basis_set.len() > 1
            || all.analysis_cost().cost_basis == Some(ReportedCostBasis::Mixed)
        {
            warnings.insert("cost_basis_mismatch");
            all.warnings.insert("cost_basis_mismatch");
        }
        let version_sets: BTreeSet<&[String]> = rows
            .iter()
            .filter(|r| !r.analysis_cost().pricelist_versions.is_empty())
            .map(|r| r.analysis_cost().pricelist_versions.as_slice())
            .collect();
        if all.analysis_cost().pricelist_versions.len() > 1 || version_sets.len() > 1 {
            warnings.insert("pricelist_version_mismatch");
            all.warnings.insert("pricelist_version_mismatch");
        }
        let pricelist_mismatches =
            detect_pricelist_mismatches(&cohort.groups, &mut rows, &all, &mut warnings);
        if !pricelist_mismatches.is_empty() {
            all.warnings.insert("pricelist_entry_mismatch");
        }
        let mut links = self
            .conn
            .prepare("SELECT task_id FROM task_links")
            .map_err(|e| e.to_string())?;
        let mut has_links = false;
        for task in links
            .query_map([], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
        {
            if tasks.contains_key(task.map_err(|e| e.to_string())?.as_str()) {
                has_links = true;
                break;
            }
        }
        all.finish(mixed_rules);
        if mixed_basis {
            all.per_accepted = None;
            all.member_work.withhold_mixed_tokens();
        }
        let groups = cohort
            .groups
            .into_iter()
            .zip(rows)
            .map(|(plan, mut row)| {
                row.finish(false);
                if row
                    .observed
                    .iter()
                    .any(|o| !plan.strategy.iter().any(|a| o.consistent_with(a)))
                {
                    row.warnings.insert("plan_deviation");
                }
                Group { plan, row }
            })
            .collect();
        Ok(Comparison {
            scope: cohort.scope,
            groups,
            all,
            cross_group,
            outside,
            pricelist_mismatches,
            warnings,
            repair_tokens: None,
            retry_tokens: None,
            rework_retry_evidence: if has_links {
                "task_links_not_aggregated"
            } else {
                "no_links_in_run_details"
            },
            unavailable: ["repair_time", "retry_time", "human_intervention"],
        })
    }
}

fn detect_pricelist_mismatches(
    plans: &[Plan],
    rows: &mut [Row],
    all: &Row,
    warnings: &mut BTreeSet<&'static str>,
) -> Vec<PricelistMismatch> {
    let mut union_by_model: BTreeMap<String, BTreeSet<PricelistEntryKey>> = BTreeMap::new();
    let mut by_model_group: BTreeMap<String, BTreeMap<String, BTreeSet<PricelistEntryKey>>> =
        BTreeMap::new();
    for (plan, row) in plans.iter().zip(rows.iter()) {
        if let Some(pricelist) = &row.analysis_cost().pricelist {
            for model in &pricelist.models {
                let entry = PricelistEntryKey {
                    effective_date: model.effective_date.clone(),
                    tier: model.tier.clone(),
                };
                union_by_model
                    .entry(model.canonical_model.clone())
                    .or_default()
                    .insert(entry.clone());
                by_model_group
                    .entry(model.canonical_model.clone())
                    .or_default()
                    .entry(plan.id.clone())
                    .or_default()
                    .insert(entry);
            }
        }
    }
    if let Some(pricelist) = &all.analysis_cost().pricelist {
        for model in &pricelist.models {
            union_by_model
                .entry(model.canonical_model.clone())
                .or_default()
                .insert(PricelistEntryKey {
                    effective_date: model.effective_date.clone(),
                    tier: model.tier.clone(),
                });
        }
    }
    let mismatched_models: BTreeSet<String> = union_by_model
        .into_iter()
        .filter(|(_, entries)| entries.len() > 1)
        .map(|(model, _)| model)
        .collect();
    if mismatched_models.is_empty() {
        return Vec::new();
    }
    warnings.insert("pricelist_entry_mismatch");
    for row in rows.iter_mut() {
        if let Some(pricelist) = &row.analysis_cost().pricelist
            && pricelist
                .models
                .iter()
                .any(|m| mismatched_models.contains(&m.canonical_model))
        {
            row.warnings.insert("pricelist_entry_mismatch");
        }
    }
    mismatched_models
        .into_iter()
        .map(|canonical_model| {
            let group_entries = by_model_group
                .remove(&canonical_model)
                .unwrap_or_default()
                .into_iter()
                .map(|(group_id, entries)| (group_id, entries.into_iter().collect()))
                .collect();
            PricelistMismatch {
                canonical_model,
                group_entries,
            }
        })
        .collect()
}

impl Observed {
    // Missing metadata cannot establish a deviation or prove compliance.
    fn consistent_with(&self, a: &Assignment) -> bool {
        self.role == a.role
            && a.harness.as_ref().is_none_or(|h| *h == self.harness)
            && a.model
                .as_ref()
                .zip(self.model.as_ref())
                .is_none_or(|(a, b)| a == b)
            && a.effort
                .as_ref()
                .zip(self.effort.as_ref())
                .is_none_or(|(a, b)| a == b)
    }
}

fn same_distribution(a: &[i64], b: &[i64]) -> bool {
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        if a[i] != b[j] {
            return false;
        }
        let time = a[i];
        i += a[i..].partition_point(|&x| x == time);
        j += b[j..].partition_point(|&x| x == time);
        if i as u128 * b.len() as u128 != j as u128 * a.len() as u128 {
            return false;
        }
    }
    i == a.len() && j == b.len()
}
