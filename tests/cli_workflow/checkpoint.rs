//! Cross-process recovery driven only by synthetic, explicitly selected files.
use super::*;

#[path = "checkpoint_recovery.rs"]
mod recovery;

// Unlike the minimal timeline fixture, include a timestamp on each request.
fn timed(n: usize) -> String {
    codex_log(n).replace(
        "\"type\":\"token_usage_record\"",
        "\"timestamp_ms\":1796351970000,\"type\":\"token_usage_record\"",
    )
}

pub(super) fn progress(w: &Workspace, id: &str) -> Value {
    let out = success(w.run(&w.root, &["checkpoints", "--run", id]));
    assert!(!out.to_string().contains("private-"));
    out["checkpoints"][0].clone()
}

fn failure(out: Output) -> Value {
    assert!(!out.status.success(), "{:?}", out);
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(!err.contains("private-"), "{err}");
    serde_json::from_str(&err).unwrap()
}

fn direct(label: &str) -> (Workspace, String) {
    let w = Workspace::new(label);
    w.declare(&w.tree);
    let id = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            "openai/codex/desktop",
            "--year-month",
            MONTH,
            "--task",
            &work_item("one"),
        ],
    ));
    (w, id["run_id"].as_str().unwrap().to_owned())
}

fn desktop(w: &Workspace, run: &str, to: &str, bounds: &[&str], key: Option<&str>) -> Output {
    let mut args = vec!["ingest"];
    if key.is_none() {
        args.push("inspect");
    }
    args.extend([
        "codex",
        "--run",
        run,
        "--year-month",
        MONTH,
        "--file",
        FILES[0],
        "--from-ordinal",
        "1",
        "--to-ordinal",
        to,
    ]);
    args.extend_from_slice(bounds);
    if let Some(k) = key {
        args.extend(["--expect-selection", k]);
    }
    command(w, &args)
}

fn ingest_direct(w: &Workspace, id: &str, to: &str, bounds: &[&str]) -> Value {
    let preview = success(desktop(w, id, to, bounds, None));
    success(desktop(w, id, to, bounds, preview["selection"].as_str()))
}

fn compare(w: &Workspace) -> Value {
    use agent_run_tracker::schema::{EventEnvelope, EventPayload};
    use std::collections::BTreeMap;

    success(command(w, &["validate"]));
    success(command(w, &["sync", "rebuild"]));
    let task = success(command(w, &["report", "task", &work_item("one")]));
    // Compare the source position, model and every usage field. Tool outcome
    // revisions share the same native attempt. Local Run IDs differ between
    // the experiment and its single-import control.
    let mut requests = BTreeMap::new();
    let mut attempts = BTreeMap::new();
    for file in fs::read_dir(w.runs()).unwrap() {
        let path = file.unwrap().path();
        if path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        for line in fs::read_to_string(path).unwrap().lines() {
            let e: EventEnvelope = serde_json::from_str(line).unwrap();
            match e.payload {
                EventPayload::RequestCompleted {
                    raw_model_id,
                    usage,
                    status,
                    ..
                } => {
                    let row = json!([raw_model_id, usage, status]);
                    assert!(requests.insert(e.ingest_event_id, row).is_none());
                }
                EventPayload::ToolCallCompleted {
                    native_item_id,
                    tool_name,
                    status,
                    attempt_count,
                    started_at_ms,
                    ended_at_ms,
                    ..
                } => {
                    attempts.insert(
                        native_item_id.unwrap(),
                        json!([tool_name, status, attempt_count, started_at_ms, ended_at_ms]),
                    );
                }
                _ => (),
            }
        }
    }
    json!({"requests":task["request_coverage"]["observed_request_count"],
        "by_request":requests,"by_attempt":attempts,
        "input":task["observed_input_tokens"],"output":task["observed_output_tokens"],
        "total":task["total_tokens"],"tools":success(command(w,&["report","summary"]))["total_tool_calls"]})
}

