//! Combinations of lifecycle events, launch evidence and local checkpoints.
use super::*;
use crate::active_run::with_readonly;

fn check_failed_append(
    w: &Workspace,
    id: &str,
    code: &str,
    submit: impl Fn(Option<&str>) -> Output,
) {
    let file = w.runs().join(format!("{id}.jsonl"));
    let original = fs::read(&file).unwrap();
    let dry = success(submit(None));
    let out = with_readonly(&file, || submit(dry["selection"].as_str()));
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err = failure(out);
    assert_eq!(fs::read(&file).unwrap(), original);
    let state = progress(w, id);
    assert_eq!(state["in_flight"]["committed"], 0);
    assert!(state["in_flight"]["prepared"].is_object());
    assert_eq!(state["next"], "checkpoint_replay_required");
    assert_eq!(err["outcome"], "partial", "{err}");
    assert_eq!(err["retry"], "verify_target");
    assert_eq!(err["code"], code);
    assert_eq!(err["steps"]["intent"], "completed");
    assert_eq!(err["steps"]["records"], "failed");
    assert_eq!(err["steps"]["checkpoint"], "not_started");
    assert!(!err.to_string().contains(id));
    let end = || {
        w.run(
            &w.tree,
            &[
                "end",
                "--status",
                "succeeded",
                "--checkpoint-source",
                FILES[0],
            ],
        )
    };
    assert_eq!(failure(end())["code"], "run_not_ready");
    assert_eq!(
        failure(submit(dry["selection"].as_str()))["code"],
        "stale_selection"
    );
    let recover = || {
        let p = success(submit(None));
        success(submit(p["selection"].as_str()))
    };
    assert!(recover()["events_written"].as_u64().unwrap() > 0);
    let durable = fs::read(&file).unwrap();
    assert_eq!(recover()["events_written"], 0);
    assert_eq!(fs::read(&file).unwrap(), durable);
    assert!(progress(w, id)["in_flight"].is_null());
    success(end());
    let report = compare(w);
    assert_eq!(report["requests"], 1);
    assert_eq!(report["total"], 400);
}

#[test]
fn readonly_desktop_run_reports_intent_and_recovers_once() {
    let (w, id) = direct("checkpoint-readonly-direct");
    fs::write(w.tree.join(FILES[0]), timed(1)).unwrap();
    // The same failure without an intent must remain an ordinary failure.
    let plain = success(desktop(&w, &id, "4", &[], None));
    let file = w.runs().join(format!("{id}.jsonl"));
    let err = failure(with_readonly(&file, || {
        desktop(&w, &id, "4", &[], plain["selection"].as_str())
    }));
    assert_eq!(err["outcome"], "failed");
    assert_eq!(err["steps"], json!({}));
    assert!(progress(&w, &id).is_null());
    check_failed_append(&w, &id, "runtime_error", |key| {
        desktop(&w, &id, "4", &["--checkpoint", "1", "4"], key)
    });
}

#[test]
fn readonly_t3_run_reports_intent_and_recovers_once() {
    let (w, id) = started("checkpoint-readonly-timeline");
    fs::write(w.tree.join(FILES[0]), history(1)).unwrap();
    let plan = window(&id, 1, 1);
    check_failed_append(&w, &id, "runtime_error", |key| {
        t3(
            &w,
            std::slice::from_ref(&id),
            &plan,
            &FILES[..1],
            Some(("1", "1")),
            key,
        )
    });
}

#[test]
fn readonly_t3_page_run_preserves_safe_code_and_recovers_once() {
    let (w, id) = started("checkpoint-readonly-pages");
    fs::write(w.tree.join(FILES[0]), history(1)).unwrap();
    check_failed_append(&w, &id, "host_write_failed", |key| {
        checkpoint_page(&w, &id, 1, 1, 1, "1", key)
    });
}

