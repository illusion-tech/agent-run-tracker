//! Cumulative counters: each Run's share depends only on upstream evidence,
//! never on import order, batches, cache reopening or file names.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::run_id::encode_run_id;
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    Provenance, RunRole,
};
use agent_run_tracker::store::TelemetryDb;
use support::{declare, linked, task};

mod support;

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

fn started(run: &str) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: format!("art_cli:{run}:run_started"),
        native_event_id: None,
        run_id: run.to_owned(),
        recorded_at_ms: Some(1),
        payload: EventPayload::RunStarted {
            parent_run_id: None,
            role: RunRole::Implementation,
            harness_id: "openai/codex/cli".to_owned(),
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

/// One cumulative Codex reading of thread S, as execution `id` reports it;
/// without `at` it states no time, without `input` no input.
fn reading(run: &str, id: &str, at: Option<i64>, input: Option<u64>, output: u64) -> EventEnvelope {
    let at = at.map_or(String::new(), |ms| format!(r#""timestamp_ms":{ms},"#));
    let input = input.map_or(String::new(), |n| format!(r#""input_tokens":{n},"#));
    let log = format!(
        "{}
{{{at}\"type\":\"turn.completed\",\"model\":\"m\",\"usage\":{{{input}\"output_tokens\":{output}}}}}
",
        r#"{"type":"thread.started","thread_id":"S"}"#
    );
    parse_codex_jsonl(run, Some(id), "prod", None, "1", &log)
        .unwrap()
        .remove(0)
}

fn runs() -> (String, String) {
    (
        encode_run_id(1_800_000_000_000, [1; 10]).unwrap(),
        encode_run_id(1_800_000_000_001, [2; 10]).unwrap(),
    )
}

#[test]
fn cli_counters_cannot_prove_remote_compaction_coverage() {
    let (id, _) = runs();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    // CLI 0.179.0 produced this same reading with and without remote compaction.
    db.ingest_events(&[
        started(&id),
        linked(&id, &task(1)),
        reading(&id, "origin", Some(1), Some(0), 0),
        reading(&id, "exec", Some(10), Some(28200), 136),
    ])
    .unwrap();
    let summary = db.task_summary(&task(1)).unwrap();
    assert_eq!(summary.observed_input_tokens, Some(28200));
    assert_eq!(summary.observed_output_tokens, Some(136));
    assert_eq!(summary.total_tokens, None);
    assert_eq!(summary.cumulative_turn_snapshots, 2);
    assert!(!summary.request_count_known);
    assert_eq!(
        summary.runs[0].gap_reason.as_deref(),
        Some("codex_compaction_unverified")
    );
}

/// Observed (input, output) of tasks `a` and `b` after projecting `batches`.
fn project(batches: &[Vec<EventEnvelope>], reopen: bool) -> [(Option<u64>, Option<u64>); 2] {
    let dir = temp("project");
    let path = dir.join("cache.sqlite");
    let (a, b) = runs();
    let mut db = TelemetryDb::open(&path).unwrap();
    db.ingest_events(&[
        started(&a),
        linked(&a, &task(1)),
        started(&b),
        linked(&b, &task(2)),
        // Test growth and ordering from an observed zero, independent of
        // whether an arbitrary first positive reading has an origin.
        reading(&a, "origin", Some(0), Some(0), 0),
    ])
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
    let result = [share(&task(1)), share(&task(2))];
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
        started(&a),
        linked(&a, &task(1)),
        started(&b),
        linked(&b, &task(2)),
        reading(&a, "first", None, Some(10), 5),
        reading(&b, "second", None, Some(10), 5),
    ])
    .unwrap();
    // Neither Run saw the value first: its growth is only bounded below by
    // zero, never split by record identity, and the full total stays unknown.
    for task in [task(1), task(2)] {
        let summary = db.task_summary(&task).unwrap();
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
        assert_every_shape(&events, [(Some(0), Some(0)), (Some(5), Some(1))]);
    }
}

#[test]
fn library_writes_reject_old_versions_and_foreign_claims() {
    let root = temp("library");
    let (a, b) = runs();
    let mut old = started(&a);
    old.schema_version = 1;
    let err = append_events_to_run_file(&root, "demo", "2026-12", &a, &[old.clone()]).unwrap_err();
    assert!(err.contains("unsupported_schema_version"), "{err}");

    // The projection rejects the whole batch before applying any of it.
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let err = db
        .ingest_events(&[started(&b), linked(&b, &task(2)), old])
        .unwrap_err();
    assert!(err.contains("unsupported_schema_version"), "{err}");
    assert_eq!(db.task_summary(&task(2)).unwrap().total_runs, 0);

    // One upstream record belongs to one Run in the whole data repository.
    let record = reading(&a, "E", Some(1), Some(1), 1);
    append_events_to_run_file(
        &root,
        "demo",
        "2026-12",
        &a,
        &[started(&a), linked(&a, &task(1)), record.clone()],
    )
    .unwrap();
    let mut moved = record;
    moved.run_id.clone_from(&b);
    let EventPayload::RequestCompleted { request_id, .. } = &mut moved.payload else {
        unreachable!()
    };
    *request_id = request_id.replace(&a, &b);
    let err = append_events_to_run_file(
        &root,
        "demo2",
        "2026-12",
        &b,
        &[started(&b), linked(&b, &task(2)), moved],
    )
    .unwrap_err();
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
        db.ingest_events(&[started(&a), linked(&a, &task(1))])
            .unwrap();
        assert!(db.ingest_events(&[good.clone(), broken]).is_err());
        let summary = db.task_summary(&task(1)).unwrap();
        assert_eq!(summary.observed_input_tokens, None);
        assert_eq!(summary.observed_output_tokens, None);
    }
    // After reopening, the retry is not mistaken for a duplicate of a
    // half-applied batch and matches a fresh projection.
    let mut db = TelemetryDb::open(&path).unwrap();
    assert_eq!(db.ingest_events(&[good.clone(), fixed.clone()]).unwrap(), 2);
    let mut fresh = TelemetryDb::open_in_memory().unwrap();
    fresh
        .ingest_events(&[started(&a), linked(&a, &task(1)), good, fixed])
        .unwrap();
    let retried = db.task_summary(&task(1)).unwrap();
    assert_eq!(retried, fresh.task_summary(&task(1)).unwrap());
    assert_eq!(retried.observed_input_tokens, Some(5));
    assert_eq!(retried.observed_output_tokens, Some(2));
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_context_reading_becomes_local_when_its_run_is_projected() {
    let (a, b) = runs();
    let root = temp("promote");
    let first = reading(&a, "first", Some(100), Some(10), 5);
    let later = reading(&b, "later", Some(200), Some(15), 7);
    append_events_to_run_file(
        &root,
        "demo",
        "2026-12",
        &a,
        &[started(&a), linked(&a, &task(1)), first],
    )
    .unwrap();
    append_events_to_run_file(
        &root,
        "other",
        "2026-12",
        &b,
        &[started(&b), linked(&b, &task(2)), later.clone()],
    )
    .unwrap();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&root.join("data/v1/repos/demo")).unwrap();
    assert_eq!(
        db.task_summary(&task(1)).unwrap().observed_input_tokens,
        Some(0)
    );
    // The reading of `other` set a baseline above; now its Run is reported.
    db.ingest_events(&[started(&b), linked(&b, &task(2)), later])
        .unwrap();
    let summary = db.task_summary(&task(2)).unwrap();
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
    declare(root, repo);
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

/// A cumulative Codex reading of thread S that marks a missing initial
/// baseline.
fn reading_without_baseline(
    run: &str,
    id: &str,
    at: i64,
    input: u64,
    output: u64,
) -> EventEnvelope {
    let log = format!(
        "{}
{{\"timestamp_ms\":{at},\"type\":\"turn.completed\",\"model\":\"m\",\"missing_initial_baseline\":true,\"usage\":{{\"input_tokens\":{input},\"output_tokens\":{output}}}}}
",
        r#"{"type":"thread.started","thread_id":"S"}"#
    );
    parse_codex_jsonl(run, Some(id), "prod", None, "1", &log)
        .unwrap()
        .remove(0)
}

#[test]
fn a_missing_origin_does_not_depend_on_record_spelling() {
    let (a, _) = runs();
    // An unlabeled reading cannot vouch for a second reading of the same value.
    for (fresh, unseen) in [("a", "b"), ("b", "a")] {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[
            started(&a),
            linked(&a, &task(1)),
            reading(&a, fresh, Some(100), Some(10), 2),
            reading_without_baseline(&a, unseen, 100, 10, 2),
        ])
        .unwrap();
        let summary = db.task_summary(&task(1)).unwrap();
        assert_eq!(summary.observed_input_tokens, Some(0), "{fresh}");
        assert_eq!(summary.observed_output_tokens, Some(0), "{fresh}");
        assert_eq!(summary.input_tokens, None, "{fresh}");
        assert_eq!(summary.output_tokens, None, "{fresh}");
    }
}

#[test]
fn a_time_order_contradicting_the_values_leaves_ranges() {
    let (a, b) = runs();
    // A reports 10/1 at 200 ms, B reports 15/2 at 100 ms: time and the
    // monotonic value disagree, so neither Run's growth is proven.
    let events = [
        started(&a),
        linked(&a, &task(1)),
        started(&b),
        linked(&b, &task(2)),
        reading(&a, "A", Some(200), Some(10), 1),
        reading(&b, "B", Some(100), Some(15), 2),
    ];
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&events).unwrap();
    for task in [task(1), task(2)] {
        let summary = db.task_summary(&task).unwrap();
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
            started(&a),
            linked(&a, &task(1)),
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
            started(&b),
            linked(&b, &task(2)),
            reading(&b, "later", Some(200), Some(15), 7),
        ],
    )
    .unwrap();
    let demo = data.join("data/v1/repos/demo");
    let share = |db: &TelemetryDb| {
        let summary = db.task_summary(&task(2)).unwrap();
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
    assert_eq!(share(&db), (Some(0), Some(0)));
    assert_eq!(
        db.task_summary(&task(2)).unwrap(),
        fresh.task_summary(&task(2)).unwrap()
    );
    drop(db);
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&data);
}

#[test]
fn a_context_candidate_blocks_the_joint_total_until_it_is_known_to_be_later() {
    let (a, b) = runs();
    let c = encode_run_id(1_800_000_000_002, [3; 10]).unwrap();
    let data = temp("context-candidates");
    let origin = encode_run_id(1_800_000_000_010, [9; 10]).unwrap();
    append_events_to_run_file(
        &data,
        "demo",
        "2026-12",
        &origin,
        &[
            started(&origin),
            reading(&origin, "origin", Some(1), Some(0), 0),
        ],
    )
    .unwrap();
    for (id, exec) in [(&a, "a"), (&b, "b")] {
        append_events_to_run_file(
            &data,
            "demo",
            "2026-12",
            id,
            &[
                started(id),
                linked(id, &task(1)),
                reading(id, exec, Some(10), Some(2), 1),
            ],
        )
        .unwrap();
    }
    let local = data.join("data/v1/repos/demo");
    let db_path = data.join("cache.sqlite");
    let query = || {
        let mut db = TelemetryDb::open(&db_path).unwrap();
        db.load_repo_dir(&local).unwrap();
        db.task_summary(&task(1)).unwrap()
    };
    let joint = query();
    assert_eq!(
        (joint.observed_input_tokens, joint.observed_output_tokens),
        (Some(2), Some(1))
    );
    assert_eq!(joint.total_tokens, None);
    append_events_to_run_file(
        &data,
        "other",
        "2026-12",
        &c,
        &[started(&c), reading(&c, "c", None, Some(2), 1)],
    )
    .unwrap();
    let excluded = query();
    assert_eq!(
        (
            excluded.observed_input_tokens,
            excluded.observed_output_tokens
        ),
        (Some(0), Some(0))
    );
    assert_eq!(
        (
            excluded.input_tokens,
            excluded.output_tokens,
            excluded.total_tokens
        ),
        (None, None, None)
    );
    let file = data.join(format!("data/v1/repos/other/runs/2026-12/{c}.jsonl"));
    // The visible Runs alone do not suffice when the other file is
    // unreadable or contains an invalid counter observation.
    let mut broken = reading(&c, "c", Some(20), Some(2), 1);
    if let EventPayload::RequestCompleted { counter_stream, .. } = &mut broken.payload {
        *counter_stream = None;
    }
    for (text, reason) in [
        ("{".to_owned(), "external_baseline_unavailable"),
        (
            serde_json::to_string(&broken).unwrap(),
            "invalid_context_reading",
        ),
    ] {
        std::fs::write(&file, text).unwrap();
        let partial = query();
        assert!(partial.coverage_warnings.iter().any(|w| w.contains(reason)));
        assert_eq!(
            (
                partial.observed_input_tokens,
                partial.observed_output_tokens
            ),
            (Some(0), Some(0))
        );
        assert_eq!(
            (
                partial.input_tokens,
                partial.output_tokens,
                partial.total_tokens
            ),
            (None, None, None)
        );
    }
    let mut later = String::new();
    for e in [started(&c), reading(&c, "c", Some(20), Some(2), 1)] {
        later.push_str(&serde_json::to_string(&e).unwrap());
        later.push('\n');
    }
    std::fs::write(file, later).unwrap();
    let joint = query();
    assert_eq!(
        (joint.observed_input_tokens, joint.observed_output_tokens),
        (Some(2), Some(1))
    );
    assert_eq!(joint.total_tokens, None);
    std::fs::remove_dir_all(data).unwrap();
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
            started(&a),
            linked(&a, &task(1)),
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
            started(&b),
            linked(&b, &task(2)),
            reading(&b, "later", Some(200), Some(15), 7),
        ],
    )
    .unwrap();
    let repos = data.join("data/v1/repos");
    let summary = || {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.load_repo_dir(&repos.join("demo")).unwrap();
        db.task_summary(&task(2)).unwrap()
    };
    let readable = summary();
    assert_eq!(readable.input_tokens, None);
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
            &[started(&a), linked(&a, &task(1)), first.clone()],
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
            .ingest_events(&[started(&a), linked(&a, &task(1)), first.clone(), broken])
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
