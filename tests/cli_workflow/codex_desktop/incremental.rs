//! Consume ordinary CLI output through the public incremental projection.
use super::{
    DEMO, Desktop, IMPORT,
    evidence::{CALL, DONE, TEXT},
};
use agent_run_tracker::{
    schema::{EventEnvelope, EventPayload, MetricScope},
    store::TelemetryDb,
};
use std::fs;

fn events(t: &Desktop) -> Vec<EventEnvelope> {
    t.events()
        .into_iter()
        .map(|e| serde_json::from_value(e).unwrap())
        .collect()
}

fn search(t: &Desktop, session: &str, status: &str) -> Vec<EventEnvelope> {
    t.write(&format!(
        r#"{{"ordinal":0,"type":"session_meta","payload":{{"id":"{session}"}}}}
{{"ordinal":1,"type":"response_item","payload":{{"type":"web_search_call","status":"{status}"}}}}"#
    ));
    t.json(IMPORT);
    assert_eq!(t.rebuilt()["tool_total_attempts"], 1);
    events(t)
}

#[test]
fn idless_search_replay_keeps_the_original_owner_and_evidence() {
    let t = Desktop::new();
    let header = fs::read(&t.run).unwrap();
    let original = search(&t, "private", "running");
    fs::write(&t.run, header).unwrap();
    let terminal = search(&t, "private", "completed");
    let other = Desktop::new();
    let foreign = search(&other, "private", "completed");
    let different = search(&Desktop::new(), "distinct", "completed");
    let path = t.root.join("idless.sqlite");
    let mut db = TelemetryDb::open(&path).unwrap();
    db.load_repo_dir(&t.root.join("data/data/v1/repos/demo"))
        .unwrap();
    drop(db);
    let mut db = TelemetryDb::open(&path).unwrap();
    let before = db.task_summary(DEMO).unwrap();
    let mut replay = terminal.clone();
    for e in &mut replay {
        if let EventPayload::ToolCallCompleted { provenance, .. } = &mut e.payload {
            provenance.producer_instance_id = "another-producer".into();
        }
    }
    assert_eq!(db.ingest_events(&replay).unwrap(), 0);
    for conflict in [&original, &foreign] {
        assert!(
            db.ingest_events(conflict)
                .unwrap_err()
                .contains("conflicting_desktop_tool")
        );
        assert_eq!(db.task_summary(DEMO).unwrap(), before);
        for (first, second) in [(conflict, &terminal), (&terminal, conflict)] {
            let mut fresh = TelemetryDb::open_in_memory().unwrap();
            let merged = first.iter().chain(second).cloned().collect::<Vec<_>>();
            assert!(fresh.ingest_events(&merged).is_err());
            assert_eq!(fresh.global_summary().unwrap().total_runs, 0);
            fresh.ingest_events(first).unwrap();
            assert!(fresh.ingest_events(second).is_err());
            assert_eq!(fresh.ingest_events(first).unwrap(), 0);
        }
    }
    db.ingest_events(&different).unwrap();
    assert_eq!(db.task_summary(DEMO).unwrap().tool_total_attempts, 2);
}

#[test]
fn idless_search_cannot_be_duplicated_within_or_across_files() {
    let t = Desktop::new();
    let header = fs::read(&t.run).unwrap();
    let original = search(&t, "private", "running");
    fs::write(&t.run, header).unwrap();
    let terminal = search(&t, "private", "completed");
    let other = Desktop::new();
    search(&other, "private", "running");
    let data = t.root.join("data");
    let reject = || {
        assert!(
            !agent_run_tracker::validate::validate_data_repo(&data)
                .unwrap()
                .errors
                .is_empty()
        );
        let mut db = TelemetryDb::open_in_memory().unwrap();
        assert!(db.load_repo_dir(&data.join("data/v1/repos/demo")).is_err());
        assert_eq!(db.global_summary().unwrap().total_runs, 0);
    };
    let held = fs::read_to_string(&t.run).unwrap();
    for rows in [&original, &terminal] {
        let tool = rows
            .iter()
            .find(|e| matches!(e.payload, EventPayload::ToolCallCompleted { .. }))
            .unwrap();
        fs::write(
            &t.run,
            format!("{held}{}\n", serde_json::to_string(tool).unwrap()),
        )
        .unwrap();
        reject();
    }
    fs::write(&t.run, held).unwrap();
    fs::copy(
        &other.run,
        t.run.with_file_name(other.run.file_name().unwrap()),
    )
    .unwrap();
    reject();
}

