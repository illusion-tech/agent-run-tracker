//! Claude Code session events: every item of the coverage proof of
//! `docs/sources/claude_code_session_events.md`.
//!
//! The fixture `tests/fixtures/claude-code-events/session.txt` holds two
//! overlapping pages of one synthetic session, the newer page first and
//! inside a tag, as another session reads them. Every field that the adapter
//! does not read carries the same planted text.
#[path = "support/session_events.rs"]
mod session_events;
mod support;

use agent_run_tracker::adapters::claude_events::{Diagnostics, EventsFilter, Parsed, parse};
use agent_run_tracker::rules::record_violations;
use agent_run_tracker::schema::{
    Completeness, CostBasis, EventEnvelope, EventPayload, MetricMode, MetricScope, NormalizedUsage,
    Provenance, RunStatus, ToolStatus,
};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use agent_run_tracker::validate::validate_data_repo;
use serde_json::{Value, json};
use session_events::{
    OPUS, PLANTED, SESSION, T0, compacting, event, event_in, fixture, init, page, reply, result,
    total,
};
use support::{append, linked, message, repo_dir, run, started, task, temp};

const HAIKU: &str = "claude-haiku-5-5";
const ENGINE: &str = "2.1.357";

/// The ID of the `n`-th `result` of the fixture.
fn result_id(n: u8) -> String {
    format!("a000000{n}-0000-4000-8000-000000000000")
}

fn read(raw: &str, filter: EventsFilter) -> Result<Parsed, String> {
    parse(&run(1), "prod", None, raw, &filter)
}

fn all(raw: &str) -> Parsed {
    read(raw, EventsFilter::default()).unwrap()
}

fn since(offset: i64) -> EventsFilter {
    EventsFilter {
        since_ms: Some(T0 + offset),
        ..EventsFilter::default()
    }
}

fn err(raw: &str) -> String {
    read(raw, EventsFilter::default()).unwrap_err()
}

struct Turn<'a> {
    event: &'a EventEnvelope,
    usage: &'a NormalizedUsage,
    cost: Option<f64>,
    times: (i64, i64),
    status: RunStatus,
    provenance: &'a Provenance,
}

impl Turn<'_> {
    /// Input, cache reads, cache writes, output and reasoning.
    fn counts(&self) -> [Option<u64>; 5] {
        [
            self.usage.uncached_input_tokens,
            self.usage.cache_read_input_tokens,
            self.usage.cache_write_input_tokens,
            self.usage.output_tokens,
            self.usage.reasoning_output_tokens,
        ]
    }
}

/// The record of `model` in the turn that `result` ended.
fn turn<'a>(events: &'a [EventEnvelope], result: &str, model: &str) -> Turn<'a> {
    let id = format!("claude_code_session_events:turn:{result}:{model}");
    let event = events
        .iter()
        .find(|e| e.ingest_event_id == id)
        .unwrap_or_else(|| panic!("no {id}"));
    let EventPayload::RequestCompleted {
        usage,
        cost_usd,
        cost_basis,
        started_at_ms,
        ended_at_ms,
        status,
        provenance,
        ..
    } = &event.payload
    else {
        panic!("{id} is no usage record");
    };
    assert_eq!(
        cost_usd.is_some(),
        *cost_basis == Some(CostBasis::SdkEstimated)
    );
    Turn {
        event,
        usage,
        cost: *cost_usd,
        times: (started_at_ms.unwrap(), ended_at_ms.unwrap()),
        status: *status,
        provenance,
    }
}

fn some(counts: [u64; 5]) -> [Option<u64>; 5] {
    counts.map(Some)
}

fn turns(events: &[EventEnvelope]) -> Vec<&str> {
    events
        .iter()
        .filter(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }))
        .map(|e| e.ingest_event_id.as_str())
        .collect()
}

