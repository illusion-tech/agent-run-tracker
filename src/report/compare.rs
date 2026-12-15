//! One line per plan in both formats. Never merge quality, time and usage
//! into a score, or substitute a Run duration for a delivery clock.
use super::{Text, WARN, field};
use agent_run_tracker::store::{
    breakdown::Amount,
    compare::{Comparison, Rate, Row, Slice},
};

impl Text {
    pub(crate) fn compare(mut self, c: &Comparison) -> String {
        let s = &c.scope;
        if self.pretty {
            self.title(
                "COMPARE",
                format!(
                    "{}  ·  {} / {}  ·  {}",
                    s.study, s.task_family, s.difficulty, s.snapshot
                ),
            );
            self.row(
                "Window",
                format!(
                    "[{}, {})  ·  cutoff {} ms",
                    s.start_ms, s.end_exclusive_ms, s.cutoff_ms
                ),
            );
        } else {
            self.row("Compare",format!("study={} family={} difficulty={} snapshot={} start_ms={} end_exclusive_ms={} cutoff_ms={}",
                s.study,s.task_family,s.difficulty,s.snapshot,s.start_ms,s.end_exclusive_ms,s.cutoff_ms));
        }
        if !c.warnings.is_empty() {
            self.row(
                "Limits",
                self.paint(
                    WARN,
                    c.warnings.iter().copied().collect::<Vec<_>>().join(","),
                ),
            );
        }
        let rows = c
            .groups
            .iter()
            .map(|g| (g.plan.id.as_str(), &g.row))
            .chain([("all", &c.all)]);
        if self.pretty {
            self.compare_table(rows.clone());
            self.section(
                "Evidence",
                "direct token slices can overlap  ·  first = passed / known independent decisions",
            );
        }
        for (id, r) in rows {
            let pr = &r.pr_rework;
            let known = pr.zero_round_prs + pr.reworked_prs;
            let timed = if r.warnings.contains("acceptance_rule_mismatch") {
                "incomparable".to_owned()
            } else {
                format!("{}/{}", r.delivery_ms.len(), r.accepted)
            };
            let failed = self.slice(&r.failed_or_cancelled);
            let abandoned = self.slice(&r.abandoned_only);
            let review = self.slice(&r.no_commit_reviews);
            if self.pretty {
                self.row(
                    id,
                    format!(
                        "{} abandoned · {} open · {} unknown · {} not submitted · {} first unknown",
                        r.abandoned, r.open, r.unknown, r.not_submitted, r.first_unknown
                    ),
                );
                self.row("", format!(
                    "{timed} timed · {}/{} tasks with Runs · {}/{} Runs included · {known}/{} PRs with rounds",
                    r.with_runs, r.items, r.included.runs, r.linked_runs, known + pr.unknown_prs
                ));
                self.row("", format!(
                    "failed/cancelled {failed} · abandoned only {abandoned} · no-commit reviews {review}"
                ));
            } else {
                self.row("Group", format!(
                    "id={id} accepted={}/{} tokens={} per_accepted={} first_pass_known={} delivery_p50_ms={} p90_ms={} pr_rounds={} known_prs={known} unknown_prs={}",
                    r.accepted, r.items, self.compare_tokens(r.included.amount), self.rate(r.per_accepted.as_ref()),
                    first(r), self.optional(r.p50_ms), self.optional(r.p90_ms), self.optional(pr.observed_rounds), pr.unknown_prs
                ));
                self.row("Evidence", format!(
                    "id={id} abandoned={} open={} unknown={} not_submitted={} first_unknown={} timed={timed} with_runs={} included_runs={} linked_runs={} failed_or_cancelled={failed} abandoned_only={abandoned} no_commit_reviews={review}",
                    r.abandoned, r.open, r.unknown, r.not_submitted, r.first_unknown, r.with_runs, r.included.runs, r.linked_runs
                ));
            }
            if !r.warnings.is_empty() {
                self.row(
                    "Gaps",
                    self.paint(
                        WARN,
                        format!(
                            "id={id} {}",
                            r.warnings.iter().copied().collect::<Vec<_>>().join(",")
                        ),
                    ),
                );
            }
        }
        for (key, pool) in [("cross_group", &c.cross_group), ("outside", &c.outside)] {
            if pool.runs > 0 {
                self.row(
                    "Unallocated",
                    format!(
                        "pool={key} runs={} tokens={} included_in_all={}",
                        pool.runs,
                        self.compare_tokens(pool.amount),
                        key == "cross_group"
                    ),
                );
            }
        }
        if self.pretty {
            self.row(
                "Repair / retry",
                if c.rework_retry_evidence == "task_links_not_aggregated" {
                    "tokens unknown  ·  check link status with art report links <TASK_ID>"
                } else {
                    "tokens unknown  ·  no repair or retry links in Run details"
                },
            );
        } else {
            self.row(
                "Costs",
                format!(
                    "repair_tokens={} retry_tokens={} rework_retry_evidence={}",
                    self.optional(c.repair_tokens),
                    self.optional(c.retry_tokens),
                    c.rework_retry_evidence
                ),
            );
            self.row("Slices", "direct_tokens=overlapping_subsets");
        }
        self.row("Unknown", c.unavailable.join(","));
        self.omitted = true;
        self.finish()
    }