#[test]
fn readonly_second_t3_owner_counts_only_the_verified_append() {
    let (w, first) = started("checkpoint-readonly-second");
    let (_, second) = another(&w, "second", "one");
    let ids = [first, second];
    let mut plan = window(&ids[0], 1, 2);
    plan["recentRuns"][1]["fileIndex"] = json!(1);
    for (i, file) in FILES[..2].iter().enumerate() {
        fs::write(w.tree.join(file), timed(i + 1)).unwrap();
    }
    let submit = |key| t3(&w, &ids, &plan, &FILES[..2], Some(("1", "2")), key);
    let preview = success(submit(None));
    let before = snapshot(&w, &ids);
    let file = w.runs().join(format!("{}.jsonl", ids[1]));
    let err = failure(with_readonly(&file, || {
        submit(preview["selection"].as_str())
    }));
    let after = snapshot(&w, &ids);
    assert_eq!(after[1], before[1]);
    let written = after[0].lines().count() - before[0].lines().count();
    assert!(written > 0);
    assert_eq!(err["events_written"], written);
    assert_eq!(err["retry"], "verify_target");
    assert_eq!(err["outcome"], "partial");
    assert_eq!(err["steps"]["records"], "failed");
    assert_eq!(err["steps"]["targets"]["completed"], 1);
    assert_eq!(progress(&w, &ids[1])["in_flight"]["committed"], 1);
    import(&w, &ids, &plan, &FILES[..2], "2");
    assert_eq!(snapshot(&w, &ids)[0], after[0]);
    assert_eq!(
        import(&w, &ids, &plan, &FILES[..2], "2")["events_written"],
        0
    );
}

#[test]
fn readonly_journal_rejects_intent_before_records() {
    let (w, id) = direct("checkpoint-readonly-intent");
    fs::write(w.tree.join(FILES[0]), timed(1)).unwrap();
    let bounds = ["--checkpoint", "1", "4"];
    ingest_direct(&w, &id, "4", &bounds);
    let submit = |key| desktop(&w, &id, "4", &bounds, key);
    let preview = success(submit(None));
    let journal = fs::read_dir(w.data.join(".art/checkpoints"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let before = fs::read(&journal).unwrap();
    let err = failure(with_readonly(&journal, || {
        submit(preview["selection"].as_str())
    }));
    assert_eq!(fs::read(&journal).unwrap(), before);
    assert_eq!(err["code"], "checkpoint_unavailable");
    assert_eq!(err["outcome"], "failed");
    assert_eq!(err["retry"], "verify_target");
    assert_eq!(
        err["steps"],
        json!({"intent":"failed","records":"not_started","checkpoint":"not_started"})
    );
    assert!(progress(&w, &id)["in_flight"].is_null());
    assert_eq!(
        success(submit(preview["selection"].as_str()))["events_written"],
        0
    );
}

fn import(w: &Workspace, runs: &[String], plan: &Value, files: &[&str], last: &str) -> Value {
    let submit = |token: Option<&str>| t3(w, runs, plan, files, Some(("1", last)), token);
    let preview = success(submit(None));
    success(submit(preview["selection"].as_str()))
}

fn partial_end(w: &Workspace) {
    success(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--completeness",
            "partial",
            "--gap-reason",
            "missing_response_records",
        ],
    ));
}

