//! All selected groups, with one Task denominator and no inferred repair cost.
use super::{Text, WARN, field};
use agent_run_tracker::{
    pricing::{CostEvidence, ReportedCostBasis},
    store::{
        RecordKind,
        breakdown::{Breakdown, Distribution, Evidence, Group, Timing},
    },
};
use unicode_width::UnicodeWidthStr;

fn record_kind(kind: RecordKind) -> &'static str {
    match kind {
        RecordKind::Request => "request",
        RecordKind::Snapshot => "snapshot",
        RecordKind::Summary => "summary",
        RecordKind::Turn => "turn",
    }
}

fn group_label(group: &Group, ui: &Text) -> String {
    let key = ui.data_field(group.key.as_deref(), "unknown");
    match &group.evidence {
        Evidence::Runs { .. } | Evidence::Members { .. } => key,
        Evidence::Model { effort, kind, .. } => {
            let effort = field(effort.as_deref().unwrap_or("unspecified"));
            format!("{key} [{effort}] {}", record_kind(*kind))
        }
    }
}

impl Text {
    pub(crate) fn breakdown(mut self, b: &Breakdown) -> String {
        let tokens = self.amount("tokens", b.amount.tokens, b.amount.observed_tokens);
        if self.pretty {
            self.title("BREAKDOWN", &b.task_id);
            self.row("Tokens", tokens);
            self.render_cost("Estimate", "Estimated cost", "", &b.cost, true);
            self.row(
                "Runs",
                msg!(
                    self.lang,
                    "runs-state",
                    total = b.runs,
                    shared = b.shared_runs,
                    unlinked = b.no_commit_runs,
                    failed = b.failed_or_cancelled_runs
                ),
            );
        } else {
            self.row("Breakdown", format!("task_id={} {tokens}", b.task_id));
            self.render_cost("Estimate", "Estimated cost", "", &b.cost, true);
            self.row(
                "Runs",
                format!(
                    "runs={} shared_runs={} no_commit_runs={} failed_or_cancelled_runs={}",
                    b.runs, b.shared_runs, b.no_commit_runs, b.failed_or_cancelled_runs
                ),
            );
        }
        self.member_work(&b.member_work);
        self.timeline(&b.timing, b.runs);
        self.metric_summary(&b.metric_coverage, None);
        self.hosted_evidence(&b.request_coverage, &b.model_evidence);
        for name in [
            "role",
            "harness",
            "model",
            "reported_model",
            "status",
            "runtime",
            "agent",
        ] {
            if let Some(d) = b.by.get(name) {
                self.distribution(name, d, b.amount.tokens);
            }
        }
        if self.pretty {
            self.lines.push(String::new());
        }
        self.rework(&b.pr_rework.rounds);
        if let Some(totals) = &b.linked {
            self.linked_rows(totals);
        } else if self.pretty {
            self.row("Rework / retry", self.lang.text("no-rework"));
        } else {
            self.row(
                "Costs",
                format!(
                    "rework_tokens={} rework_wall_ms={} retry_tokens={} retry_wall_ms={} rework_retry_evidence={}",
                    self.optional(b.pr_rework.rework_tokens),
                    self.optional(b.pr_rework.rework_wall_ms),
                    self.optional(b.retry_tokens),
                    self.optional(b.retry_wall_ms),
                    b.rework_retry_evidence
                ),
            );
        }
        if !b.warnings.is_empty() {
            let reasons = b
                .warnings
                .iter()
                .map(|v| field(v))
                .collect::<Vec<_>>()
                .join(",");
            if self.pretty {
                self.row("Warnings", self.paint(WARN, reasons));
            } else {
                self.row("Warnings", format!("reasons={reasons}"));
            }
        }
        self.finish()
    }

    pub(super) fn amount(&self, name: &str, exact: Option<u64>, lower: Option<u64>) -> String {
        if self.pretty {
            match (exact, lower) {
                (Some(n), _) => self.number(n),
                (None, Some(n)) => format!("≥{}", self.number(n)),
                _ => self.unknown(),
            }
        } else {
            let mut s = format!("{name}={}", self.optional(exact));
            if let Some(n) = lower {
                s.push_str(&format!(" observed_{name}={n}"));
            }
            s
        }
    }

