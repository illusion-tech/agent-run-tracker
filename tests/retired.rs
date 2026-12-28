//! Records of retired sources (`docs/sources/claude_code_transcript.md`):
//! records that earlier versions wrote from Claude Code stream-json and OTel
//! logs stay in their Run files, are never read as usage and make their Run's
//! usage missing.
//! Each record below is what the version before the session transcript
//! adapter wrote; `RUN` names its Run.
mod support;

use std::path::Path;

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    Provenance, RunStatus,
};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use agent_run_tracker::validate::validate_data_repo;
use support::{append, linked, reading, repo_dir, run, run_file, started, task, temp};

/// The tool record written when the transcript below was read as
/// stream-json.
const STREAM_TOOL: &str = r#"{"schema_version":3,"ingest_event_id":"claude_code_stream_json:tool:T","native_event_id":"T","run_id":"RUN","recorded_at_ms":1796724003000,"event_type":"tool_call_completed","tool_call_id":"RUN:claude_code_stream_json:tool:T","native_item_id":"T","request_id":null,"parent_tool_call_id":null,"tool_name":"Read","tool_category":"claude_tool","status":"succeeded","attempt_count":1,"started_at_ms":1796724002000,"ended_at_ms":1796724003000,"provenance":{"source":"claude_code_stream_json","producer_instance_id":"prod_01m9bbkfmsapkmv03m9f32320w","metric_mode":"delta","scope":"run_self","completeness":"complete","adapter_version":"claude-code-0.4"}}"#;

/// An OTel delta imported without a session, and the anchor evidence that
/// its import with `--source-anchor S` appended.
const OTEL_DELTA: &str = r#"{"schema_version":3,"ingest_event_id":"claude_code_otel:id:e1","native_event_id":"e1","run_id":"RUN","recorded_at_ms":null,"event_type":"request_completed","request_id":"RUN:claude_code_otel:id:e1","native_message_id":null,"model_id":"claude","raw_model_id":"claude","effort":{"configured_effort":null,"requested_effort":null,"reported_effort":null},"status":"succeeded","started_at_ms":null,"ended_at_ms":null,"request_latency_ms":null,"usage":{"input_tokens":null,"uncached_input_tokens":3,"cache_read_input_tokens":null,"cache_write_input_tokens":null,"output_tokens":2,"reasoning_output_tokens":null},"raw_usage":{"cache_creation_input_tokens":null,"cache_read_input_tokens":null,"output_tokens":2,"reasoning_output_tokens":null,"uncached_input_tokens":3},"cost_usd":null,"cost_basis":null,"counter_stream":null,"provenance":{"source":"claude_code_otel","producer_instance_id":"prod_01m9bdw5dcr6bw93yghgg5gqmc","metric_mode":"delta","scope":"run_self","completeness":"partial","gap_reason":"missing_timestamp","adapter_version":"claude-code-0.4"}}"#;
const OTEL_EVIDENCE: &str = r#"{"schema_version":3,"ingest_event_id":"anchor_evidence:claude_code_otel:id:e1","native_event_id":null,"run_id":"RUN","recorded_at_ms":null,"event_type":"source_anchor_evidence","record_id":"claude_code_otel:id:e1","provenance":{"source":"claude_code_otel","producer_instance_id":"prod_01m9bdw5dcr6bw93yghgg5gqmc","source_anchor":"src_bf43c74fd6bfa8bb7e97d1c3c3ccbbfb","metric_mode":"delta","scope":"run_self","completeness":"partial","gap_reason":"missing_timestamp","adapter_version":"claude-code-0.4"}}"#;