#[test]
fn an_expired_unwritten_owner_stays_unconfirmed_while_new_launches_continue() {
    let (w, first) = started("checkpoint-expired-suffix");
    let (second_tree, second) = another(&w, "second", "one");
    let ids = [first, second];
    let files = &FILES[..2];
    fs::write(w.tree.join(files[0]), history(5)).unwrap();
    let later = |last| history_from(6, last, "private-other");
    fs::write(w.tree.join(files[1]), later(10)).unwrap();
    let mut initial = window(&ids[0], 1, 10);
    for row in &mut initial["recentRuns"].as_array_mut().unwrap()[5..] {
        row["fileIndex"] = json!(1);
    }
    let both = |key| t3(&w, &ids, &initial, files, Some(("1", "60")), key);
    let dry = success(both(None));
    let lock = w.runs().join(format!(".{}.jsonl.lock", ids[1]));
    fs::write(&lock, "").unwrap();
    assert_eq!(
        failure(both(dry["selection"].as_str()))["steps"]["targets"]["completed"],
        1
    );
    fs::remove_file(lock).unwrap();
    let prior = progress(&w, &ids[1]);
    let held = snapshot(&w, &ids);
    fs::write(w.tree.join(files[1]), later(60)).unwrap();
    let fresh = window(&ids[1], 11, 60);
    let resume = |key| t3(&w, &ids[1..], &fresh, &files[1..], Some(("1", "60")), key);
    let dry = success(resume(None));
    assert_eq!(
        dry["checkpoint_recovery"]["verified"],
        json!([{"first":1,"last":5}])
    );
    assert_eq!(
        dry["checkpoint_recovery"]["deferred"],
        json!([{"first":6,"last":10}])
    );
    assert_eq!(progress(&w, &ids[1]), prior);
    assert_eq!(snapshot(&w, &ids), held);
    // Even if the native session still matches, the path and prefix
    // are bound to the original review of the interrupted segment.
    fs::write(w.tree.join("substitute.jsonl"), later(60)).unwrap();
    let wrong = t3(
        &w,
        &ids[1..],
        &fresh,
        &["substitute.jsonl"],
        Some(("1", "60")),
        None,
    );
    assert_eq!(failure(wrong)["code"], "checkpoint_scope_changed");
    fs::write(
        w.tree.join(files[1]),
        later(60).replacen("private-reply", "changed", 1),
    )
    .unwrap();
    assert_eq!(
        failure(resume(dry["selection"].as_str()))["code"],
        "checkpoint_source_changed"
    );
    fs::write(w.tree.join(files[1]), later(60)).unwrap();
    assert_eq!(progress(&w, &ids[1]), prior);
    let result = success(resume(dry["selection"].as_str()));
    assert_eq!(result["checkpoint_recovery"], dry["checkpoint_recovery"]);
    let state = progress(&w, &ids[1]);
    assert!(state["in_flight"].is_null());
    assert_eq!(state["next"], "checkpoint_range_missing");
    assert_eq!(state["unconfirmed"], json!([{"first":6,"last":10}]));
    assert_eq!(state["deferred"][0]["run_id"], ids[1]);
    assert_eq!(state, progress(&w, &ids[0]));
    assert_eq!(snapshot(&w, &ids)[0], held[0]);
    assert_eq!(compare(&w)["requests"], 55);
    assert_eq!(
        failure(resume(dry["selection"].as_str()))["code"],
        "stale_selection"
    );
    assert_eq!(
        failure(w.run(&second_tree, &["end", "--status", "succeeded"]))["code"],
        "run_not_ready"
    );
    assert_eq!(
        import(&w, &ids[1..], &fresh, &files[1..], "60")["events_written"],
        0
    );
    let mut overlap = fresh.clone();
    overlap["fromOrdinal"] = json!(6);
    import(&w, &ids[1..], &overlap, &files[1..], "60");
    assert_eq!(
        progress(&w, &ids[1])["unconfirmed"],
        json!([{"first":6,"last":10}])
    );
    // Restored headers can close the hole in pieces, on the original owner.
    import(&w, &ids[1..], &window(&ids[1], 8, 10), &files[1..], "60");
    assert_eq!(
        progress(&w, &ids[1])["unconfirmed"],
        json!([{"first":6,"last":7}])
    );
    import(&w, &ids[1..], &window(&ids[1], 6, 7), &files[1..], "60");
    let final_state = progress(&w, &ids[0]);
    assert_eq!(final_state["next"], "verify_sources");
    assert_eq!(final_state["unconfirmed"], json!([]));
    assert_eq!(final_state["deferred"], json!([]));
    for id in &ids {
        end_other(&w, id);
    }
    let final_report = compare(&w);
    assert_eq!(final_report["requests"], 60);
    assert_eq!(final_report["total"], 24000);

    let (control, first) = started("checkpoint-expired-control");
    let (tree, second) = another(&control, "second", "one");
    let owners = [first, second];
    let mut whole = window(&owners[0], 1, 60);
    for row in &mut whole["recentRuns"].as_array_mut().unwrap()[5..] {
        row["fileIndex"] = json!(1);
    }
    for file in files {
        fs::copy(w.tree.join(file), control.tree.join(file)).unwrap();
    }
    let submit = |key| ingest(&control, &owners, &whole, files, key);
    let preview = success(submit(None));
    success(submit(preview["selection"].as_str()));
    for cwd in [&control.tree, &tree] {
        success(control.run(cwd, &["end", "--status", "succeeded"]));
    }
    assert_eq!(final_report, compare(&control));
}

