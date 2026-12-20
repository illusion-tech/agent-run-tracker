//! Coverage proofs of Claude Code transcript imports
//! (`docs/sources/claude_code_transcript.md`, coverage proof). Synthetic
//! records only: no prompt or response text is needed.
mod support;

use agent_run_tracker::adapters::claude_code::parse_claude_code_range;
use agent_run_tracker::adapters::claude_transcript::{Parsed, TranscriptFilter};
use agent_run_tracker::identity::{RecordKey, TranscriptRecord};
use agent_run_tracker::rules::record_violations;
use agent_run_tracker::schema::{
    CoverageProof, EventEnvelope, EventPayload, MetricScope, public_coverage_digest,
};
use serde_json::{Value, json};
use support::run;

const SESSION: &str = "00000000-0000-4000-8000-0000000000aa";
/// 2026-12-20T00:00:00Z.
const T: i64 = 1_797_724_800_000;

fn at(seconds: u32) -> String {
    format!(
        "2026-12-20T00:{:02}:{:02}.000Z",
        seconds / 60 % 60,
        seconds % 60
    )
}

fn ms(seconds: u32) -> i64 {
    T + i64::from(seconds) * 1000
}

fn base(kind: &str, uuid: &str, parent: Option<&str>, seconds: u32, version: &str) -> Value {
    json!({
        "type": kind, "sessionId": SESSION, "uuid": uuid, "parentUuid": parent,
        "timestamp": at(seconds), "version": version, "entrypoint": "claude-desktop",
    })
}

fn prompt(uuid: &str, parent: Option<&str>, seconds: u32) -> Value {
    let mut record = base("user", uuid, parent, seconds, "2.1.353");
    record["message"] = json!({"role": "user", "content": "x"});
    record
}

fn api(id: &str, base_id: Option<&str>, seconds: u32, version: &str) -> Value {
    let mut record = json!({
        "type": "api-request", "sessionId": SESSION, "id": id, "timestamp": at(seconds),
        "version": version, "querySource": "sdk",
        "params": {"model": "claude", "output_config": {"effort": "medium"}},
    });
    if let Some(base_id) = base_id {
        record["base"] = json!(base_id);
    }
    record
}