/// A cumulative OTel reading of session S.
const OTEL_READING: &str = r#"{"schema_version":3,"ingest_event_id":"claude_code_otel:id:c1","native_event_id":"c1","run_id":"RUN","recorded_at_ms":100,"event_type":"request_completed","request_id":"RUN:claude_code_otel:id:c1","native_message_id":null,"model_id":"claude","raw_model_id":"claude","effort":{"configured_effort":null,"requested_effort":null,"reported_effort":null},"status":"succeeded","started_at_ms":null,"ended_at_ms":100,"request_latency_ms":null,"usage":{"input_tokens":null,"uncached_input_tokens":5,"cache_read_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":1,"reasoning_output_tokens":null},"raw_usage":{"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":1,"reasoning_output_tokens":null,"uncached_input_tokens":5},"cost_usd":null,"cost_basis":null,"counter_stream":{"source":"claude_code_otel","source_anchor":"src_bf43c74fd6bfa8bb7e97d1c3c3ccbbfb","scope":"run_self","owner_id":"src_bf43c74fd6bfa8bb7e97d1c3c3ccbbfb","metric_name":"claude_code.token.usage","dimensions_canonical":{"model":"claude"},"counter_start_time":"1"},"provenance":{"source":"claude_code_otel","producer_instance_id":"prod_01m9bdw5k9txswx4ja3k96h9f9","source_anchor":"src_bf43c74fd6bfa8bb7e97d1c3c3ccbbfb","metric_mode":"cumulative_snapshot","scope":"run_self","completeness":"partial","gap_reason":"missing_timestamp","adapter_version":"claude-code-0.4"}}"#;

/// A session transcript of engine `VERSION`: one request with one tool of
/// 1,000 ms and 9 output tokens.
const TRANSCRIPT: &str = r#"{"type": "api-request", "sessionId": "S1", "id": "A1", "timestamp": "2026-12-08T10:00:00.000Z", "version": "VERSION", "params": {"model": "claude", "output_config": {"effort": "medium"}}}
{"type": "assistant", "sessionId": "S1", "uuid": "U1", "parentUuid": null, "timestamp": "2026-12-08T10:00:02.000Z", "version": "VERSION", "entrypoint": "cli", "requestRef": "A1", "message": {"id": "M", "model": "claude", "stop_reason": "tool_use", "content": [{"type": "tool_use", "id": "T", "name": "Read", "input": {}}], "usage": {"input_tokens": 7, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0, "output_tokens": 9}}}
{"type": "user", "sessionId": "S1", "uuid": "U2", "parentUuid": null, "timestamp": "2026-12-08T10:00:03.000Z", "version": "VERSION", "entrypoint": "cli", "message": {"content": [{"type": "tool_result", "tool_use_id": "T", "content": "x"}]}}
{"type": "user", "sessionId": "S1", "uuid": "U3", "parentUuid": null, "timestamp": "2026-12-08T10:00:04.000Z", "version": "VERSION", "entrypoint": "cli", "message": {"content": "next"}}
"#;

fn transcript(run: &str, version: &str) -> Result<Vec<EventEnvelope>, String> {
    parse_claude_code_jsonl(
        run,
        "prod",
        None,
        false,
        &TRANSCRIPT.replace("VERSION", version),
    )
}

