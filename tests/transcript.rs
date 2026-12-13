//! The Claude Code session transcript source (`docs/sources/claude_code_transcript.md`).
mod support;

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::schema::{EventEnvelope, EventPayload, MetricScope, RunStatus};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use serde_json::{Value, json};
use support::{append, linked, run, started, task, temp};

const VERSION: &str = "2.1.335";

fn at(second: u32) -> String {
    format!("2026-12-08T10:00:{second:02}.000Z")
}

fn envelope(kind: &str, uuid: &str, second: u32) -> Value {
    json!({
        "type": kind, "sessionId": "S", "uuid": uuid, "parentUuid": null,
        "timestamp": at(second), "version": VERSION, "entrypoint": "claude-desktop",
    })
}

fn api_request(id: &str, second: u32) -> Value {
    json!({
        "type": "api-request", "sessionId": "S", "id": id, "timestamp": at(second),
        "version": VERSION, "params": {"model": "claude", "output_config": {"effort": "medium"}},
    })
}

/// One block of message `id`: `stop` `None` is a snapshot.
fn block(
    uuid: &str,
    id: &str,
    second: u32,
    stop: Option<&str>,
    output: u64,
    tool: Option<&str>,
) -> Value {
    let mut record = envelope("assistant", uuid, second);
    let content = match tool {
        Some(tool) => json!([{"type": "tool_use", "id": tool, "name": "Read", "input": {}}]),
        None => json!([{"type": "text", "text": "x"}]),
    };
    record["requestRef"] = json!("A1");
    record["effort"] = json!("high");
    record["message"] = json!({
        "id": id, "model": "claude", "stop_reason": stop, "content": content,
        "usage": {"input_tokens": 7, "cache_read_input_tokens": 0,
                  "cache_creation_input_tokens": 0, "output_tokens": output},
    });
    record
}

fn result(uuid: &str, tool: &str, second: u32) -> Value {
    let mut record = envelope("user", uuid, second);
    record["message"] =
        json!({"content": [{"type": "tool_result", "tool_use_id": tool, "content": "x"}]});
    record
}

fn prompt(uuid: &str, second: u32) -> Value {
    let mut record = envelope("user", uuid, second);
    record["message"] = json!({"content": "next"});
    record
}

fn parse(run: &str, lines: &[Value], finalize: bool) -> Result<Vec<EventEnvelope>, String> {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    parse_claude_code_jsonl(run, "prod", None, finalize, &text)
}

fn requests(events: &[EventEnvelope]) -> Vec<&EventEnvelope> {
    events
        .iter()
        .filter(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }))
        .collect()
}

/// (output tokens, end, latency, status) of a request record.
fn facts(event: &EventEnvelope) -> (Option<u64>, Option<i64>, Option<u64>, RunStatus) {
    let EventPayload::RequestCompleted {
        usage,
        ended_at_ms,
        request_latency_ms,
        status,
        ..
    } = &event.payload
    else {
        panic!("not a request")
    };
    (
        usage.output_tokens,
        *ended_at_ms,
        *request_latency_ms,
        *status,
    )
}

fn project(batches: &[&[EventEnvelope]]) -> TaskSummary {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    for batch in batches {
        db.ingest_events(batch).unwrap();
    }
    db.task_summary(&task(9)).unwrap()
}

fn request_count(summary: &TaskSummary) -> usize {
    summary.effort_distribution.values().sum()
}

fn ms(second: u32) -> i64 {
    1_796_724_000_000 + i64::from(second) * 1000
}

#[test]
fn a_message_is_the_same_however_the_log_is_cut() {
    let id = run(1);
    let whole = vec![
        api_request("A1", 0),
        block("U1", "M", 2, Some("tool_use"), 9, None),
        block("U2", "M", 4, Some("tool_use"), 9, Some("T")),
        result("U3", "T", 5),
        prompt("U4", 6),
    ];
    // Cut after the first block: nothing follows it, so nothing is published.
    let prefix = parse(&id, &whole[..2], false).unwrap();
    assert!(requests(&prefix).is_empty());
    let full = parse(&id, &whole, false).unwrap();
    let only = requests(&full);
    assert_eq!(only.len(), 1);
    assert_eq!(
        facts(only[0]),
        (Some(9), Some(ms(4)), Some(4000), RunStatus::Succeeded)
    );

    let root = [started(&id), linked(&id, &task(9))];
    let once = project(&[&root, &full]);
    let twice = project(&[&root, &prefix, &full]);
    for summary in [&once, &twice] {
        transcript_only(summary);
    }

    // A rebuild from the data repo gives the same.
    let dir = temp("transcript-rebuild");
    append(&dir, "demo", &id, &root).unwrap();
    append(&dir, "demo", &id, &prefix).unwrap();
    append(&dir, "demo", &id, &full).unwrap();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&support::repo_dir(&dir, "demo")).unwrap();
    let rebuilt = db.task_summary(&task(9)).unwrap();
    transcript_only(&rebuilt);
}

