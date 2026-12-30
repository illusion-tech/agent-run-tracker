//! Coverage proofs of Claude Code transcript imports
//! (`docs/sources/claude_code_transcript.md`, coverage proof). Synthetic
//! records only: no prompt or response text is needed.
mod support;

use agent_run_tracker::adapters::claude_code::{
    native_transcript_in, parse_claude_code_file, parse_claude_code_into, parse_claude_code_range,
};
use agent_run_tracker::adapters::claude_transcript::{
    CompactionLog, Cutoff, Held, Parsed, TranscriptFilter, parse_with_logs,
};
use agent_run_tracker::identity::{ArtCliEvent, RecordKey, TranscriptRecord};
use agent_run_tracker::redaction::check_raw_public_event_json;
use agent_run_tracker::rules::record_violations;
use agent_run_tracker::schema::{
    Completeness, CoverageProof, EVENT_SCHEMA_VERSION, EarlierCall, EventEnvelope, EventPayload,
    MetricMode, MetricScope, Provenance, RunStatus, coverage_proof_digest, public_coverage_digest,
};
use agent_run_tracker::store::TelemetryDb;
use serde_json::{Value, json};
use support::{linked, run, started, task, temp};

const SESSION: &str = "00000000-0000-4000-8000-0000000000aa";
/// The working directory the records name, and the name the harness gives
/// the directory of its sessions.
const CWD: &str = "/work/repo";
const PROJECT_DIR: &str = "-work-repo";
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
        "cwd": CWD,
    })
}

/// Records chained in order: each names the one before as its parent, as
/// the harness writes a subagent's file.
fn chained(mut records: Vec<Value>) -> Vec<Value> {
    let mut last: Option<String> = None;
    for record in &mut records {
        let Some(uuid) = record
            .get("uuid")
            .and_then(Value::as_str)
            .map(str::to_owned)
        else {
            continue;
        };
        record["parentUuid"] = last.map_or(Value::Null, Value::from);
        last = Some(uuid);
    }
    records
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

/// The result of an Agent tool call whose subagent `agent` finished, with
/// the usage of its final reply as the launch reports it.
fn launched(tool: &str, agent: &str, seconds: u32) -> Value {
    let mut record = base("user", &format!("{tool}-r"), Some("p"), seconds, "2.1.353");
    record["message"] =
        json!({"content": [{"type": "tool_result", "tool_use_id": tool, "content": "x"}]});
    record["toolUseResult"] = json!({
        "agentId": agent, "status": "completed", "totalToolUseCount": 0,
        "usage": {"input_tokens": 7, "cache_creation_input_tokens": 0,
                  "cache_read_input_tokens": 0, "output_tokens": 5},
    });
    record
}

/// The result of an Agent tool call that runs subagent `agent` in the
/// background: no final reply yet.
fn launched_async(tool: &str, agent: &str, seconds: u32) -> Value {
    let mut record = launched(tool, agent, seconds);
    record["toolUseResult"] = json!({"agentId": agent, "status": "async_launched"});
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

/// A subagent's reply `id`, with the usage of `reply`.
fn subagent_reply(agent: &str, id: &str, seconds: u32) -> Value {
    let mut record = reply(id, &format!("{id}-req"), seconds, None);
    record["isSidechain"] = json!(true);
    record["agentId"] = json!(agent);
    record
}

/// A subagent's reply `id` that hands its result back: the final reply of
/// a launch.
fn handback(agent: &str, id: &str, seconds: u32) -> Value {
    let mut record = subagent_reply(agent, id, seconds);
    record["message"]["content"] = json!([{"type": "tool_use", "id": format!("{id}-hb"), "name": "SubagentHandback", "input": {}}]);
    record
}

/// The result of the handback in reply `id`, which the harness writes
/// after it.
fn handed_back(agent: &str, id: &str, seconds: u32) -> Value {
    let mut record = base("user", &format!("{id}-hr"), None, seconds, "2.1.353");
    record["isSidechain"] = json!(true);
    record["agentId"] = json!(agent);
    record["message"] = json!({"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": format!("{id}-hb"), "content": "x"},
    ]});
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
    parse_with(run_id, records, since, until, false)
}

fn parse_with(
    run_id: &str,
    records: &[Value],
    since: Option<u32>,
    until: Option<u32>,
    finalize: bool,
) -> Parsed {
    let filter = TranscriptFilter {
        since_ms: since.map(ms),
        until_ms: until.map(ms),
        finalize,
        cutoff: None,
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

/// The final reply of the first launch of subagent `agent`, with the usage
/// that `reply` states, after no tool call.
fn fin(agent: &str) -> String {
    fin_after(agent, 0)
}

fn fin_after(agent: &str, tools: u64) -> String {
    fin_of(agent, 1, [7, 0, 0, 5], tools)
}

fn fin_of(agent: &str, launch: u64, [input, write, read, output]: [u64; 4], tools: u64) -> String {
    public_coverage_digest(
        "fin_",
        &format!("{agent}\0{launch}\0{input}\0{write}\0{read}\0{output}\0{tools}"),
    )
}

/// Launch `launch` of subagent `agent`.
fn gen_of(agent: &str, launch: u64) -> String {
    public_coverage_digest("gen_", &format!("{agent}\0{launch}"))
}

fn cal(id: &str) -> String {
    public_coverage_digest("cal_", id)
}

/// The `req_` digests of the request records an import publishes.
fn reqs(parsed: &Parsed) -> Vec<String> {
    let mut out: Vec<String> = parsed
        .events
        .iter()
        .filter(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }))
        .map(|e| public_coverage_digest("req_", &e.ingest_event_id))
        .collect();
    out.sort();
    out.dedup();
    out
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

#[allow(clippy::too_many_arguments)]
fn main_proof(
    (since_ms, until_ms): (Option<i64>, Option<i64>),
    (requests, pending_requests, unanswered_attempts): (Vec<String>, u64, u64),
    (launched_agents, launches, finished_launches): (Vec<String>, Vec<String>, Vec<String>),
    boundary_segments: Vec<String>,
    unrooted_boundaries: u64,
    session_compacted: bool,
    engines: &[&str],
) -> CoverageProof {
    CoverageProof::Main {
        since_ms,
        until_ms,
        finalize: false,
        cutoff: false,
        replaces_until_ms: None,
        after_cutoff: false,
        requests,
        pending_requests,
        unanswered_attempts,
        launched_agents,
        launches,
        finished_launches,
        open_launches: 0,
        boundary_segments,
        unrooted_boundaries,
        session_compacted,
        compaction_calls: None,
        earlier_compaction_calls: vec![],
        engines: engines.iter().map(|e| (*e).to_owned()).collect(),
    }
}

#[test]
fn a_main_transcript_proves_what_it_published() {
    let run_id = run(1);
    let parsed = parse(&run_id, &main_session(), None, None);
    assert_eq!(parsed.coverage.len(), 1);
    let event = &parsed.coverage[0];
    // A, C and D, and the attempt B that C retried.
    assert_eq!(reqs(&parsed).len(), 4);
    assert_eq!(
        proof(event),
        &main_proof(
            (None, None),
            (reqs(&parsed), 0, 1),
            (
                vec![agt("agent-x")],
                vec![gen_of("agent-x", 1)],
                vec![fin("agent-x")]
            ),
            vec![seg("R")],
            0,
            true,
            &["claude-desktop@2.1.353"],
        )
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
    // The proof counts exactly the requests the import publishes.
    let requests = parsed
        .events
        .iter()
        .filter(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }))
        .count();
    assert_eq!(requests, 4);
}

#[test]
fn a_reply_still_in_flight_is_pending_not_published() {
    // D has its terminal record, but nothing follows it yet.
    let mut records = main_session();
    records.pop();
    let parsed = parse(&run(1), &records, None, None);
    let CoverageProof::Main {
        requests,
        pending_requests,
        ..
    } = proof(&parsed.coverage[0])
    else {
        panic!("expected a main proof")
    };
    assert_eq!((requests.len(), *pending_requests), (3, 1));
    // With --finalize the reply is published and nothing is pending.
    let done = parse_with(&run(1), &records, None, None, true);
    let CoverageProof::Main {
        requests,
        pending_requests,
        finalize,
        ..
    } = proof(&done.coverage[0])
    else {
        panic!("expected a main proof")
    };
    assert_eq!((requests.len(), *pending_requests, *finalize), (4, 0, true));
}

#[test]
fn a_proof_holds_only_counts_digests_and_its_selection() {
    let parsed = parse(&run(1), &main_session(), Some(1), Some(100));
    let text = serde_json::to_string(&parsed.coverage[0]).unwrap();
    for native in ["agent-x", "\"R\"", "A-req", SESSION, "toolu", "Agent"] {
        assert!(!text.contains(native), "{native} leaked into {text}");
    }
    assert!(text.contains(&format!("\"since_ms\":{}", ms(1))));
    assert!(text.contains(&format!("\"until_ms\":{}", ms(100))));
}

#[test]
fn the_same_import_gives_the_same_proof_and_another_selection_another() {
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
    // Two empty selections state different bounds.
    let empty = parse(&run_id, &records, Some(100), None);
    let other = parse(&run_id, &records, Some(200), None);
    assert_ne!(
        empty.coverage[0].ingest_event_id,
        other.coverage[0].ingest_event_id
    );
    // Another Run's proof of the same content is its own record.
    let elsewhere = parse(&run(2), &records, None, None);
    assert_ne!(
        first.coverage[0].ingest_event_id,
        elsewhere.coverage[0].ingest_event_id
    );
}

#[test]
fn a_range_proves_only_what_it_selects() {
    // The range holds B, C, K and D: not A, its launch or the prompt.
    let parsed = parse(&run(1), &main_session(), Some(5), None);
    assert_eq!(
        proof(&parsed.coverage[0]),
        &main_proof(
            (Some(ms(5)), None),
            (reqs(&parsed), 0, 1),
            (vec![], vec![], vec![]),
            vec![seg("R")],
            0,
            true,
            &["claude-desktop@2.1.353"],
        )
    );
    // A range before the boundary leaves it out, but the file still shows
    // that the session compacted.
    let early = parse(&run(1), &main_session(), None, Some(8));
    let CoverageProof::Main {
        boundary_segments,
        launched_agents,
        session_compacted,
        ..
    } = proof(&early.coverage[0])
    else {
        panic!("expected a main proof")
    };
    assert!(boundary_segments.is_empty());
    assert_eq!(launched_agents, &vec![agt("agent-x")]);
    assert!(*session_compacted);
}

#[test]
fn a_range_that_selects_nothing_still_states_its_selection() {
    let parsed = parse(&run(1), &main_session(), Some(100), None);
    assert!(parsed.events.is_empty());
    assert_eq!(
        proof(&parsed.coverage[0]),
        &main_proof(
            (Some(ms(100)), None),
            (vec![], 0, 0),
            (vec![], vec![], vec![]),
            vec![],
            0,
            true,
            &[],
        )
    );
    assert_eq!(record_violations(&parsed.coverage[0]), vec![]);
}

#[test]
fn a_boundary_without_a_named_root_is_counted_apart() {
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
    // A root that names no ID ends the segment before it: the boundary
    // after it is unrooted, never paired with the older root.
    let mut nameless = prompt("", None, 2);
    nameless["uuid"] = json!(" ");
    let records = vec![prompt("R", None, 1), nameless, boundary("K", 3, "2.1.353")];
    let parsed = parse(&run(1), &records, None, None);
    let CoverageProof::Main {
        boundary_segments,
        unrooted_boundaries,
        ..
    } = proof(&parsed.coverage[0])
    else {
        panic!("expected a main proof")
    };
    assert!(boundary_segments.is_empty());
    assert_eq!(*unrooted_boundaries, 1);
}

#[test]
fn engines_pair_each_entry_point_with_its_version() {
    let mut records = main_session();
    records[10]["entrypoint"] = json!("cli");
    records[10]["version"] = json!("2.1.354");
    let parsed = parse(&run(1), &records, None, None);
    let CoverageProof::Main { engines, .. } = proof(&parsed.coverage[0]) else {
        panic!("expected a main proof")
    };
    assert_eq!(
        engines,
        &vec![
            "claude-desktop@2.1.353".to_owned(),
            "cli@2.1.354".to_owned()
        ]
    );
    // A record without an entry point names an unknown one.
    records[10].as_object_mut().unwrap().remove("entrypoint");
    let parsed = parse(&run(1), &records, None, None);
    let CoverageProof::Main { engines, .. } = proof(&parsed.coverage[0]) else {
        panic!("expected a main proof")
    };
    assert!(
        engines.contains(&"unknown@2.1.354".to_owned()),
        "{engines:?}"
    );
}

#[test]
fn a_message_without_a_version_names_an_unknown_engine() {
    // D's reply names its entry point but no version.
    let mut records = main_session();
    records[10].as_object_mut().unwrap().remove("version");
    let parsed = parse(&run(1), &records, None, None);
    let event = &parsed.coverage[0];
    let CoverageProof::Main { engines, .. } = proof(event) else {
        panic!("expected a main proof")
    };
    assert_eq!(
        engines,
        &vec![
            "claude-desktop@2.1.353".to_owned(),
            "claude-desktop@unknown".to_owned()
        ]
    );
    assert_eq!(record_violations(event), vec![]);
}

#[test]
fn pending_belongs_to_its_own_session() {
    // A file of two sessions: P of the other session is answered and
    // followed; F of this one still waits for what follows its reply.
    let other = |mut record: Value| {
        record["sessionId"] = json!("00000000-0000-4000-8000-0000000000bb");
        record
    };
    let records = vec![
        other(prompt("P", None, 1)),
        other(api("P-req", None, 2, "2.1.353")),
        other(reply("P1", "P-req", 3, None)),
        prompt("F", None, 10),
        api("F-req", None, 11, "2.1.353"),
        reply("F1", "F-req", 12, None),
    ];
    let parsed = parse(&run(1), &records, None, None);
    assert_eq!(parsed.pending.pending_requests, 1);
    let mut pending: Vec<(usize, u64)> = parsed
        .coverage
        .iter()
        .map(|event| match proof(event) {
            CoverageProof::Main {
                requests,
                pending_requests,
                ..
            } => (requests.len(), *pending_requests),
            _ => panic!("expected main proofs"),
        })
        .collect();
    pending.sort_unstable();
    assert_eq!(pending, vec![(0, 1), (1, 0)]);
}