    fn timeline(&mut self, t: &Timing, runs: usize) {
        let wall = self.optional(t.reported_wall_ms);
        let records = t.wall_records;
        let clock = t.clock;
        if self.pretty {
            self.row(
                "Reported wall",
                msg!(
                    self.lang,
                    "wall-clock",
                    wall = wall,
                    records = records,
                    runs = runs,
                    clock = clock
                ),
            );
        } else {
            self.row(
                "Timing",
                format!("reported_wall_ms={wall} wall_records={records} clock={clock}"),
            );
        }
        if let Some(reason) = t.unavailable_reason {
            if self.pretty {
                self.row(
                    "Timeline",
                    self.paint(WARN, msg!(self.lang, "no-timeline", reason = reason)),
                );
            } else {
                self.row("Timeline", format!("unavailable_reason={reason}"));
            }
        } else {
            let union = self.optional(t.union_ms);
            let span = self.optional(t.span_ms);
            let parallel = self.optional(t.parallel_ms);
            let extra = self.optional(t.overlap_extra_ms);
            let gap = self.optional(t.gap_ms);
            if self.pretty {
                self.row(
                    "Timeline (ms)",
                    msg!(
                        self.lang,
                        "wall-union",
                        union = union,
                        span = span,
                        gap = gap
                    ),
                );
                self.row(
                    "Overlap (ms)",
                    msg!(
                        self.lang,
                        "wall-parallel",
                        parallel = parallel,
                        extra = extra
                    ),
                );
            } else {
                self.row(
                    "Timeline",
                    format!(
                        "union_ms={union} span_ms={span} parallel_ms={parallel} overlap_extra_ms={extra} gap_ms={gap}"
                    ),
                );
            }
        }
        for c in &t.conflicts {
            self.row(
                "Conflict",
                if self.pretty {
                    msg!(
                        self.lang,
                        "conflict-time",
                        id = c.run_id,
                        reported = c.reported_ms,
                        interval = c.interval_ms
                    )
                } else {
                    format!(
                        "run_id={} reported_ms={} interval_ms={}",
                        c.run_id, c.reported_ms, c.interval_ms
                    )
                },
            );
        }
    }

