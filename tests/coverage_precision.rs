//! Compare real adapter output with independent, finite models of the
//! evidence in docs/architecture.md §§3.2 and 6.3. See also the report-only
//! duration cases in src/coverage/precision.rs.
#[path = "support/otlp.rs"]
mod otlp;
mod support;

use agent_run_tracker::adapters::claude_otlp::{self, OtlpFilter};
use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::schema::{EventEnvelope, EventPayload};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use support::{append, linked, message, repo_dir, run, started, started_under, task, temp};

// Use a clean JSONL rebuild as the comparison point for the whole public
// report, including every warning. Expected numbers come from the inputs,
// never from this rebuild. Exercise one-record batches and a replay on disk.
fn reports(events: &[EventEnvelope], tasks: &[u32]) -> Vec<TaskSummary> {
    let root = temp("precision");
    let mut by_run: BTreeMap<&str, Vec<EventEnvelope>> = BTreeMap::new();
    for event in events {
        by_run.entry(&event.run_id).or_default().push(event.clone());
    }
    for (id, rows) in by_run {
        append(&root, "demo", id, &rows).unwrap();
    }

    let query = |db: &TelemetryDb| {
        tasks
            .iter()
            .map(|&n| db.task_summary(&task(n)).unwrap())
            .collect::<Vec<_>>()
    };
    let mut rebuilt = TelemetryDb::open_in_memory().unwrap();
    rebuilt.load_repo_dir(&repo_dir(&root, "demo")).unwrap();
    let reference = query(&rebuilt);
    let reversed: Vec<_> = events.iter().rev().cloned().collect();
    for (name, rows) in [("forward", events), ("reverse", reversed.as_slice())] {
        let mut once = TelemetryDb::open_in_memory().unwrap();
        once.ingest_events(rows).unwrap();
        let batch = query(&once);
        if name == "forward" {
            assert_eq!(batch, reference, "one batch");
        } else {
            compare_reverse(batch.clone(), &reference);
        }
        let path = root.join(format!("{name}.sqlite"));
        {
            let mut incremental = TelemetryDb::open(&path).unwrap();
            for (index, event) in rows.iter().enumerate() {
                if index == rows.len() - 1 {
                    drop(incremental);
                    incremental = TelemetryDb::open(&path).unwrap();
                }
                incremental
                    .ingest_events(std::slice::from_ref(event))
                    .unwrap();
            }
            assert_eq!(query(&incremental), batch, "{name} individual records");
        }
        let mut reopened = TelemetryDb::open(&path).unwrap();
        assert_eq!(query(&reopened), batch, "{name} reopened");
        reopened.ingest_events(events).unwrap();
        assert_eq!(query(&reopened), batch, "{name} replayed");
    }
    fs::remove_dir_all(root).unwrap();
    for report in &reference {
        // Request latency is not a Run-level API reading.
        assert_eq!(report.observed_run_api_duration_ms, None);
        assert_eq!(report.run_api_duration_ms, None);
    }
    reference
}

// Only the extra permutation check allows a one-step f64 difference in
// the observed OTLP price. Within each order even the prices must match.
fn compare_reverse(mut reversed: Vec<TaskSummary>, reference: &[TaskSummary]) {
    assert_eq!(reversed.len(), reference.len());
    for (got, want) in reversed.iter_mut().zip(reference) {
        let mut want = want.clone();
        match (
            got.observed_estimated_cost_usd.take(),
            want.observed_estimated_cost_usd.take(),
        ) {
            (Some(a), Some(b)) if a != b => {
                eprintln!(
                    "OTLP reversed USD {a}, reference {b}, difference {:e}",
                    (a - b).abs()
                );
                assert_eq!(a.to_bits().abs_diff(b.to_bits()), 1);
            }
            (a, b) => assert_eq!(a, b),
        }
        assert_eq!(*got, want, "reverse order");
    }
}

fn gaps(report: &TaskSummary, code: &str) -> bool {
    report.coverage_warnings.iter().any(|w| w.contains(code))
}

fn check_unmeasured_cost(report: &TaskSummary) {
    assert_eq!(report.estimated_cost_usd, None);
    assert_eq!(report.observed_estimated_cost_usd, None);
}

