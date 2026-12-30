//! Text rendering for the read-only reports. Selection, counts and
//! drill-down hints are shared. JSON bypasses this module entirely.

mod breakdown;
mod compare;
mod links;
mod metrics;
mod runs;
mod select;
mod task;
#[cfg(test)]
mod tests;

use crate::Lang;
use std::collections::BTreeMap;
use std::env;

use crate::i18n::padded;
use std::fmt::Display;
use std::io::{self, IsTerminal};

use agent_run_tracker::{
    pricing::{CostEvidence, ReportedCostBasis},
    store::{DoctorReport, GlobalSummary, PrReworkSummary, RewriteCandidate},
};
use select::{DIAGNOSTICS, MODELS};

const BLUE: &str = "1;34";
const CYAN: &str = "1;36";
const WARN: &str = "1;33";
const BAD: &str = "1;31";
const GOOD: &str = "1;32";

pub(super) struct Text {
    lang: Lang,
    pretty: bool,
    color: bool,
    omitted: bool,
    lines: Vec<String>,
}

// A value from a data repository must not start a new row, emit an escape
// sequence or make its own words look like more key=value fields.
fn field(value: &str) -> String {
    if value.is_empty()
        || value
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '|' | '"' | '=' | '\\'))
    {
        format!("{value:?}")
    } else {
        value.to_owned()
    }
}

impl Text {
    pub(super) fn new(pretty: bool, lang: Lang) -> Self {
        Self {
            lang: if pretty { lang } else { Lang::En },
            pretty,
            color: pretty && env::var_os("NO_COLOR").is_none() && io::stdout().is_terminal(),
            omitted: false,
            lines: Vec::new(),
        }
    }

    fn paint(&self, color: &str, value: impl Display) -> String {
        if self.color {
            format!("\x1b[{color}m{value}\x1b[0m")
        } else {
            value.to_string()
        }
    }

    fn number(&self, value: impl Display) -> String {
        let digits = value.to_string();
        if !self.pretty {
            return digits;
        }
        let mut grouped = String::new();
        for (i, c) in digits.char_indices() {
            if i != 0 && (digits.len() - i).is_multiple_of(3) {
                grouped.push(',');
            }
            grouped.push(c);
        }
        grouped
    }

    fn quantity(&self, count: impl Display, noun: &str) -> String {
        let n = self.number(count);
        let key = format!("qty-{}", noun.replace(' ', "-"));
        msg!(
            self.lang,
            &key,
            form = if n == "1" { "one" } else { "other" },
            n = n
        )
    }

    // These names are fixed Compact labels. Never take a key from input data.
    fn label(&self, name: &str) -> String {
        if name.is_empty() || !self.pretty {
            return name.to_owned();
        }
        let indent = name.len() - name.trim_start().len();
        let key = name
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase();
        format!(
            "{}{}",
            " ".repeat(indent),
            self.lang.text(&format!("label-{key}"))
        )
    }

    fn unknown(&self) -> String {
        if self.pretty {
            self.lang.text("unknown")
        } else {
            "unknown".into()
        }
    }

    fn data_field(&self, value: Option<&str>, fallback: &str) -> String {
        value.map(field).unwrap_or_else(|| {
            if self.pretty {
                self.lang.text(fallback)
            } else {
                fallback.to_owned()
            }
        })
    }

    fn optional(&self, value: Option<u64>) -> String {
        value.map_or_else(|| self.paint(WARN, self.unknown()), |n| self.number(n))
    }

    pub(super) fn format_usd(&self, value: f64) -> String {
        if value == 0.0 {
            return "0".to_owned();
        }
        let rounded = (value * 1e9).round() / 1e9;
        if rounded > 0.0 && (value - rounded).abs() < 1e-12 {
            rounded.to_string()
        } else {
            value.to_string()
        }
    }

    pub(super) fn usd_optional(&self, value: Option<f64>) -> String {
        value.map_or_else(|| self.unknown(), |v| self.format_usd(v))
    }

