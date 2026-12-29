use super::*;
use serde_json::json;

fn evidence(prev: &Value, source: &str, name: &str) -> Value {
    json!({"schema_version":1,"dataset":"demo","task_id":work_item("task"),"evidence_id":format!("{}-{}",source,name),
        "target":{"session_id":name,"harness_id":"openai/codex/cli","harness_version":"unknown","role":"review"},
        "source":{"run_id":prev["run_id"],"year_month":prev["year_month"],"session_id":source,"released":true}})
}
fn command(w: &Workspace, file: &str, token: Option<&str>) -> Output {
    let mut args = vec!["handoff", "--evidence-file", file];
    if let Some(s) = token {
        args.extend(["--expect-selection", s])
    }
    w.run(&w.tree, &args)
}
fn refused(out: Output) -> String {
    assert!(!out.status.success(), "{out:?}");
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    err["code"].as_str().unwrap().to_owned()
}
fn save(w: &Workspace, file: &str, proof: &Value) {
    fs::write(w.tree.join(file), proof.to_string()).unwrap()
}
fn preview(w: &Workspace, file: &str, proof: &Value) -> String {
    save(w, file, proof);
    let v = success(command(w, file, None));
    assert_eq!(v["written"], 0);
    v["selection"].as_str().unwrap().to_owned()
}
fn read(w: &Workspace, action: &[&str]) -> Output {
    w.command(&w.tree)
        .args(["--repo", "demo", "--data-repo"])
        .arg(&w.data)
        .args(action)
        .output()
        .unwrap()
}

#[test]
fn handoff_keeps_unfinished_owners_for_late_import_and_cross_month_return() {
    let w = Workspace::new("handoff-return");
    w.declare(&w.tree);
    let a = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            &work_item("task"),
            "--year-month",
            "2000-01",
        ],
    ));
    let file = Path::new(a["jsonl_path"].as_str().unwrap());
    let before = fs::read(file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    let mut p = evidence(&a, "private-A", "private-B");
    p["source"]["range"] = json!({"first":3,"last":7});
    let key = preview(&w, "transfer", &p);
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    assert_eq!(
        fs::read_dir(file.parent().unwrap().parent().unwrap())
            .unwrap()
            .count(),
        1
    );
    let b = success(command(&w, "transfer", Some(&key)));
    assert_eq!(b["origin"]["disposition"], "sealed");
    assert_eq!(b["origin"]["previous"], a["run_id"]);
    assert_ne!(b["year_month"], a["year_month"]);
    assert_eq!(fs::read(file).unwrap(), before);
    assert_eq!(success(command(&w, "transfer", Some(&key)))["written"], 0);
    let p = evidence(&b, "private-B", "private-A");
    let key = preview(&w, "return", &p);
    let c = success(command(&w, "return", Some(&key)));
    assert_ne!(a["run_id"], c["run_id"]);
    assert_eq!(c["origin"]["disposition"], "range_pending");
    assert_eq!(c["origin"]["previous"], b["run_id"]);
    assert_eq!(
        success(w.run(&w.tree, &["status"]))["active"]["run_id"],
        c["run_id"]
    );
    let pointer = fs::read(w.pointer()).unwrap();
    success(w.run(
        &w.tree,
        &[
            "end",
            "--run",
            a["run_id"].as_str().unwrap(),
            "--year-month",
            "2000-01",
            "--status",
            "cancelled",
        ],
    ));
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    for r in [&b, &c] {
        let path = agent_run_tracker::write::resolve_run_file(
            &w.data,
            "demo",
            r["year_month"].as_str().unwrap(),
            r["run_id"].as_str().unwrap(),
        )
        .unwrap();
        let rows = fs::read_to_string(path).unwrap();
        assert!(!rows.contains("private-"));
        assert!(
            serde_json::from_str::<Value>(rows.lines().next().unwrap()).unwrap()["parent_run_id"]
                .is_null()
        );
    }
    success(read(&w, &["validate"]));
    success(read(&w, &["sync", "rebuild"]));
}

