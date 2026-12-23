//! Synthetic Claude Code compactions. No prompt or response text is needed.
mod support;

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::schema::{
    Completeness, EventEnvelope, EventPayload, MetricScope, NormalizedUsage, RunStatus,
};
use agent_run_tracker::store::TelemetryDb;
use serde_json::{Value, json};
use support::{linked, run, started, task};

const T: i64 = 1_797_465_600_000;

fn pair() -> [Value; 2] {
    let mut lines = include_str!("fixtures/claude-compact.jsonl.record").lines();
    std::array::from_fn(|_| serde_json::from_str(lines.next().unwrap()).unwrap())
}

/// A `user` record of the log, as the harness writes them between the two
/// records of a call.
fn user(uuid: &str, parent: &Value) -> Value {
    json!({"type":"user", "sessionId":pair()[0]["sessionId"], "uuid":uuid, "parentUuid":parent,
        "message":{"content":"PRIVATE"}})
}

fn parse(records: &[Value]) -> Result<Vec<EventEnvelope>, String> {
    let content: String = records.iter().map(|value| format!("{value}\n")).collect();
    parse_claude_code_jsonl(&run(1), "prod", None, false, &content)
}

#[test]
fn a_came_at_eof_discloses_one_request_and_keeps_the_transcript_gap() {
    let [mut sent, mut came] = pair();
    sent["attachment"]["sent"]["messages"] = json!(["PRIVATE"]);
    came["attachment"]["came"]["usage"]["extra"] = json!("PRIVATE");
    let events = parse(&[sent, came]).unwrap();
    assert_eq!(events.len(), 1);
    let event = &events[0];
    let EventPayload::RequestCompleted {
        native_message_id,
        raw_model_id,
        effort,
        status,
        started_at_ms,
        ended_at_ms,
        request_latency_ms,
        usage,
        provenance,
        ..
    } = &event.payload
    else {
        panic!("expected a request")
    };
    assert_eq!(event.native_event_id.as_deref(), Some("req_synthetic_1"));
    assert!(native_message_id.is_none());
    assert_eq!(raw_model_id, "claude-fable-5-2");
    assert_eq!(effort.requested_effort.as_deref(), Some("xhigh"));
    assert_eq!(*status, RunStatus::Succeeded);
    assert_eq!(
        (*started_at_ms, *ended_at_ms, *request_latency_ms),
        (Some(T), Some(T + 60_000), Some(60_000))
    );
    assert_eq!(provenance.scope, MetricScope::RunSelf);
    assert_eq!(provenance.adapter_version, "claude-code-transcript-0.2");
    assert_eq!(provenance.completeness, Completeness::Complete);
    assert_eq!(
        *usage,
        NormalizedUsage {
            uncached_input_tokens: Some(10),
            cache_read_input_tokens: Some(1000),
            cache_write_input_tokens: Some(0),
            output_tokens: Some(50),
            ..Default::default()
        }
    );
    let encoded = serde_json::to_string(event).unwrap();
    assert!(!encoded.contains("PRIVATE"));
    assert!(!encoded.contains("00000000-0000-4000-8000-0000000000aa"));

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[started(&run(1)), linked(&run(1), &task(9))])
        .unwrap();
    db.ingest_events(&events).unwrap();
    let summary = db.task_summary(&task(9)).unwrap();
    assert_eq!(
        (
            summary.observed_input_tokens,
            summary.observed_output_tokens
        ),
        (Some(1010), Some(50))
    );
    assert_eq!((summary.input_tokens, summary.output_tokens), (None, None));
    assert!(!summary.request_count_known);
    assert!(
        summary
            .coverage_warnings
            .iter()
            .any(|w| w.contains("transcript_unrecorded_calls"))
    );
}

#[test]
fn interleaved_calls_pair_by_parent_each_through_its_own_users() {
    let [sent, mut came] = pair();
    let [mut other, mut reply] = pair();
    came["parentUuid"] = json!("U2");
    other["uuid"] = json!("S2");
    other["attachment"]["sent"]["model"] = json!("second");
    reply["uuid"] = json!("C2");
    reply["parentUuid"] = json!("V3");
    reply["attachment"]["came"]["requestId"] = json!("req_2");
    let events = parse(&[
        sent.clone(),
        user("U1", &sent["uuid"]),
        other,
        user("V1", &json!("S2")),
        user("U2", &json!("U1")),
        user("V2", &json!("V1")),
        user("V3", &json!("V2")),
        reply,
        came,
    ])
    .unwrap();
    assert_eq!(events.len(), 2);
    for (event, (id, model)) in events
        .iter()
        .zip([("req_synthetic_1", "claude-fable-5-2"), ("req_2", "second")])
    {
        assert_eq!(event.native_event_id.as_deref(), Some(id));
        let EventPayload::RequestCompleted { raw_model_id, .. } = &event.payload else {
            panic!()
        };
        assert_eq!(raw_model_id, model);
    }
    assert!(!serde_json::to_string(&events).unwrap().contains("PRIVATE"));
}