    pub(super) fn render_cost(
        &mut self,
        compact_label: &str,
        pretty_label: &str,
        indent: &str,
        c: &CostEvidence,
        include_pricelist_details: bool,
    ) {
        if !c.has_amounts() && c.pricing_gaps.is_empty() {
            return;
        }
        if c.has_amounts() {
            if c.cost_basis == Some(ReportedCostBasis::Mixed) {
                if self.pretty {
                    self.row(pretty_label, self.paint(WARN, self.lang.text("cost-mixed")));
                } else {
                    self.row(compact_label, "basis=mixed");
                }
                for (basis, bc) in &c.cost_by_basis {
                    let exact = self.usd_optional(bc.estimated_cost_usd);
                    let observed = self.usd_optional(bc.observed_estimated_cost_usd);
                    if self.pretty {
                        let line = format!(
                            "{}  ·  {}",
                            basis.as_str(),
                            msg!(
                                self.lang,
                                "cost-estimate",
                                exact = exact,
                                observed = observed
                            )
                        );
                        self.row(&format!("{indent}Cost basis"), line);
                    } else {
                        self.row(
                            compact_label,
                            format!(
                                "basis={} total_usd={exact} observed_usd={observed}",
                                basis.as_str()
                            ),
                        );
                    }
                }
            } else {
                let exact = self.usd_optional(c.estimated_cost_usd);
                let observed = self.usd_optional(c.observed_estimated_cost_usd);
                if self.pretty {
                    self.row(
                        pretty_label,
                        msg!(
                            self.lang,
                            "cost-estimate",
                            exact = exact,
                            observed = observed
                        ),
                    );
                } else {
                    self.row(
                        compact_label,
                        format!("total_usd={exact} observed_usd={observed}"),
                    );
                }
            }
            if let Some(basis) = c.cost_basis {
                if self.pretty {
                    let versions = if c.pricelist_versions.is_empty() {
                        String::new()
                    } else {
                        format!("  ·  {}", c.pricelist_versions.join(", "))
                    };
                    self.row(
                        &format!("{indent}Cost basis"),
                        msg!(
                            self.lang,
                            "cost-basis-line",
                            basis = basis.as_str(),
                            versions = versions
                        ),
                    );
                } else {
                    let versions = if c.pricelist_versions.is_empty() {
                        String::new()
                    } else {
                        format!(" pricelist_versions={}", c.pricelist_versions.join(","))
                    };
                    self.row(
                        &format!("{indent}Cost basis"),
                        format!("basis={}{versions}", basis.as_str()),
                    );
                }
            }
        }
        if include_pricelist_details {
            self.render_pricelist_models(indent, c);
        }
        self.render_pricing_gaps(indent, c);
    }

    pub(super) fn render_pricelist_and_gaps(&mut self, indent: &str, c: &CostEvidence) {
        self.render_pricelist_models(indent, c);
        self.render_pricing_gaps(indent, c);
    }

    fn render_pricelist_models(&mut self, indent: &str, c: &CostEvidence) {
        if let Some(pl) = &c.pricelist {
            for model in &pl.models {
                if self.pretty {
                    self.row(
                        &format!("{indent}Pricelist"),
                        msg!(
                            self.lang,
                            "pricelist-model-line",
                            model = field(&model.canonical_model),
                            date = field(&model.effective_date),
                            tier = field(&model.tier),
                            checked = field(&model.checked_at),
                            registry = field(&pl.registry_version)
                        ),
                    );
                } else {
                    let notes = model
                        .notes
                        .as_deref()
                        .map(|n| format!(" notes={}", field(n)))
                        .unwrap_or_default();
                    self.row(
                        "Pricelist",
                        format!(
                            "registry_version={} version={} currency={} unit={} model={} effective_date={} checked_at={} tier={}{notes}",
                            field(&pl.registry_version),
                            field(&pl.version),
                            field(&pl.currency),
                            field(&pl.unit),
                            field(&model.canonical_model),
                            field(&model.effective_date),
                            field(&model.checked_at),
                            field(&model.tier),
                        ),
                    );
                }
            }
        }
    }