#[test]
fn a_main_proof_states_what_it_knows_of_the_compaction_log() {
    let root = temp("coverage-compaction-log");
    let home = root.join(PROJECT_DIR);
    let elsewhere = root.join("copy");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&elsewhere).unwrap();
    let own = home.join(format!("{SESSION}.jsonl"));
    let text = log(&main_session());
    let read = |file: Option<&std::path::Path>, filter: &TranscriptFilter| {
        let parsed = parse_claude_code_file(&run(1), "prod", None, filter, &text, file).unwrap();
        let event = &parsed.coverage[0];
        assert_eq!(record_violations(event), vec![]);
        match proof(event) {
            CoverageProof::Main {
                compaction_calls, ..
            } => compaction_calls.clone(),
            _ => panic!("expected a main proof"),
        }
    };
    let all = TranscriptFilter::default();
    // Read from no place, from a copy elsewhere, or from another file of
    // the session's directory, such as a backup: nothing is known.
    assert_eq!(read(None, &all), None);
    assert_eq!(
        read(Some(&elsewhere.join(format!("{SESSION}.jsonl"))), &all),
        None
    );
    assert_eq!(read(Some(&home.join("backup.jsonl")), &all), None);
    // Where the harness writes the session, a missing log shows no call.
    assert_eq!(read(Some(&own), &all), Some(vec![]));
    // Unless an engine before the log existed wrote the session.
    let mut older = main_session();
    for record in &mut older {
        record["version"] = json!("2.1.337");
    }
    let parsed =
        parse_claude_code_file(&run(1), "prod", None, &all, &log(&older), Some(&own)).unwrap();
    let CoverageProof::Main {
        compaction_calls, ..
    } = proof(&parsed.coverage[0])
    else {
        panic!("expected a main proof")
    };
    assert_eq!(compaction_calls, &None);
    // A log there: the calls that start in the selection, answered or not.
    let calls = home.join(SESSION).join("subagents").join("model-calls");
    std::fs::create_dir_all(&calls).unwrap();
    let file = calls.join("calls.jsonl.record");
    std::fs::write(
        &file,
        log(&[
            sent("s1", "R", 1),
            came("c1", "s1", Some("req_1"), 2),
            sent("s2", "R", 5),
        ]),
    )
    .unwrap();
    let mut both = vec![cal("s1"), cal("s2")];
    both.sort();
    assert_eq!(read(Some(&own), &all), Some(both));
    let late = TranscriptFilter {
        since_ms: Some(ms(3)),
        ..TranscriptFilter::default()
    };
    assert_eq!(read(Some(&own), &late), Some(vec![cal("s2")]));
    // A valid log with no call in the selection shows none there.
    let after = TranscriptFilter {
        since_ms: Some(ms(6)),
        ..TranscriptFilter::default()
    };
    assert_eq!(read(Some(&own), &after), Some(vec![]));
    // A log of valid JSON that is no transcript, which an import refuses,
    // tells nothing.
    std::fs::write(&file, "{}\n").unwrap();
    assert!(parse_claude_code_range(&run(1), "prod", None, &all, "{}\n").is_err());
    assert_eq!(read(Some(&own), &all), None);
    // Nor does a file that an import reads but that is not the session's
    // compaction log: a transcript, another session's log, or nothing.
    let main = log(&main_session());
    assert!(parse_claude_code_range(&run(1), "prod", None, &all, &main).is_ok());
    std::fs::write(&file, &main).unwrap();
    assert_eq!(read(Some(&own), &all), None);
    let elsewhere: Vec<Value> = [sent("s1", "R", 1), came("c1", "s1", Some("req_1"), 2)]
        .into_iter()
        .map(|mut record| {
            record["sessionId"] = json!("00000000-0000-4000-8000-0000000000bb");
            record
        })
        .collect();
    std::fs::write(&file, log(&elsewhere)).unwrap();
    assert_eq!(read(Some(&own), &all), None);
    std::fs::write(&file, "").unwrap();
    assert_eq!(read(Some(&own), &all), None);
    // A log the import would refuse tells nothing: a `came` whose `sent` is
    // missing, alone or beside calls that pair.
    std::fs::write(&file, log(&[came("c1", "s1", Some("req_1"), 2)])).unwrap();
    assert_eq!(read(Some(&own), &all), None);
    std::fs::write(
        &file,
        log(&[
            sent("s1", "R", 1),
            came("c1", "s1", Some("req_1"), 2),
            came("c2", "s2", Some("req_2"), 6),
        ]),
    )
    .unwrap();
    assert_eq!(read(Some(&own), &all), None);
    // A log it cannot read tells nothing.
    std::fs::write(&file, "{not json\n").unwrap();
    assert_eq!(read(Some(&own), &all), None);
    std::fs::remove_file(&file).unwrap();
    std::fs::create_dir_all(&file).unwrap();
    assert_eq!(read(Some(&own), &all), None);
}

#[test]
fn a_cutoff_closes_a_finalized_range() {
    // As `art run finalize` reads a range imported up to 200 at the cutoff
    // of a deferred Run, 100.
    let filter = TranscriptFilter {
        until_ms: Some(ms(100)),
        finalize: true,
        cutoff: Some(Cutoff {
            replaces_until_ms: Some(ms(200)),
        }),
        ..TranscriptFilter::default()
    };
    let parsed =
        parse_claude_code_range(&run(1), "prod", None, &filter, &log(&main_session())).unwrap();
    for event in &parsed.coverage {
        assert_eq!(record_violations(event), vec![]);
        let EventPayload::TranscriptCoverage { proof, .. } = &event.payload else {
            panic!("expected a coverage proof")
        };
        assert!(matches!(
            proof,
            CoverageProof::Main {
                cutoff: true,
                replaces_until_ms: Some(at),
                ..
            } if *at == ms(200)
        ));
    }
    // The proof changed, under the identity of its new content.
    let changed = |change: &dyn Fn(&mut CoverageProof)| {
        let mut event = parsed.coverage[0].clone();
        if let EventPayload::TranscriptCoverage { proof, provenance } = &mut event.payload {
            change(proof);
            let anchor = provenance.source_anchor.clone().unwrap();
            let digest = coverage_proof_digest(&event.run_id, &anchor, proof);
            event.ingest_event_id = RecordKey::ClaudeTranscript(TranscriptRecord::Coverage {
                run: event.run_id.clone(),
                digest,
            })
            .encode();
        }
        record_violations(&event)
    };
    // Only another import, up to the cutoff, reads the closed range again.
    let after = |cut: bool, until: Option<i64>| {
        changed(&|proof| {
            if let CoverageProof::Main {
                cutoff,
                replaces_until_ms,
                until_ms,
                after_cutoff,
                ..
            } = proof
            {
                *after_cutoff = true;
                *until_ms = until;
                if !cut {
                    (*cutoff, *replaces_until_ms) = (false, None);
                }
            }
        })
    };
    assert_eq!(after(false, Some(ms(100))), vec![]);
    assert!(!after(false, None).is_empty());
    assert!(!after(true, Some(ms(100))).is_empty());
    // A cutoff without an upper bound, or without `finalize`, is invalid;
    // so is one past the bound of the range it closes, or a replaced range
    // that no cutoff closes.
    assert!(
        !changed(
            &|proof| if let CoverageProof::Main { until_ms, .. } = proof {
                *until_ms = None;
            }
        )
        .is_empty()
    );
    assert!(
        !changed(
            &|proof| if let CoverageProof::Main { finalize, .. } = proof {
                *finalize = false;
            }
        )
        .is_empty()
    );
    assert!(
        !changed(&|proof| if let CoverageProof::Main {
            replaces_until_ms, ..
        } = proof
        {
            *replaces_until_ms = Some(ms(50));
        })
        .is_empty()
    );
    assert!(
        !changed(&|proof| if let CoverageProof::Main { cutoff, .. } = proof {
            *cutoff = false;
        })
        .is_empty()
    );
    // An open range closed at the cutoff replaces no bound.
    assert!(
        changed(&|proof| if let CoverageProof::Main {
            replaces_until_ms, ..
        } = proof
        {
            *replaces_until_ms = None;
        })
        .is_empty()
    );
}

/// The records of a Run file that hold `events`.
fn run_file(events: &[EventEnvelope]) -> String {
    events
        .iter()
        .map(|event| format!("{}\n", serde_json::to_string(event).unwrap()))
        .collect()
}

#[test]
fn a_log_tells_nothing_once_it_lost_a_call_the_run_saw() {
    let root = temp("coverage-cutoff-log");
    let home = root.join(PROJECT_DIR);
    let calls = home.join(SESSION).join("subagents").join("model-calls");
    std::fs::create_dir_all(&calls).unwrap();
    let own = home.join(format!("{SESSION}.jsonl"));
    let file = calls.join("calls.jsonl.record");
    let text = log(&main_session());
    let open = TranscriptFilter::default();
    let later = TranscriptFilter {
        until_ms: Some(ms(100)),
        ..open
    };
    let cutoff = TranscriptFilter {
        finalize: true,
        cutoff: Some(Cutoff::default()),
        ..later
    };
    // Each import into the Run, which reads its proofs first: the calls it
    // states, and whether it read a range closed at the cutoff.
    let mut held = Vec::new();
    let mut import = |filter: &TranscriptFilter| {
        let before = Held::read(&run_file(&held));
        let parsed =
            parse_claude_code_into(&run(1), "prod", None, filter, &text, Some(&own), &before)
                .unwrap();
        held.extend(parsed.coverage.clone());
        match proof(&parsed.coverage[0]) {
            CoverageProof::Main {
                compaction_calls,
                after_cutoff,
                ..
            } => (compaction_calls.clone(), *after_cutoff),
            _ => panic!("expected a main proof"),
        }
    };
    let one = [sent("s1", "R", 1), came("c1", "s1", Some("req_1"), 2)];
    let both = [&one[..], &[sent("s2", "R", 150)]].concat();
    std::fs::write(&file, log(&both)).unwrap();
    assert_eq!(import(&open), (Some(vec![cal("s1"), cal("s2")]), false));
    // Moved away, or replaced by one without s2, it tells nothing, at the
    // cutoff and in any later import of the range.
    std::fs::write(&file, log(&one)).unwrap();
    assert_eq!(import(&later), (None, false));
    std::fs::remove_file(&file).unwrap();
    assert_eq!(import(&cutoff), (None, false));
    assert_eq!(import(&later), (None, true));
    std::fs::write(&file, log(&one)).unwrap();
    assert_eq!(import(&later), (None, true));
    // Back with both, the one past the cutoff too, it tells the calls of
    // the range; an import of another range reads none that was closed.
    std::fs::write(&file, log(&both)).unwrap();
    assert_eq!(import(&later), (Some(vec![cal("s1")]), true));
    assert_eq!(import(&open), (Some(vec![cal("s1"), cal("s2")]), false));
}

#[test]
fn a_missing_log_does_not_settle_what_the_cutoff_could_not_tell() {
    let root = temp("coverage-damaged-log");
    let home = root.join(PROJECT_DIR);
    let calls = home.join(SESSION).join("subagents").join("model-calls");
    std::fs::create_dir_all(&calls).unwrap();
    let own = home.join(format!("{SESSION}.jsonl"));
    let file = calls.join("calls.jsonl.record");
    let text = log(&main_session());
    let later = TranscriptFilter {
        until_ms: Some(ms(100)),
        ..TranscriptFilter::default()
    };
    let cutoff = TranscriptFilter {
        finalize: true,
        cutoff: Some(Cutoff::default()),
        ..later
    };
    let read = |filter: &TranscriptFilter, held: &Held| {
        let parsed =
            parse_claude_code_into(&run(1), "prod", None, filter, &text, Some(&own), held).unwrap();
        let calls = match proof(&parsed.coverage[0]) {
            CoverageProof::Main {
                compaction_calls, ..
            } => compaction_calls.clone(),
            _ => panic!("expected a main proof"),
        };
        (calls, Held::read(&run_file(&parsed.coverage)))
    };
    // No log at the cutoff, and none later: no call.
    let (calls, held) = read(&cutoff, &Held::default());
    assert_eq!(calls, Some(Vec::new()));
    assert_eq!(read(&later, &held).0, Some(Vec::new()));
    // A damaged log at the cutoff: that it is gone later shows nothing,
    // while a log that can be read shows its calls.
    std::fs::write(&file, "{}\n").unwrap();
    let (calls, held) = read(&cutoff, &Held::default());
    assert_eq!(calls, None);
    std::fs::remove_file(&file).unwrap();
    assert_eq!(read(&later, &held).0, None);
    std::fs::write(
        &file,
        log(&[sent("s1", "R", 1), came("c1", "s1", Some("req_1"), 2)]),
    )
    .unwrap();
    assert_eq!(read(&later, &held).0, Some(vec![cal("s1")]));
}

#[test]
fn only_the_harness_projects_directory_holds_a_session_where_it_wrote_it() {
    let root = temp("coverage-native-dir");
    let projects = root.join(".claude").join("projects");
    let native = projects.join(PROJECT_DIR);
    let backup = root.join("backup").join(PROJECT_DIR);
    let deeper = native.join(SESSION).join("subagents");
    for dir in [&native, &backup, &deeper] {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join(format!("{SESSION}.jsonl")), "").unwrap();
    }
    let file = format!("{SESSION}.jsonl");
    let roots = [projects];
    assert_eq!(
        native_transcript_in(&native.join(&file), &roots),
        Some(std::fs::canonicalize(native.join(&file)).unwrap())
    );
    // A backup in a directory of the same name, a file below the session's
    // own directory, or a file that is not there, is in none.
    assert_eq!(native_transcript_in(&backup.join(&file), &roots), None);
    assert_eq!(native_transcript_in(&deeper.join(&file), &roots), None);
    assert_eq!(
        native_transcript_in(&native.join("missing.jsonl"), &roots),
        None
    );
}

