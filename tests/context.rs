//! Counter readings of another business repository as context.
mod support;

use std::path::Path;

use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use support::{append, linked, reading, run, run_file, started, task, temp};

/// Repository `other` holds the first reading of session S, `demo` the next.
fn data() -> (std::path::PathBuf, String) {
    let (a, b) = (run(1), run(2));
    let root = temp("context");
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
    (root, a)
}

fn report(root: &Path) -> TaskSummary {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&support::repo_dir(root, "demo")).unwrap();
    db.task_summary(&task(2)).unwrap()
}

fn edit(file: &Path, from: &str, to: &str) {
    let text = std::fs::read_to_string(file).unwrap();
    assert!(text.contains(from), "{from}");
    std::fs::write(file, text.replacen(from, to, 1)).unwrap();
}

#[test]
fn a_context_reading_that_breaks_the_rules_is_not_used_as_a_baseline() {
    let (root, a) = data();
    let valid = report(&root);
    assert_eq!(
        (valid.observed_input_tokens, valid.observed_output_tokens),
        (Some(5), Some(1))
    );
    // The reading names a counter owned by another session than its own.
    edit(
        &run_file(&root, "other", &a),
        r#""owner_id":""#,
        r#""owner_id":"forged"#,
    );
    let s = report(&root);
    assert_eq!((s.input_tokens, s.output_tokens), (None, None));
    assert_eq!(
        (s.observed_input_tokens, s.observed_output_tokens),
        (Some(0), Some(0))
    );
    assert!(
        s.coverage_warnings
            .iter()
            .any(|w| w.contains("invalid_context_reading")),
        "{:?}",
        s.coverage_warnings
    );
}

#[test]
fn a_truncated_context_file_reads_the_same_with_or_without_the_catalog() {
    let (root, a) = data();
    let file = run_file(&root, "other", &a);
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str(r#"{"schema_version":3,"ingest_event_id":"#);
    std::fs::write(&file, text).unwrap();
    let with_catalog = report(&root);
    // Without a usable catalog the context is found by a direct scan.
    let state = root.join(".art");
    std::fs::remove_dir_all(&state).unwrap();
    std::fs::write(&state, "not a directory").unwrap();
    let scanned = report(&root);
    assert_eq!(with_catalog, scanned);
    assert_eq!((scanned.input_tokens, scanned.output_tokens), (None, None));
    // The readable prefix contains an earlier reading. The damaged tail
    // prevents claiming its growth, but the local value is not the first.
    assert_eq!(
        (
            scanned.observed_input_tokens,
            scanned.observed_output_tokens
        ),
        (Some(0), Some(0))
    );
    assert!(
        !scanned
            .coverage_warnings
            .iter()
            .any(|w| w.contains("missing_initial_baseline"))
    );
    assert!(
        scanned
            .coverage_warnings
            .iter()
            .any(|w| w.contains("external_baseline_unavailable")),
        "{:?}",
        scanned.coverage_warnings
    );
}

/// Remove the counter stream key from every record of `file`.
fn drop_stream_keys(file: &Path) {
    let text: String = std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|line| {
            let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
            value.as_object_mut().unwrap().remove("counter_stream");
            format!("{value}\n")
        })
        .collect();
    std::fs::write(file, text).unwrap();
}

/// The report of `b`, through the catalog and by a direct scan.
fn both_views(root: &Path) -> (TaskSummary, TaskSummary) {
    let with_catalog = report(root);
    let state = root.join(".art");
    let saved = root.join("saved-state");
    std::fs::rename(&state, &saved).unwrap();
    std::fs::write(&state, "not a directory").unwrap();
    let scanned = report(root);
    std::fs::remove_file(&state).unwrap();
    std::fs::rename(&saved, &state).unwrap();
    (with_catalog, scanned)
}

#[test]
fn a_reading_without_a_stream_key_reads_the_same_with_or_without_the_catalog() {
    let (root, _) = data();
    let c = run(3);
    append(
        &root,
        "third",
        &c,
        &[
            started(&c),
            linked(&c, &task(3)),
            reading(&c, "orphan", 150, 12, 1),
        ],
    )
    .unwrap();
    // The reading of session S loses the key that names its stream.
    drop_stream_keys(&run_file(&root, "third", &c));
    let (with_catalog, scanned) = both_views(&root);
    assert_eq!(with_catalog, scanned);
    assert_eq!((scanned.input_tokens, scanned.output_tokens), (None, None));
    assert!(
        scanned
            .coverage_warnings
            .iter()
            .any(|w| w.contains("invalid_context_reading")),
        "{:?}",
        scanned.coverage_warnings
    );
}