    pub(super) fn render_pricing_gaps(&mut self, indent: &str, c: &CostEvidence) {
        if !c.pricing_gaps.is_empty() {
            let reasons = c
                .pricing_gaps
                .iter()
                .map(|g| field(g))
                .collect::<Vec<_>>()
                .join(if self.pretty { ", " } else { "," });
            if self.pretty {
                self.row(&format!("{indent}Pricing gaps"), self.paint(WARN, reasons));
            } else {
                self.row("Pricing gaps", format!("reasons={reasons}"));
            }
        }
    }

    fn title(&mut self, name: &str, value: impl Display) {
        self.lines.push(format!(
            "{}  /  {}  {value}",
            self.paint(CYAN, "ART"),
            self.paint(BLUE, self.label(name).to_ascii_uppercase())
        ));
    }

    fn row(&mut self, name: &str, value: impl Display) {
        self.raw_row(&self.label(name), value)
    }

    fn raw_row(&mut self, name: &str, value: impl Display) {
        self.lines.push(if self.pretty {
            format!("{}{value}", padded(name, 16, false))
        } else {
            format!("{name:<10} | {value}")
        });
    }

    fn section(&mut self, name: &str, value: impl Display) {
        if self.pretty {
            self.lines.push(format!(
                "\n{} ──────── {value}",
                self.paint(BLUE, self.label(name).to_ascii_uppercase())
            ));
        } else {
            self.row(name, value);
        }
    }

    fn shown(&mut self, shown: usize, total: usize) -> String {
        self.omitted |= shown < total;
        if self.pretty {
            msg!(
                self.lang,
                "shown",
                shown = self.number(shown),
                total = self.number(total)
            )
        } else {
            format!("shown={shown}/{total}")
        }
    }

    fn finish(mut self) -> String {
        if self.omitted {
            if self.pretty {
                self.lines.push(format!(
                    "\n{}",
                    msg!(
                        self.lang,
                        "more",
                        label = self.paint(CYAN, self.lang.text("details"))
                    )
                ));
            } else {
                self.row("Details", "replace --compact with --json");
            }
        }
        self.lines.push(String::new());
        self.lines.join("\n")
    }

    fn coverage(
        &mut self,
        (complete, lower_bound): (usize, Option<usize>),
        total: usize,
        failed: usize,
        uncertain: Option<bool>,
    ) {
        if total == 0 {
            self.row(
                "Coverage",
                if self.pretty {
                    self.lang.text("no-runs")
                } else {
                    "runs=0".to_owned()
                },
            );
        } else if self.pretty {
            let count = msg!(self.lang, "failures", n = self.number(failed));
            let count = if failed > 0 {
                self.paint(BAD, count)
            } else {
                count
            };
            let text = match lower_bound {
                Some(bound) if bound > 0 => msg!(
                    self.lang,
                    "complete-lower-bound",
                    n = self.number(complete),
                    total = self.quantity(total, "run"),
                    bound = self.number(bound),
                    failures = count
                ),
                _ => msg!(
                    self.lang,
                    "complete",
                    n = self.number(complete),
                    total = self.quantity(total, "run"),
                    failures = count
                ),
            };
            self.row("Coverage", text);
        } else {
            let extra = match uncertain {
                Some(flag) => format!("uncertain={flag}"),
                None => format!("failed_or_cancelled={failed}"),
            };
            let bound = lower_bound
                .map(|bound| format!(" lower_bound_runs={bound}"))
                .unwrap_or_default();
            self.row(
                "Coverage",
                format!("complete_runs={complete}/{total}{bound} {extra}"),
            );
        }
    }

    fn rework(&mut self, p: &PrReworkSummary) {
        let value = if p.zero_round_prs + p.reworked_prs + p.unknown_prs == 0 {
            if self.pretty {
                self.lang.text("no-pr")
            } else {
                "synced_prs=0".to_owned()
            }
        } else if self.pretty {
            msg!(
                self.lang,
                "rounds",
                zero = self.number(p.zero_round_prs),
                reworked = self.number(p.reworked_prs),
                unknown = self.number(p.unknown_prs),
                rounds = self.optional(p.observed_rounds)
            )
        } else {
            format!(
                "zero_round_prs={} reworked_prs={} unknown_prs={} observed_rounds={}",
                p.zero_round_prs,
                p.reworked_prs,
                p.unknown_prs,
                p.observed_rounds
                    .map_or_else(|| "n/a".to_string(), |n| n.to_string())
            )
        };
        self.row("PR rework", value);
    }