#[test]
fn handoff_refuses_live_continuing_unrelated_or_changed_owners_and_detects_terminal_pointer() {
    let w = Workspace::new("handoff-invalid");
    let a = success(w.start(&w.tree, "task"));
    let pointer = fs::read(w.pointer()).unwrap();
    let p = evidence(&a, "private-A", "private-B");
    for (path, v) in [
        ("/source/released", json!(false)),
        ("/source/year_month", json!("2011-01")),
        ("/target/session_id", json!("private-A")),
        ("/task_id", json!(work_item("two"))),
        ("/dataset", json!("other")),
    ] {
        let mut bad = p.clone();
        *bad.pointer_mut(path).unwrap() = v;
        save(&w, "bad", &bad);
        assert!(!command(&w, "bad", None).status.success());
        assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    }
    let key = preview(&w, "transfer", &p);
    success(w.run(
        &w.tree,
        &[
            "end",
            "--run",
            a["run_id"].as_str().unwrap(),
            "--year-month",
            MONTH,
            "--status",
            "cancelled",
        ],
    ));
    assert_eq!(
        success(w.run(&w.tree, &["status"]))["pointer_state"],
        "ended_pending_cleanup"
    );
    assert_eq!(
        refused(command(&w, "transfer", Some(&key))),
        "registration_selection_changed"
    );
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    let key = preview(&w, "transfer", &p);
    assert_eq!(
        success(command(&w, "transfer", Some(&key)))["origin"]["disposition"],
        "ended"
    );
}

#[test]
fn competing_handoffs_cannot_fork_or_replace_the_winner() {
    let w = Workspace::new("handoff-race");
    let a = success(w.start(&w.tree, "task"));
    let keys = ["one", "two"].map(|f| (f, preview(&w, f, &evidence(&a, "a", f))));
    let gate = Barrier::new(2);
    let results = thread::scope(|s| {
        let handles = keys.each_ref().map(|(f, k)| {
            s.spawn(|| {
                gate.wait();
                command(&w, f, Some(k))
            })
        });
        handles.map(|h| h.join().unwrap())
    });
    let mut winners = results.into_iter().filter(|o| o.status.success());
    let next = success(winners.next().unwrap());
    assert!(winners.next().is_none());
    assert_eq!(
        success(w.run(&w.tree, &["status"]))["active"]["run_id"],
        next["run_id"]
    );
    assert_eq!(success(read(&w, &["validate"]))["files_checked"], 2);
}

fn history(w: &Workspace, records: &str) -> Value {
    use sha2::{Digest, Sha256};
    fs::write(
        w.tree.join("past.jsonl"),
        format!("{records}ignored private tail\n"),
    )
    .unwrap();
    json!({"schema_version":1,"dataset":"demo","task_id":work_item("task"),"evidence_id":"proof-history",
        "target":{"session_id":"private-past","harness_id":"openai/codex/desktop","harness_version":"unknown","role":"review"},
        "source":{"first":1,"last":records.lines().count(),"sha256":format!("{:x}",Sha256::digest(records.as_bytes()))}})
}
fn backfill(w: &Workspace, key: Option<&str>) -> Output {
    let mut args = vec![
        "backfill",
        "--file",
        "past.jsonl",
        "--evidence-file",
        "history.json",
    ];
    if let Some(k) = key {
        args.extend(["--expect-selection", k])
    }
    w.run(&w.tree, &args)
}

