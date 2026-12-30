//! Opt-in JSON projection of one task snapshot. Select after aggregation so
//! slicing a collection cannot change the proof or the member population.

use std::collections::HashSet;
use std::num::NonZeroUsize;

use agent_run_tracker::store::TaskSummary;
use clap::{Args, ValueEnum};
use serde_json::{Value, json};

#[derive(Args)]
pub(super) struct Projection {
    #[arg(long, value_name = "FIELD,...", value_delimiter = ',', value_enum, action = clap::ArgAction::Set)]
    fields: Vec<Field>,
    #[arg(long)]
    limit: Option<NonZeroUsize>,
    #[arg(long)]
    offset: Option<usize>,
}

/// A closed vocabulary, independent of which fields happen to be present
/// in a particular report. Adding a report field never opts it into a query.
#[derive(Clone, Copy, PartialEq, Eq, Hash, ValueEnum)]
#[value(rename_all = "snake_case")]
enum Field {
    TaskId,
    TotalRuns,
    SharedRuns,
    CompleteRuns,
    FailedOrCancelledRuns,
    NoCommitRuns,
    InputTokens,
    ObservedInputTokens,
    OutputTokens,
    ObservedOutputTokens,
    TotalTokens,
    EstimatedCostUsd,
    ObservedEstimatedCostUsd,
    RequestCoverage,
    UncertainCoverage,
    MetricCoverage,
    #[value(name = "metric_coverage.total_tokens")]
    TokenCoverage,
    #[value(name = "member_work.tasks")]
    MemberTasks,
    #[value(name = "member_work.total_tokens")]
    MemberTokens,
    #[value(name = "member_work.gaps")]
    MemberGaps,
    #[value(name = "member_work.members")]
    Members,
    Runs,
    CoverageWarnings,
}

impl Projection {
    pub(super) fn requested(&self) -> bool {
        !self.fields.is_empty() || self.limit.is_some() || self.offset.is_some()
    }

    pub(super) fn valid(&self, json: bool, members: bool) -> bool {
        use Field::*;
        let selected: HashSet<_> = self.fields.iter().copied().collect();
        let collections = [Runs, CoverageWarnings, Members]
            .iter()
            .filter(|field| selected.contains(field))
            .count();
        json && !selected.is_empty()
            && selected.len() == self.fields.len()
            && !(selected.contains(&MetricCoverage) && selected.contains(&TokenCoverage))
            && (members || !selected.contains(&Members))
            && (self.limit.is_none() || collections == 1)
            && (self.offset.is_none() || self.limit.is_some())
    }

    // Serialize only selected values, without a round trip through text or
    // copying the omitted rows into a second representation of the report.
    pub(super) fn select(&self, task: &TaskSummary) -> Value {
        use Field::*;
        let mut out = json!({});
        let work = &task.member_work;
        for field in &self.fields {
            match field {
                TaskId => out["task_id"] = json!(task.task_id),
                TotalRuns => out["total_runs"] = json!(task.total_runs),
                SharedRuns => out["shared_runs"] = json!(task.shared_runs),
                CompleteRuns => out["complete_runs"] = json!(task.complete_runs),
                FailedOrCancelledRuns => {
                    out["failed_or_cancelled_runs"] = json!(task.failed_or_cancelled_runs)
                }
                NoCommitRuns => out["no_commit_runs"] = json!(task.no_commit_runs),
                InputTokens => out["input_tokens"] = json!(task.input_tokens),
                ObservedInputTokens => {
                    out["observed_input_tokens"] = json!(task.observed_input_tokens)
                }
                OutputTokens => out["output_tokens"] = json!(task.output_tokens),
                ObservedOutputTokens => {
                    out["observed_output_tokens"] = json!(task.observed_output_tokens)
                }
                TotalTokens => out["total_tokens"] = json!(task.total_tokens),
                EstimatedCostUsd => out["estimated_cost_usd"] = json!(task.estimated_cost_usd),
                ObservedEstimatedCostUsd => {
                    out["observed_estimated_cost_usd"] = json!(task.observed_estimated_cost_usd)
                }
                RequestCoverage => out["request_coverage"] = json!(task.request_coverage),
                UncertainCoverage => out["uncertain_coverage"] = json!(task.uncertain_coverage),
                MetricCoverage => out["metric_coverage"] = json!(task.metric_coverage),
                TokenCoverage => {
                    out["metric_coverage"]["total_tokens"] =
                        json!(task.metric_coverage.total_tokens)
                }
                MemberTasks => out["member_work"]["tasks"] = json!(work.tasks),
                MemberTokens => out["member_work"]["total_tokens"] = json!(work.total_tokens),
                MemberGaps => out["member_work"]["gaps"] = json!(work.gaps),
                Members => {
                    let rows = self.page(&mut out, "member_work.members", &work.members);
                    // Match the full report's skip_serializing_if on the
                    // original collection, even when this page is empty.
                    if !work.members.is_empty() {
                        out["member_work"]["members"] = json!(rows);
                    }
                }
                Runs => out["runs"] = json!(self.page(&mut out, "runs", &task.runs)),
                CoverageWarnings => {
                    out["coverage_warnings"] =
                        json!(self.page(&mut out, "coverage_warnings", &task.coverage_warnings))
                }
            }
        }
        out
    }

    fn page<'a, T>(&self, out: &mut Value, field: &str, rows: &'a [T]) -> &'a [T] {
        let Some(limit) = self.limit else {
            return rows;
        };
        let total = rows.len();
        let offset = self.offset.unwrap_or_default();
        let start = offset.min(total);
        let end = start.saturating_add(limit.get()).min(total);
        out["page"] = json!({
            "field": field,
            "total": total,
            "offset": offset,
            "returned": end - start,
            "next_offset": (end < total).then_some(end),
        });
        &rows[start..end]
    }
}
