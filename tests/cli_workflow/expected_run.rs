//! Replaying a command after losing its receipt must never target a successor.

use super::super::claude_range::{Cli, unanswered};
use super::{ActiveRunLock, MONTH, Workspace, success, work_item};
use serde_json::Value;
use std::fs;
use std::process::Output;

fn refused(out: Output, code: &str) {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty());
    let error: Value =
        serde_json::from_slice(&out.stderr).unwrap_or_else(|e| panic!("{e}: {out:?}"));
    assert_eq!(error["kind"], "runtime");
    assert_eq!(error["code"], code, "{error}");
    assert_eq!(error["phase"], "execute");
    assert_eq!(error["outcome"], "failed");
    assert_eq!(error["retry"], "verify_target");
}

#[test]
fn retries_after_end_never_write_to_the_next_run() {
    let w = Workspace::new("expected-retry");
    let oid = w.commit();
    let a = success(w.start(&w.tree, "one"));
    let id = a["run_id"].as_str().unwrap();
    let task = work_item("three");
    let link = ["run", "link-task", "--task", &task, "--expect-run", id];
    let commit = ["run", "link-commit", "--oid", &oid, "--expect-run", id];
    let end = ["run", "end", "--status", "succeeded", "--expect-run", id];
    let import = [
        "ingest",
        "codex",
        "--file",
        "input.jsonl",
        "--execution-id",
        "first-exec",
        "--source-anchor",
        "first-thread",
        "--expect-run",
        id,
    ];
    fs::write(
        w.tree.join("input.jsonl"),
        r#"{"timestamp_ms":1712000010000,"type":"turn.completed","model":"demo/model","usage":{"input_tokens":10,"output_tokens":1}}"#,
    ).unwrap();
    let call = |args: &[&str]| {
        w.command(&w.tree)
            .args(["--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(success(call(&link))["written"], 1);
    assert_eq!(success(call(&link))["skipped_duplicates"], 1);
    assert_eq!(success(call(&commit))["original_oid"], oid);
    assert_eq!(success(call(&import))["events_written"], 1);
    let replay = success(call(&import));
    assert_eq!(replay["events_written"], 0);
    assert_eq!(replay["events_skipped_duplicate"], 1);
    assert_eq!(success(call(&end))["run_id"], id);
    let file_a = a["jsonl_path"].as_str().unwrap();
    let closed = fs::read(file_a).unwrap();
    let producers = w.root.join("producers.json");
    let original = fs::read(&producers).unwrap();
    let retry = |code| {
        for args in [&end[..], &link, &commit, &import] {
            refused(call(args), code);
            assert_eq!(fs::read(file_a).unwrap(), closed);
            assert_eq!(fs::read(&producers).unwrap(), original);
        }
    };
    retry("no_active_run");
    assert!(!w.pointer().exists());

    let b = success(w.start(&w.tree, "two"));
    let file_b = b["jsonl_path"].as_str().unwrap();
    let open = fs::read(file_b).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    retry("active_run_mismatch");
    assert_eq!(fs::read(file_b).unwrap(), open);
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    let status = success(w.run(&w.tree, &["status"]));
    assert_eq!(status["active"]["run_id"], b["run_id"]);
    assert_eq!(status["task_ids"], serde_json::json!([work_item("two")]));

    // Explicit recovery of A still uses its own month, even while B owns the pointer.
    let mut explicit = import[..import.len() - 2].to_vec();
    explicit.extend(["--run", id, "--year-month", MONTH]);
    let replay = success(call(&explicit));
    assert_eq!(replay["run_id"], id);
    assert_eq!(replay["events_written"], 0);
    assert_eq!(replay["events_skipped_duplicate"], 1);
    assert_eq!(fs::read(file_a).unwrap(), closed);
    assert_eq!(fs::read(file_b).unwrap(), open);
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
}

#[test]
fn guarded_defer_preserves_both_the_old_deferral_and_the_successors_pending_import() {
    let cli = Cli::new();
    let (a, file_a) = cli.start();
    let log = cli.write(&unanswered());
    let import = ["ingest", "claude-code", "--file", &log, "--expect-run", &a];
    let receipt = cli.json(&import);
    assert_eq!(receipt["run_id"], a);
    assert_eq!(receipt["pending_requests"], 1);
    let args = ["--expect-run", &a];
    assert_eq!(success(cli.defer(&args))["run_id"], a);
    let record = fs::read(cli.deferred_record(&a)).unwrap();
    let before_a = fs::read(&file_a).unwrap();
    refused(cli.defer(&args), "no_active_run");

    let (b, file_b) = cli.start();
    let second = cli.root.join("second.jsonl");
    let other = serde_json::json!({
        "type": "api-request", "sessionId": "T", "id": "second-request",
        "timestamp": "2026-12-08T10:00:04.000Z", "version": "2.1.335",
        "params": {"model": "claude"}
    });
    fs::write(&second, format!("{other}\n")).unwrap();
    let receipt = cli.ingest(second.to_str().unwrap(), None);
    assert_eq!(receipt["pending_requests"], 1);
    let before_b = fs::read(&file_b).unwrap();
    let pending = fs::read(cli.pending_record(&b)).unwrap();
    let pointer = cli.root.join(".git/art/active-run.json");
    let active = fs::read(&pointer).unwrap();
    refused(cli.art(&import), "active_run_mismatch");
    refused(cli.defer(&args), "active_run_mismatch");
    assert_eq!(fs::read(pointer).unwrap(), active);
    assert_eq!(fs::read(file_a).unwrap(), before_a);
    assert_eq!(fs::read(file_b).unwrap(), before_b);
    assert_eq!(fs::read(cli.deferred_record(&a)).unwrap(), record);
    assert_eq!(fs::read(cli.pending_record(&b)).unwrap(), pending);
    assert!(!cli.deferred_record(&b).exists());
    assert!(!cli.pending_record(&a).exists());
}

#[test]
fn matching_an_ended_pointer_only_reuses_the_verified_end() {
    let w = Workspace::new("expected-ended");
    let start = success(w.start(&w.tree, "one"));
    let id = start["run_id"].as_str().unwrap();
    let file = start["jsonl_path"].as_str().unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    let end = success(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "failed",
            "--run",
            id,
            "--year-month",
            MONTH,
        ],
    ));
    let saved = fs::read(file).unwrap();
    let retry = |status| w.run(&w.tree, &["end", "--expect-run", id, "--status", status]);
    refused(retry("succeeded"), "run_status_mismatch");
    refused(
        w.run(
            &w.tree,
            &["link-task", "--expect-run", id, "--task", &work_item("one")],
        ),
        "active_run_ended",
    );
    refused(
        w.run(
            &w.tree,
            &["defer", "--expect-run", id, "--status", "failed"],
        ),
        "active_run_ended",
    );
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    let recovered = success(retry("failed"));
    assert_eq!(recovered["already_ended"], true);
    assert_eq!(recovered["ended_at_ms"], end["ended_at_ms"]);
    assert_eq!(fs::read(file).unwrap(), saved);
    assert!(!w.pointer().exists());
}

#[test]
fn a_prepared_handoff_blocks_even_the_matching_id_before_opening_any_source() {
    let cli = Cli::new();
    let (run, file) = cli.start();
    let before = fs::read(&file).unwrap();
    {
        let lock = ActiveRunLock::acquire(&cli.root).unwrap();
        let state = lock.state().unwrap().unwrap();
        let mut pending = state.clone();
        pending.pending_handoff = Some(serde_json::json!({"selection":"resume"}));
        lock.transfer(&state, &pending).unwrap();
    }
    let pointer = cli.root.join(".git/art/active-run.json");
    let prepared = fs::read(&pointer).unwrap();
    let check = |args: &[&str]| {
        let mut command = args.to_vec();
        command.extend(["--expect-run", &run]);
        refused(cli.art(&command), "handoff_pending");
    };
    check(&["run", "end", "--status", "failed"]);
    check(&["run", "defer", "--status", "failed"]);
    check(&["run", "link-task", "--task", "gh:illusion-tech/demo#2"]);
    check(&["run", "link-commit"]);
    for adapter in [
        "codex",
        "claude-code",
        "claude-code-otel",
        "claude-code-events",
        "antigravity",
        "mcode",
        "zcode",
        "opencode",
    ] {
        check(&["ingest", adapter, "--file", "absent"]);
    }
    assert_eq!(fs::read(pointer).unwrap(), prepared);
    assert_eq!(fs::read(file).unwrap(), before);
    assert!(!cli.root.join("producers.json").exists());
    assert!(!cli.pending_record(&run).exists());
}

#[test]
fn bad_or_conflicting_selectors_never_fall_back_to_the_active_run() {
    let cli = Cli::new();
    let (run, file) = cli.start();
    let before = fs::read(&file).unwrap();
    for args in [
        &["run", "end", "--status", "failed"][..],
        &["run", "link-commit"],
        &["run", "link-task", "--task", "gh:illusion-tech/demo#2"],
        &["ingest", "codex", "--file", "absent"],
    ] {
        let out = cli.art(&[args, &["--run", &run, "--expect-run", &run]].concat());
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("--expect-run"));
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(error["phase"], "parse");
        assert_eq!(error["code"], "argument_conflict");
        assert_eq!(error["retry"], "never");
    }
    let out = cli.art(&["run", "end", "--expect-run", "bad", "--status", "succeeded"]);
    assert_eq!(out.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["error"], "invalid_expected_run");
    assert_eq!(error["code"], "invalid_expected_run");
    assert_eq!(error["retry"], "never");
    assert_eq!(fs::read(file).unwrap(), before);
    assert_eq!(cli.json(&["run", "status"])["active"]["run_id"], run);
}