#[test]
fn no_measurement_and_a_measured_zero_are_distinct() {
    let a = run(1);
    let b = run(2);
    let items = reports(
        &[
            started(&a),
            linked(&a, &task(1)),
            started(&b),
            linked(&b, &task(2)),
            support::reading(&b, "zero", 10, 0, 0),
        ],
        &[1, 2],
    );
    for (r, value) in items.iter().zip([None, Some(0)]) {
        assert_eq!(r.observed_input_tokens, value);
        assert_eq!(r.observed_output_tokens, value);
        assert_eq!(r.input_tokens, value);
        assert_eq!(r.output_tokens, value);
        assert_eq!(r.total_tokens, value);
        assert_eq!(r.cache_read_input_tokens, value);
        assert_eq!(r.cache_write_input_tokens, value);
        eprintln!(
            "Output {value:?}, inferred reasoning {:?}",
            r.reasoning_output_tokens
        );
        if let Some(n) = r.reasoning_output_tokens {
            assert_eq!(Some(n), value);
        }
        check_unmeasured_cost(r);
    }
}

fn claude_start(id: &str, parent: Option<&str>) -> EventEnvelope {
    let mut e = started_under(id, parent);
    if let EventPayload::RunStarted { harness_id, .. } = &mut e.payload {
        *harness_id = "anthropic/claude-code/cli".into();
    }
    e
}

fn request_gap(report: &TaskSummary, code: &str) {
    assert!(gaps(report, code), "{:?}", report.coverage_warnings);
    assert!(!report.request_count_known);
    assert_eq!(report.input_tokens, None);
    assert_eq!(report.output_tokens, None);
    assert_eq!(report.cache_read_input_tokens, None);
    assert_eq!(report.cache_write_input_tokens, None);
    assert_eq!(report.reasoning_output_tokens, None);
    assert_eq!(report.total_tokens, None);
    assert_eq!(report.estimated_cost_usd, None);
}

fn otlp_events(id: &str, raw: &str) -> Vec<EventEnvelope> {
    claude_otlp::parse(
        id,
        "prod",
        None,
        raw,
        &OtlpFilter {
            finalize: true,
            ..Default::default()
        },
    )
    .unwrap()
    .events
}

#[test]
fn otlp_delivery_and_the_engines_totals_are_separate_evidence() {
    let id = run(1);
    let mut events = vec![claude_start(&id, None), linked(&id, &task(1))];
    events.extend(otlp_events(&id, &otlp::fixture("session.otlp.jsonl")));
    let result = reports(&events, &[1]).pop().unwrap();
    request_gap(&result, "otel_delivery_unconfirmed");
    // Read the engine's independent accounting only after the import.
    let state: Value = serde_json::from_str(&otlp::fixture("cost-state.json")).unwrap();
    let sum = |key: &str| {
        state["modelUsage"]
            .as_object()
            .unwrap()
            .values()
            .map(|model| model[key].as_u64().unwrap())
            .sum::<u64>()
    };
    let input = sum("inputTokens") + sum("cacheReadInputTokens") + sum("cacheCreationInputTokens");
    assert_eq!(result.observed_input_tokens, Some(input));
    assert_eq!(result.observed_output_tokens, Some(sum("outputTokens")));
    let cost = state["totalCostUSD"].as_f64().unwrap();
    assert!((result.observed_estimated_cost_usd.unwrap() - cost).abs() < 1e-9);
}

// A subagent and a child Run may describe any common amount. Enumerate
// overlap, then add the parent's direct work and a separate root once.
// The transcript may omit other calls, so only minima can be asserted.
fn least_usage(own: u64, subagent: u64, child: u64, other: u64) -> u64 {
    (0..=subagent.min(child))
        .map(|shared| own + subagent + child - shared + other)
        .min()
        .unwrap()
}

