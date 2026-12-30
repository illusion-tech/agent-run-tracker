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
    // The predecessor is still open. Only an explicit target can finish it.
    let transferred = fs::read(w.pointer()).unwrap();
    let previous = a["run_id"].as_str().unwrap();
    assert_eq!(
        refused(w.run(
            &w.tree,
            &["end", "--status", "cancelled", "--expect-run", previous],
        )),
        "active_run_mismatch"
    );
    assert_eq!(fs::read(w.pointer()).unwrap(), transferred);
    assert_eq!(fs::read(file).unwrap(), before);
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

#[test]
fn backfill_import_binds_only_the_selected_bytes_across_replay_and_rebuild() {
    use agent_run_tracker::{schema::EventEnvelope, store::TelemetryDb};

    let w = Workspace::new("history-binding");
    w.commit();
    success(w.start(&w.tree, "one"));
    let pointer = fs::read(w.pointer()).unwrap();
    let header = json!({"ordinal":0,"type":"session_meta","payload":{"id":"private-past"}});
    let request = |n: u64| {
        json!({"ordinal":n,"timestamp_ms":1_600_000_000_000_u64+n*1000,
        "type":"token_usage_record","payload":{"response_id":format!("r{n}"),"model":"gpt-6-astra",
        "usage":{"input_tokens":11,"output_tokens":3,"cached_input_tokens":0,"cache_write_input_tokens":0}}})
    };
    let selected = format!("{header}\r\n{}\r\n", request(1));
    let proof = history(&w, &selected);
    save(&w, "history.json", &proof);
    let key = success(backfill(&w, None));
    let hist = success(backfill(&w, key["selection"].as_str()));
    let id = hist["run_id"].as_str().unwrap();
    let month = hist["year_month"].as_str().unwrap();
    let destination =
        agent_run_tracker::write::resolve_run_file(&w.data, "demo", month, id).unwrap();
    let prior = fs::read(&destination).unwrap();
    let input = w.tree.join("past.jsonl");
    let full = format!("{selected}{}\n", request(2));
    let import = |extra: &[&str]| {
        read(
            &w,
            &[
                &[
                    "ingest",
                    "codex",
                    "--file",
                    "past.jsonl",
                    "--run",
                    id,
                    "--year-month",
                    month,
                ][..],
                extra,
            ]
            .concat(),
        )
    };
    for invalid in [
        full.replace("private-past", "private-other"),
        full.replace("r1", "changed"),
    ] {
        fs::write(&input, invalid).unwrap();
        assert_eq!(refused(import(&[])), "unverified_backfill_source");
    }
    fs::write(&input, &full).unwrap();
    assert_eq!(
        refused(import(&["--from-ordinal", "0", "--to-ordinal", "2"])),
        "backfill_selection_outside_interval"
    );
    assert_eq!(
        refused(import(&["--source-anchor", "other"])),
        "backfill_session_mismatch"
    );
    assert_eq!(fs::read(&destination).unwrap(), prior);
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);

    let selection = ["--from-ordinal", "0", "--to-ordinal", "1"];
    assert!(
        success(import(&selection))["events_written"]
            .as_u64()
            .unwrap()
            > 0
    );
    let written = fs::read_to_string(&destination).unwrap();
    assert!(!written.contains("private-past"));
    assert!(written.contains("backfill_import"));
    assert_eq!(success(import(&selection))["events_written"], 0);
    // Even an unfiltered adapter cannot see a tail outside the registered bytes.
    assert_eq!(success(import(&[]))["events_written"], 0);
    assert_eq!(fs::read_to_string(&destination).unwrap(), written);
    let detail = || {
        success(read(
            &w,
            &["report", "runs", &work_item("task"), "--run", id],
        ))["runs"][0]
            .clone()
    };
    let row = detail();
    assert_eq!(row["metric_coverage"]["total_tokens"]["value"], 14);
    assert_eq!(row["timing"]["observed_requests"], 1);
    assert_eq!(row["timing"]["backfill_coverage"]["unverified_records"], 0);
    assert!(
        row["timing"]["backfill_coverage"]["verified_records"]
            .as_u64()
            .unwrap()
            > 0
    );
    success(read(&w, &["validate"]));
    success(read(&w, &["sync", "rebuild"]));
    assert_eq!(row, detail());
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);

    // Old, otherwise valid data stays readable. Import evidence can only
    // verify the exact previously stored rows of this registration.
    let rows: Vec<EventEnvelope> = written
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let (last, earlier) = rows.split_last().unwrap();
    let mut db = TelemetryDb::open(&w.root.join("incremental.db")).unwrap();
    db.ingest_events(earlier).unwrap();
    let timing = |db: &TelemetryDb| db.list_runs(None, None).unwrap().remove(0).timing;
    let unverified = timing(&db);
    assert_eq!(unverified.diagnostics, ["unverified_backfill_usage"]);
    assert!(
        unverified
            .backfill_coverage
            .as_ref()
            .unwrap()
            .unverified_records
            > 0
    );
    use agent_run_tracker::{
        identity::PublicAnchor,
        schema::{EventPayload, ExecutionFact},
    };
    let EventPayload::ExecutionEvidence {
        fact: ExecutionFact::BackfillImport(receipt),
    } = &last.payload
    else {
        panic!("missing receipt")
    };
    for wrong_registration in [true, false] {
        let mut bad = receipt.clone();
        let other = PublicAnchor::derive("test", "unrelated");
        if wrong_registration {
            bad.registration = other;
        } else {
            bad.records = vec![other];
        }
        let event = ExecutionFact::BackfillImport(bad).event(id, last.recorded_at_ms.unwrap());
        assert!(
            db.ingest_events(&[event])
                .unwrap_err()
                .contains("invalid_backfill_import")
        );
        assert_eq!(timing(&db), unverified);
    }
    assert_eq!(db.ingest_events(&rows).unwrap(), 1);
    assert_eq!(db.ingest_events(&rows).unwrap(), 0);
    assert_eq!(serde_json::to_value(timing(&db)).unwrap(), row["timing"]);
}

