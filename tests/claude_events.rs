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

use agent_run_tracker::adapters::claude_events::{
    self, Diagnostics, EventsFilter, Parsed, TurnSpan, Turns, parse,
};
use agent_run_tracker::rules::{RunChecker, record_violations};
use agent_run_tracker::schema::{
    Completeness, CostBasis, EventEnvelope, EventPayload, MetricMode, MetricScope, NormalizedUsage,
    Provenance, RunStatus, ToolStatus,
};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use agent_run_tracker::validate::validate_data_repo;
use serde_json::{Value, json};
use session_events::{
    OPUS, PLANTED, SESSION, T0, compacting, event, event_in, fixture, id_of, init, listed, page,
    page_before, reply, reply_of, result, starting, total,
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
    observed: Option<&'a NormalizedUsage>,
    raw: Option<&'a Value>,
    cost: Option<f64>,
    times: (i64, i64),
    status: RunStatus,
    provenance: &'a Provenance,
}

/// Input, cache reads, cache writes, output and reasoning.
fn counts_of(usage: &NormalizedUsage) -> [Option<u64>; 5] {
    [
        usage.uncached_input_tokens,
        usage.cache_read_input_tokens,
        usage.cache_write_input_tokens,
        usage.output_tokens,
        usage.reasoning_output_tokens,
    ]
}

impl Turn<'_> {
    /// The usage of a record that states it exactly.
    fn counts(&self) -> [Option<u64>; 5] {
        assert_eq!(self.observed, None);
        counts_of(self.usage)
    }

    /// What the totals grew by in a record that cannot tell how much of it is
    /// an agent's, and the input, cache and output counts that are proven to
    /// be. Such a record states neither a usage nor a cost.
    fn unseparated(&self) -> ([u64; 5], Option<[u64; 4]>) {
        assert_eq!(*self.usage, NormalizedUsage::default());
        assert_eq!(self.cost, None);
        assert_eq!(self.provenance.completeness, Completeness::Partial);
        assert_eq!(
            self.provenance.gap_reason.as_deref(),
            Some("unseparated_turn_usage")
        );
        let grown = [
            "input_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
            "output_tokens",
            "thinking_tokens",
        ]
        .map(|key| self.raw.unwrap()[key].as_u64().unwrap());
        let own = self.observed.map(|own| {
            let [input, read, write, output, _] = counts_of(own);
            [input, read, write, output].map(Option::unwrap)
        });
        (grown, own)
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
        observed_usage,
        raw_usage,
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
        observed: observed_usage.as_deref(),
        raw: raw_usage.as_deref(),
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
            unreconciled_turns: 1,
            unmatched_turns: 1,
            interrupted_turns: 0,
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

    // The compaction is in the running totals alone, where an auxiliary call
    // would be as well: only the turn's own usage is proven. The result that
    // a restarted worker writes next is no turn.
    let compacted = turn(events, &result_id(2), OPUS);
    assert_eq!(
        compacted.unseparated(),
        ([30, 2500, 700, 940, 75], Some([4, 500, 700, 40]))
    );
    assert_eq!(compacted.raw.unwrap()["cost_usd"], json!(0.25));
    assert_eq!(compacted.provenance.scope, MetricScope::RunSelf);

    // A turn with a subagent: both models, over the whole tree. What Haiku
    // used before as an auxiliary model is left out.
    let main = turn(events, &result_id(4), OPUS);
    assert_eq!(main.counts(), some([6, 2480, 100, 60, 5]));
    assert_eq!(main.cost, Some(0.125));
    let subagent = turn(events, &result_id(4), HAIKU);
    assert_eq!(subagent.unseparated(), ([10, 400, 430, 75, 0], None));
    assert_eq!(subagent.raw.unwrap()["cost_usd"], json!(0.0025));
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

    // Growth that nothing explains is not proven to be this turn's: only the
    // turn's own usage is published, without a cost.
    // One of its requests is not in the file, so neither is its model.
    let unexplained = turn(events, &result_id(8), "unknown");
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
        let (grown, usd) = if n == 2 {
            (
                turn.unseparated().0,
                turn.raw.unwrap()["cost_usd"].as_f64().unwrap(),
            )
        } else {
            (turn.counts().map(Option::unwrap), turn.cost.unwrap())
        };
        for (sum, count) in counts.iter_mut().zip(grown) {
            *sum += count;
        }
        cost += usd;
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
    // What every turn states of itself, without the compaction and the
    // subagent, whose share of the totals nothing proves.
    assert_eq!(
        summary.observed_output_tokens,
        Some(300 + 40 + 60 + 10 + 25 + 30)
    );
    for gap in [
        "transcript_unrecorded_calls",
        "unseparated_turn_usage",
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
    // Only the later range reaches the open turn.
    assert_eq!(first.pending.pending_requests, 0);
    assert_eq!(second.pending.pending_requests, 1);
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
    assert_eq!(turns(&read(newer, since(60_000)).unwrap().events).len(), 2);
}

/// The first turn of a file is refused even when its totals equal its own
/// usage: another model can hold usage from before it. The first turn of a
/// session follows the result that the engine writes when it starts.
#[test]
fn the_first_turn_of_a_file_needs_the_result_before_it() {
    let first = [
        init(1_000, ENGINE),
        reply(1_500, "m", [2, 10, 3], &[]),
        result(
            3_000,
            "r1",
            [2, 10, 3, 5],
            json!({OPUS: total([2, 10, 3, 5])}),
        ),
    ];
    assert!(err(&page(&first)).contains("(missing_turn_baseline)"));
    let session = [&[starting(0, "r0", json!({}))][..], &first].concat();
    let parsed = all(&page(&session));
    assert_eq!(
        turn(&parsed.events, "r1", OPUS).counts(),
        some([2, 10, 3, 5, 0])
    );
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
        starting(0, "r0", json!({})),
        init(10_000, ENGINE),
        compacting(10_500),
        result(12_000, "r1", [0; 4], json!({OPUS: total([20, 300, 0, 7])})),
    ]));
    assert_eq!(
        turn(&parsed.events, "r1", OPUS).unseparated(),
        ([20, 300, 0, 7, 0], None)
    );
}