/// A Run known only from its transcript: one observed request with exact
/// usage, while the transcript misses calls, so the Run's totals and its
/// request count stay unknown.
fn transcript_only(summary: &TaskSummary) {
    assert_eq!(request_count(summary), 1);
    assert_eq!(summary.observed_output_tokens, Some(9));
    assert_eq!(summary.output_tokens, None);
    assert!(!summary.request_count_known);
    assert_eq!(summary.complete_runs, 0);
}

#[test]
fn a_snapshot_waits_for_its_terminal_block() {
    let id = run(1);
    let whole = vec![
        api_request("A1", 0),
        block("U1", "M", 1, None, 20, Some("T1")),
        json!({"type": "progress", "sessionId": "S", "timestamp": at(1)}),
        result("U2", "T1", 1),
        block("U3", "M", 2, Some("tool_use"), 167, Some("T2")),
        result("U4", "T2", 3),
        prompt("U5", 4),
    ];
    // Cut after the progress record: the message has no terminal record.
    assert!(requests(&parse(&id, &whole[..3], false).unwrap()).is_empty());
    let full = parse(&id, &whole, false).unwrap();
    let only = requests(&full);
    assert_eq!(only.len(), 1);
    assert_eq!(facts(only[0]).0, Some(167));
    assert_eq!(facts(only[0]).1, Some(ms(2)));
}

#[test]
fn finalize_publishes_a_message_that_ends_the_file() {
    let id = run(1);
    let terminal = vec![
        api_request("A1", 0),
        block("U1", "M", 2, Some("end_turn"), 5, None),
    ];
    // Still growing: wait for a later record.
    assert!(requests(&parse(&id, &terminal, false).unwrap()).is_empty());
    // Stopped: publish with the terminal usage and the end of the last block.
    let done = parse(&id, &terminal, true).unwrap();
    let only = requests(&done);
    assert_eq!(only.len(), 1);
    assert_eq!(
        facts(only[0]),
        (Some(5), Some(ms(2)), Some(2000), RunStatus::Succeeded)
    );

    // Only a snapshot: a partial request whose usage is a lower bound.
    let snapshot = vec![api_request("A1", 0), block("U1", "M", 2, None, 6, None)];
    let done = parse(&id, &snapshot, true).unwrap();
    let only = requests(&done);
    assert_eq!(only.len(), 1);
    let EventEnvelope {
        payload: EventPayload::RequestCompleted { provenance, .. },
        ..
    } = only[0]
    else {
        unreachable!()
    };
    assert!(
        provenance
            .gap_reason
            .as_deref()
            .is_some_and(|g| g.contains("missing_terminal_record"))
    );
    let root = [started(&id), linked(&id, &task(9))];
    let alone = project(&[&root, &done]);
    assert_eq!(alone.observed_output_tokens, Some(6));
    assert_eq!(alone.output_tokens, None);
}

#[test]
fn an_unanswered_attempt_stays_incomplete() {
    let id = run(1);
    let mut retried = block("U1", "M", 4, Some("end_turn"), 5, None);
    retried["requestRef"] = json!("A2");
    let lines = vec![
        api_request("A1", 0),
        {
            let mut error = json!({"type": "system", "subtype": "api_error", "sessionId": "S",
                "uuid": "E1", "parentUuid": null, "timestamp": at(1), "retryAttempt": 1});
            error["version"] = json!(VERSION);
            error
        },
        api_request("A2", 2),
        retried,
        prompt("U2", 5),
    ];
    // While the log grows the attempt may still be answered; the error names
    // no attempt.
    let growing = parse(&id, &lines[..2], false).unwrap();
    assert!(requests(&growing).is_empty());
    // The next request completes it, and the error still proves no outcome.
    for finalize in [false, true] {
        let done = parse(&id, &lines, finalize).unwrap();
        let mut statuses: Vec<RunStatus> = requests(&done).iter().map(|e| facts(e).3).collect();
        statuses.sort_by_key(|s| format!("{s:?}"));
        assert_eq!(statuses, vec![RunStatus::Incomplete, RunStatus::Succeeded]);
    }
}