#[test]
fn a_final_reply_names_the_subagents_tool_calls() {
    // M1 calls a tool, and the harness's handback, which the launch does
    // not count. M2 follows it, but hands nothing back.
    let mut m1 = subagent_reply("agent-x", "M1", 2);
    m1["message"]["content"] = json!([
        {"type": "tool_use", "id": "t1", "name": "Read", "input": {}},
        {"type": "tool_use", "id": "t2", "name": "SubagentHandback", "input": {}},
    ]);
    let records = chained(vec![
        subagent("agent-x", "s1", 1),
        m1,
        subagent("agent-x", "s2", 3),
        subagent_reply("agent-x", "M2", 4),
    ]);
    let done = parse_with(&run(1), &records, None, None, true);
    let CoverageProof::Subagent { final_replies, .. } = proof(&done.coverage[0]) else {
        panic!("expected a subagent proof")
    };
    assert_eq!(final_replies, &vec![fin_after("agent-x", 1)]);
    // A launch that does not report its tool calls names no end.
    let mut records = main_session();
    records[3]["toolUseResult"]
        .as_object_mut()
        .unwrap()
        .remove("totalToolUseCount");
    let parsed = parse(&run(1), &records, None, None);
    let CoverageProof::Main {
        launches,
        finished_launches,
        ..
    } = proof(&parsed.coverage[0])
    else {
        panic!("expected a main proof")
    };
    assert_eq!(launches, &vec![gen_of("agent-x", 1)]);
    assert!(finished_launches.is_empty());
}

#[test]
fn each_handback_ends_a_launch_of_its_own() {
    // Launched, it calls a tool and hands back; resumed, it calls another
    // and hands back again: two ends, each with the tool calls up to it.
    let mut first = handback("agent-x", "M1", 2);
    first["message"]["content"].as_array_mut().unwrap().insert(
        0,
        json!({"type": "tool_use", "id": "t1", "name": "Read", "input": {}}),
    );
    let mut tool = subagent_reply("agent-x", "M2", 4);
    tool["message"]["content"] =
        json!([{"type": "tool_use", "id": "t2", "name": "Bash", "input": {}}]);
    let records = chained(vec![
        subagent("agent-x", "s1", 1),
        first,
        subagent("agent-x", "s2", 3),
        tool,
        handback("agent-x", "M3", 5),
    ]);
    let done = parse_with(&run(1), &records, None, None, true);
    let event = &done.coverage[0];
    assert_eq!(record_violations(event), vec![]);
    let CoverageProof::Subagent {
        final_replies,
        broken_links,
        ..
    } = proof(event)
    else {
        panic!("expected a subagent proof")
    };
    let mut both = vec![
        fin_of("agent-x", 1, [7, 0, 0, 5], 1),
        fin_of("agent-x", 2, [7, 0, 0, 5], 2),
    ];
    both.sort();
    assert_eq!((final_replies, *broken_links), (&both, 0));
    // A selection of the second launch alone still numbers it second.
    let second = parse_with(&run(1), &records, Some(3), None, true);
    let CoverageProof::Subagent { final_replies, .. } = proof(&second.coverage[0]) else {
        panic!("expected a subagent proof")
    };
    assert_eq!(final_replies, &vec![fin_of("agent-x", 2, [7, 0, 0, 5], 2)]);
}

#[test]
fn a_subagent_file_counts_links_to_records_it_misses() {
    let records = chained(vec![
        subagent("agent-x", "s1", 1),
        subagent_reply("agent-x", "M1", 2),
        subagent("agent-x", "s2", 3),
        handback("agent-x", "M2", 4),
    ]);
    let links = |records: &[Value]| {
        let done = parse_with(&run(1), records, None, None, true);
        match proof(&done.coverage[0]) {
            CoverageProof::Subagent { broken_links, .. } => *broken_links,
            _ => panic!("expected a subagent proof"),
        }
    };
    assert_eq!(links(&records), 0);
    // A copy without the start of the chain: the rest names what it misses.
    assert_eq!(links(&records[2..]), 1);
    // A copy without its middle.
    let gap = [records[0].clone(), records[3].clone()];
    assert_eq!(links(&gap), 1);
}

#[test]
fn an_agent_call_without_a_result_is_an_open_launch() {
    // A launches a subagent that is still running: other records follow
    // the call, but no result yet.
    let records = vec![
        prompt("R", None, 1),
        api("A-req", None, 2, "2.1.353"),
        reply("A", "A-req", 3, Some("T")),
        progress(4),
    ];
    let parsed = parse(&run(1), &records, None, None);
    let event = &parsed.coverage[0];
    assert_eq!(record_violations(event), vec![]);
    let CoverageProof::Main {
        requests,
        launches,
        open_launches,
        ..
    } = proof(event)
    else {
        panic!("expected a main proof")
    };
    assert_eq!((requests.len(), launches.len(), *open_launches), (1, 0, 1));
    // A call of another tool is no launch; a selection without the call
    // does not count it.
    let mut other = records.clone();
    other[2]["message"]["content"][0]["name"] = json!("Read");
    let late = parse(&run(1), &records, Some(4), None);
    for parsed in [parse(&run(1), &other, None, None), late] {
        let CoverageProof::Main { open_launches, .. } = proof(&parsed.coverage[0]) else {
            panic!("expected a main proof")
        };
        assert_eq!(*open_launches, 0);
    }
}

#[test]
fn a_launch_in_the_background_names_no_final_reply() {
    let mut records = main_session();
    records[3] = launched_async("T", "agent-x", 4);
    let parsed = parse(&run(1), &records, None, None);
    let CoverageProof::Main {
        launched_agents,
        launches,
        finished_launches,
        open_launches,
        ..
    } = proof(&parsed.coverage[0])
    else {
        panic!("expected a main proof")
    };
    assert_eq!(launched_agents, &vec![agt("agent-x")]);
    assert_eq!(launches, &vec![gen_of("agent-x", 1)]);
    assert!(finished_launches.is_empty());
    assert_eq!(*open_launches, 0);
}

/// The result of a launch of `agent` that finished with `usage`, or that
/// runs in the background without one.
fn launch_with(tool: &str, agent: &str, seconds: u32, usage: Option<[u64; 4]>) -> Value {
    let mut record = launched(tool, agent, seconds);
    record["toolUseResult"] = match usage {
        Some([input, write, read, output]) => json!({
            "agentId": agent, "status": "completed", "totalToolUseCount": 0,
            "usage": {"input_tokens": input, "cache_creation_input_tokens": write,
                      "cache_read_input_tokens": read, "output_tokens": output},
        }),
        None => json!({"agentId": agent, "status": "async_launched"}),
    };
    record
}

/// Request A launches subagent X, request B resumes it; `first` and
/// `second` are what the two launches report.
fn resumed(first: Option<[u64; 4]>, second: Option<[u64; 4]>) -> Vec<Value> {
    vec![
        prompt("R", None, 1),
        api("A-req", None, 2, "2.1.353"),
        reply("A", "A-req", 3, Some("T1")),
        launch_with("T1", "agent-x", 4, first),
        api("B-req", None, 5, "2.1.353"),
        reply("B", "B-req", 6, Some("T2")),
        launch_with("T2", "agent-x", 7, second),
        progress(8),
    ]
}

#[test]
fn each_launch_of_a_resumed_subagent_is_numbered() {
    // Both launches finished: two launches of one subagent, each with the
    // end it reports.
    let parsed = parse(
        &run(1),
        &resumed(Some([1, 0, 0, 1]), Some([7, 0, 0, 5])),
        None,
        None,
    );
    let event = &parsed.coverage[0];
    assert_eq!(record_violations(event), vec![]);
    let CoverageProof::Main {
        launched_agents,
        launches,
        finished_launches,
        ..
    } = proof(event)
    else {
        panic!("expected a main proof")
    };
    let mut ends = vec![
        fin_of("agent-x", 1, [1, 0, 0, 1], 0),
        fin_of("agent-x", 2, [7, 0, 0, 5], 0),
    ];
    ends.sort();
    let mut both = vec![gen_of("agent-x", 1), gen_of("agent-x", 2)];
    both.sort();
    assert_eq!(launched_agents, &vec![agt("agent-x")]);
    assert_eq!((launches, finished_launches), (&both, &ends));
    // Resumed in the background after it finished: the second launch has
    // no end yet, and the first keeps its own.
    let parsed = parse(&run(1), &resumed(Some([7, 0, 0, 5]), None), None, None);
    let CoverageProof::Main {
        launches,
        finished_launches,
        ..
    } = proof(&parsed.coverage[0])
    else {
        panic!("expected a main proof")
    };
    assert_eq!(launches, &both);
    assert_eq!(finished_launches, &vec![fin("agent-x")]);
    // A range of the second launch alone still numbers it second.
    let parsed = parse(
        &run(1),
        &resumed(Some([1, 0, 0, 1]), Some([7, 0, 0, 5])),
        Some(5),
        None,
    );
    let CoverageProof::Main {
        launches,
        finished_launches,
        ..
    } = proof(&parsed.coverage[0])
    else {
        panic!("expected a main proof")
    };
    assert_eq!(launches, &vec![gen_of("agent-x", 2)]);
    assert_eq!(
        finished_launches,
        &vec![fin_of("agent-x", 2, [7, 0, 0, 5], 0)]
    );
    // The same result carried over twice is one launch.
    let mut records = resumed(Some([1, 0, 0, 1]), Some([7, 0, 0, 5]));
    let copy = records[3].clone();
    records.insert(4, copy);
    let parsed = parse(&run(1), &records, None, None);
    let CoverageProof::Main { launches, .. } = proof(&parsed.coverage[0]) else {
        panic!("expected a main proof")
    };
    assert_eq!(launches, &both);
}

#[test]
fn a_subagent_file_proves_its_final_reply_only_when_published() {
    // M1 states the same usage as M2, but only M2 hands the result back.
    let records = chained(vec![
        subagent("agent-x", "s1", 1),
        subagent_reply("agent-x", "M1", 2),
        subagent("agent-x", "s2", 3),
        handback("agent-x", "M2", 4),
    ]);
    // Finalized: both replies are published, and the handback names the
    // end that the launch reports.
    let done = parse_with(&run(1), &records, None, None, true);
    assert_eq!(
        proof(&done.coverage[0]),
        &CoverageProof::Subagent {
            since_ms: None,
            until_ms: None,
            finalize: true,
            cutoff: false,
            replaces_until_ms: None,
            after_cutoff: false,
            agent: agt("agent-x"),
            requests: reqs(&done),
            pending_requests: 0,
            final_replies: vec![fin("agent-x")],
            broken_links: 0,
            continues_after_selection: false,
        }
    );
    assert_eq!(record_violations(&done.coverage[0]), vec![]);
    assert_eq!(reqs(&done).len(), 2);
    // Still growing: the last reply is pending, so the file proves no end.
    let growing = parse(&run(1), &records, None, None);
    assert_eq!(
        proof(&growing.coverage[0]),
        &CoverageProof::Subagent {
            since_ms: None,
            until_ms: None,
            finalize: false,
            cutoff: false,
            replaces_until_ms: None,
            after_cutoff: false,
            agent: agt("agent-x"),
            requests: reqs(&growing),
            pending_requests: 1,
            final_replies: vec![],
            broken_links: 0,
            continues_after_selection: false,
        }
    );
    // A selection that leaves out the handback proves no end, though M1
    // states the same usage, but that the subagent went on writing after
    // the selection.
    let early = parse_with(&run(1), &records, None, Some(3), true);
    let CoverageProof::Subagent {
        final_replies,
        requests,
        continues_after_selection,
        ..
    } = proof(&early.coverage[0])
    else {
        panic!("expected a subagent proof")
    };
    assert_eq!(
        (
            final_replies.len(),
            requests.len(),
            *continues_after_selection
        ),
        (0, 1, true)
    );
    assert_eq!(record_violations(&early.coverage[0]), vec![]);
    // A bound after its last record: nothing follows the selection.
    let all = parse_with(&run(1), &records, None, Some(100), true);
    let CoverageProof::Subagent {
        continues_after_selection,
        ..
    } = proof(&all.coverage[0])
    else {
        panic!("expected a subagent proof")
    };
    assert!(!continues_after_selection);
    // Only user records: nothing published, nothing proven.
    let empty = parse_with(&run(1), &records[..1], None, None, true);
    let CoverageProof::Subagent {
        final_replies,
        requests,
        ..
    } = proof(&empty.coverage[0])
    else {
        panic!("expected a subagent proof")
    };
    assert_eq!((final_replies.len(), requests.len()), (0, 0));
    // Only a prompt after the bound: the subagent made no request past it,
    // so the file does not continue the selection.
    let mut truncated = records[..2].to_vec();
    truncated.push(subagent("agent-x", "s2", 5));
    let cut = parse_with(&run(1), &truncated, None, Some(3), true);
    let CoverageProof::Subagent {
        continues_after_selection,
        ..
    } = proof(&cut.coverage[0])
    else {
        panic!("expected a subagent proof")
    };
    assert!(!continues_after_selection);
}