    fn compare_table<'a>(&mut self, rows: impl Iterator<Item = (&'a str, &'a Row)>) {
        let mut table = vec![
            [
                "Plan",
                "Pass/All",
                "Tokens",
                "Per pass",
                "First",
                "Delivery P50",
                "P90",
                "PR rounds",
            ]
            .map(str::to_owned),
        ];
        for (id, r) in rows {
            table.push([
                field(id),
                format!("{}/{}", r.accepted, r.items),
                self.compare_tokens(r.included.amount),
                self.rate(r.per_accepted.as_ref()),
                first(r),
                duration(r.p50_ms),
                duration(r.p90_ms),
                r.pr_rework
                    .observed_rounds
                    .map_or_else(|| "unknown".to_owned(), |n| self.number(n)),
            ]);
        }
        let mut widths = [0; 8];
        for cells in &table {
            for (w, s) in widths.iter_mut().zip(cells) {
                *w = (*w).max(s.chars().count());
            }
        }
        self.lines.push(String::new());
        for (i, cells) in table.iter().enumerate() {
            let mut line = format!("{:<width$}", cells[0], width = widths[0]);
            for (v, w) in cells[1..].iter().zip(&widths[1..]) {
                line.push_str(&format!("  {v:>w$}"));
            }
            self.lines.push(if i == 0 {
                self.paint(super::BLUE, line)
            } else {
                line
            });
        }
    }

    fn compare_tokens(&self, amount: Amount) -> String {
        match (amount.tokens, amount.observed_tokens) {
            (Some(n), _) => self.number(n),
            (None, Some(n)) => format!("≥{}", self.number(n)),
            _ => "unknown".to_owned(),
        }
    }

    fn slice(&self, s: &Slice) -> String {
        if s.runs == 0 {
            "none".into()
        } else {
            self.compare_tokens(s.amount)
        }
    }

    fn rate(&self, rate: Option<&Rate>) -> String {
        let Some(r) = rate else {
            return "unknown".into();
        };
        // Keep non-integral rates as fractions, including for lower bounds.
        let mut value = if r.lower_bound {
            "≥".to_owned()
        } else {
            String::new()
        };
        let n = r.denominator as u64;
        if r.numerator.is_multiple_of(n) {
            value.push_str(&self.number(r.numerator / n));
        } else {
            value.push_str(&format!("{}/{}", self.number(r.numerator), n));
        }
        value
    }
}

fn first(row: &Row) -> String {
    if row.first_known == 0 || row.warnings.contains("acceptance_rule_mismatch") {
        "unknown".into()
    } else {
        format!("{}/{}", row.first_passed, row.first_known)
    }
}

fn duration(ms: Option<u64>) -> String {
    match ms {
        None => "unknown".into(),
        Some(0) => "0ms".into(),
        Some(n) if n.is_multiple_of(60_000) => format!("{}m", n / 60_000),
        Some(n) if n.is_multiple_of(1_000) => format!("{}s", n / 1_000),
        Some(n) => format!("{n}ms"),
    }
}
