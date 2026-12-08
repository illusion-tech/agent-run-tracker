//! Cumulative counters: each Run's share depends only on upstream evidence,
//! never on import order, batches, cache reopening or file names.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::run_id::encode_run_id;
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    Provenance, RunRole,
};
use agent_run_tracker::store::TelemetryDb;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "art-counter-{label}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn started(run: &str, task: &str) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: format!("art_cli:{run}:run_started"),
        native_event_id: None,
        run_id: run.to_owned(),
        recorded_at_ms: Some(1),
        payload: EventPayload::RunStarted {
            parent_run_id: None,
            session_id: format!("sess_{run}"),
            task_id: Some(task.to_owned()),
            role: RunRole::Implementation,
            harness_id: "demo/test/cli".to_owned(),
            harness_version: "0".to_owned(),
            base_oid: None,
            service_tier: None,
            started_at_ms: 1,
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

/// One cumulative OTel reading of session S.
fn reading(run: &str, id: &str, at: Option<i64>, input: Option<u64>, output: u64) -> EventEnvelope {
    let at = at.map_or(String::new(), |ms| format!(r#","ended_at_ms":{ms}"#));
    let input = input.map_or(String::new(), |n| {
        format!(r#","uncached_input_tokens":{n},"cache_read_input_tokens":0,"cache_creation_input_tokens":0"#)
    });
    let line = format!(
        r#"{{"event_id":"{id}","session_id":"S","model":"claude","output_tokens":{output},"is_cumulative":true,"start_time_unix_nano":"1"{at}{input}}}"#
    );
    parse_claude_code_jsonl(run, "prod", None, false, &line)
        .unwrap()
        .remove(0)
}

fn runs() -> (String, String) {
    (
        encode_run_id(1_800_000_000_000, [1; 10]).unwrap(),
        encode_run_id(1_800_000_000_001, [2; 10]).unwrap(),
    )
}

/// Observed (input, output) of tasks `a` and `b` after projecting `batches`.
fn project(batches: &[Vec<EventEnvelope>], reopen: bool) -> [(Option<u64>, Option<u64>); 2] {
    let dir = temp("project");
    let path = dir.join("cache.sqlite");
    let (a, b) = runs();
    let mut db = TelemetryDb::open(&path).unwrap();
    db.ingest_events(&[started(&a, "a"), started(&b, "b")])
        .unwrap();
    for batch in batches {
        if reopen {
            db = TelemetryDb::open(&path).unwrap();
        }
        db.ingest_events(batch).unwrap();
    }
    let share = |task| {
        let summary = db.task_summary(task).unwrap();
        (
            summary.observed_input_tokens,
            summary.observed_output_tokens,
        )
    };
    let result = [share("a"), share("b")];
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

/// Every import shape of the same evidence gives every Run the same share.
fn assert_every_shape(events: &[EventEnvelope], expected: [(Option<u64>, Option<u64>); 2]) {
    let reversed: Vec<_> = events.iter().rev().cloned().collect();
    let singles: Vec<Vec<_>> = events.iter().map(|e| vec![e.clone()]).collect();
    let reversed_singles: Vec<Vec<_>> = singles.iter().rev().cloned().collect();
    for (shape, batches, reopen) in [
        ("once", vec![events.to_vec()], false),
        ("reversed", vec![reversed], false),
        ("batches", singles.clone(), false),
        ("reversed batches", reversed_singles.clone(), false),
        ("reopened", singles, true),
        ("reversed reopened", reversed_singles, true),
    ] {
        assert_eq!(project(&batches, reopen), expected, "{shape}");
    }
}

#[test]
fn equal_readings_belong_to_the_run_that_saw_them_first() {
    let (a, b) = runs();
    // B's identity sorts first, but A saw the reading earlier.
    let events = [
        reading(&a, "z-first", Some(100), Some(10), 5),
        reading(&b, "a-later", Some(200), Some(10), 5),
    ];
    assert_every_shape(&events, [(Some(10), Some(5)), (Some(0), Some(0))]);
}

#[test]
fn a_partly_disclosed_reading_keeps_its_upstream_place() {
    let (a, b) = runs();
    let events = [
        reading(&a, "z-first", Some(100), Some(10), 5),
        reading(&b, "a-later", Some(200), None, 7),
    ];
    // B omits input after A's reading: it proves no input, and may have
    // seen growth that no reading discloses.
    assert_every_shape(&events, [(Some(10), Some(5)), (Some(0), Some(2))]);
}

#[test]
fn growing_readings_order_themselves_without_timestamps() {
    let (a, b) = runs();
    let events = [
        reading(&a, "z-first", None, Some(10), 5),
        reading(&b, "a-later", None, Some(15), 7),
    ];
    assert_every_shape(&events, [(Some(10), Some(5)), (Some(5), Some(2))]);
}

#[test]
fn unordered_equal_readings_leave_the_share_unknown_and_uncertain() {
    let (a, b) = runs();
    let dir = temp("uncertain");
    let mut db = TelemetryDb::open(&dir.join("cache.sqlite")).unwrap();
    db.ingest_events(&[
        started(&a, "a"),
        started(&b, "b"),
        reading(&a, "first", None, Some(10), 5),
        reading(&b, "second", None, Some(10), 5),
    ])
    .unwrap();
    // Neither Run saw the value first: its growth is only bounded below by
    // zero, never split by record identity, and the full total stays unknown.
    for task in ["a", "b"] {
        let summary = db.task_summary(task).unwrap();
        assert_eq!(summary.observed_input_tokens, Some(0), "{task}");
        assert_eq!(summary.input_tokens, None, "{task}");
        assert!(summary.uncertain_coverage, "{task}");
    }
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn codex_model_or_effort_changes_do_not_split_the_thread_counter() {
    let (a, b) = runs();
    let log = |model: &str, effort: &str, input: u64, output: u64| {
        let at = input * 100;
        format!(
            "{}\n{{\"timestamp_ms\":{at},\"type\":\"turn.completed\",\"model\":\"{model}\",\"effort\":\"{effort}\",\"usage\":{{\"input_tokens\":{input},\"output_tokens\":{output}}}}}\n",
            r#"{"type":"thread.started","thread_id":"th"}"#,
        )
    };
    for (first, second) in [
        (("m1", "low"), ("m2", "low")),
        (("m1", "low"), ("m1", "high")),
    ] {
        let mut events = parse_codex_jsonl(
            &a,
            Some("e1"),
            "p",
            None,
            "0",
            &log(first.0, first.1, 10, 2),
        )
        .unwrap();
        events.extend(
            parse_codex_jsonl(
                &b,
                Some("e2"),
                "p",
                None,
                "0",
                &log(second.0, second.1, 15, 3),
            )
            .unwrap(),
        );
        assert_every_shape(&events, [(Some(10), Some(2)), (Some(5), Some(1))]);
    }
}

#[test]
fn library_writes_reject_old_versions_and_foreign_claims() {
    let root = temp("library");
    let (a, b) = runs();
    let mut old = started(&a, "a");
    old.schema_version = 1;
    let err = append_events_to_run_file(&root, "demo", "2026-12", &a, &[old.clone()]).unwrap_err();
    assert!(err.contains("unsupported_schema_version"), "{err}");

    // The projection rejects the whole batch before applying any of it.
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let err = db.ingest_events(&[started(&b, "b"), old]).unwrap_err();
    assert!(err.contains("unsupported_schema_version"), "{err}");
    assert_eq!(db.task_summary("b").unwrap().total_runs, 0);

    // One upstream record belongs to one Run in the whole data repository.
    let record = reading(&a, "E", Some(1), Some(1), 1);
    append_events_to_run_file(
        &root,
        "demo",
        "2026-12",
        &a,
        &[started(&a, "a"), record.clone()],
    )
    .unwrap();
    let mut moved = record;
    moved.run_id.clone_from(&b);
    let EventPayload::RequestCompleted { request_id, .. } = &mut moved.payload else {
        unreachable!()
    };
    *request_id = request_id.replace(&a, &b);
    let err = append_events_to_run_file(&root, "demo2", "2026-12", &b, &[started(&b, "b"), moved])
        .unwrap_err();
    assert!(err.contains("record_owned_by_other_run"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn later_anchor_evidence_is_kept_whatever_came_first() {
    let (a, _) = runs();
    let line = |session: Option<&str>| {
        let session = session.map_or(String::new(), |s| format!(r#","session_id":"{s}""#));
        let log = format!(
            r#"{{"event_id":"E","model":"claude","uncached_input_tokens":1,"output_tokens":1{session}}}"#
        );
        parse_claude_code_jsonl(&a, "prod", None, false, &log).unwrap()
    };
    for order in [[None, Some("S"), Some("T")], [Some("S"), None, Some("T")]] {
        let root = temp("evidence");
        let mut results = order.iter().map(|session| {
            append_events_to_run_file(&root, "demo", "2026-12", &a, &line(*session))
        });
        assert!(results.next().unwrap().is_ok());
        assert!(results.next().unwrap().is_ok());
        let err = results.next().unwrap().unwrap_err();
        assert!(err.contains("source_anchor_mismatch"), "{order:?}: {err}");
        let report = agent_run_tracker::validate::validate_data_repo(&root).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn a_result_alone_describes_the_same_record_as_the_full_log() {
    let (a, _) = runs();
    let init =
        r#"{"type":"system","subtype":"init","session_id":"S","timestamp":"2026-12-01T00:00:00Z"}"#;
    let result = r#"{"type":"result","uuid":"E","session_id":"S","duration_ms":10,"usage":{"input_tokens":3,"output_tokens":1}}"#;
    let full =
        parse_claude_code_jsonl(&a, "prod", None, false, &format!("{init}\n{result}\n")).unwrap();
    let alone = parse_claude_code_jsonl(&a, "prod", None, false, result).unwrap();
    assert!(full[0].same_record(&alone[0]));
}

/// One cumulative OTel reading of session S that discloses only the given
/// input categories: (uncached, cache read, cache write).
fn categories(
    run: &str,
    id: &str,
    at: i64,
    [uncached, read, write]: [Option<u64>; 3],
) -> EventEnvelope {
    let mut fields = String::new();
    for (name, value) in [
        ("uncached_input_tokens", uncached),
        ("cache_read_input_tokens", read),
        ("cache_creation_input_tokens", write),
    ] {
        if let Some(value) = value {
            fields.push_str(&format!(r#","{name}":{value}"#));
        }
    }
    let line = format!(
        r#"{{"event_id":"{id}","session_id":"S","model":"claude","output_tokens":0,"is_cumulative":true,"start_time_unix_nano":"1","ended_at_ms":{at}{fields}}}"#
    );
    parse_claude_code_jsonl(run, "prod", None, false, &line)
        .unwrap()
        .remove(0)
}

/// Observed and exact input of tasks `a` and `b`.
fn inputs(events: &[EventEnvelope]) -> [(Option<u64>, Option<u64>); 2] {
    let (a, b) = runs();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[started(&a, "a"), started(&b, "b")])
        .unwrap();
    db.ingest_events(events).unwrap();
    ["a", "b"].map(|task| {
        let s = db.task_summary(task).unwrap();
        (s.observed_input_tokens, s.input_tokens)
    })
}

#[test]
fn an_input_total_is_derived_after_attribution() {
    let (a, b) = runs();
    let first = [Some(10), None, None];
    let later = [Some(10), Some(5), Some(0)];
    // One Run sees both readings: every category is attributed, so the
    // partition proves the total.
    let same = [
        categories(&a, "A1", 100, first),
        categories(&a, "A2", 200, later),
    ];
    assert_eq!(inputs(&same)[0], (Some(15), Some(15)));
    // Two Runs: the later reading discloses cache categories that the
    // earlier one omitted, so Run B's first cache growth is a range. The
    // shares never prove more than the counter reached.
    let split = [
        categories(&a, "A1", 100, first),
        categories(&b, "B1", 200, later),
    ];
    let [(a_lower, a_exact), (b_lower, b_exact)] = inputs(&split);
    assert_eq!((a_lower, a_exact), (Some(10), None));
    assert_eq!(b_exact, None);
    assert!(a_lower.unwrap() + b_lower.unwrap_or(0) <= 15);
    // A later disclosure of zero is exact: the earlier reading omitted
    // categories that had not grown, so both shares are exact.
    let zero = [
        categories(&a, "A1", 100, first),
        categories(&b, "B1", 200, [Some(10), Some(0), Some(0)]),
    ];
    assert_eq!(inputs(&zero), [(Some(10), Some(10)), (Some(0), Some(0))]);
    // A reading of another Run that omits a category between two
    // disclosures of it may have seen that growth.
    let between = [
        categories(&a, "A1", 100, [Some(10), Some(0), Some(0)]),
        categories(&b, "B1", 150, [Some(10), None, Some(0)]),
        categories(&a, "A2", 200, [Some(10), Some(5), Some(0)]),
    ];
    assert_eq!(inputs(&between), [(Some(10), None), (Some(0), None)]);
    // After the window it saw nothing of that growth.
    let after = [
        categories(&a, "A1", 100, [Some(10), Some(0), Some(0)]),
        categories(&a, "A2", 200, [Some(10), Some(5), Some(0)]),
        categories(&b, "B1", 250, [Some(10), Some(5), Some(0)]),
    ];
    assert_eq!(inputs(&after), [(Some(15), Some(15)), (Some(0), Some(0))]);
}

#[test]
fn derived_input_shares_never_exceed_the_counter() {
    let (a, b) = runs();
    let mut seed = 0x2545_f491_4f6c_dd1du64;
    let mut next = |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    for case in 0..150 {
        let mut totals = [0u64; 3];
        let mut events = Vec::new();
        for i in 0..1 + next(5) {
            for total in &mut totals {
                *total += next(4);
            }
            let disclosed = next(8);
            let shown = std::array::from_fn(|k| (disclosed >> k & 1 == 1).then_some(totals[k]));
            let run = if next(2) == 0 { &a } else { &b };
            events.push(categories(
                run,
                &format!("R{i}"),
                100 * (i as i64 + 1),
                shown,
            ));
        }
        let reached: u64 = totals.iter().sum();
        let proven: u64 = inputs(&events)
            .iter()
            .map(|(lower, _)| lower.unwrap_or(0))
            .sum();
        assert!(proven <= reached, "case {case}: {proven} > {reached}");
    }
}

#[test]
fn cumulative_otel_readings_of_one_message_are_separate_observations() {
    let (a, _) = runs();
    let reading = |output: u64, at: i64| {
        format!(
            r#"{{"message_id":"M","session_id":"S","model":"claude","ended_at_ms":{at},"output_tokens":{output},"is_cumulative":true,"start_time_unix_nano":"1"}}"#
        )
    };
    let log = format!("{}\n{}\n", reading(3, 100), reading(5, 200));
    let events = parse_claude_code_jsonl(&a, "prod", None, false, &log).unwrap();
    assert_eq!(events.len(), 2);
    assert_ne!(events[0].ingest_event_id, events[1].ingest_event_id);
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[started(&a, "a")]).unwrap();
    db.ingest_events(&events).unwrap();
    assert_eq!(
        db.task_summary("a").unwrap().observed_output_tokens,
        Some(5)
    );
}

#[test]
fn one_upstream_message_belongs_to_one_run() {
    let (a, b) = runs();
    let root = temp("message");
    let delta = |run: &str, id: &str| {
        let log = format!(
            r#"{{"event_id":"{id}","message_id":"M","session_id":"S","model":"claude","uncached_input_tokens":3,"output_tokens":2}}"#
        );
        parse_claude_code_jsonl(run, "prod", None, false, &log).unwrap()
    };
    // Parallel tool records of one message stay within one Run.
    let mut both = delta(&a, "e1");
    both.extend(delta(&a, "e2"));
    append_events_to_run_file(&root, "demo", "2026-12", &a, &both).unwrap();
    let err =
        append_events_to_run_file(&root, "demo", "2026-12", &b, &delta(&b, "e3")).unwrap_err();
    assert!(err.contains("record_owned_by_other_run"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_failed_batch_projects_nothing_and_can_be_retried() {
    let (a, _) = runs();
    let dir = temp("atomic");
    let path = dir.join("cache.sqlite");
    let good = reading(&a, "first", Some(100), Some(10), 5);
    let fixed = reading(&a, "second", Some(200), Some(15), 7);
    let mut broken = fixed.clone();
    if let EventPayload::RequestCompleted { counter_stream, .. } = &mut broken.payload {
        *counter_stream = None;
    }
    {
        let mut db = TelemetryDb::open(&path).unwrap();
        db.ingest_events(&[started(&a, "a")]).unwrap();
        assert!(db.ingest_events(&[good.clone(), broken]).is_err());
        let summary = db.task_summary("a").unwrap();
        assert_eq!(summary.observed_input_tokens, None);
        assert_eq!(summary.observed_output_tokens, None);
    }
    // After reopening, the retry is not mistaken for a duplicate of a
    // half-applied batch and matches a fresh projection.
    let mut db = TelemetryDb::open(&path).unwrap();
    assert_eq!(db.ingest_events(&[good.clone(), fixed.clone()]).unwrap(), 2);
    let mut fresh = TelemetryDb::open_in_memory().unwrap();
    fresh
        .ingest_events(&[started(&a, "a"), good, fixed])
        .unwrap();
    let retried = db.task_summary("a").unwrap();
    assert_eq!(retried, fresh.task_summary("a").unwrap());
    assert_eq!(retried.observed_input_tokens, Some(15));
    assert_eq!(retried.observed_output_tokens, Some(7));
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_finalized_tail_after_an_earlier_result_counts_once() {
    let (a, _) = runs();
    let first = r#"{"type":"assistant","uuid":"U1","session_id":"S","message":{"id":"M1","model":"claude","usage":{"input_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":2}}}"#;
    let result = r#"{"type":"result","uuid":"R1","session_id":"S","usage":{"input_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":2}}"#;
    let tail = r#"{"type":"assistant","uuid":"U2","session_id":"S","message":{"id":"M2","model":"claude","usage":{"input_tokens":4,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":3}}}"#;
    let prefix = format!(
        "{first}
{result}
"
    );
    let whole = format!(
        "{prefix}{tail}
"
    );
    let parse =
        |log: &str, finalize| parse_claude_code_jsonl(&a, "prod", None, finalize, log).unwrap();
    // Requests in the Run file: identity, uncached input and output (Claude Code discloses no input total).
    let observed = |root: &std::path::Path| {
        let file = root.join(format!("data/v1/repos/demo/runs/2026-12/{a}.jsonl"));
        let mut requests: Vec<(String, Option<u64>, Option<u64>)> = std::fs::read_to_string(file)
            .unwrap()
            .lines()
            .filter_map(|line| {
                let event: EventEnvelope = serde_json::from_str(line).unwrap();
                match event.payload {
                    EventPayload::RequestCompleted { usage, .. } => Some((
                        event.ingest_event_id,
                        usage.uncached_input_tokens,
                        usage.output_tokens,
                    )),
                    _ => None,
                }
            })
            .collect();
        requests.sort();
        requests
    };
    let append = |root: &std::path::Path, events: &[EventEnvelope]| {
        append_events_to_run_file(root, "demo", "2026-12", &a, events)
            .unwrap()
            .written
    };
    // The whole file at once.
    let once = temp("finalize-once");
    append(&once, &[started(&a, "a")]);
    assert_eq!(append(&once, &parse(&whole, true)), 3);
    // The prefix first, then the grown file, then a replay.
    let grown = temp("finalize-grown");
    append(&grown, &[started(&a, "a")]);
    assert_eq!(append(&grown, &parse(&prefix, false)), 2);
    assert_eq!(append(&grown, &parse(&whole, true)), 1);
    assert_eq!(append(&grown, &parse(&whole, true)), 0);
    let usage: Vec<_> = observed(&once)
        .into_iter()
        .map(|(_, i, o)| (i, o))
        .collect();
    // The earlier turn and its message, each once, and the observed tail
    // once.
    assert_eq!(usage.len(), 3);
    assert_eq!(
        usage.iter().filter(|u| **u == (Some(10), Some(2))).count(),
        2
    );
    assert!(usage.contains(&(Some(4), Some(3))));
    assert_eq!(observed(&grown), observed(&once));
    assert!(parse(&whole, true).iter().any(|ev| matches!(
        &ev.payload,
        EventPayload::RequestCompleted { provenance, .. }
            if provenance.completeness == Completeness::Partial
    )));
    // The task report keeps both turns, whichever way they were imported:
    // 14 input and 5 output observed, with the tail still partial.
    let mut batch = TelemetryDb::open_in_memory().unwrap();
    batch.ingest_events(&[started(&a, "a")]).unwrap();
    batch.ingest_events(&parse(&prefix, false)).unwrap();
    batch.ingest_events(&parse(&whole, true)).unwrap();
    let mut reports = vec![("batches", batch.task_summary("a").unwrap())];
    for (label, root) in [("whole file", &once), ("grown file", &grown)] {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.load_repo_dir(&root.join("data/v1/repos/demo")).unwrap();
        reports.push((label, db.task_summary("a").unwrap()));
    }
    for (label, summary) in &reports {
        assert_eq!(summary.observed_input_tokens, Some(14), "{label}");
        assert_eq!(summary.observed_output_tokens, Some(5), "{label}");
        assert!(summary.uncertain_coverage, "{label}");
        assert!(
            summary
                .coverage_warnings
                .iter()
                .any(|w| w.contains("missing_result_event")),
            "{label}: {:?}",
            summary.coverage_warnings
        );
        assert_eq!(summary.input_tokens, Some(14), "{label}");
        assert_eq!(summary.output_tokens, Some(5), "{label}");
    }
    let _ = std::fs::remove_dir_all(&once);
    let _ = std::fs::remove_dir_all(&grown);
}

#[test]
fn a_cumulative_reading_does_not_hide_a_request_of_the_same_message() {
    let (a, _) = runs();
    let cumulative = parse_claude_code_jsonl(
        &a,
        "prod",
        None,
        false,
        r#"{"message_id":"M","session_id":"S","model":"claude","ended_at_ms":100,"output_tokens":5,"is_cumulative":true,"start_time_unix_nano":"1"}"#,
    )
    .unwrap();
    let request = parse_claude_code_jsonl(
        &a,
        "prod",
        None,
        false,
        r#"{"event_id":"e1","message_id":"M","session_id":"S","model":"claude","uncached_input_tokens":3,"output_tokens":2}"#,
    )
    .unwrap();
    for batches in [
        [cumulative.clone(), request.clone()],
        [request.clone(), cumulative.clone()],
    ] {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[started(&a, "a")]).unwrap();
        for batch in batches {
            db.ingest_events(&batch).unwrap();
        }
        let summary = db.task_summary("a").unwrap();
        assert_eq!(summary.observed_input_tokens, Some(3));
        assert_eq!(summary.observed_output_tokens, Some(7));
    }
}

#[test]
fn a_context_reading_becomes_local_when_its_run_is_projected() {
    let (a, b) = runs();
    let root = temp("promote");
    let first = reading(&a, "first", Some(100), Some(10), 5);
    let later = reading(&b, "later", Some(200), Some(15), 7);
    append_events_to_run_file(&root, "demo", "2026-12", &a, &[started(&a, "a"), first]).unwrap();
    append_events_to_run_file(
        &root,
        "other",
        "2026-12",
        &b,
        &[started(&b, "b"), later.clone()],
    )
    .unwrap();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&root.join("data/v1/repos/demo")).unwrap();
    assert_eq!(
        db.task_summary("a").unwrap().observed_input_tokens,
        Some(10)
    );
    // The reading of `other` set a baseline above; now its Run is reported.
    db.ingest_events(&[started(&b, "b"), later]).unwrap();
    let summary = db.task_summary("b").unwrap();
    assert_eq!(summary.observed_input_tokens, Some(5));
    assert_eq!(summary.observed_output_tokens, Some(2));
    let _ = std::fs::remove_dir_all(&root);
}

fn append_events_to_run_file(
    root: &std::path::Path,
    repo: &str,
    month: &str,
    run_id: &str,
    events: &[agent_run_tracker::schema::EventEnvelope],
) -> Result<agent_run_tracker::write::CommitReport, String> {
    agent_run_tracker::write::DataRepo::new(root)
        .append(
            agent_run_tracker::write::RunRef {
                repo,
                month,
                run_id,
            },
            events,
        )
        .map_err(String::from)
}

/// A cumulative OTel reading of session S that marks a missing initial
/// baseline.
fn reading_without_baseline(
    run: &str,
    id: &str,
    at: i64,
    input: u64,
    output: u64,
) -> EventEnvelope {
    let line = format!(
        r#"{{"event_id":"{id}","session_id":"S","model":"claude","ended_at_ms":{at},"uncached_input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{output},"is_cumulative":true,"start_time_unix_nano":"1","missing_initial_baseline":true}}"#
    );
    parse_claude_code_jsonl(run, "prod", None, false, &line)
        .unwrap()
        .remove(0)
}

#[test]
fn a_fresh_start_does_not_depend_on_record_spelling() {
    let (a, _) = runs();
    // Two readings of one value at one time: one starts from zero, the other
    // misses its baseline. Swapping their native IDs changes nothing.
    for (fresh, unseen) in [("a", "b"), ("b", "a")] {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[
            started(&a, "a"),
            reading(&a, fresh, Some(100), Some(10), 2),
            reading_without_baseline(&a, unseen, 100, 10, 2),
        ])
        .unwrap();
        let summary = db.task_summary("a").unwrap();
        assert_eq!(summary.observed_input_tokens, Some(10), "{fresh}");
        assert_eq!(summary.observed_output_tokens, Some(2), "{fresh}");
        assert_eq!(summary.input_tokens, Some(10), "{fresh}");
        assert_eq!(summary.output_tokens, Some(2), "{fresh}");
    }
}

#[test]
fn a_time_order_contradicting_the_values_leaves_ranges() {
    let (a, b) = runs();
    // A reports 10/1 at 200 ms, B reports 15/2 at 100 ms: time and the
    // monotonic value disagree, so neither Run's growth is proven.
    let events = [
        started(&a, "a"),
        started(&b, "b"),
        reading(&a, "A", Some(200), Some(10), 1),
        reading(&b, "B", Some(100), Some(15), 2),
    ];
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&events).unwrap();
    for task in ["a", "b"] {
        let summary = db.task_summary(task).unwrap();
        assert_eq!(summary.input_tokens, None, "{task}");
        assert_eq!(summary.output_tokens, None, "{task}");
        assert_eq!(summary.observed_input_tokens, Some(0), "{task}");
        assert_eq!(summary.observed_output_tokens, Some(0), "{task}");
        assert!(summary.uncertain_coverage, "{task}");
        assert!(
            summary
                .coverage_warnings
                .iter()
                .any(|w| w.contains("counter_order_conflict")),
            "{task}: {:?}",
            summary.coverage_warnings
        );
    }
}

#[test]
fn a_persistent_projection_follows_the_current_context_files() {
    let (a, b) = runs();
    let root = temp("context-switch");
    let cache = root.join("cache.sqlite");
    let data = temp("context-switch-data");
    append_events_to_run_file(
        &data,
        "other",
        "2026-12",
        &a,
        &[
            started(&a, "a"),
            reading(&a, "first", Some(100), Some(10), 5),
        ],
    )
    .unwrap();
    append_events_to_run_file(
        &data,
        "demo",
        "2026-12",
        &b,
        &[
            started(&b, "b"),
            reading(&b, "later", Some(200), Some(15), 7),
        ],
    )
    .unwrap();
    let demo = data.join("data/v1/repos/demo");
    let share = |db: &TelemetryDb| {
        let summary = db.task_summary("b").unwrap();
        (
            summary.observed_input_tokens,
            summary.observed_output_tokens,
        )
    };
    {
        let mut db = TelemetryDb::open(&cache).unwrap();
        db.load_repo_dir(&demo).unwrap();
        assert_eq!(share(&db), (Some(5), Some(2)));
    }
    // The context of the other repository leaves the working tree.
    std::fs::remove_dir_all(data.join("data/v1/repos/other")).unwrap();
    let mut db = TelemetryDb::open(&cache).unwrap();
    db.load_repo_dir(&demo).unwrap();
    let mut fresh = TelemetryDb::open_in_memory().unwrap();
    fresh.load_repo_dir(&demo).unwrap();
    assert_eq!(share(&db), (Some(15), Some(7)));
    assert_eq!(
        db.task_summary("b").unwrap(),
        fresh.task_summary("b").unwrap()
    );
    drop(db);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data);
}

#[cfg(unix)]
#[test]
fn unreadable_context_keeps_readable_evidence_and_leaves_a_lower_bound() {
    use std::os::unix::fs::PermissionsExt;
    let (a, b) = runs();
    let data = temp("context-unreadable");
    append_events_to_run_file(
        &data,
        "other",
        "2026-12",
        &a,
        &[
            started(&a, "a"),
            reading(&a, "first", Some(100), Some(10), 5),
        ],
    )
    .unwrap();
    append_events_to_run_file(
        &data,
        "demo",
        "2026-12",
        &b,
        &[
            started(&b, "b"),
            reading(&b, "later", Some(200), Some(15), 7),
        ],
    )
    .unwrap();
    let repos = data.join("data/v1/repos");
    let summary = || {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.load_repo_dir(&repos.join("demo")).unwrap();
        db.task_summary("b").unwrap()
    };
    let readable = summary();
    assert_eq!(readable.input_tokens, Some(5));
    assert_eq!(readable.observed_input_tokens, Some(5));
    let assert_lower_bound = |label: &str| {
        let summary = summary();
        assert_eq!(summary.input_tokens, None, "{label}");
        assert_eq!(summary.output_tokens, None, "{label}");
        assert_eq!(summary.observed_input_tokens, Some(0), "{label}");
        assert_eq!(summary.observed_output_tokens, Some(0), "{label}");
        assert!(summary.uncertain_coverage, "{label}");
        assert!(
            summary
                .coverage_warnings
                .iter()
                .any(|w| w.contains("external_baseline_unavailable")),
            "{label}: {:?}",
            summary.coverage_warnings
        );
    };
    let chmod = |path: &std::path::Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    // The file holding the predecessor cannot be read.
    let predecessor = repos.join(format!("other/runs/2026-12/{a}.jsonl"));
    chmod(&predecessor, 0o000);
    let skipped = std::fs::read(&predecessor).is_err();
    if skipped {
        assert_lower_bound("predecessor unreadable");
    }
    chmod(&predecessor, 0o644);
    // Only an unrelated month directory cannot be read: the predecessor still
    // bounds the growth, which an unseen reading may share.
    let unrelated = repos.join("third/runs/2026-11");
    std::fs::create_dir_all(&unrelated).unwrap();
    chmod(&unrelated, 0o000);
    if std::fs::read_dir(&unrelated).is_err() {
        assert_lower_bound("unrelated directory unreadable");
    }
    chmod(&unrelated, 0o755);
    assert_eq!(summary(), readable);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn every_entry_rejects_a_counter_record_of_the_wrong_shape() {
    let (a, _) = runs();
    let first = reading(&a, "first", Some(100), Some(10), 2);
    let second = reading(&a, "second", Some(200), Some(15), 3);
    let mut cleared = second.clone();
    let mut moved = second.clone();
    if let EventPayload::RequestCompleted { counter_stream, .. } = &mut cleared.payload {
        *counter_stream = None;
    }
    if let EventPayload::RequestCompleted {
        counter_stream: Some(stream),
        ..
    } = &mut moved.payload
    {
        stream.owner_id = "another_owner".to_owned();
    }
    for (label, broken) in [("cleared", cleared), ("owner", moved)] {
        // The writer.
        let root = temp("shape");
        append_events_to_run_file(
            &root,
            "demo",
            "2026-12",
            &a,
            &[started(&a, "a"), first.clone()],
        )
        .unwrap();
        let err =
            append_events_to_run_file(&root, "demo", "2026-12", &a, std::slice::from_ref(&broken))
                .unwrap_err();
        assert!(err.contains("counter_stream_shape"), "{label}: {err}");
        // Validation of a public file that holds the record.
        let file = root.join(format!("data/v1/repos/demo/runs/2026-12/{a}.jsonl"));
        let mut text = std::fs::read_to_string(&file).unwrap();
        text.push_str(&serde_json::to_string(&broken).unwrap());
        text.push('\n');
        std::fs::write(&file, text).unwrap();
        let report = agent_run_tracker::validate::validate_data_repo(&root).unwrap();
        assert!(
            report
                .errors
                .iter()
                .any(|e| e.contains("counter_stream_shape")),
            "{label}: {:?}",
            report.errors
        );
        // The projection, from a batch and from the business repository.
        let mut db = TelemetryDb::open_in_memory().unwrap();
        let err = db
            .ingest_events(&[started(&a, "a"), first.clone(), broken])
            .unwrap_err();
        assert!(err.contains("counter_stream_shape"), "{label}: {err}");
        assert!(
            db.load_repo_dir(&root.join("data/v1/repos/demo"))
                .unwrap_err()
                .contains("counter_stream_shape"),
            "{label}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// Attribution time at doubling sizes, for an ordered stream and for one
/// whose times run backwards in blocks. Run with
/// `cargo test --release --test counter_projection -- --ignored --nocapture`.
#[test]
#[ignore = "timing comparison, run by hand in release"]
fn attribution_scales_near_linearly() {
    use agent_run_tracker::counter::{Reading, attribute};
    use agent_run_tracker::schema::NormalizedUsage;
    let runs = ["run_a", "run_b"];
    // Ordered, blocks running backwards, and every other reading omitting
    // input while the other Run discloses its growth.
    for (interleaved, sparse) in [(false, false), (true, false), (false, true)] {
        let mut last = None;
        for size in [32_000usize, 64_000, 128_000] {
            let ids: Vec<String> = (0..size).map(|i| format!("r{i:06}")).collect();
            let usage: Vec<NormalizedUsage> = (0..size)
                .map(|i| NormalizedUsage {
                    input_tokens: (!sparse || i % 2 == 0).then_some(i as u64 + 1),
                    output_tokens: Some(i as u64 + 1),
                    ..Default::default()
                })
                .collect();
            let readings: Vec<Reading<'_>> = (0..size)
                .map(|i| Reading {
                    id: &ids[i],
                    run_id: runs[i % 2],
                    // Blocks of 16 readings whose times run backwards.
                    order_ms: Some(if interleaved {
                        (i - i % 16 + (15 - i % 16)) as i64
                    } else {
                        i as i64
                    }),
                    fresh: true,
                    usage: &usage[i],
                })
                .collect();
            // The fastest of three runs, so one slow run does not decide.
            let mut elapsed = std::time::Duration::MAX;
            let mut shares = Vec::new();
            for _ in 0..3 {
                let start = std::time::Instant::now();
                shares = attribute(&readings, false);
                elapsed = elapsed.min(start.elapsed());
            }
            assert_eq!(shares.len(), size);
            if sparse {
                // Each input growth may have been seen by the other Run's
                // omitting reading before it: no input share is exact, and
                // the proven bounds never exceed the counter.
                let lower: u64 = shares.iter().filter_map(|s| s.lower().input_tokens).sum();
                assert!(lower <= size as u64);
                assert!(
                    shares
                        .iter()
                        .skip(1)
                        .all(|s| s.exact().input_tokens.is_none())
                );
            }
            eprintln!("interleaved={interleaved} sparse={sparse} size={size}: {elapsed:?}");
            if let Some(previous) = last {
                assert!(elapsed < previous * 4, "{previous:?} -> {elapsed:?}");
            }
            last = Some(elapsed);
        }
    }
}