#[test]
fn checkpoint_is_private_read_only_and_checks_the_source_again_in_the_end() {
    let (w, id) = direct("checkpoint-source");
    let path = w.tree.join(FILES[0]);
    let raw = timed(1);
    fs::write(&path, &raw).unwrap();
    let flags = ["--checkpoint", "1", "4"];
    let p = success(desktop(&w, &id, "4", &flags, None));
    assert!(progress(&w, &id).is_null());
    let before = snapshot(&w, std::slice::from_ref(&id));
    failure(desktop(&w, &id, "4", &[], p["selection"].as_str()));
    assert_eq!(snapshot(&w, std::slice::from_ref(&id)), before);
    success(desktop(&w, &id, "4", &flags, p["selection"].as_str()));
    let state = progress(&w, &id);
    assert_eq!(state["scope"]["bounds"], json!({"first":1,"last":4}));
    assert_eq!(state["unconfirmed"], json!([]));
    assert_eq!(state["next"], "verify_sources", "{state}");
    let held = snapshot(&w, std::slice::from_ref(&id));
    let ready = |file: &str| success(w.run(&w.tree, &["readiness", "--checkpoint-source", file]));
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
    let unverified = success(w.run(&w.tree, &["readiness"]));
    assert_eq!(
        unverified["blockers"][0]["code"], "checkpoint_sources_required",
        "{unverified}"
    );
    failure(w.run(&w.tree, &["end", "--status", "succeeded"]));
    assert_eq!(
        failure(desktop(&w, &id, "4", &["--checkpoint", "1", "5"], None))["code"],
        "checkpoint_scope_changed"
    );
    fs::write(&path, raw.replace("private-reply", "different")).unwrap();
    assert_eq!(
        ready(FILES[0])["blockers"][0]["code"],
        "checkpoint_source_changed"
    );
    failure(end());
    failure(desktop(&w, &id, "4", &flags, None));
    fs::write(&path, format!("{raw}\n")).unwrap();
    assert_eq!(
        ready(FILES[0])["blockers"][0]["code"],
        "checkpoint_source_grew"
    );
    failure(end());
    fs::rename(&path, w.tree.join("renamed")).unwrap();
    assert_eq!(
        ready(FILES[0])["blockers"][0]["code"],
        "checkpoint_source_unreadable"
    );
    assert_eq!(
        ready("renamed")["blockers"][0]["code"],
        "checkpoint_scope_changed"
    );
    failure(end());
    assert_eq!(snapshot(&w, std::slice::from_ref(&id)), held);
    assert_eq!(progress(&w, &id), state);
    fs::write(&path, &raw).unwrap();
    let checked = ready(FILES[0]);
    assert_eq!(checked["can_declare_complete"], true, "{checked}");
    let file = fs::read_dir(w.data.join(".art/checkpoints"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let private = fs::read_to_string(&file).unwrap();
    assert!(!private.contains("private-") && !private.contains(FILES[0]));
    assert!(!held[0].contains("checkpoint") && !held[0].contains("private-reply"));
    fs::write(&file, "{}").unwrap();
    assert_eq!(failure(end())["code"], "checkpoint_unavailable");
    fs::write(&file, private).unwrap();
    // End explicitly from another directory without a worktree or active pointer.
    let explicit = || {
        w.run(
            &w.root,
            &[
                "end",
                "--run",
                &id,
                "--year-month",
                MONTH,
                "--status",
                "succeeded",
                "--checkpoint-source",
                path.to_str().unwrap(),
            ],
        )
    };
    success(explicit());
    let once = snapshot(&w, std::slice::from_ref(&id));
    failure(explicit());
    let second = success(end());
    assert_eq!(second["declaration"]["source"], "existing");
    assert_eq!(snapshot(&w, std::slice::from_ref(&id)), once);
}

#[test]
fn checkpoint_allows_independent_growth_but_rejects_a_changed_prefix() {
    let (w, id) = direct("checkpoint-growth");
    let raw = timed(1);
    let file = w.tree.join(FILES[0]);
    fs::write(&file, &raw).unwrap();
    let flags = ["--checkpoint", "1", "4"];
    let key = success(desktop(&w, &id, "4", &flags, None));
    fs::write(&file, raw.replace("private-reply", "changed")).unwrap();
    let wrong = failure(desktop(&w, &id, "4", &flags, key["selection"].as_str()));
    assert_eq!(wrong["code"], "stale_selection");
    assert!(progress(&w, &id).is_null());
    let tail =
        json!({"ordinal":5,"type":"event_msg","payload":{"type":"task_started","turn_id":"other"}});
    fs::write(&file, format!("{raw}{tail}\n")).unwrap();
    success(command(
        &w,
        &[
            "ingest",
            "codex",
            "--expect-run",
            &id,
            "--year-month",
            MONTH,
            "--file",
            FILES[0],
            "--from-ordinal",
            "1",
            "--to-ordinal",
            "4",
            "--checkpoint",
            "1",
            "4",
            "--expect-selection",
            key["selection"].as_str().unwrap(),
        ],
    ));
    assert_eq!(progress(&w, &id)["next"], "verify_sources");
    let saved = snapshot(&w, std::slice::from_ref(&id));
    assert!(saved[0].contains("\"source_last_ordinal\":5"));
    fs::write(&file, &raw).unwrap();
    let check = success(w.run(&w.tree, &["readiness", "--checkpoint-source", FILES[0]]));
    assert_eq!(
        check["checkpoint"]["verification"],
        "checkpoint_source_changed"
    );
    assert_eq!(snapshot(&w, std::slice::from_ref(&id)), saved);
}

#[test]
fn checkpoint_direct_late_tool_and_pending_tail_match_one_shot() {
    let (w, id) = direct("checkpoint-tool");
    let (control, other) = direct("checkpoint-once");
    let first = timed(1);
    let call = json!({"ordinal":5,"timestamp_ms":50,"type":"response_item","payload":{"type":"function_call","name":"shell","call_id":"call_private-test","arguments":"private-args"}});
    let result = json!({"ordinal":6,"timestamp_ms":60,"type":"response_item","payload":{"type":"function_call_output","call_id":"call_private-test","success":true,"output":"private-output"}});
    let flags = ["--checkpoint", "1", "5"];
    fs::write(w.tree.join(FILES[0]), format!("{first}{call}\n")).unwrap();
    ingest_direct(&w, &id, "4", &flags);
    let first_state = progress(&w, &id);
    assert_eq!(first_state["unconfirmed"], json!([{"first":5,"last":5}]));
    ingest_direct(&w, &id, "5", &flags);
    let pending = progress(&w, &id);
    assert_eq!(
        pending["confirmed"][0]["gaps"][0]["pending_tools"], 1,
        "{pending}"
    );
    failure(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--checkpoint-source",
            FILES[0],
        ],
    ));
    let before_result = success(desktop(&w, &id, "5", &flags, None));
    for dest in [&w, &control] {
        fs::write(
            dest.tree.join(FILES[0]),
            format!("{first}{call}\n{result}\n"),
        )
        .unwrap();
    }
    let outdated = failure(desktop(
        &w,
        &id,
        "5",
        &flags,
        before_result["selection"].as_str(),
    ));
    assert_eq!(outdated["code"], "stale_selection");
    assert_eq!(progress(&w, &id), pending);
    ingest_direct(&w, &id, "5", &flags);
    assert_eq!(ingest_direct(&w, &id, "5", &flags)["events_written"], 0);
    ingest_direct(&control, &other, "5", &[]);
    let state = progress(&w, &id);
    assert_eq!(state["next"], "verify_sources", "{state}");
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
    success(control.run(&control.tree, &["end", "--status", "succeeded"]));
    let got = compare(&w);
    assert_eq!(got, compare(&control));
    assert_eq!(got["total"], 400);
    assert_eq!(got["requests"], 1);
    assert_eq!(got["tools"], 1);
    assert_eq!(got["by_attempt"].as_object().unwrap().len(), 1);
}

