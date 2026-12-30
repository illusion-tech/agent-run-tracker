//! Run details use every matching row, including all model groups.
use agent_run_tracker::store::run_state::Measurement;
use agent_run_tracker::store::{RecordKind, RunDetail, RunDetails, RunUsageDetail, TokenEvidence};

use super::{BAD, GOOD, Text, WARN, field, select};

impl Text {
    pub(crate) fn runs(mut self, report: &RunDetails) -> String {
        if self.pretty {
            self.title("RUNS", &report.task_id);
            self.section(
                "Matches",
                msg!(
                    self.lang,
                    "matches",
                    matches = self.number(report.matched_runs),
                    total = self.number(report.total_runs)
                ),
            );
            if report.runs.is_empty() {
                self.lines.push(self.lang.text("no-matches"));
            }
        } else {
            self.row(
                "Runs",
                format!(
                    "task_id={} matched_runs={} total_runs={}",
                    report.task_id, report.matched_runs, report.total_runs
                ),
            );
        }
        if !report.member_work.no_members() {
            self.member_work(&report.member_work);
        }
        for detail in &report.runs {
            self.detail(detail);
        }
        self.finish()
    }

    fn detail(&mut self, detail: &RunDetail) {
        let r = &detail.run;
        let status = self.data_field(r.status.as_deref(), "unknown");
        let coverage = self.data_field(r.completeness.as_deref(), "unknown");
        let gap = r.gap_reason.as_deref().map(field).unwrap_or_else(|| {
            if coverage == "complete" {
                "n/a".into()
            } else {
                self.unknown()
            }
        });
        let wall = self.optional(r.wall_time_ms);
        let unknown = self.unknown();
        let timestamp = |ms: Option<i64>| ms.map_or_else(|| unknown.clone(), |v| v.to_string());
        let (start, end) = (
            timestamp(detail.started_at_ms),
            timestamp(detail.ended_at_ms),
        );
        let harness = field(&detail.harness_id);
        let role = field(&r.role);
        if self.pretty {
            let (symbol, color) = if select::failed(r) {
                ("×", BAD)
            } else if coverage != "complete" || status != "succeeded" {
                ("!", WARN)
            } else {
                ("✓", GOOD)
            };
            self.lines.push(format!(
                "\n{} {}  {role:<15} {status}",
                self.paint(color, symbol),
                r.run_id
            ));
            self.row("  Harness", harness);
            let unit = if r.wall_time_ms.is_some() { " ms" } else { "" };
            self.row(
                "  Wall time",
                format!(
                    "{wall}{unit}  ·  {}",
                    self.quantity(r.commit_count, "commit")
                ),
            );
            self.row("  Interval (ms)", format!("{start} → {end}"));
            self.row(
                "  Coverage",
                if coverage == "complete" && r.gap_reason.is_none() {
                    self.paint(GOOD, coverage)
                } else {
                    self.paint(WARN, format!("{coverage}  ·  {gap}"))
                },
            );
            self.row(
                if r.shared { "  Shared tasks" } else { "  Task" },
                r.task_ids.join(", "),
            );
        } else {
            self.row(
                "Run",
                format!(
                    "run_id={} role={role} status={status} harness_id={harness}",
                    r.run_id
                ),
            );
            self.row(
                "Metrics",
                format!(
                    "wall_time_ms={wall} commit_count={} started_at_ms={start} ended_at_ms={end}",
                    r.commit_count
                ),
            );
            self.row(
                "Coverage",
                format!("completeness={coverage} gap_reason={gap}"),
            );
            self.row(
                "Tasks",
                format!("shared={} task_ids={}", r.shared, r.task_ids.join(",")),
            );
        }
        let t = &r.timing;
        self.row(
            "  Registration ms",
            format!(
                "{} → {}  ({})",
                timestamp(t.registered_at_ms),
                timestamp(t.closed_at_ms),
                self.optional(t.registration_elapsed_ms)
            ),
        );
        self.row(
            "  Observations ms",
            format!(
                "{} → {}  ({}, {}/{})",
                timestamp(t.first_observed_at_ms),
                timestamp(t.last_observed_at_ms),
                self.optional(t.observation_span_ms),
                t.timed_requests,
                t.observed_requests
            ),
        );
        self.row(
            "  Work bounds ms",
            format!(
                "{} → {}  ({})",
                timestamp(t.work_started_at_ms),
                timestamp(t.work_ended_at_ms),
                self.optional(t.work_elapsed_ms)
            ),
        );
        self.row(
            "  Tool active ms",
            self.metric_duration(&detail.metric_coverage.tool_active_time_ms),
        );
        self.registration(r);
        if let Some(root) = &r.declared_root_runtime {
            let value = format!(
                "{} {}",
                root.runtime_id,
                root.runtime_version
                    .as_deref()
                    .unwrap_or(&self.lang.text("unknown"))
            );
            self.row("  Declared runtime", value);
        }
        match &detail.measurement {
            Measurement::Measured => {}
            Measurement::CoveredByAncestor { run_id } => {
                let value = if self.pretty {
                    msg!(self.lang, "covered-by-ancestor", run = run_id)
                } else {
                    format!("covered_by_ancestor run_id={run_id}")
                };
                self.row("  Measurement", value);
            }
            Measurement::Unmeasured => {
                let value = if self.pretty {
                    self.paint(WARN, self.lang.text("unmeasured-run"))
                } else {
                    "unmeasured".to_owned()
                };
                self.row("  Measurement", value);
            }
        }
        if let Some(end) = &r.end_declaration {
            self.end_declaration(end);
        }
        self.metric_summary(&detail.metric_coverage, None);
        self.hosted_evidence(&detail.request_coverage, &detail.model_evidence);
        self.scoped_tokens("direct", &detail.direct);
        if let Some(tree) = &detail.tree_records {
            self.scoped_tokens("tree_records", tree);
        }
    }