    fn unregistered(&mut self, names: &[String]) {
        if names.is_empty() {
            return;
        }
        let shown = self.shown(names.len().min(DIAGNOSTICS), names.len());
        if self.pretty {
            self.section("Unregistered models", self.paint(WARN, shown));
        } else {
            self.row("Register", format!("unregistered_models {shown}"));
        }
        for name in names.iter().take(DIAGNOSTICS) {
            let name = field(name);
            if self.pretty {
                self.row("! Register", self.paint(WARN, name));
            } else {
                self.row("Register", format!("model={name}"));
            }
        }
    }

    fn hosted_evidence(
        &mut self,
        coverage: &agent_run_tracker::request_coverage::RequestCounts,
        models: &agent_run_tracker::store::evidence::ModelEvidence,
    ) {
        if models.is_empty()
            && coverage
                .gaps
                .contains(&agent_run_tracker::request_coverage::RequestGap::MissingManifest)
        {
            return;
        }
        let exact = coverage
            .exact_request_count
            .map(|n| self.number(n))
            .unwrap_or_else(|| self.unknown());
        let gaps = serde_json::json!(&coverage.gaps);
        let observed = coverage.observed_request_count;
        let proof = if self.pretty {
            msg!(
                self.lang,
                "request-proof",
                observed = self.number(observed),
                exact = exact,
                gaps = gaps.to_string()
            )
        } else {
            format!("observed_request_count={observed} exact_request_count={exact} gaps={gaps}")
        };
        self.row("Request proof", proof);
        for (layer, groups) in [
            ("Configured", &models.configured),
            ("Requested", &models.requested),
            ("Provider reported", &models.provider_reported),
        ] {
            for (key, amount) in groups {
                let model = field(key);
                let tokens = self.amount("tokens", amount.tokens, amount.observed_tokens);
                let requests = amount.requests;
                let row = if self.pretty {
                    msg!(
                        self.lang,
                        "model-layer",
                        model = model,
                        requests = self.quantity(requests, "request"),
                        tokens = tokens
                    )
                } else {
                    format!("model={model} requests={requests} {tokens}")
                };
                self.row(layer, row);
            }
        }
        if models.routing_differences > 0 {
            self.row(
                "Routing differences",
                self.number(models.routing_differences),
            );
        }
        for (name, count) in &models.usage_conflicts {
            self.row("Usage conflicts", format!("{name}={count}"));
        }
    }

    fn models(&mut self, records: &BTreeMap<String, usize>) {
        let mut rows: Vec<_> = records.iter().collect();
        rows.sort_by_key(|(name, count)| (std::cmp::Reverse(**count), *name));
        if rows.len() > MODELS {
            let shown = self.shown(MODELS, rows.len());
            self.section("Models", shown);
        }
        for (model, count) in rows.into_iter().take(MODELS) {
            let model = field(model);
            if self.pretty {
                self.row(
                    "Model",
                    format!("{model}  ·  {}", self.quantity(count, "record")),
                );
            } else {
                self.row("Model", format!("model_effort={model} records={count}"));
            }
        }
    }

    pub(super) fn summary(mut self, s: &GlobalSummary) -> String {
        if self.pretty {
            self.title(
                "SUMMARY",
                format!(
                    "{}  ·  {}",
                    self.quantity(s.total_tasks, "work item"),
                    self.quantity(s.total_runs, "unique run")
                ),
            );
        } else {
            self.row(
                "Summary",
                format!("tasks={} unique_runs={}", s.total_tasks, s.total_runs),
            );
        }
        self.coverage(
            (s.complete_runs, Some(s.lower_bound_runs)),
            s.total_runs,
            s.failed_or_cancelled_runs,
            None,
        );
        self.unregistered(&s.unregistered_models);
        if self.pretty {
            self.section("Activity", self.lang.text("once"));
            self.row(
                "Model records",
                msg!(
                    self.lang,
                    "with-snapshots",
                    count = self.number(s.total_requests)
                ),
            );
            self.row("Tool calls", self.number(s.total_tool_calls));
        } else {
            self.row(
                "Activity",
                format!(
                    "model_records={} (may include snapshots) tool_calls={}",
                    s.total_requests, s.total_tool_calls
                ),
            );
        }
        self.rework(&s.pr_rework);
        self.models(&s.model_effort_requests);
        self.finish()
    }