    fn distribution(&mut self, name: &str, d: &Distribution, total: Option<u64>) {
        let a = self.amount(
            "attributed_tokens",
            d.attributed_tokens,
            d.observed_attributed_tokens,
        );
        let u = self.amount(
            "unattributed_tokens",
            d.unattributed_tokens,
            d.observed_unattributed_tokens,
        );
        let width = if self.pretty {
            d.groups
                .iter()
                .map(|g| group_label(g, self).width())
                .max()
                .unwrap_or(0)
                .max(16)
        } else {
            0
        };
        if self.pretty {
            let note = d.reason.map(|r| format!("  ·  {r}")).unwrap_or_default();
            self.section(
                name,
                msg!(self.lang, "attributed", a = a, u = u, note = note),
            );
            if let Some(c) = &d.attributed_cost {
                self.render_cost("Attributed cost", "Attributed cost", "  ", c, false);
            }
            if let Some(c) = &d.unattributed_cost {
                self.render_cost("Unattributed cost", "Unattributed cost", "  ", c, false);
            }
            if !d.groups.is_empty() {
                let (unit, wall) =
                    if matches!(name, "model" | "reported_model" | "runtime" | "agent") {
                        ("Records", "")
                    } else {
                        ("Runs", "Wall ms")
                    };
                let pad = |s: &str, w| super::padded(&self.label(s), w, true);
                self.lines.push(
                    format!(
                        "  {} {} {} {} {} {}",
                        super::padded(&self.label("Group"), width, false),
                        pad(unit, 7),
                        pad("Tokens", 12),
                        pad("of task", 9),
                        pad("Cost", 12),
                        pad(wall, 12)
                    )
                    .trim_end()
                    .to_owned(),
                );
            }
        } else {
            let note = d.reason.map(|r| format!(" reason={r}")).unwrap_or_default();
            self.row("By", format!("by={name} {a} {u}{note}"));
            if let Some(c) = &d.attributed_cost {
                self.render_cost("Attributed cost", "Attributed cost", "", c, false);
            }
            if let Some(c) = &d.unattributed_cost {
                self.render_cost("Unattributed cost", "Unattributed cost", "", c, false);
            }
        }
        for g in &d.groups {
            let key = self.data_field(g.key.as_deref(), "unknown");
            let value = self.amount("tokens", g.amount.tokens, g.amount.observed_tokens);
            let (count, wall) = match &g.evidence {
                Evidence::Members { records } => {
                    if !self.pretty {
                        self.row("Group", format!("{name}={key} records={records} {value}"));
                        self.render_cost("Estimate", "Estimated cost", "  ", &g.cost, false);
                        continue;
                    }
                    (*records, String::new())
                }
                Evidence::Runs {
                    runs,
                    reported_wall_ms,
                    wall_records,
                } => {
                    let ms = self.optional(*reported_wall_ms);
                    if !self.pretty {
                        let cost_suffix = g.cost.cost_basis.map_or_else(String::new, |basis| {
                            format!(
                                " cost_basis={} total_usd={} observed_usd={}",
                                basis.as_str(),
                                self.usd_optional(g.cost.estimated_cost_usd),
                                self.usd_optional(g.cost.observed_estimated_cost_usd),
                            )
                        });
                        self.row(
                            "Group",
                            format!(
                                "{name}={key} runs={runs} {value} reported_wall_ms={ms} wall_records={wall_records}{cost_suffix}"
                            ),
                        );
                        if g.cost.cost_basis == Some(ReportedCostBasis::Mixed) {
                            self.render_group_mixed_cost(name, &key, &g.cost);
                        }
                        continue;
                    }
                    let wall = if runs == wall_records {
                        ms
                    } else {
                        format!("{ms} ({wall_records}/{runs})")
                    };
                    (*runs, wall)
                }
                Evidence::Model {
                    effort,
                    kind,
                    records,
                } => {
                    if !self.pretty {
                        let effort = field(effort.as_deref().unwrap_or("unspecified"));
                        let kind = record_kind(*kind);
                        let cost_suffix = g.cost.cost_basis.map_or_else(String::new, |basis| {
                            format!(
                                " cost_basis={} total_usd={} observed_usd={}",
                                basis.as_str(),
                                self.usd_optional(g.cost.estimated_cost_usd),
                                self.usd_optional(g.cost.observed_estimated_cost_usd),
                            )
                        });
                        self.row(
                            "Group",
                            format!(
                                "model={key} effort={effort} kind={kind} records={records} {value}{cost_suffix}"
                            ),
                        );
                        if g.cost.cost_basis == Some(ReportedCostBasis::Mixed) {
                            self.render_group_mixed_cost("model", &key, &g.cost);
                        }
                        continue;
                    }
                    (*records, String::new())
                }
            };
            let label = group_label(g, self);
            let share = match (g.amount.tokens, total) {
                (Some(n), Some(t)) if t > 0 => format!("{:.1}%", 100.0 * n as f64 / t as f64),
                _ => "—".into(),
            };
            let cost_cell = self.pretty_cost_cell(&g.cost);
            self.lines.push(
                format!(
                    "  {} {count:>7} {} {share:>9} {} {}",
                    super::padded(&label, width, false),
                    super::padded(&value, 12, true),
                    super::padded(&cost_cell, 12, true),
                    super::padded(&wall, 12, true)
                )
                .trim_end()
                .to_owned(),
            );
            if g.cost.cost_basis == Some(ReportedCostBasis::Mixed) {
                self.render_group_mixed_cost(name, &key, &g.cost);
            }
        }
    }

    fn pretty_cost_cell(&self, c: &CostEvidence) -> String {
        match c.cost_basis {
            Some(ReportedCostBasis::Mixed) => "mixed".to_owned(),
            Some(_) => match (c.estimated_cost_usd, c.observed_estimated_cost_usd) {
                (Some(exact), _) => self.format_usd(exact),
                (None, Some(obs)) => format!("≥{}", self.format_usd(obs)),
                _ => "—".to_owned(),
            },
            None => "—".to_owned(),
        }
    }

    fn render_group_mixed_cost(&mut self, dim: &str, key: &str, c: &CostEvidence) {
        for (basis, bc) in &c.cost_by_basis {
            let exact = self.usd_optional(bc.estimated_cost_usd);
            let observed = self.usd_optional(bc.observed_estimated_cost_usd);
            if self.pretty {
                self.lines.push(format!(
                    "    {}  ·  {}",
                    basis.as_str(),
                    msg!(
                        self.lang,
                        "cost-estimate",
                        exact = exact,
                        observed = observed
                    )
                ));
            } else {
                self.row(
                    "Group cost",
                    format!(
                        "{dim}={key} basis={} total_usd={exact} observed_usd={observed}",
                        basis.as_str()
                    ),
                );
            }
        }
    }
}