pub(super) fn t3(
    w: &Workspace,
    ids: &[String],
    p: &Value,
    files: &[&str],
    scope: Option<(&str, &str)>,
    key: Option<&str>,
) -> Output {
    fs::write(w.tree.join("plan.json"), p.to_string()).unwrap();
    let mut args = vec![
        "ingest",
        "t3",
        "--year-month",
        MONTH,
        "--evidence-file",
        "plan.json",
    ];
    for run in ids {
        args.extend(["--run", run]);
    }
    for file in files {
        args.extend(["--file", file]);
    }
    if let Some((first, last)) = scope {
        args.extend(["--checkpoint", first, last]);
    }
    if let Some(k) = key {
        args.extend(["--expect-selection", k]);
    }
    command(w, &args)
}

fn history(count: usize) -> String {
    history_from(1, count, "private-session-shared")
}

fn history_from(first: usize, last: usize, session: &str) -> String {
    let mut raw = String::new();
    for n in first..=last {
        for line in timed(n).lines().skip(usize::from(n > first)) {
            let mut row: Value =
                serde_json::from_str(&line.replace(&format!("private-session-{n}"), session))
                    .unwrap();
            row["ordinal"] = json!(row["ordinal"].as_u64().unwrap() + 4 * (n - first) as u64);
            raw.push_str(&format!("{row}\n"));
        }
    }
    raw
}

fn window(id: &str, first: usize, last: usize) -> Value {
    let mut p = projection(id);
    p["thread"]["runCount"] = json!(last);
    p["fromOrdinal"] = json!(first);
    p["toOrdinal"] = json!(last);
    p["recentRuns"]=json!((first..=last).map(|n|json!({"runId":host(n),"ordinal":n,"providerInstanceId":"codex","status":"completed","fileIndex":0})).collect::<Vec<_>>());
    p["items"] = json!(
        (first..=last)
            .map(|n| item(
                n,
                "codex",
                "assistant_message",
                &format!("msg_private-codex-{n:04}")
            ))
            .collect::<Vec<_>>()
    );
    p
}

