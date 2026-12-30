//! Whether a Run holds usage at all, and its coverage as projected now.
//!
//! A declared completeness says nothing about measurement. A Run without a
//! usage record is unmeasured unless the summary of an ancestor covers it,
//! by the same rule that adds `unmeasured_run` to a report's totals
//! ([`crate::coverage::cover`]).
use std::collections::BTreeSet;

use rusqlite::{OptionalExtension, params};
use serde::Serialize;

use super::{RunFilter, RunListRow, TelemetryDb, metrics};
use crate::coverage::RunUsage;

/// The usage evidence of a Run. A measured zero is `measured`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Measurement {
    /// The Run holds at least one usage record.
    Measured,
    /// The Run holds none, and the subtree summary of this ancestor states
    /// the usage of its tree.
    CoveredByAncestor { run_id: String },
    /// Nothing states the usage. This is never a zero.
    Unmeasured,
}

/// One Run on its own, outside any report of a work item.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunState {
    #[serde(flatten)]
    pub run: RunListRow,
    pub parent_run_id: Option<String>,
    pub measurement: Measurement,
    pub metric_coverage: metrics::Coverage,
}

impl TelemetryDb {
    /// The current state of one Run, `None` when the dataset does not hold it.
    ///
    /// # Errors
    /// Returns a failed query.
    pub fn run_state(&self, run_id: &str) -> Result<Option<RunState>, String> {
        let filter = RunFilter {
            run_id: Some(run_id),
            ..RunFilter::default()
        };
        let Some(info) = self.run_rows(None, None, filter)?.pop() else {
            return Ok(None);
        };
        let metric_coverage = self
            .task_coverage(std::slice::from_ref(&info), |_, _| Ok(()))?
            .metrics();
        Ok(Some(RunState {
            measurement: self.measurement(run_id, &info.row.task_ids)?,
            metric_coverage,
            parent_run_id: info.parent_run_id,
            run: info.row,
        }))
    }

    /// An ancestor covers the Run in the report of a work item only when
    /// every Run between them, and the ancestor itself, links that work item.
    /// The Run is covered when this holds for each of `tasks`.
    pub(super) fn measurement(
        &self,
        run_id: &str,
        tasks: &[String],
    ) -> Result<Measurement, String> {
        if self.usage_of(run_id)?.has_usage() {
            return Ok(Measurement::Measured);
        }
        let mut found = None;
        for task in tasks {
            match self.covering_ancestor(run_id, task)? {
                Some(ancestor) => {
                    found.get_or_insert(ancestor);
                }
                None => return Ok(Measurement::Unmeasured),
            }
        }
        Ok(found.map_or(Measurement::Unmeasured, |run_id| {
            Measurement::CoveredByAncestor { run_id }
        }))
    }

    fn usage_of(&self, run_id: &str) -> Result<RunUsage, String> {
        let mut usage = RunUsage::default();
        for record in self.measurements(run_id)? {
            usage.push(record.row);
        }
        Ok(usage)
    }

    fn covering_ancestor(&self, run_id: &str, task: &str) -> Result<Option<String>, String> {
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT p.run_id FROM runs r JOIN runs p ON p.run_id = r.parent_run_id
                 JOIN run_tasks t ON t.run_id = p.run_id AND t.task_id = ?2
                 WHERE r.run_id = ?1",
            )
            .map_err(|err| format!("查询父级 Run 失败: {err}"))?;
        // Malformed parent links can form a cycle.
        let mut seen = BTreeSet::from([run_id.to_owned()]);
        let mut current = run_id.to_owned();
        loop {
            let parent: Option<String> = stmt
                .query_row(params![current, task], |row| row.get(0))
                .optional()
                .map_err(|err| format!("读取父级 Run 失败: {err}"))?;
            let Some(parent) = parent.filter(|id| seen.insert(id.clone())) else {
                return Ok(None);
            };
            if self.usage_of(&parent)?.covers_tree() {
                return Ok(Some(parent));
            }
            current = parent;
        }
    }
}