#[test]
fn backfill_preserves_native_ordinals_without_reading_an_unrelated_prefix_or_tail() {
    let w = Workspace::new("ordinal-subset");
    w.commit();
    w.declare(&w.tree);
    let selected = concat!(
        "{\"ordinal\":70,\"type\":\"session_meta\",\"payload\":{\"id\":\"private-past\"}}\n",
        "{\"ordinal\":72,\"type\":\"token_usage_record\",\"payload\":{\"response_id\":\"R\",\"model\":\"gpt-6-astra\",\"usage\":{\"input_tokens\":12,\"output_tokens\":3}}}\n"
    );
    let mut proof = history(&w, selected);
    proof["source"]["first"] = json!(2);
    proof["source"]["last"] = json!(3);
    save(&w, "history.json", &proof);
    fs::write(
        w.tree.join("past.jsonl"),
        format!("outside\n{selected}outside"),
    )
    .unwrap();
    let preview = success(backfill(&w, None));
    let hist = success(backfill(&w, preview["selection"].as_str()));
    let id = hist["run_id"].as_str().unwrap();
    let import = |from: &str| {
        read(
            &w,
            &[
                "ingest",
                "codex",
                "--run",
                id,
                "--year-month",
                hist["year_month"].as_str().unwrap(),
                "--file",
                "past.jsonl",
                "--from-ordinal",
                from,
                "--to-ordinal",
                "72",
            ],
        )
    };
    assert_eq!(refused(import("2")), "backfill_selection_outside_interval");
    assert!(success(import("70"))["events_written"].as_u64().unwrap() > 0);
    assert_eq!(success(import("70"))["events_written"], 0);
    success(read(&w, &["validate"]));
    assert!(!w.pointer().exists());
}

fn register_log(w: &Workspace, harness: &str, session: &str, bytes: &str) -> Value {
    let mut proof = history(w, bytes);
    proof["target"]["session_id"] = json!(session);
    proof["target"]["harness_id"] = json!(harness);
    save(w, "history.json", &proof);
    let preview = success(backfill(w, None));
    success(backfill(w, preview["selection"].as_str()))
}

fn import_log(w: &Workspace, run: &Value, adapter: &str, extra: &[&str]) -> Output {
    let mut args = vec![
        "ingest",
        adapter,
        "--file",
        "past.jsonl",
        "--run",
        run["run_id"].as_str().unwrap(),
        "--year-month",
        run["year_month"].as_str().unwrap(),
    ];
    args.extend_from_slice(extra);
    read(w, &args)
}

fn log_file(w: &Workspace, run: &Value) -> PathBuf {
    agent_run_tracker::write::resolve_run_file(
        &w.data,
        "demo",
        run["year_month"].as_str().unwrap(),
        run["run_id"].as_str().unwrap(),
    )
    .unwrap()
}

fn log_report(w: &Workspace, run: &Value) -> Value {
    success(read(
        w,
        &[
            "report",
            "runs",
            &work_item("task"),
            "--run",
            run["run_id"].as_str().unwrap(),
        ],
    ))["runs"][0]
        .clone()
}

