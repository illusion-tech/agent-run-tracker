//! Report coverage through the projection: Run trees and the coverage gaps that reach a Task. The rules themselves are tested on rows
//! in `src/coverage.rs`.
mod support;

use agent_run_tracker::schema::EventEnvelope;
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use support::{Message, linked, message, run, started, started_under, task, temp};

fn project(batches: &[&[EventEnvelope]]) -> TaskSummary {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    for batch in batches {
        db.ingest_events(batch).unwrap();
    }
    db.task_summary(&task(9)).unwrap()
}

fn observed(s: &TaskSummary) -> (Option<u64>, Option<u64>) {
    (s.observed_input_tokens, s.observed_output_tokens)
}

fn exact(s: &TaskSummary) -> (Option<u64>, Option<u64>) {
    (s.input_tokens, s.output_tokens)
}

fn has(s: &TaskSummary, code: &str) -> bool {
    s.coverage_warnings.iter().any(|w| w.contains(code))
}

#[test]
fn a_subagent_of_a_run_and_a_child_run_are_alternatives() {
    let (parent, child) = (run(1), run(2));
    let head = [
        started(&parent),
        linked(&parent, &task(9)),
        started_under(&child, Some(&parent)),
        linked(&child, &task(9)),
    ];
    // The parent's own message and its subagent's message state 14/5 for
    // its tree; the child Run states 4/3, which may be any part of it.
    let own = message("P1", 0, 10, 2).request(&parent);
    let sub = Message {
        sidechain: true,
        ..message("P2", 10, 4, 3)
    }
    .request(&parent);
    let child_message = Message {
        session: "C",
        ..message("C1", 20, 4, 3)
    }
    .request(&child);
    let s = project(&[&head, &[own, sub], &[child_message]]);
    assert_eq!(observed(&s), (Some(14), Some(5)));
    assert_eq!(exact(&s), (None, None));
    assert!(
        has(&s, "partial_subtree_coverage"),
        "{:?}",
        s.coverage_warnings
    );
}

#[test]
fn a_transcript_run_reports_its_requests_and_no_exact_totals() {
    let (a, b) = (run(4), run(5));
    let head = [
        started(&a),
        linked(&a, &task(9)),
        started(&b),
        linked(&b, &task(9)),
    ];
    let s = project(&[
        &head,
        &[message("M1", 0, 7, 3).request(&a)],
        &[message("M2", 0, 5, 1).request(&b)],
    ]);
    assert_eq!(observed(&s), (Some(12), Some(4)));
    assert_eq!(exact(&s), (None, None));
    assert!(!s.request_count_known);
    assert_eq!(s.complete_runs, 0);
}

/// The tables, indexes, views and triggers of a cache, with their SQL.
fn schema(path: &std::path::Path) -> Vec<(String, String, Option<String>)> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let mut stmt = conn
        .prepare(
            "SELECT type, name, sql FROM sqlite_master
             WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
        )
        .unwrap();
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

#[test]
fn a_cache_of_the_previous_layout_is_rebuilt_in_place() {
    let a = run(6);
    let head = [started(&a), linked(&a, &task(9))];
    let batch = [
        message("M1", 0, 7, 3).request(&a),
        message("M2", 10, 5, 1).request(&a),
    ];
    let dir = temp("previous-layout");
    let path = dir.join("art.sqlite");
    {
        let mut db = TelemetryDb::open(&path).unwrap();
        db.ingest_events(&head).unwrap();
        db.ingest_events(&batch).unwrap();
    }
    let fresh = schema(&path);
    // The previous layout kept the role and observation unit of each row,
    // and the facts and times of each observation unit in tables of their
    // own.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "ALTER TABLE requests ADD COLUMN role TEXT NOT NULL DEFAULT 'request';
             ALTER TABLE requests ADD COLUMN unit TEXT;
             CREATE TABLE unit_facts (unit TEXT PRIMARY KEY, run_id TEXT, api_duration_ms INTEGER);
             CREATE INDEX idx_unit_facts_run ON unit_facts(run_id);
             INSERT INTO unit_facts VALUES ('u1', 'r', 10), ('u2', 'r', 20);
             CREATE TABLE context_unit_times (unit TEXT PRIMARY KEY, at_ms INTEGER);
             INSERT INTO context_unit_times VALUES ('u1', 100);
             PRAGMA user_version = 17;",
        )
        .unwrap();
    let mut db = TelemetryDb::open(&path).unwrap();
    db.ingest_events(&head).unwrap();
    db.ingest_events(&batch).unwrap();
    let s = db.task_summary(&task(9)).unwrap();
    assert_eq!(observed(&s), (Some(12), Some(4)));
    drop(db);
    // Nothing of the previous layout remains: the schema is that of a new
    // cache.
    assert_eq!(schema(&path), fresh);
    let _ = std::fs::remove_dir_all(&dir);
}
