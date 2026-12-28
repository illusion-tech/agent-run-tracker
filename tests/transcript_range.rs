//! In-place range import of Claude Code session transcripts
//! (`docs/sources/claude_code_transcript.md`, Range import).
mod support;

use agent_run_tracker::adapters::claude_code::parse_claude_code_range;
use agent_run_tracker::adapters::claude_transcript::{Parsed, Pending, TranscriptFilter};
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    Provenance, RunStatus,
};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use serde_json::{Value, json};
use support::{append, linked, reading, repo_dir, run, started, task, temp};

const VERSION: &str = "2.1.335";
/// 2026-12-08T10:00:00Z, the bound between Runs in these tests.
const T: i64 = 1_796_724_000_000;

/// A time `offset` seconds after 09:59:00.
fn at(offset: u32) -> String {
    let total = 9 * 3600 + 59 * 60 + offset;
    format!(
        "2026-12-08T{:02}:{:02}:{:02}.000Z",
        total / 3600,
        total / 60 % 60,
        total % 60
    )
}

/// 09:59:58, 10:00:00 and so on, as `at` offsets.
const S58: u32 = 58;
const S00: u32 = 60;

fn envelope(session: &str, kind: &str, uuid: &str, offset: u32) -> Value {
    json!({
        "type": kind, "sessionId": session, "uuid": uuid, "parentUuid": null,
        "timestamp": at(offset), "version": VERSION, "entrypoint": "claude-desktop",
    })
}

fn api(session: &str, id: &str, offset: u32) -> Value {
    json!({
        "type": "api-request", "sessionId": session, "id": id, "timestamp": at(offset),
        "version": VERSION, "params": {"model": "claude", "output_config": {"effort": "medium"}},
    })
}

/// The terminal block of message `id`, answering `request`, with a tool.
fn reply(session: &str, id: &str, request: &str, offset: u32, tool: Option<&str>) -> Value {
    let mut record = envelope(session, "assistant", &format!("{id}-a"), offset);
    let content = match tool {
        Some(tool) => json!([{"type": "tool_use", "id": tool, "name": "Read", "input": {}}]),
        None => json!([{"type": "text", "text": "x"}]),
    };
    record["requestRef"] = json!(request);
    record["message"] = json!({
        "id": id, "model": "claude", "stop_reason": "end_turn", "content": content,
        "usage": {"input_tokens": 7, "cache_read_input_tokens": 0,
                  "cache_creation_input_tokens": 0, "output_tokens": 5},
    });
    record
}

fn result(session: &str, tool: &str, offset: u32) -> Value {
    let mut record = envelope(session, "user", &format!("{tool}-r"), offset);
    record["message"] =
        json!({"content": [{"type": "tool_result", "tool_use_id": tool, "content": "x"}]});
    record
}

/// A record outside every message, which completes the message before it.
fn progress(session: &str, offset: u32) -> Value {
    json!({"type": "progress", "sessionId": session, "timestamp": at(offset), "version": VERSION})
}

fn log(records: &[Value]) -> String {
    records.iter().map(|r| format!("{r}\n")).collect()
}

fn parse(run: &str, text: &str, since: Option<i64>, until: Option<i64>, finalize: bool) -> Parsed {
    try_parse(run, text, since, until, finalize).unwrap()
}

fn try_parse(
    run: &str,
    text: &str,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    finalize: bool,
) -> Result<Parsed, String> {
    let filter = TranscriptFilter {
        since_ms,
        until_ms,
        finalize,
        cutoff: None,
    };
    parse_claude_code_range(run, "prod", None, &filter, text)
}

/// The pending requests and tools, apart from whether they are the tail.
fn counts(pending: Pending) -> (usize, usize) {
    (pending.pending_requests, pending.pending_tools)
}

fn kinds(events: &[EventEnvelope]) -> Vec<String> {
    let mut found: Vec<String> = events.iter().map(|e| e.ingest_event_id.clone()).collect();
    found.sort();
    found
}

/// Request A starts at 09:59:58 with its `api-request`, holds tool T whose
/// result is written at 10:00:01, and ends at 10:00:02; request B starts at
/// 10:00:03.
fn two_requests() -> Vec<Value> {
    vec![
        api("S", "A-req", S58),
        reply("S", "A", "A-req", S00 + 2, Some("T")),
        result("S", "T", S00 + 1),
        api("S", "B-req", S00 + 3),
        reply("S", "B", "B-req", S00 + 4, None),
        progress("S", S00 + 5),
    ]
}

fn report(root: &std::path::Path, task: &str) -> TaskSummary {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&repo_dir(root, "demo")).unwrap();
    db.task_summary(task).unwrap()
}

#[test]
fn the_bound_follows_the_start_of_each_request() {
    let r = run(1);
    let text = log(&two_requests());
    let early = parse(&r, &text, None, Some(T - 1), false);
    let late = parse(&r, &text, Some(T), None, false);
    let whole = parse(&r, &text, None, None, false);
    // A takes its tool and the tool's result, though both are dated after
    // the bound; B is the later range's only request.
    assert_eq!(early.events.len(), 2);
    assert!(
        early
            .events
            .iter()
            .all(|e| e.ingest_event_id.contains('A') || e.ingest_event_id.contains('T'))
    );
    assert_eq!(late.events.len(), 1);
    assert_eq!(counts(early.pending), (0, 0));
    assert_eq!(counts(late.pending), (0, 0));
    let mut both = early.events.clone();
    both.extend(late.events.clone());
    assert_eq!(kinds(&both), kinds(&whole.events));
    // A selected unit is the record the whole import gives.
    for event in &both {
        let same = whole
            .events
            .iter()
            .find(|e| e.ingest_event_id == event.ingest_event_id)
            .unwrap();
        assert!(event.same_record(same));
    }
}

