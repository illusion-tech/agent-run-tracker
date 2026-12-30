//! Synthetic versioned Codex revert logs. No predecessor file is read.
use super::super::{T3, collect_bounds, cx};
use super::*;

fn take(w: &Workspace, id: &str, selection: Option<&str>) -> Output {
    let mut args = vec!["ingest"];
    if selection.is_none() {
        args.push("inspect");
    }
    args.extend([
        "codex",
        "--file",
        "cx.jsonl",
        "--evidence-file",
        "cx.json",
        "--from-ordinal",
        "3",
        "--to-ordinal",
        "3",
        "--run",
        id,
        "--year-month",
        MONTH,
        "--runtime",
        CX,
    ]);
    if let Some(token) = selection {
        args.extend(["--expect-selection", token]);
    } else {
        args.extend(["--harness", T3]);
    }
    command(w, &args)
}

fn log(w: &Workspace, run: &str, branch: bool, later: bool) -> Value {
    let mut launch = cx(run);
    launch["from"] = json!(3);
    launch["to"] = json!(3);
    launch["requests"][0]["position"] = json!(3);
    let mut native = CODEX
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap());
    let mut meta = native.next().unwrap();
    let mut response = native.next().unwrap();
    response["ordinal"] = json!(3);
    response["timestamp"] = json!(if later {
        "2026-12-04T02:39:31Z"
    } else {
        "2026-12-04T02:39:30Z"
    });
    if branch {
        let base = json!({"thread_id":SESSION,"end_ordinal_exclusive":2,"end_byte_offset":120});
        meta["ordinal"] = json!(2);
        meta["payload"]["history_base"] = base.clone();
        launch["schema_version"] = json!(3);
        launch["history"] = json!({"rollout_id":"private-second-log","base":base});
        response["payload"]["response_id"] = json!("private-new-response");
        launch["requests"][0]["response_id"] = json!("private-new-response");
    }
    fs::write(w.tree.join("cx.jsonl"), format!("{meta}\n{response}\n")).unwrap();
    fs::write(w.tree.join("cx.json"), launch.to_string()).unwrap();
    launch
}

#[test]
fn workflow_single_header_launch_rejects_an_unmatched_compaction_marker() {
    for branch in [false, true] {
        let (w, id) = started("launch-compaction");
        let mut launch = log(&w, &id, branch, false);
        let routes = crate::registry::workflow(
            &w.tree,
            T3,
            &["--runtime", CX],
            "compaction",
            "codex_desktop_jsonl",
        );
        let route = routes
            .iter()
            .find(|r| r["via"] == "launch" && r["schema_version"] == launch["schema_version"])
            .unwrap();
        let limits = route["limits"].as_array().unwrap();
        let rejection = if branch {
            "unmatched_marker_rejected"
        } else {
            "single_header_requires_response"
        };
        assert!(limits.contains(&json!(rejection)), "{route}");
        assert!(!limits.contains(&json!("marker_only")), "{route}");
        for via in ["turn", "timeline"] {
            let row = routes.iter().find(|r| r["via"] == via).unwrap();
            let limits = row["limits"].as_array().unwrap();
            assert!(limits.contains(&json!("marker_only")), "{row}");
        }

        let file = w.tree.join("cx.jsonl");
        let mut rows = fs::read_to_string(&file).unwrap();
        let marker = json!({"ordinal":4,"type":"compacted","payload":{"compaction_response_id":"private-compact"}});
        rows.push_str(&format!("{marker}\n"));
        fs::write(&file, &rows).unwrap();
        launch["to"] = json!(4);
        fs::write(w.tree.join("cx.json"), launch.to_string()).unwrap();
        reject(
            collect_bounds(&w, &id, CX, None, None, ("3", "4")),
            "evidence_request_count_mismatch",
        );

        let mut response: Value = serde_json::from_str(rows.lines().nth(1).unwrap()).unwrap();
        response["ordinal"] = json!(5);
        response["payload"]["response_id"] = json!("private-compact");
        fs::write(&file, format!("{rows}{response}\n")).unwrap();
        // The reader matches across the whole file, but counts only selected responses.
        let bounded = success(collect_bounds(&w, &id, CX, None, None, ("3", "4")));
        assert_eq!(bounded["requests"], 1, "{bounded}");
        launch["to"] = json!(5);
        launch["requests"]
            .as_array_mut()
            .unwrap()
            .push(json!({"position":5,"response_id":"private-compact"}));
        fs::write(w.tree.join("cx.json"), launch.to_string()).unwrap();
        let ingest = |selection| collect_bounds(&w, &id, CX, selection, None, ("3", "5"));
        let dry = success(ingest(None));
        assert_eq!(dry["requests"], 2, "{dry}");
        success(ingest(dry["selection"].as_str()));
    }
}