    fn rewrite_candidates(&mut self, candidates: &[RewriteCandidate]) {
        self.omitted |= candidates.len() > DIAGNOSTICS;
        for candidate in candidates.iter().take(DIAGNOSTICS) {
            let first = field(&candidate.first_oid.chars().take(12).collect::<String>());
            let last = field(&candidate.final_oid.chars().take(12).collect::<String>());
            let pr = candidate.pr_number;
            let projection = candidate.projection_reason.as_deref().map(field);
            if self.pretty {
                let verdict =
                    self.data_field(candidate.chain_reason.as_deref(), "rewrite-verified");
                let mut line = msg!(
                    self.lang,
                    "rewrite-candidate",
                    pr = pr,
                    first = first,
                    last = last,
                    verdict = verdict
                );
                if let Some(reason) = projection {
                    line.push_str(&msg!(self.lang, "rewrite-projection", reason = reason));
                }
                self.lines.push(line);
            } else {
                let verdict = candidate
                    .chain_reason
                    .as_deref()
                    .map(field)
                    .unwrap_or_else(|| "verified".into());
                let mut line =
                    format!("candidate_pr={pr} first_oid={first} final_oid={last} chain={verdict}");
                if let Some(reason) = projection {
                    line.push_str(&format!(" projection={reason}"));
                }
                self.row("Rewrite", line);
            }
        }
    }

