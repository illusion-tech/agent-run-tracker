//! Schema v2 identity: event identity derives only from upstream facts.

use agent_run_tracker::adapters::antigravity::parse_antigravity_jsonl;
use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::adapters::claude_events::{self, EventsFilter};
use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::adapters::opencode::{self, OcFilter};
use agent_run_tracker::adapters::zcode::{self, ZcodeFilter};
use agent_run_tracker::identity::RecordKey;
use agent_run_tracker::schema::{EventEnvelope, EventPayload, public_source_anchor};

#[path = "support/session_events.rs"]
mod session_events;
mod support;

use support::{opencode_sql, opencode_store, temp, zcode_sql, zcode_store};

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
fn claude_transcript_identities_ignore_the_producer() {
    let transcript = support::message("msg_1", 0, 3, 1).lines();
    let a = identities(&parse_claude_code_jsonl(RUN, "prod_a", None, false, &transcript).unwrap());
    let b = identities(&parse_claude_code_jsonl(RUN, "prod_b", None, false, &transcript).unwrap());
    assert_eq!(a, b);
    assert_eq!(a.len(), 1);
    assert!(a.iter().all(|(ingest, _)| !ingest.contains("prod_")));
}

#[test]
fn a_claude_code_log_that_is_no_session_transcript_fails_before_any_event() {
    for log in [
        // `claude -p --output-format=stream-json` output.
        r#"{"type":"result","uuid":"u-3","session_id":"s-1","usage":{"input_tokens":3,"output_tokens":1}}"#,
        // A flat OTel record.
        r#"{"event_id":"E","model":"claude","uncached_input_tokens":10,"output_tokens":1}"#,
    ] {
        let err = parse_claude_code_jsonl(RUN, "prod_a", None, true, log).unwrap_err();
        assert!(err.contains("unsupported_claude_code_log"), "{err}");
    }
    // An empty log is no evidence of any format.
    assert!(
        parse_claude_code_jsonl(RUN, "prod_a", None, true, "")
            .unwrap()
            .is_empty()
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

#[test]
fn zcode_records_are_keyed_by_their_upstream_ids_alone() {
    const OTHER_RUN: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8t0";
    const T0: i64 = 1_797_000_000_000;
    let dir = temp("identity-zcode");
    let store = zcode_store(&dir, "");
    let parse = |run: &str, producer: &str, filter: &ZcodeFilter| {
        identities(
            &zcode::parse(run, producer, Some("sess_fixture_0001"), &store, filter)
                .unwrap()
                .events,
        )
    };
    let base = parse(RUN, "prod_a", &ZcodeFilter::default());
    assert_eq!(base.len(), 35);
    // Neither the producer nor the bounds of a range take part: two adjacent
    // ranges give the records of the whole session, each once.
    assert_eq!(parse(RUN, "prod_b", &ZcodeFilter::default()), base);
    let until = Some(T0 + 100_020);
    let (before, after) = (
        parse(
            RUN,
            "prod_c",
            &ZcodeFilter {
                until_ms: until,
                ..ZcodeFilter::default()
            },
        ),
        parse(
            RUN,
            "prod_c",
            &ZcodeFilter {
                since_ms: until,
                ..ZcodeFilter::default()
            },
        ),
    );
    assert_eq!(before.len() + after.len(), base.len());
    assert!(before.iter().chain(&after).all(|id| base.contains(id)));
    // The session, its digest and the producer are no part of an identity;
    // two attempts of one logical request are two records.
    for (ingest, entity) in &base {
        assert!(
            ingest.starts_with("zcode_session_store:")
                && entity.starts_with("run_01k6z8f7q2w9x4m3n5p6q7r8s9:zcode_session_store:"),
            "{ingest}"
        );
        assert!(!ingest.contains("src_"));
        assert!(!ingest.contains("sess_fixture_0001"));
        assert!(!ingest.contains("prod_"));
    }
    assert!(
        base.iter()
            .any(|(ingest, _)| ingest == "zcode_session_store:req:req_i1:0")
    );
    assert!(
        base.iter()
            .any(|(ingest, _)| ingest == "zcode_session_store:req:req_i1:1")
    );
    // The same records of another Run keep their identities and name the
    // entities of that Run.
    let other = parse(OTHER_RUN, "prod_a", &ZcodeFilter::default());
    assert_eq!(
        base.iter()
            .map(|(ingest, _)| ingest.as_str())
            .collect::<Vec<_>>(),
        other
            .iter()
            .map(|(ingest, _)| ingest.as_str())
            .collect::<Vec<_>>()
    );
    assert!(base.iter().zip(&other).all(|(a, b)| a.1 != b.1));
    // A turn ends and a real result lands: every earlier record keeps its
    // identity, and the store holds five more.
    let settled = zcode_store(
        &dir.join("settled"),
        &format!(
            "{}\n{}",
            zcode_sql("turn-ended.sql"),
            zcode_sql("real-result.sql")
        ),
    );
    let later = identities(
        &zcode::parse(
            RUN,
            "prod_d",
            Some("sess_fixture_0001"),
            &settled,
            &ZcodeFilter::default(),
        )
        .unwrap()
        .events,
    );
    assert_eq!(later.len(), 40);
    assert!(base.iter().all(|id| later.contains(id)));
    // The digest of the session is published with each record.
    let public = public_source_anchor("zcode_session_store", "sess_fixture_0001");
    let event = &zcode::parse(
        RUN,
        "prod_a",
        Some("sess_fixture_0001"),
        &store,
        &ZcodeFilter::default(),
    )
    .unwrap()
    .events[0];
    assert_eq!(event.source_anchor(), Some(public.as_str()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opencode_records_are_keyed_by_their_upstream_ids_alone() {
    const OTHER_RUN: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8t0";
    let dir = temp("identity-opencode");
    let store = opencode_store(&dir, "");
    let parse = |run: &str, producer: &str, filter: &OcFilter| {
        identities(
            &opencode::parse(run, producer, Some("ses_fixture_0001"), &store, filter)
                .unwrap()
                .events,
        )
    };
    let base = parse(RUN, "prod_a", &OcFilter::default());
    assert_eq!(base.len(), 23);
    // Neither the producer nor the bounds of a range take part: two adjacent
    // ranges give the records of the whole session, each once.
    assert_eq!(parse(RUN, "prod_b", &OcFilter::default()), base);
    let (before, after) = (
        parse(
            RUN,
            "prod_c",
            &OcFilter {
                to_seq: Some(29),
                ..OcFilter::default()
            },
        ),
        parse(
            RUN,
            "prod_c",
            &OcFilter {
                from_seq: Some(30),
                ..OcFilter::default()
            },
        ),
    );
    assert_eq!(before.len() + after.len(), base.len());
    assert!(before.iter().chain(&after).all(|id| base.contains(id)));
    // The session, its digest and the producer are no part of an identity.
    for (ingest, entity) in &base {
        assert!(
            ingest.starts_with("opencode_session_store:")
                && entity.starts_with("run_01k6z8f7q2w9x4m3n5p6q7r8s9:opencode_session_store:"),
            "{ingest}"
        );
        assert!(!ingest.contains("src_"));
        assert!(!ingest.contains("ses_fixture_0001"));
        assert!(!ingest.contains("prod_"));
    }
    assert!(
        base.iter()
            .any(|(ingest, _)| ingest == "opencode_session_store:req:msg_fix_req_stop")
    );
    assert!(
        base.iter()
            .any(|(ingest, _)| ingest == "opencode_session_store:tool:call_fix_tool_ok")
    );
    // The same records of another Run keep their identities and name the
    // entities of that Run.
    let other = parse(OTHER_RUN, "prod_a", &OcFilter::default());
    assert_eq!(
        base.iter()
            .map(|(ingest, _)| ingest.as_str())
            .collect::<Vec<_>>(),
        other
            .iter()
            .map(|(ingest, _)| ingest.as_str())
            .collect::<Vec<_>>()
    );
    assert!(base.iter().zip(&other).all(|(a, b)| a.1 != b.1));
    // The message settles and a call ends: every earlier record keeps its
    // identity, and the store holds three more.
    let settled = opencode_store(&dir.join("settled"), opencode_sql("msg-settled.sql"));
    let later = identities(
        &opencode::parse(
            RUN,
            "prod_d",
            Some("ses_fixture_0001"),
            &settled,
            &OcFilter::default(),
        )
        .unwrap()
        .events,
    );
    assert_eq!(later.len(), 26);
    assert!(base.iter().all(|id| later.contains(id)));
    // The digest of the session is published with each record.
    let public = public_source_anchor("opencode_session_store", "ses_fixture_0001");
    let event = &opencode::parse(
        RUN,
        "prod_a",
        Some("ses_fixture_0001"),
        &store,
        &OcFilter::default(),
    )
    .unwrap()
    .events[0];
    assert_eq!(event.source_anchor(), Some(public.as_str()));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn claude_session_events_are_keyed_by_their_upstream_ids_alone() {
    use session_events::{SESSION, T0, fixture};
    let raw = fixture();
    let parse = |run: &str, producer: &str, filter: &EventsFilter| {
        claude_events::parse(run, producer, None, &raw, filter)
            .unwrap()
            .events
    };
    let all = EventsFilter::default();
    let base = identities(&parse(RUN, "prod_a", &all));
    assert_eq!(base.len(), 13);
    // Neither the producer nor the bounds of a range take part.
    assert_eq!(identities(&parse(RUN, "prod_b", &all)), base);
    let late = EventsFilter {
        since_ms: Some(T0 + 30_000),
        ..all
    };
    let late = identities(&parse(RUN, "prod_a", &late));
    assert!(late.len() < base.len() && late.iter().all(|id| base.contains(id)));
    for (ingest, entity) in &base {
        assert!(
            ingest.starts_with("claude_code_session_events:"),
            "{ingest}"
        );
        assert_eq!(*entity, format!("{RUN}:{ingest}"));
        assert!(!ingest.contains("src_") && !ingest.contains(SESSION) && !ingest.contains("prod_"));
        let key = RecordKey::decode(ingest).unwrap();
        assert_eq!(key.encode(), *ingest);
        assert_eq!(key.names_turn(), ingest.contains(":turn:"));
    }
    // An ID with characters of the grammar is escaped.
    let escaped = "claude_code_session_events:tool:mcp%3A1%25";
    assert!(base.iter().any(|(ingest, _)| ingest == escaped));
    for invalid in [
        "claude_code_session_events:tool:mcp:1%",
        "claude_code_session_events:turn:r1",
        "claude_code_session_events:turn:r1:m:0",
        "claude_code_session_events:req:r1",
    ] {
        assert!(RecordKey::decode(invalid).is_err(), "{invalid}");
    }
    // The session is published as a digest, which the transcript and the OTel
    // logs of the session share.
    let public = public_source_anchor("claude_code_transcript", SESSION);
    let events = parse(RUN, "prod_a", &all);
    assert!(
        events
            .iter()
            .all(|e| e.source_anchor() == Some(public.as_str()))
    );
}