fn checkpoint_page(
    w: &Workspace,
    id: &str,
    first: usize,
    last: usize,
    count: usize,
    bound: &str,
    key: Option<&str>,
) -> Output {
    use std::{io::Write, process::Stdio};
    let visible = count.saturating_sub(49).max(1);
    let mut page = window(id, visible, count);
    for r in page["recentRuns"].as_array_mut().unwrap() {
        r.as_object_mut().unwrap().remove("fileIndex");
    }
    assert_eq!(page["recentRuns"].as_array().unwrap().len(), count.min(50));
    let input = json!({"schema_version":1,"fromOrdinal":first,"toOrdinal":last,
        "pages":[{"thread":page["thread"],"recentRuns":page["recentRuns"],"items":page["items"]}],
        "bindings":(first.max(visible)..=last).map(|n|json!({"ordinal":n,"driverKind":"codex","source":"cx",
        "sessionId":"private-session-shared",
        "itemId":format!("turn-item:provider:codex:native-item:msg_private-codex-{n:04}")})).collect::<Vec<_>>()});
    let mut cmd = w.command(&w.tree);
    cmd.args(["--repo", "demo", "--data-repo"])
        .arg(&w.data)
        .args([
            "ingest",
            "t3",
            "--pages",
            "--run",
            id,
            "--year-month",
            MONTH,
            "--source",
            "cx",
            FILES[0],
            "--checkpoint",
            "1",
            bound,
        ]);
    if let Some(key) = key {
        cmd.args(["--expect-selection", key]);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn checkpoint_60_launches_in_50_header_windows_equal_one_shot() {
    let (w, id) = started("checkpoint-windows");
    let (control, other) = started("checkpoint-all");
    let import = |first, last, count, key: Option<&str>| {
        success(checkpoint_page(&w, &id, first, last, count, "60", key))
    };
    for (first, last) in [(1, 35), (31, 60)] {
        fs::write(w.tree.join(FILES[0]), history(last)).unwrap();
        if last == 60 {
            let before = snapshot(&w, std::slice::from_ref(&id));
            let dry = import(1, 35, 60, None);
            let replay = import(1, 35, 60, dry["selection"].as_str());
            assert_eq!(replay["events_written"], 0);
            assert_eq!(snapshot(&w, std::slice::from_ref(&id)), before);
            assert_eq!(progress(&w, &id)["confirmed"][0]["gaps"], json!([]));
        }
        let preview = import(first, last, last, None);
        let result = import(first, last, last, preview["selection"].as_str());
        assert_eq!(result["turns"], preview["turns"]);
        let cp = progress(&w, &id);
        if last == 35 {
            assert_eq!(cp["unconfirmed"], json!([{"first":36,"last":60}]));
            failure(w.run(
                &w.tree,
                &[
                    "end",
                    "--status",
                    "succeeded",
                    "--checkpoint-source",
                    FILES[0],
                ],
            ));
        } else {
            assert_eq!(cp["next"], "verify_sources", "{cp}");
        }
    }
    fs::write(control.tree.join(FILES[0]), history(60)).unwrap();
    let ids = [other.clone()];
    let full = window(&other, 1, 60);
    let preview = success(ingest(&control, &ids, &full, &FILES[..1], None));
    success(ingest(
        &control,
        &ids,
        &full,
        &FILES[..1],
        preview["selection"].as_str(),
    ));
    success(control.run(&control.tree, &["end", "--status", "succeeded"]));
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
    let report = compare(&w);
    assert_eq!(report, compare(&control));
    assert_eq!(report["requests"], 60);
    assert_eq!(report["by_request"].as_object().unwrap().len(), 60);
    assert_eq!(report["total"], 24000);
}

fn another(w: &Workspace, name: &str, task: &str) -> (std::path::PathBuf, String) {
    let tree = w.root.join(name);
    fs::create_dir(&tree).unwrap();
    super::super::super::run_git(&tree, &["init", "--template=", "-b", "main"]);
    let second = success(w.run(
        &tree,
        &[
            "start",
            "--harness",
            T3,
            "--runtime",
            CX,
            "--year-month",
            MONTH,
            "--task",
            &work_item(task),
        ],
    ));
    (tree, second["run_id"].as_str().unwrap().to_owned())
}

#[test]
fn checkpoint_partial_multi_run_commit_supports_full_replay_and_rejects_an_incomplete_tail() {
    let (w, first) = started("checkpoint-interrupted");
    let (tree, second) = another(&w, "second", "one");
    let ids = [first, second];
    let mut p = window(&ids[0], 1, 2);
    p["recentRuns"][1]["fileIndex"] = json!(1);
    let files = &FILES[..2];
    for (i, path) in files.iter().enumerate() {
        fs::write(w.tree.join(path), timed(i + 1)).unwrap();
    }
    let submit = |key: Option<&str>| t3(&w, &ids, &p, files, Some(("1", "2")), key);
    let dry = success(submit(None));
    let before = snapshot(&w, &ids);
    let lock = w.runs().join(format!(".{}.jsonl.lock", ids[1]));
    fs::write(&lock, "").unwrap();
    failure(submit(dry["selection"].as_str()));
    let partial = snapshot(&w, &ids);
    assert_ne!(partial[0], before[0]);
    assert_eq!(partial[1], before[1]);
    let progress_one = progress(&w, &ids[0]);
    let journal = fs::read_dir(w.data.join(".art/checkpoints"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let before_second = fs::read(&journal).unwrap();
    assert_eq!(progress_one["in_flight"]["committed"], 1, "{progress_one}");
    assert_eq!(progress_one, progress(&w, &ids[1]));
    failure(w.run(&w.tree, &["end", "--status", "succeeded"]));
    fs::remove_file(lock).unwrap();
    let single = window(&ids[0], 1, 1);
    failure(t3(
        &w,
        &ids[..1],
        &single,
        &files[..1],
        Some(("1", "2")),
        None,
    ));
    let retry = success(submit(None));
    success(submit(retry["selection"].as_str()));
    assert!(progress(&w, &ids[0])["in_flight"].is_null());
    assert_eq!(snapshot(&w, &ids)[0], partial[0]);
    // Same durable state as interruption immediately after the second
    // JSONL commit, before the private progress update.
    let written = snapshot(&w, &ids);
    fs::write(&journal, before_second).unwrap();
    failure(w.run(&tree, &["end", "--status", "succeeded"]));
    let replay = success(submit(None));
    let recovered = success(submit(replay["selection"].as_str()));
    assert_eq!(recovered["events_written"], 0);
    assert_eq!(snapshot(&w, &ids), written);
    // Restoring a valid but earlier file for just one owner invalidates
    // the shared boundary even when checking the other owner.
    let peer = w.runs().join(format!("{}.jsonl", ids[1]));
    fs::write(&peer, &before[1]).unwrap();
    let verify = || {
        success(w.run(
            &w.tree,
            &[
                "readiness",
                "--checkpoint-source",
                files[0],
                "--checkpoint-source",
                files[1],
            ],
        ))
    };
    assert_eq!(
        verify()["checkpoint"]["verification"],
        "checkpoint_run_changed"
    );
    failure(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--checkpoint-source",
            files[0],
            "--checkpoint-source",
            files[1],
        ],
    ));
    fs::write(&peer, &written[1]).unwrap();
    success(w.run(&tree, &["link-task", "--task", &work_item("two")]));
    assert_eq!(
        verify()["checkpoint"]["verification"],
        "checkpoint_scope_changed"
    );
    fs::write(&peer, &written[1]).unwrap();
    for cwd in [&w.tree, &tree] {
        success(w.run(
            cwd,
            &[
                "end",
                "--status",
                "succeeded",
                "--checkpoint-source",
                w.tree.join(files[0]).to_str().unwrap(),
                "--checkpoint-source",
                w.tree.join(files[1]).to_str().unwrap(),
            ],
        ));
    }
    let report = compare(&w);
    assert_eq!(report["requests"], 2);
    assert_eq!(report["total"], 800);

    let (control, a) = started("checkpoint-both");
    let (other_tree, b) = another(&control, "other", "one");
    let owners = [a, b];
    p["run_id"] = json!(owners[0]);
    for (i, path) in files.iter().enumerate() {
        fs::write(control.tree.join(path), timed(i + 1)).unwrap();
    }
    let dry = success(ingest(&control, &owners, &p, files, None));
    success(ingest(
        &control,
        &owners,
        &p,
        files,
        dry["selection"].as_str(),
    ));
    for cwd in [&control.tree, &other_tree] {
        success(control.run(cwd, &["end", "--status", "succeeded"]));
    }
    assert_eq!(report, compare(&control));
}

#[test]
fn checkpoint_a_closed_turn_without_a_response_is_still_a_gap() {
    let (w, id) = direct("checkpoint-empty-turn");
    let mut raw = String::new();
    for line in history(2).lines() {
        let mut row: Value = serde_json::from_str(line).unwrap();
        if row["ordinal"] == 6 {
            row = json!({"ordinal":6,"type":"event_msg","payload":{"type":"agent_message"}});
        }
        raw.push_str(&format!("{row}\n"));
    }
    fs::write(w.tree.join(FILES[0]), raw).unwrap();
    ingest_direct(&w, &id, "8", &["--checkpoint", "1", "8"]);
    let ready = success(w.run(&w.tree, &["readiness", "--checkpoint-source", FILES[0]]));
    assert_eq!(ready["can_declare_complete"], false);
    let gap = &ready["checkpoint"]["confirmed"][0]["gaps"][0];
    assert_eq!(gap["reason"], "missing_response_records");
    assert_eq!(gap["ordinal"], 5);
    failure(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--checkpoint-source",
            FILES[0],
        ],
    ));
}