#[test]
fn a_call_is_the_same_however_many_users_lie_between() {
    let [sent, mut came] = pair();
    let direct = parse(&[sent.clone(), came.clone()]).unwrap();
    let mut chain = vec![sent];
    for uuid in ["U1", "U2", "U3"] {
        let last = user(uuid, &chain[chain.len() - 1]["uuid"]);
        chain.push(last);
        came["parentUuid"] = json!(uuid);
        let records = [&chain[..], &[came.clone()]].concat();
        assert_eq!(parse(&records).unwrap(), direct, "{uuid}");
    }
}

#[test]
fn a_sent_may_follow_the_users_of_its_call() {
    // Not seen in a log. Up to 0.10.0 this held for one user record.
    let [sent, mut came] = pair();
    let direct = parse(&[sent.clone(), came.clone()]).unwrap();
    let first = user("U1", &sent["uuid"]);
    let second = user("U2", &json!("U1"));
    for users in [vec![first.clone()], vec![first, second]] {
        came["parentUuid"] = users[users.len() - 1]["uuid"].clone();
        for at in 0..=users.len() {
            let mut records = users.clone();
            records.insert(at, sent.clone());
            records.push(came.clone());
            assert_eq!(parse(&records).unwrap(), direct, "{} {at}", users.len());
        }
    }
}

#[test]
fn unanswered_is_not_pending_or_zero_and_abort_preserves_disclosed_usage() {
    let [sent, mut came] = pair();
    let uuid = sent["uuid"].as_str().unwrap();
    came["attachment"]["came"] = json!({"isAnswered":false, "isAborted":false});
    let unknown = parse(&[sent.clone(), came.clone()]).unwrap();
    assert_eq!(unknown.len(), 1);
    assert_eq!(unknown[0].native_event_id.as_deref(), Some(uuid));
    let EventPayload::RequestCompleted {
        status,
        usage,
        raw_usage,
        provenance,
        ..
    } = &unknown[0].payload
    else {
        panic!()
    };
    assert_eq!(*status, RunStatus::Incomplete);
    assert_eq!(*usage, NormalizedUsage::default());
    assert!(raw_usage.is_none());
    assert_eq!(provenance.completeness, Completeness::Partial);

    came["attachment"]["came"] = json!({"isAnswered":false, "isAborted":true,
        "requestId":uuid, "stop_reason":null,
        "usage":{"input_tokens":7, "cache_creation_input_tokens":3, "cache_read_input_tokens":11, "output_tokens":4}});
    let aborted = parse(&[sent, came]).unwrap();
    assert_eq!(aborted.len(), 1);
    assert_ne!(unknown[0].ingest_event_id, aborted[0].ingest_event_id);
    let EventPayload::RequestCompleted {
        status,
        usage,
        provenance,
        ..
    } = &aborted[0].payload
    else {
        panic!()
    };
    assert_eq!(*status, RunStatus::Aborted);
    assert_eq!(usage.cache_write_input_tokens, Some(3));
    assert_eq!(usage.output_tokens, Some(4));
    assert_eq!(provenance.completeness, Completeness::Partial);
}

#[test]
fn malformed_or_unknown_calls_fail_closed_without_echoing_the_payload() {
    for (index, path, value) in [
        (0, "/attachment/source", json!("PRIVATE")),
        (0, "/attachment/type", Value::Null),
        (0, "/attachment/sent/output_config/effort", json!(42)),
        (0, "/attachment/sent/model", json!("")),
        (1, "/attachment/came/usage/input_tokens", json!(-1)),
        (1, "/attachment/came/usage", Value::Null),
        (1, "/attachment/came/requestId", Value::Null),
        (1, "/attachment/came/isAnswered", json!("PRIVATE")),
        (1, "/attachment/came/stop_reason", Value::Null),
        (1, "/timestamp", json!("2026-12-16T23:59:59Z")),
        (1, "/agentId", json!("PRIVATE")),
        (0, "/isSidechain", json!(false)),
    ] {
        let mut records = pair();
        *records[index].pointer_mut(path).unwrap() = value;
        let err = parse(&records).unwrap_err();
        let code = if path.ends_with("/source") {
            "unsupported_model_call_source"
        } else {
            "invalid_model_call"
        };
        assert!(
            err.contains(code) && !err.contains("PRIVATE"),
            "{path}: {err}"
        );
    }
}