// Start each alternative from the same unmodified Run header. The CLI
// creates all identities, including the original position and result key.
fn history(t: &Desktop, prefix: &str, tail: &str) -> [EventEnvelope; 2] {
    let header = fs::read(&t.run).unwrap();
    t.write(prefix);
    t.json(IMPORT);
    t.write(&format!("{prefix}\n{tail}"));
    t.json(IMPORT);
    let rows: Vec<_> = events(t)
        .into_iter()
        .filter(|e| matches!(e.payload, EventPayload::ToolCallCompleted { .. }))
        .collect();
    fs::write(&t.run, header).unwrap();
    rows.try_into().unwrap()
}

#[test]
fn a_supplement_needs_its_original_but_the_batch_can_be_reversed_and_replayed() {
    let t = Desktop::new();
    let [base, done] = history(&t, CALL, DONE);
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&events(&t)).unwrap();
    let before = db.task_summary(DEMO).unwrap();
    let rejected = db.ingest_events(std::slice::from_ref(&done));
    assert_eq!(
        db.task_summary(DEMO).unwrap().tool_logical_calls,
        0,
        "{rejected:?}"
    );
    assert!(rejected.unwrap_err().contains("missing_desktop_tool"));
    assert_eq!(db.task_summary(DEMO).unwrap(), before);
    let batch = [done, base];
    assert_eq!(db.ingest_events(&batch).unwrap(), 2);
    assert_eq!(db.ingest_events(&batch).unwrap(), 0);
    let report = db.task_summary(DEMO).unwrap();
    assert_eq!(report.outcomes.tools.confirmed, 1);
    assert_eq!(report.tool_total_attempts, 1);
    assert_eq!(report.tool_cumulative_time_ms, 2000);
}

#[test]
fn an_incremental_result_cannot_rebind_an_existing_call_or_change_a_terminal() {
    let t = Desktop::new();
    let [base, done] = history(&t, CALL, DONE);
    let [other, other_done] = history(
        &t,
        &CALL.replace("SECRET-call", "another"),
        &DONE.replace("SECRET-call", "another"),
    );
    let [_, renamed] = history(&t, &CALL.replace("read_file", "other_name"), DONE);
    let [_, failed] = history(&t, CALL, &DONE.replace("true", "false"));
    let [_, retimed] = history(&t, CALL, &DONE.replace("00:03Z", "00:04Z"));
    let [_, text] = history(&t, CALL, TEXT);
    let shifted = CALL.replace(
        '\n',
        "\n{\"type\":\"response_item\",\"payload\":{\"type\":\"message\"}}\n",
    );
    let [moved, _] = history(&t, &shifted, DONE);
    let path = t.root.join("incremental.sqlite");
    let mut db = TelemetryDb::open(&path).unwrap();
    db.ingest_events(&events(&t)).unwrap();
    db.ingest_events(&[base]).unwrap();
    drop(db);
    let mut db = TelemetryDb::open(&path).unwrap();
    let pending = db.task_summary(DEMO).unwrap();
    for batch in [
        vec![other_done],
        vec![other],
        vec![renamed],
        vec![moved],
        vec![text.clone(), done.clone(), failed.clone()],
    ] {
        let err = db.ingest_events(&batch).unwrap_err();
        assert!(err.contains("conflicting_desktop_tool"), "{err}");
        assert_eq!(db.task_summary(DEMO).unwrap(), pending);
    }
    assert_eq!(db.ingest_events(std::slice::from_ref(&done)).unwrap(), 1);
    let confirmed = db.task_summary(DEMO).unwrap();
    assert_eq!(confirmed.outcomes.tools.confirmed, 1);
    assert_eq!(confirmed.tool_cumulative_time_ms, 2000);
    drop(db);
    let mut db = TelemetryDb::open(&path).unwrap();
    for conflict in [failed, retimed] {
        assert!(
            db.ingest_events(&[conflict])
                .unwrap_err()
                .contains("conflicting_desktop_tool")
        );
    }
    // Lost acknowledgements and delayed intermediate stages are harmless.
    assert_eq!(db.ingest_events(&[done, text]).unwrap(), 1);
    assert_eq!(db.task_summary(DEMO).unwrap(), confirmed);
}