#[test]
fn checkpoint_rejects_a_run_rolled_back_to_a_valid_earlier_batch() {
    let (w, id) = direct("checkpoint-rollback");
    fs::write(w.tree.join(FILES[0]), history(2)).unwrap();
    let flags = ["--checkpoint", "1", "8"];
    ingest_direct(&w, &id, "4", &flags);
    let path = w.runs().join(format!("{id}.jsonl"));
    let early = fs::read(&path).unwrap();
    ingest_direct(&w, &id, "8", &flags);
    let all = fs::read(&path).unwrap();
    let ready = || success(w.run(&w.tree, &["readiness", "--checkpoint-source", FILES[0]]));
    assert_eq!(ready()["can_declare_complete"], true);
    fs::write(&path, &early).unwrap();
    let check = ready();
    assert_eq!(check["can_declare_complete"], false);
    assert_eq!(
        check["checkpoint"]["verification"],
        "checkpoint_run_changed"
    );
    failure(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--checkpoint-source",
            FILES[0],
        ],
    ));
    failure(desktop(&w, &id, "4", &flags, None));
    assert_eq!(fs::read(&path).unwrap(), early);
    fs::write(&path, all).unwrap();
    assert_eq!(ready()["can_declare_complete"], true);
}

#[test]
fn checkpoint_desktop_refuses_sparse_or_unfinished_native_turns() {
    let input = timed(1);
    for (case, raw, reason) in [
        (
            "sparse",
            input
                .lines()
                .enumerate()
                .filter(|(i, _)| *i != 3)
                .map(|(_, line)| format!("{line}\n"))
                .collect::<String>(),
            "missing_codex_ordinal",
        ),
        (
            "mismatch",
            input
                .lines()
                .enumerate()
                .map(|(i, line)| {
                    if i == 4 {
                        format!("{}\n", line.replace("private-turn-1", "other-turn"))
                    } else {
                        format!("{line}\n")
                    }
                })
                .collect(),
            "unverified_codex_boundary",
        ),
        (
            "orphan",
            input
                .lines()
                .enumerate()
                .map(|(i, line)| {
                    if i == 2 {
                        format!("{}\n", line.replace("private-turn-1", "other-turn"))
                    } else {
                        format!("{line}\n")
                    }
                })
                .collect(),
            "unverified_codex_boundary",
        ),
        (
            "pending",
            input.replace("task_complete", "agent_message"),
            "pending_codex_turn",
        ),
    ] {
        let (w, id) = direct(&format!("checkpoint-{case}"));
        fs::write(w.tree.join(FILES[0]), raw).unwrap();
        ingest_direct(&w, &id, "4", &["--checkpoint", "1", "4"]);
        let cp = progress(&w, &id);
        assert_eq!(cp["confirmed"][0]["gaps"][0]["reason"], reason, "{cp}");
        failure(w.run(
            &w.tree,
            &[
                "end",
                "--status",
                "succeeded",
                "--checkpoint-source",
                FILES[0],
            ],
        ));
        let preview = success(desktop(&w, &id, "4", &[], None));
        assert_eq!(
            failure(desktop(&w, &id, "4", &[], preview["selection"].as_str()))["code"],
            "checkpoint_scope_changed"
        );
        assert_eq!(progress(&w, &id), cp);
    }
}

