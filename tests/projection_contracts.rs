//! Projection contracts: a failed commit leaves nothing behind, one known
//! native message never stands behind two record identities, and disclosed
//! categories prove their totals.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use agent_run_tracker::identity::{RecordKey, TranscriptRecord};
use agent_run_tracker::run_id::encode_run_id;
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    Provenance, RunRole,
};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use agent_run_tracker::write::{DataRepo, RunRef};

static SEQ: AtomicU64 = AtomicU64::new(0);

fn temp(label: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "art-projection-{label}-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn run() -> String {
    encode_run_id(1_800_000_000_000, [1; 10]).unwrap()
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
            session_id: format!("sess_{run}"),
            task_id: Some("t".to_owned()),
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

fn append(root: &Path, run_id: &str, events: &[EventEnvelope]) -> Result<usize, String> {
    DataRepo::new(root)
        .append(
            RunRef {
                repo: "demo",
                month: "2026-12",
                run_id,
            },
            events,
        )
        .map(|report| report.written)
        .map_err(String::from)
}

fn run_file(root: &Path, run_id: &str) -> PathBuf {
    root.join(format!("data/v1/repos/demo/runs/2026-12/{run_id}.jsonl"))
}

fn usage(summary: &TaskSummary) -> (Option<u64>, Option<u64>) {
    (
        summary.observed_input_tokens,
        summary.observed_output_tokens,
    )
}

#[test]
fn a_failed_commit_rolls_back_and_the_same_connection_can_retry() {
    let a = run();
    let dir = temp("commit");
    let path = dir.join("cache.sqlite");
    let record = support::message("M", 0, 11, 1).request(&a);
    let batch = [started(&a), record];
    let mut db = TelemetryDb::open(&path).unwrap();
    {
        // A reader holds a read transaction, so the commit cannot finish.
        let reader = rusqlite::Connection::open(&path).unwrap();
        reader
            .execute_batch("BEGIN; SELECT count(*) FROM sqlite_master;")
            .unwrap();
        assert!(db.ingest_events(&batch).is_err());
        reader.execute_batch("COMMIT").unwrap();
    }
    assert_eq!(db.ingest_events(&batch).unwrap(), 2);
    let retried = db.task_summary("t").unwrap();
    assert_eq!(usage(&retried), (Some(11), Some(1)));
    drop(db);
    let reopened = TelemetryDb::open(&path).unwrap();
    let mut fresh = TelemetryDb::open_in_memory().unwrap();
    fresh.ingest_events(&batch).unwrap();
    assert_eq!(reopened.task_summary("t").unwrap(), retried);
    assert_eq!(fresh.task_summary("t").unwrap(), retried);
    drop(reopened);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_known_native_message_binds_its_record_identity() {
    let a = run();
    let genuine = support::message("M", 0, 11, 1).request(&a);
    // Another identity that claims the same known native message.
    let mut forged = genuine.clone();
    let key = RecordKey::ClaudeTranscript(TranscriptRecord::Message("Q".to_owned()));
    forged.ingest_event_id = key.encode();
    let EventPayload::RequestCompleted {
        request_id,
        native_message_id,
        ..
    } = &mut forged.payload
    else {
        unreachable!()
    };
    *request_id = key.entity(&a);
    assert_eq!(native_message_id.as_deref(), Some("M"));

    let root = temp("native");
    assert_eq!(
        append(&root, &a, &[started(&a), genuine.clone()]).unwrap(),
        2
    );
    let err = append(&root, &a, &[forged.clone()]).unwrap_err();
    assert!(err.contains("native_identity_mismatch"), "{err}");

    // A merged public file holding both is rejected by validation.
    let file = run_file(&root, &a);
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str(&serde_json::to_string(&forged).unwrap());
    text.push('\n');
    std::fs::write(&file, text).unwrap();
    let report = agent_run_tracker::validate::validate_data_repo(&root).unwrap();
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("native_identity_mismatch")),
        "{:?}",
        report.errors
    );

    // The projection rejects it from a batch and from the business repository.
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let err = db
        .ingest_events(&[started(&a), genuine.clone(), forged])
        .unwrap_err();
    assert!(err.contains("native_identity_mismatch"), "{err}");
    let err = db
        .load_repo_dir(&root.join("data/v1/repos/demo"))
        .unwrap_err();
    assert!(err.contains("native_identity_mismatch"), "{err}");

    // The genuine record alone is accepted everywhere.
    let clean = temp("native-clean");
    assert_eq!(append(&clean, &a, &[started(&a), genuine]).unwrap(), 2);
    let report = agent_run_tracker::validate::validate_data_repo(&clean).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&clean.join("data/v1/repos/demo")).unwrap();
    assert_eq!(usage(&db.task_summary("t").unwrap()), (Some(11), Some(1)));
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&clean);
}