#[test]
fn a_catalog_that_cannot_be_rebuilt_falls_back_to_a_direct_scan() {
    let (root, _) = data();
    let c = run(3);
    append(&root, "third", &c, &[started(&c), linked(&c, &task(3))]).unwrap();
    // An unrelated file becomes unreadable, and the stream index of the
    // catalog is damaged: the rebuild cannot read everything, so the first
    // stream query fails.
    let hidden = support::Unreadable::new(&run_file(&root, "third", &c));
    if !hidden.effective {
        return;
    }
    let catalog = root.join(".art").join("catalog.sqlite");
    support::damage_page(
        &catalog,
        support::root_page(&catalog, "sqlite_autoindex_streams_1"),
    );
    let (s, scanned) = both_views(&root);
    assert_eq!(s, scanned);
    assert_eq!((s.input_tokens, s.output_tokens), (None, None));
    assert!(
        s.coverage_warnings
            .iter()
            .any(|w| w.contains("external_baseline_unavailable")),
        "{:?}",
        s.coverage_warnings
    );
}

/// Rewrite every record of `file` that carries a counter stream key.
fn edit_readings(file: &Path, change: impl Fn(&mut serde_json::Value) -> Option<String>) {
    let text: String = std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|line| {
            let mut value: serde_json::Value = serde_json::from_str(line).unwrap();
            if value.get("counter_stream").is_some()
                && let Some(replaced) = change(&mut value)
            {
                return format!("{replaced}\n");
            }
            format!("{value}\n")
        })
        .collect();
    std::fs::write(file, text).unwrap();
}