fn summary(events: &[EventEnvelope]) -> TaskSummary {
    let root = temp("events-report");
    let r = run(1);
    append(&root, "demo", &r, &[started(&r), linked(&r, &task(1))]).unwrap();
    append(&root, "demo", &r, events).unwrap();
    // A replay writes nothing new.
    let again = append(&root, "demo", &r, events).unwrap();
    assert_eq!(again.skipped_duplicates, events.len());
    assert!(validate_data_repo(&root).unwrap().errors.is_empty());
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&repo_dir(&root, "demo")).unwrap();
    let summary = db.task_summary(&task(1)).unwrap();
    let _ = std::fs::remove_dir_all(&root);
    summary
}

#[test]
fn each_turn_publishes_its_usage_by_model() {
    let parsed = all(&fixture());
    let events = &parsed.events;
    assert_eq!(
        parsed.diagnostics,
        Diagnostics {
            turn_starts_ms: [1_000, 10_000, 30_000, 40_000, 50_000, 60_000, 70_000]
                .map(|at| T0 + at)
                .to_vec(),
            unreconciled_turns: 1,
            unmatched_turns: 1,
            auxiliary_totals: 1,
        }
    );
    assert_eq!(turns(events).len(), 8);

    // A turn of three requests. The context window in the name of the total
    // is no part of the model, and Haiku served no request of the agent.
    let first = turn(events, &result_id(1), OPUS);
    assert_eq!(first.counts(), some([6, 2200, 1250, 300, 120]));
    assert_eq!(first.usage.input_tokens, None);
    assert_eq!(first.cost, Some(0.5));
    assert_eq!(first.times, (T0 + 1_000, T0 + 7_000));
    assert_eq!(first.status, RunStatus::Succeeded);
    assert_eq!(first.provenance.metric_mode, MetricMode::Delta);
    assert_eq!(first.provenance.scope, MetricScope::RunSelf);
    assert_eq!(first.provenance.completeness, Completeness::Complete);
    assert_eq!(first.event.native_event_id, Some(result_id(1)));

    // The compaction is in the running totals alone, and the result that a
    // restarted worker writes next is no turn.
    let compacted = turn(events, &result_id(2), OPUS);
    assert_eq!(compacted.counts(), some([30, 2500, 700, 940, 75]));
    assert_eq!(compacted.cost, Some(0.25));
    assert_eq!(compacted.provenance.scope, MetricScope::RunSelf);

    // A turn with a subagent: both models, over the whole tree. What Haiku
    // used before as an auxiliary model is left out.
    let main = turn(events, &result_id(4), OPUS);
    assert_eq!(main.counts(), some([6, 2480, 100, 60, 5]));
    assert_eq!(main.cost, Some(0.125));
    let subagent = turn(events, &result_id(4), HAIKU);
    assert_eq!(subagent.counts(), some([10, 400, 430, 75, 0]));
    assert_eq!(subagent.cost, Some(0.0025));
    assert_eq!(main.provenance.scope, MetricScope::RunTree);
    assert_eq!(subagent.provenance.scope, MetricScope::RunTree);

    let cancelled = turn(events, &result_id(5), OPUS);
    assert_eq!(cancelled.counts(), some([2, 1300, 10, 10, 0]));
    assert_eq!(cancelled.status, RunStatus::Cancelled);

    // A crash states neither usage nor totals: unknown, never zero.
    let crashed = turn(events, &result_id(6), OPUS);
    assert_eq!(crashed.counts(), [None; 5]);
    assert_eq!(crashed.cost, None);
    assert_eq!(crashed.status, RunStatus::Failed);
    assert_eq!(crashed.provenance.completeness, Completeness::Partial);
    assert_eq!(
        crashed.provenance.gap_reason.as_deref(),
        Some("missing_usage")
    );

    // The totals began again, and equal what the turn states of itself.
    let restarted = turn(events, &result_id(7), OPUS);
    assert_eq!(restarted.counts(), some([3, 0, 2000, 25, 8]));
    assert_eq!(restarted.cost, Some(0.05));
    assert_eq!(restarted.provenance.gap_reason, None);

    // Growth that nothing explains can belong to a turn the file lacks: only
    // the turn's own usage is published, without a cost.
    let unexplained = turn(events, &result_id(8), OPUS);
    assert_eq!(unexplained.counts(), some([2, 4005, 10, 30, 4]));
    assert_eq!(unexplained.cost, None);
    assert_eq!(
        unexplained.provenance.gap_reason.as_deref(),
        Some("unreconciled_turn")
    );

    // The last turn has no result.
    assert_eq!(
        (
            parsed.pending.pending_requests,
            parsed.pending.pending_tools,
            parsed.pending.tail_only
        ),
        (1, 1, true)
    );
    assert!(
        events
            .iter()
            .all(|e| !e.ingest_event_id.contains("toolu_6"))
    );
}