#[test]
fn otlp_tree_compares_cost_independently_of_token_counts() {
    // Price the requests in exact quarters of a dollar. A parent's subagent
    // has the larger input, its child Run the larger output. Either, both
    // or neither may state a price.
    let dollars = |units: u64| units as f64 / 4.0;
    let requests = |id: &str, agent: Option<&str>, input: u64, price: Option<u64>| {
        let request = otlp::event(
            "api_request",
            id,
            0,
            0,
            json!({
                "request_id": format!("req-{id}"), "model":"claude", "agent_id":agent,
                "input_tokens":input, "output_tokens":3-input, "cache_read_tokens":0,
                "cache_creation_tokens":0, "cost_usd":price.map(dollars), "duration_ms":400
            }),
        );
        otlp_events(id, &otlp::line(&[request]))
    };
    let (p, c) = (run(1), run(2));
    for (sub, child) in [
        (None, None),
        (Some(0), None),
        (None, Some(1)),
        (Some(1), Some(3)),
        (Some(3), Some(1)),
    ] {
        let mut events = vec![
            claude_start(&p, None),
            linked(&p, &task(1)),
            claude_start(&c, Some(&p)),
            linked(&c, &task(1)),
        ];
        events.extend(requests(&p, Some("side"), 2, sub));
        events.extend(requests(&c, None, 1, child));
        let r = reports(&events, &[1]).pop().unwrap();
        request_gap(&r, "otel_delivery_unconfirmed");
        assert!(gaps(&r, "partial_subtree_coverage"));
        assert_eq!(r.observed_input_tokens, Some(least_usage(0, 2, 1, 0)));
        assert_eq!(r.observed_output_tokens, Some(least_usage(0, 1, 2, 0)));
        let cost = sub
            .or(child)
            .map(|_| dollars(least_usage(0, sub.unwrap_or(0), child.unwrap_or(0), 0)));
        assert_eq!(r.observed_estimated_cost_usd, cost);
    }
}

#[test]
fn transcript_trees_do_not_double_count_the_child() {
    let (p, c, other) = (run(1), run(2), run(3));
    for (sub, child) in [(1, 2), (2, 2), (3, 2)] {
        let subagent = support::Message {
            sidechain: true,
            ..message("side", 3, sub, 3)
        };
        let leaf = support::Message {
            session: "child",
            ..message("leaf", 6, child, 1)
        };
        let separate = support::Message {
            session: "other",
            ..message("root", 9, 3, 4)
        };
        let r = reports(
            &[
                claude_start(&p, None),
                linked(&p, &task(1)),
                message("own", 0, 1, 2).request(&p),
                subagent.request(&p),
                claude_start(&c, Some(&p)),
                linked(&c, &task(1)),
                leaf.request(&c),
                claude_start(&other, None),
                linked(&other, &task(1)),
                separate.request(&other),
            ],
            &[1],
        )
        .pop()
        .unwrap();
        request_gap(&r, "transcript_unrecorded_calls");
        assert!(gaps(&r, "partial_subtree_coverage"));
        assert_eq!(r.observed_input_tokens, Some(least_usage(1, sub, child, 3)));
        assert_eq!(r.observed_output_tokens, Some(least_usage(2, 3, 1, 4)));
        check_unmeasured_cost(&r);
    }
}

// §6.3 specifies monotonicity independently for each disclosed field.
// Try both reading orders and every possible starting value, including
// growth before capture when a thread resumed without a baseline.
fn possible_shares(
    values: [u64; 2],
    times: [Option<i64>; 2],
    resumed: bool,
    selected: u8,
) -> Vec<u64> {
    let mut possibilities = Vec::new();
    for (a, b) in [(0, 1), (1, 0)] {
        if values[a] > values[b] || matches!((times[a], times[b]), (Some(s), Some(t)) if s > t) {
            continue;
        }
        let last_base = if resumed { values[a] } else { 0 };
        for base in 0..=last_base {
            let mut total = 0;
            if selected & (1 << a) != 0 {
                total += values[a] - base;
            }
            if selected & (1 << b) != 0 {
                total += values[b] - values[a];
            }
            possibilities.push(total);
        }
    }
    possibilities
}

fn snapshot(
    id: &str,
    execution: usize,
    at: Option<i64>,
    resumed: bool,
    usage: Value,
) -> EventEnvelope {
    let mut turn = json!({"type":"turn.completed","model":"m","missing_initial_baseline":resumed,"usage":usage});
    if let Some(t) = at {
        turn["timestamp_ms"] = json!(t);
    }
    let thread = json!({"type":"thread.started","thread_id":"S"});
    parse_codex_jsonl(
        id,
        Some(&format!("exec-{execution}")),
        "prod",
        None,
        "1",
        &format!("{thread}\n{turn}\n"),
    )
    .unwrap()
    .remove(0)
}

#[derive(Default)]
struct CounterChecks {
    unknown: [usize; 2],
    missed: [usize; 2],
    shortfalls: [Vec<u64>; 2],
    unknown_totals: usize,
    missed_totals: usize,
    missed_reasoning: usize,
}