#[test]
fn an_api_error_message_is_no_request() {
    let id = run(1);
    let mut placeholder = block("U1", "S1", 1, Some("stop_sequence"), 0, None);
    placeholder["isApiErrorMessage"] = json!(true);
    placeholder["message"]["model"] = json!("<synthetic>");
    placeholder.as_object_mut().unwrap().remove("requestRef");
    let events = parse(&id, &[placeholder, prompt("U2", 2)], true).unwrap();
    assert!(requests(&events).is_empty());

    // A local placeholder names the synthetic model without the flag.
    let mut local = block("U1", "S1", 1, Some("stop_sequence"), 0, None);
    local["message"]["model"] = json!("<synthetic>");
    local.as_object_mut().unwrap().remove("requestRef");
    let events = parse(&id, &[local, prompt("U2", 2)], true).unwrap();
    assert!(requests(&events).is_empty());
}

#[test]
fn a_sidechain_message_is_tree_usage() {
    let id = run(1);
    let mut sub = block("U1", "M", 1, Some("end_turn"), 2, None);
    sub["isSidechain"] = json!(true);
    sub["agentId"] = json!("a1");
    let events = parse(&id, &[api_request("A1", 0), sub], true).unwrap();
    let EventPayload::RequestCompleted { provenance, .. } = &requests(&events)[0].payload else {
        unreachable!()
    };
    assert_eq!(provenance.scope, MetricScope::RunTree);
}

#[test]
fn the_format_is_recognized_by_its_envelope() {
    let id = run(1);
    let source = |events: &[EventEnvelope]| match &requests(events)[0].payload {
        EventPayload::RequestCompleted { provenance, .. } => provenance.source.clone(),
        _ => unreachable!(),
    };
    // With and without api-request records.
    let with = parse(
        &id,
        &[
            api_request("A1", 0),
            block("U1", "M", 1, Some("end_turn"), 1, None),
        ],
        true,
    )
    .unwrap();
    assert_eq!(source(&with), "claude_code_transcript");
    let without = parse(&id, &[block("U1", "M", 1, Some("end_turn"), 1, None)], true).unwrap();
    assert_eq!(source(&without), "claude_code_transcript");
    let EventPayload::RequestCompleted {
        request_latency_ms,
        provenance,
        ..
    } = &requests(&without)[0].payload
    else {
        unreachable!()
    };
    assert_eq!(*request_latency_ms, None);
    assert!(
        provenance
            .gap_reason
            .as_deref()
            .is_some_and(|g| g.contains("missing_request_start"))
    );

    // A stream-json log is no transcript, and fails before writes.
    let stream = r#"{"type":"assistant","uuid":"U1","session_id":"S","message":{"id":"M","model":"claude","usage":{"input_tokens":1,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":1}}}"#;
    let err = parse_claude_code_jsonl(
        &id,
        "prod",
        None,
        true,
        &format!(
            "{stream}
"
        ),
    )
    .unwrap_err();
    assert!(err.contains("unsupported_claude_code_log"), "{err}");
    // A transcript that has only begun is read as one.
    assert!(
        parse(&id, &[api_request("A1", 0)], false)
            .unwrap()
            .is_empty()
    );

    // A mixture fails before writes.
    let text = format!(
        "{}\n{stream}\n",
        block("U1", "M", 1, Some("end_turn"), 1, None)
    );
    let err = parse_claude_code_jsonl(&id, "prod", None, true, &text).unwrap_err();
    assert!(err.contains("mixed_transcript_records"), "{err}");

    // An older engine fails before writes.
    let mut old = block("U1", "M", 1, Some("end_turn"), 1, None);
    old["version"] = json!("2.1.334");
    let err = parse(&id, &[old], true).unwrap_err();
    assert!(err.contains("unsupported_engine_version"), "{err}");
}

