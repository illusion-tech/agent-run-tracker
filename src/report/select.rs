//! Rank borrowed rows only. JSON retains the entire original result.

use agent_run_tracker::store::{RunListRow, TaskSummary};
use std::collections::{BTreeMap, BTreeSet};

pub(super) const DIAGNOSTICS: usize = 2;
pub(super) const MODELS: usize = 3;

pub(super) fn failed(row: &RunListRow) -> bool {
    matches!(
        row.status.as_deref(),
        Some("failed" | "cancelled" | "aborted")
    )
}

/// Pick distinct causes before filling spare slots. Within a priority tier
/// prefer rarer groups and break ties by stable source identifier.
pub(super) fn examples<'a, T, K: Ord, I: Ord>(
    rows: &'a [T],
    limit: usize,
    group: impl Fn(&'a T) -> (u8, K),
    id: impl Fn(&'a T) -> I,
) -> Vec<&'a T> {
    let mut groups = BTreeMap::new();
    for row in rows {
        groups.entry(group(row)).or_insert_with(Vec::new).push(row);
    }
    let mut ranked = Vec::new();
    for ((priority, _), mut members) in groups {
        members.sort_by_key(|r| id(r));
        let size = members.len();
        for (i, row) in members.into_iter().take(limit).enumerate() {
            ranked.push(((i, priority, size, id(row)), row));
        }
    }
    ranked.sort_by(|a, b| a.0.cmp(&b.0));
    ranked.into_iter().take(limit).map(|(_, r)| r).collect()
}

pub(super) fn runs(rows: &[RunListRow]) -> Vec<&RunListRow> {
    examples(
        rows,
        3,
        |r| {
            let priority = if failed(r) {
                0
            } else if r.completeness.as_deref() != Some("complete") {
                1
            } else {
                2
            };
            (priority, (&r.status, &r.completeness, &r.gap_reason))
        },
        |r| &r.run_id,
    )
}

pub(super) struct Warnings<'a> {
    pub shown: usize,
    pub independent: Vec<(&'a str, usize)>,
}

/// Count each warning on a visible row. For gaps absent from those rows,
/// show one example per reason, separately from other coverage warnings.
pub(super) fn warnings<'a>(task: &'a TaskSummary, shown: &[&RunListRow]) -> Warnings<'a> {
    let shown_ids: BTreeSet<_> = shown.iter().map(|r| &r.run_id).collect();
    let shown_reasons: BTreeSet<_> = shown
        .iter()
        .filter_map(|r| r.gap_reason.as_deref())
        .collect();
    let mut run_messages = BTreeMap::new();
    for row in &task.runs {
        if row.completeness.as_deref() != Some("complete")
            && let Some(reason) = &row.gap_reason
        {
            run_messages.insert(
                format!("run `{}`: {reason}", row.run_id),
                (shown_ids.contains(&row.run_id), reason.as_str()),
            );
        }
    }
    let mut on_rows = 0;
    let mut folded_gaps = BTreeMap::new();
    let mut groups = BTreeMap::new();
    for message in &task.coverage_warnings {
        if let Some((visible, reason)) = run_messages.remove(message) {
            if visible {
                on_rows += 1;
            } else if !shown_reasons.contains(reason) {
                let (example, count) = folded_gaps.entry(reason).or_insert((message.as_str(), 0));
                // For the same reason the messages differ only in Run ID.
                *example = (*example).min(message.as_str());
                *count += 1;
            }
            continue;
        }
        // Group known codes only. Never infer a run ID from localized prose.
        let key = match message.split_once(": ") {
            Some((
                code @ ("partial_subtree_coverage"
                | "coverage_bounds_conflict"
                | "coverage_choice_truncated"
                | "missing_initial_baseline"
                | "retired_source"),
                _,
            )) => code,
            _ => message.as_str(),
        };
        let entry = groups.entry(key).or_insert((message.as_str(), 0));
        entry.1 += 1;
    }
    Warnings {
        shown: on_rows + folded_gaps.len() + groups.len(),
        independent: folded_gaps
            .into_values()
            .chain(groups.into_values())
            .collect(),
    }
}