#[test]
fn checkpoint_capabilities_do_not_promise_completion_for_other_readers() {
    let (w, id) = direct("checkpoint-capability");
    for (harness, runtime, complete) in [
        ("openai/codex/desktop", CX, true),
        (T3, CX, true),
        (T3, CC, false),
        (T3, AG, false),
    ] {
        let caps = success(command(
            &w,
            &[
                "ingest",
                "capabilities",
                "--harness",
                harness,
                "--runtime",
                runtime,
                "--workflow",
                "checkpoint",
            ],
        ));
        let source = &caps["sources"][0];
        let route = &source["workflows"][0];
        assert_eq!(route["workflow"], "checkpoint", "{caps}");
        assert_eq!(
            route["via"],
            if harness == T3 { "timeline" } else { "direct" }
        );
        assert_eq!(
            route["limits"]
                .as_array()
                .unwrap()
                .contains(&json!("progress_only")),
            !complete
        );
        let contract = &source["checkpoint"];
        assert_eq!(contract["schema_version"], 1, "{caps}");
        assert_eq!(contract["complete_with_verified_sources"], complete);
        assert_eq!(contract["ended_owner_replay"], harness == T3);
        assert_eq!(contract["verified_prefix_replay"], harness == T3);
        assert_eq!(contract["resume_after_interruption"], harness == T3);
        assert_eq!(contract["batch_auxiliary_logs"], harness == T3 && !complete);
    }
    let incompatible = success(command(
        &w,
        &[
            "ingest",
            "capabilities",
            "--harness",
            T3,
            "--runtime",
            CX,
            "--native-version",
            "0.179.0",
            "--workflow",
            "checkpoint",
        ],
    ));
    assert_eq!(
        incompatible["sources"][0]["workflows"][0]["status"],
        "unsupported"
    );
    let unsupported = failure(command(
        &w,
        &[
            "ingest",
            "inspect",
            "claude-code",
            "--run",
            &id,
            "--file",
            "does-not-exist",
            "--checkpoint",
            "0",
            "1",
        ],
    ));
    assert_eq!(unsupported["code"], "checkpoint_unsupported");
    assert!(progress(&w, &id).is_null());
    let unverified = failure(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--checkpoint-source",
            "does-not-exist",
        ],
    ));
    assert_eq!(unverified["code"], "checkpoint_missing");
}