#[test]
fn a_verified_owner_can_be_omitted_after_its_headers_expire() {
    let (w, a) = started("checkpoint-owners-slide");
    let (_, b) = another(&w, "second", "one");
    let ids = [a, b];
    let files = &FILES[..2];
    fs::write(w.tree.join(files[0]), timed(1)).unwrap();
    let later = history_from(2, 5, "private-other");
    fs::write(w.tree.join(files[1]), later).unwrap();
    let mut plan = window(&ids[0], 1, 4);
    for row in &mut plan["recentRuns"].as_array_mut().unwrap()[1..] {
        row["fileIndex"] = json!(1);
    }
    let both = |key| t3(&w, &ids, &plan, files, Some(("1", "5")), key);
    let dry = success(both(None));
    let lock = w.runs().join(format!(".{}.jsonl.lock", ids[1]));
    fs::write(&lock, "").unwrap();
    assert_eq!(
        failure(both(dry["selection"].as_str()))["steps"]["targets"]["completed"],
        1
    );
    fs::remove_file(lock).unwrap();
    let held = snapshot(&w, &ids);
    let suffix =
        |p: &Value, key: Option<&str>| t3(&w, &ids[1..], p, &files[1..], Some(("1", "5")), key);
    // The first two headers have expired. Launch 1 was committed, but
    // launch 2 belongs to the failed segment and must remain a real gap.
    let mut remaining = window(&ids[1], 3, 4);
    assert_eq!(
        failure(suffix(&remaining, None))["code"],
        "checkpoint_replay_required"
    );
    remaining["fromOrdinal"] = json!(2);
    let preview = success(suffix(&remaining, None));
    let first = w.runs().join(format!("{}.jsonl", ids[0]));
    fs::write(&first, "").unwrap();
    assert_eq!(
        failure(suffix(&remaining, preview["selection"].as_str()))["code"],
        "checkpoint_run_changed"
    );
    fs::write(&first, &held[0]).unwrap();
    success(suffix(&remaining, preview["selection"].as_str()));
    let state = progress(&w, &ids[1]);
    assert!(state["in_flight"].is_null());
    assert_eq!(state["confirmed"][0]["run_id"], ids[0]);
    assert_eq!(state["confirmed"][0]["gaps"], json!([]));
    assert_eq!(state["confirmed"][1]["gaps"][0]["ordinal"], 2);
    assert_eq!(
        state["confirmed"][1]["gaps"][0]["reason"],
        "missing_t3_turn"
    );
    let tail = window(&ids[1], 5, 5);
    let dry = success(suffix(&tail, None));
    success(suffix(&tail, dry["selection"].as_str()));
    assert_eq!(progress(&w, &ids[1])["next"], "checkpoint_pending");
    assert_eq!(snapshot(&w, &ids)[0], held[0]);
}