#[test]
fn a_legacy_tool_or_a_request_cannot_stand_in_for_a_new_original() {
    let t = Desktop::new();
    let [base, done] = history(&t, CALL, DONE);
    let [mut legacy, _] = history(&t, &format!("{CALL}\n{TEXT}"), DONE);
    let EventPayload::ToolCallCompleted {
        provenance,
        native_item_id,
        ..
    } = &mut legacy.payload
    else {
        unreachable!()
    };
    provenance.adapter_version = "codex-desktop-0.1".into();
    *native_item_id = None;
    let (meta, _) = CALL.split_once('\n').unwrap();
    t.write(&format!(r#"{meta}
{{"type":"token_usage_record","payload":{{"response_id":"r","usage":{{"input_tokens":2,"output_tokens":1}}}}}}"#));
    t.json(IMPORT);
    let request = events(&t)
        .into_iter()
        .find(|e| e.ingest_event_id == base.ingest_event_id)
        .unwrap();
    assert!(matches!(
        request.payload,
        EventPayload::RequestCompleted { .. }
    ));
    let mut summary = request.clone();
    if let EventPayload::RequestCompleted { provenance, .. } = &mut summary.payload {
        provenance.scope = MetricScope::RunSelf;
    }
    for other in [legacy, request, summary] {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[other]).unwrap();
        // INSERT OR IGNORE would skip the new base and apply its supplement.
        assert!(
            db.ingest_events(&[base.clone(), done.clone()])
                .unwrap_err()
                .contains("conflicting_desktop_tool")
        );
        assert!(db.ingest_events(std::slice::from_ref(&done)).is_err());
    }
}

#[test]
fn a_rebuilt_original_constrains_later_batches_and_sql_failure_rolls_back_admission() {
    let t = Desktop::new();
    let [_, done] = history(&t, CALL, DONE);
    let [_, failed] = history(&t, CALL, &DONE.replace("true", "false"));
    let [_, text] = history(&t, CALL, TEXT);
    t.write(&format!("{CALL}\n{TEXT}"));
    t.json(IMPORT);
    let path = t.root.join("incremental.sqlite");
    let mut db = TelemetryDb::open(&path).unwrap();
    db.load_repo_dir(&t.root.join("data/data/v1/repos/demo"))
        .unwrap();
    drop(db);
    let mut db = TelemetryDb::open(&path).unwrap();
    let before = db.task_summary(DEMO).unwrap();
    // This original already contains text, so a stage-2 update is invalid.
    assert!(
        db.ingest_events(&[text])
            .unwrap_err()
            .contains("conflicting_desktop_tool")
    );
    let sql = rusqlite::Connection::open(&path).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER fail_update BEFORE UPDATE ON tool_calls
        BEGIN SELECT RAISE(ABORT, 'synthetic failure'); END;",
    )
    .unwrap();
    assert!(
        db.ingest_events(&[failed])
            .unwrap_err()
            .contains("synthetic failure")
    );
    sql.execute_batch("DROP TRIGGER fail_update").unwrap();
    drop(sql);
    drop(db);
    let mut db = TelemetryDb::open(&path).unwrap();
    assert_eq!(db.task_summary(DEMO).unwrap(), before);
    assert_eq!(db.ingest_events(&[done]).unwrap(), 1);
    assert_eq!(db.task_summary(DEMO).unwrap().tool_cumulative_time_ms, 2000);
}