#[test]
fn backfill_preserves_unknowns_and_never_claims_an_unrelated_head_or_pointer() {
    let w = Workspace::new("history");
    let head = w.commit();
    let active = success(w.start(&w.tree, "one"));
    let pointer = fs::read(w.pointer()).unwrap();
    let records = "{\"type\":\"session_meta\",\"payload\":{\"id\":\"private-past\"}}\n";
    let mut h = history(&w, records);
    h["source"]["work_ended_at_ms"] = json!(500);
    save(&w, "history.json", &h);
    let pre = success(backfill(&w, None));
    assert!(pre["scope"]["base_oid"].is_null());
    assert_eq!(success(read(&w, &["validate"]))["files_checked"], 1);
    let key = pre["selection"].as_str();
    let run = success(backfill(&w, key));
    assert_ne!(active["run_id"], run["run_id"]);
    assert!(run["registered_at_ms"].as_i64().unwrap() > 500);
    assert!(run["origin"]["work_started_at_ms"].is_null());
    assert_eq!(run["origin"]["work_ended_at_ms"], 500);
    let file = agent_run_tracker::write::resolve_run_file(
        &w.data,
        "demo",
        run["year_month"].as_str().unwrap(),
        run["run_id"].as_str().unwrap(),
    )
    .unwrap();
    let text = fs::read_to_string(&file).unwrap();
    for secret in [
        &head,
        "private-past",
        "proof-history",
        "ignored private tail",
        "commit_linked",
    ] {
        assert!(!text.contains(secret));
    }
    let rows: Vec<agent_run_tracker::schema::EventEnvelope> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut db = agent_run_tracker::store::TelemetryDb::open(&w.root.join("check.db")).unwrap();
    assert_eq!(db.ingest_events(&rows[..2]).unwrap(), 2);
    assert!(
        db.ingest_events(&rows)
            .unwrap_err()
            .contains("late_run_registration")
    );
    assert!(
        db.list_runs(None, None).unwrap()[0]
            .timing
            .registration
            .is_none()
    );
    let mut fresh = agent_run_tracker::store::TelemetryDb::open(&w.root.join("fresh.db")).unwrap();
    assert_eq!(fresh.ingest_events(&rows).unwrap(), 3);
    assert_eq!(fresh.ingest_events(&rows).unwrap(), 0);
    assert!(
        fresh.list_runs(None, None).unwrap()[0]
            .timing
            .retrospective()
    );
    let replay = success(backfill(&w, key));
    assert_eq!(replay["written"], 0);
    assert_eq!(replay["run_id"], run["run_id"]);
    h["source"]["work_started_at_ms"] = json!(200);
    save(&w, "history.json", &h);
    assert_eq!(
        refused(backfill(&w, None)),
        "registration_evidence_conflict"
    );
    h["evidence_id"] = json!("fresh-but-overlapping");
    save(&w, "history.json", &h);
    assert_eq!(refused(backfill(&w, None)), "backfill_overlap");
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    assert_eq!(fs::read_to_string(file).unwrap(), text);
    success(read(&w, &["sync", "rebuild"]));
}

#[test]
fn backfill_validates_selected_bytes_session_and_output_before_writing() {
    let w = Workspace::new("history-commit");
    w.declare(&w.tree);
    let base = w.commit();
    let head = w.commit();
    let records = format!(
        "{}\n{}\n",
        json!({"session_id":"private-past"}),
        json!({"type":"commit_created","task_id":work_item("task"),"session_id":"private-past","oid":head})
    );
    let mut h = history(&w, &records);
    h["source"]["base_oid"] = json!(base);
    h["source"]["work_started_at_ms"] = json!(100);
    h["source"]["work_ended_at_ms"] = json!(200);
    for (field, value, code) in [
        (
            "output_oid",
            json!(&head[..9]),
            "unverified_backfill_commit",
        ),
        (
            "output_oid",
            json!("0000000000000000000000000000000000000000"),
            "unverified_backfill_commit",
        ),
        ("output_oid", json!(base), "missing_commit_receipt"),
        ("last", json!(3), "invalid_backfill_interval"),
        ("sha256", json!("invalid"), "unverified_backfill_source"),
        ("work_started_at_ms", json!(201), "invalid_run_registration"),
    ] {
        let mut wrong = h.clone();
        wrong["source"][field] = value;
        save(&w, "history.json", &wrong);
        assert_eq!(refused(backfill(&w, None)), code);
    }
    h["source"]["output_oid"] = json!(head);
    save(&w, "history.json", &h);
    let pre = success(backfill(&w, None));
    let key = pre["selection"].as_str();
    assert!(!w.pointer().exists());
    assert!(!w.runs().parent().unwrap().exists());
    fs::write(
        w.tree.join("past.jsonl"),
        records.replace("private-past", "another"),
    )
    .unwrap();
    assert_eq!(refused(backfill(&w, key)), "backfill_session_mismatch");
    fs::write(w.tree.join("past.jsonl"), records).unwrap();
    let run = success(backfill(&w, key));
    assert_eq!(run["written"], 4);
    assert_eq!(run["origin"]["output_oid"], head);
    assert_eq!(run_git(&w.tree, &["rev-parse", "HEAD"]), head);
    assert_eq!(run_git(&w.tree, &["log", "-1", "--format=%s"]), "work");
    assert!(!w.pointer().exists());
    success(w.run(
        &w.tree,
        &[
            "end",
            "--run",
            run["run_id"].as_str().unwrap(),
            "--year-month",
            run["year_month"].as_str().unwrap(),
            "--status",
            "succeeded",
        ],
    ));
    assert_eq!(success(backfill(&w, key))["written"], 0);
    let report = success(read(&w, &["report", "task", &work_item("task")]));
    let row = &report["runs"][0];
    assert_eq!(row["timing"]["work_elapsed_ms"], 100);
    assert!(row["timing"]["registration_elapsed_ms"].is_u64());
    assert!(row["wall_time_ms"].is_null());
    assert!(row["timing"]["observation_span_ms"].is_null());
    success(read(&w, &["validate"]));
    success(read(&w, &["sync", "rebuild"]));
}