#[test]
fn a_file_of_two_sessions_anchors_each_record_by_its_own() {
    let id = run(1);
    let mut derived = block("V1", "N", 8, Some("end_turn"), 3, None);
    derived["sessionId"] = json!("S2");
    derived["requestRef"] = json!("B1");
    let mut start = api_request("B1", 7);
    start["sessionId"] = json!("S2");
    let events = parse(
        &id,
        &[
            api_request("A1", 0),
            block("U1", "M", 1, Some("end_turn"), 1, None),
            prompt("U2", 2),
            start,
            derived,
        ],
        true,
    )
    .unwrap();
    let anchors: std::collections::BTreeSet<Option<String>> = requests(&events)
        .iter()
        .map(|e| match &e.payload {
            EventPayload::RequestCompleted { provenance, .. } => provenance.source_anchor.clone(),
            _ => unreachable!(),
        })
        .collect();
    assert_eq!(anchors.len(), 2, "{anchors:?}");
}

#[test]
fn a_stream_message_without_a_session_id_is_a_mixture() {
    let id = run(1);
    let stream = r#"{"type":"assistant","uuid":"X1","parent_tool_use_id":null,"message":{"id":"M2","model":"claude","usage":{"input_tokens":1,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":1}}}"#;
    let text = format!(
        "{}
{}
{stream}
",
        api_request("A1", 0),
        block("U1", "M", 1, Some("end_turn"), 1, None)
    );
    let err = parse_claude_code_jsonl(&id, "prod", None, true, &text).unwrap_err();
    assert!(err.contains("mixed_transcript_records"), "{err}");
}

#[test]
fn an_unanswered_subagent_attempt_is_no_summary() {
    let id = run(1);
    let mut sub = block("U1", "M", 2, Some("end_turn"), 2, None);
    sub["isSidechain"] = json!(true);
    let mut lost = api_request("A9", 3);
    lost["isSidechain"] = json!(true);
    let events = parse(&id, &[api_request("A1", 0), sub, lost], true).unwrap();
    assert_eq!(requests(&events).len(), 2);
    let root = [started(&id), linked(&id, &task(9))];
    let summary = project(&[&root, &events]);
    assert_eq!(summary.run_level_usage_summaries, 0);
    assert_eq!(request_count(&summary), 2);
}

#[test]
fn a_tool_is_published_with_its_request() {
    let id = run(1);
    let whole = [
        api_request("A1", 0),
        block("U1", "M", 2, Some("tool_use"), 9, Some("T")),
        result("U2", "T", 3),
        prompt("U3", 4),
    ];
    let root = [started(&id), linked(&id, &task(9))];
    // Every cut, and the SQLite projection of it: a tool is never written
    // before its request, so a written tool always proves the transcript.
    for end in 0..=whole.len() {
        let events = parse(&id, &whole[..end], false).unwrap();
        let published: Vec<&str> = events
            .iter()
            .filter_map(|e| match &e.payload {
                EventPayload::RequestCompleted { request_id, .. } => Some(request_id.as_str()),
                _ => None,
            })
            .collect();
        let tools: Vec<&str> = events
            .iter()
            .filter_map(|e| match &e.payload {
                EventPayload::ToolCallCompleted { request_id, .. } => Some(
                    request_id
                        .as_deref()
                        .expect("a transcript tool names its request"),
                ),
                _ => None,
            })
            .collect();
        assert!(tools.iter().all(|t| published.contains(t)), "cut {end}");
        // Cut after the tool result: the message still waits, and so does
        // its tool.
        assert_eq!(tools.len(), usize::from(end == whole.len()), "cut {end}");
        let summary = project(&[&root, &events]);
        assert_eq!(summary.tool_logical_calls, tools.len(), "cut {end}");
        if !tools.is_empty() {
            assert!(!summary.request_count_known, "cut {end}");
        }
    }
}

#[test]
fn an_auxiliary_record_is_no_end_of_a_message() {
    let id = run(1);
    let head = [
        api_request("A1", 0),
        block("U1", "M", 1, Some("end_turn"), 1, None),
    ];
    // A stream-json record trimmed of its session: it has a `uuid` and no
    // `sessionId`, which no transcript record has.
    let stream = json!({"type": "rate_limit_event", "uuid": "u4", "written_at": at(2)});
    for finalize in [false, true] {
        let lines = [head[0].clone(), head[1].clone(), stream.clone()];
        let err = parse(&id, &lines, finalize).unwrap_err();
        assert!(err.contains("mixed_transcript_records"), "{err}");
    }
    // A transcript record without a session, such as a file history entry,
    // is accepted but proves nothing about the message.
    let history = json!({"type": "file-history-delta", "messageId": "U9", "timestamp": at(2)});
    let lines = [head[0].clone(), head[1].clone(), history];
    assert!(requests(&parse(&id, &lines, false).unwrap()).is_empty());
    assert_eq!(requests(&parse(&id, &lines, true).unwrap()).len(), 1);
}

