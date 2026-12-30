//! Opt-in JSON projection of one task snapshot. Select after aggregation so
//! slicing a collection cannot change the proof or the member population.

use std::collections::HashSet;
use std::num::NonZeroUsize;

use crate::describe::Relations;
use agent_run_tracker::store::TaskSummary;
use clap::error::ErrorKind;
use clap::{Args, ValueEnum};
use serde_json::{Value, json};

#[derive(Args)]
pub(super) struct Projection {
    #[arg(long, value_name = "FIELD,...", value_delimiter = ',', value_enum, action = clap::ArgAction::Set,
        conflicts_with_all = ["pretty", "compact"])]
    fields: Vec<Field>,
    #[arg(long, needs = &["fields"])]
    limit: Option<NonZeroUsize>,
    #[arg(long, needs = &["limit"])]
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

const COLLECTIONS: [Field; 3] = [Field::Runs, Field::CoverageWarnings, Field::Members];
const OVERLAP: [Field; 2] = [Field::MetricCoverage, Field::TokenCoverage];

/// Use the same clap names and selection sets as the parser and projection.
pub(super) fn constraints() -> Value {
    let name = |field: Field| field.to_possible_value().unwrap().get_name().to_owned();
    json!([
        {"if_present":"fields","requires_explicit":["json"],
         "unique_values":"fields","exclusive_values":{"fields":OVERLAP.map(name)}},
        {"if_contains":{"fields":name(Field::Members)},"requires_explicit":["members"]},
        {"if_present":"limit","requires_exactly_one":{"fields":COLLECTIONS.map(name)}}
    ])
}

impl Projection {
    pub(super) fn requested(&self) -> bool {
        !self.fields.is_empty() || self.limit.is_some() || self.offset.is_some()
    }

    pub(super) fn check(&self, json: bool, members: bool) -> Result<(), ErrorKind> {
        use Field::*;
        let selected: HashSet<_> = self.fields.iter().copied().collect();
        let collections = COLLECTIONS
            .iter()
            .filter(|field| selected.contains(field))
            .count();
        if !json || (!members && selected.contains(&Members)) {
            return Err(ErrorKind::MissingRequiredArgument);
        }
        if selected.len() != self.fields.len() {
            return Err(ErrorKind::InvalidValue);
        }
        if OVERLAP.iter().all(|field| selected.contains(field))
            || (self.limit.is_some() && collections != 1)
        {
            return Err(ErrorKind::ArgumentConflict);
        }
        Ok(())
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
