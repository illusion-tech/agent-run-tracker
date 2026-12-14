use super::{BAD, GOOD, Text, WARN, field, select};
use agent_run_tracker::store::{RunListRow, TaskSummary};

impl Text {
    pub(crate) fn task(mut self, s: &TaskSummary) -> String {
        if self.pretty {
            let flag = if s.uncertain_coverage {
                self.paint(WARN, "   [UNCERTAIN]")
            } else {
                String::new()
            };
            self.title("TASK", format!("{}{flag}", s.task_id));
        } else {
            self.row("Task", format!("id={}", s.task_id));
        }
        self.coverage(
            s.complete_runs,
            s.total_runs,
            s.failed_or_cancelled_runs,
            Some(s.uncertain_coverage),
        );
        self.tokens(s);
        if s.shared_runs > 0 {
            let n = self.number(s.shared_runs);
            if self.pretty {
                self.row("Shared", format!("{n}  ·  whole per task, once globally"));
            } else {
                self.row("Shared", format!("runs={n} per_task=whole global=once"));
            }
        }
        self.unregistered(&s.unregistered_models);
        self.run_examples(s);
        self.activity(s);
        self.rework(&s.pr_rework);
        self.finish()
    }

    fn tokens(&mut self, s: &TaskSummary) {
        let total = self.optional(s.total_tokens);
        let input = self.optional(s.input_tokens);
        let output = self.optional(s.output_tokens);
        if self.pretty {
            let suffix = if s.input_tokens.is_some() || s.output_tokens.is_some() {
                format!("  ·  {input} in / {output} out")
            } else {
                String::new()
            };
            self.row("Tokens", format!("{total} total{suffix}"));
        } else {
            self.row(
                "Tokens",
                format!("total={total} input={input} output={output}"),
            );
        }
        if (s.input_tokens, s.output_tokens) != (s.observed_input_tokens, s.observed_output_tokens)
        {
            let i = self.optional(s.observed_input_tokens);
            let o = self.optional(s.observed_output_tokens);
            if self.pretty {
                self.row(
                    "Observed",
                    format!("{i} input tokens  ·  {o} output tokens"),
                );
            } else {
                self.row("Observed", format!("input_tokens={i} output_tokens={o}"));
            }
        }
    }

    fn run_examples(&mut self, s: &TaskSummary) {
        let rows = select::runs(&s.runs);
        let warnings = select::warnings(s, &rows);
        let notice = self.shown(warnings.shown, s.coverage_warnings.len());
        if !s.runs.is_empty() {
            let shown = self.shown(rows.len(), s.total_runs);
            if self.pretty {
                self.section("Runs", format!("{shown}   ·   warnings {notice}"));
            } else {
                self.section(
                    "Runs",
                    format!(
                        "{shown} failed_or_cancelled={} no_commit={}",
                        s.failed_or_cancelled_runs, s.no_commit_runs
                    ),
                );
                self.row("Warnings", notice);
            }
        } else if !s.coverage_warnings.is_empty() {
            self.row("Warnings", notice);
        }
        for (msg, count) in warnings.independent {
            let msg = field(msg);
            if self.pretty {
                self.lines.push(format!(
                    "! {}  × {}",
                    self.paint(WARN, msg),
                    self.number(count)
                ));
            } else {
                self.row("Warning", format!("group={count} message={msg}"));
            }
        }
        for row in rows {
            self.run(row);
        }
    }

    fn run(&mut self, r: &RunListRow) {
        let status = field(r.status.as_deref().unwrap_or("active"));
        let coverage = field(r.completeness.as_deref().unwrap_or("unknown"));
        let role = field(&r.role);
        let gap = r
            .gap_reason
            .as_deref()
            .or_else(|| (coverage != "complete").then_some("unknown"))
            .map(field);
        if self.pretty {
            let (symbol, color) = if select::failed(r) {
                ("×", BAD)
            } else if coverage != "complete" || status != "succeeded" {
                ("!", WARN)
            } else {
                ("✓", GOOD)
            };
            let shared = if r.shared { "  shared" } else { "" };
            let status = if select::failed(r) {
                self.paint(BAD, status)
            } else {
                status
            };
            let coverage = self.paint(if coverage == "complete" { GOOD } else { WARN }, coverage);
            self.lines.push(format!(
                "{} {}  {role:<15} {status} / {coverage}{shared}",
                self.paint(color, symbol),
                r.run_id
            ));
            if let Some(reason) = gap {
                self.lines
                    .push(format!("  └─ {}", self.paint(WARN, reason)));
            }
        } else {
            let shared = if r.shared { " shared=true" } else { "" };
            self.row(
                "Run",
                format!(
                    "id={} role={role} status={status} coverage={coverage} gap={}{shared}",
                    r.run_id,
                    gap.as_deref().unwrap_or("n/a")
                ),
            );
        }
    }