#[test]
fn checkpoint_pending_turn_survives_a_missing_header_and_another_tasks_import() {
    let (w, id) = started("checkpoint-gap");
    let ids = [id.clone()];
    fs::write(w.tree.join(FILES[0]), history(3)).unwrap();
    let mut p = window(&id, 1, 2);
    p["recentRuns"].as_array_mut().unwrap().pop();
    p["items"].as_array_mut().unwrap().pop();
    let import = |plan: &Value| {
        let submit = |key: Option<&str>| t3(&w, &ids, plan, &FILES[..1], Some(("1", "3")), key);
        let dry = success(submit(None));
        success(submit(dry["selection"].as_str()))
    };
    import(&p);
    let gaps = progress(&w, &id);
    assert_eq!(
        gaps["confirmed"][0]["gaps"][0]["reason"], "missing_t3_turn",
        "{gaps}"
    );
    // A missing header could hide a provider restart. ART requires an
    // independent owner on the far side even when the native file is shared.
    let refused = failure(t3(
        &w,
        &ids,
        &window(&id, 3, 3),
        &FILES[..1],
        Some(("1", "3")),
        None,
    ));
    assert_eq!(refused["code"], "invalid_t3_timeline");
    assert_eq!(progress(&w, &id), gaps);
    let (_, next) = another(&w, "resumed", "one");
    let resume = |key: Option<&str>| {
        t3(
            &w,
            std::slice::from_ref(&next),
            &window(&next, 3, 3),
            &FILES[..1],
            Some(("1", "3")),
            key,
        )
    };
    let dry = success(resume(None));
    success(resume(dry["selection"].as_str()));
    let before = progress(&w, &id);
    assert_eq!(progress(&w, &next), before);
    assert_eq!(before["next"], "checkpoint_pending", "{before}");
    let (_, other) = another(&w, "interleaved", "two");
    let other_id = other.as_str();
    let other_ids = [other.clone()];
    let other_plan = window(other_id, 2, 2);
    let submit = |key: Option<&str>| {
        t3(
            &w,
            &other_ids,
            &other_plan,
            &FILES[..1],
            Some(("2", "2")),
            key,
        )
    };
    let preview = success(submit(None));
    success(submit(preview["selection"].as_str()));
    assert_eq!(progress(&w, &id), before);
    assert_eq!(
        progress(&w, other_id)["scope"]["task_ids"],
        json!([work_item("two")])
    );
    let blocked = failure(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--checkpoint-source",
            FILES[0],
        ],
    ));
    assert!(
        blocked.to_string().contains("checkpoint_pending"),
        "{blocked}"
    );
    assert_eq!(progress(&w, &id), before);
}