#[test]
fn backfill_checks_the_antigravity_conversation_that_names_the_request() {
    let w = Workspace::new("backfill-antigravity");
    w.commit();
    success(w.start(&w.tree, "one"));
    let pointer = fs::read(w.pointer()).unwrap();
    let planner = json!({"session_id":"conv-a","step_index":1,"source":"MODEL",
        "type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z",
        "model":"gemini-4-neon-medium","input_tokens":10,"output_tokens":2});
    let bytes = format!("{planner}\n");
    let run = register_log(&w, "google/antigravity/desktop", "conv-a", &bytes);
    let id = run["run_id"].as_str().unwrap();
    let month = run["year_month"].as_str().unwrap();
    let destination = log_file(&w, &run);
    let source = crate::antigravity_transcript(&w.tree, "conv-a");
    let wrong = crate::antigravity_transcript(&w.tree, "conv-b");
    let copy = crate::antigravity_transcript(&w.tree.join("backup"), "conv-a");
    for path in [&source, &wrong, &copy] {
        fs::write(path, &bytes).unwrap();
    }
    let import = |path: &Path, anchor: Option<&str>| {
        let mut args = vec![
            "ingest",
            "antigravity",
            "--file",
            path.to_str().unwrap(),
            "--run",
            id,
            "--year-month",
            month,
        ];
        if let Some(anchor) = anchor {
            args.extend(["--source-anchor", anchor]);
        }
        read(&w, &args)
    };
    assert!(
        success(import(&source, None))["events_written"]
            .as_u64()
            .unwrap()
            > 0
    );
    let written = fs::read(&destination).unwrap();
    assert_eq!(refused(import(&wrong, None)), "backfill_session_mismatch");
    assert_eq!(success(import(&copy, None))["events_written"], 0);
    assert_eq!(
        success(import(Path::new("past.jsonl"), Some("conv-a")))["events_written"],
        0
    );
    assert_eq!(fs::read(&destination).unwrap(), written);
    let row = log_report(&w, &run);
    assert_eq!(row["metric_coverage"]["total_tokens"]["value"], 12);
    assert_eq!(row["timing"]["observed_requests"], 1);
    assert_eq!(row["timing"]["backfill_coverage"]["verified_records"], 1);
    assert_eq!(row["timing"]["backfill_coverage"]["unverified_records"], 0);
    success(read(&w, &["validate"]));
    success(read(&w, &["sync", "rebuild"]));
    assert_eq!(log_report(&w, &run), row);
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
}

#[test]
fn backfill_copilot_only_the_registered_conversation_can_be_verified() {
    const A: &str = "session-tool-fixture";
    const B: &str = "session-other-fixture";
    let source = include_str!("../fixtures/copilot-cli-1.0.125/tool-otel.jsonl");
    // The projection identifies A on the root. Native spans retain their own
    // gen_ai.conversation.id even when two sessions share one export.
    let single = source.replacen('{', &format!("{{\"session_id\":\"{A}\","), 1);
    let other = source
        .replace("-fixture", "-other-fixture")
        .replace("session-tool-other-fixture", B);
    // A second root without a finished chat is evidence of ambiguity too.
    let root = other.lines().next().unwrap();
    for (bytes, rejection) in [
        (
            format!("{single}{other}"),
            Some("copilot_multiple_source_sessions"),
        ),
        (
            format!("{single}{root}\n"),
            Some("unverified_backfill_session"),
        ),
        (single, None),
    ] {
        let w = Workspace::new("backfill-copilot");
        w.commit();
        success(w.start(&w.tree, "one"));
        let pointer = fs::read(w.pointer()).unwrap();
        let run = register_log(&w, "github/copilot/desktop", A, &bytes);
        let file = log_file(&w, &run);
        let import = |extra: &[&str]| import_log(&w, &run, "copilot-otel", extra);
        let original = fs::read(&file).unwrap();
        if let Some(code) = rejection {
            let err = import(&[]);
            assert!(!err.status.success());
            assert!(
                String::from_utf8_lossy(&err.stderr).contains(code),
                "{err:?}"
            );
            assert_eq!(fs::read(&file).unwrap(), original);
        }
        let select = ["--session", A];
        let first = if rejection.is_some() {
            import(&select)
        } else {
            import(&[])
        };
        assert!(success(first)["events_written"].as_u64().unwrap() > 0);
        let saved = fs::read(&file).unwrap();
        assert_eq!(
            refused(import(&["--session", B])),
            "backfill_session_mismatch"
        );
        assert_eq!(success(import(&select))["events_written"], 0);
        assert_eq!(fs::read(&file).unwrap(), saved);
        let row = log_report(&w, &run);
        assert_eq!(row["metric_coverage"]["total_tokens"]["value"], 37);
        assert_eq!(row["timing"]["observed_requests"], 2);
        assert_eq!(row["timing"]["backfill_coverage"]["verified_records"], 11);
        assert_eq!(row["timing"]["backfill_coverage"]["unverified_records"], 0);
        success(read(&w, &["validate"]));
        success(read(&w, &["sync", "rebuild"]));
        assert_eq!(log_report(&w, &run), row);
        assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    }
}

