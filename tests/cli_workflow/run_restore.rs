//! `art run restore` rebuilds an ended Run under its original identity, so a
//! Run that ART no longer reads can be collected again from its private log.
use std::fs;
use std::path::PathBuf;

use serde_json::{Value, json};

use super::{init_empty_repo, run_art, run_git, temp_dir};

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
        super::support::declare_repository(&root.join("data"), "demo", "gh:illusion-tech/laneflow");
        super::support::declare_repository(
            &root.join("data"),
            "other",
            "gh:illusion-tech/laneflow",
        );
        Self { root }
    }

    fn art(&self, args: &[&str]) -> std::process::Output {
        let mut all = vec!["--data-repo", "data", "--repo", "demo", "--json"];
        all.extend_from_slice(args);
        run_art(&self.root, &self.root.join("config.json"), &all)
    }

    /// The OID of a new commit of the repository, which a link must name.
    fn commit(&self) -> String {
        run_git(
            &self.root,
            &[
                "-c",
                "user.name=Test Agent",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-q",
                "-m",
                "work",
            ],
        );
        run_git(&self.root, &["rev-parse", "HEAD"])
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.art(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn restore(&self, run: &str, month: &str, started: i64, ended: i64) -> std::process::Output {
        self.restore_as(run, month, started, ended, "anthropic/claude-code/desktop")
    }

    fn restore_as(
        &self,
        run: &str,
        month: &str,
        started: i64,
        ended: i64,
        harness: &str,
    ) -> std::process::Output {
        let (started, ended) = (started.to_string(), ended.to_string());
        self.art(&[
            "run",
            "restore",
            "--run",
            run,
            "--year-month",
            month,
            "--task",
            "gh:illusion-tech/laneflow#1709",
            "--task",
            "gh:illusion-tech/laneflow#1710",
            "--role",
            "verification",
            "--harness",
            harness,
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

/// The harness must be registered exactly (`docs/registry.md`): a restore
/// that names anything else writes nothing.
#[test]
fn an_unregistered_harness_is_refused_before_writing() {
    let cli = Cli::new();
    for harness in ["demo/test/cli", "Claude Code"] {
        let out = cli.restore_as(RUN, "2026-12", STARTED, ENDED, harness);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        let message = error["error"].as_str().unwrap();
        assert!(message.contains("(unregistered_harness)"), "{message}");
        assert_eq!(
            message.contains("anthropic/claude-code/desktop"),
            harness == "Claude Code",
            "{message}"
        );
        assert!(!cli.file("2026-12", RUN).exists());
    }
}

/// The start, the work item links and the end carry the given identity,
/// times and outcome, the worktree keeps no pointer, and the Run then takes
/// a commit link and an import by `--run` as any ended Run does.
#[test]
fn a_run_is_restored_under_its_original_identity() {
    let cli = Cli::new();
    let out = cli.restore(RUN, "2026-12", STARTED, ENDED);
    assert!(out.status.success(), "{out:?}");
    let reported: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reported["wall_time_ms"], json!(ENDED - STARTED));
    let file = cli.file("2026-12", RUN);
    let saved = events(&file);
    assert_eq!(saved.len(), 4);
    let (start, end) = (&saved[0], &saved[3]);
    assert_eq!(start["event_type"], "run_started");
    assert_eq!(start["schema_version"], json!(3));
    assert_eq!(start["run_id"], RUN);
    assert!(start.get("session_id").is_none() && start.get("task_id").is_none());
    for (link, task) in saved[1..3].iter().zip(["1709", "1710"]) {
        assert_eq!(link["event_type"], "task_linked");
        assert_eq!(link["task_id"], format!("gh:illusion-tech/laneflow#{task}"));
    }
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

    let oid = cli.commit();
    cli.json(&[
        "run",
        "link-commit",
        "--run",
        RUN,
        "--year-month",
        "2026-12",
        "--oid",
        &oid,
    ]);
    assert_eq!(events(&file).len(), 5);
    let validated = cli.json(&["validate", "data"]);
    assert_eq!(validated["events_checked"], json!(5));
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

/// A Run has one file. Whatever records a file of the Run already holds,
/// even a commit link alone, a restore never opens another file for it in
/// another month or repository, and no later write opens one beside it.
#[test]
fn a_run_never_gets_a_second_file() {
    let refused = |out: &std::process::Output| {
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let error = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(error.contains("run_recorded_elsewhere"), "{error}");
    };
    let link = |cli: &Cli, repo: &str, month: &str| {
        let oid = cli.commit();
        run_art(
            &cli.root,
            &cli.root.join("config.json"),
            &[
                "--data-repo",
                "data",
                "--repo",
                repo,
                "--json",
                "run",
                "link-commit",
                "--run",
                RUN,
                "--year-month",
                month,
                "--oid",
                &oid,
            ],
        )
    };

    // A file that holds only a commit link, in another month.
    let cli = Cli::new();
    assert!(link(&cli, "demo", "2026-11").status.success());
    refused(&cli.restore(RUN, "2026-12", STARTED, ENDED));
    assert!(!cli.file("2026-12", RUN).exists());

    // The same in another repository.
    let cli = Cli::new();
    assert!(link(&cli, "other", "2026-12").status.success());
    refused(&cli.restore(RUN, "2026-12", STARTED, ENDED));
    assert!(!cli.file("2026-12", RUN).exists());

    // A restored Run, then a restore or a link elsewhere.
    let cli = Cli::new();
    assert!(cli.restore(RUN, "2026-12", STARTED, ENDED).status.success());
    refused(&cli.restore(RUN, "2026-11", STARTED, ENDED));
    refused(&link(&cli, "demo", "2026-11"));
    refused(&link(&cli, "other", "2026-12"));
    assert!(!cli.file("2026-11", RUN).exists());
    assert!(link(&cli, "demo", "2026-12").status.success());
}

/// Two files of one Run, such as files merged from different worktrees,
/// fail validation even when they claim no record twice.
#[test]
fn validation_reports_two_files_of_one_run() {
    let cli = Cli::new();
    assert!(cli.restore(RUN, "2026-12", STARTED, ENDED).status.success());
    let oid = cli.commit();
    cli.json(&[
        "run",
        "link-commit",
        "--run",
        RUN,
        "--year-month",
        "2026-12",
        "--oid",
        &oid,
    ]);
    // Move the commit link into a file of the same Run in another month.
    let file = cli.file("2026-12", RUN);
    let text = fs::read_to_string(&file).unwrap();
    let (lifecycle, link): (Vec<&str>, Vec<&str>) = text
        .lines()
        .partition(|l| !l.contains(r#""event_type":"commit_linked""#));
    assert_eq!((lifecycle.len(), link.len()), (4, 1));
    fs::write(
        &file,
        format!(
            "{}
",
            lifecycle.join(
                "
"
            )
        ),
    )
    .unwrap();
    assert!(cli.art(&["validate", "data"]).status.success());
    let other = cli.file("2026-11", RUN);
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::write(
        &other,
        format!(
            "{}
",
            link[0]
        ),
    )
    .unwrap();
    let out = cli.art(&["validate", "data"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("run_recorded_elsewhere"));
}