#[test]
fn whole_ranged_and_appended_imports_agree() {
    let records = two_requests();
    let whole_root = temp("range-whole");
    let ranged_root = temp("range-ranged");
    let (a, b) = (run(1), run(2));
    for root in [&whole_root, &ranged_root] {
        append(root, "demo", &a, &[started(&a), linked(&a, &task(9))]).unwrap();
    }
    append(
        &whole_root,
        "demo",
        &a,
        &parse(&a, &log(&records), None, None, true).events,
    )
    .unwrap();
    // Range by range after each append, into one Run.
    for end in 1..=records.len() {
        let text = log(&records[..end]);
        for (since, until) in [(None, Some(T - 1)), (Some(T), None)] {
            let parsed = parse(&a, &text, since, until, end == records.len());
            append(&ranged_root, "demo", &a, &parsed.events).unwrap();
        }
    }
    let (whole, ranged) = (
        report(&whole_root, &task(9)),
        report(&ranged_root, &task(9)),
    );
    assert_eq!(format!("{whole:?}"), format!("{ranged:?}"));
    assert_eq!(whole.single_model_requests, 2);
    assert_eq!(whole.tool_logical_calls, 1);
    // Adjacent ranges into two Runs: each takes the units its range holds.
    let two = temp("range-two");
    append(&two, "demo", &a, &[started(&a), linked(&a, &task(9))]).unwrap();
    append(&two, "demo", &b, &[started(&b), linked(&b, &task(9))]).unwrap();
    let text = log(&records);
    append(
        &two,
        "demo",
        &a,
        &parse(&a, &text, None, Some(T - 1), true).events,
    )
    .unwrap();
    append(
        &two,
        "demo",
        &b,
        &parse(&b, &text, Some(T), None, true).events,
    )
    .unwrap();
    let s = report(&two, &task(9));
    assert_eq!((s.single_model_requests, s.tool_logical_calls), (2, 1));
    for root in [whole_root, ranged_root, two] {
        let _ = std::fs::remove_dir_all(root);
    }
}

