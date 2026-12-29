use super::{BAD, GOOD, Text, WARN, field, select};
use agent_run_tracker::{
    pricing::CostEvidence,
    store::{RunListRow, TaskSummary},
};

impl Text {
    pub(crate) fn task(mut self, s: &TaskSummary) -> String {
        if self.pretty {
            let flag = if s.uncertain_coverage {
                self.paint(WARN, format!("   [{}]", self.lang.text("uncertain")))
            } else {
                String::new()
            };
            self.title("TASK", format!("{}{flag}", s.task_id));
        } else {
            self.row("Task", format!("id={}", s.task_id));
        }
        self.coverage(
            (s.complete_runs, None),
            s.total_runs,
            s.failed_or_cancelled_runs,
            Some(s.uncertain_coverage),
        );
        self.tokens(s);
        self.metric_summary(&s.metric_coverage, None);
        self.member_work(&s.member_work);
        if s.shared_runs > 0 {
            let n = self.number(s.shared_runs);
            if self.pretty {
                self.row("Shared", msg!(self.lang, "shared-usage", n = n));
            } else {
                self.row("Shared", format!("runs={n} per_task=whole global=once"));
            }
        }
        self.unregistered(&s.unregistered_models);
        self.run_examples(s);
        self.activity(s);
        self.outcomes(s);
        self.rework(&s.pr_rework);
        self.finish()
    }

    pub(super) fn member_work(&mut self, m: &agent_run_tracker::store::members::Report) {
        let amount = |key: &str, a: &agent_run_tracker::store::members::Amounts| {
            self.amount(key, a.tokens, a.observed_tokens)
        };
        let assigned = amount("tokens", &m.assigned);
        let shared = amount("shared", &m.shared);
        let pooled = amount("pooled", &m.pooled);
        let unassigned = amount("unassigned", &m.unassigned);
        let scope = m.tasks.join(", ");
        let line = if self.pretty {
            msg!(
                self.lang,
                "member-summary",
                tasks = scope,
                assigned = assigned,
                shared = shared,
                pooled = pooled,
                unassigned = unassigned,
                attempts = self.number(m.assigned.tool_attempts)
            )
        } else {
            format!(
                "tasks={scope} {assigned} {shared} {pooled} {unassigned} attempts={}",
                m.assigned.tool_attempts
            )
        };
        self.row("Member work", line);
        self.member_gaps(&m.gaps);
        let analysis = &m.analysis;
        for h in &analysis.handoffs {
            let from = h.from_agents.iter().cloned().collect::<Vec<_>>().join(", ");
            let to = h.to_agent.clone().unwrap_or_else(|| self.unknown());
            let task = h.task_id.clone();
            let line = if self.pretty {
                msg!(self.lang, "work-link", from = from, to = to, task = task)
            } else {
                format!("task={task} from={from} to={to}")
            };
            self.row("Handoff", line);
        }
        for o in &analysis.outputs {
            let agents = o.agents.iter().cloned().collect::<Vec<_>>().join(", ");
            let status = |s: &str| self.lang.text(&format!("work-{s}"));
            let line = if self.pretty {
                msg!(
                    self.lang,
                    "work-output",
                    task = o.task_id.clone(),
                    agents = agents,
                    delivery = status(o.delivery),
                    adoption = status(o.adoption),
                    review = status(o.acceptance),
                    independent = status(o.independent_acceptance),
                    checks = o.self_checks
                )
            } else {
                format!(
                    "task={} output={} agents={agents} delivery={} adoption={} acceptance={} independent={} self_checks={}",
                    o.task_id,
                    o.output,
                    o.delivery,
                    o.adoption,
                    o.acceptance,
                    o.independent_acceptance,
                    o.self_checks
                )
            };
            self.row("Output", line);
        }
        for (actor, activity) in &analysis.by_agent {
            for (stage, a) in &activity.by_phase {
                if stage == "unknown" && m.members.is_empty() {
                    continue;
                }
                let tokens = self.amount("tokens", a.tokens, a.observed_tokens);
                let line = if self.pretty {
                    msg!(
                        self.lang,
                        "work-stage",
                        actor = actor.clone(),
                        stage = stage.clone(),
                        tokens = tokens,
                        requests = a.requests,
                        attempts = a.tool_attempts
                    )
                } else {
                    format!(
                        "actor={actor} phase={stage} {tokens} requests={} attempts={}",
                        a.requests, a.tool_attempts
                    )
                };
                self.row("Agent phase", line);
            }
        }
        for (layer, cost) in [
            ("configured", &analysis.hypothetical_configured),
            ("requested", &analysis.hypothetical_requested),
        ] {
            let usd = if let Some(n) = cost.estimated_cost_usd {
                self.format_usd(n)
            } else if let Some(n) = cost.observed_estimated_cost_usd {
                format!("≥{}", self.format_usd(n))
            } else {
                continue;
            };
            let line = if self.pretty {
                msg!(self.lang, "work-scenario", layer = layer, usd = usd)
            } else {
                format!("layer={layer} hypothetical_usd={usd}")
            };
            self.row("Scenario", line);
        }
        if let Some(plan) = &m.plan_assessment {
            for (axis, d) in &plan.dimensions {
                let line = if self.pretty {
                    msg!(
                        self.lang,
                        "work-plan",
                        dimension = *axis,
                        known = d.known,
                        all = d.requests,
                        deviations = d.deviations,
                        conflicts = d.conflicts
                    )
                } else {
                    format!(
                        "axis={axis} known={}/{} deviations={} conflicts={}",
                        d.known, d.requests, d.deviations, d.conflicts
                    )
                };
                self.row("Plan coverage", line);
            }
        }
        for row in &m.members {
            let actor = match &row.agent.value {
                agent_run_tracker::attribution::Value::Agent { agent: Some(name) } => name.clone(),
                _ => self.unknown(),
            };
            let usage = self.amount("tokens", row.usage.tokens, row.usage.observed_tokens);
            let detail = if self.pretty {
                msg!(
                    self.lang,
                    "member-detail",
                    owner = row.storing_run.clone(),
                    actor = actor,
                    usage = usage,
                    key = row.record_id.clone(),
                    state = self.lang.text(if row.included {
                        "member-included"
                    } else {
                        "member-outside"
                    })
                )
            } else {
                format!(
                    "stored={} actor={actor} {usage} included={} key={}",
                    row.storing_run, row.included, row.record_id
                )
            };
            self.row("  Member", detail);
        }
    }