#[test]
fn a_came_must_have_a_unique_sent_in_its_own_session() {
    let [sent, came] = pair();
    let mut foreign = came.clone();
    foreign["sessionId"] = json!("other");
    let mut duplicate = came.clone();
    duplicate["uuid"] = json!("C2");
    for records in [
        vec![came.clone()],
        vec![sent.clone(), foreign],
        vec![sent.clone(), came, duplicate],
        vec![sent.clone(), sent],
    ] {
        assert!(parse(&records).unwrap_err().contains("unpaired_model_call"));
    }
}

#[test]
fn a_chain_of_users_must_lead_back_to_an_open_sent() {
    let [sent, came] = pair();
    let start = &sent["uuid"];
    let id = |uuid: &str| json!(uuid);
    let after = |parent: &str| {
        let mut came = came.clone();
        came["parentUuid"] = json!(parent);
        came
    };
    // A second answer, with a request ID of its own.
    let again = |parent: &str| {
        let mut came = after(parent);
        came["uuid"] = json!("C2");
        came["attachment"]["came"]["requestId"] = json!("req_2");
        came
    };
    let mut foreign = user("U1", start);
    foreign["sessionId"] = json!("other");
    let first = user("U1", start);
    let second = user("U2", &id("U1"));
    let sent = || sent.clone();
    for (name, records) in [
        (
            "a cycle",
            vec![sent(), user("U1", &id("U2")), second.clone(), after("U2")],
        ),
        (
            "its own parent",
            vec![sent(), user("U1", &id("U1")), after("U1")],
        ),
        ("a missing link", vec![sent(), second.clone(), after("U2")]),
        (
            "a link without a parent",
            vec![
                sent(),
                user("U1", &Value::Null),
                second.clone(),
                after("U2"),
            ],
        ),
        (
            "a link of another session",
            vec![sent(), foreign, second.clone(), after("U2")],
        ),
        (
            "a user before the user it names",
            vec![sent(), second.clone(), first.clone(), after("U2")],
        ),
        (
            "two answers to one call",
            vec![
                sent(),
                first.clone(),
                second.clone(),
                after("U2"),
                again("U2"),
            ],
        ),
        (
            "a chain from another answer",
            vec![
                sent(),
                first.clone(),
                after("U1"),
                user("U3", &came["uuid"]),
                user("U4", &id("U3")),
                again("U4"),
            ],
        ),
        (
            "an answer before its call",
            vec![first, second, after("U2"), sent()],
        ),
    ] {
        let err = parse(&records).expect_err(name);
        assert!(
            err.contains("unpaired_model_call") && !err.contains("PRIVATE"),
            "{name}: {err}"
        );
    }
}

#[test]
fn ordinary_attachments_are_ignored_and_sent_and_came_share_version_evidence() {
    use agent_run_tracker::adapters::{
        claude_code::parse_claude_code_range, claude_transcript::TranscriptFilter,
    };
    let [sent, mut came] = pair();
    came["version"] = json!("2.1.345");
    let other =
        json!({"type":"attachment", "attachment":{"type":"other"}, "sessionId":sent["sessionId"]});
    let content = format!("{other}\n{sent}\n{came}\n");
    let selected = parse_claude_code_range(
        &run(1),
        "prod",
        None,
        &TranscriptFilter::default(),
        &content,
    )
    .unwrap();
    assert_eq!(selected.events, parse(&[sent, came]).unwrap());
    assert_eq!(selected.preview.version(), Err("conflict"));
    let later = TranscriptFilter {
        since_ms: Some(T + 1),
        ..Default::default()
    };
    let outside = parse_claude_code_range(&run(1), "prod", None, &later, &content).unwrap();
    assert!(outside.events.is_empty());
    assert_eq!(outside.preview.version(), Err("missing"));
    assert_eq!(outside.preview.times, None);
}