/// Logs of other harnesses: Codex CLI, Codex Desktop and Antigravity.
const FOREIGN_LOGS: [&str; 3] = [
    concat!(
        r#"{"type":"thread.started","thread_id":"th"}"#,
        "\n",
        r#"{"type":"turn.completed","usage":{"input_tokens":500,"cached_input_tokens":100,"output_tokens":20}}"#,
        "\n",
    ),
    concat!(
        r#"{"timestamp":"2026-12-08T10:00:00.000Z","type":"session_meta","payload":{"id":"S"}}"#,
        "\n",
    ),
    concat!(
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"m","input_tokens":1000,"output_tokens":100}"#,
        "\n",
    ),
];

#[test]
fn a_log_of_another_harness_is_no_transcript() {
    let id = run(1);
    let transcript: String = [
        api_request("A1", 0),
        block("U1", "M", 2, Some("end_turn"), 9, None),
        prompt("U2", 4),
    ]
    .iter()
    .map(|l| format!("{l}\n"))
    .collect();
    for log in FOREIGN_LOGS {
        for finalize in [false, true] {
            let err = parse_claude_code_jsonl(&id, "prod", None, finalize, log).unwrap_err();
            assert!(err.contains("unsupported_claude_code_log"), "{err}");
            // After transcript records, the log mixes two formats.
            let mixed = format!("{transcript}{log}");
            let err = parse_claude_code_jsonl(&id, "prod", None, finalize, &mixed).unwrap_err();
            assert!(err.contains("mixed_transcript_records"), "{err}");
        }
    }
    // A transcript that holds only file history entries so far is one, and
    // publishes nothing yet.
    let history = json!({"type": "file-history-snapshot", "messageId": "U0", "snapshot": {}});
    for finalize in [false, true] {
        assert!(
            parse(&id, std::slice::from_ref(&history), finalize)
                .unwrap()
                .is_empty()
        );
    }
}

#[test]
fn every_record_that_names_an_engine_is_held_to_the_supported_range() {
    let id = run(1);
    for finalize in [false, true] {
        let mut attempt = api_request("A1", 0);
        attempt["version"] = json!("2.1.334");
        let err = parse(&id, &[attempt.clone()], finalize).unwrap_err();
        assert!(err.contains("unsupported_engine_version"), "{err}");
        attempt["version"] = json!(VERSION);
        let events = parse(&id, &[attempt.clone()], finalize).unwrap();
        assert_eq!(requests(&events).len(), usize::from(finalize));
        // A record that names no engine is held to nothing.
        attempt.as_object_mut().unwrap().remove("version");
        assert!(parse(&id, &[attempt], finalize).is_ok());
    }
}

/// A `queue-operation` line may carry only its type, operation, time and
/// session, without `version` or `entrypoint`. Inserted anywhere in a valid
/// transcript it keeps the format recognized and the records the same, and
/// it hides no older engine that another record names.
#[test]
fn a_queue_operation_without_version_changes_nothing() {
    let id = run(1);
    let queue = |second: u32| {
        json!({"type": "queue-operation", "operation": "enqueue",
               "timestamp": at(second), "sessionId": "S"})
    };
    let base = vec![
        api_request("A1", 0),
        block("U1", "M", 1, Some("tool_use"), 3, Some("T1")),
        result("R1", "T1", 2),
        prompt("P1", 3),
    ];
    for finalize in [false, true] {
        let expected = parse(&id, &base, finalize).unwrap();
        assert_eq!(requests(&expected).len(), 1);
        for at_index in 0..=base.len() {
            let mut lines = base.clone();
            lines.insert(at_index, queue(4));
            let events = parse(&id, &lines, finalize).unwrap();
            assert_eq!(events, expected, "queue-operation at {at_index}");
        }
        // Alone it is a transcript that publishes nothing yet.
        assert!(parse(&id, &[queue(0)], finalize).unwrap().is_empty());
        let mut older = base.clone();
        older[0]["version"] = json!("2.1.334");
        older.insert(1, queue(0));
        let err = parse(&id, &older, finalize).unwrap_err();
        assert!(err.contains("unsupported_engine_version"), "{err}");
    }
}