    fn scoped_tokens(&mut self, scope: &str, group: &RunUsageDetail) {
        let tokens = self.token_fields(&group.tokens);
        if self.pretty {
            let name = if scope == "direct" {
                "  Direct tokens"
            } else {
                "  Tree records"
            };
            if group.models.is_empty() {
                self.row(name, self.lang.text("no-models"));
            } else {
                self.row(name, tokens);
            }
            if group.missing_initial_baseline {
                self.row("  Baseline", self.paint(WARN, "missing_initial_baseline"));
            }
        } else if group.models.is_empty() {
            self.row("Tokens", format!("scope={scope} total=unknown records=0"));
        } else {
            self.row(
                "Tokens",
                format!(
                    "scope={scope} {tokens} missing_initial_baseline={}",
                    group.missing_initial_baseline
                ),
            );
        }
        if group.cost.has_amounts() || !group.cost.pricing_gaps.is_empty() {
            let indent = if self.pretty { "  " } else { "" };
            self.render_cost(
                "Estimate",
                &format!("{indent}Estimated cost"),
                indent,
                &group.cost,
                true,
            );
        }
        for m in &group.models {
            let id = self.data_field(m.model_id.as_deref(), "unknown");
            let effort = field(m.effort.as_deref().unwrap_or("unspecified"));
            // The field value of Compact and the noun of Pretty.
            let (kind, noun) = match m.kind {
                RecordKind::Request => ("request", "request"),
                RecordKind::Snapshot => ("snapshot", "snapshot"),
                RecordKind::Summary => ("summary", "summary"),
                RecordKind::Turn => ("turn", "turn-record"),
            };
            if self.pretty {
                self.row(
                    "    Model",
                    format!("{id} [{effort}]  ·  {}", self.quantity(m.records, noun)),
                );
                if let Some(t) = &m.tokens {
                    self.row("      Tokens", self.token_fields(t));
                } else {
                    self.row("      Tokens", self.lang.text("unknown-model"));
                }
                if m.cost.has_amounts() || !m.cost.pricing_gaps.is_empty() {
                    self.render_cost("Estimate", "      Estimated cost", "      ", &m.cost, false);
                }
            } else {
                let usage = m
                    .tokens
                    .as_ref()
                    .map_or_else(|| "tokens=unknown".into(), |t| self.token_fields(t));
                self.row("Model", format!(
                    "scope={scope} model_id={id} effort={effort} kind={kind} records={} {usage}",
                    m.records
                ));
                if m.cost.has_amounts() || !m.cost.pricing_gaps.is_empty() {
                    self.render_cost("Estimate", "Estimated cost", "", &m.cost, false);
                }
            }
        }
    }

    // Prefer exact values per field. The observed side carries a lower bound,
    // never a second quantity to add to the first.
    fn token_fields(&self, evidence: &TokenEvidence) -> String {
        let full = &evidence.exact;
        let lower = evidence.observed.as_ref();
        let mut parts = Vec::new();
        let mut add = |name: &str, exact: Option<u64>, observed: Option<u64>| {
            let (key, value) = match (exact, observed) {
                (Some(n), _) => (name.to_owned(), self.number(n)),
                (None, Some(n)) if self.pretty => (name.to_owned(), format!("≥{}", self.number(n))),
                (None, Some(n)) => (format!("observed_{name}"), self.number(n)),
                _ => (name.to_owned(), self.unknown()),
            };
            parts.push(if self.pretty {
                format!(
                    "{value} {}",
                    self.lang.text(&format!("token-{}", key.replace('_', "-")))
                )
            } else {
                format!("{key}={value}")
            });
        };
        add(
            "total",
            full.total_tokens,
            lower.and_then(|t| t.total_tokens),
        );
        add(
            "input",
            full.input_tokens,
            lower.and_then(|t| t.input_tokens),
        );
        add(
            "output",
            full.output_tokens,
            lower.and_then(|t| t.output_tokens),
        );
        add(
            "uncached",
            full.uncached_input_tokens,
            lower.and_then(|t| t.uncached_input_tokens),
        );
        add(
            "cache_read",
            full.cache_read_input_tokens,
            lower.and_then(|t| t.cache_read_input_tokens),
        );
        add(
            "cache_write",
            full.cache_write_input_tokens,
            lower.and_then(|t| t.cache_write_input_tokens),
        );
        add(
            "reasoning",
            full.reasoning_output_tokens,
            lower.and_then(|t| t.reasoning_output_tokens),
        );
        if self.pretty {
            format!(
                "{}\n                {}\n                {}",
                parts[..3].join("  ·  "),
                parts[3..5].join("  ·  "),
                parts[5..].join("  ·  ")
            )
        } else {
            parts.join(" ")
        }
    }
}
