//! Compare real adapter output with independent, finite models of the
//! evidence in docs/architecture.md §§3.2 and 6.3. See also the report-only
//! duration cases in src/coverage/precision.rs.
#[path = "support/otlp.rs"]
mod otlp;
mod support;

use agent_run_tracker::adapters::claude_otlp::{self, OtlpFilter};
use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::identity::{CLAUDE_OTLP, CLAUDE_TRANSCRIPT};
use agent_run_tracker::schema::{
    EventEnvelope, EventPayload, MetricMode,
    MetricScope::{self, RunSelf, RunTree},
};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use support::{append, linked, message, repo_dir, run, started, started_under, task, temp};

// CLI stdout cannot establish coverage of remote compactions. To keep
// testing *exact* counter attribution independently, also feed the same
// readings to the store as a synthetic, fully covered stream. Use positional
// record identities for this control. The Desktop adapter itself emits deltas.
fn covered_counter(events: &[EventEnvelope]) -> TelemetryDb {
    let mut control = events.to_vec();
    for (i, event) in control.iter_mut().enumerate() {
        support::cover_reading(event, i as u64);
    }
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&control).unwrap();
    db
}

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
    if reference.iter().all(|r| r.cumulative_turn_snapshots == 0) {
        return reference;
    }
    // Replay and rebuild above always exercise the unmodified adapter output.
    let covered = query(&covered_counter(events));
    // The finite models below still exercise both proven and missing origins.
    // For the ordinary CLI comparison, give the control the same lack of
    // launch evidence as stdout, including lines carrying an explicit false.
    let mut unknown = events.to_vec();
    for event in &mut unknown {
        if let EventPayload::RequestCompleted {
            counter_stream: Some(_),
            provenance,
            ..
        } = &mut event.payload
        {
            provenance.gap_reason = Some("missing_initial_baseline".into());
            provenance.completeness = agent_run_tracker::schema::Completeness::Partial;
        }
    }
    let without_origin = query(&covered_counter(&unknown));
    // An entirely undisclosed field stays unknown in the CLI report,
    // even when the fully covered control fills it with zero.
    let mut input = false;
    let mut output = false;
    for event in events {
        if let EventPayload::RequestCompleted { usage, .. } = &event.payload {
            input |= usage.input_tokens.is_some()
                || usage.cache_read_input_tokens.is_some()
                || usage.cache_write_input_tokens.is_some();
            output |= usage.output_tokens.is_some() || usage.reasoning_output_tokens.is_some();
        }
    }
    for (cli, control) in reference.iter().zip(&without_origin) {
        assert_eq!(
            cli.observed_input_tokens,
            control.observed_input_tokens.filter(|_| input)
        );
        assert_eq!(
            cli.observed_output_tokens,
            control.observed_output_tokens.filter(|_| output)
        );
        if cli.cumulative_turn_snapshots > 0 {
            request_gap(cli, "codex_compaction_unverified");
        }
    }
    covered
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
                // The new field repeats this same bound. Require an exact
                // match to its own order before comparing everything else.
                use agent_run_tracker::store::metrics::Estimate;
                let price = &mut got.metric_coverage.estimated_cost_usd.estimate;
                assert_eq!(*price, Estimate::LowerBound(a));
                assert_eq!(
                    want.metric_coverage.estimated_cost_usd.estimate,
                    Estimate::LowerBound(b)
                );
                *price = Estimate::LowerBound(b);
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
        assert_eq!(r.reasoning_output_tokens, value);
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

fn engine_totals() -> (u64, u64, f64) {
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
    let cost = state["totalCostUSD"].as_f64().unwrap();
    (input, sum("outputTokens"), cost)
}

#[test]
fn otlp_delivery_and_the_engines_totals_are_separate_evidence() {
    let id = run(1);
    let mut events = vec![claude_start(&id, None), linked(&id, &task(1))];
    events.extend(otlp_events(&id, &otlp::fixture("session.otlp.jsonl")));
    let result = reports(&events, &[1]).pop().unwrap();
    request_gap(&result, "otel_delivery_unconfirmed");
    let (input, output, cost) = engine_totals();
    assert_eq!(result.observed_input_tokens, Some(input));
    assert_eq!(result.observed_output_tokens, Some(output));
    assert!((result.observed_estimated_cost_usd.unwrap() - cost).abs() < 1e-9);
}