#[test]
fn corrupt_progress_does_not_block_other_runs_or_force_a_complete_end() {
    let (w, owner) = started("checkpoint-damaged");
    let (tree, other) = another(&w, "other", "one");
    fs::write(w.tree.join(FILES[0]), timed(1)).unwrap();
    fs::write(w.tree.join(FILES[1]), timed(2)).unwrap();
    let ids = [owner.clone()];
    import(&w, &ids, &window(&owner, 1, 1), &FILES[..1], "1");
    let journal = fs::read_dir(w.data.join(".art/checkpoints"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    fs::write(&journal, "{").unwrap();
    let end = || w.run(&w.tree, &["end", "--status", "succeeded"]);
    assert_eq!(failure(end())["code"], "checkpoint_unavailable");
    let owner_plan = window(&owner, 1, 1);
    let before = snapshot(&w, &ids);
    let direct = |key| ingest(&w, &ids, &owner_plan, &FILES[..1], key);
    let preview = success(direct(None));
    assert_eq!(
        failure(direct(preview["selection"].as_str()))["code"],
        "checkpoint_unavailable"
    );
    assert_eq!(snapshot(&w, &ids), before);
    let list_other = || w.run(&w.root, &["checkpoints", "--run", &other]);
    assert_eq!(success(list_other())["checkpoints"], json!([]));
    let plan = window(&other, 2, 2);
    let submit = |key| ingest(&w, std::slice::from_ref(&other), &plan, &FILES[1..2], key);
    let dry = success(submit(None));
    success(submit(dry["selection"].as_str()));
    success(w.run(&tree, &["end", "--status", "succeeded"]));
    let index = w
        .data
        .join(".art/checkpoint-owners")
        .join(journal.file_name().unwrap());
    fs::write(index, "{}").unwrap();
    assert_eq!(failure(list_other())["code"], "checkpoint_unavailable");
    assert_eq!(failure(end())["code"], "checkpoint_unavailable");
    partial_end(&w);
    assert_eq!(fs::read_to_string(journal).unwrap(), "{");
}

fn end_other(w: &Workspace, second: &str) {
    success(w.run(
        &w.tree,
        &[
            "end",
            "--run",
            second,
            "--year-month",
            MONTH,
            "--status",
            "succeeded",
            "--checkpoint-source",
            FILES[0],
            "--checkpoint-source",
            FILES[1],
        ],
    ));
}

// A declared missing response stays on the ended Run. Check every observed
// request against a single import with the same declarations, including the
// unknown task total. Replaying the journal must never revise the end.
fn compare_partial_pair(w: &Workspace) {
    let (control, first) = started("checkpoint-control-partial");
    let (tree, second) = another(&control, "second", "one");
    let runs = [first, second];
    let mut p = window(&runs[0], 1, 2);
    p["recentRuns"][1]["fileIndex"] = json!(1);
    for (i, path) in FILES[..2].iter().enumerate() {
        fs::write(control.tree.join(path), timed(i + 1)).unwrap();
    }
    let submit = |key: Option<&str>| ingest(&control, &runs, &p, &FILES[..2], key);
    let dry = success(submit(None));
    success(submit(dry["selection"].as_str()));
    partial_end(&control);
    success(control.run(&tree, &["end", "--status", "succeeded"]));
    let report = compare(w);
    assert_eq!(report, compare(&control));
    assert_eq!(report["requests"], 2);
    assert_eq!(report["input"], 600);
    assert_eq!(report["output"], 200);
    assert!(report["total"].is_null());
}

#[test]
fn an_interrupted_batch_can_replay_an_owner_that_ended_partial() {
    let (w, first) = started("checkpoint-partial-owner");
    let (_, second) = another(&w, "second", "one");
    let ids = [first, second];
    let files = &FILES[..2];
    for (i, path) in files.iter().enumerate() {
        fs::write(w.tree.join(path), timed(i + 1)).unwrap();
    }
    let mut p = window(&ids[0], 1, 2);
    p["recentRuns"][1]["fileIndex"] = json!(1);
    let dry = success(t3(&w, &ids, &p, files, Some(("1", "2")), None));
    let lock = w.runs().join(format!(".{}.jsonl.lock", ids[1]));
    fs::write(&lock, "").unwrap();
    let err = failure(t3(
        &w,
        &ids,
        &p,
        files,
        Some(("1", "2")),
        dry["selection"].as_str(),
    ));
    assert_eq!(err["steps"]["targets"]["completed"], 1, "{err}");
    fs::remove_file(lock).unwrap();
    let state = progress(&w, &ids[1]);
    assert_eq!(state["in_flight"]["committed"], 1);
    let stale = success(t3(&w, &ids, &p, files, Some(("1", "2")), None));
    partial_end(&w);
    let stored = snapshot(&w, &ids);
    let refused = failure(t3(
        &w,
        &ids,
        &p,
        files,
        Some(("1", "2")),
        stale["selection"].as_str(),
    ));
    assert_eq!(refused["code"], "stale_selection", "{refused}");
    assert_eq!(progress(&w, &ids[1]), state);
    assert_eq!(snapshot(&w, &ids), stored);
    import(&w, &ids, &p, files, "2");
    assert_eq!(snapshot(&w, &ids)[0], stored[0]);
    assert_eq!(progress(&w, &ids[1])["next"], "verify_sources");
    assert_eq!(import(&w, &ids, &p, files, "2")["events_written"], 0);
    end_other(&w, &ids[1]);
    compare_partial_pair(&w);
}

#[test]
fn a_closed_owner_can_settle_its_pending_turn_but_cannot_expand() {
    let (w, first) = started("checkpoint-handoff");
    let (_, second) = another(&w, "second", "one");
    let ids = [first, second];
    let full = timed(1);
    fs::write(
        w.tree.join(FILES[0]),
        full.lines()
            .take(4)
            .map(|l| format!("{l}\n"))
            .collect::<String>(),
    )
    .unwrap();
    let mut p = window(&ids[0], 1, 1);
    p["thread"]["activeRunId"] = json!(host(1));
    p["recentRuns"][0]["status"] = json!("running");
    import(&w, &ids[..1], &p, &FILES[..1], "2");
    partial_end(&w);
    let prior = snapshot(&w, &ids)[0].clone();
    fs::write(w.tree.join(FILES[0]), full).unwrap();
    // A late import may refresh an existing launch only.
    fs::write(w.tree.join(FILES[1]), timed(2)).unwrap();
    let next = window(&ids[1], 2, 2);
    import(&w, &ids[1..], &next, &FILES[1..2], "2");
    let closed = window(&ids[0], 1, 1);
    let ordinary = success(ingest(&w, &ids[..1], &closed, &FILES[..1], None));
    success(ingest(
        &w,
        &ids[..1],
        &closed,
        &FILES[..1],
        ordinary["selection"].as_str(),
    ));
    assert_eq!(progress(&w, &ids[1])["next"], "checkpoint_pending");
    assert_eq!(
        import(&w, &ids[..1], &closed, &FILES[..1], "2")["events_written"],
        0
    );
    assert!(snapshot(&w, &ids)[0].starts_with(&prior));
    assert_eq!(progress(&w, &ids[0])["next"], "verify_sources");
    end_other(&w, &ids[1]);
    compare_partial_pair(&w);
}

#[test]
fn an_ended_run_cannot_start_a_checkpoint_or_claim_an_unseen_launch() {
    for existing in [false, true] {
        let (w, id) = started("checkpoint-closed-bounds");
        let ids = [id.clone()];
        fs::write(w.tree.join(FILES[0]), history(2)).unwrap();
        let first = window(&id, 1, 1);
        if existing {
            import(&w, &ids, &first, &FILES[..1], "2");
        }
        partial_end(&w);
        let before = snapshot(&w, &ids);
        let state = progress(&w, &id);
        let plan = if existing { window(&id, 2, 2) } else { first };
        let err = failure(t3(&w, &ids, &plan, &FILES[..1], Some(("1", "2")), None));
        assert_eq!(err["code"], "checkpoint_unsupported", "{err}");
        assert_eq!(snapshot(&w, &ids), before);
        assert_eq!(progress(&w, &id), state);
    }
}

#[test]
fn verified_children_can_be_imported_between_root_batches() {
    let run = |checkpoint: bool, engine: &str| {
        let (w, id) = started("checkpoint-child");
        if engine == CX {
            let session = "private-session-shared";
            let child = "private-alpha";
            let mut raw: Vec<Value> = CODEX
                .lines()
                .map(|s| serde_json::from_str(s).unwrap())
                .collect();
            raw[0]["payload"] = json!({"session_id":session,"id":child,"parent_thread_id":session,"cli_version":"0.180.0"});
            raw[1]["payload"]["session_id"] = json!(session);
            raw[1]["payload"]["thread_id"] = json!(child);
            raw[1]["timestamp_ms"] = json!(1796351970000_i64);
            log(&w, "cx.jsonl", &raw);
            let mut proof = cx(&id);
            proof["instance_id"] = json!("codex");
            proof["agent_ref"] = json!("child-1");
            proof["session_id"] = json!(session);
            proof["thread_id"] = json!(child);
            proof["native_delegation"] = json!({"parent_thread_id":session,"child_thread_id":child,"delegation_id":"private-delegate"});
            fs::write(w.tree.join("cx.json"), proof.to_string()).unwrap();
        }
        let ids = [id.clone()];
        fs::write(w.tree.join(FILES[0]), history(2)).unwrap();
        for n in 1..=2 {
            let plan = window(&id, n, n);
            let submit = |token: Option<&str>| {
                t3(
                    &w,
                    &ids,
                    &plan,
                    &FILES[..1],
                    checkpoint.then_some(("1", "2")),
                    token,
                )
            };
            let dry = success(submit(None));
            success(submit(dry["selection"].as_str()));
            if n == 1 {
                let prior = progress(&w, &id);
                let child = |key: Option<&str>| {
                    collect_for(&w, &id, engine, key, (engine == CX).then_some("child-1"))
                };
                for replay in [false, true] {
                    let dry = success(child(None));
                    assert_eq!(dry["binding"]["agent_ref"], "child-1");
                    let imported = success(child(dry["selection"].as_str()));
                    assert_eq!(imported["events_written"] == 0, replay);
                }
                assert_eq!(progress(&w, &id), prior);
                if checkpoint {
                    let root = success(ingest(&w, &ids, &plan, &FILES[..1], None));
                    let err = failure(ingest(
                        &w,
                        &ids,
                        &plan,
                        &FILES[..1],
                        root["selection"].as_str(),
                    ));
                    assert_eq!(err["code"], "checkpoint_scope_changed");
                }
            }
        }
        let mut args = vec!["end", "--status", "succeeded"];
        if checkpoint {
            args.extend(["--checkpoint-source", FILES[0]]);
            let check = success(w.run(&w.tree, &["readiness", "--checkpoint-source", FILES[0]]));
            assert_eq!(check["checkpoint"]["verification"], "verified");
            assert_eq!(check["can_declare_complete"], engine == CX);
        }
        // This Antigravity child has no response end timestamp. Its
        // independent gap must still block a complete checkpointed end.
        if engine == AG {
            if checkpoint {
                failure(w.run(&w.tree, &args));
            }
            args.extend([
                "--completeness",
                "partial",
                "--gap-reason",
                "missing_response_end_timestamp",
            ]);
        }
        success(w.run(&w.tree, &args));
        compare(&w)
    };
    for engine in [CX, AG] {
        let baseline = run(false, engine);
        assert_eq!(baseline["requests"], 3);
        assert_eq!(baseline["input"], if engine == CX { 900 } else { 1100 });
        assert_eq!(baseline["output"], 300);
        assert_eq!(run(true, engine), baseline);
    }
}

#[test]
fn a_returned_poll_does_not_reopen_a_script_that_finished() {
    let (w, id) = started("checkpoint-poll");
    let mut lines: Vec<Value> = timed(1)
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let mut tail = lines.split_off(3);
    for (n, name, status) in [
        (3, "exec", "running with cell ID g1:17"),
        (5, "wait", "running with cell ID g1:17"),
        (7, "wait", "completed"),
    ] {
        let (kind, prefix, cell) = if name == "exec" {
            ("custom_tool_call", "ctc", None)
        } else {
            ("function_call", "fc", Some("g1:17"))
        };
        let call = format!("call_private-{n}");
        lines.push(json!({"ordinal":n,"timestamp_ms":n*10,"type":"response_item",
            "payload":{"type":kind,"id":format!("{prefix}_private-{n}"),"name":name,
            "status":"completed","call_id":call,"input":"private-input","arguments":json!({"cell_id":cell}).to_string()}}));
        lines.push(json!({"ordinal":n+1,"timestamp_ms":(n+1)*10,"type":"response_item",
            "payload":{"type":format!("{kind}_output"),"id":format!("{prefix}o_private-{n}"),"call_id":call,
            "output":[{"type":"input_text","text":format!("Script {status}\nWall time 0.1 seconds\nOutput:\n")}]}}));
    }
    let mut last = lines[2].clone();
    last["payload"]["response_id"] = json!("private-final");
    tail.insert(1, last);
    for mut v in tail {
        v["ordinal"] = json!(lines.len());
        lines.push(v);
    }
    fs::write(
        w.tree.join(FILES[0]),
        lines.iter().map(|v| format!("{v}\n")).collect::<String>(),
    )
    .unwrap();
    let plan = window(&id, 1, 1);
    let ids = [id.clone()];
    let result = import(&w, &ids, &plan, &FILES[..1], "1");
    assert_eq!(
        result["turns"][0]["native_tools"],
        json!({"attempts":3,"confirmed":2,"pending":0,"nonterminal_polls":1,"unknown":0,"conflicts":0})
    );
    assert_eq!(
        import(&w, &ids, &plan, &FILES[..1], "1")["events_written"],
        0
    );
    assert_eq!(progress(&w, &id)["confirmed"][0]["gaps"], json!([]));
    success(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--checkpoint-source",
            FILES[0],
        ],
    ));
    assert_eq!(compare(&w)["tools"], 3);
}