/// `run_ended` of `run`, declared complete.
fn ended(run: &str) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: format!("art_cli:{run}:run_ended"),
        native_event_id: None,
        run_id: run.to_owned(),
        recorded_at_ms: Some(1_796_724_010_000),
        payload: EventPayload::RunEnded {
            status: RunStatus::Succeeded,
            ended_at_ms: 1_796_724_010_000,
            run_wall_time_ms: 10_000,
            known_wait_time_ms: None,
            tool_gaps: Vec::new(),
            removed: Default::default(),
            provenance: Provenance {
                source: "art_cli".to_owned(),
                producer_instance_id: run.to_owned(),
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

/// A Run of task `t` in `repo` that an earlier version wrote: its ART
/// records, then the given lines of retired sources.
fn earlier_run(root: &Path, repo: &str, id: &str, end: bool, lines: &[&str]) {
    let mut head = vec![started(id), linked(id, &task(9))];
    if end {
        head.push(ended(id));
    }
    append(root, repo, id, &head).unwrap();
    let file = run_file(root, repo, id);
    let mut text = std::fs::read_to_string(&file).unwrap();
    for line in lines {
        text.push_str(&line.replace("RUN", id));
        text.push('\n');
    }
    std::fs::write(&file, text).unwrap();
}

fn report(root: &Path, repo: &str, task: &str) -> TaskSummary {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&repo_dir(root, repo)).unwrap();
    db.task_summary(task).unwrap()
}

/// The same report, built by ingesting the Run file in two batches.
fn report_by_batches(root: &Path, repo: &str, id: &str) -> TaskSummary {
    let text = std::fs::read_to_string(run_file(root, repo, id)).unwrap();
    let events: Vec<EventEnvelope> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let (first, rest) = events.split_at(events.len() / 2);
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(first).unwrap();
    db.ingest_events(rest).unwrap();
    db.task_summary(&task(9)).unwrap()
}

fn requests(s: &TaskSummary) -> usize {
    s.effort_distribution.values().sum()
}

fn warned(s: &TaskSummary, code: &str) -> bool {
    s.coverage_warnings.iter().any(|w| w.contains(code))
}

/// The Run reports its usage as missing: nothing of the retired records is
/// counted, and the Run is no complete Run.
fn assert_missing(s: &TaskSummary) {
    assert_eq!(s.complete_runs, 0);
    assert!(warned(s, "retired_source"), "{:?}", s.coverage_warnings);
    assert_eq!(s.output_tokens, None);
    assert_eq!(s.input_tokens, None);
}

/// The Run collected again from the transcript: one request, one tool of
/// 1,000 ms and 9 observed output tokens; replaying it writes nothing.
fn collect_again(root: &Path, id: &str) {
    let events = transcript(id, "2.1.335").unwrap();
    let first = append(root, "demo", id, &events).unwrap();
    assert_eq!((first.written, first.skipped_duplicates), (2, 0));
    let replay = append(root, "demo", id, &events).unwrap();
    assert_eq!((replay.written, replay.skipped_duplicates), (0, 2));
    let checked = validate_data_repo(root).unwrap();
    assert!(checked.errors.is_empty(), "{:?}", checked.errors);
    let s = report(root, "demo", &task(9));
    assert_eq!(requests(&s), 1);
    assert_eq!(s.tool_logical_calls, 1);
    assert_eq!(s.tool_cumulative_time_ms, 1000);
    assert_eq!(s.observed_output_tokens, Some(9));
    assert_missing(&s);
    assert_eq!(
        format!("{s:?}"),
        format!("{:?}", report_by_batches(root, "demo", id))
    );
}

#[test]
fn a_run_with_retired_records_has_missing_usage_until_collected_again() {
    for end in [false, true] {
        let id = run(1);
        let root = temp("retired-stream");
        earlier_run(&root, "demo", &id, end, &[STREAM_TOOL]);
        // The data repo stays valid and names the records.
        let checked = validate_data_repo(&root).unwrap();
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
        assert!(
            checked
                .notices
                .iter()
                .any(|n| n.contains("retired_source") && n.contains("claude_code_stream_json")),
            "{:?}",
            checked.notices
        );
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.load_repo_dir(&repo_dir(&root, "demo")).unwrap();
        let rows = db.run_details(&task(9), Some(&id)).unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].direct.models.is_empty());
        assert_eq!(rows[0].direct.tokens.exact.total_tokens, None);
        assert!(
            rows[0]
                .run
                .gap_reason
                .as_deref()
                .unwrap()
                .contains("retired_source")
        );
        // The retired tool is no tool of the Run.
        let s = report(&root, "demo", &task(9));
        assert_eq!(requests(&s), 0);
        assert_eq!(s.tool_logical_calls, 0);
        assert_eq!(s.observed_output_tokens, None);
        assert_missing(&s);
        assert_eq!(
            format!("{s:?}"),
            format!("{:?}", report_by_batches(&root, "demo", &id))
        );
        collect_again(&root, &id);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn a_transcript_of_an_older_engine_leaves_the_run_as_it_was() {
    let id = run(1);
    let root = temp("retired-old-engine");
    earlier_run(&root, "demo", &id, true, &[STREAM_TOOL]);
    let file = run_file(&root, "demo", &id);
    let before = std::fs::read(&file).unwrap();
    let err = transcript(&id, "2.1.334").unwrap_err();
    assert!(err.contains("unsupported_engine_version"), "{err}");
    assert_eq!(std::fs::read(&file).unwrap(), before);
    // The Run still reports its usage as missing, never as complete zero.
    assert_missing(&report(&root, "demo", &task(9)));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn retired_otel_records_and_their_anchor_evidence_are_no_usage() {
    for end in [false, true] {
        let id = run(1);
        let root = temp("retired-otel");
        earlier_run(
            &root,
            "demo",
            &id,
            end,
            &[OTEL_DELTA, OTEL_EVIDENCE, OTEL_READING],
        );
        let checked = validate_data_repo(&root).unwrap();
        assert!(checked.errors.is_empty(), "{:?}", checked.errors);
        assert!(
            checked
                .notices
                .iter()
                .any(|n| n.contains("3 条") && n.contains("claude_code_otel")),
            "{:?}",
            checked.notices
        );
        let s = report(&root, "demo", &task(9));
        assert_eq!(requests(&s), 0);
        assert_eq!(s.observed_output_tokens, None);
        assert_missing(&s);
        collect_again(&root, &id);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn the_writer_writes_no_new_retired_record() {
    let id = run(1);
    let root = temp("retired-writer");
    append(&root, "demo", &id, &[started(&id), linked(&id, &task(9))]).unwrap();
    for line in [STREAM_TOOL, OTEL_DELTA, OTEL_READING] {
        let record: EventEnvelope = serde_json::from_str(&line.replace("RUN", &id)).unwrap();
        let err = append(&root, "demo", &id, &[record]).unwrap_err();
        assert!(err.contains("retired_source"), "{err}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_retired_reading_in_another_business_repo_changes_no_report() {
    let (a, b, c) = (run(1), run(2), run(3));
    let root = temp("retired-context");
    append(
        &root,
        "other",
        &a,
        &[
            started(&a),
            linked(&a, &task(1)),
            reading(&a, "first", 100, 10, 1),
        ],
    )
    .unwrap();
    append(
        &root,
        "demo",
        &b,
        &[
            started(&b),
            linked(&b, &task(2)),
            reading(&b, "later", 200, 15, 2),
        ],
    )
    .unwrap();
    let before = report(&root, "demo", &task(2));
    // Whatever shape a retired reading has, even one that would make a
    // current reading suspect of belonging to any stream, it is no reading.
    let mut keyless: serde_json::Value = serde_json::from_str(OTEL_READING).unwrap();
    keyless["counter_stream"] = serde_json::Value::Null;
    let keyless = keyless
        .to_string()
        .replace("claude_code_otel:id:c1", "claude_code_otel:id:c2");
    earlier_run(&root, "other", &c, true, &[OTEL_READING, &keyless]);
    assert_eq!(
        format!("{:?}", report(&root, "demo", &task(2))),
        format!("{before:?}")
    );
    // Without the catalog, the direct scan reads the same.
    let state = root.join(".art");
    let saved = root.join("saved-state");
    std::fs::rename(&state, &saved).unwrap();
    std::fs::write(&state, "not a directory").unwrap();
    assert_eq!(
        format!("{:?}", report(&root, "demo", &task(2))),
        format!("{before:?}")
    );
    std::fs::remove_file(&state).unwrap();
    std::fs::rename(&saved, &state).unwrap();
    let _ = std::fs::remove_dir_all(&root);
}

/// Retired records are read against the whitelist they were written under:
/// today's keys and the `model_id` that request records carried. Any other
/// key is still a whitelist error, and a current source's request record
/// with `model_id` is preview data that must be collected again.
#[test]
fn the_frozen_whitelist_adds_only_the_retired_model_id() {
    let errors = |lines: &[&str]| {
        let id = run(1);
        let root = temp("retired-whitelist");
        earlier_run(&root, "demo", &id, true, lines);
        let checked = validate_data_repo(&root).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        checked.errors
    };
    assert!(errors(&[OTEL_DELTA, OTEL_READING]).is_empty());
    for line in [STREAM_TOOL, OTEL_DELTA] {
        let extra = line.replacen(r#""run_id""#, r#""extra_note":1,"run_id""#, 1);
        let found = errors(&[&extra]);
        assert!(
            found
                .iter()
                .any(|e| e.contains("extra_note") && e.contains("不在公开事件白名单中")),
            "{found:?}"
        );
    }
    // A key added after the last version that wrote retired records is
    // no part of their shape, whatever its value.
    for value in [r#"{"output_tokens":7}"#, "null"] {
        for line in [OTEL_DELTA, OTEL_READING] {
            let newer = line.replacen(
                r#""run_id""#,
                &format!(r#""observed_usage":{value},"run_id""#),
                1,
            );
            assert_ne!(newer, line);
            let found = errors(&[&newer]);
            assert!(
                found.iter().any(|e| e.contains("observed_usage")),
                "{found:?}"
            );
        }
    }
    // `model_id` was a required string, and stays one.
    for broken in [
        OTEL_DELTA.replacen(r#""model_id":"claude","#, "", 1),
        OTEL_DELTA.replacen(r#""model_id":"claude""#, r#""model_id":42"#, 1),
        OTEL_DELTA.replacen(r#""model_id":"claude""#, r#""model_id":null"#, 1),
    ] {
        assert_ne!(broken, OTEL_DELTA);
        let found = errors(&[&broken]);
        assert!(
            found
                .iter()
                .any(|e| e.contains("model_id") && e.contains("必须是字符串")),
            "{broken}: {found:?}"
        );
    }
    let mut request = serde_json::to_value(
        transcript(&run(1), "2.1.335")
            .unwrap()
            .into_iter()
            .find(|ev| matches!(ev.payload, EventPayload::RequestCompleted { .. }))
            .unwrap(),
    )
    .unwrap();
    request["model_id"] = "anthropic/claude".into();
    let preview = request.to_string().replace(&run(1), "RUN");
    let found = errors(&[&preview]);
    assert!(
        found
            .iter()
            .any(|e| e.contains("model_id") && e.contains("preview_record")),
        "{found:?}"
    );
}

/// The recovery of architecture section 6.7 for a Run that a preview build
/// collected with `model_id`: deleting the lines that validate names as
/// `preview_record` and collecting the same transcript again restores a Run
/// that validate accepts, while the retired records beside them, which carry
/// `model_id` too, stay where they are.
#[test]
fn a_preview_run_with_model_id_is_recovered_by_collecting_its_requests_again() {
    let id = run(1);
    let root = temp("preview-model-id");
    let lines: Vec<String> = transcript(&id, "2.1.335")
        .unwrap()
        .iter()
        .map(|event| {
            let mut value = serde_json::to_value(event).unwrap();
            if value["event_type"] == "request_completed" {
                value["model_id"] = "anthropic/claude".into();
            }
            value.to_string()
        })
        .collect();
    let mut lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    lines.extend([OTEL_DELTA, OTEL_EVIDENCE, OTEL_READING]);
    earlier_run(&root, "demo", &id, true, &lines);
    let checked = validate_data_repo(&root).unwrap();
    // Each error names its file and line; only preview records are named.
    let named: Vec<usize> = checked
        .errors
        .iter()
        .filter(|e| e.contains("preview_record"))
        .map(|e| {
            let at = e.split(": ").next().unwrap();
            at.rsplit(':').next().unwrap().parse().unwrap()
        })
        .collect();
    assert_eq!(named.len(), 1, "{:?}", checked.errors);
    assert_eq!(checked.errors.len(), 1, "{:?}", checked.errors);
    let file = run_file(&root, "demo", &id);
    let kept: String = std::fs::read_to_string(&file)
        .unwrap()
        .lines()
        .enumerate()
        .filter(|(i, _)| !named.contains(&(i + 1)))
        .map(|(_, line)| {
            format!(
                "{line}
"
            )
        })
        .collect();
    std::fs::write(&file, kept).unwrap();
    let again = append(&root, "demo", &id, &transcript(&id, "2.1.335").unwrap()).unwrap();
    assert_eq!((again.written, again.skipped_duplicates), (1, 1));
    let checked = validate_data_repo(&root).unwrap();
    assert!(checked.errors.is_empty(), "{:?}", checked.errors);
    assert!(
        checked
            .notices
            .iter()
            .any(|n| n.contains("claude_code_otel")),
        "{:?}",
        checked.notices
    );
    let text = std::fs::read_to_string(&file).unwrap();
    for line in [OTEL_DELTA, OTEL_EVIDENCE, OTEL_READING] {
        assert!(text.contains(&line.replace("RUN", &id)));
    }
    let s = report(&root, "demo", &task(9));
    assert_eq!(requests(&s), 1);
    assert_eq!(s.observed_output_tokens, Some(9));
    assert_missing(&s);
    let _ = std::fs::remove_dir_all(&root);
}