mod support;

#[test]
fn open_rebuilds_only_a_cache_that_art_created() {
    let dir = temp("ownership");
    // A Run file passed as the cache path keeps its bytes.
    let a = run();
    let root = dir.join("data-repo");
    append(&root, &a, &[started(&a)]).unwrap();
    let jsonl = run_file(&root, &a);
    let bytes = std::fs::read(&jsonl).unwrap();
    let err = match TelemetryDb::open(&jsonl) {
        Ok(_) => panic!("a Run file is not a projection cache"),
        Err(err) => err,
    };
    assert!(err.contains("不是 ART 创建的"), "{err}");
    assert_eq!(std::fs::read(&jsonl).unwrap(), bytes);
    // Another program's database keeps its tables.
    let foreign = dir.join("foreign.sqlite");
    rusqlite::Connection::open(&foreign)
        .unwrap()
        .execute_batch("CREATE TABLE runs (x); INSERT INTO runs VALUES (1);")
        .unwrap();
    assert!(TelemetryDb::open(&foreign).is_err());
    let kept: i64 = rusqlite::Connection::open(&foreign)
        .unwrap()
        .query_row("SELECT count(*) FROM runs", [], |row| row.get(0))
        .unwrap();
    assert_eq!(kept, 1);
    // An unmarked database with a layout version that ART once used, but
    // tables that ART never defined, keeps them too.
    let versioned = dir.join("versioned.sqlite");
    rusqlite::Connection::open(&versioned)
        .unwrap()
        .execute_batch(
            "CREATE TABLE ingested_events (ingest_event_id, note); PRAGMA user_version = 3;",
        )
        .unwrap();
    assert!(TelemetryDb::open(&versioned).is_err());
    let columns: i64 = rusqlite::Connection::open(&versioned)
        .unwrap()
        .query_row(
            "SELECT count(*) FROM pragma_table_info('ingested_events')",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(columns, 2);
    // A business database whose only table has ART's name and a generated
    // column keeps every byte.
    let business = dir.join("business.sqlite");
    rusqlite::Connection::open(&business)
        .unwrap()
        .execute_batch(
            "CREATE TABLE ingested_events (ingest_event_id INTEGER NOT NULL,
               human_label TEXT GENERATED ALWAYS AS ('invoice-' || ingest_event_id) STORED);
             INSERT INTO ingested_events (ingest_event_id) VALUES (888);
             PRAGMA user_version = 57;",
        )
        .unwrap();
    let before = std::fs::read(&business).unwrap();
    assert!(TelemetryDb::open(&business).is_err());
    assert_eq!(std::fs::read(&business).unwrap(), before);
    // A cache in the first layout that ART released, unmarked and without a
    // layout version, is reset and works.
    let earlier = dir.join("earlier.sqlite");
    rusqlite::Connection::open(&earlier)
        .unwrap()
        .execute_batch(
            "CREATE TABLE ingested_events (
               ingest_event_id TEXT PRIMARY KEY
             );
             CREATE TABLE runs (
               run_id TEXT PRIMARY KEY, parent_run_id TEXT, session_id TEXT NOT NULL,
               task_id TEXT, role TEXT NOT NULL, harness_id TEXT NOT NULL,
               harness_version TEXT NOT NULL, status TEXT, started_at_ms INTEGER,
               ended_at_ms INTEGER, run_wall_time_ms INTEGER, completeness TEXT,
               gap_reason TEXT, summary_scope TEXT, summary_input_tokens INTEGER,
               summary_cache_read INTEGER, summary_cache_write INTEGER,
               summary_output_tokens INTEGER, summary_reasoning INTEGER
             );
             CREATE TABLE requests (
               request_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, native_message_id TEXT,
               model_id TEXT NOT NULL, effective_effort TEXT, scope TEXT NOT NULL,
               completeness TEXT NOT NULL, request_latency_ms INTEGER NOT NULL,
               input_tokens INTEGER, cache_read_input_tokens INTEGER,
               cache_write_input_tokens INTEGER, output_tokens INTEGER,
               reasoning_output_tokens INTEGER
             );
             CREATE TABLE tool_calls (
               tool_call_id TEXT PRIMARY KEY, run_id TEXT NOT NULL, parent_tool_call_id TEXT,
               tool_name TEXT NOT NULL, tool_category TEXT NOT NULL, status TEXT NOT NULL,
               attempt_count INTEGER NOT NULL, started_at_ms INTEGER NOT NULL,
               ended_at_ms INTEGER NOT NULL
             );
             CREATE TABLE commit_links (
               run_id TEXT NOT NULL, original_oid TEXT NOT NULL, main_oid TEXT,
               pr_number INTEGER, link_role TEXT NOT NULL, unresolved_reason TEXT,
               PRIMARY KEY (run_id, original_oid)
             );
             INSERT INTO ingested_events VALUES ('old');",
        )
        .unwrap();
    // The same layout with a table of the user's own, whose name only looks
    // internal to SQLite, is not ART's: every byte stays.
    let extended = dir.join("extended.sqlite");
    std::fs::copy(&earlier, &extended).unwrap();
    rusqlite::Connection::open(&extended)
        .unwrap()
        .execute_batch("CREATE TABLE sqliteAudit (note); INSERT INTO sqliteAudit VALUES ('keep');")
        .unwrap();
    let before = std::fs::read(&extended).unwrap();
    assert!(TelemetryDb::open(&extended).is_err());
    assert_eq!(std::fs::read(&extended).unwrap(), before);
    let mut db = TelemetryDb::open(&earlier).unwrap_or_else(|err| panic!("{err}"));
    db.ingest_events(&[started(&a)]).unwrap();
    assert_eq!(db.task_summary("t").unwrap().total_runs, 1);
    drop(db);
    // A damaged cache that ART created is rebuilt.
    let cache = dir.join("cache.sqlite");
    {
        let mut db = TelemetryDb::open(&cache).unwrap();
        db.ingest_events(&[started(&a)]).unwrap();
    }
    support::damage_schema(&cache);
    let mut db = TelemetryDb::open(&cache).unwrap_or_else(|err| panic!("{err}"));
    assert_eq!(db.task_summary("t").unwrap().total_runs, 0);
    db.ingest_events(&[started(&a)]).unwrap();
    assert_eq!(db.task_summary("t").unwrap().total_runs, 1);
    drop(db);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_load_leaves_no_state_behind_on_its_connection() {
    let (a, b) = (support::run(1), support::run(2));
    let root = temp("failed-load");
    support::append(
        &root,
        "other",
        &a,
        &[
            support::started(&a, "a"),
            support::reading(&a, "first", 100, 10, 5),
        ],
    )
    .unwrap();
    support::append(
        &root,
        "demo",
        &b,
        &[
            support::started(&b, "b"),
            support::reading(&b, "later", 200, 15, 7),
        ],
    )
    .unwrap();
    let demo = support::repo_dir(&root, "demo");
    let next = support::reading(&b, "next", 300, 20, 10);
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&demo).unwrap();
    {
        // The context cannot be read and a PR record of the repository is
        // malformed: the whole load rolls back.
        let hidden = support::Unreadable::new(&support::run_file(&root, "other", &a));
        let pr = demo.join("prs/0000-0999/pr-1.json");
        std::fs::create_dir_all(pr.parent().unwrap()).unwrap();
        std::fs::write(&pr, b"{").unwrap();
        assert!(db.load_repo_dir(&demo).is_err());
        std::fs::remove_file(&pr).unwrap();
        drop(hidden);
    }
    db.ingest_events(std::slice::from_ref(&next)).unwrap();
    let mut fresh = TelemetryDb::open_in_memory().unwrap();
    fresh.load_repo_dir(&demo).unwrap();
    fresh.ingest_events(&[next]).unwrap();
    let summary = db.task_summary("b").unwrap();
    assert_eq!(summary, fresh.task_summary("b").unwrap());
    assert_eq!(usage(&summary), (Some(10), Some(5)));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn disclosed_categories_prove_their_totals_in_the_projection() {
    let a = run();
    let report = |usage: serde_json::Value| {
        let mut message = support::message("M", 0, 0, 0);
        message.usage = Some(usage);
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[started(&a), message.request(&a)])
            .unwrap();
        db.task_summary("t").unwrap()
    };
    // A transcript Run never reports exact totals (its calls are not all
    // recorded), so only the observed values show what the categories prove.
    // Claude Code partitions input: 2 cache reads and 3 cache writes prove
    // at least 5 input, though uncached input is not disclosed.
    let s = report(serde_json::json!({
        "cache_read_input_tokens": 2, "cache_creation_input_tokens": 3, "output_tokens": 1,
    }));
    assert_eq!(s.observed_input_tokens, Some(5));
    // Reasoning output is part of output, and the input categories add up.
    let s = report(serde_json::json!({
        "input_tokens": 1, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0,
        "output_tokens_details": {"thinking_tokens": 4},
    }));
    assert_eq!(
        (s.observed_input_tokens, s.observed_output_tokens),
        (Some(1), Some(4))
    );
}