fn auxiliary_run(label: &str, runtime: &str) -> (Workspace, String) {
    let w = Workspace::new(label);
    w.declare(&w.tree);
    let start = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            T3,
            "--runtime",
            runtime,
            "--task",
            &work_item("one"),
            "--year-month",
            MONTH,
        ],
    ));
    (w, start["run_id"].as_str().unwrap().to_owned())
}

fn log(w: &Workspace, file: &str, rows: &[Value]) {
    let path = w.tree.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(
        path,
        rows.iter().map(|v| format!("{v}\n")).collect::<String>(),
    )
    .unwrap();
}

#[test]
fn a_later_planner_batch_can_bind_an_acp_log_without_replacing_the_transcript() {
    let (w, id) = auxiliary_run("checkpoint-acp", AG);
    let ids = [id.clone()];
    let files = [FILES[2], "acp.log"];
    let mut raw = Vec::new();
    let mut acp = String::new();
    for n in 1..=2 {
        let mut response: Value = serde_json::from_str(ANTI).unwrap();
        response["step_index"] = json!(2 * n);
        response["response_id"] = json!(format!("private-receipt-{n}"));
        raw.push(json!({"type":"USER_INPUT","step_index":2*n-1}));
        raw.push(response);
        acp.push_str(&format!("I0101 01:02:03.000000 1 server.go:10] Sending user message to conversation private-ag (items=1)\nI0101 01:02:04.000000 2 http_helpers.go:11] URL: https://test.invalid/v1internal:streamGenerateContent?alt=sse Trace: hidden ResponseID: private-receipt-{n}\n"));
    }
    log(&w, files[0], &raw);
    let plan = |n| {
        let mut p = window(&id, n, n);
        p["thread"]["runCount"] = json!(2);
        p["recentRuns"][0]["providerInstanceId"] = json!("antigravity");
        p["items"] = json!([item(
            n,
            "antigravity",
            "assistant_message",
            &format!(
                "provider-instance%3Aantigravity%3Aprivate-ag%3Aturn%3A{n}%3Aassistant%3Amessage%3Astep-{}",
                2 * n
            )
        )]);
        p
    };
    let mut first = plan(1);
    first["recentRuns"][0]["steps"] = json!([{"position":2,"created_at_ms":1796351970000_i64}]);
    import(&w, &ids, &first, &files[..1], "2");
    fs::write(w.tree.join(files[1]), &acp).unwrap();
    let mut second = plan(2);
    second["recentRuns"][0]["acpLogIndex"] = json!(1);
    import(&w, &ids, &second, &files, "2");
    assert_eq!(
        import(&w, &ids, &first, &files[..1], "2")["events_written"],
        0
    );
    let before = progress(&w, &id);
    assert_eq!(before["sources"].as_object().unwrap().len(), 2);
    assert_eq!(before["next"], "checkpoint_pending");
    fs::write(w.tree.join(files[1]), format!("\n{acp}")).unwrap();
    let err = failure(t3(&w, &ids, &second, &files, Some(("1", "2")), None));
    assert_eq!(err["code"], "checkpoint_source_changed");
    assert_eq!(progress(&w, &id), before);
}

