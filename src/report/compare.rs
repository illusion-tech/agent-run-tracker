//! One line per plan in both formats. Never merge quality, time and usage
//! into a score, or substitute a Run duration for a delivery clock.
use super::{Text, WARN, field};
use agent_run_tracker::{
    pricing::{CostEvidence, ReportedCostBasis},
    store::{
        breakdown::Amount,
        compare::{Comparison, CostRate, Rate, Row, Slice},
    },
};
use unicode_width::UnicodeWidthStr;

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
                msg!(
                    self.lang,
                    "window",
                    start = s.start_ms,
                    end = s.end_exclusive_ms,
                    cutoff = s.cutoff_ms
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
        for m in &c.pricelist_mismatches {
            let entries = m
                .group_entries
                .iter()
                .map(|(group, keys)| {
                    let formatted = keys
                        .iter()
                        .map(|k| format!("{}({})", k.effective_date, k.tier))
                        .collect::<Vec<_>>()
                        .join(",");
                    format!("{}={formatted}", field(group))
                })
                .collect::<Vec<_>>()
                .join(if self.pretty { "  ·  " } else { " " });
            let detail = format!("model={} {entries}", field(&m.canonical_model));
            if self.pretty {
                self.row("Pricelist mismatch", self.paint(WARN, detail));
            } else {
                self.row("Pricelist mismatch", detail);
            }
        }
        let rows = c
            .groups
            .iter()
            .map(|g| (g.plan.id.as_str(), &g.row))
            .chain([("all", &c.all)]);
        if self.pretty {
            self.compare_table(rows.clone());
            self.section("Evidence", self.lang.text("compare-evidence"));
        }
        for (id, r) in rows {
            let cost = r.analysis_cost();
            if r.warnings.contains("member_scope") {
                self.member_work(&r.member_work);
            }
            let pr = &r.pr_rework;
            let known = pr.zero_round_prs + pr.reworked_prs;
            let timed = if r.warnings.contains("acceptance_rule_mismatch") {
                if self.pretty {
                    self.lang.text("incomparable")
                } else {
                    "incomparable".to_owned()
                }
            } else {
                self.population_ratio(r.delivery_ms.len(), r.accepted)
            };
            let failed = self.slice(&r.failed_or_cancelled);
            let abandoned = self.slice(&r.abandoned_only);
            let review = self.slice(&r.no_commit_reviews);
            if self.pretty {
                self.raw_row(
                    id,
                    msg!(
                        self.lang,
                        "compare-state",
                        abandoned = r.abandoned,
                        open = r.open,
                        unknown = r.unknown,
                        unsubmitted = r.not_submitted,
                        first = r.first_unknown
                    ),
                );
                if cost.has_amounts() || !cost.pricing_gaps.is_empty() {
                    self.render_cost("Estimate", "Estimated cost", "", cost, id == "all");
                    if let Some(cr) = &r.per_accepted_cost {
                        self.row("Per accepted cost", self.cost_rate(Some(cr)));
                    }
                }
                self.row(
                    "",
                    msg!(
                        self.lang,
                        "compare-items",
                        timed = timed,
                        with = self.population_ratio(r.with_runs, r.items),
                        included = self.population_ratio(r.included.runs, r.linked_runs),
                        known = self.population_ratio(known, known + pr.unknown_prs)
                    ),
                );
                self.row(
                    "",
                    msg!(
                        self.lang,
                        "compare-failed",
                        failed = failed,
                        abandoned = abandoned,
                        review = review
                    ),
                );
            } else {
                let cost_basis = cost
                    .cost_basis
                    .map_or_else(|| "none".to_owned(), |b| b.as_str().to_owned());
                let total_usd = self.usd_optional(cost.estimated_cost_usd);
                let observed_usd = self.usd_optional(cost.observed_estimated_cost_usd);
                self.row("Group", format!(
                    "id={id} accepted={} tokens={} per_accepted={} cost_basis={cost_basis} total_usd={total_usd} observed_usd={observed_usd} per_accepted_cost={} first_pass_known={} delivery_p50_ms={} p90_ms={} pr_rounds={} known_prs={known} unknown_prs={}",
                    self.population_ratio(r.accepted,r.items),self.compare_tokens(r.analysis_amount()), self.rate(r.per_accepted.as_ref()),
                    self.cost_rate(r.per_accepted_cost.as_ref()),
                    first(r,"unknown"), self.optional(r.p50_ms), self.optional(r.p90_ms), self.optional(pr.observed_rounds), pr.unknown_prs
                ));
                if cost.cost_basis == Some(ReportedCostBasis::Mixed) {
                    for (basis, bc) in &cost.cost_by_basis {
                        self.row(
                            "Group cost",
                            format!(
                                "id={id} basis={} total_usd={} observed_usd={}",
                                basis.as_str(),
                                self.usd_optional(bc.estimated_cost_usd),
                                self.usd_optional(bc.observed_estimated_cost_usd),
                            ),
                        );
                    }
                }
                self.row("Evidence", format!(
                    "id={id} abandoned={} open={} unknown={} not_submitted={} first_unknown={} timed={timed} with_runs={} included_runs={} linked_runs={} failed_or_cancelled={failed} abandoned_only={abandoned} no_commit_reviews={review}",
                    r.abandoned, r.open, r.unknown, r.not_submitted, r.first_unknown, r.with_runs, r.included.runs, r.linked_runs
                ));
                for (slice_name, slice) in [
                    ("failed_or_cancelled", &r.failed_or_cancelled),
                    ("abandoned_only", &r.abandoned_only),
                    ("no_commit_reviews", &r.no_commit_reviews),
                ] {
                    if slice.runs > 0 && slice.cost.has_amounts() {
                        self.render_slice_cost(id, slice_name, &slice.cost);
                    }
                }
                if id == "all" {
                    self.render_pricelist_and_gaps("", cost);
                } else if !cost.pricing_gaps.is_empty() {
                    self.render_pricing_gaps("", cost);
                }
            }
            if let Some(quality) = r.analysis_quality() {
                self.model_sample(id, quality);
            }
            if let Some(coverage) = &r.included.metric_coverage {
                if r.warnings.contains("member_scope") {
                    self.row(
                        "Evidence",
                        if self.pretty {
                            msg!(self.lang, "compare-original-runs", id = field(id))
                        } else {
                            format!("id={id} scope=whole_runs source=included")
                        },
                    );
                }
                self.metric_summary(coverage, Some(id));
            }
            self.hosted_evidence(&r.included.request_coverage, &r.included.model_evidence);
            if !r.warnings.is_empty() {
                self.row(
                    "Gaps",
                    self.paint(WARN, {
                        let gaps = r.warnings.iter().copied().collect::<Vec<_>>().join(",");
                        if self.pretty {
                            msg!(self.lang, "compare-gaps", id = id, gaps = gaps)
                        } else {
                            format!("id={id} {gaps}")
                        }
                    }),
                );
            }
        }
        for (key, pool) in [("cross_group", &c.cross_group), ("outside", &c.outside)] {
            if pool.runs > 0 {
                self.row(
                    "Unallocated",
                    if self.pretty {
                        msg!(
                            self.lang,
                            "pool-usage",
                            pool = key,
                            runs = pool.runs,
                            tokens = self.compare_tokens(pool.amount),
                            included = key == "cross_group"
                        )
                    } else {
                        let cost_suffix = self.slice_cost_compact_suffix(&pool.cost);
                        format!(
                            "pool={key} runs={} tokens={} included_in_all={}{cost_suffix}",
                            pool.runs,
                            self.compare_tokens(pool.amount),
                            key == "cross_group"
                        )
                    },
                );
                if (pool.cost.has_amounts() || !pool.cost.pricing_gaps.is_empty())
                    && (self.pretty || pool.cost.cost_basis == Some(ReportedCostBasis::Mixed))
                {
                    self.render_slice_cost("unallocated", key, &pool.cost);
                }
                if !self.pretty && !pool.cost.pricing_gaps.is_empty() {
                    self.render_pricing_gaps("", &pool.cost);
                }
            }
        }
        if self.pretty {
            self.row(
                "Repair / retry",
                if c.rework_retry_evidence == "task_links_not_aggregated" {
                    self.lang.text("check-links")
                } else {
                    self.lang.text("no-links")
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

    fn population_ratio(&self, count: usize, population: usize) -> String {
        if population == 0 {
            self.unknown()
        } else {
            format!("{count}/{population}")
        }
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
            .map(|name| self.label(name)),
        ];
        for (id, r) in rows {
            table.push([
                field(id),
                self.population_ratio(r.accepted, r.items),
                self.compare_tokens(r.analysis_amount()),
                self.rate(r.per_accepted.as_ref()),
                first(r, &self.unknown()),
                duration(r.p50_ms, &self.unknown()),
                duration(r.p90_ms, &self.unknown()),
                r.pr_rework
                    .observed_rounds
                    .map_or_else(|| self.unknown(), |n| self.number(n)),
            ]);
        }
        let mut widths = [0; 8];
        for cells in &table {
            for (w, s) in widths.iter_mut().zip(cells) {
                *w = (*w).max(s.width());
            }
        }
        self.lines.push(String::new());
        for (i, cells) in table.iter().enumerate() {
            let mut line = super::padded(&cells[0], widths[0], false);
            for (v, w) in cells[1..].iter().zip(&widths[1..]) {
                line.push_str("  ");
                line.push_str(&super::padded(v, *w, true));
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
            _ => self.unknown(),
        }
    }

    fn slice(&self, s: &Slice) -> String {
        if s.runs == 0 {
            if self.pretty {
                self.lang.text("none")
            } else {
                "none".into()
            }
        } else if self.pretty && s.cost.has_amounts() {
            format!(
                "{} ({})",
                self.compare_tokens(s.amount),
                self.slice_cost_pretty(&s.cost)
            )
        } else {
            self.compare_tokens(s.amount)
        }
    }

    fn slice_cost_pretty(&self, c: &CostEvidence) -> String {
        match c.cost_basis {
            Some(ReportedCostBasis::Mixed) => "mixed USD".to_owned(),
            Some(_) => match (c.estimated_cost_usd, c.observed_estimated_cost_usd) {
                (Some(exact), _) => format!("{} USD", self.format_usd(exact)),
                (None, Some(obs)) => format!("≥{} USD", self.format_usd(obs)),
                _ => format!("{} USD", self.unknown()),
            },
            None => self.unknown(),
        }
    }

    fn slice_cost_compact_suffix(&self, c: &CostEvidence) -> String {
        let Some(basis) = c.cost_basis else {
            return String::new();
        };
        format!(
            " cost_basis={} total_usd={} observed_usd={}",
            basis.as_str(),
            self.usd_optional(c.estimated_cost_usd),
            self.usd_optional(c.observed_estimated_cost_usd),
        )
    }

    fn render_slice_cost(&mut self, scope: &str, slice: &str, c: &CostEvidence) {
        if self.pretty {
            self.render_cost("Slice cost", "Slice cost", "  ", c, false);
        } else if c.cost_basis == Some(ReportedCostBasis::Mixed) {
            for (basis, bc) in &c.cost_by_basis {
                self.row(
                    "Slice cost",
                    format!(
                        "id={scope} slice={slice} basis={} total_usd={} observed_usd={}",
                        basis.as_str(),
                        self.usd_optional(bc.estimated_cost_usd),
                        self.usd_optional(bc.observed_estimated_cost_usd),
                    ),
                );
            }
        } else if let Some(basis) = c.cost_basis {
            self.row(
                "Slice cost",
                format!(
                    "id={scope} slice={slice} basis={} total_usd={} observed_usd={}",
                    basis.as_str(),
                    self.usd_optional(c.estimated_cost_usd),
                    self.usd_optional(c.observed_estimated_cost_usd),
                ),
            );
        }
    }

    fn rate(&self, rate: Option<&Rate>) -> String {
        let Some(r) = rate else {
            return self.unknown();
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

    fn cost_rate(&self, rate: Option<&CostRate>) -> String {
        let Some(r) = rate else {
            return self.unknown();
        };
        let prefix = if r.lower_bound { "≥" } else { "" };
        if r.denominator == 0 {
            return self.unknown();
        }
        format!(
            "{prefix}{}",
            self.format_usd(r.numerator_usd / r.denominator as f64)
        )
    }
}

fn first(row: &Row, unknown: &str) -> String {
    if row.first_known == 0 || row.warnings.contains("acceptance_rule_mismatch") {
        unknown.into()
    } else {
        format!("{}/{}", row.first_passed, row.first_known)
    }
}

fn duration(ms: Option<u64>, unknown: &str) -> String {
    match ms {
        None => unknown.into(),
        Some(0) => "0ms".into(),
        Some(n) if n.is_multiple_of(60_000) => format!("{}m", n / 60_000),
        Some(n) if n.is_multiple_of(1_000) => format!("{}s", n / 1_000),
        Some(n) => format!("{n}ms"),
    }
}