#[test]
fn workflow_revert_launch_distinguishes_native_and_host_delegation() {
    for native in [true, false] {
        let (w, id) = started("reverted-delegation");
        let mut launch = log(&w, &id, true, false);
        let thread = "private-branch-child";
        launch["agent_ref"] = json!("child-1");
        let workflow = if native {
            launch["thread_id"] = json!(thread);
            launch["native_delegation"] = json!({
                "parent_thread_id": SESSION, "child_thread_id": thread, "delegation_id": "private-native"
            });
            let file = w.tree.join("cx.jsonl");
            let mut rows = fs::read_to_string(&file)
                .unwrap()
                .lines()
                .map(|l| serde_json::from_str::<Value>(l).unwrap())
                .collect::<Vec<_>>();
            rows[0]["payload"]["id"] = json!(thread);
            rows[0]["payload"]["parent_thread_id"] = json!(SESSION);
            rows[1]["payload"]["thread_id"] = json!(thread);
            fs::write(file, format!("{}\n{}\n", rows[0], rows[1])).unwrap();
            "native-child"
        } else {
            launch["host_thread_id"] = json!(thread);
            launch["delegation"] = json!({
                "parent_host_thread_id": ROOT, "child_host_thread_id": thread, "delegation_id": "private-host"
            });
            "host-delegation"
        };
        fs::write(w.tree.join("cx.json"), launch.to_string()).unwrap();
        let routes = crate::registry::workflow(
            &w.tree,
            T3,
            &["--runtime", CX, "--native-version", "0.179.0"],
            workflow,
            "codex_desktop_jsonl",
        );
        let route = routes
            .iter()
            .find(|r| r["schema_version"] == launch["schema_version"])
            .unwrap();
        assert_eq!(route["native_version_match"], true);
        assert_eq!(route["status"], "requires_evidence");
        let ingest = |selection| {
            super::super::collect_bounds(&w, &id, CX, selection, Some("child-1"), ("3", "3"))
        };
        let dry = success(ingest(None));
        assert_eq!(
            dry["binding"]["delegation_kind"],
            if native { "native" } else { "host" }
        );
        let token = dry["selection"].as_str();
        success(ingest(token));
        assert_eq!(success(ingest(token))["events_written"], 0);
        success(command(&w, &["validate"]));
    }
}

#[test]
fn a13_revert_reuses_ordinal_and_keeps_distinct_responses_in_either_order() {
    for later in [false, true] {
        let (w, run) = started("hosted-revert");
        for branch in [later, !later] {
            log(&w, &run, branch, branch && later);
            let inspect = success(take(&w, &run, None));
            let selected = inspect["selection"].as_str();
            success(take(&w, &run, selected));
            assert_eq!(success(take(&w, &run, selected))["events_written"], 0);
        }
        close(&w);
        let mut second = root();
        second["response_id"] = json!("private-new-response");
        append(&w, &run, &inventory(&w, &run, vec![root(), second]));
        rebuild(&w);
        let result = task(&w);
        assert_eq!(result["total_tokens"], 800, "{result}");
        assert_eq!(result["request_coverage"]["exact_request_count"], 2);
    }
}

#[test]
fn a13_an_inherited_response_does_not_become_a_second_charge() {
    let (w, id) = started("hosted-inherited");
    log(&w, &id, false, false);
    let p = success(take(&w, &id, None));
    success(take(&w, &id, p["selection"].as_str()));
    log(&w, &id, true, false);
    for name in ["cx.json", "cx.jsonl"] {
        let path = w.tree.join(name);
        let copy = fs::read_to_string(&path)
            .unwrap()
            .replace("private-new-response", "private-response");
        fs::write(path, copy).unwrap();
    }
    reject(take(&w, &id, None), "duplicate_hosted_subject");
    close(&w);
    rebuild(&w);
    assert_eq!(task(&w)["total_tokens"], 400);
}

#[test]
fn a13_invalid_history_and_changed_prefix_are_rejected_atomically() {
    let (w, run) = started("hosted-history");
    let good = log(&w, &run, true, false);
    let inspect = success(take(&w, &run, None));
    let before = fs::read(w.runs().join(format!("{run}.jsonl"))).unwrap();
    for (key, val) in [
        ("/schema_version", json!(1)),
        ("/history", Value::Null),
        ("/history/base/end_ordinal_exclusive", json!(1)),
        ("/history/base/end_byte_offset", json!(101)),
        ("/history/rollout_id", json!(SESSION)),
    ] {
        let mut bad = good.clone();
        *bad.pointer_mut(key).unwrap() = val;
        fs::write(w.tree.join("cx.json"), bad.to_string()).unwrap();
        reject(take(&w, &run, None), "invalid_native_history");
    }
    log(&w, &run, true, true);
    reject(
        take(&w, &run, inspect["selection"].as_str()),
        "stale_selection",
    );
    assert_eq!(
        before,
        fs::read(w.runs().join(format!("{run}.jsonl"))).unwrap()
    );
}

#[test]
fn history_180_requires_the_same_verified_base() {
    let (w, id) = started("history-180");
    log(&w, &id, true, false);
    let f = w.tree.join("cx.jsonl");
    fs::write(
        &f,
        fs::read_to_string(&f)
            .unwrap()
            .replace("0.179.0", "0.180.0"),
    )
    .unwrap();
    let dry = success(take(&w, &id, None));
    success(take(&w, &id, dry["selection"].as_str()));
    success(command(&w, &["validate"]));
}

#[test]
fn two_verified_rollouts_can_own_the_same_reverted_position_across_runs() {
    for reversed in [false, true] {
        let (w, a) = started("separate-branches");
        close(&w);
        let b = success(w.run(
            &w.tree,
            &[
                "start",
                "--harness",
                T3,
                "--runtime",
                CX,
                "--year-month",
                MONTH,
                "--task",
                &work_item("one"),
            ],
        ))["run_id"]
            .as_str()
            .unwrap()
            .to_owned();
        close(&w);
        for (run, branch) in [(&a, reversed), (&b, !reversed)] {
            log(&w, run, branch, false);
            let preview = success(take(&w, run, None));
            success(take(&w, run, preview["selection"].as_str()));
        }
        rebuild(&w);
        assert_eq!(task(&w)["total_tokens"], 800);
    }
}