/// `run_ended` of `run` with a usage summary.
fn ended(run: &str, summary: &str) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: RecordKey::ArtCli {
            run: run.to_owned(),
            event: agent_run_tracker::identity::ArtCliEvent::RunEnded,
        }
        .encode(),
        native_event_id: None,
        run_id: run.to_owned(),
        recorded_at_ms: Some(10),
        payload: EventPayload::RunEnded {
            status: agent_run_tracker::schema::RunStatus::Succeeded,
            ended_at_ms: 10,
            run_wall_time_ms: 9,
            known_wait_time_ms: None,
            usage_summary: Some(serde_json::from_str(summary).unwrap()),
            raw_usage: None,
            cost_usd: None,
            cost_basis: None,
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

#[test]
fn a_run_summary_that_discloses_only_categories_still_proves_totals() {
    let a = run();
    let dir = temp("run-summary");
    let path = dir.join("cache.sqlite");
    for (summary, observed, exact) in [
        (
            r#"{"input_tokens":null,"uncached_input_tokens":7,"cache_read_input_tokens":null,"cache_write_input_tokens":null,"output_tokens":1,"reasoning_output_tokens":null}"#,
            (Some(7), Some(1)),
            (None, Some(1)),
        ),
        (
            r#"{"input_tokens":null,"cache_read_input_tokens":5,"cache_write_input_tokens":null,"output_tokens":null,"reasoning_output_tokens":3}"#,
            (Some(5), Some(3)),
            (None, None),
        ),
        (
            r#"{"input_tokens":null,"cache_read_input_tokens":5,"cache_write_input_tokens":null,"output_tokens":4,"reasoning_output_tokens":3}"#,
            (Some(5), Some(4)),
            (None, Some(4)),
        ),
    ] {
        let _ = std::fs::remove_file(&path);
        {
            let mut db = TelemetryDb::open(&path).unwrap();
            db.ingest_events(&[started(&a), ended(&a, summary)])
                .unwrap();
        }
        for label in ["fresh", "reopened"] {
            let db = TelemetryDb::open(&path).unwrap();
            let s = db.task_summary("t").unwrap();
            assert_eq!(
                (s.observed_input_tokens, s.observed_output_tokens),
                observed,
                "{label} {summary}"
            );
            assert_eq!(
                (s.input_tokens, s.output_tokens),
                exact,
                "{label} {summary}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