    pub(super) fn doctor(mut self, d: &DoctorReport) -> String {
        let gaps = d.completeness_gaps.len();
        let lower_bound = d.lower_bound_runs.len();
        let open = d.open_runs.len();
        let commits = d.unresolved_commits.len();
        let prs = d.missing_rework_rounds.len();
        let models = d.unregistered_models.len();
        let unpriced_models = d.unpriced_models.len();
        let missing_ts = d.unpriced_missing_timestamp_requests;
        let before_pl = d.unpriced_before_pricelist_requests;
        let missing_rate = d.unpriced_missing_rate_requests;
        let incomplete_usage = d.unpriced_incomplete_usage_requests;
        let pin = d.art_pin.as_ref();
        let pin_notice = pin.is_some_and(|check| check.needs_notice());
        let total = gaps
            + open
            + commits
            + prs
            + models
            + unpriced_models
            + usize::from(pin_notice)
            + usize::from(missing_ts > 0)
            + usize::from(before_pl > 0)
            + usize::from(missing_rate > 0)
            + usize::from(incomplete_usage > 0)
            + usize::from(d.member_gaps.results != Default::default());
        if self.pretty {
            self.title("DOCTOR", self.quantity(total, "item"));
            for (key, n) in [
                ("Coverage gaps", gaps),
                ("Open Runs", open),
                ("Unresolved commits", commits),
                ("Missing rework rounds", prs),
                ("Unregistered models", models),
                ("Unpriced models", unpriced_models),
            ] {
                let count = self.number(n);
                let name = padded(&self.label(key), 26, false);
                self.lines.push(if n > 0 {
                    self.paint(WARN, format!("! {name}{count}"))
                } else {
                    format!("· {name}0")
                });
                if key == "Coverage gaps" {
                    // Lower bounds alone need no action: counted apart, never
                    // as an item.
                    let name = padded(&self.label("Lower bound only"), 26, false);
                    self.lines
                        .push(format!("· {name}{}", self.number(lower_bound)));
                }
            }
            for (name, n) in [
                ("Missing timestamp", missing_ts),
                ("Before pricelist", before_pl),
                ("Missing rate", missing_rate),
                ("Incomplete usage", incomplete_usage),
            ] {
                if n > 0 {
                    let count = self.number(n);
                    let name = padded(&self.label(name), 26, false);
                    self.lines
                        .push(self.paint(WARN, format!("! {name}{count}")));
                }
            }
            self.row("Registry", field(&d.registry_version));
            if let Some(version) = &d.pricelist_version {
                self.row("Pricelist", field(version));
            }
            if let Some(check) = pin {
                let text = crate::version::pin_message(check, self.lang);
                let text = if pin_notice {
                    self.paint(WARN, text)
                } else {
                    text
                };
                self.row("ART pin", text);
            }
        } else {
            let pl = d.pricelist_version.as_deref().unwrap_or("none");
            self.row(
                "Doctor",
                format!(
                    "items={total} coverage={gaps} lower_bound={lower_bound} open={open} unresolved={commits} missing_rework={prs} unregistered={models} unpriced_models={unpriced_models} unpriced_missing_ts={missing_ts} unpriced_before_pricelist={before_pl} unpriced_missing_rate={missing_rate} unpriced_incomplete_usage={incomplete_usage} registry_version={} pricelist_version={pl}",
                    field(&d.registry_version)
                ),
            );
            if let Some(check) = pin {
                let mut value = format!("status={}", check.status.as_str());
                if let Some(reason) = &check.reason {
                    value.push_str(&format!(" reason={}", field(reason)));
                }
                value.push_str(&format!(" local={}", field(&check.local.version)));
                if let Some(pinned) = &check.pinned {
                    value.push_str(&format!(" pinned={}", pinned.version));
                }
                if let Some(revision) = &check.revision {
                    let revision = revision.get(..12).unwrap_or(revision);
                    value.push_str(&format!(" revision={revision}"));
                }
                if let Some(install) = &check.install {
                    value.push_str(&format!(" install={}", field(install)));
                }
                self.row("Pin", value);
            }
        }
        if gaps > 0 {
            let rows = select::examples(
                &d.completeness_gaps,
                DIAGNOSTICS,
                |g| (0, (&g.completeness, &g.gap_reason)),
                |g| &g.run_id,
            );
            let shown = self.shown(rows.len(), gaps);
            self.section("Coverage", shown);
            for g in rows {
                let reason = self.data_field(g.gap_reason.as_deref(), "unknown");
                let group = d
                    .completeness_gaps
                    .iter()
                    .filter(|r| r.completeness == g.completeness && r.gap_reason == g.gap_reason)
                    .count();
                if self.pretty {
                    self.lines.push(format!(
                        "! {}  ·  {}\n  └─ {}  × {}",
                        g.run_id,
                        field(&g.completeness),
                        self.paint(WARN, reason),
                        self.number(group)
                    ));
                } else {
                    self.row(
                        "Gap",
                        format!(
                            "id={} coverage={} gap={reason} group={group}",
                            g.run_id,
                            field(&g.completeness)
                        ),
                    );
                }
            }
        }
        // Why a Claude Code transcript Run keeps its lower bound: the checks
        // its coverage proofs do not pass. No item: the doctor counts the
        // Run under coverage or lower bounds already.
        let checked: Vec<_> = d
            .completeness_gaps
            .iter()
            .chain(&d.lower_bound_runs)
            .filter(|g| !g.coverage_checks.is_empty())
            .collect();
        if !checked.is_empty() {
            let rows = select::examples(
                &checked,
                DIAGNOSTICS,
                |g| (0, &g.coverage_checks),
                |g| &g.run_id,
            );
            let shown = self.shown(rows.len(), checked.len());
            self.section("Transcript checks", shown);
            for g in rows {
                let checks = field(&g.coverage_checks.join(","));
                let group = checked
                    .iter()
                    .filter(|r| r.coverage_checks == g.coverage_checks)
                    .count();
                if self.pretty {
                    self.lines.push(format!(
                        "· {}\n  └─ {checks}  × {}",
                        g.run_id,
                        self.number(group)
                    ));
                } else {
                    self.row(
                        "Checks",
                        format!("id={} missing={checks} group={group}", g.run_id),
                    );
                }
            }
        }
        if open > 0 {
            let rows = select::examples(&d.open_runs, DIAGNOSTICS, |_| (0, ()), |r| &r.run_id);
            let shown = self.shown(rows.len(), open);
            self.section("Open", shown);
            for r in rows {
                let tasks = if r.task_ids.is_empty() {
                    "-".to_owned()
                } else {
                    r.task_ids.join(",")
                };
                if self.pretty {
                    self.lines
                        .push(format!("! {}  ·  {}", r.run_id, field(&tasks)));
                } else {
                    self.row(
                        "Open",
                        format!(
                            "id={} tasks={} started_at_ms={}",
                            r.run_id,
                            field(&tasks),
                            r.started_at_ms
                        ),
                    );
                }
            }
        }
        if commits > 0 {
            let rows = select::examples(
                &d.unresolved_commits,
                DIAGNOSTICS,
                |c| (0, &c.unresolved_reason),
                |c| (&c.run_id, &c.original_oid),
            );
            let shown = self.shown(rows.len(), commits);
            self.section("Commits", shown);
            for c in rows {
                let oid = field(&c.original_oid.chars().take(12).collect::<String>());
                let reason = self.data_field(c.unresolved_reason.as_deref(), "unknown");
                let pr = self.optional(c.pr_number);
                if self.pretty {
                    self.lines.push(msg!(
                        self.lang,
                        "unresolved",
                        newline = "\n",
                        run = c.run_id,
                        oid = oid,
                        pr = pr,
                        reason = reason
                    ));
                } else {
                    self.row(
                        "Unresolved",
                        format!("id={} oid={oid} pr={pr} reason={reason}", c.run_id),
                    );
                }
                self.rewrite_candidates(&c.rewrite_candidates);
            }
        }
        if prs > 0 {
            let shown = self.shown(prs.min(DIAGNOSTICS), prs);
            self.section("PR rework", shown);
            for p in d.missing_rework_rounds.iter().take(DIAGNOSTICS) {
                let pr = format!("{}#{}", field(&p.repo), p.pr_number);
                let task = self.data_field(p.task_id.as_deref(), "unassigned");
                if self.pretty {
                    self.lines
                        .push(msg!(self.lang, "no-rounds", pr = pr, task = task));
                } else {
                    self.row(
                        "Missing",
                        format!("pr={pr} review_rework_rounds=unknown task={task}"),
                    );
                }
            }
        }
        self.unregistered(&d.unregistered_models);
        if !d.unpriced_models.is_empty() {
            let shown = self.shown(
                d.unpriced_models.len().min(DIAGNOSTICS),
                d.unpriced_models.len(),
            );
            self.section("Unpriced models", shown);
            for model in d.unpriced_models.iter().take(DIAGNOSTICS) {
                let model = field(model);
                if self.pretty {
                    self.row("Unpriced models", self.paint(WARN, model));
                } else {
                    self.row("Pricelist", format!("unpriced_model={model}"));
                }
            }
        }
        if !d.unpriced_missing_rates.is_empty() {
            let shown = self.shown(
                d.unpriced_missing_rates.len().min(DIAGNOSTICS),
                d.unpriced_missing_rates.len(),
            );
            self.section("Missing rates", shown);
            for gap in d.unpriced_missing_rates.iter().take(DIAGNOSTICS) {
                let model = field(&gap.canonical_model);
                let date = field(&gap.effective_date);
                let category = gap.category.as_str();
                if self.pretty {
                    self.row(
                        "Missing rates",
                        self.paint(WARN, format!("{model} @ {date} : {category}")),
                    );
                } else {
                    self.row(
                        "Pricelist",
                        format!(
                            "missing_rate_model={model} effective_date={date} category={category}"
                        ),
                    );
                }
            }
        }
        self.member_gaps(&d.member_gaps);
        self.metric_summary(&d.metric_coverage, None);
        self.hosted_evidence(&d.request_coverage, &d.model_evidence);
        self.finish()
    }
}
