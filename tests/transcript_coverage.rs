//! Coverage proofs of Claude Code transcript imports
//! (`docs/sources/claude_code_transcript.md`, coverage proof). Synthetic
//! records only: no prompt or response text is needed.
mod support;

use agent_run_tracker::adapters::claude_code::{
    native_transcript_in, parse_claude_code_at_cutoff, parse_claude_code_file,
    parse_claude_code_range,
};
use agent_run_tracker::adapters::claude_transcript::{Cutoff, Parsed, TranscriptFilter};
use agent_run_tracker::identity::{RecordKey, TranscriptRecord};
use agent_run_tracker::redaction::check_raw_public_event_json;
use agent_run_tracker::rules::record_violations;
use agent_run_tracker::schema::{
    CoverageProof, EventEnvelope, EventPayload, MetricScope, coverage_proof_digest,
    public_coverage_digest,
};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap};
use support::{run, temp};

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

#[test]
fn a_log_at_the_cutoff_holds_every_call_the_run_saw() {
    let root = temp("coverage-cutoff-log");
    let home = root.join(PROJECT_DIR);
    let calls = home.join(SESSION).join("subagents").join("model-calls");
    std::fs::create_dir_all(&calls).unwrap();
    let own = home.join(format!("{SESSION}.jsonl"));
    let file = calls.join("calls.jsonl.record");
    let text = log(&main_session());
    let filter = TranscriptFilter {
        until_ms: Some(ms(100)),
        finalize: true,
        cutoff: Some(Cutoff::default()),
        ..TranscriptFilter::default()
    };
    let anchor = |parsed: &Parsed| match &parsed.coverage[0].payload {
        EventPayload::TranscriptCoverage { provenance, .. } => {
            provenance.source_anchor.clone().unwrap()
        }
        _ => panic!("expected a coverage proof"),
    };
    let first = parse_claude_code_file(&run(1), "prod", None, &filter, &text, Some(&own)).unwrap();
    // An earlier proof of the Run saw s1 and s2 in the log.
    let seen = HashMap::from([(anchor(&first), BTreeSet::from([cal("s1"), cal("s2")]))]);
    let read = || {
        let parsed =
            parse_claude_code_at_cutoff(&run(1), "prod", None, &filter, &text, Some(&own), &seen)
                .unwrap();
        match proof(&parsed.coverage[0]) {
            CoverageProof::Main {
                compaction_calls, ..
            } => compaction_calls.clone(),
            _ => panic!("expected a main proof"),
        }
    };
    let both = log(&[
        sent("s1", "R", 1),
        came("c1", "s1", Some("req_1"), 2),
        sent("s2", "R", 150),
    ]);
    std::fs::write(&file, &both).unwrap();
    // It still holds both, the one past the cutoff too.
    assert_eq!(read(), Some(vec![cal("s1")]));
    // Moved away, or replaced by one without s2: it tells nothing.
    std::fs::remove_file(&file).unwrap();
    assert_eq!(read(), None);
    std::fs::write(
        &file,
        log(&[sent("s1", "R", 1), came("c1", "s1", Some("req_1"), 2)]),
    )
    .unwrap();
    assert_eq!(read(), None);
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