    pub(super) fn member_gaps(&mut self, g: &agent_run_tracker::store::members::Gaps) {
        let r = &g.results;
        if r != &Default::default() {
            let line = if self.pretty {
                msg!(
                    self.lang,
                    "work-gaps",
                    delivery = r.missing_delivery,
                    adoption = r.missing_adoption,
                    review = r.missing_independent_review,
                    conflicts = r.conflicting_outputs,
                    detached = r.detached_evidence
                )
            } else {
                format!(
                    "delivery_unknown={} adoption_unknown={} independent_unknown={} conflicts={} detached={}",
                    r.missing_delivery,
                    r.missing_adoption,
                    r.missing_independent_review,
                    r.conflicting_outputs,
                    r.detached_evidence
                )
            };
            self.row("Output gaps", line);
        }
        if g.missing_t3_turn {
            self.row("Member gaps", "missing_t3_turn".to_owned());
        }
        if g.unallocated_members + g.unresolved_agents + g.unmeasured_records == 0 {
            return;
        }
        let detail = if self.pretty {
            msg!(
                self.lang,
                "member-gaps",
                pending = self.number(g.unallocated_members),
                unknown = self.number(g.unresolved_agents),
                other = self.number(g.unmeasured_records)
            )
        } else {
            format!(
                "unallocated={} unknown_agent={} outside_member_scope={}",
                g.unallocated_members, g.unresolved_agents, g.unmeasured_records
            )
        };
        self.row("Member gaps", detail);
    }

