//! Claude Code session events through the CLI: preview and import agree, a
//! replay writes nothing, ranges go to adjacent Runs, and a turn is imported
//! once it has ended.
use std::fs;
use std::path::PathBuf;
use std::process::Output;

use serde_json::{Value, json};

use super::session_events::{
    OPUS, SESSION, T0, fixture, fixture_path, init, page, reply, result, total,
};
use super::{declare_datasets, init_empty_repo, run_art, temp_dir};

struct Cli {
    root: PathBuf,
}

impl Cli {
    fn new() -> Self {
        let root = temp_dir("claude-events-cli");
        init_empty_repo(&root);
        declare_datasets(&root.join("data"));
        Self { root }
    }

    fn art(&self, args: &[&str]) -> Output {
        let mut all = vec!["--data-repo", "data", "--repo", "demo", "--json"];
        all.extend_from_slice(args);
        run_art(&self.root, &self.root.join("config.json"), &all)
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.art(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn refused(&self, args: &[&str]) -> String {
        let out = self.art(args);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(error["kind"], "validation", "{error}");
        error["error"].as_str().unwrap().to_owned()
    }

    /// Start a Run of a project thread and give its ID and its file.
    fn start(&self) -> (String, PathBuf) {
        let started = self.json(&[
            "run",
            "start",
            "--task",
            "gh:illusion-tech/demo#1",
            "--harness",
            "anthropic/claude-code/web",
            "--harness-version",
            "2.1.357",
        ]);
        (
            started["run_id"].as_str().unwrap().to_owned(),
            PathBuf::from(started["jsonl_path"].as_str().unwrap()),
        )
    }

    /// End the active Run while its last turn is still open.
    fn end(&self) {
        self.json(&[
            "run",
            "end",
            "--status",
            "succeeded",
            "--completeness",
            "partial",
            "--gap-reason",
            "uncollected_tail",
        ]);
    }

    /// Write `text` as the event file and give its path.
    fn file(&self, text: &str) -> String {
        let path = self.root.join("events.txt");
        fs::write(&path, text).unwrap();
        path.to_str().unwrap().to_owned()
    }

    fn validate(&self) {
        let out = self.art(&["validate"]);
        assert!(out.status.success(), "{out:?}");
    }
}

impl Drop for Cli {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn preview_and_import_agree_and_a_replay_writes_nothing() {
    let cli = Cli::new();
    let (run, file) = cli.start();
    let path = fixture_path();
    let path = path.to_str().unwrap();
    let starts = [1_000, 10_000, 30_000, 40_000, 50_000, 60_000, 70_000].map(|at| T0 + at);
    let preview = cli.json(&["ingest", "inspect", "claude-code-events", "--file", path]);
    assert_eq!(
        preview,
        json!({
            "ok": true,
            "dry_run": true,
            "events": 13,
            "requests": 8,
            "identity": {
                "source": "claude_code_session_events",
                "harness_version": "2.1.357", "version_reason": null,
                "registry_version": agent_run_registry::VERSION,
                "observed_models": [
                    {"raw_model_id": "claude-haiku-5-5", "canonical_id": "anthropic/claude-haiku-5-5", "registered": true, "requests": 1},
                    {"raw_model_id": "claude-opus-5-6", "canonical_id": "anthropic/claude-opus-5-6", "registered": true, "requests": 7},
                ],
                "unattributed_requests": 0
            },
            "range": {"requested": {}, "unit": "turn", "inclusive": true, "first_turn_at_ms": T0 + 1_000, "last_turn_at_ms": T0 + 70_000, "missing_times": 0},
            "tools": 5,
            "child_tools": 0,
            "redaction_violations": [],
            "pending_requests": 1,
            "pending_tools": 1,
            "pending_tail_only": true,
            "turn_starts_ms": starts,
            "unreconciled_turns": 1,
            "unmatched_turns": 1,
            "auxiliary_totals": 1,
        })
    );
    let args = ["ingest", "claude-code-events", "--file", path];
    let import = cli.json(&args);
    assert_eq!(
        import,
        json!({
            "ok": true,
            "adapter": "claude-code-events",
            "run_id": run,
            "producer_id": import["producer_id"],
            "events_written": 13,
            "events_skipped_duplicate": 0,
            "pending_requests": 1,
            "pending_tools": 1,
            "pending_tail_only": true,
            "turn_starts_ms": starts,
            "unreconciled_turns": 1,
            "unmatched_turns": 1,
            "auxiliary_totals": 1,
        })
    );
    let replay = cli.json(&args);
    assert_eq!(
        (
            &replay["events_written"],
            &replay["events_skipped_duplicate"]
        ),
        (&json!(0), &json!(13))
    );
    cli.validate();
    // The file of the Run names the source, and neither the planted text nor
    // the session.
    let text = fs::read_to_string(&file).unwrap();
    assert!(text.contains("claude_code_session_events:turn:"));
    assert!(!text.contains("PLANTED"));
    assert!(!text.contains(SESSION));
}

/// The turn in which a Run ends has no usage yet. A later import of a file
/// that holds its result adds the turn to the ended Run, and the next Run
/// takes what follows.
#[test]
fn a_turn_is_imported_once_it_has_ended() {
    let cli = Cli::new();
    let mut events = vec![
        result(0, "r0", [0; 4], json!({})),
        init(10_000, "2.1.357"),
        reply(10_500, "m1", [2, 10, 3], &["toolu_1"]),
        result(
            12_000,
            "r1",
            [2, 10, 3, 5],
            json!({OPUS: total([2, 10, 3, 5])}),
        ),
        init(20_100, "2.1.357"),
        reply(20_500, "m2", [1, 13, 4], &["toolu_2"]),
    ];
    let (first, first_file) = cli.start();
    let path = cli.file(&page(&events));
    let since = (T0 + 20_000).to_string();
    let until = (T0 + 29_999).to_string();
    // The Run began in the open turn: there is nothing to import yet.
    let early = cli.json(&[
        "ingest",
        "claude-code-events",
        "--file",
        &path,
        "--since-ms",
        &since,
    ]);
    assert_eq!(
        (&early["events_written"], &early["pending_requests"]),
        (&json!(0), &json!(1))
    );
    cli.end();
    events.push(result(
        22_000,
        "r2",
        [1, 13, 4, 6],
        json!({OPUS: total([3, 23, 7, 11])}),
    ));
    events.push(init(30_100, "2.1.357"));
    events.push(reply(30_500, "m3", [1, 17, 1], &[]));
    assert_eq!(cli.file(&page(&events)), path);
    let later = [
        "ingest",
        "claude-code-events",
        "--file",
        &path,
        "--run",
        &first,
        "--since-ms",
        &since,
        "--until-ms",
        &until,
    ];
    let import = cli.json(&later);
    assert_eq!(
        (&import["events_written"], &import["pending_requests"]),
        (&json!(2), &json!(0))
    );
    let (_, second_file) = cli.start();
    events.push(result(
        32_000,
        "r3",
        [1, 17, 1, 2],
        json!({OPUS: total([4, 40, 8, 13])}),
    ));
    cli.file(&page(&events));
    let next = cli.json(&[
        "ingest",
        "claude-code-events",
        "--file",
        &path,
        "--since-ms",
        &(T0 + 30_000).to_string(),
    ]);
    assert_eq!(next["events_written"], 1);
    assert_eq!(cli.json(&later)["events_written"], 0);
    cli.validate();
    let turns = |file: &PathBuf| -> Vec<bool> {
        let text = fs::read_to_string(file).unwrap();
        ["r1", "r2", "r3"]
            .iter()
            .map(|id| text.contains(&format!("claude_code_session_events:turn:{id}:")))
            .collect()
    };
    assert_eq!(turns(&first_file), [false, true, false]);
    assert_eq!(turns(&second_file), [false, false, true]);
    let report = cli.json(&["report", "task", "gh:illusion-tech/demo#1"]);
    let text = report.to_string();
    assert!(text.contains("transcript_unrecorded_calls"), "{text}");
}

#[test]
fn refusals_exit_before_any_write() {
    let cli = Cli::new();
    let (_, file) = cli.start();
    let before = fs::read(&file).unwrap();
    let raw = fixture();
    let newer = cli.file(&raw[..raw.rfind("{\"ccr\"").unwrap()]);
    let ingest = ["ingest", "claude-code-events", "--file", &newer];
    let inspect = ["ingest", "inspect", "claude-code-events", "--file", &newer];
    for args in [&ingest[..], &inspect[..]] {
        let error = cli.refused(args);
        assert!(error.contains("(missing_turn_baseline)"), "{error}");
        assert!(!error.contains("PLANTED"), "{error}");
    }
    let error = cli.refused(&[&inspect[..], &["--finalize"]].concat());
    assert!(error.contains("--finalize"), "{error}");
    let error = cli.refused(&[&inspect[..], &["--from-step", "1"]].concat());
    assert!(error.contains("--since-ms"), "{error}");
    assert_eq!(fs::read(&file).unwrap(), before);
}