impl CounterChecks {
    fn compare(
        &mut self,
        r: &TaskSummary,
        selected: u8,
        [input, output]: [u64; 2],
        times: [Option<i64>; 2],
        resumed: bool,
    ) {
        check_unmeasured_cost(r);
        if selected == 3 {
            assert_eq!(gaps(r, "missing_initial_baseline"), resumed);
            assert_eq!(
                gaps(r, "ambiguous_counter_order"),
                times[0] == times[1] && (input == 2 || output == 1)
            );
        }
        assert_eq!(
            r.input_tokens.zip(r.output_tokens).map(|(a, b)| a + b),
            r.total_tokens
        );
        let mut total = Some(0);
        for (field, (values, observed, exact)) in [
            ([2, input], r.observed_input_tokens, r.input_tokens),
            ([1, output], r.observed_output_tokens, r.output_tokens),
        ]
        .into_iter()
        .enumerate()
        {
            let possible = possible_shares(values, times, resumed, selected);
            let lo = *possible.iter().min().unwrap();
            let proven = possible.iter().all(|v| *v == lo).then_some(lo);
            total = total.zip(proven).map(|(s, x)| s + x);
            // No category was reported. Only a proven zero whole
            // forces a value for its subsets.
            let subset = proven.filter(|&whole| whole == 0);
            if field == 0 {
                assert_eq!(r.cache_read_input_tokens, subset);
                assert_eq!(r.cache_write_input_tokens, subset);
            } else if r.reasoning_output_tokens != subset {
                assert_eq!((r.reasoning_output_tokens, subset), (None, Some(0)));
                self.missed_reasoning += 1;
            }
            let observed = observed.expect("both readings state this field");
            assert!(observed <= lo, "overestimate: {r:?}, allowed {possible:?}");
            if let Some(n) = exact {
                assert_eq!(observed, n);
                assert_eq!(Some(n), proven, "false exact: {r:?}, allowed {possible:?}");
            }
            if proven.is_none() {
                self.unknown[field] += 1;
            }
            if proven.is_some() && exact.is_none() {
                self.missed[field] += 1;
            }
            if observed < lo {
                self.shortfalls[field].push(lo - observed);
            }
            // Independently uncertain Run shares can still have a
            // fixed sum when the Task holds every possible owner.
            if observed < lo || exact != proven {
                assert_eq!(selected, 3);
                assert_eq!(values[0], values[1]);
                assert_eq!(times[0], times[1]);
                assert!(!resumed && gaps(r, "ambiguous_counter_order"), "{r:?}");
            }
        }
        if total.is_none() {
            self.unknown_totals += 1;
        }
        if r.total_tokens != total {
            assert!(r.total_tokens.is_none() && total.is_some() && selected == 3);
            self.missed_totals += 1;
        }
    }

    fn finish(self) {
        let Self {
            unknown,
            missed,
            shortfalls,
            unknown_totals,
            missed_totals,
            missed_reasoning,
        } = self;
        assert_eq!(unknown, [36, 36]);
        assert_eq!(unknown_totals, 42);
        // Upper limits on known precision losses. A tighter report can improve
        // these figures without changing what the independent histories prove.
        assert!(missed[0] <= 4 && missed[1] <= 4 && missed_totals <= 6 && missed_reasoning <= 4);
        for (losses, limit) in shortfalls.iter().zip([2, 1]) {
            assert!(losses.len() <= 4 && losses.iter().all(|&loss| loss <= limit));
        }
        eprintln!(
            "Codex (input, output): {unknown:?} indeterminate, {missed:?} missed exact, shortfalls {shortfalls:?}"
        );
        eprintln!(
            "Derived: {unknown_totals} indeterminate totals, {missed_totals} missed totals, {missed_reasoning} missed reasoning zeros"
        );
    }
}

#[test]
fn counter_precision_by_task_population() {
    let (a, b) = (run(1), run(2));
    let mut checks = CounterChecks::default();
    let usage = |input: u64, output: u64| json!({"input_tokens":input,"output_tokens":output});
    // Task IDs are bitmasks. Tasks 1 and 2 each see one candidate,
    // while Task 3 contains both.
    for resumed in [false, true] {
        for times in [[Some(10), Some(20)], [Some(10), Some(10)], [None, None]] {
            for [input, output] in [[2, 1], [2, 3], [3, 1], [3, 3]] {
                let events = [
                    started(&a),
                    linked(&a, &task(1)),
                    linked(&a, &task(3)),
                    started(&b),
                    linked(&b, &task(2)),
                    linked(&b, &task(3)),
                    snapshot(&a, 1, times[0], resumed, usage(2, 1)),
                    snapshot(&b, 2, times[1], resumed, usage(input, output)),
                ];
                let results = reports(&events, &[1, 2, 3]);
                for (selected, r) in (1..=3u8).zip(&results) {
                    checks.compare(r, selected, [input, output], times, resumed);
                }
            }
        }
    }
    checks.finish();
}