    fn activity(&mut self, s: &TaskSummary) {
        let count = if s.request_count_known {
            self.number(s.single_model_requests)
        } else {
            self.paint(WARN, "unknown")
        };
        let latency = if s.request_latency_known {
            "known"
        } else {
            "unknown"
        };
        if self.pretty {
            self.section(
                "Activity",
                format!("{} without commits", self.quantity(s.no_commit_runs, "run")),
            );
            self.row(
                "Requests",
                format!("{count} total  ·  per-request latency {latency}"),
            );
        } else {
            self.row(
                "Requests",
                format!("count={count} per_request_latency={latency}"),
            );
        }
        if s.total_runs != 0 {
            let single = self.number(s.single_model_requests);
            let snapshots = self.number(s.cumulative_turn_snapshots);
            let summaries = self.number(s.run_level_usage_summaries);
            if self.pretty {
                let snapshots = self.quantity(s.cumulative_turn_snapshots, "snapshot");
                self.row(
                    "Records",
                    format!("{single} single-request  ·  {snapshots}  ·  {summaries} run-level"),
                );
            } else {
                self.row(
                    "Records",
                    format!("single_request={single} snapshots={snapshots} run_level={summaries}"),
                );
            }
        }
        if s.run_api_duration_ms.is_some() || s.observed_run_api_duration_ms.is_some() {
            let exact = self.optional(s.run_api_duration_ms);
            let observed = self.optional(s.observed_run_api_duration_ms);
            if self.pretty {
                self.row(
                    "Run API",
                    format!("{exact} ms total  ·  {observed} ms observed"),
                );
            } else {
                self.row(
                    "Run API",
                    format!("total_ms={exact} observed_ms={observed}"),
                );
            }
        }
        if s.estimated_cost_usd.is_some() || s.observed_estimated_cost_usd.is_some() {
            let cost = |x: Option<f64>| x.map_or_else(|| "unknown".to_owned(), |x| x.to_string());
            let exact = cost(s.estimated_cost_usd);
            let observed = cost(s.observed_estimated_cost_usd);
            if self.pretty {
                self.row(
                    "Estimated cost",
                    format!("{exact} USD total  ·  {observed} USD observed"),
                );
            } else {
                self.row(
                    "Estimate",
                    format!("total_usd={exact} observed_usd={observed}"),
                );
            }
        }
        if s.cache_read_input_tokens.is_some()
            || s.cache_write_input_tokens.is_some()
            || s.reasoning_output_tokens.is_some()
        {
            let read = self.optional(s.cache_read_input_tokens);
            let write = self.optional(s.cache_write_input_tokens);
            let reasoning = self.optional(s.reasoning_output_tokens);
            if self.pretty {
                self.row(
                    "Token detail",
                    format!("cache read {read} / write {write}, reasoning {reasoning}"),
                );
            } else {
                self.row(
                    "Tokens",
                    format!("cache_read={read} cache_write={write} reasoning={reasoning}"),
                );
            }
        }
        self.models(&s.effort_distribution);
        let cumulative = self.number(s.tool_cumulative_time_ms);
        let active = self.number(s.tool_active_time_ms);
        if self.pretty {
            let calls = self.quantity(s.tool_logical_calls, "call");
            let attempts = self.quantity(s.tool_total_attempts, "attempt");
            self.row(
                "Tools",
                format!("{calls}  ·  {attempts}  ·  {cumulative} ms cumulative"),
            );
            self.row("", format!("{active} ms active union"));
        } else {
            self.row(
                "Tools",
                format!(
                    "calls={} attempts={} cumulative_ms={cumulative} active_union_ms={active}",
                    s.tool_logical_calls, s.tool_total_attempts
                ),
            );
        }
    }
}
