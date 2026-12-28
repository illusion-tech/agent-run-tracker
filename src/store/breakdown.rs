//! Work-item distributions. Each view partitions the same token population.
//! The model view counts records, never Runs or milliseconds.

mod groups;
pub(super) mod timing;

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::{PrReworkSummary, RecordKind, RunFilter, TelemetryDb, TokenEvidence};
use crate::pricing::CostEvidence;
use crate::usage::Bounds;
pub use timing::{Timing, WallConflict};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum By {
    Role,
    Harness,
    Runtime,
    Agent,
    ReportedModel,
    Model,
    Status,
    All,
}

#[derive(Debug, Serialize)]
pub struct Breakdown {
    pub metric_coverage: super::metrics::Coverage,
    pub member_work: super::members::Report,
    #[serde(skip_serializing_if = "super::evidence::ModelEvidence::is_empty")]
    pub model_evidence: super::evidence::ModelEvidence,
    pub task_id: String,
    pub request_coverage: crate::request_coverage::RequestCounts,
    pub runs: usize,
    pub shared_runs: usize,
    pub no_commit_runs: usize,
    pub failed_or_cancelled_runs: usize,
    #[serde(flatten)]
    pub amount: Amount,
    #[serde(flatten)]
    pub cost: CostEvidence,
    pub timing: Timing,
    pub by: BTreeMap<&'static str, Distribution>,
    pub pr_rework: Rework,
    pub retry_tokens: Option<u64>,
    pub retry_wall_ms: Option<u64>,
    pub rework_retry_evidence: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub linked: Option<super::links::Totals>,
    pub warnings: BTreeSet<String>,
}

#[derive(Debug, Serialize)]
pub struct Rework {
    #[serde(flatten)]
    pub rounds: PrReworkSummary,
    pub rework_tokens: Option<u64>,
    pub rework_wall_ms: Option<u64>,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Amount {
    pub tokens: Option<u64>,
    /// A proven lower bound, only when the exact total is unknown.
    pub observed_tokens: Option<u64>,
}

impl Amount {
    pub(super) fn from_bounds(bounds: Bounds) -> Self {
        let evidence = TokenEvidence::new(bounds, false);
        let tokens = evidence.exact.total_tokens;
        Self {
            tokens,
            observed_tokens: if tokens.is_none() {
                evidence.observed.and_then(|counts| counts.total_tokens)
            } else {
                None
            },
        }
    }
}

#[derive(Debug, Serialize)]
pub struct Distribution {
    pub attributed_tokens: Option<u64>,
    pub unattributed_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_attributed_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_unattributed_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributed_cost: Option<CostEvidence>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unattributed_cost: Option<CostEvidence>,
    pub reason: Option<&'static str>,
    pub groups: Vec<Group>,
}

#[derive(Debug, Serialize)]
pub struct Group {
    pub key: Option<String>,
    #[serde(flatten)]
    pub evidence: Evidence,
    #[serde(flatten)]
    pub amount: Amount,
    #[serde(flatten)]
    pub cost: CostEvidence,
}

#[derive(Debug, Serialize)]
#[serde(untagged)]
pub enum Evidence {
    Members {
        records: usize,
    },
    Runs {
        runs: usize,
        reported_wall_ms: Option<u64>,
        wall_records: usize,
    },
    Model {
        effort: Option<String>,
        kind: RecordKind,
        records: usize,
    },
}

impl TelemetryDb {
    /// Read only linked Runs and their projected evidence. The caller, never
    /// a match on source or Harness, establishes cross-Run clock comparability.
    pub fn task_breakdown(
        &self,
        task_id: &str,
        by: By,
        same_clock: bool,
    ) -> Result<Breakdown, String> {
        crate::work_item::parse_work_item(task_id).map_err(|_| "无效的工作项 ID")?;
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|err| err.to_string())?;
        let runs = self.run_rows(Some(task_id), None, RunFilter::default())?;
        let rounds = self.pr_rework_summary(Some(task_id))?;
        let mut timeline = timing::Timeline::default();
        let mut warnings = BTreeSet::new();
        let (mut shared, mut no_commit, mut failed) = (0, 0, 0);
        for info in &runs {
            let r = &info.row;
            shared += usize::from(r.shared);
            no_commit += usize::from(r.commit_count == 0);
            failed += usize::from(matches!(
                r.status.as_deref(),
                Some("failed" | "cancelled" | "aborted")
            ));
            timeline.record(
                &r.run_id,
                info.started_at_ms,
                info.ended_at_ms,
                r.wall_time_ms,
            );
            if let Some(gaps) = &r.gap_reason {
                warnings.extend(gaps.split(',').filter(|g| !g.is_empty()).map(str::to_owned));
            }
        }
        let mut observations = groups::Observations::default();
        let mut model_evidence = super::evidence::ModelEvidence::default();
        let projection = self.task_coverage(&runs, |run, record| {
            model_evidence.observe(record);
            if record.missing_baseline {
                warnings.insert("missing_initial_baseline".to_owned());
            }
            observations.observe(by, run, record)
        })?;
        let metric_coverage = projection.metrics();
        let coverage = projection.proof;
        let linked = self
            .link_totals(task_id, same_clock)
            .map_err(str::to_owned)?;
        let member_work =
            self.member_work(&[task_id.to_owned()], by == By::Agent, RunFilter::default())?;
        tx.commit().map_err(|err| err.to_string())?;
        for message in coverage.warnings.iter().chain(&coverage.cost_warnings) {
            if let Some((code, _)) = message.split_once(':') {
                warnings.insert(code.to_owned());
            }
        }
        let amount = Amount::from_bounds(coverage.totals);
        let registry = agent_run_registry::pricelist().ok();
        let cost = coverage
            .cost
            .as_ref()
            .map(|c| c.to_evidence(registry))
            .unwrap_or_default();
        let timing = timeline.finish(same_clock);
        if let Some(reason) = timing.unavailable_reason
            && !matches!(reason, "no_runs" | "clock_unverified")
        {
            warnings.insert(reason.to_owned());
        }
        Ok(Breakdown {
            member_work,
            task_id: task_id.to_owned(),
            model_evidence,
            metric_coverage,
            request_coverage: projection.requests,
            runs: runs.len(),
            shared_runs: shared,
            no_commit_runs: no_commit,
            failed_or_cancelled_runs: failed,
            amount,
            cost,
            timing,
            by: observations.finish(
                by,
                &runs,
                amount.tokens,
                coverage.cost.as_ref(),
                warnings.contains("partial_subtree_coverage"),
                registry,
            ),
            // PR rounds alone identify neither the repair Runs nor which
            // part of their usage relates to a repair or retry.
            pr_rework: Rework {
                rounds,
                rework_tokens: None,
                rework_wall_ms: None,
            },
            retry_tokens: None,
            retry_wall_ms: None,
            rework_retry_evidence: linked
                .as_ref()
                .map_or("no_links_in_run_details", super::links::Totals::state),
            linked,
            warnings,
        })
    }
}