#[test]
fn a_compaction_log_proves_every_call_it_published() {
    let records = vec![
        sent("s1", "R", 1),
        came("c1", "s1", None, 2),
        sent("s2", "R", 3),
        came("c2", "s2", Some("req_1"), 4),
        sent("s3", "R", 5),
        came("c3", "s3", Some("req_2"), 6),
        sent("s4", "K", 7),
    ];
    let parsed = parse(&run(1), &records, None, None);
    // The same segment twice, once per answered call; the unanswered call
    // is published without a segment, and the lone sent is pending.
    assert_eq!(
        proof(&parsed.coverage[0]),
        &CoverageProof::Compaction {
            since_ms: None,
            until_ms: None,
            finalize: false,
            cutoff: false,
            replaces_until_ms: None,
            after_cutoff: false,
            requests: reqs(&parsed),
            pending_requests: 1,
            compaction_segments: vec![seg("R"), seg("R")],
            calls: {
                let mut calls = vec![cal("s1"), cal("s2"), cal("s3")];
                calls.sort();
                calls
            },
        }
    );
    assert_eq!(record_violations(&parsed.coverage[0]), vec![]);
    assert_eq!(reqs(&parsed).len(), 3);
    // A range takes a call by its `sent` time.
    let late = parse(&run(1), &records, Some(5), Some(6));
    assert_eq!(
        proof(&late.coverage[0]),
        &CoverageProof::Compaction {
            since_ms: Some(ms(5)),
            until_ms: Some(ms(6)),
            finalize: false,
            cutoff: false,
            replaces_until_ms: None,
            after_cutoff: false,
            requests: reqs(&late),
            pending_requests: 0,
            compaction_segments: vec![seg("R")],
            calls: vec![cal("s3")],
        }
    );
}

#[test]
fn a_main_chain_entry_may_name_a_null_agent() {
    let mut record = sent("s1", "R", 1);
    record["attachment"]["sent"]["from"]["runs"][0]["agentId"] = Value::Null;
    let parsed = parse(
        &run(1),
        &[record, came("c1", "s1", Some("req_1"), 2)],
        None,
        None,
    );
    let CoverageProof::Compaction {
        compaction_segments,
        ..
    } = proof(&parsed.coverage[0])
    else {
        panic!("expected a compaction proof")
    };
    assert_eq!(compaction_segments, &vec![seg("R")]);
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
        pending_requests, ..
    } = proof
    else {
        unreachable!()
    };
    *pending_requests = 7;
    let codes: Vec<_> = record_violations(&event).iter().map(|v| v.code).collect();
    assert_eq!(codes, vec!["transcript_coverage_shape"]);
}

#[test]
fn each_kind_of_proof_takes_only_its_own_fields() {
    let main = parse(&run(1), &main_session(), None, None)
        .coverage
        .remove(0);
    let raw = serde_json::to_value(&main).unwrap();
    assert_eq!(check_raw_public_event_json(&raw), Ok(()));
    // A field of another kind, harmless as it is, is refused before the
    // record is read.
    let mut extra = raw.clone();
    extra["final_replies"] = json!([]);
    assert!(check_raw_public_event_json(&extra).is_err());
    let mut extra = raw.clone();
    extra["compaction_segments"] = json!([]);
    assert!(check_raw_public_event_json(&extra).is_err());
    // So is a kind that does not exist.
    let mut unknown = raw;
    unknown["file"] = json!("other");
    assert!(check_raw_public_event_json(&unknown).is_err());
    let sub = parse_with(&run(1), &[subagent("agent-x", "s1", 1)], None, None, true)
        .coverage
        .remove(0);
    let mut raw = serde_json::to_value(&sub).unwrap();
    assert_eq!(check_raw_public_event_json(&raw), Ok(()));
    raw["engines"] = json!([]);
    assert!(check_raw_public_event_json(&raw).is_err());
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

// The report rule: a Run with transcript requests drops
// `transcript_unrecorded_calls` only when its proofs pass every check.

/// The `run_ended` record of `run`, ended as complete.
fn ended(run_id: &str) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: RecordKey::ArtCli {
            run: run_id.to_owned(),
            event: ArtCliEvent::RunEnded,
        }
        .encode(),
        native_event_id: None,
        run_id: run_id.to_owned(),
        recorded_at_ms: Some(ms(100)),
        payload: EventPayload::RunEnded {
            status: RunStatus::Succeeded,
            ended_at_ms: ms(100),
            run_wall_time_ms: 1000,
            known_wait_time_ms: None,
            tool_gaps: Vec::new(),
            removed: Default::default(),
            provenance: Provenance {
                source: "art_cli".to_owned(),
                producer_instance_id: run_id.to_owned(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: MetricScope::RunSelf,
                completeness: Completeness::Complete,
                gap_reason: None,
                adapter_version: "test".to_owned(),
            },
        },
    }
}

/// A store with Runs 1 and 2 started, linked to work items 1 and 2 and
/// ended as complete, and what an import of a main transcript finds of the
/// session's compaction log where the harness writes it: `None` when it
/// cannot tell, as for a copy. Every record it ingests is kept, so the
/// store can be rebuilt from them.
struct Store {
    db: TelemetryDb,
    log: Option<Vec<Value>>,
    events: Vec<EventEnvelope>,
}

impl std::ops::Deref for Store {
    type Target = TelemetryDb;
    fn deref(&self) -> &TelemetryDb {
        &self.db
    }
}

/// A store whose session has the compaction log of the clean session.
fn store() -> Store {
    store_with(Some(compaction_log("R")))
}

fn store_with(log: Option<Vec<Value>>) -> Store {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    for n in [1, 2] {
        let id = run(n);
        db.ingest_events(&[started(&id), linked(&id, &task(u32::from(n))), ended(&id)])
            .unwrap();
    }
    Store {
        db,
        log,
        events: Vec::new(),
    }
}

impl Store {
    fn ingest(&mut self, events: Vec<EventEnvelope>) {
        self.db.ingest_events(&events).unwrap();
        self.events.extend(events);
    }

    /// The same records ingested at once into a new store.
    fn rebuilt(&self) -> Store {
        let mut fresh = store_with(self.log.clone());
        fresh.ingest(self.events.clone());
        fresh
    }
}

/// A selection: the bounds of an import, in `at` seconds.
type Bounds = (Option<u32>, Option<u32>);
const WHOLE: Bounds = (None, None);

/// Import `records` into Run `n` as `art ingest claude-code` does, the
/// records with their proofs, finalized.
fn import(db: &mut Store, n: u8, records: &[Value], (since, until): Bounds) {
    import_with(db, n, records, (since, until), true);
}

fn import_with(db: &mut Store, n: u8, records: &[Value], bounds: Bounds, finalize: bool) {
    let filter = TranscriptFilter {
        since_ms: bounds.0.map(ms),
        until_ms: bounds.1.map(ms),
        finalize,
        cutoff: None,
    };
    import_filtered(db, n, records, &filter);
}

/// Import `records` into Run 1 as `art run finalize` does at the cutoff,
/// the upper bound of `bounds`, closing the range imported before with the
/// upper bound `replaces`.
fn close(db: &mut Store, records: &[Value], (since, until): Bounds, replaces: Option<u32>) {
    let filter = TranscriptFilter {
        since_ms: since.map(ms),
        until_ms: until.map(ms),
        finalize: true,
        cutoff: Some(Cutoff {
            replaces_until_ms: replaces.map(ms),
        }),
    };
    import_filtered(db, 1, records, &filter);
}

/// The clean session, its subagent's file and its compaction log, closed
/// at the cutoff as their ranges imported without an upper bound.
fn finalize_all(db: &mut Store, bounds: Bounds) {
    for records in [clean_session(), subagent_file(), compaction_log("R")] {
        close(db, &records, bounds, None);
    }
}

fn import_filtered(db: &mut Store, n: u8, records: &[Value], filter: &TranscriptFilter) {
    let lines: Vec<(usize, Value)> = records.iter().cloned().enumerate().collect();
    let log = db.log.clone();
    let found = |_: &str| match &log {
        Some(records) => CompactionLog::Read(records.clone()),
        None => CompactionLog::Unknown,
    };
    // Read what the Run's proofs state first, as an import does.
    let own: Vec<EventEnvelope> = db
        .events
        .iter()
        .filter(|event| event.run_id == run(n))
        .cloned()
        .collect();
    let held = Held::read(&run_file(&own));
    let parsed = parse_with_logs(&run(n), "prod", None, filter, &lines, &found, &held).unwrap();
    let mut events = parsed.events;
    events.extend(parsed.coverage);
    db.ingest(events);
}

/// Import only the records, as releases before the proof did.
fn import_old(db: &mut Store, n: u8, records: &[Value]) {
    let parsed = parse_with(&run(n), records, None, None, true);
    db.ingest(parsed.events);
}

/// `None` when Run `n` is complete, else the transcript checks it misses.
fn verdict(db: &TelemetryDb, n: u8) -> Option<Vec<String>> {
    let doctor = db.doctor_report().unwrap();
    doctor
        .completeness_gaps
        .iter()
        .chain(&doctor.lower_bound_runs)
        .find(|gap| gap.run_id == run(n))
        .map(|gap| gap.coverage_checks.clone())
}

fn checks(names: &[&str]) -> Option<Vec<String>> {
    Some(names.iter().map(|name| (*name).to_owned()).collect())
}

/// Request A launches subagent X, which finishes; C follows, boundary K
/// closes the segment that prompt R starts, and D comes after it. Nothing
/// is left unanswered.
fn clean_session() -> Vec<Value> {
    vec![
        prompt("R", None, 1),
        api("A-req", None, 2, "2.1.353"),
        reply("A", "A-req", 3, Some("T")),
        launched("T", "agent-x", 4),
        api("C-req", None, 6, "2.1.353"),
        reply("C", "C-req", 7, None),
        progress(8),
        boundary("K", 9, "2.1.353"),
        api("D-req", None, 10, "2.1.353"),
        reply("D", "D-req", 11, None),
        progress(12),
    ]
}

/// A request of subagent X, sent at `seconds`.
fn subagent_request(id: &str, seconds: u32) -> Value {
    let mut request = api(id, None, seconds, "2.1.353");
    request["isSidechain"] = json!(true);
    request["agentId"] = json!("agent-x");
    request["querySource"] = json!("agent:builtin:general-purpose");
    request
}

/// Subagent X's file: a prompt, the request and the reply that hands its
/// result back, whose usage its launch reports.
fn subagent_file() -> Vec<Value> {
    chained(vec![
        subagent("agent-x", "s1", 3),
        subagent_request("X1-req", 3),
        handback("agent-x", "X1", 4),
        handed_back("agent-x", "X1", 4),
    ])
}

/// A reply with the four usage counts `usage`.
fn with_usage(mut record: Value, [input, write, read, output]: [u64; 4]) -> Value {
    record["message"]["usage"] = json!({
        "input_tokens": input, "cache_creation_input_tokens": write,
        "cache_read_input_tokens": read, "output_tokens": output,
    });
    record
}

/// The compaction call for the segment rooted at `root`, sent at 8.
fn compaction_log(root: &str) -> Vec<Value> {
    vec![sent("s1", root, 8), came("c1", "s1", Some("req_1"), 9)]
}

/// Every file of the clean session, imported into Run 1 with `bounds`.
fn import_all(db: &mut Store, bounds: Bounds) {
    import(db, 1, &clean_session(), bounds);
    import(db, 1, &subagent_file(), bounds);
    import(db, 1, &compaction_log("R"), bounds);
}