#[test]
fn backfill_checks_native_content_even_without_an_explicit_selector() {
    use crate::session_events::{
        OPUS, SESSION, init, listed, page, reply, result, starting, total,
    };
    let turns = page(&listed(vec![
        starting(0, "r0", json!({})),
        init(10_000, "2.1.357"),
        reply(10_500, "m1", [2, 10, 3], &[]),
        result(
            12_000,
            "r1",
            [2, 10, 3, 5],
            json!({OPUS: total([2, 10, 3, 5])}),
        ),
    ]));
    let claude = "anthropic/claude-code/cli";
    let otel = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/claude_code_otel/session.otlp.jsonl"),
    )
    .unwrap();
    let cli = concat!(
        "{\"type\":\"thread.started\",\"thread_id\":\"actual-thread\"}\n",
        "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":10,\"output_tokens\":3}}\n"
    );
    for (adapter, harness, native, raw) in [
        (
            "copilot-otel",
            "github/copilot/desktop",
            "session-tool-fixture",
            include_str!("../fixtures/copilot-cli-1.0.125/tool-otel.jsonl"),
        ),
        ("codex", "openai/codex/cli", "actual-thread", cli),
        (
            "claude-code-otel",
            claude,
            "648d92dd-8f69-47e1-8981-c7103a4e002f",
            otel.as_str(),
        ),
        ("claude-code-events", claude, SESSION, turns.as_str()),
    ] {
        for registered in ["wrong-session", native] {
            let w = Workspace::new("backfill-native");
            w.declare(&w.tree);
            // A private registration field does not override a native
            // thread, span attribute or embedded session event.
            let (head, tail) = raw.split_once('\n').unwrap_or((raw, ""));
            let mut first: Value = serde_json::from_str(head).unwrap();
            first["session_id"] = json!(registered);
            let bytes = format!("{first}\n{tail}");
            let run = register_log(&w, harness, registered, &bytes);
            let extra = if adapter == "codex" {
                &["--execution-id", "stable-execution"][..]
            } else {
                &[]
            };
            let path = log_file(&w, &run);
            let before = fs::read(&path).unwrap();
            let out = import_log(&w, &run, adapter, extra);
            if registered != native {
                assert_eq!(refused(out), "backfill_session_mismatch", "{adapter}");
                assert_eq!(fs::read(path).unwrap(), before);
            } else {
                assert!(
                    success(out)["events_written"].as_u64().unwrap() > 0,
                    "{adapter}"
                );
                let row = log_report(&w, &run);
                let coverage = &row["timing"]["backfill_coverage"];
                assert!(
                    coverage["verified_records"].as_u64().unwrap() > 0,
                    "{adapter}"
                );
                assert_eq!(coverage["unverified_records"], 0);
            }
            assert!(!w.pointer().exists());
        }
    }
}

#[test]
fn backfill_accepts_the_session_named_by_a_claude_transcript() {
    let w = Workspace::new("backfill-transcript");
    w.declare(&w.tree);
    let transcript = json!({"type":"assistant","uuid":"msg-a","parentUuid":null,
        "sessionId":"native","version":"2.1.335","timestamp":"2026-12-08T10:00:00Z",
        "message":{"id":"msg","model":"claude","stop_reason":"end_turn","content":[],
            "usage":{"input_tokens":7,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":5}}});
    let run = register_log(
        &w,
        "anthropic/claude-code/cli",
        "native",
        &format!("{transcript}\n"),
    );
    success(import_log(&w, &run, "claude-code", &["--finalize"]));
    let row = log_report(&w, &run);
    assert_eq!(row["metric_coverage"]["total_tokens"]["value"], 12);
    assert_eq!(row["timing"]["backfill_coverage"]["unverified_records"], 0);
}

#[test]
fn backfill_refuses_missing_session_evidence_even_with_a_matching_selector() {
    let w = Workspace::new("backfill-missing");
    w.declare(&w.tree);
    let run = register_log(
        &w,
        "anthropic/claude-code/cli",
        "native",
        "{\"session_id\":\"native\",\"resourceMetrics\":[]}\n",
    );
    let path = log_file(&w, &run);
    let before = fs::read(&path).unwrap();
    for extra in [&[][..], &["--source-anchor", "native"]] {
        assert_eq!(
            refused(import_log(&w, &run, "claude-code-otel", extra)),
            "unverified_backfill_session"
        );
    }
    assert_eq!(fs::read(path).unwrap(), before);
}