#[test]
fn a_request_in_flight_stays_with_the_range_of_its_start() {
    let (a, b) = (run(1), run(2));
    let root = temp("range-flight");
    append(&root, "demo", &a, &[started(&a), linked(&a, &task(9))]).unwrap();
    append(&root, "demo", &b, &[started(&b), linked(&b, &task(9))]).unwrap();
    let all = two_requests();
    // Only A's api-request is written when Run A ends.
    let first = parse(&a, &log(&all[..1]), None, Some(T - 1), false);
    assert!(first.events.is_empty());
    assert_eq!(counts(first.pending), (1, 0));
    // B's range never takes A, whatever is written by then.
    let text = log(&all);
    let later = parse(&b, &text, Some(T), None, false);
    assert!(
        later
            .events
            .iter()
            .all(|e| !e.ingest_event_id.contains(":A"))
    );
    append(&root, "demo", &b, &later.events).unwrap();
    // A's range again: A once, with its tool.
    let again = parse(&a, &text, None, Some(T - 1), false);
    assert_eq!(again.events.len(), 2);
    assert_eq!(counts(again.pending), (0, 0));
    let written = append(&root, "demo", &a, &again.events).unwrap();
    assert_eq!(written.written, 2);
    let replay = append(&root, "demo", &a, &again.events).unwrap();
    assert_eq!((replay.written, replay.skipped_duplicates), (0, 2));
    let whole = parse(&a, &text, None, None, true);
    assert_eq!(whole.events.len(), 3);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_tool_may_follow_its_request_and_stays_with_its_range() {
    let (a, b) = (run(1), run(2));
    let root = temp("range-tool");
    append(&root, "demo", &a, &[started(&a), linked(&a, &task(9))]).unwrap();
    append(&root, "demo", &b, &[started(&b), linked(&b, &task(9))]).unwrap();
    // A is complete, its tool result not yet written.
    let mut records = vec![
        api("S", "A-req", S58),
        reply("S", "A", "A-req", S00 + 2, Some("T")),
        progress("S", S00 + 2),
    ];
    let first = parse(&a, &log(&records), None, Some(T - 1), false);
    assert_eq!(first.events.len(), 1);
    assert_eq!(counts(first.pending), (0, 1));
    append(&root, "demo", &a, &first.events).unwrap();
    records.push(result("S", "T", S00 + 3));
    records.push(api("S", "B-req", S00 + 4));
    records.push(reply("S", "B", "B-req", S00 + 5, None));
    records.push(progress("S", S00 + 6));
    let text = log(&records);
    let later = parse(&b, &text, Some(T), None, false);
    assert_eq!(later.events.len(), 1, "B's range takes only B");
    append(&root, "demo", &b, &later.events).unwrap();
    let again = parse(&a, &text, None, Some(T - 1), false);
    let written = append(&root, "demo", &a, &again.events).unwrap();
    assert_eq!((written.written, written.skipped_duplicates), (1, 1));
    let replay = append(&root, "demo", &a, &again.events).unwrap();
    assert_eq!(replay.written, 0);
    let s = report(&root, &task(9));
    assert_eq!((s.single_model_requests, s.tool_logical_calls), (2, 1));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_tool_result_before_its_message_is_complete_waits_with_it() {
    let r = run(1);
    let mut records = vec![
        api("S", "A-req", S58),
        reply("S", "A", "A-req", S00, Some("T")),
        result("S", "T", S00 + 1),
    ];
    let waiting = parse(&r, &log(&records), None, None, false);
    assert!(waiting.events.is_empty());
    assert_eq!(counts(waiting.pending), (1, 1));
    records.push(progress("S", S00 + 2));
    let done = parse(&r, &log(&records), None, None, false);
    assert_eq!(done.events.len(), 2);
    assert_eq!(counts(done.pending), (0, 0));
}

#[test]
fn pending_is_the_tail_only_when_the_last_request_holds_all_of_it() {
    let r = run(1);
    // A is done; B, the last request, runs a tool that has no result yet,
    // as the request that runs the import in its own session.
    let mut records = vec![
        api("S", "A-req", S58),
        reply("S", "A", "A-req", S00, Some("T")),
        result("S", "T", S00 + 1),
        progress("S", S00 + 2),
        api("S", "B-req", S00 + 3),
        reply("S", "B", "B-req", S00 + 4, Some("U")),
    ];
    let tail = parse(&r, &log(&records), None, None, false).pending;
    assert_eq!((counts(tail), tail.tail_only), ((1, 1), true));
    // Once B is complete, only its tool is pending, still the tail.
    records.push(progress("S", S00 + 5));
    let tool = parse(&r, &log(&records), None, None, false).pending;
    assert_eq!((counts(tool), tool.tail_only), ((0, 1), true));
    // A request after B makes B's tool pending in the middle of the file.
    records.push(api("S", "C-req", S00 + 6));
    records.push(reply("S", "C", "C-req", S00 + 7, None));
    records.push(progress("S", S00 + 8));
    let middle = parse(&r, &log(&records), None, None, false).pending;
    assert_eq!((counts(middle), middle.tail_only), ((0, 1), false));
    // A range that ends before C keeps B's tool pending, and C still
    // follows B in the file.
    let cut = parse(&r, &log(&records), None, Some(T + 5_000), false).pending;
    assert_eq!((counts(cut), cut.tail_only), ((0, 1), false));
    // Nothing pending is no tail.
    records.push(result("S", "U", S00 + 9));
    let none = parse(&r, &log(&records), None, None, false).pending;
    assert_eq!((counts(none), none.tail_only), ((0, 0), false));
}

#[test]
fn pending_in_two_requests_is_not_the_tail() {
    let r = run(1);
    // A's tool has no result and B, the last request, is in flight.
    let records = vec![
        api("S", "A-req", S58),
        reply("S", "A", "A-req", S00, Some("T")),
        progress("S", S00 + 1),
        api("S", "B-req", S00 + 2),
    ];
    let pending = parse(&r, &log(&records), None, None, false).pending;
    assert_eq!((counts(pending), pending.tail_only), ((1, 1), false));
}

#[test]
fn pending_counts_speak_for_their_own_file_and_range() {
    let r = run(1);
    // The session file has A in flight; a subagent file has nothing pending.
    let session = log(&[api("S", "A-req", S58)]);
    let subagent = log(&[
        api("S", "X-req", S00 + 1),
        reply("S", "X", "X-req", S00 + 2, None),
        progress("S", S00 + 3),
    ]);
    assert_eq!(
        counts(parse(&r, &session, None, None, false).pending),
        (1, 0)
    );
    assert_eq!(
        counts(parse(&r, &subagent, None, None, false).pending),
        (0, 0)
    );
    // One file in two ranges: the early range has A in flight, the later
    // range selects nothing.
    assert_eq!(
        counts(parse(&r, &session, None, Some(T - 1), false).pending),
        (1, 0)
    );
    assert_eq!(
        counts(parse(&r, &session, Some(T), None, false).pending),
        (0, 0)
    );
}

/// `run_ended` of `run`, declaring `gap` when one is given.
fn ended(run: &str, gap: Option<&str>) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: format!("art_cli:{run}:run_ended"),
        native_event_id: None,
        run_id: run.to_owned(),
        recorded_at_ms: Some(1_796_724_010_000),
        payload: EventPayload::RunEnded {
            status: RunStatus::Succeeded,
            ended_at_ms: 1_796_724_010_000,
            run_wall_time_ms: 1,
            known_wait_time_ms: None,
            provenance: Provenance {
                source: "art_cli".to_owned(),
                producer_instance_id: run.to_owned(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: MetricScope::RunSelf,
                completeness: if gap.is_some() {
                    Completeness::Partial
                } else {
                    Completeness::Complete
                },
                gap_reason: gap.map(str::to_owned),
                adapter_version: "test".to_owned(),
            },
            tool_gaps: Vec::new(),
            removed: Default::default(),
        },
    }
}

#[test]
fn a_run_ended_with_pending_units_keeps_the_task_totals_unknown() {
    let (codex, claude) = (run(1), run(2));
    let root = temp("range-declared");
    append(
        &root,
        "demo",
        &codex,
        &[
            started(&codex),
            linked(&codex, &task(9)),
            // Prove the Codex increment independently of the pending Claude range.
            reading(&codex, "origin", 90, 0, 0),
            reading(&codex, "first", 100, 10, 3),
        ],
    )
    .unwrap();
    append(&root, "demo", &codex, &[ended(&codex, None)]).unwrap();
    append(
        &root,
        "demo",
        &claude,
        &[started(&claude), linked(&claude, &task(9))],
    )
    .unwrap();
    let flight = log(&[api("S", "A-req", S58)]);
    let first = parse(&claude, &flight, None, Some(T - 1), false);
    assert_eq!(counts(first.pending), (1, 0));
    append(&root, "demo", &claude, &first.events).unwrap();
    append(
        &root,
        "demo",
        &claude,
        &[ended(&claude, Some("missing_response_records"))],
    )
    .unwrap();
    let before = report(&root, &task(9));
    assert_eq!(
        (before.output_tokens, before.request_count_known),
        (None, false)
    );
    assert_eq!(before.observed_output_tokens, Some(3));
    let text = log(&[
        api("S", "A-req", S58),
        reply("S", "A", "A-req", S00, None),
        progress("S", S00 + 1),
    ]);
    append(
        &root,
        "demo",
        &claude,
        &parse(&claude, &text, None, Some(T - 1), false).events,
    )
    .unwrap();
    let after = report(&root, &task(9));
    assert_eq!(
        (after.output_tokens, after.request_count_known),
        (None, false)
    );
    assert_eq!(after.observed_output_tokens, Some(8));
    let _ = std::fs::remove_dir_all(&root);

    // A range that selects nothing needs no declaration.
    let root = temp("range-empty");
    append(
        &root,
        "demo",
        &codex,
        &[
            started(&codex),
            linked(&codex, &task(9)),
            // Prove the Codex increment independently of the pending Claude range.
            reading(&codex, "origin", 90, 0, 0),
            reading(&codex, "first", 100, 10, 3),
        ],
    )
    .unwrap();
    append(&root, "demo", &codex, &[ended(&codex, None)]).unwrap();
    append(
        &root,
        "demo",
        &claude,
        &[started(&claude), linked(&claude, &task(9))],
    )
    .unwrap();
    let empty = parse(&claude, &flight, Some(T), None, false);
    assert_eq!(counts(empty.pending), (0, 0));
    assert!(empty.events.is_empty());
    append(&root, "demo", &claude, &[ended(&claude, None)]).unwrap();
    let s = report(&root, &task(9));
    assert_eq!(s.observed_output_tokens, Some(3));
    assert_eq!(
        s.runs.iter().filter(|run| run.gap_reason.is_some()).count(),
        1
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn ownership_is_checked_only_for_the_selected_records() {
    let (parent, child) = (run(1), run(2));
    let root = temp("range-derived");
    append(
        &root,
        "demo",
        &parent,
        &[started(&parent), linked(&parent, &task(9))],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &child,
        &[started(&child), linked(&child, &task(9))],
    )
    .unwrap();
    let a = [
        api("P", "A-req", S58),
        reply("P", "A", "A-req", S58 + 1, None),
        progress("P", S58 + 2),
    ];
    append(
        &root,
        "demo",
        &parent,
        &parse(&parent, &log(&a), None, None, false).events,
    )
    .unwrap();
    // The derived session copies A and appends its own B.
    let mut derived = a.to_vec();
    derived.extend([
        api("D", "B-req", S00 + 3),
        reply("D", "B", "B-req", S00 + 4, None),
        progress("D", S00 + 5),
    ]);
    let text = log(&derived);
    let file = support::run_file(&root, "demo", &child);
    let before = std::fs::read(&file).unwrap();
    let whole = append(
        &root,
        "demo",
        &child,
        &parse(&child, &text, None, None, false).events,
    );
    assert!(whole.unwrap_err().contains("record_owned_by_other_run"));
    assert_eq!(std::fs::read(&file).unwrap(), before);
    let own = append(
        &root,
        "demo",
        &child,
        &parse(&child, &text, Some(T), None, false).events,
    )
    .unwrap();
    assert_eq!(own.written, 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_ranged_import_needs_the_start_of_every_unit() {
    let r = run(1);
    let mut block = reply("S", "A", "A-req", S00, None);
    block.as_object_mut().unwrap().remove("timestamp");
    let text = log(&[block, progress("S", S00 + 1)]);
    assert_eq!(parse(&r, &text, None, None, false).events.len(), 1);
    let err = try_parse(&r, &text, Some(T), None, false).unwrap_err();
    assert!(err.contains("missing_range_timestamp"), "{err}");
}

#[test]
fn a_range_never_accepts_a_file_the_whole_import_rejects() {
    let r = run(1);
    let mut old = api("S", "O-req", 1);
    old["version"] = json!("2.1.334");
    let mut records = vec![old];
    records.extend(two_requests());
    let err = try_parse(&r, &log(&records), Some(T), None, false).unwrap_err();
    assert!(err.contains("unsupported_engine_version"), "{err}");
}

/// A continued session carries the tail of the previous one into its own
/// file under its own `sessionId`, and a carried block may state zero
/// counters beside the reasoning it kept. Such a contradiction belongs to
/// its unit: the whole import fails on it, and a range that leaves the
/// carried message out imports the session's own requests.
#[test]
fn a_carried_record_that_contradicts_itself_fails_only_when_selected() {
    let r = run(1);
    let mut carried = envelope("S", "assistant", "C-a", S58);
    carried["message"] = json!({
        "id": "C", "model": "claude", "stop_reason": "tool_use",
        "content": [{"type": "text", "text": "x"}],
        "usage": {"input_tokens": 0, "cache_read_input_tokens": 0,
                  "cache_creation_input_tokens": 0, "output_tokens": 0,
                  "output_tokens_details": {"thinking_tokens": 94}},
    });
    let text = log(&[
        carried,
        api("S", "B-req", S00 + 3),
        reply("S", "B", "B-req", S00 + 4, None),
        progress("S", S00 + 5),
    ]);
    let whole = try_parse(&r, &text, None, None, false).unwrap_err();
    assert!(
        whole.contains("contradicted_usage") && whole.contains('C'),
        "{whole}"
    );
    let ranged = parse(&r, &text, Some(T), None, false);
    assert_eq!(ranged.events.len(), 1);
    assert!(ranged.events[0].ingest_event_id.ends_with(":msg:B"));
    assert_eq!(counts(ranged.pending), (0, 0));
    // A range that selects the carried message is held to it.
    let selected = try_parse(&r, &text, None, Some(T), true).unwrap_err();
    assert!(selected.contains("contradicted_usage"), "{selected}");
}

/// Completion is evidence that a message ended, apart from its usage: a
/// terminal record without usage, its tool result and a later record
/// publish the request with its usage gap and the tool, with nothing
/// pending.
#[test]
fn a_terminal_record_without_usage_completes_its_message() {
    let r = run(1);
    let mut block = reply("S", "A", "A-req", S00, Some("T"));
    block["message"]["stop_reason"] = json!("tool_use");
    block["message"].as_object_mut().unwrap().remove("usage");
    let text = log(&[
        api("S", "A-req", S58),
        block,
        result("S", "T", S00 + 1),
        progress("S", S00 + 2),
    ]);
    for (since, until) in [(None, None), (None, Some(T + 10_000))] {
        let parsed = parse(&r, &text, since, until, false);
        assert_eq!(counts(parsed.pending), (0, 0));
        assert_eq!(parsed.events.len(), 2);
        let finalized = parse(&r, &text, since, until, true);
        assert_eq!(kinds(&finalized.events), kinds(&parsed.events));
        for event in &parsed.events {
            match &event.payload {
                EventPayload::RequestCompleted { provenance, .. } => assert!(
                    provenance
                        .gap_reason
                        .as_deref()
                        .is_some_and(|g| g.contains("missing_usage")),
                    "{provenance:?}"
                ),
                EventPayload::ToolCallCompleted { status, .. } => {
                    assert_eq!(format!("{status:?}"), "Succeeded");
                }
                other => panic!("{other:?}"),
            }
        }
    }
}

/// The entry that takes parsed records keeps its signature; the range entry
/// is `parse_with_filter`.
#[test]
fn the_whole_file_entry_keeps_its_signature() {
    use agent_run_tracker::adapters::claude_transcript::{
        parse as parse_records, parse_with_filter,
    };
    let r = run(1);
    let lines: Vec<(usize, Value)> = two_requests().into_iter().enumerate().collect();
    let events: Vec<EventEnvelope> = parse_records(&r, "prod", None, false, &lines).unwrap();
    let ranged = parse_with_filter(&r, "prod", None, &TranscriptFilter::default(), &lines).unwrap();
    assert_eq!(kinds(&events), kinds(&ranged.events));
}

/// One block of message A with `output` tokens; `stop` `None` is a snapshot
/// and `output` `None` states no usage.
fn block_of(uuid: &str, offset: u32, stop: Option<&str>, output: Option<u64>) -> Value {
    let mut record = reply("S", "A", "A-req", offset, None);
    record["uuid"] = json!(uuid);
    record["message"]["stop_reason"] = json!(stop);
    match output {
        Some(output) => record["message"]["usage"]["output_tokens"] = json!(output),
        None => {
            record["message"].as_object_mut().unwrap().remove("usage");
        }
    }
    record
}

fn gap_of(event: &EventEnvelope) -> String {
    let EventPayload::RequestCompleted { provenance, .. } = &event.payload else {
        panic!("{event:?}");
    };
    provenance.gap_reason.clone().unwrap_or_default()
}

/// The last terminal record states no usage: an earlier terminal record
/// does not stand for it, and the largest value observed is a lower bound,
/// in the JSONL, in a rebuild from it and in the Task report.
#[test]
fn a_last_terminal_record_without_usage_leaves_only_a_lower_bound() {
    let r = run(1);
    let root = temp("range-terminal-usage");
    append(&root, "demo", &r, &[started(&r), linked(&r, &task(9))]).unwrap();
    let text = log(&[
        api("S", "A-req", S58),
        block_of("A-1", S00, Some("tool_use"), Some(3)),
        block_of("A-2", S00 + 1, None, Some(7)),
        block_of("A-3", S00 + 2, Some("end_turn"), None),
        progress("S", S00 + 3),
    ]);
    let parsed = parse(&r, &text, None, None, false);
    assert_eq!(counts(parsed.pending), (0, 0));
    assert!(gap_of(&parsed.events[0]).contains("missing_terminal_usage"));
    append(&root, "demo", &r, &parsed.events).unwrap();
    let jsonl = std::fs::read_to_string(support::run_file(&root, "demo", &r)).unwrap();
    assert!(jsonl.contains("missing_terminal_usage") && jsonl.contains(r#""output_tokens":7"#));
    let s = report(&root, &task(9));
    assert_eq!((s.output_tokens, s.observed_output_tokens), (None, Some(7)));
    let _ = std::fs::remove_dir_all(&root);

    // Two terminal records, the last without usage: the earlier one is
    // only a lower bound too.
    let text = log(&[
        api("S", "A-req", S58),
        block_of("A-1", S00, Some("tool_use"), Some(3)),
        block_of("A-3", S00 + 2, Some("end_turn"), None),
        progress("S", S00 + 3),
    ]);
    let event = &parse(&r, &text, None, None, false).events[0];
    assert!(gap_of(event).contains("missing_terminal_usage"));
    // The last terminal record that states usage gives the exact usage.
    let text = log(&[
        api("S", "A-req", S58),
        block_of("A-1", S00, Some("tool_use"), Some(3)),
        block_of("A-3", S00 + 2, Some("end_turn"), Some(9)),
        progress("S", S00 + 3),
    ]);
    let event = &parse(&r, &text, None, None, false).events[0];
    assert!(
        !gap_of(event).contains("missing_terminal"),
        "{}",
        gap_of(event)
    );
}

/// A block of message A that states `usage` as written, or none.
fn block_with(uuid: &str, offset: u32, stop: Option<&str>, usage: Option<Value>) -> Value {
    let mut record = block_of(uuid, offset, stop, None);
    if let Some(usage) = usage {
        record["message"]["usage"] = usage;
    }
    record
}

/// What one message A becomes: its request record as published, the
/// request row rebuilt from the JSONL, and the Task report.
struct Through {
    gap: String,
    usage: Value,
    observed: Value,
    raw: Value,
    /// `(exact, lower)` of input and output in the rebuilt request row.
    input: (Option<i64>, Option<i64>),
    output: (Option<i64>, Option<i64>),
    reasoning: (Option<i64>, Option<i64>),
    row_gap: String,
    summary: TaskSummary,
}

/// Preview, write and rebuild one message A.
fn through_the_store(label: &str, blocks: Vec<Value>) -> Through {
    let r = run(1);
    let root = temp(label);
    append(&root, "demo", &r, &[started(&r), linked(&r, &task(9))]).unwrap();
    let mut records = vec![api("S", "A-req", S58)];
    records.extend(blocks);
    records.push(progress("S", S00 + 9));
    let parsed = parse(&r, &log(&records), None, None, false);
    assert_eq!((parsed.events.len(), counts(parsed.pending)), (1, (0, 0)));
    append(&root, "demo", &r, &parsed.events).unwrap();
    // The published record, read back from the JSONL.
    let jsonl = std::fs::read_to_string(support::run_file(&root, "demo", &r)).unwrap();
    let line: Value = jsonl
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|v| v["event_type"] == "request_completed")
        .unwrap();
    let payload = &line;
    let db_path = root.join("rebuilt.sqlite");
    {
        let mut db = TelemetryDb::open(&db_path).unwrap();
        db.load_repo_dir(&repo_dir(&root, "demo")).unwrap();
    }
    let conn = rusqlite::Connection::open(&db_path).unwrap();
    let row = conn
        .query_row(
            "SELECT input_tokens, lo_input_tokens, output_tokens, lo_output_tokens,
                    reasoning_output_tokens, lo_reasoning_output_tokens, gap_reason
             FROM requests",
            [],
            |row| {
                Ok((
                    (row.get(0)?, row.get(1)?),
                    (row.get(2)?, row.get(3)?),
                    (row.get(4)?, row.get(5)?),
                    row.get::<_, Option<String>>(6)?.unwrap_or_default(),
                ))
            },
        )
        .unwrap();
    drop(conn);
    let through = Through {
        gap: payload["provenance"]["gap_reason"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        usage: payload["usage"].clone(),
        observed: payload["observed_usage"].clone(),
        raw: payload["raw_usage"].clone(),
        input: row.0,
        output: row.1,
        reasoning: row.2,
        row_gap: row.3,
        summary: report(&root, &task(9)),
    };
    let _ = std::fs::remove_dir_all(&root);
    through
}

/// Each field is decided by its own evidence: a field the last terminal
/// record states is exact, a field it leaves out keeps the largest value a
/// record stated as a lower bound.
#[test]
fn each_field_keeps_its_own_precision() {
    let snapshot = json!({"input_tokens": 11, "cache_read_input_tokens": 2,
                          "cache_creation_input_tokens": 1, "output_tokens": 7});
    let alone = through_the_store(
        "range-alone",
        vec![block_with(
            "A-2",
            S00 + 1,
            Some("end_turn"),
            Some(json!({"output_tokens": 9})),
        )],
    );
    assert_eq!(alone.output, (Some(9), Some(9)));
    assert!(alone.observed.is_null());
    // The same last block after a snapshot that states input: output stays
    // exact, input is known at least.
    let t = through_the_store(
        "range-some-fields",
        vec![
            block_with("A-1", S00, None, Some(snapshot.clone())),
            block_with(
                "A-2",
                S00 + 1,
                Some("end_turn"),
                Some(json!({"output_tokens": 9})),
            ),
        ],
    );
    assert!(t.gap.contains("missing_terminal_usage"), "{}", t.gap);
    assert_eq!(t.usage["output_tokens"], 9);
    assert!(t.usage["uncached_input_tokens"].is_null());
    assert_eq!(t.observed["uncached_input_tokens"], 11);
    assert_eq!(t.output, (Some(9), Some(9)));
    assert_eq!(t.input, (None, Some(14)));
    assert_eq!(t.summary.observed_input_tokens, Some(14));
    // `usage: {}` states no field: the earlier values stay lower bounds.
    let t = through_the_store(
        "range-empty-usage",
        vec![
            block_with("A-1", S00, None, Some(snapshot.clone())),
            block_with("A-2", S00 + 1, Some("end_turn"), Some(json!({}))),
        ],
    );
    assert!(t.gap.contains("missing_terminal_usage"), "{}", t.gap);
    assert!(
        t.raw.is_null() || t.raw["output_tokens"].is_null(),
        "{}",
        t.raw
    );
    assert_eq!((t.input, t.output), ((None, Some(14)), (None, Some(7))));
    // A field stated below what a record stated keeps the lower bound and
    // names the conflict; a field left out is named as well.
    let t = through_the_store(
        "range-less",
        vec![
            block_with(
                "A-1",
                S00,
                None,
                Some(json!({"input_tokens": 11, "output_tokens": 7})),
            ),
            block_with(
                "A-2",
                S00 + 1,
                Some("end_turn"),
                Some(json!({"output_tokens": 5})),
            ),
        ],
    );
    assert!(t.gap.contains("terminal_usage_conflict"), "{}", t.gap);
    assert!(t.gap.contains("missing_terminal_usage"), "{}", t.gap);
    assert_eq!(t.output, (None, Some(7)));
    assert!(
        t.row_gap.contains("terminal_usage_conflict"),
        "{}",
        t.row_gap
    );
}

/// The record keeps what upstream disclosed; the subset constraint is the
/// projection's: reasoning 7 makes output at least 7 only there.
#[test]
fn records_keep_disclosed_values_and_the_projection_closes_them() {
    let first = json!({"input_tokens": 1, "cache_read_input_tokens": 0,
                       "cache_creation_input_tokens": 0, "output_tokens": 3,
                       "output_tokens_details": {"thinking_tokens": 1}});
    let second = json!({"output_tokens_details": {"thinking_tokens": 7}});
    let t = through_the_store(
        "range-reasoning",
        vec![
            block_with("A-1", S00, None, Some(first)),
            block_with("A-2", S00 + 1, None, Some(second)),
            block_with("A-3", S00 + 2, Some("end_turn"), None),
        ],
    );
    assert!(t.gap.contains("missing_terminal_usage"), "{}", t.gap);
    assert_eq!(
        (
            t.observed["output_tokens"].clone(),
            t.observed["reasoning_output_tokens"].clone()
        ),
        (json!(3), json!(7))
    );
    assert!(t.raw.is_null(), "{}", t.raw);
    assert_eq!((t.output, t.reasoning), ((None, Some(7)), (None, Some(7))));
    assert_eq!(t.summary.observed_output_tokens, Some(7));
}

/// A usage object without any value is no evidence of usage.
#[test]
fn an_empty_usage_object_is_missing_usage() {
    for usage in [None, Some(json!({}))] {
        let t = through_the_store(
            "range-no-values",
            vec![block_with("A-1", S00, Some("end_turn"), usage)],
        );
        assert!(t.gap.contains("missing_usage"), "{}", t.gap);
        assert!(t.row_gap.contains("missing_usage"), "{}", t.row_gap);
        assert!(
            t.summary
                .coverage_warnings
                .iter()
                .any(|w| w.contains("missing_usage")),
            "{:?}",
            t.summary.coverage_warnings
        );
    }
}

/// Reasoning known at least equal to the exact output is that output.
#[test]
fn reasoning_that_fills_the_exact_output_is_exact() {
    for (reasoning, expected) in [(7, (Some(7), Some(7))), (6, (None, Some(6)))] {
        let t = through_the_store(
            "range-pinned",
            vec![
                block_with(
                    "A-1",
                    S00,
                    None,
                    Some(json!({"output_tokens_details": {"thinking_tokens": reasoning}})),
                ),
                block_with(
                    "A-2",
                    S00 + 1,
                    Some("end_turn"),
                    Some(json!({"output_tokens": 7})),
                ),
            ],
        );
        assert!(t.usage["reasoning_output_tokens"].is_null());
        assert_eq!(t.observed["reasoning_output_tokens"], reasoning);
        assert_eq!(t.output, (Some(7), Some(7)));
        assert_eq!(t.reasoning, expected, "reasoning {reasoning}");
    }
}

/// An `api-request` that continues `base` and sends the request `digest`.
fn sent(session: &str, id: &str, base: Option<&str>, digest: &str, offset: u32) -> Value {
    let mut record = api(session, id, offset);
    record["base"] = json!(base);
    record["requestDigest"] = json!(digest);
    record
}

fn attempt_status(events: &[EventEnvelope], id: &str) -> Option<RunStatus> {
    events.iter().find_map(|e| match &e.payload {
        EventPayload::RequestCompleted { status, .. }
            if e.native_event_id.as_deref() == Some(id) =>
        {
            Some(*status)
        }
        _ => None,
    })
}

/// Attempt `A1` gets no response and is resent as `A2`, which message `M`
/// answers.
fn a_resent_attempt() -> Vec<Value> {
    vec![
        sent("S", "A1", Some("P"), "D", S58),
        sent("S", "A2", Some("A1"), "D", S00 + 1),
        reply("S", "M", "A2", S00 + 2, None),
        progress("S", S00 + 3),
    ]
}

#[test]
fn a_resent_attempt_is_published_without_finalize() {
    let a = run(1);
    let text = log(&a_resent_attempt());
    let growing = parse(&a, &text, None, None, false);
    assert_eq!(counts(growing.pending), (0, 0));
    assert_eq!(growing.events.len(), 2);
    assert_eq!(
        attempt_status(&growing.events, "A1"),
        Some(RunStatus::Incomplete)
    );
    // The same record as a finalized import, so a later one adds nothing.
    let stopped = parse(&a, &text, None, None, true);
    assert_eq!(kinds(&growing.events), kinds(&stopped.events));
    // Before the resend is written, the attempt is pending.
    let cut = parse(&a, &log(&a_resent_attempt()[..1]), None, None, false);
    assert!(cut.events.is_empty());
    assert_eq!(counts(cut.pending), (1, 0));
}

#[test]
fn only_the_last_attempt_of_a_resend_chain_waits() {
    let a = run(1);
    let chain = vec![
        sent("S", "A1", None, "D", S58),
        sent("S", "A2", Some("A1"), "D", S00 + 1),
        sent("S", "A3", Some("A2"), "D", S00 + 2),
    ];
    let open = parse(&a, &log(&chain), None, None, false);
    assert_eq!(counts(open.pending), (1, 0));
    let mut published: Vec<_> = open
        .events
        .iter()
        .filter_map(|e| e.native_event_id.clone())
        .collect();
    published.sort();
    assert_eq!(published, ["A1", "A2"]);
    let mut answered = chain;
    answered.push(reply("S", "M", "A3", S00 + 3, None));
    answered.push(progress("S", S00 + 4));
    let done = parse(&a, &log(&answered), None, None, false);
    assert_eq!(counts(done.pending), (0, 0));
    assert_eq!(done.events.len(), 3);
}

/// The harness sends the requests of a line one at a time, so the next one
/// shows that it no longer waits for the attempt before.
#[test]
fn the_next_request_of_a_line_completes_an_unanswered_attempt() {
    let a = run(1);
    let mut without_digest = api("S", "A2", S00 + 1);
    without_digest["base"] = json!("A1");
    for next in [
        // It continues the attempt with another request.
        sent("S", "A2", Some("A1"), "E", S00 + 1),
        without_digest,
        // It starts a new chain, `base` null or left out.
        sent("S", "A2", None, "E", S00 + 1),
        api("S", "A2", S00 + 1),
    ] {
        let mut records = vec![sent("S", "A1", Some("P"), "D", S58), next];
        // The last attempt still waits.
        let open = parse(&a, &log(&records), None, None, false);
        assert_eq!(counts(open.pending), (1, 0), "{}", records[1]);
        assert_eq!(open.events.len(), 1);
        assert_eq!(
            attempt_status(&open.events, "A1"),
            Some(RunStatus::Incomplete)
        );
        // Once it is answered nothing waits, and a finalized import of the
        // same records publishes the same events.
        records.push(reply("S", "M", "A2", S00 + 2, None));
        records.push(progress("S", S00 + 3));
        let answered = parse(&a, &log(&records), None, None, false);
        assert_eq!(counts(answered.pending), (0, 0));
        let stopped = parse(&a, &log(&records), None, None, true);
        assert_eq!(
            serde_json::to_value(&answered.events).unwrap(),
            serde_json::to_value(&stopped.events).unwrap()
        );
        assert_eq!(answered.events.len(), 2);
    }
}

/// Every attempt of a chain is complete once a new chain starts: the next
/// request names each but the last, and the new chain follows that one.
#[test]
fn a_new_chain_completes_the_whole_chain_before_it() {
    let a = run(1);
    let records = vec![
        sent("S", "A1", None, "D", S58),
        sent("S", "A2", Some("A1"), "D", S00),
        sent("S", "A3", Some("A2"), "E", S00 + 1),
        sent("S", "B1", None, "F", S00 + 2),
    ];
    let parsed = parse(&a, &log(&records), None, None, false);
    assert_eq!(counts(parsed.pending), (1, 0));
    let published: Vec<_> = parsed
        .events
        .iter()
        .filter_map(|e| e.native_event_id.as_deref())
        .collect();
    assert_eq!(published, ["A1", "A2", "A3"]);
}

#[test]
fn a_request_outside_the_line_proves_nothing() {
    let a = run(1);
    let first = || {
        let mut record = sent("S", "A1", None, "D", S58);
        record["querySource"] = json!("sdk");
        record
    };
    let next = |session: &str, base: Option<&str>| {
        let mut record = sent(session, "A2", base, "D", S00 + 1);
        record["querySource"] = json!("sdk");
        record
    };
    let with = |mut record: Value, field: &str, value: &str| {
        record[field] = json!(value);
        record
    };
    for later in [
        // It continues an attempt that the file does not hold.
        next("S", Some("X")),
        // Another agent, or another source of queries, starts a chain.
        with(next("S", None), "agentId", "agent-1"),
        with(next("S", None), "querySource", "side"),
        // A fork copies an attempt that the parent session may still answer.
        next("T", None),
        next("T", Some("A1")),
    ] {
        let records = vec![first(), later];
        let parsed = parse(&a, &log(&records), None, None, false);
        assert_eq!(counts(parsed.pending), (2, 0), "{}", records[1]);
        assert!(parsed.events.is_empty());
    }
}

#[test]
fn a_resent_attempt_stays_with_the_range_of_its_start() {
    let (a, b) = (run(1), run(2));
    let text = log(&a_resent_attempt());
    // A1 starts before T, its resend after it.
    let earlier = parse(&a, &text, None, Some(T - 1), false);
    assert_eq!(counts(earlier.pending), (0, 0));
    assert_eq!(earlier.events.len(), 1);
    assert_eq!(
        attempt_status(&earlier.events, "A1"),
        Some(RunStatus::Incomplete)
    );
    let later = parse(&b, &text, Some(T), None, false);
    assert_eq!(counts(later.pending), (0, 0));
    assert_eq!(later.events.len(), 1);
    assert_eq!(attempt_status(&later.events, "A1"), None);
}