    fn tokens(&mut self, s: &TaskSummary) {
        let total = self.optional(s.total_tokens);
        let input = self.optional(s.input_tokens);
        let output = self.optional(s.output_tokens);
        if self.pretty {
            let suffix = if s.input_tokens.is_some() || s.output_tokens.is_some() {
                format!(
                    "  ·  {}",
                    msg!(self.lang, "in-out", input = input, output = output)
                )
            } else {
                String::new()
            };
            self.row(
                "Tokens",
                msg!(self.lang, "total", total = total, suffix = suffix),
            );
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
                self.row("Observed", msg!(self.lang, "observed", i = i, o = o));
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
                self.section(
                    "Runs",
                    msg!(self.lang, "warnings-shown", shown = shown, notice = notice),
                );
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
            let msg = if self.pretty {
                self.warning(msg)
            } else {
                field(msg)
            };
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

    // Keep the raw warning as the grouping key. Only after selection
    // render known ART warnings and escape fields originating in data.
    fn warning(&self, raw: &str) -> String {
        if raw == "观测到 0 条逐请求记录，实际请求数与单次延迟未知" {
            return self.lang.text("warning-zero");
        }
        let Some((code, detail)) = raw.split_once(": ") else {
            return field(raw);
        };
        let run = detail
            .strip_prefix("run `")
            .and_then(|s| s.split_once("` "));
        let message = match (code, run) {
            ("missing_initial_baseline", _) if detail.starts_with("存在缺失初始基线") => {
                self.lang.text("warning-baseline")
            }
            ("coverage_choice_truncated", _) if detail.starts_with("API 耗时") => {
                self.lang.text("warning-truncated")
            }
            ("partial_subtree_coverage", Some((id, _))) => {
                msg!(self.lang, "warning-partial", id = field(id))
            }
            ("usage_field_conflict", _) => {
                msg!(
                    self.lang,
                    "warning-counter-conflict",
                    fields = field(detail)
                )
            }
            ("coverage_bounds_conflict", Some((id, rest))) => {
                let Some((fields, _)) = rest.split_once('（').and_then(|(_, s)| s.split_once('）'))
                else {
                    return field(raw);
                };
                msg!(
                    self.lang,
                    "warning-bounds",
                    id = field(id),
                    fields = field(fields)
                )
            }
            ("retired_source", Some((id, rest))) => {
                let Some((count, tail)) = rest
                    .strip_prefix("有 ")
                    .and_then(|s| s.split_once(" 条已退役来源 `"))
                else {
                    return field(raw);
                };
                let Some((source, _)) = tail.split_once('`') else {
                    return field(raw);
                };
                msg!(
                    self.lang,
                    "warning-retired",
                    id = field(id),
                    count = field(count),
                    source = field(source)
                )
            }
            _ => return field(raw),
        };
        format!("{code}: {message}")
    }

    fn run(&mut self, r: &RunListRow) {
        let status = self.data_field(r.status.as_deref(), "active");
        let coverage = self.data_field(r.completeness.as_deref(), "unknown");
        let role = field(&r.role);
        let gap = r
            .gap_reason
            .as_deref()
            .map(field)
            .or_else(|| (coverage != "complete").then(|| self.unknown()));
        if self.pretty {
            let (symbol, color) = if select::failed(r) {
                ("×", BAD)
            } else if coverage != "complete" || status != "succeeded" {
                ("!", WARN)
            } else {
                ("✓", GOOD)
            };
            let shared = if r.shared {
                format!("  {}", self.lang.text("shared-run"))
            } else {
                String::new()
            };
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
        self.registration(r);
    }

    pub(super) fn registration(&mut self, r: &RunListRow) {
        use agent_run_tracker::registration::Origin;
        if let Some(receipt) = &r.timing.registration {
            match &receipt.origin {
                Origin::Handoff {
                    previous,
                    previous_month,
                    disposition,
                    ..
                } => {
                    let state = serde_json::json!(disposition);
                    self.row(
                        "  Predecessor",
                        format!(
                            "{previous}  {previous_month}  {}",
                            state.as_str().unwrap_or_default()
                        ),
                    );
                }
                Origin::Backfill { interval, .. } => self.row(
                    "  Backfill",
                    format!("{}–{}", interval.first, interval.last),
                ),
            }
        }
        for code in &r.timing.diagnostics {
            let message = if self.pretty {
                self.lang.text(&format!("run-{}", code.replace('_', "-")))
            } else {
                code.to_owned()
            };
            self.row("  Run diagnostic", message);
        }
    }

    fn outcomes(&mut self, s: &TaskSummary) {
        let o = &s.outcomes;
        let r = &o.success_rate;
        if !o.requests.is_empty() {
            let fraction = r
                .rate
                .map(|v| format!("{:.1}%", v * 100.0))
                .unwrap_or_else(|| self.unknown());
            let coverage = if r.sample_only {
                "outcome-sample"
            } else {
                "outcome-complete"
            };
            let detail = if self.pretty && r.denominator == 0 {
                msg!(
                    self.lang,
                    "outcome-empty",
                    pending = self.number(r.pending),
                    unknown = self.number(r.unknown),
                    conflicts = self.number(r.conflicts)
                )
            } else if self.pretty {
                msg!(
                    self.lang,
                    "outcome-rate",
                    basis = self.lang.text(coverage),
                    rate = fraction,
                    numerator = self.number(r.numerator),
                    denominator = self.number(r.denominator),
                    pending = self.number(r.pending),
                    unknown = self.number(r.unknown),
                    conflicts = self.number(r.conflicts)
                )
            } else {
                format!(
                    "succeeded={} confirmed={} rate={fraction} sample_only={} pending={} unknown={} conflicts={}",
                    r.numerator, r.denominator, r.sample_only, r.pending, r.unknown, r.conflicts
                )
            };
            self.row("Request results", detail);
        }
        if o.tools.attempts > 0 {
            use agent_run_tracker::outcomes::Outcome;
            let n = |key| self.number(o.tools.results.get(&key).copied().unwrap_or(0));
            let detail = if self.pretty {
                msg!(
                    self.lang,
                    "outcome-tools",
                    attempts = self.number(o.tools.attempts),
                    confirmed = self.number(o.tools.confirmed),
                    polls = n(Outcome::NonterminalPoll),
                    ok = n(Outcome::Succeeded),
                    failed = n(Outcome::Failed),
                    cancelled = n(Outcome::Cancelled),
                    timeout = n(Outcome::TimedOut),
                    pending = n(Outcome::Pending),
                    unknown = n(Outcome::Unknown),
                    conflicts = n(Outcome::Conflict),
                    incomplete = n(Outcome::Incomplete)
                )
            } else {
                format!(
                    "attempts={} confirmed={} succeeded={} failed={} cancelled={} timed_out={} pending={} unknown={} conflicts={} incomplete={} nonterminal_poll={}",
                    o.tools.attempts,
                    o.tools.confirmed,
                    n(Outcome::Succeeded),
                    n(Outcome::Failed),
                    n(Outcome::Cancelled),
                    n(Outcome::TimedOut),
                    n(Outcome::Pending),
                    n(Outcome::Unknown),
                    n(Outcome::Conflict),
                    n(Outcome::Incomplete),
                    n(Outcome::NonterminalPoll)
                )
            };
            self.row("Tool results", detail);
        }
        let retries = &o.retries;
        if retries.run_redos.is_some()
            || retries.request_retries.is_some()
            || retries.tool_retries.is_some()
        {
            let n = |v: Option<usize>| v.map_or_else(|| self.unknown(), |i| self.number(i));
            let requests = n(retries.request_retries);
            let tools = n(retries.tool_retries);
            let runs = n(retries.run_redos);
            let overlap = self.optional(retries.intersection_tokens);
            let union = self.optional(retries.union_tokens);
            let detail = if self.pretty {
                msg!(
                    self.lang,
                    "outcome-retries",
                    requests = requests,
                    tools = tools,
                    runs = runs,
                    overlap = overlap,
                    union = union
                )
            } else {
                format!(
                    "requests={requests} tools={tools} run_redos={runs} intersection_tokens={overlap} union_tokens={union}"
                )
            };
            self.row("Retries", detail);
        }
    }

    fn activity(&mut self, s: &TaskSummary) {
        let members = &s.request_coverage;
        let count = members
            .exact_request_count
            .map(|n| self.number(n))
            .unwrap_or_else(|| self.paint(WARN, self.unknown()));
        let latency = if s.request_latency_known {
            "known"
        } else {
            "unknown"
        };
        if self.pretty {
            self.section(
                "Activity",
                msg!(
                    self.lang,
                    "without-commit",
                    runs = self.quantity(s.no_commit_runs, "run")
                ),
            );
            self.row(
                "Requests",
                msg!(
                    self.lang,
                    "request-total",
                    count = count,
                    observed = self.number(members.observed_request_count),
                    latency = self.lang.text(latency)
                ),
            );
        } else {
            let legacy = if s.request_count_known {
                self.number(s.single_model_requests)
            } else {
                self.unknown()
            };
            self.row("Requests", format!(
                "count={legacy} per_request_latency={latency} observed_request_count={} exact_request_count={count}",
                members.observed_request_count
            ));
        }
        if s.total_runs != 0 {
            let single = self.number(s.single_model_requests);
            let snapshots = self.number(s.cumulative_turn_snapshots);
            let turns = self.number(s.turn_usage_records);
            let summaries = self.number(s.run_level_usage_summaries);
            if self.pretty {
                let snapshots = self.quantity(s.cumulative_turn_snapshots, "snapshot");
                self.row(
                    "Records",
                    msg!(
                        self.lang,
                        "record-count",
                        single = single,
                        snapshots = snapshots,
                        turns = self.quantity(s.turn_usage_records, "turn-record"),
                        summaries = summaries
                    ),
                );
            } else {
                self.row(
                    "Records",
                    format!(
                        "single_request={single} snapshots={snapshots} turns={turns} run_level={summaries}"
                    ),
                );
            }
        }
        if s.run_api_duration_ms.is_some() || s.observed_run_api_duration_ms.is_some() {
            let exact = self.optional(s.run_api_duration_ms);
            let observed = self.optional(s.observed_run_api_duration_ms);
            if self.pretty {
                self.row(
                    "Run API",
                    msg!(
                        self.lang,
                        "api-duration",
                        exact = exact,
                        observed = observed
                    ),
                );
            } else {
                self.row(
                    "Run API",
                    format!("total_ms={exact} observed_ms={observed}"),
                );
            }
        }
        let cost_evidence = CostEvidence {
            estimated_cost_usd: s.estimated_cost_usd,
            observed_estimated_cost_usd: s.observed_estimated_cost_usd,
            cost_basis: s.cost_basis,
            cost_by_basis: s.cost_by_basis.clone(),
            pricelist_versions: s.pricelist_versions.clone(),
            pricelist: s.pricelist.clone(),
            pricing_gaps: s.pricing_gaps.clone(),
        };
        self.render_cost("Estimate", "Estimated cost", "", &cost_evidence, true);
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
                    msg!(
                        self.lang,
                        "cache-tokens",
                        read = read,
                        write = write,
                        reasoning = reasoning
                    ),
                );
            } else {
                self.row(
                    "Tokens",
                    format!("cache_read={read} cache_write={write} reasoning={reasoning}"),
                );
            }
        }
        self.models(&s.effort_distribution);
        self.hosted_evidence(&s.request_coverage, &s.model_evidence);
        let cumulative = self.metric_duration(&s.metric_coverage.tool_cumulative_time_ms);
        let active = self.metric_duration(&s.metric_coverage.tool_active_time_ms);
        if self.pretty {
            let calls = self.quantity(s.tool_logical_calls, "call");
            let attempts = self.quantity(s.tool_total_attempts, "attempt");
            self.row(
                "Tools",
                msg!(
                    self.lang,
                    "tool-duration",
                    calls = calls,
                    attempts = attempts,
                    cumulative = cumulative
                ),
            );
            self.row("", msg!(self.lang, "active-union", active = active));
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