#[test]
fn a_run_whose_proofs_pass_every_check_is_complete() {
    let mut db = store();
    import_all(&mut db, WHOLE);
    assert_eq!(verdict(&db, 1), None);
    let summary = db.task_summary(&task(1)).unwrap();
    assert!(summary.request_count_known);
    // A, C, D, the subagent's reply and the compaction call.
    assert_eq!(summary.single_model_requests, 5);
    assert!(
        !summary
            .coverage_warnings
            .iter()
            .any(|w| w.contains("transcript_unrecorded_calls")),
        "{:?}",
        summary.coverage_warnings
    );
    // Importing again, or a later import that adds nothing, changes nothing.
    import_all(&mut db, WHOLE);
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn a_run_without_proofs_keeps_its_lower_bound() {
    // Runs imported before proofs existed, or whose import wrote none.
    let mut db = store();
    import_old(&mut db, 1, &clean_session());
    import_old(&mut db, 1, &subagent_file());
    import_old(&mut db, 1, &compaction_log("R"));
    assert_eq!(
        verdict(&db, 1),
        checks(&["coverage_proof_missing", "requests_unproven"])
    );
    let doctor = db.doctor_report().unwrap();
    assert!(doctor.completeness_gaps.is_empty());
    assert_eq!(
        doctor.lower_bound_runs[0].gap_reason.as_deref(),
        Some("transcript_unrecorded_calls")
    );
}

#[test]
fn records_imported_without_a_proof_are_unproven() {
    // The subagent's reply came from an import that wrote no proof.
    let mut db = store();
    import(&mut db, 1, &clean_session(), WHOLE);
    import(&mut db, 1, &compaction_log("R"), WHOLE);
    import_old(&mut db, 1, &subagent_file());
    assert_eq!(
        verdict(&db, 1),
        checks(&["requests_unproven", "subagent_unproven"])
    );
}

#[test]
fn overlapping_selections_cover_each_request_once() {
    // The whole session and a part of it, imported into one Run: every
    // request is listed, the part's twice, which proves nothing more.
    let mut db = store();
    import_all(&mut db, WHOLE);
    import_all(&mut db, (Some(5), None));
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn an_overlap_does_not_cover_a_request_without_a_proof() {
    // A came from an import without a proof; C, then C and D, from imports
    // with one. The proofs list three requests, as many as the Run holds,
    // but not A.
    let session = clean_session();
    let only_c = (Some(5), Some(7));
    let from_c = (Some(5), None);
    let mut db = store();
    import_old(&mut db, 1, &session[..4]);
    for bounds in [only_c, from_c] {
        import(&mut db, 1, &session, bounds);
        import(&mut db, 1, &compaction_log("R"), bounds);
    }
    assert_eq!(verdict(&db, 1), checks(&["requests_unproven"]));
    // Without A, the same imports cover the Run.
    let mut db = store();
    for bounds in [only_c, from_c] {
        import(&mut db, 1, &session, bounds);
        import(&mut db, 1, &compaction_log("R"), bounds);
    }
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn a_session_selected_but_still_in_flight_keeps_the_lower_bound() {
    // F of this session is answered and followed; P of another session in
    // the same file, selected too, still waits for what follows its reply.
    let other = |mut record: Value| {
        record["sessionId"] = json!("00000000-0000-4000-8000-0000000000bb");
        record
    };
    let records = vec![
        prompt("F", None, 1),
        api("F-req", None, 2, "2.1.353"),
        reply("F1", "F-req", 3, None),
        other(prompt("P", None, 11)),
        other(api("P-req", None, 12, "2.1.353")),
        other(reply("P1", "P-req", 13, None)),
    ];
    let mut db = store_with(Some(vec![]));
    import_with(&mut db, 1, &records, WHOLE, false);
    assert_eq!(verdict(&db, 1), checks(&["selection_pending"]));
    // A selection that leaves P out holds nothing of the other session.
    let mut db = store_with(Some(vec![]));
    import_with(&mut db, 1, &records, (None, Some(10)), false);
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn every_main_proof_with_requests_needs_a_verified_engine() {
    // C and D name no version: the second selection's engine is unknown,
    // which the first one's verified engine does not make up for.
    let mut session = clean_session();
    for index in [5, 9] {
        session[index].as_object_mut().unwrap().remove("version");
    }
    let mut db = store();
    for bounds in [(None, Some(5)), (Some(6), None)] {
        import(&mut db, 1, &session, bounds);
        import(&mut db, 1, &subagent_file(), bounds);
        import(&mut db, 1, &compaction_log("R"), bounds);
    }
    assert_eq!(verdict(&db, 1), checks(&["engine_unverified"]));
    // An empty selection names no engine and needs none.
    let mut db = store();
    let empty = (Some(100), None);
    for bounds in [WHOLE, empty] {
        import(&mut db, 1, &clean_session(), bounds);
        import(&mut db, 1, &subagent_file(), bounds);
        import(&mut db, 1, &compaction_log("R"), bounds);
    }
    assert_eq!(verdict(&db, 1), None);
}

/// A session that never compacted: prompt R and request A.
fn uncompacted() -> Vec<Value> {
    vec![
        prompt("R", None, 1),
        api("A-req", None, 2, "2.1.353"),
        reply("A", "A-req", 3, None),
        progress(4),
    ]
}

#[test]
fn a_transcript_read_elsewhere_cannot_show_that_its_session_never_compacted() {
    // Read from a copy, the import cannot tell whether the session has a
    // compaction log, even though this one never compacted.
    let mut copy = store_with(None);
    import(&mut copy, 1, &uncompacted(), WHOLE);
    assert_eq!(verdict(&copy, 1), checks(&["compaction_unproven"]));
    // Read where the harness writes the session, it shows no log. Whichever
    // of the two imports of the selection comes first, the one that could
    // tell decides.
    let mut home = store_with(Some(vec![]));
    import(&mut home, 1, &uncompacted(), WHOLE);
    assert_eq!(verdict(&home, 1), None);
    let mut both = store_with(Some(vec![]));
    both.ingest(copy.events.clone());
    import(&mut both, 1, &uncompacted(), WHOLE);
    assert_eq!(verdict(&both, 1), None);
    let mut both = store_with(None);
    both.ingest(home.events.clone());
    import(&mut both, 1, &uncompacted(), WHOLE);
    assert_eq!(verdict(&both, 1), None);
}

#[test]
fn proofs_of_one_selection_keep_what_any_of_them_showed() {
    // The first import of the selection saw call s0 of the log; the second,
    // reading the log again, saw s1 too. Whichever proof sorts first, the
    // Run needs both calls.
    let mut db = store_with(Some(twice_compacted()[..2].to_vec()));
    import(&mut db, 1, &clean_session(), WHOLE);
    let first = db.events.clone();
    db.log = Some(twice_compacted());
    import(&mut db, 1, &clean_session(), WHOLE);
    let second = db.events[first.len()..].to_vec();
    for order in [[&first, &second], [&second, &first]] {
        let mut db = store_with(Some(twice_compacted()));
        for events in order {
            db.ingest(events.clone());
        }
        import(&mut db, 1, &subagent_file(), WHOLE);
        import(&mut db, 1, &twice_compacted()[..2], WHOLE);
        assert_eq!(verdict(&db, 1), checks(&["compaction_unproven"]));
        import(&mut db, 1, &twice_compacted(), WHOLE);
        assert_eq!(verdict(&db, 1), None);
    }
}

#[test]
fn a_reply_still_in_flight_keeps_the_lower_bound() {
    let mut db = store();
    let mut session = clean_session();
    session.pop();
    import_with(&mut db, 1, &session, WHOLE, false);
    import(&mut db, 1, &subagent_file(), WHOLE);
    import(&mut db, 1, &compaction_log("R"), WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["selection_pending"]));
    // Once the reply is followed, the same selection imported again is
    // proven whole.
    import_with(&mut db, 1, &clean_session(), WHOLE, false);
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn an_unanswered_attempt_keeps_the_lower_bound() {
    let mut db = store();
    import(&mut db, 1, &main_session(), WHOLE);
    import(&mut db, 1, &subagent_file(), WHOLE);
    import(&mut db, 1, &compaction_log("R"), WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["unanswered_attempt"]));
}

#[test]
fn a_launched_subagent_is_proven_only_up_to_its_final_reply() {
    let mut db = store();
    import(&mut db, 1, &clean_session(), WHOLE);
    import(&mut db, 1, &compaction_log("R"), WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
    // Another Run's import of the subagent file does not count.
    import(&mut db, 2, &subagent_file(), WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
    // Nor does a selection other than the main transcript's.
    let mut db = store();
    import(&mut db, 1, &clean_session(), WHOLE);
    import(&mut db, 1, &compaction_log("R"), WHOLE);
    import(&mut db, 1, &subagent_file(), (Some(100), None));
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
    // Nor a file still growing before the final reply.
    let mut db = store();
    import(&mut db, 1, &clean_session(), WHOLE);
    import(&mut db, 1, &compaction_log("R"), WHOLE);
    import_with(&mut db, 1, &subagent_file()[..2], WHOLE, false);
    assert_eq!(
        verdict(&db, 1),
        checks(&["selection_pending", "subagent_unproven"])
    );
    // Nor a reply with the usage the launch reports that hands nothing
    // back.
    let mut db = store();
    import(&mut db, 1, &clean_session(), WHOLE);
    import(&mut db, 1, &compaction_log("R"), WHOLE);
    let mut plain = subagent_file();
    plain[2] = subagent_reply("agent-x", "X1", 4);
    import(&mut db, 1, &chained(plain), WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
    // The same selection imported once the subagent handed back decides.
    import(&mut db, 1, &subagent_file(), WHOLE);
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn a_subagent_launched_in_the_background_keeps_the_lower_bound() {
    let mut db = store();
    let mut session = clean_session();
    session[3] = launched_async("T", "agent-x", 4);
    import(&mut db, 1, &session, WHOLE);
    import(&mut db, 1, &subagent_file(), WHOLE);
    import(&mut db, 1, &compaction_log("R"), WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
}

#[test]
fn a_launch_still_running_keeps_the_lower_bound() {
    // A launched X, which still runs: the file holds no result for the
    // call, so it cannot name the subagent.
    let running = vec![
        prompt("R", None, 1),
        api("A-req", None, 2, "2.1.353"),
        reply("A", "A-req", 3, Some("T")),
        progress(3),
    ];
    let mut db = store();
    import_with(&mut db, 1, &running, (None, Some(7)), false);
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
    // Once the result is written and C follows, the same selection
    // imported again, with the subagent's file, is proven whole.
    import(&mut db, 1, &clean_session(), (None, Some(7)));
    import(&mut db, 1, &subagent_file(), (None, Some(7)));
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn a_range_closed_at_a_cutoff_ends_the_open_one() {
    // Imported without bounds while D was still being answered.
    let open = |db: &mut Store| {
        import_with(db, 1, &clean_session()[..9], WHOLE, false);
        import_with(db, 1, &subagent_file(), WHOLE, false);
        import_with(db, 1, &compaction_log("R"), WHOLE, false);
    };
    // The subagent's reply that hands its result back is the last of its
    // file: only `--finalize` publishes it.
    let growing = checks(&["selection_pending", "subagent_unproven"]);
    let mut db = store();
    open(&mut db);
    assert_eq!(verdict(&db, 1), growing);
    // Imported again up to a bound with `--finalize`, as anyone may beside
    // the open range of the same Run, it ends nothing.
    let bound = (None, Some(12));
    import_all(&mut db, bound);
    assert_eq!(verdict(&db, 1), growing);
    // Closed at the cutoff by `art run finalize`, in either order.
    finalize_all(&mut db, bound);
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(verdict(&db.rebuilt(), 1), None);
    let mut db = store();
    finalize_all(&mut db, bound);
    open(&mut db);
    assert_eq!(verdict(&db, 1), None);
    // Another lower bound is another range: it ends nothing.
    let mut db = store();
    open(&mut db);
    finalize_all(&mut db, (Some(1), Some(12)));
    assert_eq!(verdict(&db, 1), growing);
    // What the open range showed still holds: a request it published that
    // no proof at the cutoff lists.
    let mut db = store();
    import_with(&mut db, 1, &clean_session(), WHOLE, false);
    import_with(&mut db, 1, &subagent_file(), WHOLE, false);
    import_with(&mut db, 1, &compaction_log("R"), WHOLE, false);
    finalize_all(&mut db, (None, Some(8)));
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn a_range_closed_at_a_cutoff_replaces_the_bounded_range_it_names() {
    // Imported up to 12 while D, which starts at 10, was still being
    // answered: the Run deferred at 8 leaves D out.
    let bounded = (None, Some(12));
    let imported = |db: &mut Store| {
        import_with(db, 1, &clean_session()[..9], bounded, false);
        import_with(db, 1, &subagent_file(), bounded, false);
        import_with(db, 1, &compaction_log("R"), bounded, false);
    };
    let cutoff = (None, Some(8));
    let mut db = store();
    imported(&mut db);
    assert_eq!(
        verdict(&db, 1),
        checks(&["selection_pending", "subagent_unproven"])
    );
    for records in [clean_session(), subagent_file(), compaction_log("R")] {
        close(&mut db, &records, cutoff, Some(12));
    }
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(verdict(&db.rebuilt(), 1), None);
    // Closing a range it does not name, the open one, replaces nothing.
    let mut db = store();
    imported(&mut db);
    finalize_all(&mut db, cutoff);
    assert_eq!(
        verdict(&db, 1),
        checks(&["selection_pending", "subagent_unproven"])
    );
}

#[test]
fn a_cutoff_replaces_each_range_it_closes_and_no_other() {
    // One file imported up to 12 and up to 14, or without an upper bound
    // and up to 12, while D, which starts at 10, was still being answered;
    // the Run deferred at 8 closes both ranges to one.
    let cutoff = (None, Some(8));
    for bounds in [[Some(12), Some(14)], [None, Some(12)]] {
        let imported = |db: &mut Store| {
            for until in bounds {
                let range = (None, until);
                import_with(db, 1, &clean_session()[..9], range, false);
                import_with(db, 1, &subagent_file(), range, false);
                import_with(db, 1, &compaction_log("R"), range, false);
            }
        };
        let closed = |db: &mut Store, replaced: &[Option<u32>]| {
            for until in replaced {
                for records in [clean_session(), subagent_file(), compaction_log("R")] {
                    close(db, &records, cutoff, *until);
                }
            }
        };
        let pending = checks(&["selection_pending", "subagent_unproven"]);
        // `finalize` names each of them.
        let mut db = store();
        imported(&mut db);
        assert_eq!(verdict(&db, 1), pending, "{bounds:?}");
        closed(&mut db, &bounds);
        assert_eq!(verdict(&db, 1), None, "{bounds:?}");
        assert_eq!(verdict(&db.rebuilt(), 1), None, "{bounds:?}");
        // Naming one leaves the other as it was, in either order.
        for one in bounds {
            let mut db = store();
            imported(&mut db);
            closed(&mut db, &[one]);
            assert_eq!(verdict(&db, 1), pending, "{bounds:?} {one:?}");
        }
    }
    // A range of the session with another lower bound is no range the
    // cutoff closes.
    let mut db = store();
    import_all(&mut db, (None, Some(12)));
    import_with(&mut db, 1, &clean_session()[..9], (Some(9), None), false);
    for records in [clean_session(), subagent_file(), compaction_log("R")] {
        close(&mut db, &records, cutoff, Some(12));
    }
    assert_eq!(verdict(&db, 1), checks(&["selection_pending"]));
}

#[test]
fn a_call_seen_past_the_cutoff_is_no_work_of_the_run() {
    // The open range saw compaction call s1, sent at 8, in the session's
    // log, while C was still being answered; the Run deferred at 7 leaves
    // the call out, and no import read the log.
    let mut db = store();
    import_with(&mut db, 1, &clean_session()[..5], WHOLE, false);
    import_with(&mut db, 1, &subagent_file(), WHOLE, false);
    assert_eq!(
        verdict(&db, 1),
        checks(&[
            "compaction_unproven",
            "selection_pending",
            "subagent_unproven"
        ])
    );
    let cutoff = (None, Some(7));
    close(&mut db, &clean_session(), cutoff, None);
    close(&mut db, &subagent_file(), cutoff, None);
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(verdict(&db.rebuilt(), 1), None);
}

#[test]
fn an_import_after_the_cutoff_tells_the_calls_the_cutoff_could_not() {
    // The Run deferred at 8 saw compaction call s1, sent at 8, in the log,
    // which was gone at the cutoff. Its range had no upper bound, or
    // already the cutoff's.
    let cutoff = (None, Some(8));
    let main = &clean_session()[..8];
    let calls = compaction_log("R");
    let unproven = checks(&["compaction_unproven"]);
    for before in [None, Some(8)] {
        let deferred = |call_imported: bool| {
            let mut db = store();
            import_with(&mut db, 1, main, (None, before), false);
            import_with(&mut db, 1, &subagent_file(), (None, before), false);
            if call_imported {
                import_with(&mut db, 1, &calls, (None, before), false);
            }
            db.log = None;
            close(&mut db, main, cutoff, before);
            close(&mut db, &subagent_file(), cutoff, before);
            assert_eq!(verdict(&db, 1), unproven, "{before:?}");
            db
        };
        // What the Run read before the cutoff does not settle it, though it
        // names the call and holds it; nor does the transcript alone.
        let mut db = deferred(true);
        import_with(&mut db, 1, main, cutoff, false);
        assert_eq!(verdict(&db, 1), unproven, "{before:?}");
        // With the log back, the transcript read again names the call,
        // which the Run then has to hold, in either order.
        for log_first in [false, true] {
            let mut db = deferred(false);
            db.log = Some(calls.clone());
            let (first, second) = if log_first {
                (&calls[..], main)
            } else {
                (main, &calls[..])
            };
            import_with(&mut db, 1, first, cutoff, false);
            assert_eq!(verdict(&db, 1), unproven, "{before:?} {log_first}");
            import_with(&mut db, 1, second, cutoff, false);
            assert_eq!(verdict(&db, 1), None, "{before:?} {log_first}");
            assert_eq!(verdict(&db.rebuilt(), 1), None, "{before:?} {log_first}");
            // An import that finds no log again takes nothing back, and one
            // that reads the last reply as still open reopens nothing.
            db.log = None;
            import_with(&mut db, 1, main, cutoff, false);
            import_with(&mut db, 1, &main[..6], cutoff, false);
            assert_eq!(verdict(&db, 1), None, "{before:?} {log_first}");
        }
    }
}

#[test]
fn a_compacted_session_needs_its_log_with_each_selection() {
    let mut db = store();
    import(&mut db, 1, &clean_session(), WHOLE);
    import(&mut db, 1, &subagent_file(), WHOLE);
    assert_eq!(
        verdict(&db, 1),
        checks(&["compaction_unmatched", "compaction_unproven"])
    );
    // A call that summarized another segment does not pair.
    import(&mut db, 1, &compaction_log("elsewhere"), WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["compaction_unmatched"]));
    let mut db = store();
    import_all(&mut db, WHOLE);
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn a_call_past_two_users_settles_a_proof_that_could_not_tell_it() {
    // Releases up to 0.10.0 could not read a log with such a call, so the
    // proof of the transcript they wrote states no calls.
    let user = |uuid: &str, parent: &str| {
        let mut record = subagent("model-calls", uuid, 8);
        record["parentUuid"] = json!(parent);
        record
    };
    let log = vec![
        sent("s1", "R", 8),
        user("u1", "s1"),
        user("u2", "u1"),
        came("c1", "u2", Some("req_1"), 9),
    ];
    let missing = checks(&["compaction_unmatched", "compaction_unproven"]);
    let mut db = store_with(None);
    import(&mut db, 1, &clean_session(), WHOLE);
    import(&mut db, 1, &subagent_file(), WHOLE);
    assert_eq!(verdict(&db, 1), missing);
    // Read again, the transcript names the call, which the Run then needs.
    db.log = Some(log.clone());
    import(&mut db, 1, &clean_session(), WHOLE);
    assert_eq!(verdict(&db, 1), missing);
    import(&mut db, 1, &log, WHOLE);
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(verdict(&db.rebuilt(), 1), None);
}

#[test]
fn an_unanswered_compaction_call_pairs_with_no_boundary() {
    let log = vec![sent("s9", "R", 8), came("c9", "s9", None, 9)];
    let mut db = store_with(Some(log.clone()));
    import(&mut db, 1, &clean_session(), WHOLE);
    import(&mut db, 1, &subagent_file(), WHOLE);
    import(&mut db, 1, &log, WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["compaction_unmatched"]));
}

/// The clean session with a second, precomputed call for R sent at 2,
/// before the call at 8 that its boundary at 9 closes.
fn twice_compacted() -> Vec<Value> {
    vec![
        sent("s0", "R", 2),
        came("c0", "s0", Some("req_0"), 3),
        sent("s1", "R", 8),
        came("c1", "s1", Some("req_1"), 9),
    ]
}

#[test]
fn a_segment_summarized_twice_counts_both_calls() {
    let mut db = store_with(Some(twice_compacted()));
    import(&mut db, 1, &clean_session(), WHOLE);
    import(&mut db, 1, &subagent_file(), WHOLE);
    import(&mut db, 1, &twice_compacted(), WHOLE);
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(db.task_summary(&task(1)).unwrap().single_model_requests, 6);
}

#[test]
fn an_earlier_copy_of_the_log_does_not_prove_a_later_call() {
    // The log was imported with the selection while it held only the call
    // at 2. That call summarized R too, so boundary K pairs with it, but
    // the call at 8, which the main transcript's import saw, is missing.
    let mut db = store_with(Some(twice_compacted()));
    import(&mut db, 1, &clean_session(), WHOLE);
    import(&mut db, 1, &subagent_file(), WHOLE);
    import(&mut db, 1, &twice_compacted()[..2], WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["compaction_unproven"]));
    import(&mut db, 1, &twice_compacted(), WHOLE);
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn a_run_that_misses_the_second_call_of_a_segment_keeps_the_lower_bound() {
    // Run 1 holds the requests up to 5 and the first call; Run 2 holds the
    // rest, the boundary and the second call. Run 2 imports the log with a
    // selection that leaves the second call out: its boundary pairs with
    // the first call in Run 1, but the call its selection saw is missing.
    let mut db = store_with(Some(twice_compacted()));
    let early = (None, Some(5));
    let late = (Some(6), None);
    import(&mut db, 1, &clean_session(), early);
    import(&mut db, 1, &subagent_file(), early);
    import(&mut db, 1, &twice_compacted(), early);
    import(&mut db, 2, &clean_session(), late);
    import(&mut db, 2, &twice_compacted(), (Some(9), None));
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(verdict(&db, 2), checks(&["compaction_unproven"]));
    import(&mut db, 2, &twice_compacted(), late);
    assert_eq!(verdict(&db, 2), None);
}

#[test]
fn a_pending_proof_without_any_request_still_names_its_check() {
    let mut db = store_with(Some(vec![]));
    // An existing gap makes doctor show the Run even without requests.
    let mut end = ended(&run(3));
    let EventPayload::RunEnded { provenance, .. } = &mut end.payload else {
        unreachable!()
    };
    provenance.completeness = Completeness::Partial;
    provenance.gap_reason = Some("missing_usage".to_owned());
    db.ingest(vec![started(&run(3)), end]);
    assert_eq!(verdict(&db, 3), checks(&[]));
    let pending = [
        prompt("P", None, 1),
        api("P-req", None, 2, "2.1.353"),
        reply("P1", "P-req", 3, None),
    ];
    import_with(&mut db, 3, &pending, WHOLE, false);
    assert_eq!(db.global_summary().unwrap().total_requests, 0);
    assert_eq!(verdict(&db, 3), checks(&["selection_pending"]));
}

#[test]
fn cached_reports_follow_committed_cross_run_proofs_and_reverse_replay() {
    let dir = temp("coverage-reader");
    let path = dir.join("projection.sqlite");
    let mut writer = TelemetryDb::open(&path).unwrap();
    for n in [1, 2] {
        let id = run(n);
        writer
            .ingest_events(&[started(&id), linked(&id, &task(u32::from(n))), ended(&id)])
            .unwrap();
    }
    let reader = TelemetryDb::open(&path).unwrap();
    let reports = |db: &TelemetryDb| {
        (
            db.list_runs(None, None).unwrap(),
            db.global_summary().unwrap(),
            db.doctor_report().unwrap(),
            db.task_summary(&task(2)).unwrap(),
        )
    };
    let mut source = store();
    // Warm the empty plan before the other connection adds any transcript.
    assert_eq!(reports(&reader), reports(&source));
    let early = (None, Some(8));
    let late = (Some(9), None);
    import(&mut source, 1, &clean_session(), early);
    import(&mut source, 1, &subagent_file(), early);
    import(&mut source, 2, &clean_session(), late);
    import(&mut source, 2, &compaction_log("R"), late);
    writer.ingest_events(&source.events).unwrap();
    let before = reports(&reader);
    assert_eq!(before.1.complete_runs, 0);
    assert_eq!(verdict(&reader, 1), checks(&["compaction_unproven"]));
    assert_eq!(verdict(&reader, 2), checks(&["compaction_unmatched"]));

    // A reader, including one reopening this layout, must not see a reset
    // that has not committed or take the writer's slot to read the cache.
    let other = rusqlite::Connection::open(&path).unwrap();
    other
        .execute_batch("BEGIN IMMEDIATE; DELETE FROM transcript_coverage; DELETE FROM requests;")
        .unwrap();
    assert_eq!(reports(&reader), before);
    assert_eq!(reports(&TelemetryDb::open(&path).unwrap()), before);
    other.execute_batch("ROLLBACK").unwrap();
    assert_eq!(reports(&reader), before);
    drop(other);

    // The proof in Run 1 changes the answer for the other work item.
    let next = source.events.len();
    import(&mut source, 1, &compaction_log("R"), early);
    writer.ingest_events(&source.events[next..]).unwrap();
    let after = reports(&reader);
    assert_eq!(after.1.complete_runs, 2);
    assert_eq!(after.3.complete_runs, 1);
    assert_eq!(verdict(&reader, 2), None);
    let mut reverse = store();
    for event in source.events.into_iter().rev() {
        reverse.ingest(vec![event]);
    }
    assert_eq!(after, reports(&reverse));
    drop((writer, reader));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn a_boundary_written_after_its_call_pairs_across_runs() {
    // Run 1 holds A, its subagent, C and the call sent at 8; Run 2 holds the
    // boundary at 9 and D.
    let mut db = store();
    let early = (None, Some(8));
    let late = (Some(9), None);
    import(&mut db, 1, &clean_session(), early);
    import(&mut db, 1, &subagent_file(), early);
    import(&mut db, 2, &clean_session(), late);
    import(&mut db, 2, &compaction_log("R"), late);
    // Run 1 never imported the log: its call is unproven, and Run 2's
    // boundary has no call. That Run 2 saw the call in the log is not
    // enough, since it is the work of a Run.
    assert_eq!(verdict(&db, 1), checks(&["compaction_unproven"]));
    assert_eq!(verdict(&db, 2), checks(&["compaction_unmatched"]));
    import(&mut db, 1, &compaction_log("R"), early);
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(verdict(&db, 2), None);
}

#[test]
fn a_call_that_an_earlier_run_could_not_see_is_not_lost() {
    // The log was away when Run 1, whose range covers the call at 2, was
    // imported, so nothing in Run 1 shows the call. Run 2 saw it.
    let mut db = store_with(Some(vec![]));
    let early = (None, Some(4));
    import(&mut db, 1, &clean_session(), early);
    import(&mut db, 1, &subagent_file(), early);
    db.log = Some(early_call());
    import(&mut db, 2, &clean_session(), AFTER_CALL);
    assert_eq!(verdict(&db, 2), checks(&["compaction_unmatched"]));
    assert_eq!(verdict(&db.rebuilt(), 2), checks(&["compaction_unmatched"]));
    import(&mut db, 1, &early_call(), early);
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(verdict(&db, 2), None);
}

#[test]
fn an_unanswered_call_of_an_earlier_run_does_not_hold_the_boundary_back() {
    // The boundary at 9 waited for the call that was sent at 1, before every
    // Run. Another call for the segment, sent at 4, is Run 1's.
    let first = [sent("s0", "R", 1), came("c0", "s0", Some("req_0"), 2)];
    let early = (Some(2), Some(5));
    let late = (Some(6), None);
    let answer = |request| came("c1", "s1", request, 5);
    let unmatched = checks(&["compaction_unmatched"]);
    let unproven = checks(&["compaction_unproven"]);
    // What came of Run 1's call, and Run 1 once it imported the log. Without
    // an answer it passes every check and keeps the gap of its own request.
    for (what, came, imported) in [
        ("without an answer", Some(answer(None)), checks(&[])),
        (
            "never ended",
            None,
            checks(&["compaction_unproven", "selection_pending"]),
        ),
        ("answered", Some(answer(Some("req_1"))), None),
    ] {
        let held_back = if what == "answered" {
            unmatched.clone()
        } else {
            None
        };
        let mut log = first.to_vec();
        log.push(sent("s1", "R", 4));
        log.extend(came);
        let both = |db: &Store, one: &Option<Vec<String>>, two: &Option<Vec<String>>| {
            for db in [db, &db.rebuilt()] {
                assert_eq!(&verdict(db, 1), one, "Run 1, {what}");
                assert_eq!(&verdict(db, 2), two, "Run 2, {what}");
            }
        };
        for later_first in [true, false] {
            let mut db = store_with(Some(log.clone()));
            if later_first {
                import(&mut db, 2, &clean_session(), late);
                assert_eq!(verdict(&db, 2), None, "{what}");
                // Run 1 could not see its call: only an answered one is
                // missed by the boundary.
                db.log = Some(vec![]);
                import(&mut db, 1, &clean_session(), early);
                import(&mut db, 1, &subagent_file(), early);
                both(&db, &None, &held_back);
                db.log = Some(log.clone());
            }
            import(&mut db, 1, &clean_session(), early);
            import(&mut db, 1, &subagent_file(), early);
            import(&mut db, 2, &clean_session(), late);
            // Run 1 answers for its own call, whatever came of it.
            both(&db, &unproven, &held_back);
            import(&mut db, 1, &log, early);
            both(&db, &imported, &None);
        }
    }
}

#[test]
fn an_unanswered_call_of_the_run_itself_has_to_be_imported() {
    // As above, with both ranges in one Run: the Run lacks its own call
    // until it imports it, but its boundary is matched.
    let log = [
        sent("s0", "R", 1),
        came("c0", "s0", Some("req_0"), 2),
        sent("s1", "R", 4),
        came("c1", "s1", None, 5),
    ];
    let early = (Some(2), Some(5));
    let mut db = store_with(Some(vec![]));
    import(&mut db, 1, &clean_session(), early);
    import(&mut db, 1, &subagent_file(), early);
    db.log = Some(log.to_vec());
    import(&mut db, 1, &clean_session(), (Some(6), None));
    assert_eq!(verdict(&db, 1), checks(&["compaction_unproven"]));
    import(&mut db, 1, &log, early);
    // Every check passes; the call without an answer is still a gap.
    assert_eq!(verdict(&db, 1), checks(&[]));
    assert_eq!(verdict(&db.rebuilt(), 1), checks(&[]));
}

/// The clean session, whose boundary closes a compaction that the harness
/// did not compute ahead.
fn waited_for() -> Vec<Value> {
    let mut session = clean_session();
    session[7]["compactMetadata"] = json!({"trigger": "auto"});
    session
}

/// A call for the segment that prompt R starts, sent at 2 and answered at 3,
/// long before boundary K at 9.
fn early_call() -> Vec<Value> {
    vec![sent("s0", "R", 2), came("c0", "s0", Some("req_0"), 3)]
}

/// The range that holds C, boundary K and D, after the early call.
const AFTER_CALL: Bounds = (Some(5), None);

/// The calls before the selection, as the main proof of an import of
/// `records` states them.
fn earlier(records: &[Value], log: Option<Vec<Value>>, (since, until): Bounds) -> Vec<EarlierCall> {
    let lines: Vec<(usize, Value)> = records.iter().cloned().enumerate().collect();
    let filter = TranscriptFilter {
        since_ms: since.map(ms),
        until_ms: until.map(ms),
        ..TranscriptFilter::default()
    };
    let found = |_: &str| match &log {
        Some(records) => CompactionLog::Read(records.clone()),
        None => CompactionLog::Unknown,
    };
    let held = Held::default();
    let parsed = parse_with_logs(&run(1), "prod", None, &filter, &lines, &found, &held).unwrap();
    let event = &parsed.coverage[0];
    assert_eq!(record_violations(event), vec![]);
    let raw = serde_json::to_value(event).unwrap();
    assert_eq!(check_raw_public_event_json(&raw), Ok(()));
    let CoverageProof::Main {
        earlier_compaction_calls,
        ..
    } = proof(event)
    else {
        panic!("expected a main proof")
    };
    // Stated only when there is one, so any other proof stays as it was.
    assert_eq!(
        raw.get("earlier_compaction_calls").is_some(),
        !earlier_compaction_calls.is_empty()
    );
    earlier_compaction_calls.clone()
}

/// The call `sent`, for the segment that prompt R starts, sent at `at`.
fn before(sent: &str, at: u32) -> EarlierCall {
    EarlierCall {
        call: cal(sent),
        segment: seg("R"),
        sent_at_ms: ms(at),
        answered: true,
    }
}

#[test]
fn a_call_before_the_run_pairs_with_its_boundary_and_counts_nothing() {
    // The call went out while no Run was active, and no Run ever holds it.
    let log = early_call();
    let mut db = store_with(Some(log.clone()));
    import(&mut db, 1, &clean_session(), AFTER_CALL);
    assert_eq!(verdict(&db, 1), None);
    // C and D: the call is no request of the Run, and the log, imported
    // with the Run's range, adds none.
    let usage = |db: &Store| {
        let summary = db.task_summary(&task(1)).unwrap();
        (
            summary.request_count_known,
            summary.single_model_requests,
            serde_json::to_value(&summary).unwrap(),
        )
    };
    let before = usage(&db);
    assert_eq!((before.0, before.1), (true, 2));
    import(&mut db, 1, &log, AFTER_CALL);
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(usage(&db), before);
    let rebuilt = db.rebuilt();
    assert_eq!(verdict(&rebuilt, 1), None);
    assert_eq!(usage(&rebuilt), before);
}

#[test]
fn a_log_that_does_not_show_the_early_call_keeps_the_lower_bound() {
    let unmatched = checks(&["compaction_unmatched"]);
    for (log, expected) in [
        // No log, or one that lost the call.
        (Some(vec![]), unmatched.clone()),
        (
            Some(vec![
                sent("s0", "elsewhere", 2),
                came("c0", "s0", Some("req_0"), 3),
            ]),
            unmatched,
        ),
        // A copy of the transcript, or a log that cannot be read.
        (
            None,
            checks(&["compaction_unmatched", "compaction_unproven"]),
        ),
    ] {
        let mut db = store_with(log.clone());
        import(&mut db, 1, &clean_session(), AFTER_CALL);
        assert_eq!(verdict(&db, 1), expected, "{log:?}");
        // Reading the transcript again where the log shows the call settles
        // it.
        db.log = Some(early_call());
        import(&mut db, 1, &clean_session(), AFTER_CALL);
        assert_eq!(verdict(&db, 1), None, "{log:?}");
        assert_eq!(verdict(&db.rebuilt(), 1), None, "{log:?}");
    }
}

#[test]
fn only_an_answered_call_before_the_selection_is_stated_as_earlier() {
    let none: Vec<EarlierCall> = vec![];
    let session = clean_session();
    assert_eq!(
        earlier(&session, Some(early_call()), AFTER_CALL),
        vec![before("s0", 2)],
        "answered before the range"
    );
    // The answer can fall in the range: the call belongs where it was sent.
    let answered = |at| vec![sent("s0", "R", 4), came("c0", "s0", Some("req_0"), at)];
    assert_eq!(
        earlier(&session, Some(answered(9)), AFTER_CALL),
        vec![before("s0", 4)]
    );
    // Beside one that pairs the boundary, every other call for the segment
    // before the range is stated too, and none for another segment.
    let mut several = early_call();
    several.extend([
        sent("s2", "R", 3),
        came("c2", "s2", None, 4),
        sent("s3", "elsewhere", 3),
        came("c3", "s3", Some("req_3"), 4),
    ]);
    let unanswered = EarlierCall {
        answered: false,
        ..before("s2", 3)
    };
    let mut both = vec![before("s0", 2), unanswered];
    both.sort();
    assert_eq!(earlier(&session, Some(several), AFTER_CALL), both);
    for (what, log) in [
        ("answered after the boundary", answered(10)),
        ("still running", vec![sent("s0", "R", 2)]),
        (
            "not answered",
            vec![sent("s0", "R", 2), came("c0", "s0", None, 3)],
        ),
        ("a call of the range answers the segment", twice_compacted()),
        ("sent at the lower bound", {
            vec![sent("s0", "R", 5), came("c0", "s0", Some("req_0"), 6)]
        }),
    ] {
        assert_eq!(earlier(&session, Some(log), AFTER_CALL), none, "{what}");
    }
    // Without a lower bound no call is earlier, and a selection without the
    // boundary has nothing to pair.
    assert_eq!(earlier(&session, Some(early_call()), WHOLE), none);
    let before_boundary = (Some(5), Some(8));
    assert_eq!(earlier(&session, Some(early_call()), before_boundary), none);
    // Nor does an unreadable log state one, a boundary whose summary was not
    // computed ahead, or one without a time.
    assert_eq!(earlier(&session, None, AFTER_CALL), none);
    assert_eq!(earlier(&waited_for(), Some(early_call()), AFTER_CALL), none);
    let mut undated = clean_session();
    undated[7].as_object_mut().unwrap().remove("timestamp");
    assert_eq!(earlier(&undated, Some(early_call()), AFTER_CALL), none);
}

#[test]
fn a_call_of_the_range_is_still_required_beside_an_earlier_one() {
    let mut db = store_with(Some(twice_compacted()));
    import(&mut db, 1, &clean_session(), AFTER_CALL);
    assert_eq!(
        verdict(&db, 1),
        checks(&["compaction_unmatched", "compaction_unproven"])
    );
    import(&mut db, 1, &twice_compacted(), AFTER_CALL);
    assert_eq!(verdict(&db, 1), None);
    // C, D and the call sent at 8, not the one at 2.
    assert_eq!(db.task_summary(&task(1)).unwrap().single_model_requests, 3);
}

#[test]
fn a_call_that_another_range_of_the_run_covers_has_to_be_imported() {
    // The first range has no upper bound and was read before the call at 4,
    // so its proof does not name the call. The call is the Run's own.
    let call = vec![sent("s0", "R", 4), came("c0", "s0", Some("req_0"), 5)];
    let late = (Some(6), None);
    let missing = checks(&["compaction_unmatched", "compaction_unproven"]);
    let mut db = store_with(Some(vec![]));
    import(&mut db, 1, &clean_session()[..4], WHOLE);
    import(&mut db, 1, &subagent_file(), WHOLE);
    db.log = Some(call.clone());
    import(&mut db, 1, &clean_session(), late);
    assert_eq!(verdict(&db, 1), missing);
    import(&mut db, 1, &call, WHOLE);
    assert_eq!(verdict(&db, 1), None);
    // Between two ranges, or beside a range whose bound it touches: only a
    // call that a range covers is the Run's own.
    for (end, expected) in [(3, None), (4, missing)] {
        let first = (None, Some(end));
        let mut db = store_with(Some(vec![]));
        import(&mut db, 1, &clean_session()[..4], first);
        import(&mut db, 1, &subagent_file(), first);
        db.log = Some(call.clone());
        import(&mut db, 1, &clean_session(), late);
        assert_eq!(verdict(&db, 1), expected, "{end}");
    }
}

#[test]
fn a_range_added_while_the_log_is_away_does_not_hide_the_call() {
    // The Run was imported from 5 on, where its proof saw the call at 2.
    // Then the log was moved away and the Run's start was added, as one
    // range over everything or as one that ends before the first.
    let missing = checks(&["compaction_unmatched", "compaction_unproven"]);
    for added in [(Some(0), Some(12)), (Some(0), Some(4))] {
        let narrow = |held: bool| {
            let mut db = store_with(Some(early_call()));
            import(&mut db, 1, &clean_session(), (Some(5), Some(12)));
            assert_eq!(verdict(&db, 1), None);
            db.log = Some(vec![]);
            if held {
                import(&mut db, 1, &clean_session(), added);
            } else {
                // As an import that does not read the Run's proofs, such as
                // one of ART 0.10.0, states no call where the log is gone.
                let mut proofs = store_with(Some(vec![]));
                import(&mut proofs, 1, &clean_session(), added);
                db.ingest(proofs.events);
            }
            import(&mut db, 1, &subagent_file(), added);
            assert_eq!(verdict(&db, 1), missing, "{added:?} {held}");
            assert_eq!(verdict(&db.rebuilt(), 1), missing, "{added:?} {held}");
            db
        };
        narrow(false);
        let mut db = narrow(true);
        let requests = |db: &Store| db.task_summary(&task(1)).unwrap().single_model_requests;
        // A, C, D and the subagent's reply.
        assert_eq!(requests(&db), 4);
        // A log that lost the call tells no more than a missing one.
        db.log = Some(vec![sent("s9", "R", 3), came("c9", "s9", Some("req_9"), 4)]);
        import(&mut db, 1, &clean_session(), added);
        assert_eq!(verdict(&db, 1), missing, "{added:?}");
        // With the log back, the transcript read again names the call. The
        // Run is complete once it holds the call, which counts once.
        db.log = Some(early_call());
        import(&mut db, 1, &clean_session(), added);
        assert_eq!(verdict(&db, 1), missing, "{added:?}");
        import(&mut db, 1, &early_call(), added);
        for db in [&db, &db.rebuilt()] {
            assert_eq!(verdict(db, 1), None, "{added:?}");
            assert_eq!(requests(db), 5, "{added:?}");
        }
    }
}

#[test]
fn a_range_closed_at_the_cutoff_states_the_earlier_call_again() {
    // Deferred while D was still being answered.
    let cutoff = (Some(5), Some(12));
    let mut db = store_with(Some(early_call()));
    import_with(&mut db, 1, &clean_session()[..9], AFTER_CALL, false);
    assert_eq!(verdict(&db, 1), checks(&["selection_pending"]));
    close(&mut db, &clean_session(), cutoff, None);
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(verdict(&db.rebuilt(), 1), None);
    // The proof at the cutoff replaces what the open range stated: a log
    // that is gone by then vouches for nothing.
    let mut db = store_with(Some(early_call()));
    import_with(&mut db, 1, &clean_session()[..9], AFTER_CALL, false);
    db.log = None;
    close(&mut db, &clean_session(), cutoff, None);
    assert_eq!(
        verdict(&db, 1),
        checks(&["compaction_unmatched", "compaction_unproven"])
    );
}

#[test]
fn an_earlier_call_has_to_fit_the_rest_of_its_proof() {
    let lines: Vec<(usize, Value)> = clean_session().into_iter().enumerate().collect();
    let filter = TranscriptFilter {
        since_ms: Some(ms(5)),
        ..TranscriptFilter::default()
    };
    let found = |_: &str| CompactionLog::Read(early_call());
    let held = Held::default();
    let event = parse_with_logs(&run(1), "prod", None, &filter, &lines, &found, &held)
        .unwrap()
        .coverage
        .remove(0);
    let text = serde_json::to_string(&event).unwrap();
    assert_eq!(serde_json::from_str::<EventEnvelope>(&text).unwrap(), event);
    // A tampered proof with an identity of its own: the shape alone fails.
    type Change = fn(&mut Option<i64>, &mut Option<Vec<String>>, &mut Vec<EarlierCall>);
    let codes = |change: Change| -> Vec<&str> {
        let mut event = event.clone();
        let EventPayload::TranscriptCoverage { proof, provenance } = &mut event.payload else {
            unreachable!()
        };
        let CoverageProof::Main {
            since_ms,
            compaction_calls,
            earlier_compaction_calls,
            ..
        } = proof
        else {
            unreachable!()
        };
        change(since_ms, compaction_calls, earlier_compaction_calls);
        let digest = coverage_proof_digest(
            &event.run_id,
            provenance.source_anchor.as_deref().unwrap(),
            proof,
        );
        event.ingest_event_id = RecordKey::ClaudeTranscript(TranscriptRecord::Coverage {
            run: event.run_id.clone(),
            digest,
        })
        .encode();
        record_violations(&event).iter().map(|v| v.code).collect()
    };
    assert!(codes(|_, _, _| {}).is_empty());
    let tampered: [(&str, Change); 10] = [
        ("no lower bound", |since, _, _| *since = None),
        ("sent at the lower bound", |since, _, list| {
            list[0].sent_at_ms = since.unwrap();
        }),
        ("the log could not be read", |_, calls, _| *calls = None),
        ("a call of the selection", |_, calls, list| {
            *calls = Some(vec![list[0].call.clone()]);
        }),
        ("no selected boundary", |_, _, list| {
            list[0].segment = seg("elsewhere");
        }),
        ("stated twice", |_, _, list| list.push(list[0].clone())),
        ("not sorted", |_, _, list| {
            list.push(before("s1", 3));
            list.sort_by(|a, b| b.cmp(a));
        }),
        ("no answered call", |_, _, list| list[0].answered = false),
        ("a call that is no digest", |_, _, list| {
            list[0].call = "s0".to_owned();
        }),
        ("a segment that is no digest", |_, _, list| {
            list[0].segment = "R".to_owned();
        }),
    ];
    for (what, change) in tampered {
        assert_eq!(codes(change), vec!["transcript_coverage_shape"], "{what}");
    }
}

#[test]
fn a_proof_without_an_earlier_call_leaves_the_field_out() {
    // An empty list says the same as no field, and reads as the same proof
    // with the same identity: `art validate` takes only one of them, in a
    // proof with a lower bound and in one without.
    for since in [None, Some(100)] {
        let event = parse(&run(1), &main_session(), since, None)
            .coverage
            .remove(0);
        let raw = serde_json::to_value(&event).unwrap();
        assert_eq!(check_raw_public_event_json(&raw), Ok(()));
        for empty in [json!([]), Value::Null, json!({})] {
            let mut raw = raw.clone();
            raw["earlier_compaction_calls"] = empty.clone();
            let refused = check_raw_public_event_json(&raw).unwrap_err();
            assert_eq!(refused.len(), 1, "{empty} {refused:?}");
            assert!(refused[0].contains("earlier_compaction_calls"));
        }
        // A call holds its four fields and no other.
        let mut raw = raw.clone();
        let mut call = serde_json::to_value(before("s0", 1)).unwrap();
        raw["earlier_compaction_calls"] = json!([call]);
        assert_eq!(check_raw_public_event_json(&raw), Ok(()));
        call["note"] = json!("x");
        raw["earlier_compaction_calls"] = json!([call]);
        assert!(check_raw_public_event_json(&raw).is_err());
    }
}

#[test]
fn a_boundary_whose_root_is_not_named_keeps_the_lower_bound() {
    let mut db = store_with(Some(compaction_log("K0")));
    let mut records = vec![boundary("K0", 1, "2.1.353")];
    records.extend(clean_session().into_iter().skip(1));
    import(&mut db, 1, &records, WHOLE);
    import(&mut db, 1, &subagent_file(), WHOLE);
    import(&mut db, 1, &compaction_log("K0"), WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["compaction_unmatched"]));
}

fn on_engine(entry: &str, version: &str) -> Vec<Value> {
    let mut session = clean_session();
    for record in &mut session {
        record["version"] = json!(version);
        if record.get("entrypoint").is_some() {
            record["entrypoint"] = json!(entry);
        }
    }
    session
}

#[test]
fn only_a_measured_entry_point_from_its_engine_is_verified() {
    for (entry, version, verified) in [
        ("claude-desktop", "2.1.353", true),
        ("claude-desktop", "2.1.400", true),
        ("claude-desktop", "2.1.352", false),
        ("sdk-cli", "2.1.352", true),
        ("sdk-cli", "2.1.351", false),
        ("cli", "2.1.353", true),
        ("cli", "2.1.352", false),
    ] {
        let mut db = store();
        import(&mut db, 1, &on_engine(entry, version), WHOLE);
        import(&mut db, 1, &subagent_file(), WHOLE);
        import(&mut db, 1, &compaction_log("R"), WHOLE);
        let expected = if verified {
            None
        } else {
            checks(&["engine_unverified"])
        };
        assert_eq!(verdict(&db, 1), expected, "{entry}@{version}");
    }
}

#[test]
fn every_missing_check_is_reported() {
    let mut db = store();
    let mut session = main_session();
    for record in &mut session {
        record["version"] = json!("2.1.351");
    }
    session.pop();
    import_with(&mut db, 1, &session, WHOLE, false);
    assert_eq!(
        verdict(&db, 1),
        checks(&[
            "compaction_unmatched",
            "compaction_unproven",
            "engine_unverified",
            "selection_pending",
            "subagent_unproven",
            "unanswered_attempt",
        ])
    );
}

/// Subagent X's file after two launches: the first hands back X1 with the
/// usage `[1, 0, 0, 1]`, the second X2 with the usage `reply` states.
fn resumed_file() -> Vec<Value> {
    chained(vec![
        subagent("agent-x", "s1", 2),
        subagent_request("X1-req", 3),
        with_usage(handback("agent-x", "X1", 3), [1, 0, 0, 1]),
        handed_back("agent-x", "X1", 3),
        subagent("agent-x", "s2", 5),
        subagent_request("X2-req", 6),
        handback("agent-x", "X2", 6),
        handed_back("agent-x", "X2", 6),
    ])
}

#[test]
fn a_resumed_subagent_is_proven_by_the_end_of_each_launch() {
    let mut db = store_with(Some(vec![]));
    let session = resumed(Some([1, 0, 0, 1]), Some([7, 0, 0, 5]));
    import(&mut db, 1, &session, WHOLE);
    import(&mut db, 1, &resumed_file(), WHOLE);
    assert_eq!(verdict(&db, 1), None);
    // A file that hands back only once proves the first launch alone.
    let mut db = store_with(Some(vec![]));
    import(&mut db, 1, &session, WHOLE);
    import(&mut db, 1, &resumed_file()[..4], WHOLE);
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
}

#[test]
fn two_launches_in_two_runs_each_find_their_own_end() {
    // Run 1 selects the first launch and X1, Run 2 the second and X2. Both
    // import the subagent's file once it is whole.
    let mut db = store_with(Some(vec![]));
    let session = resumed(Some([1, 0, 0, 1]), Some([7, 0, 0, 5]));
    let early = (None, Some(4));
    let late = (Some(5), None);
    import(&mut db, 1, &session, early);
    import(&mut db, 1, &resumed_file(), early);
    import(&mut db, 2, &session, late);
    import(&mut db, 2, &resumed_file(), late);
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(verdict(&db, 2), None);
}

#[test]
fn a_relaunch_keeps_the_lower_bound_until_its_own_end_is_imported() {
    // One selection, imported in three states: X finished; then the parent
    // went on and relaunched X, without its file imported again; then X's
    // second launch finished and its file was imported again. After each,
    // a store rebuilt from the same records agrees.
    let first = vec![
        prompt("R", None, 1),
        api("A-req", None, 2, "2.1.353"),
        reply("A", "A-req", 3, Some("T1")),
        launch_with("T1", "agent-x", 4, Some([1, 0, 0, 1])),
        progress(4),
    ];
    let mut relaunched = first.clone();
    relaunched.pop();
    relaunched.extend([
        api("B-req", None, 5, "2.1.353"),
        reply("B", "B-req", 5, Some("T2")),
        launch_with("T2", "agent-x", 7, None),
        progress(7),
    ]);
    let mut finished = relaunched.clone();
    finished.pop();
    finished.pop();
    finished.extend([
        launch_with("T2", "agent-x", 7, Some([7, 0, 0, 5])),
        api("C-req", None, 8, "2.1.353"),
        reply("C", "C-req", 8, None),
        progress(9),
    ]);
    let mut db = store_with(Some(vec![]));
    let agree = |db: &Store, expected: Option<Vec<String>>| {
        assert_eq!(verdict(db, 1), expected);
        assert_eq!(verdict(&db.rebuilt(), 1), expected);
    };
    import(&mut db, 1, &first, WHOLE);
    import(&mut db, 1, &resumed_file()[..4], WHOLE);
    agree(&db, None);
    import(&mut db, 1, &relaunched, WHOLE);
    agree(&db, checks(&["subagent_unproven"]));
    // The parent now reports the second end, the subagent's file is not
    // yet imported again: the first end does not stand for it.
    import(&mut db, 1, &finished, WHOLE);
    agree(&db, checks(&["subagent_unproven"]));
    import(&mut db, 1, &resumed_file(), WHOLE);
    agree(&db, None);
}

#[test]
fn a_subagent_that_runs_past_the_upper_bound_is_proven_up_to_it() {
    // A starts at 2 and launches X, whose second request starts at 6, after
    // Run 1's bound at 5; the launch reports X's final reply at 8.
    let main = vec![
        prompt("R", None, 1),
        api("A-req", None, 2, "2.1.353"),
        reply("A", "A-req", 3, Some("T")),
        api("C-req", None, 6, "2.1.353"),
        reply("C", "C-req", 7, None),
        launched("T", "agent-x", 8),
        progress(9),
    ];
    // X's first reply states another usage than the final one.
    let file = chained(vec![
        subagent("agent-x", "s1", 3),
        subagent_request("X1-req", 3),
        with_usage(subagent_reply("agent-x", "X1", 4), [7, 0, 0, 1]),
        subagent_request("X2-req", 6),
        handback("agent-x", "X2", 7),
        handed_back("agent-x", "X2", 7),
    ]);
    let mut db = store_with(Some(vec![]));
    let early = (None, Some(5));
    let late = (Some(6), None);
    import(&mut db, 1, &main, early);
    import(&mut db, 1, &file, early);
    // Until the rest of X's file reaches the final reply, Run 1 cannot
    // tell that the subagent went on to the reply its launch reports.
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
    import(&mut db, 2, &main, late);
    import(&mut db, 2, &file, late);
    assert_eq!(verdict(&db, 1), None);
    assert_eq!(verdict(&db, 2), None);
    // A file that only has a prompt after the bound does not continue: its
    // last reply within the bound is not the one the launch reports.
    let mut db = store_with(Some(vec![]));
    let mut cut = file[..3].to_vec();
    cut.push(subagent("agent-x", "s2", 6));
    import(&mut db, 1, &main, early);
    import(&mut db, 1, &chained(cut), early);
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
    // A bound past the file's end shows no continuation: the final reply
    // must match.
    let mut db = store_with(Some(vec![]));
    import(&mut db, 1, &main, (None, Some(100)));
    import(&mut db, 1, &file[..3], (None, Some(100)));
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
}

#[test]
fn a_copy_of_a_subagent_file_without_its_start_proves_nothing_of_it() {
    // Run 1 reads a copy of X's file that holds only what follows its
    // bound: no request in the selection, but a continuation. Run 2 reads
    // the whole file and reaches the end the launch reports. X1, in Run 1's
    // selection, was never imported.
    let main = vec![
        prompt("R", None, 1),
        api("A-req", None, 2, "2.1.353"),
        reply("A", "A-req", 3, Some("T")),
        api("C-req", None, 6, "2.1.353"),
        reply("C", "C-req", 7, None),
        launched("T", "agent-x", 8),
        progress(9),
    ];
    let file = chained(vec![
        subagent("agent-x", "s1", 3),
        subagent_request("X1-req", 3),
        with_usage(subagent_reply("agent-x", "X1", 4), [7, 0, 0, 1]),
        subagent_request("X2-req", 6),
        handback("agent-x", "X2", 7),
        handed_back("agent-x", "X2", 7),
    ]);
    let mut db = store_with(Some(vec![]));
    let early = (None, Some(5));
    let late = (Some(6), None);
    import(&mut db, 1, &main, early);
    import(&mut db, 1, &file[3..], early);
    import(&mut db, 2, &main, late);
    import(&mut db, 2, &file, late);
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
    // Its end does not count either, nor does its continuation.
    import(&mut db, 1, &file[3..], late);
    assert_eq!(verdict(&db, 1), checks(&["subagent_unproven"]));
    // The whole file, imported with Run 1's selection, proves it.
    import(&mut db, 1, &file, early);
    assert_eq!(verdict(&db, 1), None);
}

#[test]
fn a_fork_proves_nothing_of_its_parent_session() {
    // The fork's file carries the parent session's records, compacted
    // before the fork, with their original times; the Run selects only the
    // fork's own requests.
    let parent = |mut record: Value| {
        record["sessionId"] = json!("00000000-0000-4000-8000-0000000000bb");
        record
    };
    let mut records = vec![
        parent(prompt("P", None, 1)),
        parent(api("P-req", None, 2, "2.1.353")),
        parent(reply("P1", "P-req", 3, None)),
        parent(boundary("PK", 4, "2.1.353")),
    ];
    records.extend([
        prompt("F", None, 10),
        api("F-req", None, 11, "2.1.353"),
        reply("F1", "F-req", 12, None),
        progress(13),
    ]);
    let mut db = store();
    import(&mut db, 1, &records, (Some(10), None));
    assert_eq!(verdict(&db, 1), None);
}