#[test]
fn different_thread_anchors_do_not_cancel_equal_values() {
    let (a, b) = (run(1), run(2));
    let r = reports(
        &[
            started(&a),
            linked(&a, &task(1)),
            support::thread_reading(&a, "A", "a", 10, 2, 1),
            started(&b),
            linked(&b, &task(1)),
            support::thread_reading(&b, "B", "b", 10, 2, 1),
        ],
        &[1],
    )
    .pop()
    .unwrap();
    assert_eq!(
        (r.observed_input_tokens, r.observed_output_tokens),
        (Some(4), Some(2))
    );
    assert_eq!(
        (r.input_tokens, r.output_tokens, r.total_tokens),
        (Some(4), Some(2), Some(6))
    );
    check_unmeasured_cost(&r);
}

#[test]
fn a_claude_partition_can_prove_more_than_the_two_input_totals() {
    let (p, c) = (run(1), run(2));
    // In a homogeneous Claude tree, a cache read cannot be the same
    // category as an uncached input. Compare both against a same-category
    // control with the very same totals.
    for cached in [0, 1] {
        let side = support::Message {
            sidechain: true,
            usage: Some(
                json!({"input_tokens":1-cached, "cache_read_input_tokens":cached,
                "cache_creation_input_tokens":0,"output_tokens":1}),
            ),
            ..message("side", 3, 1, 1)
        };
        let child = support::Message {
            session: "C",
            ..message("leaf", 6, 1, 1)
        };
        let r = reports(
            &[
                claude_start(&p, None),
                linked(&p, &task(1)),
                side.request(&p),
                claude_start(&c, Some(&p)),
                linked(&c, &task(1)),
                child.request(&c),
            ],
            &[1],
        )
        .pop()
        .unwrap();
        request_gap(&r, "transcript_unrecorded_calls");
        check_unmeasured_cost(&r);
        assert!(gaps(&r, "partial_subtree_coverage"));
        let category_bound = least_usage(0, 1 - cached, 1, 0) + least_usage(0, cached, 0, 0);
        let actual = r.observed_input_tokens.unwrap();
        assert!(actual >= 1 && actual <= category_bound);
        assert_eq!(r.observed_output_tokens, Some(1));
        eprintln!(
            "Claude partition: cache read {cached}, observed {actual}, category bound {category_bound}"
        );
    }
}

#[test]
fn known_counter_categories_and_independent_field_baselines() {
    let a = run(1);
    // A fresh reading certifies the first values of the input categories
    // and reasoning, but the first output value was different. Enumerate
    // how much output was already present before the resumed reading.
    for first in [1, 2] {
        let mut events = vec![started(&a), linked(&a, &task(1))];
        for (i, output) in [first, 3].into_iter().enumerate() {
            let usage = json!({
                "input_tokens":6,"cached_input_tokens":3,"cache_write_input_tokens":1,
                "output_tokens":output,"reasoning_output_tokens":1
            });
            events.push(snapshot(&a, i, Some(10 + i as i64), i == 0, usage));
        }
        let r = reports(&events, &[1]).pop().unwrap();
        assert!(gaps(&r, "missing_initial_baseline"));
        assert_eq!(
            (r.observed_input_tokens, r.input_tokens),
            (Some(6), Some(6))
        );
        assert_eq!(
            (r.cache_read_input_tokens, r.cache_write_input_tokens),
            (Some(3), Some(1))
        );
        assert_eq!(r.reasoning_output_tokens, Some(1));
        // The first growth must include the one proven reasoning token.
        let allowed: Vec<u64> = (0..=first)
            .filter(|&base| base < first)
            .map(|base| 3 - base)
            .collect();
        assert_eq!(r.observed_output_tokens, allowed.iter().min().copied());
        if let Some(n) = r.output_tokens {
            assert!(allowed.iter().all(|&value| value == n));
        }
        assert_eq!(r.total_tokens, r.output_tokens.map(|n| n + 6));
        check_unmeasured_cost(&r);
        eprintln!(
            "Codex first output {first}, possible totals {allowed:?}, exact {:?}",
            r.output_tokens
        );
    }
}
