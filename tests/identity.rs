//! Schema v2 identity: event identity derives only from upstream facts.

use agent_run_tracker::adapters::antigravity::parse_antigravity_jsonl;
use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::schema::{EventEnvelope, EventPayload, public_source_anchor};

const RUN: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8s9";

const CODEX: &str = concat!(
    r#"{"type":"thread.started","thread_id":"th_private_1"}"#,
    "\n",
    r#"{"timestamp_ms":1000,"type":"turn.completed","model":"demo","usage":{"input_tokens":10,"output_tokens":2}}"#,
    "\n",
    r#"{"timestamp_ms":1500,"type":"item.completed","item":{"id":"item_0","type":"command_execution","name":"cargo"}}"#,
    "\n",
);

fn identities(events: &[EventEnvelope]) -> Vec<(String, String)> {
    events
        .iter()
        .map(|event| {
            let entity = match &event.payload {
                EventPayload::RequestCompleted { request_id, .. } => request_id.clone(),
                EventPayload::ToolCallCompleted { tool_call_id, .. } => tool_call_id.clone(),
                _ => String::new(),
            };
            (event.ingest_event_id.clone(), entity)
        })
        .collect()
}

fn codex(producer: &str, anchor: Option<&str>, log: &str) -> Result<Vec<EventEnvelope>, String> {
    parse_codex_jsonl(RUN, Some("sess"), producer, anchor, "0", log)
}

#[test]
fn codex_identity_ignores_producer_line_endings_and_blank_lines() {
    let base = identities(&codex("prod_a", None, CODEX).unwrap());
    assert_eq!(base.len(), 2);
    let crlf = CODEX.replace('\n', "\r\n");
    let padded = format!("\u{feff}\n{}", CODEX.replace('\n', "\n\n"));
    for (producer, log) in [("prod_b", CODEX), ("prod_c", &crlf), ("prod_d", &padded)] {
        assert_eq!(identities(&codex(producer, None, log).unwrap()), base);
    }
    let public = public_source_anchor("codex_cli_jsonl", "th_private_1");
    for (ingest, entity) in &base {
        assert!(ingest.contains(&public) && entity.contains(&public));
        assert!(!ingest.contains("th_private_1") && !ingest.contains("prod_a"));
    }
}

#[test]
fn appended_records_keep_earlier_identities() {
    let first = identities(&codex("prod_a", None, CODEX).unwrap());
    let grown = format!(
        "{CODEX}{}\n",
        r#"{"timestamp_ms":2000,"type":"turn.completed","model":"demo","usage":{"input_tokens":30,"output_tokens":5}}"#
    );
    let all = identities(&codex("prod_b", None, &grown).unwrap());
    assert_eq!(all[..first.len()], first[..]);
    assert_eq!(all.len(), first.len() + 1);
}

#[test]
fn independent_threads_never_share_a_counter_stream() {
    let other = CODEX.replace("th_private_1", "th_private_2");
    let streams: Vec<_> = [CODEX, other.as_str()]
        .into_iter()
        .map(|log| {
            codex("prod_same", None, log)
                .unwrap()
                .into_iter()
                .find_map(|event| match event.payload {
                    EventPayload::RequestCompleted { counter_stream, .. } => counter_stream,
                    _ => None,
                })
                .unwrap()
        })
        .collect();
    assert_ne!(streams[0], streams[1]);
    assert_ne!(streams[0].source_anchor, streams[1].source_anchor);
}

#[test]
fn a_missing_or_contradicting_anchor_fails_before_any_event() {
    let anonymous: String = CODEX
        .lines()
        .skip(1)
        .map(|line| format!("{line}\n"))
        .collect();
    let err = codex("prod_a", None, &anonymous).unwrap_err();
    assert!(err.contains("missing_source_anchor"), "{err}");

    let explicit = identities(&codex("prod_a", Some("th_private_1"), &anonymous).unwrap());
    let native = identities(&codex("prod_a", None, CODEX).unwrap());
    // The explicit anchor matches the upstream thread, but record ordinals
    // count the log's own records, so only the anchor is shared.
    assert!(
        explicit[0]
            .0
            .starts_with(&native[0].0[..native[0].0.rfind(':').unwrap()])
    );

    let err = codex("prod_a", Some("another"), CODEX).unwrap_err();
    assert!(err.contains("source_anchor_mismatch"), "{err}");

    let mixed = format!(
        "{CODEX}{}\n",
        r#"{"type":"thread.started","thread_id":"th_other"}"#
    );
    let err = codex("prod_a", None, &mixed).unwrap_err();
    assert!(err.contains("multiple_source_anchors"), "{err}");

    // An empty log needs no anchor.
    assert!(codex("prod_a", None, "").unwrap().is_empty());
}

