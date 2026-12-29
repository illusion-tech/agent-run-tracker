//! A direct result can share an immutable request binding with a different Run.
use super::*;
use agent_run_tracker::{
    identity::PublicAnchor,
    outcomes::{Fact, fact},
    schema::{EventEnvelope, ExecutionFact},
    store::TelemetryDb,
    write::{DataRepo, RunRef},
};

fn write_log(w: &Workspace, rows: &[Value]) {
    fs::write(
        w.tree.join("cx.jsonl"),
        rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
}

fn import(w: &Workspace, id: &str, to: &str) {
    let dry = success(read(w, id, "3", to, None, false));
    success(read(w, id, "3", to, dry["selection"].as_str(), false));
}

fn prefix(w: &Workspace, id: &str, to: u64) -> Vec<Value> {
    snapshot(w, id, "private-next", true, to, false);
    fs::read_to_string(w.tree.join("cx.jsonl"))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

fn locator(event: &EventEnvelope, digest: Option<PublicAnchor>) -> EventEnvelope {
    let mut f = fact(event).unwrap().clone();
    let Fact::CodexToolPosition { desktop_call, .. } = &mut f else {
        panic!("expected locator");
    };
    *desktop_call = digest;
    ExecutionFact::Outcome(Box::new(f)).event(&event.run_id, event.recorded_at_ms.unwrap())
}

fn events(w: &Workspace, id: &str) -> Vec<EventEnvelope> {
    fs::read_to_string(w.runs().join(format!("{id}.jsonl")))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

fn digest(rows: &[EventEnvelope]) -> PublicAnchor {
    rows.iter()
        .find_map(|event| match fact(event) {
            Some(Fact::CodexToolPosition {
                ordinal: 4,
                desktop_call,
                ..
            }) => desktop_call.clone(),
            _ => None,
        })
        .unwrap()
}

fn second(rows: &[EventEnvelope]) -> usize {
    rows.iter()
        .position(|e| matches!(fact(e), Some(Fact::CodexToolPosition { ordinal: 5, .. })))
        .unwrap()
}

fn target(run_id: &str) -> RunRef<'_> {
    RunRef {
        repo: "demo",
        month: MONTH,
        run_id,
    }
}

#[test]
fn one_digest_in_a_scope_cannot_bind_two_attempts_even_during_an_upgrade() {
    let (w, id) = started("cx-reverse-alias");
    let mut log = prefix(&w, &id, 5);
    log[2] = call(4, "private-other", CALL);
    log.push(result(6, "private-call", CALL, Some(true)));
    log.push(result(7, "private-other", CALL, Some(true)));
    write_log(&w, &log);
    import(&w, &id, "5");
    rebuild(&w);
    let mut rows = events(&w, &id);
    let i = second(&rows);
    let original = rows[i].clone();
    let conflict = locator(&original, Some(digest(&rows)));
    assert_ne!(original, conflict);
    let mut empty = TelemetryDb::open_in_memory().unwrap();
    assert!(
        empty
            .ingest_events(std::slice::from_ref(&original))
            .is_err()
    );
    empty.ingest_events(&rows).unwrap();
    rows[i] = conflict.clone();
    for _ in 0..2 {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        assert!(
            db.ingest_events(&rows)
                .unwrap_err()
                .contains("conflicting_desktop_tool")
        );
        assert_eq!(db.global_summary().unwrap().total_runs, 0);
        rows.reverse();
    }
    let file = w.runs().join(format!("{id}.jsonl"));
    let repo = DataRepo::new(&w.data);
    let data = w.data.join("data/v1/repos/demo");
    let encoded = |rows: &[EventEnvelope]| {
        rows.iter()
            .map(|e| format!("{}\n", serde_json::to_string(e).unwrap()))
            .collect::<String>()
    };
    fs::write(&file, encoded(&rows)).unwrap();
    assert!(!command(&w, &["validate"]).status.success());
    assert!(
        TelemetryDb::open_in_memory()
            .unwrap()
            .load_repo_dir(&data)
            .is_err()
    );
    rows[i] = locator(&original, None);
    let legacy = encoded(&rows);
    fs::write(&file, &legacy).unwrap();
    rebuild(&w);
    for cold in [false, true] {
        let path = w.root.join(format!("legacy-{cold}.sqlite"));
        let mut db = TelemetryDb::open(&path).unwrap();
        if cold {
            db.load_repo_dir(&data).unwrap();
        } else {
            db.ingest_events(&rows).unwrap();
        }
        let before = db.task_summary(&work_item("one")).unwrap();
        drop(db);
        let mut db = TelemetryDb::open(&path).unwrap();
        assert!(
            db.ingest_events(std::slice::from_ref(&conflict))
                .unwrap_err()
                .contains("conflicting_desktop_tool")
        );
        assert_eq!(
            db.ingest_events(std::slice::from_ref(&original)).unwrap(),
            1
        );
        assert_eq!(db.task_summary(&work_item("one")).unwrap(), before);
    }
    assert!(repo.append(target(&id), &[conflict]).is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), legacy);
    repo.append(target(&id), &[original]).unwrap();
    rebuild(&w);
    assert_eq!(task(&w)["tool_total_attempts"], 2);
}

#[test]
fn a_shared_digest_can_have_different_owners_only_in_distinct_scopes() {
    for separate in [false, true] {
        let (w, id) = started("cx-scope-left");
        suffix(&w, &id, "private-left", true);
        import(&w, &id, "4");
        let a = events(&w, &id);
        let (other, b) = started("cx-scope-right");
        snapshot(&other, &b, "private-right", true, 5, true);
        let path = other.tree.join("cx.jsonl");
        let changed = fs::read_to_string(&path)
            .unwrap()
            .replace("private-call", "private-other");
        fs::write(&path, changed).unwrap();
        if separate {
            let path = other.tree.join("cx.json");
            let changed = fs::read_to_string(&path)
                .unwrap()
                .replace("private-openai", "private-provider");
            fs::write(&path, changed).unwrap();
        }
        import(&other, &b, "5");
        let mut right = events(&other, &b);
        let i = second(&right);
        right[i] = locator(&right[i], Some(digest(&a)));
        for (first, next) in [(&a, &right), (&right, &a)] {
            let mut db = TelemetryDb::open_in_memory().unwrap();
            db.ingest_events(first).unwrap();
            assert_eq!(db.ingest_events(next).is_ok(), separate);
        }
        let file = w.runs().join(format!("{b}.jsonl"));
        // The previous catalog already saw the file and stored the direct
        // alias. The first write must recover the scoped claim as well.
        let repo = DataRepo::new(&w.data);
        repo.append(target(&id), &a).unwrap();
        let catalog = rusqlite::Connection::open(w.data.join(".art/catalog.sqlite")).unwrap();
        assert_eq!(
            catalog
                .execute(
                    "DELETE FROM claims WHERE key LIKE 'id:scoped-desktop-call:%'",
                    []
                )
                .unwrap(),
            1
        );
        catalog.pragma_update(None, "user_version", 20).unwrap();
        drop(catalog);
        let written = repo.append(target(&b), &right);
        assert_eq!(written.is_ok(), separate, "{:?}", written.err());
        assert_eq!(file.exists(), separate);
        if !separate {
            // The same conflict can arrive as a separate corroboration.
            let bad = right[i].clone();
            right[i] = locator(&bad, None);
            repo.append(target(&b), &right).unwrap();
            let prior = fs::read(&file).unwrap();
            assert!(repo.append(target(&b), &[bad]).is_err());
            assert_eq!(fs::read(&file).unwrap(), prior);
        }
        rebuild(&w);
        assert_eq!(task(&w)["tool_total_attempts"], 2);
    }
}

#[test]
fn rollback_binding_requires_an_unbroken_native_history_through_the_tail() {
    let (w, host) = started("cx-replay-history");
    close(&w);
    let direct = success(w.start_declared(&w.tree, "one"));
    let file = w
        .runs()
        .join(format!("{}.jsonl", direct["run_id"].as_str().unwrap()));
    let mut rows = prefix(&w, &host, 3);
    success(direct_suffix(&w));
    import(&w, &host, "3");
    let before = fs::read(&file).unwrap();
    rows.push(result(6, "private-call", CALL, Some(true)));
    let mut broken = Vec::new();
    for marker in [
        json!({"ordinal":5,"type":"event_msg","payload":{"type":"thread_rolled_back"}}),
        json!({"ordinal":7,"type":"thread_rolled_back","payload":{}}),
        json!({"ordinal":7,"type":"future","missing_initial_baseline":true}),
    ] {
        let mut bad = rows.clone();
        bad.insert(if marker["ordinal"] == 5 { 3 } else { 4 }, marker);
        broken.push(bad);
    }
    for (key, value) in [
        ("forked_from_id", json!("private-fork")),
        ("forked_from_ordinal_exclusive", json!(1)),
        ("parent_thread_id", json!("private-parent")),
        ("missing_initial_baseline", json!(true)),
        ("id", Value::Null),
    ] {
        let mut bad = rows.clone();
        bad[0]["payload"][key] = value;
        broken.push(bad);
    }
    let mut resumed = rows.clone();
    resumed[0]["missing_initial_baseline"] = json!(true);
    broken.push(resumed);
    for key in ["session_id", "thread_id"] {
        let mut bad = rows.clone();
        bad[1]["payload"][key] = Value::Null;
        broken.push(bad);
    }
    for bad in broken {
        write_log(&w, &bad);
        assert!(!read(&w, &host, "3", "3", None, false).status.success());
        reject_other(direct_suffix(&w), "ambiguous_usage_overlap");
        assert_eq!(fs::read(&file).unwrap(), before);
    }
    reject_other(
        w.run(&w.tree, &["end", "--status", "succeeded"]),
        "unresolved_tools_at_end",
    );
    // An unrelated request outside the selection cannot support a binding,
    // but missing response metadata alone does not break native history.
    let mut extra = request(7, "private-unbound");
    extra["payload"]
        .as_object_mut()
        .unwrap()
        .remove("thread_id");
    rows.push(extra);
    write_log(&w, &rows);
    assert_eq!(success(direct_suffix(&w))["events_written"], 1);
    close(&w);
    rebuild(&w);
    assert_eq!(task(&w)["tool_total_attempts"], 1);
}

#[test]
fn an_earlier_response_cannot_supply_the_parent_of_a_rollback_binding() {
    let (w, host) = started("cx-replay-parent");
    close(&w);
    let direct = success(w.start_declared(&w.tree, "one"));
    let file = w
        .runs()
        .join(format!("{}.jsonl", direct["run_id"].as_str().unwrap()));
    let mut rows = prefix(&w, &host, 3);
    let path = w.tree.join("cx.json");
    let mut launch: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    launch["history"]["base"]["end_ordinal_exclusive"] = json!(1);
    fs::write(path, launch.to_string()).unwrap();
    rows[0]["ordinal"] = json!(1);
    rows[0]["payload"]["history_base"] = launch["history"]["base"].clone();
    rows.insert(1, request(2, "private-other"));
    write_log(&w, &rows);
    success(direct_suffix(&w));
    import(&w, &host, "3");
    let before = fs::read(&file).unwrap();
    rows.push(result(5, "private-call", CALL, Some(true)));
    let mut bad = rows.clone();
    for row in &mut bad[1..=2] {
        row["payload"]["parent_thread_id"] = json!("private-wrong-parent");
    }
    write_log(&w, &bad);
    reject_other(direct_suffix(&w), "ambiguous_usage_overlap");
    assert_eq!(fs::read(&file).unwrap(), before);
    write_log(&w, &rows);
    assert_eq!(success(direct_suffix(&w))["events_written"], 1);
    assert_eq!(success(direct_suffix(&w))["events_written"], 0);
    rebuild(&w);
    crate::assert_uncovered_total(&task(&w), 300, 100, 1);
}

#[test]
fn an_unchanged_idless_neighbor_permits_only_the_identified_late_result() {
    for closed in [false, true] {
        let (w, host) = started("cx-mixed-replay");
        close(&w);
        let direct = success(w.start_declared(&w.tree, "one"));
        let run = direct["run_id"].as_str().unwrap();
        let file = w.runs().join(format!("{run}.jsonl"));
        let mut rows = prefix(&w, &host, 3);
        rows.push(
            json!({"ordinal":5,"timestamp_ms":104,"type":"response_item",
            "payload":{"type":"web_search_call","status":"completed"}}),
        );
        write_log(&w, &rows);
        let replay = || {
            command(
                &w,
                &[
                    "ingest",
                    "codex",
                    "--file",
                    "cx.jsonl",
                    "--from-ordinal",
                    "4",
                    "--to-ordinal",
                    "5",
                    "--run",
                    run,
                    "--year-month",
                    MONTH,
                ],
            )
        };
        assert_eq!(success(replay())["native_tools"]["pending"], 1);
        if closed {
            partial_end(&w);
        }
        import(&w, &host, "3");
        let before = fs::read(&file).unwrap();
        let mut replaced = rows.clone();
        replaced[3] = result(5, "private-call", CALL, Some(true));
        write_log(&w, &replaced);
        reject_other(replay(), "conflicting_desktop_tool");
        assert_eq!(fs::read(&file).unwrap(), before);
        rows.push(result(6, "private-call", CALL, Some(true)));
        let mut bad = rows.clone();
        bad[3]["payload"]["status"] = json!("failed");
        write_log(&w, &bad);
        assert!(!replay().status.success());
        assert_eq!(fs::read(&file).unwrap(), before);
        write_log(&w, &rows);
        assert_eq!(success(replay())["events_written"], 1);
        assert_eq!(success(replay())["events_written"], 0);
        assert!(fs::read(&file).unwrap().starts_with(&before));
        rebuild(&w);
        let r = task(&w);
        assert_eq!(r["tool_total_attempts"], 2);
        assert_eq!(r["outcomes"]["tools"]["results"], json!({"succeeded":2}));
        crate::assert_uncovered_total(&r, 300, 100, 1);
    }
}

#[test]
fn a_new_idless_neighbor_cannot_enter_through_a_result_replay() {
    let (w, host) = started("cx-new-neighbor");
    close(&w);
    let direct = success(w.start_declared(&w.tree, "one"));
    let file = w
        .runs()
        .join(format!("{}.jsonl", direct["run_id"].as_str().unwrap()));
    let mut rows = prefix(&w, &host, 3);
    rows.push(json!({"ordinal":5,"type":"response_item","payload":{"type":"message"}}));
    let replay = || {
        command(
            &w,
            &[
                "ingest",
                "codex",
                "--file",
                "cx.jsonl",
                "--from-ordinal",
                "4",
                "--to-ordinal",
                "5",
            ],
        )
    };
    write_log(&w, &rows);
    success(replay());
    import(&w, &host, "3");
    let prior = fs::read(&file).unwrap();
    rows[3]["payload"] = json!({"type":"web_search_call","status":"completed"});
    rows.push(result(6, "private-call", CALL, Some(true)));
    write_log(&w, &rows);
    reject_other(replay(), "ambiguous_usage_overlap");
    assert_eq!(fs::read(&file).unwrap(), prior);
    // The narrower selection adds evidence only for the known function.
    assert_eq!(success(direct_suffix(&w))["events_written"], 1);
    rebuild(&w);
    assert_eq!(task(&w)["tool_total_attempts"], 1);
}
