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
fn interleaved_calls_pair_by_parent_through_at_most_one_user() {
    let [sent, mut came] = pair();
    let [mut other, mut reply] = pair();
    let user = json!({"type":"user", "sessionId":sent["sessionId"], "uuid":"U", "parentUuid":sent["uuid"],
        "message":{"content":"PRIVATE"}});
    came["parentUuid"] = json!("U");
    other["uuid"] = json!("S2");
    other["attachment"]["sent"]["model"] = json!("second");
    reply["uuid"] = json!("C2");
    reply["parentUuid"] = json!("S2");
    reply["attachment"]["came"]["requestId"] = json!("req_2");
    let events = parse(&[sent, user, other, reply, came]).unwrap();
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
    let first = json!({"type":"user", "sessionId":sent["sessionId"], "uuid":"U1", "parentUuid":sent["uuid"]});
    let second =
        json!({"type":"user", "sessionId":sent["sessionId"], "uuid":"U2", "parentUuid":"U1"});
    let mut distant = came.clone();
    distant["parentUuid"] = json!("U2");
    for records in [
        vec![came.clone()],
        vec![sent.clone(), foreign],
        vec![sent.clone(), came, duplicate],
        vec![sent.clone(), sent.clone()],
        vec![sent, first, second, distant],
    ] {
        assert!(parse(&records).unwrap_err().contains("unpaired_model_call"));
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