#[test]
fn historical_requests_support_an_observation_span_without_inventing_a_work_interval() {
    let w = Workspace::new("early-segment");
    let head = w.commit();
    w.declare(&w.tree);
    let task = work_item("task");
    let a = success(w.run(
        &w.tree,
        &[
            "start",
            "--task",
            &task,
            "--harness",
            "openai/codex/desktop",
        ],
    ));
    let request = |ordinal: u64, at: i64| {
        json!({"ordinal":ordinal,"timestamp_ms":at,"type":"token_usage_record",
        "payload":{"response_id":format!("r{ordinal}"),"model":"gpt-6-astra","usage":{
        "input_tokens":11,"output_tokens":3,"cached_input_tokens":0,"cache_write_input_tokens":0}}})
    };
    let log = format!(
        "{}\n{}\n{}\n",
        json!({"ordinal":0,"type":"session_meta","payload":{"id":"old"}}),
        request(1, 1_600_000_000_000),
        request(2, 1_600_000_009_000)
    );
    fs::write(w.tree.join("past.jsonl"), log).unwrap();
    let ingest = |to: &str| {
        success(read(
            &w,
            &[
                "ingest",
                "codex",
                "--file",
                "past.jsonl",
                "--from-ordinal",
                "0",
                "--to-ordinal",
                to,
            ],
        ))
    };
    let report = || success(read(&w, &["report", "task", &task]))["runs"][0]["timing"].clone();
    ingest("1");
    let first = report();
    assert_eq!(first["timed_requests"], 1);
    assert!(first["diagnostics"].is_null());
    assert!(first["observation_span_ms"].is_null());
    ingest("2");
    success(w.run(&w.tree, &["link-commit", "--oid", &head]));
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let t = report();
    assert_eq!(t["registered_at_ms"], a["registered_at_ms"]);
    assert_eq!(t["observation_span_ms"], 9000);
    assert_eq!(
        t["diagnostics"],
        json!([
            "all_observed_requests_before_registration",
            "base_matches_output"
        ])
    );
    assert!(t["work_elapsed_ms"].is_null());
    assert!(t["registration_elapsed_ms"].is_u64());
    success(read(&w, &["sync", "rebuild"]));
    assert_eq!(report(), t);
}

#[test]
fn concurrent_backfills_publish_one_identity_and_leave_the_worktree_idle() {
    let w = Workspace::new("backfill-concurrent");
    w.declare(&w.tree);
    let h = history(&w, "{\"session_id\":\"private-past\"}\n");
    save(&w, "history.json", &h);
    let preview = success(backfill(&w, None));
    let key = preview["selection"].as_str();
    let barrier = Barrier::new(2);
    let mut pair = thread::scope(|s| {
        let handles = [0, 1].map(|_| {
            s.spawn(|| {
                barrier.wait();
                success(backfill(&w, key))
            })
        });
        handles.map(|h| h.join().unwrap())
    });
    pair.sort_by_key(|v| v["written"].as_u64());
    assert_eq!(pair[0]["run_id"], pair[1]["run_id"]);
    assert_eq!(pair[0]["written"], 0);
    assert_eq!(pair[1]["written"], 3);
    assert_eq!(success(read(&w, &["validate"]))["files_checked"], 1);
    assert!(!w.pointer().exists());
}