fn reply(id: &str, request: &str, seconds: u32, tool: Option<&str>) -> Value {
    let mut record = base(
        "assistant",
        &format!("{id}-a"),
        Some("p"),
        seconds,
        "2.1.353",
    );
    let content = match tool {
        Some(tool) => json!([{"type": "tool_use", "id": tool, "name": "Agent", "input": {}}]),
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

/// The result of an Agent tool call that launched subagent `agent`.
fn launched(tool: &str, agent: &str, seconds: u32) -> Value {
    let mut record = base("user", &format!("{tool}-r"), Some("p"), seconds, "2.1.353");
    record["message"] =
        json!({"content": [{"type": "tool_result", "tool_use_id": tool, "content": "x"}]});
    record["toolUseResult"] = json!({"agentId": agent, "status": "completed"});
    record
}

fn boundary(uuid: &str, seconds: u32, version: &str) -> Value {
    let mut record = base("system", uuid, None, seconds, version);
    record["subtype"] = json!("compact_boundary");
    record["logicalParentUuid"] = json!("p");
    record["compactMetadata"] = json!({"trigger": "auto", "precomputed": true});
    record
}

fn progress(seconds: u32) -> Value {
    json!({"type": "progress", "sessionId": SESSION, "timestamp": at(seconds), "version": "2.1.353"})
}

fn subagent(agent: &str, uuid: &str, seconds: u32) -> Value {
    let mut record = base("user", uuid, None, seconds, "2.1.353");
    record["isSidechain"] = json!(true);
    record["agentId"] = json!(agent);
    record["message"] = json!({"role": "user", "content": "x"});
    record
}

fn sent(uuid: &str, first: &str, seconds: u32) -> Value {
    json!({
        "parentUuid": null, "isSidechain": true, "agentId": "model-calls", "type": "attachment",
        "uuid": uuid, "timestamp": at(seconds), "sessionId": SESSION, "version": "2.1.353",
        "attachment": {"type": "model_call", "source": "compact", "sent": {
            "model": "claude", "output_config": {"effort": "low"},
            "from": {"runs": [
                {"first": first, "last": "l", "count": 3},
                {"agentId": "model-calls", "first": "m", "last": "m", "count": 1},
            ], "edited": []},
        }},
    })
}

fn came(uuid: &str, parent: &str, request: Option<&str>, seconds: u32) -> Value {
    let body = match request {
        Some(id) => json!({
            "requestId": id, "isAborted": false, "isAnswered": true, "stop_reason": "end_turn",
            "usage": {"input_tokens": 1, "cache_creation_input_tokens": 0,
                      "cache_read_input_tokens": 2, "output_tokens": 3},
        }),
        None => json!({"isAborted": false, "isAnswered": false}),
    };
    json!({
        "parentUuid": parent, "isSidechain": true, "agentId": "model-calls", "type": "attachment",
        "uuid": uuid, "timestamp": at(seconds), "sessionId": SESSION, "version": "2.1.353",
        "attachment": {"type": "model_call", "source": "compact", "came": body},
    })
}

fn log(records: &[Value]) -> String {
    records.iter().map(|r| format!("{r}\n")).collect()
}

fn parse(run_id: &str, records: &[Value], since: Option<u32>, until: Option<u32>) -> Parsed {
    let filter = TranscriptFilter {
        since_ms: since.map(ms),
        until_ms: until.map(ms),
        finalize: false,
    };
    parse_claude_code_range(run_id, "prod", None, &filter, &log(records)).unwrap()
}

fn proof(event: &EventEnvelope) -> &CoverageProof {
    match &event.payload {
        EventPayload::TranscriptCoverage { proof, .. } => proof,
        other => panic!("expected a coverage proof, got {other:?}"),
    }
}

fn agt(id: &str) -> String {
    public_coverage_digest("agt_", id)
}

fn seg(id: &str) -> String {
    public_coverage_digest("seg_", id)
}

/// A session with the first prompt R, request A that launches subagent X,
/// an unanswered attempt B that C retries, a boundary K that closes R's
/// segment, and request D after it.
fn main_session() -> Vec<Value> {
    vec![
        prompt("R", None, 1),
        api("A-req", None, 2, "2.1.352"),
        reply("A", "A-req", 3, Some("T")),
        launched("T", "agent-x", 4),
        api("B-req", None, 5, "2.1.353"),
        api("C-req", Some("B-req"), 6, "2.1.353"),
        reply("C", "C-req", 7, None),
        progress(8),
        boundary("K", 9, "2.1.353"),
        api("D-req", None, 10, "2.1.353"),
        reply("D", "D-req", 11, None),
        progress(12),
    ]
}

#[test]
fn a_main_transcript_proves_its_requests_launches_and_boundaries() {
    let run_id = run(1);
    let parsed = parse(&run_id, &main_session(), None, None);
    assert_eq!(parsed.coverage.len(), 1);
    let event = &parsed.coverage[0];
    assert_eq!(
        proof(event),
        &CoverageProof::Main {
            sdk_requests: 4,
            answered_requests: 3,
            unanswered_attempts: 1,
            launched_agents: vec![agt("agent-x")],
            boundary_segments: vec![seg("R")],
            unrooted_boundaries: 0,
            engine_min: Some("2.1.352".into()),
            engine_max: Some("2.1.353".into()),
        }
    );
    // The proof is a record of the source, of its own kind, and passes the
    // rules that the writer and `art validate` apply.
    assert_eq!(record_violations(event), vec![]);
    let EventPayload::TranscriptCoverage { provenance, .. } = &event.payload else {
        unreachable!()
    };
    assert_eq!(provenance.adapter_version, "claude-code-transcript-0.3");
    assert_eq!(provenance.scope, MetricScope::RunSelf);
    assert!(provenance.source_anchor.is_some());
    assert!(matches!(
        RecordKey::decode(&event.ingest_event_id).unwrap(),
        RecordKey::ClaudeTranscript(TranscriptRecord::Coverage { run, .. }) if run == run_id
    ));
    // The usage records stay apart from the proof.
    assert!(
        parsed
            .events
            .iter()
            .all(|e| !matches!(e.payload, EventPayload::TranscriptCoverage { .. }))
    );
}

#[test]
fn a_proof_holds_only_counts_and_digests() {
    let parsed = parse(&run(1), &main_session(), None, None);
    let text = serde_json::to_string(&parsed.coverage[0]).unwrap();
    for native in ["agent-x", "\"R\"", "A-req", SESSION, "toolu", "Agent"] {
        assert!(!text.contains(native), "{native} leaked into {text}");
    }
}

#[test]
fn the_same_import_gives_the_same_proof_and_another_content_another() {
    let run_id = run(1);
    let records = main_session();
    let first = parse(&run_id, &records, None, None);
    let again = parse(&run_id, &records, None, None);
    assert_eq!(first.coverage, again.coverage);
    let shorter = parse(&run_id, &records[..8], None, None);
    assert_ne!(
        first.coverage[0].ingest_event_id,
        shorter.coverage[0].ingest_event_id
    );
    // Another Run's proof of the same content is its own record.
    let other = parse(&run(2), &records, None, None);
    assert_ne!(
        first.coverage[0].ingest_event_id,
        other.coverage[0].ingest_event_id
    );
}

#[test]
fn a_range_proves_only_what_it_selects() {
    // The range holds B, C, K, D: not A, its launch or the prompt.
    let parsed = parse(&run(1), &main_session(), Some(5), None);
    assert_eq!(
        proof(&parsed.coverage[0]),
        &CoverageProof::Main {
            sdk_requests: 3,
            answered_requests: 2,
            unanswered_attempts: 1,
            launched_agents: vec![],
            boundary_segments: vec![seg("R")],
            unrooted_boundaries: 0,
            engine_min: Some("2.1.353".into()),
            engine_max: Some("2.1.353".into()),
        }
    );
    // A range before the boundary leaves it out.
    let early = parse(&run(1), &main_session(), None, Some(8));
    let CoverageProof::Main {
        boundary_segments,
        launched_agents,
        ..
    } = proof(&early.coverage[0])
    else {
        panic!("expected a main proof")
    };
    assert!(boundary_segments.is_empty());
    assert_eq!(launched_agents, &vec![agt("agent-x")]);
}

#[test]
fn a_range_that_selects_nothing_still_proves_the_file_was_read() {
    let parsed = parse(&run(1), &main_session(), Some(100), None);
    assert!(parsed.events.is_empty());
    assert_eq!(
        proof(&parsed.coverage[0]),
        &CoverageProof::Main {
            sdk_requests: 0,
            answered_requests: 0,
            unanswered_attempts: 0,
            launched_agents: vec![],
            boundary_segments: vec![],
            unrooted_boundaries: 0,
            engine_min: None,
            engine_max: None,
        }
    );
    assert_eq!(record_violations(&parsed.coverage[0]), vec![]);
}

#[test]
fn a_boundary_without_a_root_in_the_file_is_counted_apart() {
    let records = vec![
        boundary("K0", 1, "2.1.353"),
        prompt("U", Some("K0"), 2),
        boundary("K1", 3, "2.1.353"),
    ];
    let parsed = parse(&run(1), &records, None, None);
    let CoverageProof::Main {
        boundary_segments,
        unrooted_boundaries,
        ..
    } = proof(&parsed.coverage[0])
    else {
        panic!("expected a main proof")
    };
    // K1 closes the segment that K0 starts; K0's own root is not here.
    assert_eq!(boundary_segments, &vec![seg("K0")]);
    assert_eq!(*unrooted_boundaries, 1);
}

#[test]
fn a_subagent_file_proves_its_own_id() {
    let records = vec![subagent("agent-x", "s1", 1), subagent("agent-x", "s2", 2)];
    let parsed = parse(&run(1), &records, None, None);
    assert_eq!(
        proof(&parsed.coverage[0]),
        &CoverageProof::Subagent {
            agent: agt("agent-x")
        }
    );
    assert_eq!(record_violations(&parsed.coverage[0]), vec![]);
}

#[test]
fn a_compaction_log_proves_the_segments_of_its_answered_calls() {
    let records = vec![
        sent("s1", "R", 1),
        came("c1", "s1", None, 2),
        sent("s2", "R", 3),
        came("c2", "s2", Some("req_1"), 4),
        sent("s3", "K", 5),
        came("c3", "s3", Some("req_2"), 6),
    ];
    let parsed = parse(&run(1), &records, None, None);
    let mut expected = vec![seg("R"), seg("K")];
    expected.sort();
    assert_eq!(
        proof(&parsed.coverage[0]),
        &CoverageProof::Compaction {
            compaction_segments: expected
        }
    );
    assert_eq!(record_violations(&parsed.coverage[0]), vec![]);
    // A range takes a call by its `sent` time.
    let late = parse(&run(1), &records, Some(5), None);
    assert_eq!(
        proof(&late.coverage[0]),
        &CoverageProof::Compaction {
            compaction_segments: vec![seg("K")]
        }
    );
}

#[test]
fn a_proof_whose_identity_does_not_match_its_content_is_refused() {
    let mut event = parse(&run(1), &main_session(), None, None)
        .coverage
        .remove(0);
    let EventPayload::TranscriptCoverage { proof, .. } = &mut event.payload else {
        unreachable!()
    };
    let CoverageProof::Main {
        unanswered_attempts,
        ..
    } = proof
    else {
        unreachable!()
    };
    *unanswered_attempts = 0;
    let codes: Vec<_> = record_violations(&event).iter().map(|v| v.code).collect();
    assert_eq!(codes, vec!["transcript_coverage_shape"]);
}

#[test]
fn a_proof_round_trips_through_json() {
    let event = parse(&run(1), &main_session(), None, None)
        .coverage
        .remove(0);
    let text = serde_json::to_string(&event).unwrap();
    assert!(text.contains("\"event_type\":\"transcript_coverage\""));
    assert!(text.contains("\"file\":\"main\""));
    let back: EventEnvelope = serde_json::from_str(&text).unwrap();
    assert_eq!(back, event);
}