/// Totals that shrank to a value the turn does not explain: how much of them
/// is new is unknown.
#[test]
fn shrinking_totals_publish_only_the_turns_own_usage() {
    let parsed = all(&page(&[
        starting(0, "r0", json!({})),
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
/// that turn states of itself.
#[test]
fn totals_that_restart_below_a_larger_turn_are_that_turns_alone() {
    let start = [
        starting(0, "r0", json!({})),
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
    let last = turn(&whole.events, "r2", OPUS);
    assert_eq!(last.counts(), some([4, 20, 6, 10, 0]));
    assert_eq!(last.cost, Some(0.626_786_4));
    assert_eq!(last.provenance.gap_reason, None);
}

#[test]
fn a_cost_on_another_basis_is_not_published() {
    let mut billed = total([2, 10, 3, 5]);
    billed["costBasis"] = json!("billed");
    let parsed = all(&page(&[
        starting(0, "r0", json!({})),
        init(1_000, ENGINE),
        reply(1_500, "m", [2, 10, 3], &[]),
        result(3_000, "r1", [2, 10, 3, 5], json!({OPUS: billed})),
    ]));
    let turn = turn(&parsed.events, "r1", OPUS);
    assert_eq!(turn.cost, None);
    assert_eq!(turn.usage.output_tokens, Some(5));
}

#[test]
fn what_the_contract_refuses_names_its_code_and_quotes_nothing() {
    let turn = |own: [u64; 4], totals: [u64; 4]| {
        listed(vec![
            starting(0, "r0", json!({})),
            init(10_000, ENGINE),
            reply(10_500, "m", [own[0], own[1], own[2]], &[]),
            result(12_000, "r1", own, json!({OPUS: total(totals)})),
        ])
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
        (page(&[init(0, "2.1.286")]), "unsupported_engine_version"),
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
    assert!(all(&page(&[init(0, "2.1.287-ccs.sha0")])).events.is_empty());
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

/// Three turns of one session. The totals of the third grew by more than the
/// turn states of itself, which its compaction explains.
fn three_turns() -> Vec<Value> {
    listed(vec![
        starting(0, "r0", json!({})),
        init(10_000, ENGINE),
        reply(10_500, "m1", [2, 10, 3], &["toolu_1"]),
        result(
            12_000,
            "r1",
            [2, 10, 3, 5],
            json!({OPUS: total([2, 10, 3, 5])}),
        ),
        init(20_000, ENGINE),
        reply(20_500, "m2", [100, 0, 0], &["toolu_2"]),
        result(
            22_000,
            "r2",
            [100, 0, 0, 50],
            json!({OPUS: total([102, 10, 3, 55])}),
        ),
        init(30_000, ENGINE),
        compacting(30_200),
        reply(30_500, "m3", [1, 20, 4], &["toolu_3"]),
        result(
            32_000,
            "r3",
            [1, 20, 4, 6],
            json!({OPUS: total([110, 40, 7, 71])}),
        ),
    ])
}

/// The `result` as an engine writes it that does not list the messages of a
/// turn.
fn unlist(result: &mut Value) {
    let body = &mut result["result"]["internal_anthropic_catchall"];
    body.as_object_mut().unwrap().remove("begun_message_ids");
}

/// The growth in the last of the [`three_turns`], and its own usage.
const THIRD_TURN: ([u64; 5], Option<[u64; 4]>) = ([8, 30, 4, 16, 0], Some([1, 20, 4, 6]));

fn tools(events: &[EventEnvelope]) -> Vec<&str> {
    events
        .iter()
        .filter(|e| matches!(e.payload, EventPayload::ToolCallCompleted { .. }))
        .filter_map(|e| e.native_event_id.as_deref())
        .collect()
}

/// A turn that is missing between two pages would end up in the growth of
/// the next one, whose compaction seems to explain it.
#[test]
fn pages_that_do_not_connect_never_join_two_turns() {
    let events = three_turns();
    let (first, third) = (page(&events[..4]), page(&events[7..]));
    let apart = format!("{first}{third}");
    assert!(err(&apart).contains("(unconnected_pages)"));
    assert!(err(&third).contains("(missing_turn_baseline)"));
    // A range on one side of the gap does not need the other.
    let until = EventsFilter {
        until_ms: Some(T0 + 10_000),
        ..EventsFilter::default()
    };
    assert_eq!(turns(&read(&apart, until).unwrap().events).len(), 1);

    // Pages that touch without a shared event prove nothing either.
    let touching = format!("{}{}", page(&events[..7]), third);
    assert!(err(&touching).contains("(unconnected_pages)"));

    // With the page between them, all growth of the third turn is its own.
    let whole = all(&format!("{third}{}{first}", page(&events[3..8])));
    assert_eq!(turns(&whole.events).len(), 3);
    let last = turn(&whole.events, "r3", OPUS);
    assert_eq!(last.unseparated(), THIRD_TURN);
    assert_eq!(tools(&whole.events), ["toolu_1", "toolu_2", "toolu_3"]);
}

/// The tool can leave an event out of a page and still name it as the end of
/// the page, which connects the page just as well.
#[test]
fn a_page_connects_by_the_ends_it_states() {
    let events = three_turns();
    let mut older: Value = serde_json::from_str(&page(&events[..7])).unwrap();
    older["ccr"]["last_id"] = json!("hidden");
    let mut newer: Value = serde_json::from_str(&page(&events[7..])).unwrap();
    newer["ccr"]["first_id"] = json!("hidden");
    assert_eq!(turns(&all(&format!("{newer}{older}")).events).len(), 3);
}

/// Two events of one millisecond keep their order, by the rest of their time
/// or, at one time, by the pages that share an event with both. Otherwise a
/// result could come before a reply of its own turn.
#[test]
fn events_of_one_millisecond_keep_their_order_across_pages() {
    let events = |reply_at: &str, result_at: &str| {
        let mut events = three_turns();
        events[5]["created_at"] = json!(format!("2026-12-11T14:40:22.{reply_at}Z"));
        events[6]["created_at"] = json!(format!("2026-12-11T14:40:22.{result_at}Z"));
        events
    };
    for events in [events("500100", "500900"), events("500100", "500100")] {
        let base = all(&page(&events));
        assert_eq!(tools(&base.events), ["toolu_1", "toolu_2", "toolu_3"]);
        assert_eq!(base.diagnostics.unmatched_turns, 0);
        // The cut falls between the reply and the result, and each of the
        // three pages can come first in the file.
        let pages = [
            page(&events[..6]),
            page(&events[5..8]),
            page(&events[6..]),
            page(&events[4..7]),
        ];
        for order in [[0, 1, 2, 3], [2, 1, 0, 3], [2, 3, 0, 1], [1, 3, 2, 0]] {
            let file: String = order.iter().map(|n| pages[*n].as_str()).collect();
            assert_eq!(
                serde_json::to_value(all(&file).events).unwrap(),
                serde_json::to_value(&base.events).unwrap(),
                "{order:?}"
            );
        }
        // Pages that begin with the reply and with the result, the later one
        // first. The reply after the result would be a turn that never ended.
        let begin = format!("{}{}", page(&events[6..]), page(&events[5..]));
        let parsed = read(&begin, since(30_000)).unwrap();
        assert_eq!(parsed.diagnostics.interrupted_turns, 0);
        assert_eq!(turn(&parsed.events, "r3", OPUS).unseparated(), THIRD_TURN);
        // Two pages alone, the newer one first.
        let two = format!("{}{}", page(&events[5..]), pages[0]);
        assert_eq!(turns(&all(&two).events), turns(&base.events));
        assert_eq!(tools(&all(&two).events), tools(&base.events));
    }
}

/// A turn that the engine never ended leaves its tools and its usage to no
/// turn, and the growth after it is only trusted when the next turn states
/// all of it.
#[test]
fn a_turn_without_a_result_gives_nothing_to_the_next() {
    let mut events = three_turns();
    events.remove(6);
    let parsed = all(&page(&events));
    assert_eq!(tools(&parsed.events), ["toolu_1", "toolu_3"]);
    assert_eq!(parsed.diagnostics.interrupted_turns, 1);
    assert_eq!(parsed.diagnostics.unreconciled_turns, 1);
    let last = turn(&parsed.events, "r3", OPUS);
    assert_eq!(last.counts()[..4], [Some(1), Some(20), Some(4), Some(6)]);
    assert_eq!(last.cost, None);
    assert_eq!(
        last.provenance.gap_reason.as_deref(),
        Some("unreconciled_turn")
    );

    // The totals lost the turn as well: what remains is the third turn's.
    let last_event = events.len() - 1;
    events[last_event] = result(
        32_000,
        "r3",
        [1, 20, 4, 6],
        json!({OPUS: total([3, 30, 7, 11])}),
    );
    events = listed(events);
    let parsed = all(&page(&events));
    let last = turn(&parsed.events, "r3", OPUS);
    assert_eq!(last.counts(), some([1, 20, 4, 6, 0]));
    assert_eq!(last.provenance.gap_reason, None);
    assert_eq!(parsed.diagnostics.interrupted_turns, 1);

    // A worker that restarted states the totals after it: from there on the
    // growth is known again.
    let mut events = three_turns();
    events[6] = starting(22_000, "r2", json!({OPUS: total([102, 10, 3, 55])}));
    let parsed = all(&page(&events));
    assert_eq!(turns(&parsed.events).len(), 2);
    assert_eq!(tools(&parsed.events), ["toolu_1", "toolu_3"]);
    assert_eq!(parsed.diagnostics.interrupted_turns, 1);
    assert_eq!(turn(&parsed.events, "r3", OPUS).unseparated(), THIRD_TURN);
}

/// Pages that were read without some kinds of events connect as well, and
/// can lack the result between two turns and the `init` after it. The later
/// turn then holds the events of both, so it is refused.
#[test]
fn a_turn_without_its_init_takes_nothing_of_the_turn_before() {
    let without = |gone: &[&str]| {
        let mut events = three_turns();
        events.retain(|event| !gone.contains(&id_of(event)));
        page(&events)
    };
    // The second turn keeps its `init`, and then loses it as well.
    for gone in [
        &["r2", "init-30000", "compacting-30200"][..],
        &["init-20000", "r2", "init-30000", "compacting-30200"],
    ] {
        let raw = without(gone);
        for filter in [EventsFilter::default(), since(30_000)] {
            let error = read(&raw, filter).unwrap_err();
            assert!(error.contains("(missing_engine_version)"), "{error}");
        }
        let listed = claude_events::turns(None, &raw, &since(20_500), None).unwrap();
        assert_eq!(listed.turns.len(), 1);
        assert_eq!(
            listed.turns[0].refusal.as_deref(),
            Some("missing_engine_version")
        );
        // The turn before them has all its events.
        let until = EventsFilter {
            until_ms: Some(T0 + 10_000),
            ..EventsFilter::default()
        };
        let first = read(&raw, until).unwrap();
        assert_eq!(tools(&first.events), ["toolu_1"]);
    }

    // With its own `init`, the third turn has its own tool call alone.
    let parsed = read(&without(&["r2"]), since(30_000)).unwrap();
    assert_eq!(tools(&parsed.events), ["toolu_3"]);

    // An `init` of the turn before can be so late that it seems to be that of
    // the third turn. Then the list of its messages tells which are its own.
    // Without a list nothing does, so no tool call is published. The replies
    // of the turn before can even state the very input of the third turn.
    for input in [[100, 0, 0], [1, 20, 4]] {
        for lists in [true, false] {
            let mut events = three_turns();
            if !lists {
                unlist(&mut events[10]);
            }
            events.splice(
                4..9,
                [
                    init(29_500, ENGINE),
                    reply(29_600, "m2", input, &["toolu_2"]),
                    reply_of(HAIKU, Some("toolu_2"), 29_700, "s2", [1, 0, 0], &["child"]),
                ],
            );
            for reply_is_here in [true, false] {
                if !reply_is_here {
                    events.remove(7);
                }
                let parsed = read(&page(&events), since(30_000)).unwrap();
                let own = lists && reply_is_here;
                assert_eq!(
                    tools(&parsed.events),
                    if own { &["toolu_3"][..] } else { &[] }
                );
                assert_eq!(parsed.diagnostics.unmatched_turns, usize::from(!own));
                assert_eq!(turns(&parsed.events).len(), 1);
                // The totals name one model alone, which is then that of any
                // request of the turn.
                let model = if lists && !reply_is_here {
                    "unknown"
                } else {
                    OPUS
                };
                let last = turn(&parsed.events, "r3", model);
                assert_eq!(last.counts()[..4], [Some(1), Some(20), Some(4), Some(6)]);
                assert_eq!(last.provenance.scope, MetricScope::RunSelf);
                assert_eq!(
                    last.provenance.gap_reason.as_deref(),
                    Some("unreconciled_turn")
                );
            }
        }
    }
}

/// A failed turn that states no totals leaves an older reading as the
/// baseline. A compaction in the next turn does not make its growth known.
#[test]
fn a_compaction_does_not_explain_the_usage_of_a_failed_turn() {
    let mut events = three_turns();
    events[6] = event(
        "result",
        22_000,
        "r2",
        json!({
            "subtype": "error_during_execution", "is_error": true, "duration_ms": 2000,
            "num_turns": 1, "modelUsage": {},
            "usage": {"input_tokens": 0, "cache_read_input_tokens": 0,
                      "cache_creation_input_tokens": 0, "output_tokens": 0},
        }),
    );
    let parsed = all(&page(&events));
    let failed = turn(&parsed.events, "r2", OPUS);
    assert_eq!(
        failed.provenance.gap_reason.as_deref(),
        Some("missing_usage")
    );
    let last = turn(&parsed.events, "r3", OPUS);
    assert_eq!(last.counts()[..4], [Some(1), Some(20), Some(4), Some(6)]);
    assert_eq!(
        last.provenance.gap_reason.as_deref(),
        Some("unreconciled_turn")
    );
    // The turn after it has a reading of its own again.
    events.extend([
        init(40_000, ENGINE),
        compacting(40_200),
        reply(40_500, "m4", [1, 1, 1], &[]),
        result(
            42_000,
            "r4",
            [1, 1, 1, 1],
            json!({OPUS: total([120, 50, 17, 81])}),
        ),
    ]);
    let parsed = all(&page(&listed(events)));
    assert_eq!(
        turn(&parsed.events, "r4", OPUS).unseparated(),
        ([10, 10, 10, 10, 0], Some([1; 4]))
    );
}

/// A turn whose main model starts at zero says nothing about a model that
/// its subagent uses: that one can hold usage from before.
#[test]
fn a_model_of_an_earlier_turn_is_not_counted_again_for_a_subagent() {
    let later = |opus: [u64; 4], haiku: [u64; 4]| {
        listed(vec![
            init(20_000, ENGINE),
            reply(20_500, "m2", [2, 10, 3], &["toolu_1"]),
            reply_of(HAIKU, Some("toolu_1"), 21_000, "s1", [4, 0, 0], &[]),
            result(
                22_000,
                "r2",
                [2, 10, 3, 5],
                json!({OPUS: total(opus), HAIKU: total(haiku)}),
            ),
        ])
    };
    let turn_of = later([2, 10, 3, 5], [104, 0, 0, 27]);
    assert!(err(&page(&turn_of)).contains("(missing_turn_baseline)"));
    let earlier = listed(vec![
        starting(0, "r0", json!({})),
        init(10_000, ENGINE),
        reply_of(HAIKU, None, 10_500, "m1", [100, 0, 0], &[]),
        result(
            12_000,
            "r1",
            [100, 0, 0, 20],
            json!({HAIKU: total([100, 0, 0, 20])}),
        ),
    ]);
    let parsed = all(&page(&[&earlier[..], &turn_of].concat()));
    assert_eq!(
        turn(&parsed.events, "r2", HAIKU).unseparated(),
        ([4, 0, 0, 7, 0], None)
    );
    assert_eq!(
        turn(&parsed.events, "r2", OPUS).counts(),
        some([2, 10, 3, 5, 0])
    );

    // Once the main model began again, so did every other one.
    let mut between = earlier;
    between.extend([
        init(15_000, ENGINE),
        reply(15_500, "m", [1, 1, 1], &[]),
        result(
            17_000,
            "r",
            [1, 1, 1, 1],
            json!({OPUS: total([1, 1, 1, 1]), HAIKU: total([100, 0, 0, 20])}),
        ),
    ]);
    let cleared = later([2, 10, 3, 5], [104, 0, 0, 27]);
    let parsed = all(&page(&listed([between, cleared].concat())));
    assert_eq!(
        turn(&parsed.events, "r2", HAIKU).unseparated(),
        ([104, 0, 0, 27, 0], None)
    );
}

/// A subagent that outlives its turn replies in a later one, which did not
/// launch it: its usage belongs to neither with proof.
#[test]
fn a_reply_to_an_earlier_turns_subagent_is_not_attributed() {
    let events = |totals: Value| {
        page(&listed(vec![
            starting(0, "r0", json!({})),
            init(10_000, ENGINE),
            reply(10_500, "m1", [2, 10, 3], &["toolu_1"]),
            result(
                12_000,
                "r1",
                [2, 10, 3, 5],
                json!({OPUS: total([2, 10, 3, 5])}),
            ),
            init(20_000, ENGINE),
            reply_of(HAIKU, Some("toolu_1"), 20_200, "s1", [4, 0, 0], &["late"]),
            reply(20_500, "m2", [1, 1, 1], &["toolu_2"]),
            result(22_000, "r2", [1, 1, 1, 1], totals),
        ]))
    };
    let parsed = all(&events(
        json!({OPUS: total([3, 11, 4, 6]), HAIKU: total([4, 0, 0, 7])}),
    ));
    assert_eq!(turns(&parsed.events).len(), 2);
    assert_eq!(tools(&parsed.events), ["toolu_1", "toolu_2"]);
    let last = turn(&parsed.events, "r2", OPUS);
    assert_eq!(last.counts(), some([1, 1, 1, 1, 0]));
    assert_eq!(last.provenance.scope, MetricScope::RunSelf);
    // On the model of the turn, only the turn's own usage is known.
    let parsed = all(&events(json!({OPUS: total([7, 11, 4, 13])})));
    let last = turn(&parsed.events, "r2", OPUS);
    assert_eq!(last.counts()[..4], [Some(1); 4]);
    assert_eq!(
        last.provenance.gap_reason.as_deref(),
        Some("unreconciled_turn")
    );
}

/// A turn of which the file lacks a request of the main loop: the models of
/// the others, and that of `init`, say nothing about it. Only the turn's own
/// usage is known, whatever its totals seem to say.
#[test]
fn a_missing_reply_leaves_the_model_of_its_turn_unknown() {
    const THIRD: &str = "claude-sonnet-5-6";
    // The engine did not always list the messages of a turn. Then its models
    // are unknown in any file, as nothing proves which replies are its own.
    for lists in [true, false] {
        let session = |events: Vec<Value>| {
            let mut events = listed(events);
            if !lists {
                unlist(events.last_mut().unwrap());
            }
            events
        };
        let own = |parsed: &Parsed, counts: [u64; 4]| {
            assert_eq!(parsed.diagnostics.unmatched_turns, 1);
            assert_eq!(parsed.diagnostics.unreconciled_turns, 1);
            assert_eq!(turns(&parsed.events).len(), 1);
            let last = turn(&parsed.events, "r2", "unknown");
            assert_eq!(last.counts()[..4], counts.map(Some));
            assert_eq!(last.cost, None);
            assert_eq!(
                last.provenance.gap_reason.as_deref(),
                Some("unreconciled_turn")
            );
        };

        // The main loop changed its model, and a subagent used one that the
        // first turn had used. The total of the first main model equals the
        // usage of the turn, as if the totals had begun again.
        let mut events = session(vec![
            starting(0, "r0", json!({})),
            init(10_000, ENGINE),
            reply(10_500, "m1", [10, 0, 0], &["toolu_1"]),
            reply_of(THIRD, Some("toolu_1"), 11_000, "s1", [100, 0, 0], &[]),
            result(
                12_000,
                "r1",
                [10, 0, 0, 0],
                json!({OPUS: total([10, 0, 0, 0]), THIRD: total([100, 0, 0, 0])}),
            ),
            init(20_000, ENGINE),
            reply(20_500, "m2", [10, 0, 0], &["toolu_2"]),
            reply_of(THIRD, Some("toolu_2"), 21_000, "s2", [10, 0, 0], &[]),
            reply_of(HAIKU, None, 21_500, "m3", [10, 0, 0], &[]),
            result(
                22_000,
                "r2",
                [20, 0, 0, 0],
                json!({
                    OPUS: total([20, 0, 0, 0]), HAIKU: total([10, 0, 0, 0]),
                    THIRD: total([110, 0, 0, 0]),
                }),
            ),
        ]);
        let whole = read(&page(&events), since(20_000)).unwrap();
        if lists {
            for model in [OPUS, HAIKU] {
                assert_eq!(
                    turn(&whole.events, "r2", model).counts(),
                    some([10, 0, 0, 0, 0])
                );
            }
            assert_eq!(
                turn(&whole.events, "r2", THIRD).unseparated(),
                ([10, 0, 0, 0, 0], None)
            );
            assert_eq!(whole.diagnostics.unmatched_turns, 0);
        } else {
            own(&whole, [20, 0, 0, 0]);
        }
        events.remove(8);
        let parsed = read(&page(&events), since(20_000)).unwrap();
        own(&parsed, [20, 0, 0, 0]);
        // The tool calls of the replies that it lists stay.
        assert_eq!(
            tools(&parsed.events),
            if lists { &["toolu_2"][..] } else { &[] }
        );

        // `init` names one model and the only request another one. The total
        // of the first equals the usage of the turn as well.
        let mut events = session(vec![
            starting(0, "r0", json!({})),
            init(10_000, ENGINE),
            reply(10_500, "m1", [2, 10, 3], &[]),
            result(
                12_000,
                "r1",
                [2, 10, 3, 5],
                json!({OPUS: total([2, 10, 3, 5])}),
            ),
            init(20_000, ENGINE),
            reply_of(HAIKU, None, 20_500, "m2", [2, 10, 3], &[]),
            result(
                22_000,
                "r2",
                [2, 10, 3, 5],
                json!({OPUS: total([2, 10, 3, 5]), HAIKU: total([2, 10, 3, 5])}),
            ),
        ]);
        let whole = read(&page(&events), since(20_000)).unwrap();
        if lists {
            assert_eq!(turns(&whole.events).len(), 1);
            assert_eq!(
                turn(&whole.events, "r2", HAIKU).counts(),
                some([2, 10, 3, 5, 0])
            );
        } else {
            own(&whole, [2, 10, 3, 5]);
        }
        events.remove(5);
        own(&read(&page(&events), since(20_000)).unwrap(), [2, 10, 3, 5]);
    }
}

/// An older engine does not list the messages of a turn, and nothing else
/// proves which are its own. The turn then states its usage alone: with a model
/// if its totals name one only, and with a cost if they grew by no more.
#[test]
fn a_turn_without_a_list_states_its_own_usage_alone() {
    let mut events = three_turns();
    for at in [3, 6, 10] {
        unlist(&mut events[at]);
    }
    let parsed = all(&page(&events));
    assert_eq!(tools(&parsed.events), [""; 0]);
    assert_eq!(parsed.diagnostics.unmatched_turns, 3);
    assert_eq!(parsed.diagnostics.unreconciled_turns, 1);
    let first = turn(&parsed.events, "r1", OPUS);
    assert_eq!(first.counts(), some([2, 10, 3, 5, 0]));
    assert_eq!(first.provenance.completeness, Completeness::Complete);
    assert!(first.cost.is_some());
    // The compaction is one of the events that prove nothing.
    let last = turn(&parsed.events, "r3", OPUS);
    assert_eq!(last.counts()[..4], [Some(1), Some(20), Some(4), Some(6)]);
    assert_eq!(last.cost, None);
    assert_eq!(
        last.provenance.gap_reason.as_deref(),
        Some("unreconciled_turn")
    );

    // With two models in the totals, the turn can be of either.
    events[3]["result"]["internal_anthropic_catchall"]["modelUsage"][HAIKU] = total([1; 4]);
    let until = EventsFilter {
        until_ms: Some(T0 + 10_000),
        ..EventsFilter::default()
    };
    let parsed = read(&page(&events), until).unwrap();
    assert_eq!(turns(&parsed.events).len(), 1);
    let first = turn(&parsed.events, "r1", "unknown");
    assert_eq!(first.counts()[..4], [Some(2), Some(10), Some(3), Some(5)]);
    assert_eq!(first.cost, None);
}

/// Whatever events a file lacks, a turn that is read counts exactly the usage
/// that it states of its main loop. The records of the whole file never add to
/// it, and it never takes a tool call of another turn.
#[test]
fn an_incomplete_file_never_changes_whose_usage_it_is() {
    const THIRD: &str = "claude-sonnet-5-6";
    let v = [2, 10, 3, 5];
    let session = |lists: bool| {
        let mut third = result(
            32_000,
            "r3",
            [2, 3, 4, 5],
            json!({
                OPUS: total([11, 20, 14, 17]), HAIKU: total(v), THIRD: total([4, 0, 0, 3]),
            }),
        );
        third["result"]["internal_anthropic_catchall"]["subagent_stats"] = json!({"spawned": 1});
        let mut events = listed(vec![
            starting(0, "r0", json!({})),
            init(10_000, ENGINE),
            reply(10_500, "m1", [2, 10, 3], &["t1"]),
            result(12_000, "r1", v, json!({OPUS: total(v)})),
            // The same usage on another model than that of `init`.
            init(20_000, ENGINE),
            reply_of(HAIKU, None, 20_500, "m2", [2, 10, 3], &["t2"]),
            result(22_000, "r2", v, json!({OPUS: total(v), HAIKU: total(v)})),
            // A compaction and a subagent.
            init(30_000, ENGINE),
            compacting(30_200),
            reply(30_500, "m3", [1, 1, 1], &["t3"]),
            reply_of(THIRD, Some("t3"), 30_700, "s3", [4, 0, 0], &["t3s"]),
            reply(31_000, "m4", [1, 2, 3], &["t4"]),
            third,
            // A turn that never ended, just before one with a compaction and
            // the same input on another model.
            init(39_500, ENGINE),
            reply(39_600, "mx", [2, 10, 3], &["tx"]),
            init(40_000, ENGINE),
            compacting(40_200),
            reply_of(HAIKU, None, 40_500, "m5", [2, 10, 3], &["t5"]),
            result(
                42_000,
                "r4",
                v,
                json!({
                    OPUS: total([13, 30, 17, 22]), HAIKU: total([4, 20, 6, 10]),
                    THIRD: total([4, 0, 0, 3]),
                }),
            ),
            // Two main models, and totals that began again.
            init(50_000, ENGINE),
            reply(50_500, "m6", [2, 10, 3], &["t6"]),
            reply_of(HAIKU, None, 50_800, "m7", [3, 12, 6], &["t7"]),
            result(
                52_000,
                "r5",
                [5, 22, 9, 13],
                json!({OPUS: total(v), HAIKU: total([3, 12, 6, 8])}),
            ),
        ]);
        if !lists {
            events
                .iter_mut()
                .filter(|e| e.get("result").is_some())
                .skip(1)
                .for_each(unlist);
        }
        events
    };
    // The start of each turn, what it states, its records and its calls.
    let ended = [
        (10_000, v, 1, &["t1"][..]),
        (20_000, v, 1, &["t2"]),
        (30_000, [2, 3, 4, 5], 2, &["t3", "t3s", "t4"]),
        (40_000, v, 1, &["t5"]),
        (50_000, [5, 22, 9, 13], 2, &["t6", "t7"]),
    ];
    let of = |raw: &str, start: i64| {
        let filter = EventsFilter {
            since_ms: Some(T0 + start),
            until_ms: Some(T0 + start),
        };
        read(raw, filter).map(|parsed| parsed.events)
    };
    let usage = |events: &[EventEnvelope]| -> Vec<EventEnvelope> {
        let records = events.iter();
        let records =
            records.filter(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }));
        records.cloned().collect()
    };
    // What a report counts of usage records.
    let counted = |events: &[EventEnvelope]| {
        let mut sum = [0; 4];
        for event in events {
            if let EventPayload::RequestCompleted {
                usage,
                observed_usage,
                ..
            } = &event.payload
            {
                let known = counts_of(observed_usage.as_deref().unwrap_or(usage));
                for (sum, count) in sum.iter_mut().zip(known) {
                    *sum += count.unwrap_or(0);
                }
            }
        }
        sum
    };
    for lists in [true, false] {
        let events = session(lists);
        let whole = ended.map(|(start, ..)| of(&page(&events), start).unwrap());
        for (whole, (start, _, records, calls)) in whole.iter().zip(ended) {
            let (records, calls) = if lists {
                (records, calls)
            } else {
                (1, &[][..])
            };
            assert_eq!(turns(whole).len(), records, "{start}");
            assert_eq!(tools(whole), calls);
        }
        // One event, two events, three of the two turns that are close, and
        // every event of one kind.
        let mut lacks: Vec<Vec<usize>> = (0..events.len())
            .flat_map(|a| (a..events.len()).map(move |b| vec![a, b]))
            .collect();
        for a in 12..18 {
            lacks.extend((a..18).flat_map(|b| (b..18).map(move |c| vec![a, b, c])));
        }
        for kind in ["system", "assistant", "result"] {
            lacks.push(
                (0..events.len())
                    .filter(|at| events[*at].get(kind).is_some())
                    .collect(),
            );
        }
        let (mut read, mut joined) = (0, 0);
        for lack in lacks {
            let mut rest = events.clone();
            let gone: Vec<String> = lack.iter().map(|at| id_of(&events[*at]).into()).collect();
            rest.retain(|event| !gone.iter().any(|id| id == id_of(event)));
            let raw = page(&rest);
            for ((start, own, _, calls), whole) in ended.iter().zip(&whole) {
                let Ok(held) = of(&raw, *start) else { continue };
                read += 1;
                assert!(tools(&held).iter().all(|id| calls.contains(id)), "{gone:?}");
                let held = usage(&held);
                let context = format!("{lists} {start} without {gone:?}: {held:?}");
                if held.is_empty() {
                    continue;
                }
                assert_eq!(counted(&held), *own, "{context}");
                // What the whole file adds to it, unless the writer refuses.
                let same =
                    |a: &EventEnvelope, b: &EventEnvelope| a.ingest_event_id == b.ingest_event_id;
                let whole = usage(whole);
                let conflicts = whole
                    .iter()
                    .any(|new| held.iter().any(|old| same(old, new) && old != new));
                let mut both = held.clone();
                both.extend(
                    whole
                        .into_iter()
                        .filter(|new| !held.iter().any(|old| same(old, new))),
                );
                let mut checker = RunChecker::new(&run(1));
                for (line, event) in both.iter().enumerate() {
                    checker.push(line, event);
                }
                if !conflicts && checker.finish().is_empty() {
                    joined += 1;
                    assert_eq!(counted(&both), *own, "{context}");
                }
            }
        }
        assert!(read > 500 && joined > 300, "{read} {joined}");
    }
}

/// One turn is one Run's, and a record of its own usage alone stands for all
/// of it: the writer and `art validate` refuse whatever would count a turn
/// twice.
#[test]
fn a_turn_is_never_counted_twice() {
    // A compaction, and a subagent on another model. Without the reply of the
    // main loop, neither model is known.
    let events = |whole: bool| {
        let mut events = listed(vec![
            starting(0, "r0", json!({})),
            init(10_000, ENGINE),
            compacting(10_200),
            reply(10_500, "m1", [2, 10, 3], &["toolu_1"]),
            reply_of(HAIKU, Some("toolu_1"), 11_000, "s1", [1, 0, 0], &[]),
            reply(11_500, "m2", [1, 0, 0], &[]),
            result(
                12_000,
                "r1",
                [3, 10, 3, 5],
                json!({OPUS: total([9, 10, 3, 9]), HAIKU: total([1, 0, 0, 2])}),
            ),
        ]);
        if !whole {
            events.remove(5);
        }
        page(&events)
    };
    let of = |n: u8, raw: &str| {
        let parsed = parse(&run(n), "prod", None, raw, &EventsFilter::default());
        parsed.unwrap().events
    };
    let root = temp("events-turn-claim");
    for n in [1, 2] {
        append(
            &root,
            "demo",
            &run(n),
            &[started(&run(n)), linked(&run(n), &task(1))],
        )
        .unwrap();
    }
    let (partial, complete) = (events(false), events(true));
    assert_eq!(
        turns(&of(1, &partial)),
        ["claude_code_session_events:turn:r1:unknown"]
    );
    assert_eq!(turns(&of(1, &complete)).len(), 2);
    append(&root, "demo", &run(1), &of(1, &partial)).unwrap();
    let error = append(&root, "demo", &run(1), &of(1, &complete)).unwrap_err();
    assert!(error.contains("turn_usage_conflict"), "{error}");
    let error = append(&root, "demo", &run(2), &of(2, &complete)).unwrap_err();
    assert!(error.contains("record_owned_by_other_run"), "{error}");
    assert!(validate_data_repo(&root).unwrap().errors.is_empty());

    // The same records written by hand fail the validation.
    let file = |n: u8| repo_dir(&root, "demo").join(format!("runs/2026-12/{}.jsonl", run(n)));
    let held = std::fs::read_to_string(file(1)).unwrap();
    for (n, code) in [(1, "turn_usage_conflict"), (2, "record_owned_by_other_run")] {
        let before = std::fs::read_to_string(file(n)).unwrap();
        let mut text = before.clone();
        for event in of(n, &complete) {
            text.push_str(&serde_json::to_string(&event).unwrap());
            text.push('\n');
        }
        std::fs::write(file(n), text).unwrap();
        let errors = validate_data_repo(&root).unwrap().errors;
        assert!(format!("{errors:?}").contains(code), "{code}: {errors:?}");
        std::fs::write(file(n), before).unwrap();
    }
    assert_eq!(std::fs::read_to_string(file(1)).unwrap(), held);
    let _ = std::fs::remove_dir_all(&root);

    // A record of all that the main loop used holds what a record of one of
    // its models holds, whichever of them comes first. That of the subagent
    // proves no usage and joins both.
    let exact = {
        let v = [3, 10, 3, 5];
        let events = listed(vec![
            starting(0, "r0", json!({})),
            init(10_000, ENGINE),
            reply_of("claude-sonnet-5-6", None, 10_500, "m1", [3, 10, 3], &[]),
            result(12_000, "r1", v, json!({"claude-sonnet-5-6": total(v)})),
        ]);
        of(1, &page(&events)).remove(0)
    };
    let mut parts: Vec<EventEnvelope> = of(1, &complete);
    parts.retain(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }));
    parts.sort_by_key(|e| e.ingest_event_id.contains(HAIKU));
    let [main, subagent] = &parts[..] else {
        panic!("{parts:?}")
    };
    // A growth that is stated as usage is no longer an unproven part.
    let mut stated = subagent.clone();
    if let EventPayload::RequestCompleted {
        usage, raw_usage, ..
    } = &mut stated.payload
    {
        usage.output_tokens = raw_usage.as_ref().unwrap()["output_tokens"].as_u64();
    }
    for (records, conflict) in [
        ([main, &exact], true),
        ([&exact, main], true),
        ([main, &stated], true),
        ([main, subagent], false),
        ([subagent, &exact], false),
    ] {
        let root = temp("events-turn-shares");
        append(&root, "demo", &run(1), &[started(&run(1))]).unwrap();
        let file = repo_dir(&root, "demo").join(format!("runs/2026-12/{}.jsonl", run(1)));
        append(
            &root,
            "demo",
            &run(1),
            &records[..1].iter().copied().cloned().collect::<Vec<_>>(),
        )
        .unwrap();
        let mut text = std::fs::read_to_string(&file).unwrap();
        let added = append(&root, "demo", &run(1), std::slice::from_ref(records[1]));
        assert_eq!(added.is_err(), conflict);
        if let Err(error) = added {
            assert!(error.contains("turn_usage_conflict"), "{error}");
            assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        }
        text.push_str(&serde_json::to_string(records[1]).unwrap());
        text.push('\n');
        std::fs::write(&file, text).unwrap();
        let errors = format!("{:?}", validate_data_repo(&root).unwrap().errors);
        assert_eq!(errors.contains("turn_usage_conflict"), conflict, "{errors}");
        let _ = std::fs::remove_dir_all(&root);
    }

    // The two records of the whole turn are no conflict, and with a proven
    // part of one of them alone the report has a lower bound.
    let summary = summary(&of(1, &complete));
    assert_eq!(summary.turn_usage_records, 2);
    assert_eq!(summary.output_tokens, None);
    assert_eq!(summary.observed_output_tokens, Some(5));
}

/// An auxiliary call to the model of the turn is in the running totals like a
/// compaction and a subagent: no report counts what may be its usage.
#[test]
fn an_auxiliary_call_to_the_same_model_raises_no_lower_bound() {
    // The main loop used 10 tokens, the compaction 5, and an auxiliary call
    // 100. The turn after it has nothing but its own usage.
    let events = listed(vec![
        starting(0, "r0", json!({})),
        init(10_000, ENGINE),
        compacting(10_200),
        reply(10_500, "m1", [4, 3, 2], &[]),
        result(
            12_000,
            "r1",
            [4, 3, 2, 1],
            json!({OPUS: total([84, 13, 12, 6])}),
        ),
        init(20_000, ENGINE),
        reply(20_500, "m2", [1, 1, 1], &[]),
        result(
            22_000,
            "r2",
            [1, 1, 1, 1],
            json!({OPUS: total([85, 14, 13, 7])}),
        ),
    ]);
    let parsed = all(&page(&events));
    assert_eq!(
        turn(&parsed.events, "r1", OPUS).unseparated(),
        ([84, 13, 12, 6, 0], Some([4, 3, 2, 1]))
    );
    assert_eq!(parsed.diagnostics, Diagnostics::default());
    let summary = summary(&parsed.events);
    assert_eq!((summary.input_tokens, summary.output_tokens), (None, None));
    assert_eq!(summary.observed_input_tokens, Some(9 + 3));
    assert_eq!(summary.observed_output_tokens, Some(1 + 1));
    // The cost of the first turn is unknown, never the one of all calls.
    assert_eq!(summary.estimated_cost_usd, None);
    assert_eq!(summary.observed_estimated_cost_usd, Some(0.004));

    // Nothing tells which of two models of the main loop the turn's own usage
    // is of, so the turn has one record without a model.
    let mut events = events;
    events[3] = reply(10_500, "m1", [3, 3, 2], &[]);
    events.insert(4, reply_of(HAIKU, None, 11_000, "m3", [1, 0, 0], &[]));
    events[5] = result(
        12_000,
        "r1",
        [4, 3, 2, 1],
        json!({OPUS: total([83, 13, 12, 5]), HAIKU: total([1, 0, 0, 1])}),
    );
    let parsed = all(&page(&listed(events)[..6]));
    assert_eq!(turns(&parsed.events).len(), 1);
    let own = turn(&parsed.events, "r1", "unknown");
    assert_eq!(own.counts()[..4], [4, 3, 2, 1].map(Some));
    assert_eq!(
        own.provenance.gap_reason.as_deref(),
        Some("unreconciled_turn")
    );
}

/// A harness can save a tool result as content blocks, with the page as an
/// escaped string.
#[test]
fn a_page_inside_a_content_block_is_read() {
    let raw = fixture();
    let split = raw.rfind("{\"ccr\"").unwrap();
    let (newer, older) = raw.split_at(split);
    let blocks = json!([{"type": "text", "text": older}]);
    let pretty = serde_json::to_string_pretty(&json!([
        {"type": "text", "text": PLANTED},
        {"type": "text", "text": newer},
    ]));
    let wrapped = format!("{}\n{blocks}", pretty.unwrap());
    let ids = |raw: &str| serde_json::to_value(all(raw).events).unwrap();
    assert_eq!(ids(&wrapped), ids(&raw));
    // A page that is cut off inside a block is still refused.
    let cut = json!([{"type": "text", "text": older[..older.len() - 9]}]).to_string();
    assert!(err(&cut).contains("(invalid_json)"));
}

/// A turn belongs to the Run that was active when it began, or else to the
/// first one that started in it, whatever other Runs start before it ends.
#[test]
fn a_turn_belongs_to_the_run_in_which_it_began() {
    let mut session = three_turns();
    session.extend([init(40_000, ENGINE), reply(40_500, "m4", [1, 1, 1], &[])]);
    let list = |raw: &str, run: (i64, Option<i64>), previous: Option<i64>| {
        let filter = EventsFilter {
            since_ms: Some(T0 + run.0),
            until_ms: run.1.map(|at| T0 + at),
        };
        let previous = previous.map(|at| T0 + at);
        let listed = claude_events::turns(None, raw, &filter, previous).unwrap();
        let starts = listed.turns.iter();
        let starts: Vec<_> = starts
            .map(|turn| (turn.started_at_ms.map(|at| at - T0), turn.refusal.clone()))
            .collect();
        (
            starts,
            listed.since_ms.map(|at| at - T0),
            listed.until_ms,
            listed.read_before_id,
        )
    };
    let ended = |at: i64| (Some(at), None);
    let open = (None, None);
    let whole = page(&session);

    // The first Run started in the first turn, before which no Run was
    // active, and ended in the second. The next one started in the same turn.
    let first = (10_600, Some(21_000));
    let second = (21_500, None);
    let (turns_of_first, since_ms, until_ms, _) = list(&whole, first, None);
    assert_eq!(turns_of_first, [ended(10_000), ended(20_000)]);
    assert!(since_ms.unwrap() <= 10_000);
    assert_eq!(until_ms, Some(T0 + 20_000));
    let of_second = (vec![ended(30_000), open.clone()], Some(20_001), None, None);
    assert_eq!(list(&whole, second, first.1), of_second);
    // Its bounds select its own turns alone.
    let parsed = read(&whole, since(20_001)).unwrap();
    assert_eq!(tools(&parsed.events), ["toolu_3"]);

    // The pages need not reach back to the start of the shared turn.
    let newest = page_before(&session, None, 7);
    assert!(newest.contains("r2") && !newest.contains("init-20000"));
    assert_eq!(list(&newest, second, first.1), of_second);
    // While its start is not here and it is open, it can be anyone's.
    let early = page_before(&session[..6], None, 1);
    let (listed, .., cursor) = list(&early, second, first.1);
    assert_eq!(listed, [(None, Some("missing_turn_baseline".to_owned()))]);
    assert_eq!(cursor.as_deref(), Some(id_of(&session[5])));
    // With its start, it is the first Run's also before it has ended.
    let early = page(&session[..6]);
    assert_eq!(list(&early, second, first.1), (vec![], None, None, None));
    assert_eq!(list(&early, first, None).0, [ended(10_000), open.clone()]);

    // A Run that started and ended in it has no turn, and the next one goes on
    // after it. A Run that ended before the turn began has no part in it.
    let (within, last) = ((21_500, Some(21_600)), (21_700, None));
    assert_eq!(list(&whole, within, first.1), (vec![], None, None, None));
    assert_eq!(list(&whole, last, within.1), of_second);
    assert_eq!(
        list(&whole, second, Some(15_000)).0,
        [ended(20_000), ended(30_000), open]
    );
}

/// An import takes the bounds of a listing that names no refusal and no page to
/// read, whatever other pages the file holds, and gives the listed turns. Until
/// then it fails with the first refusal that the listing names.
#[test]
fn an_import_takes_the_bounds_of_its_listing() {
    let mut session = three_turns();
    session.extend([
        // The worker restarted.
        starting(33_000, "w", json!({OPUS: total([110, 40, 7, 71])})),
        init(40_000, ENGINE),
        reply(40_500, "m4", [1, 1, 1], &["toolu_4"]),
        result(
            42_000,
            "r4",
            [1, 1, 1, 1],
            json!({OPUS: total([111, 41, 8, 72])}),
        ),
        init(50_000, ENGINE),
        reply(50_500, "m5", [1, 1, 1], &["toolu_5"]),
    ]);
    let session = listed(session);
    let check = |raw: &str, run: (i64, Option<i64>), previous: Option<i64>| {
        let filter = EventsFilter {
            since_ms: Some(T0 + run.0),
            until_ms: run.1.map(|at| T0 + at),
        };
        let previous = previous.map(|at| T0 + at);
        let listed = claude_events::turns(None, raw, &filter, previous).unwrap();
        let bounds = EventsFilter {
            since_ms: listed.since_ms,
            until_ms: listed.until_ms,
        };
        if listed.turns.is_empty() {
            return listed.read_before_id;
        }
        let import = read(raw, bounds);
        match listed.turns.iter().find_map(|turn| turn.refusal.clone()) {
            Some(code) => {
                let error = import.unwrap_err();
                assert!(error.contains(&format!("({code})")), "{code}: {error}");
            }
            None => {
                let import = import.unwrap();
                let mut starts: Vec<_> = (import.events.iter())
                    .filter_map(|event| match &event.payload {
                        EventPayload::RequestCompleted { started_at_ms, .. } => *started_at_ms,
                        _ => None,
                    })
                    .collect();
                starts.dedup();
                let turns = listed.turns.iter();
                let ended: Vec<_> = turns.filter_map(|turn| turn.started_at_ms).collect();
                assert_eq!(starts, ended);
                assert_eq!(import.pending.tail_only, ended.len() < listed.turns.len());
            }
        }
        listed.read_before_id
    };

    // Two saved pages with a gap: the first ends with a turn, the second
    // begins with the end of the next one. The Run before ended in that one.
    let apart = format!("{}{}", page(&session[..4]), page(&session[6..11]));
    let second = claude_events::turns(None, &apart, &since(21_500), Some(T0 + 21_000)).unwrap();
    assert_eq!(second.turns.len(), 1);
    assert_eq!(second.turns[0].refusal, None);
    assert_eq!(second.since_ms, Some(T0 + 20_001));
    assert_eq!(second.read_before_id, None);
    let parsed = read(&apart, since(20_001)).unwrap();
    assert_eq!(tools(&parsed.events), ["toolu_3"]);
    // From the start of the turn whose events are missing, it is refused.
    let error = read(&apart, since(20_000)).unwrap_err();
    assert!(error.contains("(unconnected_pages)"), "{error}");

    // Any older page, any newer one, and any Run.
    let runs = [
        ((10_600, None), None),
        ((21_500, None), Some(21_000)),
        ((21_500, Some(31_000)), Some(21_000)),
        ((31_500, Some(41_000)), Some(31_000)),
        ((33_500, None), None),
        ((33_500, None), Some(31_000)),
        ((41_500, None), Some(41_000)),
    ];
    let mut read_on = 0;
    for older in 1..session.len() {
        for newer in older..session.len() - 1 {
            for (run, previous) in runs {
                // Pages that state no older events, and those that do.
                let old = page(&session[older.saturating_sub(4)..older]);
                check(&format!("{old}{}", page(&session[newer..])), run, previous);
                let old = page_before(&session, Some(id_of(&session[older])), 4);
                let limit = session.len() - newer;
                let mut raw = format!("{old}{}", page_before(&session, None, limit));
                while let Some(cursor) = check(&raw, run, previous) {
                    raw.push_str(&page_before(&session, Some(&cursor), 3));
                    read_on += 1;
                }
                // Now nothing is refused, and the turns are the right ones.
                let filter = EventsFilter {
                    since_ms: Some(T0 + run.0),
                    until_ms: run.1.map(|at| T0 + at),
                };
                let previous = previous.map(|at| T0 + at);
                let of = |raw: &str| claude_events::turns(None, raw, &filter, previous).unwrap();
                assert_eq!(of(&raw), of(&page(&session)), "{older} {newer} {run:?}");
            }
        }
    }
    assert!(read_on > 500, "{read_on}");
}

/// The turns of a Run and the page to read next come from the pages at hand,
/// also while an import of them is still refused.
#[test]
fn the_turns_of_a_run_are_found_page_by_page() {
    let mut session = three_turns();
    session.extend([init(40_000, ENGINE), reply(40_500, "m4", [1, 1, 1], &[])]);
    let list = |raw: &str, since: Option<i64>, until: Option<i64>| {
        let filter = EventsFilter {
            since_ms: since.map(|at| T0 + at),
            until_ms: until.map(|at| T0 + at),
        };
        claude_events::turns(None, raw, &filter, None).unwrap()
    };
    let ended = |start: i64, refusal: Option<&str>| TurnSpan {
        started_at_ms: Some(T0 + start),
        ended_at_ms: Some(T0 + start + 2_000),
        refusal: refusal.map(str::to_owned),
    };
    let open = TurnSpan {
        started_at_ms: None,
        ended_at_ms: None,
        refusal: None,
    };
    // The Run started in the second turn. The newest page begins in the
    // third, which lacks its baseline.
    let newest = page_before(&session, None, 6);
    let first = list(&newest, Some(21_000), None);
    assert_eq!(
        first.turns,
        [ended(30_000, Some("missing_turn_baseline")), open.clone()]
    );
    let next = first.read_before_id.unwrap();
    assert_eq!(next, id_of(&session[8]));
    // The next page ends in the event that it shares with the first one.
    let two = format!("{newest}{}", page_before(&session, Some(&next), 6));
    let second = list(&two, Some(21_000), None);
    assert_eq!(
        second,
        Turns {
            turns: vec![ended(20_000, None), ended(30_000, None), open.clone()],
            since_ms: Some(T0 + 10_001),
            until_ms: None,
            read_before_id: None,
        }
    );
    // With its end known, the Run has an upper bound of whole turns.
    let bounded = list(&two, Some(21_000), Some(31_000));
    assert_eq!(bounded.turns.len(), 2);
    assert_eq!(
        (bounded.since_ms, bounded.until_ms),
        (Some(T0 + 10_001), Some(T0 + 30_000))
    );
    // A Run of the open turn selects it before its start is known, and by the
    // same bound once it has ended.
    let last = list(&two, Some(40_600), None);
    assert_eq!(last.turns, [open]);
    assert_eq!(last.since_ms, Some(T0 + 30_001));
    let mut later = session.clone();
    later.push(result(
        42_000,
        "r4",
        [1, 1, 1, 1],
        json!({OPUS: total([111, 41, 8, 72])}),
    ));
    let whole = list(&page(&later), Some(40_600), None);
    assert_eq!(whole.turns, [ended(40_000, None)]);
    assert_eq!(whole.since_ms, last.since_ms);
    // Without a lower bound every turn is asked for, up to the first page.
    let all_turns = list(&two, None, None);
    assert!(all_turns.read_before_id.is_some());
    let whole = list(&page(&session), None, None);
    assert_eq!(whole.read_before_id, None);
    assert_eq!(whole.turns.len(), 4);

    // The newest page holds the end of a long turn and neither its `init` nor
    // the result before it, or nothing that is read at all. The page before
    // it is named all the same, up to the one that begins the turn.
    let mut session = three_turns();
    let output = |at: i64| event("system", at, &format!("o{at}"), json!({"subtype": "hook"}));
    session.splice(
        10..10,
        (0..6).map(|n| reply(30_600 + n * 100, "m3", [1, 20, 4], &[])),
    );
    for tail in [None, Some(4)] {
        session.extend((0..tail.unwrap_or(0)).map(|n| output(32_100 + n)));
        let mut text = page_before(&session, None, 4);
        let mut pages = 1;
        let listed = loop {
            let listed = list(&text, Some(31_000), Some(33_000));
            let Some(cursor) = &listed.read_before_id else {
                break listed;
            };
            match (listed.turns.as_slice(), tail) {
                ([], Some(_)) => {}
                (turns, _) => {
                    assert_eq!(turns, [ended(30_000, Some("missing_turn_baseline"))]);
                    let error = read(&text, since(30_000)).unwrap_err();
                    assert!(error.contains("(missing_turn_baseline)"), "{error}");
                }
            }
            text = format!("{}{text}", page_before(&session, Some(cursor), 4));
            pages += 1;
        };
        assert_eq!(listed.turns, [ended(30_000, None)]);
        assert_eq!(
            (listed.since_ms, listed.until_ms),
            (Some(T0 + 20_001), Some(T0 + 30_000))
        );
        assert_eq!(pages, if tail.is_some() { 5 } else { 4 });
    }

    // The totals of a restarted worker give a baseline, but a turn of the
    // Run can still lie before them.
    let mut session = three_turns();
    session.insert(
        7,
        starting(23_000, "w", json!({OPUS: total([102, 10, 3, 55])})),
    );
    let newest = page_before(&session, None, 5);
    let listed = list(&newest, Some(21_000), None);
    assert_eq!(listed.turns, [ended(30_000, None)]);
    assert!(listed.read_before_id.is_some());
    // The bound after such a result leaves room for the time that the
    // platform took to receive it.
    assert_eq!(listed.since_ms, Some(T0 + 22_000));
    assert_eq!(
        list(&page(&session), Some(29_000), None).since_ms,
        listed.since_ms
    );
}