#[test]
fn tool_calls_keep_their_name_times_and_outcome() {
    let parsed = all(&fixture());
    let tool = |id: &str| {
        parsed
            .events
            .iter()
            .find_map(|e| match &e.payload {
                EventPayload::ToolCallCompleted {
                    tool_name,
                    status,
                    started_at_ms,
                    ended_at_ms,
                    request_id: None,
                    provenance,
                    ..
                } if e.native_event_id.as_deref() == Some(id) => Some((
                    tool_name.as_str(),
                    *status,
                    started_at_ms.map(|at| at - T0),
                    ended_at_ms.map(|at| at - T0),
                    provenance.scope,
                    provenance.gap_reason.as_deref(),
                )),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no {id}"))
    };
    let own = MetricScope::RunSelf;
    assert_eq!(
        tool("toolu_1"),
        (
            "Bash",
            ToolStatus::Succeeded,
            Some(2_500),
            Some(3_000),
            own,
            None
        )
    );
    assert_eq!(
        tool("toolu_2"),
        (
            "Read",
            ToolStatus::Failed,
            Some(4_000),
            Some(5_000),
            own,
            None
        )
    );
    assert_eq!(
        tool("mcp:1%"),
        (
            "mcp__demo__send",
            ToolStatus::Unknown,
            Some(4_000),
            None,
            own,
            Some("missing_tool_result")
        )
    );
    assert_eq!(tool("toolu_4").4, own);
    assert_eq!(tool("toolu_5").4, MetricScope::RunTree);
}

/// The records of a whole session add up to its last running totals: nothing
/// is counted twice across turns, a compaction and a worker restart.
#[test]
fn turns_add_up_to_the_running_totals_of_the_session() {
    let until = EventsFilter {
        until_ms: Some(T0 + 40_000),
        ..EventsFilter::default()
    };
    let parsed = read(&fixture(), until).unwrap();
    let mut counts = [0; 5];
    let mut cost = 0.0;
    for n in [1, 2, 4, 5] {
        let turn = turn(&parsed.events, &result_id(n), OPUS);
        for (sum, count) in counts.iter_mut().zip(turn.counts()) {
            *sum += count.unwrap();
        }
        cost += turn.cost.unwrap();
    }
    // `modelUsage` of the fourth turn.
    assert_eq!(counts, [44, 8480, 2060, 1310, 200]);
    assert!((cost - 0.9).abs() < 1e-9, "{cost}");
}

#[test]
fn a_report_shows_turns_as_a_lower_bound_and_counts_no_requests() {
    let summary = summary(&all(&fixture()).events);
    assert_eq!(summary.turn_usage_records, 8);
    assert_eq!(summary.single_model_requests, 0);
    assert_eq!(summary.run_level_usage_summaries, 0);
    assert!(!summary.request_count_known);
    assert_eq!(summary.output_tokens, None);
    // Every published turn, the subagent and the own usage of the last one.
    assert_eq!(
        summary.observed_output_tokens,
        Some(300 + 940 + 60 + 75 + 10 + 25 + 30)
    );
    for gap in [
        "transcript_unrecorded_calls",
        "unreconciled_turn",
        "missing_usage",
    ] {
        assert!(
            summary.coverage_warnings.iter().any(|w| w.contains(gap)),
            "{gap}: {:?}",
            summary.coverage_warnings
        );
    }
}

#[test]
fn records_hold_no_conversation_text_and_pass_every_rule() {
    let raw = fixture();
    assert!(raw.matches(PLANTED).count() > 100);
    let parsed = all(&raw);
    let text = serde_json::to_string(&parsed.events).unwrap();
    assert!(!text.contains("PLANTED"));
    assert!(!text.contains(SESSION));
    for event in &parsed.events {
        let violations = record_violations(event);
        assert!(violations.is_empty(), "{violations:?}");
    }
}

#[test]
fn pages_are_read_in_any_order_and_each_event_once() {
    let raw = fixture();
    let ids = |raw: &str| -> Vec<Value> {
        all(raw)
            .events
            .iter()
            .map(|e| serde_json::to_value(e).unwrap())
            .collect()
    };
    let base = ids(&raw);
    let split = raw.rfind("{\"ccr\"").unwrap();
    let (newer, older) = raw.split_at(split);
    assert_eq!(ids(&format!("{older}{newer}")), base);
    assert_eq!(ids(&format!("{raw}{raw}")), base);
}

#[test]
fn a_range_selects_whole_turns_and_needs_what_came_before() {
    let raw = fixture();
    let base = all(&raw).events.len();
    let before = EventsFilter {
        until_ms: Some(T0 + 29_999),
        ..EventsFilter::default()
    };
    let (first, second) = (
        read(&raw, before).unwrap(),
        read(&raw, since(30_000)).unwrap(),
    );
    assert_eq!(first.events.len() + second.events.len(), base);
    // Only the later range reaches the open turn, and both list every turn.
    assert_eq!(first.pending.pending_requests, 0);
    assert_eq!(second.pending.pending_requests, 1);
    assert_eq!(
        first.diagnostics.turn_starts_ms,
        second.diagnostics.turn_starts_ms
    );
    let inverted = EventsFilter {
        since_ms: Some(2),
        until_ms: Some(1),
    };
    assert!(
        read(&raw, inverted)
            .unwrap_err()
            .contains("(inverted_range)")
    );

    // The newer page alone does not hold the totals before its first turn.
    let newer = &raw[..raw.rfind("{\"ccr\"").unwrap()];
    let error = err(newer);
    assert!(error.contains("(missing_turn_baseline)"), "{error}");
    assert!(!error.contains("PLANTED"));
    let start = all(&raw).diagnostics.turn_starts_ms;
    let listed = read(newer, since(60_000)).unwrap();
    assert!(start.ends_with(&listed.diagnostics.turn_starts_ms));
    assert_eq!(turns(&listed.events).len(), 2);
}

/// The first result of a page is a baseline only when its totals can hold
/// nothing from before it.
#[test]
fn the_first_turn_of_a_file_needs_a_known_baseline() {
    let turn_of = |totals: [u64; 4]| {
        page(&[
            init(0, ENGINE),
            reply(500, "m", [2, 10, 3], &[]),
            result(2_000, "r1", [2, 10, 3, 5], json!({OPUS: total(totals)})),
        ])
    };
    // The totals equal the turn: the session began with it.
    let parsed = all(&turn_of([2, 10, 3, 5]));
    assert_eq!(
        turn(&parsed.events, "r1", OPUS).counts(),
        some([2, 10, 3, 5, 0])
    );
    // They hold more: an earlier turn, which the file does not show.
    assert!(err(&turn_of([4, 10, 3, 5])).contains("(missing_turn_baseline)"));
    // The next turn has a baseline.
    let next = page(&[
        init(0, ENGINE),
        reply(500, "m", [2, 10, 3], &[]),
        result(
            2_000,
            "r1",
            [2, 10, 3, 5],
            json!({OPUS: total([4, 10, 3, 5])}),
        ),
        init(10_000, ENGINE),
        reply(10_500, "n", [1, 13, 1], &[]),
        result(
            12_000,
            "r2",
            [1, 13, 1, 6],
            json!({OPUS: total([5, 23, 4, 11])}),
        ),
    ]);
    let parsed = read(&next, since(10_000)).unwrap();
    assert_eq!(turns(&parsed.events).len(), 1);
    assert_eq!(
        turn(&parsed.events, "r2", OPUS).counts(),
        some([1, 13, 1, 6, 0])
    );
}

#[test]
fn a_turn_that_only_compacted_belongs_to_the_model_of_the_session() {
    let parsed = all(&page(&[
        result(0, "r0", [0; 4], json!({})),
        init(10_000, ENGINE),
        compacting(10_500),
        result(12_000, "r1", [0; 4], json!({OPUS: total([20, 300, 0, 7])})),
    ]));
    assert_eq!(
        turn(&parsed.events, "r1", OPUS).counts(),
        some([20, 300, 0, 7, 0])
    );
}

/// Totals that shrank to a value the turn does not explain: how much of them
/// is new is unknown.
#[test]
fn shrinking_totals_publish_only_the_turns_own_usage() {
    let parsed = all(&page(&[
        result(0, "r0", [0; 4], json!({})),
        init(10_000, ENGINE),
        reply(10_500, "m", [2, 10, 3], &[]),
        result(
            12_000,
            "r1",
            [2, 10, 3, 5],
            json!({OPUS: total([2, 10, 3, 5])}),
        ),
        init(20_000, ENGINE),
        reply(20_500, "n", [1, 0, 4], &[]),
        result(
            22_000,
            "r2",
            [1, 0, 4, 2],
            json!({OPUS: total([3, 0, 8, 4])}),
        ),
    ]));
    let last = turn(&parsed.events, "r2", OPUS);
    assert_eq!(last.counts()[..4], [Some(1), Some(0), Some(4), Some(2)]);
    assert_eq!(last.cost, None);
    assert_eq!(
        last.provenance.gap_reason.as_deref(),
        Some("unreconciled_turn")
    );
    assert_eq!(parsed.diagnostics.unreconciled_turns, 1);
}

/// Totals that restarted below a larger turn did not shrink, and equal what
/// that turn states of itself. Whether the file shows the smaller turn
/// before it changes nothing in the record.
#[test]
fn totals_that_restart_below_a_larger_turn_are_that_turns_alone() {
    let start = [
        result(0, "r0", [0; 4], json!({})),
        init(10_000, ENGINE),
        reply(10_500, "m", [2, 10, 3], &[]),
        result(
            12_000,
            "r1",
            [2, 10, 3, 5],
            json!({OPUS: total([2, 10, 3, 5])}),
        ),
    ];
    let mut totals = json!({OPUS: total([4, 20, 6, 10])});
    totals[OPUS]["costUSD"] = json!(0.626_786_399_999_999_9);
    let next = [
        init(20_000, ENGINE),
        reply(20_500, "n", [4, 20, 6], &[]),
        result(22_000, "r2", [4, 20, 6, 10], totals),
    ];
    let whole = all(&page(&[&start[..], &next[..]].concat()));
    let alone = all(&page(&next));
    let last = turn(&whole.events, "r2", OPUS);
    assert_eq!(last.counts(), some([4, 20, 6, 10, 0]));
    assert_eq!(last.cost, Some(0.626_786_4));
    assert_eq!(last.provenance.gap_reason, None);
    assert_eq!(
        serde_json::to_value(last.event).unwrap(),
        serde_json::to_value(turn(&alone.events, "r2", OPUS).event).unwrap()
    );
}

#[test]
fn a_cost_on_another_basis_is_not_published() {
    let mut billed = total([2, 10, 3, 5]);
    billed["costBasis"] = json!("billed");
    let parsed = all(&page(&[
        init(0, ENGINE),
        reply(500, "m", [2, 10, 3], &[]),
        result(2_000, "r1", [2, 10, 3, 5], json!({OPUS: billed})),
    ]));
    let turn = turn(&parsed.events, "r1", OPUS);
    assert_eq!(turn.cost, None);
    assert_eq!(turn.usage.output_tokens, Some(5));
}

#[test]
fn what_the_contract_refuses_names_its_code_and_quotes_nothing() {
    let turn = |own: [u64; 4], totals: [u64; 4]| {
        vec![
            result(0, "r0", [0; 4], json!({})),
            init(10_000, ENGINE),
            reply(10_500, "m", [own[0], own[1], own[2]], &[]),
            result(12_000, "r1", own, json!({OPUS: total(totals)})),
        ]
    };
    let mut other = turn([1; 4], [1; 4]);
    other.push(event_in(
        "other",
        "system",
        1,
        "x",
        json!({"subtype": "init", "claude_code_version": ENGINE}),
    ));
    let mut conflict = turn([1; 4], [1; 4]);
    conflict.push(result(12_000, "r1", [1; 4], json!({OPUS: total([2; 4])})));
    let mut unstated = turn([1; 4], [1; 4]);
    unstated.remove(1);
    let mut no_totals = turn([1; 4], [1; 4]);
    no_totals.push(event(
        "result",
        20_000,
        "r2",
        json!({"subtype": "success", "duration_ms": 1, "result": PLANTED,
               "usage": {"input_tokens": 0, "cache_read_input_tokens": 0,
                         "cache_creation_input_tokens": 0, "output_tokens": 0}}),
    ));
    let whole = page(&turn([1; 4], [1; 4]));
    for (raw, code) in [
        (PLANTED.to_owned(), "unsupported_session_events"),
        (
            json!({"data": [PLANTED]}).to_string(),
            "unsupported_session_events",
        ),
        (
            json!({"ccr": {"error": PLANTED}}).to_string(),
            "unsupported_session_events",
        ),
        (whole[..whole.len() - 9].to_owned(), "invalid_json"),
        (page(&no_totals), "invalid_session_event"),
        (page(&conflict), "conflicting_record"),
        (page(&other), "multiple_source_anchors"),
        (page(&unstated), "missing_engine_version"),
        (page(&[init(0, "2.1.287")]), "unsupported_engine_version"),
        (page(&[init(0, "next")]), "unsupported_engine_version"),
        (page(&turn([5; 4], [4; 4])), "turn_usage_mismatch"),
    ] {
        let error = err(&raw);
        assert!(error.contains(&format!("({code})")), "{code}: {error}");
        assert!(!error.contains("PLANTED"), "{error}");
    }
    let mismatch = parse(
        &run(1),
        "prod",
        Some("absent"),
        &whole,
        &EventsFilter::default(),
    )
    .unwrap_err();
    assert!(mismatch.contains("(source_anchor_mismatch)"), "{mismatch}");
    // The anchor selects one session of several, and nothing is no session.
    let named = parse(
        &run(1),
        "prod",
        Some(SESSION),
        &page(&other),
        &EventsFilter::default(),
    )
    .unwrap();
    assert_eq!(turns(&named.events).len(), 1);
    assert!(all("").events.is_empty());
    // The oldest engine that was measured is read.
    assert!(all(&page(&[init(0, "2.1.288-ccs.sha0")])).events.is_empty());
}

/// The transcript, the OTel logs and the events of a session share one
/// anchor, so the data repository refuses a second source of it.
#[test]
fn a_session_recorded_from_its_transcript_is_not_imported_again() {
    let root = temp("events-anchor");
    let r = run(1);
    append(&root, "demo", &r, &[started(&r), linked(&r, &task(1))]).unwrap();
    let transcript = message("m", 0, 1, 1)
        .lines()
        .replace("\"S\"", &format!("\"{SESSION}\""));
    append(&root, "demo", &r, &support::claude(&r, &transcript, false)).unwrap();
    let error = append(&root, "demo", &r, &all(&fixture()).events).unwrap_err();
    assert!(error.contains("anchor_source_conflict"), "{error}");
    let _ = std::fs::remove_dir_all(&root);
}