#[test]
fn claude_native_ids_identify_records_without_an_anchor() {
    let stream = concat!(
        r#"{"type":"assistant","uuid":"u-1","message":{"id":"msg_1","model":"claude","content":[{"type":"tool_use","id":"toolu_1","name":"Read"}],"usage":{"input_tokens":3,"output_tokens":1}}}"#,
        "\n",
        r#"{"type":"user","uuid":"u-2","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1"}]}}"#,
        "\n",
        r#"{"type":"result","uuid":"u-3","usage":{"input_tokens":3,"output_tokens":1}}"#,
        "\n",
    );
    let a = identities(&parse_claude_code_jsonl(RUN, "prod_a", None, true, stream).unwrap());
    let b = identities(&parse_claude_code_jsonl(RUN, "prod_b", None, true, stream).unwrap());
    assert_eq!(a, b);
    assert!(a.iter().all(|(ingest, _)| !ingest.contains("prod_")));

    // A record without a native ID needs the upstream session.
    let anonymous = r#"{"type":"result","usage":{"input_tokens":3,"output_tokens":1}}"#;
    let err = parse_claude_code_jsonl(RUN, "prod_a", None, true, anonymous).unwrap_err();
    assert!(err.contains("missing_source_anchor"), "{err}");
    let with_session =
        r#"{"type":"result","session_id":"s-1","usage":{"input_tokens":3,"output_tokens":1}}"#;
    assert_eq!(
        parse_claude_code_jsonl(RUN, "prod_a", None, true, with_session)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn antigravity_steps_are_scoped_by_conversation_not_producer() {
    let transcript = concat!(
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":10,"output_tokens":2}"#,
        "\n",
    );
    let parse = |producer, anchor| {
        identities(&parse_antigravity_jsonl(RUN, producer, anchor, transcript).unwrap())
    };
    assert_eq!(
        parse("prod_a", Some("conv-1")),
        parse("prod_b", Some("conv-1"))
    );
    assert_ne!(
        parse("prod_a", Some("conv-1")),
        parse("prod_a", Some("conv-2"))
    );
    let err = parse_antigravity_jsonl(RUN, "prod_a", None, transcript).unwrap_err();
    assert!(err.contains("missing_source_anchor"), "{err}");
}

#[test]
fn executions_of_one_thread_keep_distinct_identities() {
    let first =
        identities(&parse_codex_jsonl(RUN, Some("exec-1"), "prod_a", None, "0", CODEX).unwrap());
    let resumed =
        identities(&parse_codex_jsonl(RUN, Some("exec-2"), "prod_a", None, "0", CODEX).unwrap());
    // The same usage reported by a resumed execution is a new record.
    assert!(first.iter().all(|id| !resumed.contains(id)));
    // A copy of one execution on another machine keeps its identities.
    let copy =
        identities(&parse_codex_jsonl(RUN, Some("exec-1"), "prod_b", None, "0", CODEX).unwrap());
    assert_eq!(first, copy);
    assert!(first.iter().all(|(ingest, _)| !ingest.contains("exec-1")));

    let err = parse_codex_jsonl(RUN, None, "prod_a", None, "0", CODEX).unwrap_err();
    assert!(err.contains("missing_execution_id"), "{err}");
}

fn claude(finalize: bool, log: &str) -> Vec<EventEnvelope> {
    parse_claude_code_jsonl(RUN, "prod_a", None, finalize, log).unwrap()
}

fn request_ids(events: &[EventEnvelope]) -> Vec<String> {
    identities(events)
        .into_iter()
        .map(|(_, entity)| entity)
        .collect()
}

#[test]
fn claude_sources_never_share_an_entity_key() {
    let otel = claude(
        false,
        r#"{"event_id":"E","model":"claude","uncached_input_tokens":10,"output_tokens":1}"#,
    );
    let stream = claude(
        false,
        r#"{"type":"result","uuid":"E","usage":{"input_tokens":37,"output_tokens":1}}"#,
    );
    assert_ne!(request_ids(&otel), request_ids(&stream));
    assert_ne!(otel[0].ingest_event_id, stream[0].ingest_event_id);
}

#[test]
fn claude_streamed_chunks_wait_for_the_result_or_finalize() {
    let first = r#"{"type":"assistant","uuid":"U1","session_id":"S","message":{"id":"M","model":"claude","usage":{"input_tokens":3,"output_tokens":2}}}"#;
    let second = r#"{"type":"assistant","uuid":"U2","session_id":"S","message":{"id":"M","model":"claude","usage":{"input_tokens":3,"output_tokens":4}}}"#;
    let both = format!("{first}\n{second}\n");
    // A growing stream publishes nothing mutable.
    assert!(claude(false, first).is_empty());
    assert!(claude(false, &both).is_empty());
    let finalized = claude(true, &both);
    assert_eq!(finalized.len(), 1);
    match &finalized[0].payload {
        EventPayload::RequestCompleted { usage, .. } => assert_eq!(usage.output_tokens, Some(4)),
        other => panic!("{other:?}"),
    }

    // A tool without its result stays pending while the stream grows, and is
    // published once a terminal result or `--finalize` ends the turn.
    let tool = r#"{"type":"assistant","uuid":"U3","session_id":"S","message":{"id":"M2","model":"claude","content":[{"type":"tool_use","id":"toolu_1","name":"Read"}]}}"#;
    let done = r#"{"type":"user","uuid":"U4","session_id":"S","message":{"content":[{"type":"tool_result","tool_use_id":"toolu_1"}]}}"#;
    let result = r#"{"type":"result","uuid":"U5","session_id":"S","usage":{"input_tokens":3,"output_tokens":4}}"#;
    let tools = |events: &[EventEnvelope]| {
        events
            .iter()
            .filter(|ev| matches!(ev.payload, EventPayload::ToolCallCompleted { .. }))
            .count()
    };
    assert_eq!(tools(&claude(false, tool)), 0);
    assert_eq!(tools(&claude(true, tool)), 1);
    let error_result = result.replace(
        r#""type":"result""#,
        r#""type":"result","subtype":"error_during_execution","is_error":true"#,
    );
    for terminal in [result, error_result.as_str()] {
        assert_eq!(tools(&claude(false, &format!("{tool}\n{terminal}\n"))), 1);
    }
    let closed = claude(false, &format!("{tool}\n{done}\n{result}\n"));
    assert_eq!(tools(&closed), 1);
    let dangling = claude(false, &format!("{tool}\n{result}\n"));
    let tool_ids = |events: &[EventEnvelope]| -> Vec<String> {
        identities(events)
            .into_iter()
            .filter(|(ingest, _)| ingest.contains(":tool:"))
            .map(|(ingest, _)| ingest)
            .collect()
    };
    // The finalized and closed records share one identity, so a late result conflicts.
    assert_eq!(tool_ids(&closed), tool_ids(&dangling));
    assert_eq!(tool_ids(&closed).len(), 1);
}

#[test]
fn claude_finalize_publishes_the_turn_after_an_earlier_result() {
    let first = r#"{"type":"assistant","uuid":"U1","session_id":"S","message":{"id":"M1","model":"claude","usage":{"input_tokens":3,"output_tokens":2}}}"#;
    let result = r#"{"type":"result","uuid":"R1","session_id":"S","usage":{"input_tokens":3,"output_tokens":2}}"#;
    let tail = r#"{"type":"assistant","uuid":"U2","session_id":"S","message":{"id":"M2","model":"claude","usage":{"input_tokens":5,"output_tokens":6},"content":[{"type":"tool_use","id":"toolu_9","name":"Read"}]}}"#;
    let log = format!(
        "{first}
{result}
{tail}
"
    );
    // The first turn and its message are closed by its result; the second
    // waits for its own.
    let growing = claude(false, &log);
    assert_eq!(growing.len(), 2);
    let finalized = claude(true, &log);
    let requests: Vec<_> = finalized
        .iter()
        .filter_map(|ev| match &ev.payload {
            EventPayload::RequestCompleted { usage, .. } => Some(usage.output_tokens),
            _ => None,
        })
        .collect();
    assert_eq!(requests, [Some(2), Some(2), Some(6)]);
    assert!(
        finalized
            .iter()
            .any(|ev| matches!(ev.payload, EventPayload::ToolCallCompleted { .. }))
    );
}

#[test]
fn claude_message_only_deltas_dedupe_across_trimmed_copies() {
    let head = r#"{"event_id":"E0","session_id":"S","model":"claude","uncached_input_tokens":1,"output_tokens":1}"#;
    let delta = r#"{"message_id":"M","session_id":"S","model":"claude","uncached_input_tokens":5,"output_tokens":2}"#;
    let full = identities(&claude(false, &format!("{head}\n{delta}\n")));
    let trimmed = identities(&claude(false, delta));
    assert_eq!(full[1], trimmed[0]);
}

#[test]
fn claude_session_evidence_is_optional_for_native_ids() {
    let with_session = r#"{"event_id":"S0","session_id":"S","model":"claude","uncached_input_tokens":1,"output_tokens":1}"#;
    let native =
        r#"{"event_id":"E","model":"claude","uncached_input_tokens":10,"output_tokens":2}"#;
    let whole = claude(false, &format!("{with_session}\n{native}\n"));
    let alone = claude(false, native);
    let anchor = |event: &EventEnvelope| match &event.payload {
        EventPayload::RequestCompleted { provenance, .. } => provenance.source_anchor.clone(),
        _ => None,
    };
    assert!(anchor(&whole[1]).is_some() && anchor(&alone[0]).is_none());
    assert!(whole[1].same_record(&alone[0]) && alone[0].same_record(&whole[1]));

    // Two different known anchors contradict each other.
    let other = claude(
        false,
        &format!("{}\n{native}\n", with_session.replace("\"S\"", "\"T\"")),
    );
    assert!(!whole[1].same_record(&other[1]));
    // Rewritten usage under the same identity is still a different record.
    let rewritten = claude(false, &native.replace(":10,", ":11,"));
    assert_eq!(rewritten[0].ingest_event_id, alone[0].ingest_event_id);
    assert!(!alone[0].same_record(&rewritten[0]));
}
