//! `art run restore` rebuilds an ended Run under its original identity, so a
//! Run that ART no longer reads can be collected again from its private log.
use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::{init_empty_repo, run_art, temp_dir};

const RUN: &str = "run_01m909mq86pspgg5e6rbqfn55g";
/// 2026-12-08T10:00:00Z and two minutes later.
const STARTED: i64 = 1_796_724_000_000;
const ENDED: i64 = 1_796_724_120_000;

struct Cli {
    root: PathBuf,
}

impl Cli {
    fn new() -> Self {
        let root = temp_dir("run-restore");
        init_empty_repo(&root);
        Self { root }
    }

    fn art(&self, args: &[&str]) -> std::process::Output {
        let mut all = vec!["--data-repo", "data", "--repo", "demo", "--json"];
        all.extend_from_slice(args);
        run_art(&self.root, &self.root.join("config.json"), &all)
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.art(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn restore(&self, run: &str, month: &str, started: i64, ended: i64) -> std::process::Output {
        let (started, ended) = (started.to_string(), ended.to_string());
        self.art(&[
            "run",
            "restore",
            "--run",
            run,
            "--year-month",
            month,
            "--session",
            "sess_original",
            "--task",
            "gh:illusion-tech/laneflow#1709",
            "--role",
            "verification",
            "--harness",
            "anthropic/claude-code/desktop",
            "--harness-version",
            "2.1.336",
            "--base-oid",
            "3cada73f4b18f26362c672dd49ad2f21346da4ad",
            "--started-at-ms",
            &started,
            "--ended-at-ms",
            &ended,
            "--status",
            "succeeded",
            "--completeness",
            "partial",
            "--gap-reason",
            "missing_response_records",
        ])
    }

    fn file(&self, month: &str, run: &str) -> PathBuf {
        self.root
            .join("data/data/v1/repos/demo/runs")
            .join(month)
            .join(format!("{run}.jsonl"))
    }
}

impl Drop for Cli {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn events(file: &PathBuf) -> Vec<Value> {
    fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The start and end carry the given identity, times and outcome, the
/// worktree keeps no pointer, and the Run then takes a link and an import
/// by `--run` as any ended Run does.
#[test]
fn a_run_is_restored_under_its_original_identity() {
    let cli = Cli::new();
    let out = cli.restore(RUN, "2026-12", STARTED, ENDED);
    assert!(out.status.success(), "{out:?}");
    let reported: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reported["wall_time_ms"], json!(ENDED - STARTED));
    let file = cli.file("2026-12", RUN);
    let saved = events(&file);
    assert_eq!(saved.len(), 2);
    let (start, end) = (&saved[0], &saved[1]);
    assert_eq!(start["event_type"], "run_started");
    assert_eq!(start["schema_version"], json!(2));
    assert_eq!(start["run_id"], RUN);
    assert_eq!(start["session_id"], "sess_original");
    assert_eq!(start["task_id"], "gh:illusion-tech/laneflow#1709");
    assert_eq!(start["role"], "verification");
    assert_eq!(start["harness_version"], "2.1.336");
    assert_eq!(
        start["base_oid"],
        "3cada73f4b18f26362c672dd49ad2f21346da4ad"
    );
    assert_eq!(start["started_at_ms"], json!(STARTED));
    assert_eq!(start["recorded_at_ms"], json!(STARTED));
    assert_eq!(end["event_type"], "run_ended");
    assert_eq!(end["ended_at_ms"], json!(ENDED));
    assert_eq!(end["run_wall_time_ms"], json!(ENDED - STARTED));
    assert_eq!(end["provenance"]["completeness"], "partial");
    assert_eq!(end["provenance"]["gap_reason"], "missing_response_records");
    assert_eq!(cli.json(&["run", "status"])["active"], Value::Null);

    cli.json(&[
        "run",
        "link-commit",
        "--run",
        RUN,
        "--year-month",
        "2026-12",
        "--oid",
        "2d99ba9b5038ca6d70fc50e25eaed39d77be2ac9",
    ]);
    assert_eq!(events(&file).len(), 3);
    let validated = cli.json(&["validate", "data"]);
    assert_eq!(validated["events_checked"], json!(3));
}

/// A Run whose file exists, or whose end precedes its start, writes
/// nothing.
#[test]
fn restore_never_overwrites_or_writes_an_end_before_the_start() {
    let cli = Cli::new();
    assert!(cli.restore(RUN, "2026-12", STARTED, ENDED).status.success());
    let file = cli.file("2026-12", RUN);
    let before = fs::read(&file).unwrap();
    let again = cli.restore(RUN, "2026-12", STARTED, ENDED + 1);
    assert_eq!(again.status.code(), Some(2), "{again:?}");
    assert_eq!(fs::read(&file).unwrap(), before);

    let other = "run_01m909mq86pspgg5e6rbqfn55h";
    let backwards = cli.restore(other, "2026-12", ENDED, STARTED);
    assert_eq!(backwards.status.code(), Some(2), "{backwards:?}");
    assert!(!cli.file("2026-12", other).exists());
}

/// The same Run ID restored in another month is a record of another Run.
#[test]
fn restore_refuses_a_run_recorded_in_another_month() {
    let cli = Cli::new();
    assert!(cli.restore(RUN, "2026-12", STARTED, ENDED).status.success());
    let moved = cli.restore(RUN, "2026-11", STARTED, ENDED);
    assert_eq!(moved.status.code(), Some(2), "{moved:?}");
    let error = format!(
        "{}{}",
        String::from_utf8_lossy(&moved.stdout),
        String::from_utf8_lossy(&moved.stderr)
    );
    assert!(error.contains("record_owned_by_other_run"), "{error}");
    assert!(!cli.file("2026-11", RUN).exists());
}