#[test]
fn the_first_compaction_log_can_arrive_after_the_first_claude_batch() {
    let (w, id) = auxiliary_run("checkpoint-compaction", CC);
    let ids = [id.clone()];
    let files = ["cc.jsonl", "compact.jsonl"];
    let mut raw = vec![
        json!({"type":"user","sessionId":"private-cc","uuid":"private-start","parentUuid":null,"message":{"content":"hello"}}),
        super::super::delegates::message(
            "msg_private-first",
            2,
            json!({"type":"text","text":"private"}),
            10,
        ),
    ];
    log(&w, files[0], &raw);
    let plan = |n, tags: &[&str]| {
        let mut p = window(&id, n, n);
        p["thread"]["runCount"] = json!(2);
        p["recentRuns"][0]["providerInstanceId"] = json!("claudeAgent");
        p["items"] = json!(
            tags.iter()
                .map(|tag| item(
                    n,
                    "claudeAgent",
                    "assistant_message",
                    &format!("msg_private-{tag}%3Atext%3A0")
                ))
                .collect::<Vec<_>>()
        );
        p
    };
    let first = plan(1, &["first"]);
    import(&w, &ids, &first, &files[..1], "2");
    raw.extend(
        super::super::delegates::transcript()
            .into_iter()
            .filter(|v| v["message"]["content"][0]["type"] != "tool_use"),
    );
    log(&w, files[0], &raw);
    log(
        &w,
        files[1],
        &super::super::delegates::call("one", "private-seg", 12, 19),
    );
    let mut second = plan(2, &["a", "b"]);
    second["recentRuns"][0]["compactionFileIndex"] = json!(1);
    let result = import(&w, &ids, &second, &files, "2");
    assert_eq!(result["turns"][0]["compactions"], 1);
    assert_eq!(result["turns"][0]["missing_compactions"], 0);
    let held = progress(&w, &id);
    assert_eq!(held["sources"].as_object().unwrap().len(), 2);
    log(&w, "replacement.jsonl", &raw);
    let err = failure(t3(
        &w,
        &ids,
        &first,
        &["replacement.jsonl"],
        Some(("1", "2")),
        None,
    ));
    assert_eq!(err["code"], "checkpoint_scope_changed");
    assert_eq!(progress(&w, &id), held);
}