#[test]
fn a_reading_that_breaks_the_counter_rules_reads_the_same_with_or_without_the_catalog() {
    // The earlier reading keeps its source and anchor but names another
    // owner: the rules reject it, so it is no baseline in either view.
    let (root, a) = data();
    edit_readings(&run_file(&root, "other", &a), |value| {
        value["counter_stream"]["owner_id"] = "forged".into();
        None
    });
    let (with_catalog, scanned) = both_views(&root);
    assert_eq!(with_catalog, scanned);
    assert_eq!((scanned.input_tokens, scanned.output_tokens), (None, None));
    assert!(
        scanned
            .coverage_warnings
            .iter()
            .any(|w| w.contains("invalid_context_reading")),
        "{:?}",
        scanned.coverage_warnings
    );

    // A line that only looks like a record, in the reading's place.
    let (root, a) = data();
    edit_readings(&run_file(&root, "other", &a), |_| {
        Some(r#"{"ingest_event_id":"X"}"#.to_owned())
    });
    let (with_catalog, scanned) = both_views(&root);
    assert_eq!(with_catalog, scanned);
    assert_eq!((scanned.input_tokens, scanned.output_tokens), (None, None));
    assert!(
        scanned
            .coverage_warnings
            .iter()
            .any(|w| w.contains("external_baseline_unavailable")),
        "{:?}",
        scanned.coverage_warnings
    );
}

#[test]
fn a_foreign_database_at_the_catalog_path_keeps_its_bytes() {
    let (root, _) = data();
    let expected = report(&root);
    let catalog = root.join(".art").join("catalog.sqlite");
    std::fs::remove_file(&catalog).unwrap();
    rusqlite::Connection::open(&catalog)
        .unwrap()
        .execute_batch(
            "PRAGMA application_id = 305419896; PRAGMA user_version = 4;
             CREATE TABLE notes (body TEXT); INSERT INTO notes VALUES ('keep');",
        )
        .unwrap();
    let before = std::fs::read(&catalog).unwrap();
    // A report scans the Run files instead and writes nothing there.
    assert_eq!(report(&root), expected);
    assert_eq!(std::fs::read(&catalog).unwrap(), before);
    // A writer refuses to take the file over.
    let c = run(3);
    assert!(append(&root, "third", &c, &[started(&c), linked(&c, &task(3))]).is_err());
    assert_eq!(std::fs::read(&catalog).unwrap(), before);
}

#[test]
fn a_catalog_of_an_earlier_rule_is_never_used() {
    for previous in 10..=21 {
        assert_catalog_rebuilt(previous);
    }
}

fn assert_catalog_rebuilt(previous: u32) {
    // The earlier reading names another owner, and a writer indexes the
    // file as it is now.
    let (root, a) = data();
    edit_readings(&run_file(&root, "other", &a), |value| {
        value["counter_stream"]["owner_id"] = "forged".into();
        None
    });
    let c = run(3);
    append(&root, "third", &c, &[started(&c), linked(&c, &task(3))]).unwrap();
    let (expected, scanned) = both_views(&root);
    assert_eq!(expected, scanned);
    // An earlier version classified the file under a stream of its own and
    // kept that for the unchanged file.
    let catalog = root.join(".art").join("catalog.sqlite");
    let conn = rusqlite::Connection::open(&catalog).unwrap();
    let changed = conn
        .execute(
            "UPDATE streams SET stream = 'earlier' WHERE stream = ''",
            [],
        )
        .unwrap();
    assert_eq!(changed, 1);
    // Keep the old stream-rule regression and cover the last catalog
    // that could not index the two native aliases of a Codex meter
    // or the digest claim of a native Claude message. Version 15
    // predates the native planner tool and input interval claims.
    // Version 16 predates the direct Codex tool identity claim.
    // Version 17 omitted the original position of a response revision.
    // Version 18 omitted direct tool aliases for verified revert logs.
    // Version 19 omitted guarded call identities for moved tools.
    // Version 20 lacked the scoped reverse claim for a guarded digest.
    // Version 21 lacked the digest claim of a Claude Code compaction.
    conn.pragma_update(None, "user_version", previous).unwrap();
    drop(conn);
    // A reader does not use it, and a writer rebuilds it.
    assert_eq!(report(&root), expected);
    let d = run(4);
    append(&root, "fourth", &d, &[started(&d), linked(&d, &task(4))]).unwrap();
    let conn = rusqlite::Connection::open(&catalog).unwrap();
    let version: u32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    let earlier: i64 = conn
        .query_row(
            "SELECT count(*) FROM streams WHERE stream = 'earlier'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!((version, earlier), (22, 0));
    drop(conn);
    assert_eq!(report(&root), expected);
}

/// Times a report whose Run reads many counter streams beside many
/// unrelated Run files, with the catalog in place. Run with
/// `cargo test --release --test context -- --ignored --nocapture`.
#[test]
#[ignore = "timing comparison, run by hand in release"]
fn locating_context_scales_with_streams_and_files() {
    use agent_run_tracker::run_id::encode_run_id;
    for size in [512_u64, 1024, 2048, 4096] {
        let root = temp("context-scale");
        let b = run(2);
        // One reading of each of `size` sessions, each from its own log.
        let mut events = vec![started(&b), linked(&b, &task(2))];
        for i in 0..size {
            events.push(support::thread_reading(
                &b,
                &format!("S{i}"),
                &format!("r{i}"),
                100 + i as i64,
                i,
                1,
            ));
        }
        append(&root, "demo", &b, &events).unwrap();
        // `size` unrelated Run files, each with a reading of a stream of its
        // own, written directly.
        for i in 0..size {
            let other = encode_run_id(1_900_000_000_000 + i, [7; 10]).unwrap();
            let file = run_file(&root, "other", &other);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            let mut events = vec![started(&other), linked(&other, &task(5))];
            events.push(support::thread_reading(
                &other,
                &format!("O{i}"),
                &format!("o{i}"),
                100,
                1,
                1,
            ));
            let text: String = events
                .iter()
                .map(|event| {
                    format!(
                        "{}
",
                        serde_json::to_string(event).unwrap()
                    )
                })
                .collect();
            std::fs::write(&file, text).unwrap();
        }
        // A writer indexes every file once.
        let c = run(3);
        append(&root, "third", &c, &[started(&c), linked(&c, &task(3))]).unwrap();
        let mut best = std::time::Duration::MAX;
        for _ in 0..3 {
            let start = std::time::Instant::now();
            let s = report(&root);
            best = best.min(start.elapsed());
            assert_eq!(s.total_runs, 1);
        }
        eprintln!("sessions={size} unrelated files={size}: {best:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