#[test]
fn recorded_subagent_requests_and_an_independent_child_both_count() {
    let (p, c) = (run(1), run(2));
    let mut events = vec![
        claude_start(&p, None),
        linked(&p, &task(1)),
        claude_start(&c, Some(&p)),
        linked(&c, &task(1)),
    ];
    let recorded = otlp_events(&p, &otlp::fixture("session.otlp.jsonl"));
    assert!(recorded.iter().any(|e| matches!(&e.payload,
        EventPayload::RequestCompleted { provenance, .. } if provenance.scope == RunTree
    )));
    events.extend(recorded);
    let child = otlp::event(
        "api_request",
        "child",
        0,
        0,
        json!({
            "request_id":"independent-child", "model":"claude",
            "input_tokens":1, "output_tokens":2, "cache_read_tokens":0,
            "cache_creation_tokens":0, "cost_usd":0.25
        }),
    );
    events.extend(otlp_events(&c, &otlp::line(&[child])));
    let result = reports(&events, &[1]).pop().unwrap();
    request_gap(&result, "otel_delivery_unconfirmed");
    assert!(!gaps(&result, "partial_subtree_coverage"));
    let (input, output, cost) = engine_totals();
    assert_eq!(result.single_model_requests, 8);
    assert_eq!(result.observed_input_tokens, Some(input + 1));
    assert_eq!(result.observed_output_tokens, Some(output + 2));
    assert!((result.observed_estimated_cost_usd.unwrap() - (cost + 0.25)).abs() < 1e-9);
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Native<'a> {
    Message(&'a str),
    Request(&'a str),
}

// The fixture supplies the native identity, scope, input (all categories),
// output and optional USD. These cases use exact binary fractions for prices.
type Delta<'a> = (Native<'a>, MetricScope, u64, u64, Option<f64>);

// Check that the generated evidence really is one delta per named request.
// A Run-local request_id would make a cross-Run duplicate look distinct.
// Scope only locates a request. Even a subagent's delta is a single charge.
fn check_distinct_requests(events: &[EventEnvelope], deltas: &[Delta<'_>], gap: &str) {
    let mut delivered = BTreeMap::new();
    for event in events {
        let EventPayload::RequestCompleted {
            native_message_id,
            provenance,
            usage,
            cost_usd,
            ..
        } = &event.payload
        else {
            continue;
        };
        assert_eq!(provenance.metric_mode, MetricMode::Delta);
        let id = match (
            provenance.source.as_str(),
            native_message_id.as_deref(),
            event.native_event_id.as_deref(),
        ) {
            (CLAUDE_TRANSCRIPT, Some(id), None) => Native::Message(id),
            (CLAUDE_OTLP, None, Some(id)) => Native::Request(id),
            other => panic!("unexpected request identity {other:?}"),
        };
        let input = usage.uncached_input_tokens.unwrap()
            + usage.cache_read_input_tokens.unwrap()
            + usage.cache_write_input_tokens.unwrap();
        let record = (
            provenance.scope,
            input,
            usage.output_tokens.unwrap(),
            *cost_usd,
        );
        assert!(delivered.insert(id, record).is_none(), "duplicate {id:?}");
    }

    // Compute the minimum from the source inputs, independently of the
    // adapter's normalized usage and the report's parent/child aggregation.
    let (mut input, mut output, mut usd) = (0, 0, None);
    for &(id, scope, i, o, price) in deltas {
        assert_eq!(delivered.remove(&id), Some((scope, i, o, price)), "{id:?}");
        input += i;
        output += o;
        if let Some(price) = price {
            usd = Some(usd.unwrap_or(0.0) + price);
        }
    }
    assert!(delivered.is_empty(), "unexpected requests {delivered:?}");

    let r = reports(events, &[1]).pop().unwrap();
    request_gap(&r, gap);
    assert_eq!(r.single_model_requests, deltas.len());
    assert_eq!(r.run_level_usage_summaries, 0);
    assert_eq!(r.cumulative_turn_snapshots, 0);
    let actual = (
        r.observed_input_tokens.unwrap(),
        r.observed_output_tokens.unwrap(),
        r.observed_estimated_cost_usd,
    );
    assert_eq!(actual, (input, output, usd), "{deltas:?}");
    assert!(!gaps(&r, "partial_subtree_coverage"), "{deltas:?}");
}

#[test]
fn replay_is_idempotent_and_the_same_native_request_cannot_move_between_runs() {
    let (p, c) = (run(1), run(2));
    let log = otlp::line(&[otlp::event(
        "api_request",
        "session",
        0,
        0,
        json!({
            "request_id":"same", "model":"claude", "input_tokens":2, "output_tokens":1,
            "cache_read_tokens":0, "cache_creation_tokens":0, "cost_usd":0.25,
        }),
    )]);
    let msg = message("same", 0, 2, 1);
    for (first, second) in [
        (otlp_events(&p, &log), otlp_events(&c, &log)),
        (vec![msg.request(&p)], vec![msg.request(&c)]),
    ] {
        let root = temp("precision-owner");
        append(
            &root,
            "demo",
            &p,
            &[claude_start(&p, None), linked(&p, &task(1))],
        )
        .unwrap();
        append(
            &root,
            "demo",
            &c,
            &[claude_start(&c, Some(&p)), linked(&c, &task(1))],
        )
        .unwrap();
        assert_eq!(append(&root, "demo", &p, &first).unwrap().written, 1);
        let replay = append(&root, "demo", &p, &first).unwrap();
        assert_eq!((replay.written, replay.skipped_duplicates), (0, 1));
        let err = append(&root, "demo", &c, &second).unwrap_err();
        assert!(err.contains("record_owned_by_other_run"), "{err}");
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn otlp_tree_compares_cost_independently_of_token_counts() {
    let requests = |id: &str, native: &str, agent: Option<&str>, input: u64, price: Option<f64>| {
        let request = otlp::event(
            "api_request",
            id,
            0,
            0,
            json!({
                "request_id":native, "model":"claude", "agent_id":agent,
                "input_tokens":input, "output_tokens":3-input, "cache_read_tokens":0,
                "cache_creation_tokens":0, "cost_usd":price, "duration_ms":400
            }),
        );
        otlp_events(id, &otlp::line(&[request]))
    };
    let (p, c) = (run(1), run(2));
    let (side, leaf) = (format!("req-{p}"), format!("req-{c}"));
    for (sub, child) in [
        (None, None),
        (Some(0.0), None),
        (None, Some(0.25)),
        (Some(0.25), Some(0.75)),
        (Some(0.75), Some(0.25)),
    ] {
        let mut events = vec![
            claude_start(&p, None),
            linked(&p, &task(1)),
            claude_start(&c, Some(&p)),
            linked(&c, &task(1)),
        ];
        events.extend(requests(&p, &side, Some("side"), 2, sub));
        events.extend(requests(&c, &leaf, None, 1, child));
        check_distinct_requests(
            &events,
            &[
                (Native::Request(&side), RunTree, 2, 1, sub),
                (Native::Request(&leaf), RunSelf, 1, 2, child),
            ],
            "otel_delivery_unconfirmed",
        );
    }
}

#[test]
fn transcript_adds_each_distinct_message_across_the_forest() {
    let (p, c, other) = (run(1), run(2), run(3));
    for sub in [1, 2, 3] {
        let subagent = support::Message {
            sidechain: true,
            ..message("side", 3, sub, 3)
        };
        let leaf = support::Message {
            session: "child",
            ..message("leaf", 6, 2, 1)
        };
        let separate = support::Message {
            session: "other",
            ..message("root", 9, 3, 4)
        };
        check_distinct_requests(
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
            &[
                (Native::Message("own"), RunSelf, 1, 2, None),
                (Native::Message("side"), RunTree, sub, 3, None),
                (Native::Message("leaf"), RunSelf, 2, 1, None),
                (Native::Message("root"), RunSelf, 3, 4, None),
            ],
            "transcript_unrecorded_calls",
        );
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
    unknown_totals: usize,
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
            } else {
                assert_eq!(r.reasoning_output_tokens, subset);
            }
            assert_eq!(
                observed,
                Some(lo),
                "field {field}: {r:?}, allowed {possible:?}"
            );
            assert_eq!(exact, proven, "field {field}: {r:?}, allowed {possible:?}");
            self.unknown[field] += usize::from(proven.is_none());
        }
        assert_eq!(r.total_tokens, total);
        self.unknown_totals += usize::from(total.is_none());
    }

    fn finish(self) {
        assert_eq!(self.unknown, [36, 36]);
        assert_eq!(self.unknown_totals, 42);
        eprintln!(
            "Codex: 72 CLI lower bounds and fully covered controls, {:?} indeterminate counter fields, {} indeterminate counter totals",
            self.unknown, self.unknown_totals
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
fn joint_counter_growth_needs_every_candidate_but_not_every_reader() {
    use agent_run_tracker::store::breakdown::By;
    let mut events = Vec::new();
    // Three earliest Runs, including an untimed reader, and a later one.
    // Task 1 lacks a candidate. Task 2 lacks only the later reader.
    for (i, time) in [Some(10), None, Some(10), Some(20)].into_iter().enumerate() {
        let id = run(i as u8 + 1);
        events.push(started(&id));
        if i != 1 {
            events.push(linked(&id, &task(1)));
        }
        if i != 3 {
            events.push(linked(&id, &task(2)));
        }
        let usage = json!({"input_tokens":2,"output_tokens":1,"cached_input_tokens":1,"reasoning_output_tokens":1});
        events.push(snapshot(&id, i, time, false, usage.clone()));
        if i == 0 {
            events.push(snapshot(&id, 5, time, false, usage));
        }
    }
    let r = reports(&events, &[1, 2]);
    assert_eq!(
        (r[0].observed_input_tokens, r[0].observed_output_tokens),
        (Some(0), Some(0))
    );
    assert_eq!(
        (r[0].input_tokens, r[0].output_tokens, r[0].total_tokens),
        (None, None, None)
    );
    let joint = &r[1];
    assert_eq!(
        (joint.observed_input_tokens, joint.observed_output_tokens),
        (Some(2), Some(1))
    );
    assert_eq!(
        (joint.input_tokens, joint.output_tokens, joint.total_tokens),
        (Some(2), Some(1), Some(3))
    );
    assert_eq!(
        (joint.cache_read_input_tokens, joint.reasoning_output_tokens),
        (Some(1), Some(1))
    );
    assert!(joint.uncertain_coverage && gaps(joint, "ambiguous_counter_order"));

    let db = covered_counter(&events);
    for run in db.run_details(&task(2), None).unwrap() {
        assert_eq!(run.direct.tokens.exact.total_tokens, None);
        assert_eq!(run.direct.tokens.observed.unwrap().total_tokens, Some(0));
        assert!(run.direct.models.iter().all(|m| m.tokens.is_none()));
    }
    let split = db.task_breakdown(&task(2), By::All, false).unwrap();
    assert_eq!(split.amount.tokens, Some(3));
    let models = &split.by["model"];
    assert_eq!(
        (models.attributed_tokens, models.unattributed_tokens),
        (Some(0), Some(3))
    );
    assert!(models.groups.iter().all(|g| g.amount.tokens.is_none()));
}

#[test]
fn joint_growth_counts_only_the_selected_increments_of_one_stream() {
    let (a, b, c) = (run(1), run(2), run(3));
    let reading = |id: &str, execution, n| {
        snapshot(
            id,
            execution,
            None,
            false,
            json!({"input_tokens":n, "output_tokens":1}),
        )
    };
    // The input increments are 2 (A/B) and 3 (B/C). The output needs
    // A/B/C. Neither pair can use the other increment, even in this stream.
    let events = [
        started(&a),
        linked(&a, &task(1)),
        linked(&a, &task(3)),
        started(&b),
        linked(&b, &task(1)),
        linked(&b, &task(2)),
        linked(&b, &task(3)),
        started(&c),
        linked(&c, &task(2)),
        linked(&c, &task(3)),
        reading(&a, 1, 2),
        reading(&b, 2, 2),
        reading(&b, 3, 5),
        reading(&c, 4, 5),
    ];
    let r = reports(&events, &[1, 2, 3]);
    for (row, input) in r[..2].iter().zip([2, 3]) {
        assert_eq!(
            (row.observed_input_tokens, row.observed_output_tokens),
            (Some(input), Some(0))
        );
        assert_eq!(
            (row.input_tokens, row.output_tokens, row.total_tokens),
            (None, None, None)
        );
    }
    assert_eq!(
        (r[2].input_tokens, r[2].output_tokens, r[2].total_tokens),
        (Some(5), Some(1), Some(6))
    );
}

#[test]
fn joint_output_does_not_add_a_reasoning_bound_twice() {
    let (a, b) = (run(1), run(2));
    // Only A can be first to disclose reasoning. The untimed reading
    // and B can both be first to disclose output. Swapping A's IDs can
    // put its reasoning lower bound on either record.
    for [x, y] in [[1, 2], [2, 1]] {
        let events = [
            started(&a),
            linked(&a, &task(1)),
            started(&b),
            linked(&b, &task(1)),
            snapshot(
                &a,
                x,
                None,
                false,
                json!({"output_tokens":2, "reasoning_output_tokens":1}),
            ),
            snapshot(&a, y, Some(10), false, json!({"reasoning_output_tokens":1})),
            snapshot(
                &b,
                3,
                Some(20),
                false,
                json!({"output_tokens":2, "reasoning_output_tokens":1}),
            ),
        ];
        let r = reports(&events, &[1]).pop().unwrap();
        assert_eq!(r.reasoning_output_tokens, Some(1));
        assert_eq!(r.observed_output_tokens, Some(2), "{x}, {y}");
        assert_eq!(r.output_tokens, Some(2));
    }
}

#[test]
fn joint_growth_does_not_close_other_unknown_increments() {
    let (a, b) = (run(1), run(2));
    let events = [
        started(&a),
        linked(&a, &task(1)),
        started(&b),
        linked(&b, &task(1)),
        snapshot(
            &a,
            1,
            Some(10),
            true,
            json!({"input_tokens":4,"output_tokens":1}),
        ),
        snapshot(
            &a,
            2,
            Some(20),
            false,
            json!({"input_tokens":7,"output_tokens":3}),
        ),
        snapshot(
            &b,
            3,
            Some(20),
            false,
            json!({"input_tokens":7,"output_tokens":3}),
        ),
    ];
    let r = reports(&events, &[1]).pop().unwrap();
    assert!(gaps(&r, "missing_initial_baseline"));
    assert_eq!(
        (r.observed_input_tokens, r.observed_output_tokens),
        (Some(3), Some(2))
    );
    assert_eq!(
        (r.input_tokens, r.output_tokens, r.total_tokens),
        (None, None, None)
    );
}

#[test]
fn joint_growth_checks_omissions_separately_for_each_field() {
    let (a, b, c) = (run(1), run(2), run(3));
    // C could have consumed the input without reporting it. Its output
    // reading is zero, so only A and B can own the output increment.
    let both = json!({"input_tokens":2,"output_tokens":1});
    let events = [
        started(&a),
        linked(&a, &task(1)),
        started(&b),
        linked(&b, &task(1)),
        started(&c),
        linked(&c, &task(2)),
        snapshot(&a, 1, Some(10), false, both.clone()),
        snapshot(&b, 2, Some(10), false, both),
        snapshot(&c, 3, Some(10), false, json!({"output_tokens":0})),
    ];
    let r = reports(&events, &[1]).pop().unwrap();
    assert!(gaps(&r, "undisclosed_field_growth"));
    assert_eq!(
        (r.observed_input_tokens, r.observed_output_tokens),
        (Some(0), Some(1))
    );
    assert_eq!(
        (r.input_tokens, r.output_tokens, r.total_tokens),
        (None, Some(1), None)
    );
}

fn check_joint_totals(events: &[EventEnvelope], lower: u64, exact: Option<u64>, conflict: bool) {
    use agent_run_tracker::store::breakdown::By;

    let r = reports(events, &[1]).pop().unwrap();
    assert_eq!(r.input_tokens, Some(4));
    assert_eq!(r.output_tokens, exact);
    assert_eq!(r.total_tokens, exact.map(|n| n + 4));
    assert_eq!(r.observed_output_tokens, Some(lower));
    assert_eq!(gaps(&r, "usage_field_conflict"), conflict);

    let db = covered_counter(events);
    let split = db.task_breakdown(&task(1), By::All, false).unwrap();
    assert_eq!(split.amount.tokens, r.total_tokens);
    assert_eq!(
        split.amount.observed_tokens,
        exact.is_none().then_some(lower + 4)
    );
    assert_eq!(split.warnings.contains("usage_field_conflict"), conflict);
}

#[test]
fn joint_growth_checks_the_subset_in_each_increment() {
    let (a, b) = (run(1), run(2));
    // The first two output tokens cannot cover reasoning in the next
    // increment, whether that increment has one possible owner or two.
    for (owners, output) in [(2, 3), (1, 3), (2, 4)] {
        let first = json!({"input_tokens":2,"output_tokens":2,"reasoning_output_tokens":0});
        let next = json!({"input_tokens":4,"output_tokens":output,"reasoning_output_tokens":2});
        let mut events = vec![
            started(&a),
            linked(&a, &task(1)),
            started(&b),
            linked(&b, &task(1)),
            snapshot(&a, 1, Some(10), false, first.clone()),
            snapshot(&b, 2, Some(10), false, first),
            snapshot(&a, 3, Some(20), false, next.clone()),
        ];
        if owners == 2 {
            events.push(snapshot(&b, 4, Some(20), false, next));
        }
        check_joint_totals(&events, 4, (output == 4).then_some(4), output == 3);
    }
}

#[test]
fn joint_growth_cannot_hide_a_conflict_behind_an_omitted_subset() {
    let (a, b, c) = (run(1), run(2), run(3));
    let first = json!({"input_tokens":2,"output_tokens":2,"reasoning_output_tokens":0});
    let next = json!({"input_tokens":4,"output_tokens":3,"reasoning_output_tokens":2});
    // C could hold some reasoning. Ownership cannot change the two
    // cumulative readings that bound growth of the entire stream.
    let events = [
        started(&a),
        linked(&a, &task(1)),
        started(&b),
        linked(&b, &task(1)),
        started(&c),
        linked(&c, &task(2)),
        snapshot(&a, 1, Some(10), false, first.clone()),
        snapshot(&b, 2, Some(10), false, first),
        snapshot(
            &c,
            3,
            Some(15),
            false,
            json!({"input_tokens":2,"output_tokens":2}),
        ),
        snapshot(&a, 4, Some(20), false, next.clone()),
        snapshot(&b, 5, Some(20), false, next),
    ];
    check_joint_totals(&events, 3, None, true);
}

#[test]
fn joint_growth_needs_a_boundary_before_adding_reasoning() {
    let (a, b) = (run(1), run(2));
    // Only the final reading discloses reasoning. Both reasoning tokens
    // may already be included in the first two output tokens.
    let first = json!({"input_tokens":2,"output_tokens":2});
    let next = json!({"input_tokens":4,"output_tokens":3,"reasoning_output_tokens":2});
    let events = [
        started(&a),
        linked(&a, &task(1)),
        started(&b),
        linked(&b, &task(1)),
        snapshot(&a, 1, Some(10), false, first.clone()),
        snapshot(&b, 2, Some(10), false, first),
        snapshot(&a, 3, Some(20), false, next.clone()),
        snapshot(&b, 4, Some(20), false, next),
    ];
    check_joint_totals(&events, 3, Some(3), false);
}

#[test]
fn joint_growth_adds_only_reasoning_after_the_shared_output() {
    let (a, b, c) = (run(1), run(2), run(3));
    // C reports a cumulative three. The reasoning already present at
    // the first output reading is part of those two tokens.
    for (prefix, output, second_time) in [
        (0, None, 10),
        (1, None, 10),
        (0, Some(5), 10),
        (0, None, 11),
    ] {
        let first = json!({"input_tokens":2,"output_tokens":2,"reasoning_output_tokens":prefix});
        let mut next = json!({"input_tokens":4,"reasoning_output_tokens":3});
        if let Some(n) = output {
            next["output_tokens"] = json!(n);
        }
        let events = [
            started(&a),
            linked(&a, &task(1)),
            started(&b),
            linked(&b, &task(1)),
            started(&c),
            linked(&c, &task(1)),
            snapshot(&a, 1, Some(10), false, first.clone()),
            snapshot(&b, 2, Some(second_time), false, first),
            snapshot(&c, 3, Some(20), false, next),
        ];
        check_joint_totals(&events, 2 + (3 - prefix), output, false);
    }
}

#[test]
fn joint_growth_treats_each_cache_category_as_a_subset_of_input() {
    let (a, b) = (run(1), run(2));
    // Both categories can describe the same two input tokens. The first
    // two tokens contain neither, so they cannot cover this later growth.
    for input in [Some(3), Some(4), None] {
        let first = json!({"input_tokens":2,"cached_input_tokens":0,"cache_write_input_tokens":0});
        let mut next = json!({"cached_input_tokens":2,"cache_write_input_tokens":2});
        if let Some(n) = input {
            next["input_tokens"] = json!(n);
        }
        let events = [
            started(&a),
            linked(&a, &task(1)),
            started(&b),
            linked(&b, &task(1)),
            snapshot(&a, 1, Some(10), false, first.clone()),
            snapshot(&b, 2, Some(10), false, first),
            snapshot(&a, 3, Some(20), false, next.clone()),
            snapshot(&b, 4, Some(20), false, next),
        ];
        let r = reports(&events, &[1]).pop().unwrap();
        assert_eq!(r.cache_read_input_tokens, Some(2));
        assert_eq!(r.cache_write_input_tokens, Some(2));
        assert_eq!(r.observed_input_tokens, Some(4));
        assert_eq!(r.input_tokens, input.filter(|&n| n == 4));
        assert_eq!(gaps(&r, "usage_field_conflict"), input == Some(3));
    }
}

#[test]
fn zero_output_lower_bound_keeps_reasoning_unknown() {
    let id = run(1);
    let events = [
        started(&id),
        linked(&id, &task(1)),
        snapshot(
            &id,
            1,
            Some(10),
            true,
            json!({"input_tokens":9, "output_tokens":4}),
        ),
    ];
    let r = reports(&events, &[1]).pop().unwrap();
    assert!(gaps(&r, "missing_initial_baseline"));
    assert_eq!(r.observed_output_tokens, Some(0));
    assert_eq!((r.output_tokens, r.reasoning_output_tokens), (None, None));
    assert_eq!(r.total_tokens, None);

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&events).unwrap();
    let details = db.run_details(&task(1), None).unwrap();
    let row = &details[0].direct;
    assert!(row.missing_initial_baseline);
    assert_eq!(row.tokens.exact.output_tokens, None);
    assert_eq!(row.tokens.exact.reasoning_output_tokens, None);
    let observed = row.tokens.observed.as_ref().unwrap();
    assert_eq!(observed.output_tokens, Some(0));
    assert_eq!(observed.reasoning_output_tokens, None);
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
fn distinct_messages_add_even_when_their_input_categories_match() {
    let (p, c) = (run(1), run(2));
    // Vary only the sidechain input category. Both messages are distinct
    // in either case, including when their usage is identical.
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
        check_distinct_requests(
            &[
                claude_start(&p, None),
                linked(&p, &task(1)),
                side.request(&p),
                claude_start(&c, Some(&p)),
                linked(&c, &task(1)),
                child.request(&c),
            ],
            &[
                (Native::Message("side"), RunTree, 1, 1, None),
                (Native::Message("leaf"), RunSelf, 1, 1, None),
            ],
            "transcript_unrecorded_calls",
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
        let minimum = *allowed.iter().min().unwrap();
        let exact = allowed.iter().all(|&n| n == minimum).then_some(minimum);
        assert_eq!(r.observed_output_tokens, Some(minimum));
        assert_eq!(r.output_tokens, exact, "first output {first}");
        assert_eq!(r.total_tokens, exact.map(|n| n + 6));
        assert_eq!(gaps(&r, "已根据推理量"), exact.is_some());
        check_unmeasured_cost(&r);

        let db = covered_counter(&events);
        let rows = db.run_details(&task(1), None).unwrap();
        let detail = &rows[0].direct;
        assert!(detail.missing_initial_baseline);
        assert_eq!(detail.tokens.exact.output_tokens, exact);
        assert_eq!(detail.tokens.exact.total_tokens, exact.map(|n| n + 6));
        assert_eq!(detail.tokens.exact.reasoning_output_tokens, Some(1));
        eprintln!(
            "Codex first output {first}, possible totals {allowed:?}, exact {:?}",
            r.output_tokens
        );
    }
}

#[test]
fn doctor_and_task_use_the_same_corrected_counter_gaps() {
    let a = run(1);
    for ids in [[1, 2], [2, 1]] {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[
            started(&a),
            linked(&a, &task(1)),
            snapshot(
                &a,
                ids[0],
                None,
                true,
                json!({"output_tokens":2,"reasoning_output_tokens":2}),
            ),
            snapshot(
                &a,
                ids[1],
                None,
                false,
                json!({"output_tokens":3,"reasoning_output_tokens":2}),
            ),
        ])
        .unwrap();
        let report = db.task_summary(&task(1)).unwrap();
        let doctor = db.doctor_report().unwrap();
        assert_eq!(doctor.metric_coverage, report.metric_coverage);
        let reason = &report.runs[0].gap_reason;
        assert!(!reason.as_deref().unwrap().contains("usage_field_conflict"));
        assert_eq!(&doctor.completeness_gaps[0].gap_reason, reason);
    }
}

#[test]
fn equal_reasoning_groups_do_not_depend_on_execution_ids() {
    let a = run(1);
    for time in [None, Some(10)] {
        for (first, reasoning, expected, lower) in
            [(1, 1, Some(3), 3), (2, 1, None, 2), (2, 2, Some(3), 3)]
        {
            let mut baseline = None;
            // Exchange the two execution identities without changing the
            // measured values. Either record can sort first within the Run.
            for ids in [[1, 2], [2, 1]] {
                let reading = |i: usize, output: u64| {
                    snapshot(
                        &a,
                        ids[i],
                        time,
                        i == 0,
                        json!({
                            "input_tokens":6, "output_tokens":output, "reasoning_output_tokens":reasoning
                        }),
                    )
                };
                let events = [
                    started(&a),
                    linked(&a, &task(1)),
                    reading(0, first),
                    reading(1, 3),
                ];
                let r = reports(&events, &[1]).pop().unwrap();
                assert!(gaps(&r, "missing_initial_baseline"));
                assert_eq!(
                    r.observed_output_tokens,
                    Some(lower),
                    "{time:?} {ids:?} {first}/{reasoning}"
                );
                assert_eq!(r.output_tokens, expected);
                assert_eq!(r.total_tokens, expected.map(|n| n + 6));
                assert_eq!(r.reasoning_output_tokens, Some(reasoning));
                let db = covered_counter(&events);
                let rows = db.run_details(&task(1), None).unwrap();
                let detail = &rows[0].direct.tokens;
                assert_eq!(detail.exact.output_tokens, expected);
                assert_eq!(detail.exact.total_tokens, r.total_tokens);
                assert_eq!(detail.exact.reasoning_output_tokens, Some(reasoning));
                assert!(!gaps(&r, "usage_field_conflict"));
                if let Some(expected) = &baseline {
                    assert_eq!(&(r, rows), expected);
                } else {
                    baseline = Some((r, rows));
                }
            }
        }
    }
}

#[test]
fn repeated_first_output_can_omit_reasoning_on_either_record() {
    let a = run(1);
    for times in [
        [Some(10), Some(20), Some(30)],
        [None; 3],
        [Some(10), None, Some(30)],
        [Some(10); 3],
    ] {
        // Either duplicate can represent output. The later, larger
        // reading can also be chosen to represent the reasoning prefix.
        for ids in [[1, 2, 3], [2, 1, 3], [3, 2, 1]] {
            let reading = |i: usize, output| {
                let mut usage = json!({"input_tokens":6, "output_tokens":output});
                if i != 1 {
                    usage["reasoning_output_tokens"] = json!(1);
                }
                snapshot(&a, ids[i], times[i], i < 2, usage)
            };
            for (first, output, lower) in [(1, Some(3), 3), (2, None, 2)] {
                let events = [
                    started(&a),
                    linked(&a, &task(1)),
                    reading(0, first),
                    reading(1, first),
                    reading(2, 3),
                ];
                let r = reports(&events, &[1]).pop().unwrap();
                assert_eq!(r.output_tokens, output, "{times:?} {ids:?} first={first}");
                assert_eq!(r.observed_output_tokens, Some(lower));
                assert_eq!(r.total_tokens, output.map(|n| n + 6));
                assert_eq!(r.reasoning_output_tokens, Some(1));
                assert!(gaps(&r, "missing_initial_baseline"));
                assert!(!gaps(&r, "usage_field_conflict"));
            }
        }
    }
}

#[test]
fn repeated_first_output_rejects_contradictory_reasoning_counts() {
    let a = run(1);
    let reading = |i, output, reasoning| {
        snapshot(
            &a,
            i,
            None,
            i < 3,
            json!({
                "input_tokens":6, "output_tokens":output, "reasoning_output_tokens":reasoning
            }),
        )
    };
    // The same cumulative output cannot contain both one and zero
    // reasoning tokens. A disclosed zero differs from an omitted field.
    let events = [
        started(&a),
        linked(&a, &task(1)),
        reading(1, 1, 1),
        reading(2, 1, 0),
        reading(3, 3, 1),
    ];
    let r = reports(&events, &[1]).pop().unwrap();
    assert_eq!((r.output_tokens, r.total_tokens), (None, None));
}

#[test]
fn an_ambiguous_reasoning_group_cannot_supply_another_runs_output() {
    let (a, b) = (run(1), run(2));
    for time in [None, Some(10)] {
        let events = [
            started(&a),
            linked(&a, &task(1)),
            snapshot(
                &a,
                1,
                time,
                true,
                json!({"output_tokens":1,"reasoning_output_tokens":1}),
            ),
            started(&b),
            linked(&b, &task(2)),
            snapshot(
                &b,
                2,
                time,
                false,
                json!({"output_tokens":3,"reasoning_output_tokens":1}),
            ),
        ];
        let rows = reports(&events, &[1, 2]);
        assert!(gaps(&rows[0], "ambiguous_counter_order"));
        assert_eq!(rows[0].observed_output_tokens, Some(0));
        assert_eq!(rows[0].output_tokens, None);
        assert_eq!(rows[0].reasoning_output_tokens, None);
        assert_eq!(rows[1].output_tokens, Some(2));
    }
}

#[test]
fn correcting_a_representative_keeps_a_real_conflict_in_the_same_run() {
    let a = run(1);
    // On the other thread, reasoning grows by two while output grows by
    // only one. The second reading cannot be an exact output increment.
    let other = r#"{"type":"thread.started","thread_id":"other"}
{"type":"turn.completed","timestamp_ms":10,"model":"m","usage":{"output_tokens":2,"reasoning_output_tokens":0}}
{"type":"turn.completed","timestamp_ms":20,"model":"m","usage":{"output_tokens":3,"reasoning_output_tokens":2}}"#;
    for ids in [[1, 2], [2, 1]] {
        let mut events = vec![
            started(&a),
            linked(&a, &task(1)),
            snapshot(
                &a,
                ids[0],
                None,
                true,
                json!({"output_tokens":2,"reasoning_output_tokens":2}),
            ),
            snapshot(
                &a,
                ids[1],
                None,
                false,
                json!({"output_tokens":3,"reasoning_output_tokens":2}),
            ),
        ];
        events.extend(parse_codex_jsonl(&a, Some("other"), "prod", None, "1", other).unwrap());
        let r = reports(&events, &[1]).pop().unwrap();
        let gaps = r.runs[0].gap_reason.as_deref().unwrap();
        assert_eq!(gaps.matches("usage_field_conflict").count(), 1, "{gaps}");
        assert_eq!(r.output_tokens, None);
        assert_eq!(r.observed_output_tokens, Some(7));
        assert_eq!(r.reasoning_output_tokens, Some(4));
    }
}

#[test]
fn only_reasoning_in_the_bounded_growth_can_pin_output() {
    let a = run(1);
    for (first, next, lower, reasoning) in [
        // No reasoning evidence.
        (
            json!({"output_tokens":1}),
            json!({"output_tokens":3}),
            2,
            None,
        ),
        // Reasoning is known, but no reading limits output.
        (
            json!({"reasoning_output_tokens":1}),
            json!({"reasoning_output_tokens":1}),
            1,
            Some(1),
        ),
        // The one reasoning token belongs to the second increment.
        (
            json!({"output_tokens":1,"reasoning_output_tokens":0}),
            json!({"output_tokens":2,"reasoning_output_tokens":1}),
            1,
            Some(1),
        ),
    ] {
        let events = [
            started(&a),
            linked(&a, &task(1)),
            snapshot(&a, 1, Some(10), true, first),
            snapshot(&a, 2, Some(20), false, next),
        ];
        let r = reports(&events, &[1]).pop().unwrap();
        assert_eq!(r.reasoning_output_tokens, reasoning);
        assert_eq!(r.observed_output_tokens, Some(lower));
        assert_eq!((r.output_tokens, r.total_tokens), (None, None));
    }
}

#[test]
fn a_first_output_reading_is_no_ceiling_for_uncertain_ownership() {
    let (a, b) = (run(1), run(2));
    for (time, other, warning, lower) in [
        (10, 1, "ambiguous_counter_order", 3),
        (5, 2, "counter_order_conflict", 2),
    ] {
        // A owns one reasoning token. B can own the first output growth,
        // or conflict with the value order and widen A's range to [0, 2].
        let events = [
            started(&a),
            linked(&a, &task(1)),
            snapshot(
                &a,
                1,
                Some(10),
                true,
                json!({"output_tokens":1,"reasoning_output_tokens":1}),
            ),
            snapshot(
                &a,
                2,
                Some(20),
                false,
                json!({"output_tokens":3,"reasoning_output_tokens":1}),
            ),
            started(&b),
            linked(&b, &task(2)),
            snapshot(
                &b,
                3,
                Some(time),
                true,
                json!({"output_tokens":other,"reasoning_output_tokens":0}),
            ),
        ];
        let rows = reports(&events, &[1, 2]);
        assert!(gaps(&rows[0], warning));
        assert_eq!(rows[0].reasoning_output_tokens, Some(1));
        assert_eq!(rows[0].observed_output_tokens, Some(lower));
        for r in rows {
            assert_eq!((r.output_tokens, r.total_tokens), (None, None));
        }
    }
}

#[test]
fn reasoning_from_another_stream_cannot_fill_a_resumed_counter() {
    let a = run(1);
    let other = r#"{"type":"thread.started","thread_id":"other"}
{"type":"turn.completed","timestamp_ms":20,"model":"m","usage":{"output_tokens":3,"reasoning_output_tokens":1}}"#;
    let events = [
        started(&a),
        linked(&a, &task(1)),
        snapshot(
            &a,
            1,
            Some(10),
            true,
            json!({"output_tokens":1,"reasoning_output_tokens":1}),
        ),
        parse_codex_jsonl(&a, Some("other"), "prod", None, "1", other)
            .unwrap()
            .remove(0),
    ];
    let r = reports(&events, &[1]).pop().unwrap();
    assert!(gaps(&r, "missing_initial_baseline"));
    assert_eq!(r.observed_output_tokens, Some(3));
    assert_eq!(
        (r.output_tokens, r.reasoning_output_tokens, r.total_tokens),
        (None, None, None)
    );
}

#[test]
fn subtree_reasons_count_each_affected_parent() {
    let mut events = Vec::new();
    for i in [1, 3] {
        let (p, c) = (run(i), run(i + 1));
        let mut parent = started(&p);
        if let EventPayload::RunStarted { harness_id, .. } = &mut parent.payload {
            *harness_id = agent_run_tracker::identity::CODEX_DESKTOP.into();
        }
        let mut tree = support::thread_reading(&p, &p, &p, 10, 100, 40);
        support::cover_reading(&mut tree, 1);
        if let EventPayload::RequestCompleted { provenance, .. } = &mut tree.payload {
            provenance.scope = RunTree;
        }
        events.extend([
            parent,
            linked(&p, &task(1)),
            tree,
            started_under(&c, Some(&p)),
            linked(&c, &task(1)),
            message(&c, 20, 3, 1).request(&c),
        ]);
    }
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&events).unwrap();
    let result = db.task_summary(&task(1)).unwrap();
    assert_eq!(result.total_tokens, None);
    assert_eq!(
        result.metric_coverage.total_tokens.estimate,
        agent_run_tracker::store::metrics::Estimate::LowerBound(280)
    );
    assert_eq!(
        result.metric_coverage.total_tokens.sample.reasons["partial_subtree_coverage"],
        2
    );
}

#[test]
fn api_duration_stays_a_lower_bound_if_another_run_has_no_reading() {
    let (a, b) = (run(1), run(2));
    let add = |db: &mut TelemetryDb, id: &str, input: u64, output: u64, duration| {
        let mut event = support::thread_reading(id, id, id, 10, input, output);
        support::cover_reading(&mut event, 1);
        if let EventPayload::RequestCompleted {
            run_api_duration_ms,
            ..
        } = &mut event.payload
        {
            *run_api_duration_ms = duration;
        }
        let mut start = started(id);
        if let EventPayload::RunStarted { harness_id, .. } = &mut start.payload {
            *harness_id = agent_run_tracker::identity::CODEX_DESKTOP.into();
        }
        db.ingest_events(&[start, linked(id, &task(1)), event])
            .unwrap();
        db.task_summary(&task(1)).unwrap()
    };
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let control = add(&mut db, &a, 11, 3, Some(90));
    assert_eq!(
        control.run_api_duration_ms,
        Some(90),
        "{:?}, {:?}",
        control.runs,
        control.metric_coverage.run_api_duration_ms
    );
    let report = add(&mut db, &b, 1, 2, None);
    assert_eq!(report.total_tokens, Some(17));
    assert_eq!(
        report.metric_coverage.run_api_duration_ms.estimate,
        agent_run_tracker::store::metrics::Estimate::LowerBound(90)
    );
    assert_eq!(report.run_api_duration_ms, None);
    assert_eq!(report.observed_run_api_duration_ms, Some(90));
}