#[test]
fn checkpoint_host_prefix_requires_a_closed_turn_on_replay() {
    let (w, id) = started("checkpoint-tail");
    let ids = [id.clone()];
    let full = timed(1);
    let mut p = window(&id, 1, 1);
    let mut current = full
        .lines()
        .take(4)
        .map(|line| format!("{line}\n"))
        .collect::<String>();
    for status in ["running", "completed"] {
        let running = status == "running";
        fs::write(w.tree.join(FILES[0]), &current).unwrap();
        p["thread"]["activeRunId"] = if running { json!(host(1)) } else { Value::Null };
        p["recentRuns"][0]["status"] = json!(status);
        let submit = |key: Option<&str>| t3(&w, &ids, &p, &FILES[..1], Some(("1", "1")), key);
        let preview = success(submit(None));
        success(submit(preview["selection"].as_str()));
        let state = progress(&w, &id);
        if running {
            assert_eq!(
                state["confirmed"][0]["gaps"][0]["reason"], "partial_t3_turn",
                "{state}"
            );
            failure(w.run(
                &w.tree,
                &[
                    "end",
                    "--status",
                    "succeeded",
                    "--checkpoint-source",
                    FILES[0],
                ],
            ));
        } else {
            assert_eq!(state["next"], "verify_sources", "{state}");
        }
        current.clone_from(&full);
    }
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
    assert_eq!(compare(&w)["requests"], 1);
}

#[test]
fn checkpoint_replaying_a_backfill_retains_the_new_owner() {
    let (w, id) = started("checkpoint-owner");
    let (_, next) = another(&w, "resumed", "one");
    fs::write(w.tree.join(FILES[0]), timed(1)).unwrap();
    fs::write(w.tree.join(FILES[1]), timed(2)).unwrap();
    let submit = |owner: &str, plan: &Value, file: &str| {
        let ids = [owner.to_owned()];
        let call = |key: Option<&str>| t3(&w, &ids, plan, &[file], Some(("1", "2")), key);
        let preview = success(call(None));
        success(call(preview["selection"].as_str()))
    };
    let mut first = window(&id, 1, 2);
    first["recentRuns"].as_array_mut().unwrap().pop();
    first["items"].as_array_mut().unwrap().pop();
    submit(&id, &first, FILES[0]);
    let late = window(&next, 2, 2);
    submit(&next, &late, FILES[1]);
    let repaired = progress(&w, &id);
    assert_eq!(repaired["next"], "verify_sources", "{repaired}");
    assert_eq!(repaired["confirmed"][0]["reassigned"], json!([2]));
    assert_eq!(submit(&next, &late, FILES[1])["events_written"], 0);
    assert_eq!(progress(&w, &next), repaired);
    assert_eq!(compare(&w)["requests"], 2);
}

#[test]
fn checkpoint_publish_to_a_local_bare_repo_excludes_the_private_journal() {
    use super::super::super::run_git;
    let (w, id) = direct("checkpoint-publish");
    let remote = w.root.join("remote.git");
    run_git(
        &w.root,
        &["init", "--bare", "-b", "main", remote.to_str().unwrap()],
    );
    run_git(&w.data, &["init", "-b", "main"]);
    for (k, v) in [
        ("user.name", "Test Agent"),
        ("user.email", "agent@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        run_git(&w.data, &["config", k, v]);
    }
    run_git(
        &w.data,
        &["add", agent_run_tracker::work_item::DATASETS_FILE],
    );
    run_git(&w.data, &["commit", "-m", "declare dataset"]);
    run_git(
        &w.data,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    run_git(&w.data, &["push", "origin", "main"]);
    fs::write(w.tree.join(FILES[0]), timed(1)).unwrap();
    ingest_direct(&w, &id, "4", &["--checkpoint", "1", "4"]);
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
    let state = progress(&w, &id);
    assert_eq!(state["next"], "verify_sources");
    let task = work_item("one");
    let mut args = vec!["publish", "--task", &task, "--via", "push", "--dry-run"];
    let preview = success(command(&w, &args));
    assert_eq!(preview["files"].as_array().unwrap().len(), 1);
    assert_eq!(preview["files"][0]["kind"], "run");
    args.pop();
    args.extend(["--expect-scope", preview["selection"].as_str().unwrap()]);
    assert_eq!(success(command(&w, &args))["published"], true);
    let files = run_git(&remote, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(files.contains(&id) && !files.contains(".art/"), "{files}");
    assert_eq!(progress(&w, &id), state);
}
