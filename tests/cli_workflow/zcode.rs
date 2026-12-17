//! ZCode session stores through the CLI: preview and import agree, a replay
//! writes nothing, ranges go to adjacent Runs, and `--finalize` publishes an
//! open turn as it stands.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{Value, json};

use super::{art_bin, init_empty_repo, run_art, support, temp_dir};

/// The time every time of the fixture is an offset from.
const T0: i64 = 1_797_000_000_000;
/// The session of the fixture that an import selects.
const SESSION: &str = "sess_fixture_0001";

struct Cli {
    root: PathBuf,
}

impl Cli {
    fn new() -> Self {
        let root = temp_dir("zcode-cli");
        init_empty_repo(&root);
        super::declare_datasets(&root.join("data"));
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

    /// Start a Run of ZCode Desktop and give its ID and its file.
    fn start(&self) -> (String, PathBuf) {
        let started = self.json(&[
            "run",
            "start",
            "--task",
            "gh:illusion-tech/demo#1",
            "--harness",
            "z-ai/zcode/desktop",
            "--harness-version",
            "0.18.4",
        ]);
        (
            started["run_id"].as_str().unwrap().to_owned(),
            PathBuf::from(started["jsonl_path"].as_str().unwrap()),
        )
    }

    /// End the active Run, so that the worktree can hold another.
    fn end(&self) {
        self.json(&[
            "run",
            "end",
            "--status",
            "succeeded",
            "--completeness",
            "partial",
            "--gap-reason",
            "transcript_unrecorded_calls",
        ]);
    }

    /// A copy of the fixture store under `name`, with `more` SQL after its
    /// rows; gives its path as the CLI takes it.
    fn store(&self, name: &str, more: &str) -> String {
        support::zcode_store(&self.root.join(name), more)
            .to_str()
            .unwrap()
            .to_owned()
    }
}

impl Drop for Cli {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn validation_error(out: Output) -> String {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["kind"], "validation", "{error}");
    error["error"].as_str().unwrap().to_owned()
}

fn count(text: &str, part: &str) -> usize {
    text.lines().filter(|line| line.contains(part)).count()
}

/// Preview and import read the store the same way; a replay of the same
/// range writes nothing; and the Run passes `art validate`.
#[test]
fn preview_and_import_agree_and_a_replay_writes_nothing() {
    let cli = Cli::new();
    let (run, file) = cli.start();
    let store = cli.store("store", "");
    let preview = cli.json(&[
        "ingest",
        "inspect",
        "zcode",
        "--file",
        &store,
        "--source-anchor",
        SESSION,
    ]);
    assert_eq!(
        preview,
        json!({
            "ok": true,
            "dry_run": true,
            "events": 35,
            "requests": 19,
            "identity": {
                "source": "zcode_session_store",
                "harness_version": "0.18.4", "version_reason": null,
                "registry_version": agent_run_registry::VERSION,
                "observed_models": [{"raw_model_id": "GLM-5.4", "canonical_id": "zhipuai/glm-5.4", "registered": true, "requests": 19}],
                "unattributed_requests": 0
            },
            "range": {"requested": {}, "unit": "turn", "inclusive": true, "first_turn_at_ms": T0, "last_turn_at_ms": T0 + 200_000, "missing_times": 0},
            "tools": 16,
            "child_tools": 0,
            "redaction_violations": [],
            "open_turns": 1,
            "pending_tools": 3,
            "unplaced_tools": 9,
            "unreconciled_turns": 3,
            "question_wait_ms": [44_000],
        })
    );
    let import = cli.json(&[
        "ingest",
        "zcode",
        "--file",
        &store,
        "--source-anchor",
        SESSION,
    ]);
    assert_eq!(
        import,
        json!({
            "ok": true,
            "adapter": "zcode",
            "run_id": run,
            "producer_id": import["producer_id"],
            "events_written": 35,
            "events_skipped_duplicate": 0,
            "open_turns": 1,
            "pending_tools": 3,
            "unplaced_tools": 9,
            "unreconciled_turns": 3,
            "question_wait_ms": [44_000],
        })
    );
    let replay = cli.json(&[
        "ingest",
        "zcode",
        "--file",
        &store,
        "--source-anchor",
        SESSION,
    ]);
    assert_eq!(
        (
            replay["events_written"].clone(),
            replay["events_skipped_duplicate"].clone(),
            replay["producer_id"].clone()
        ),
        (json!(0), json!(35), import["producer_id"].clone())
    );
    let out = cli.art(&["validate"]);
    assert!(out.status.success(), "{out:?}");
    // The file of the Run holds every record once, names the source of each,
    // and neither the planted text nor the session.
    let text = fs::read_to_string(&file).unwrap();
    assert_eq!(count(&text, r#""event_type":"request_completed""#), 19);
    assert_eq!(count(&text, r#""event_type":"tool_call_completed""#), 16);
    assert_eq!(count(&text, "zcode_session_store:req:req_i1:0"), 1);
    assert!(!text.contains("PLANTED-zcode-fixture"));
    assert!(!text.contains(SESSION));
}

/// A bound selects whole turns. Two adjacent Runs of one session use bounds
/// that do not overlap, and collecting either range again writes nothing.
#[test]
fn ranges_go_to_adjacent_runs_and_are_collected_once() {
    let cli = Cli::new();
    let store = cli.store("store", "");
    let (first, first_file) = cli.start();
    let split = (T0 + 100_020).to_string();
    let early = [
        "ingest",
        "zcode",
        "--file",
        store.as_str(),
        "--source-anchor",
        SESSION,
        "--run",
        first.as_str(),
        "--until-ms",
        split.as_str(),
    ];
    assert_eq!(cli.json(&early)["events_written"], 32);
    cli.end();
    let (second, second_file) = cli.start();
    let late = [
        "ingest",
        "zcode",
        "--file",
        store.as_str(),
        "--source-anchor",
        SESSION,
        "--run",
        second.as_str(),
        "--since-ms",
        split.as_str(),
    ];
    assert_eq!(cli.json(&late)["events_written"], 3);
    assert_eq!(cli.json(&early)["events_written"], 0);
    assert_eq!(cli.json(&late)["events_written"], 0);
    // turn_l begins at 100,000 and its first request starts at 100,050: the
    // bound inside it leaves the whole turn to the earlier Run.
    let early_text = fs::read_to_string(&first_file).unwrap();
    let late_text = fs::read_to_string(&second_file).unwrap();
    assert_eq!(
        (
            count(&early_text, "req:req_l1:0"),
            count(&early_text, "tool:call_l1"),
            count(&late_text, "req:req_l1:0"),
            count(&late_text, "req:req_q1:0"),
        ),
        (1, 1, 0, 1)
    );
    let out = cli.art(&["validate"]);
    assert!(out.status.success(), "{out:?}");
}

/// `--finalize` states that the session has stopped: an open turn is
/// published as it stands, and what it published is what the Run keeps.
#[test]
fn finalize_publishes_an_open_turn_as_it_stands() {
    let cli = Cli::new();
    let open = cli.store("open", "");
    let (finalized, _) = cli.start();
    let import = cli.json(&[
        "ingest",
        "zcode",
        "--file",
        open.as_str(),
        "--source-anchor",
        SESSION,
        "--finalize",
    ]);
    assert_eq!(
        (
            import["events_written"].clone(),
            import["open_turns"].clone(),
            import["pending_tools"].clone(),
            import["unplaced_tools"].clone(),
        ),
        (json!(40), json!(0), json!(0), json!(12))
    );
    // The engine ended the turn: the settled row is another content under an
    // identity the Run already holds.
    let settled = cli.store(
        "settled",
        &format!(
            "{}\n{}",
            support::zcode_sql("turn-ended.sql"),
            support::zcode_sql("real-result.sql")
        ),
    );
    let conflict = cli.art(&[
        "ingest",
        "zcode",
        "--file",
        settled.as_str(),
        "--source-anchor",
        SESSION,
        "--run",
        finalized.as_str(),
    ]);
    let error = validation_error(conflict);
    assert!(error.contains("conflicting_record"), "{error}");
    let out = cli.art(&["validate"]);
    assert!(out.status.success(), "{out:?}");
}

/// A Run that collected a session while a turn was open publishes what the
/// turn holds once the engine ended it, and a call once its real result
/// landed: a later import of the same store writes only what was pending.
#[test]
fn a_later_import_publishes_what_was_pending() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let settled = format!(
        "{}\n{}",
        support::zcode_sql("turn-ended.sql"),
        support::zcode_sql("real-result.sql")
    );
    let store = cli.store("store", "");
    let first = cli.json(&[
        "ingest",
        "zcode",
        "--file",
        &store,
        "--source-anchor",
        SESSION,
    ]);
    assert_eq!(
        (
            first["events_written"].clone(),
            first["open_turns"].clone(),
            first["pending_tools"].clone(),
        ),
        (json!(35), json!(1), json!(3))
    );
    // The engine ends the turn and the real result lands, in the same file.
    let grown = cli.store("store", &settled);
    assert_eq!(grown, store);
    let later = cli.json(&[
        "ingest",
        "zcode",
        "--file",
        &store,
        "--source-anchor",
        SESSION,
        "--run",
        run.as_str(),
    ]);
    assert_eq!(
        (
            later["events_written"].clone(),
            later["events_skipped_duplicate"].clone(),
            later["open_turns"].clone(),
            later["pending_tools"].clone(),
        ),
        (json!(5), json!(35), json!(0), json!(0))
    );
    let again = cli.json(&[
        "ingest",
        "zcode",
        "--file",
        &store,
        "--source-anchor",
        SESSION,
    ]);
    assert_eq!(
        (
            again["events_written"].clone(),
            again["events_skipped_duplicate"].clone()
        ),
        (json!(0), json!(40))
    );
    let out = cli.art(&["validate"]);
    assert!(out.status.success(), "{out:?}");
}

/// What the CLI refuses before any write: a store without a named session, a
/// session the store does not hold or whose engine it cannot name, a file
/// that is no ZCode session store, and a bound that is not ZCode's. A file
/// that cannot be opened is a runtime error.
#[test]
fn zcode_refuses_what_it_cannot_read() {
    let cli = Cli::new();
    let store = cli.store("store", "");
    let preview = |args: &[&str]| -> String {
        let mut all = vec!["ingest", "inspect", "zcode", "--file", store.as_str()];
        all.extend_from_slice(args);
        validation_error(cli.art(&all))
    };
    assert!(preview(&[]).contains("(missing_source_anchor)"));
    assert!(
        preview(&["--source-anchor", "sess_fixture_missing"]).contains("(source_anchor_mismatch)")
    );
    assert!(
        preview(&["--source-anchor", "sess_fixture_noversion"])
            .contains("(missing_engine_version)")
    );
    assert!(
        preview(&["--source-anchor", "sess_fixture_old"]).contains("(unsupported_engine_version)")
    );
    let steps = preview(&["--source-anchor", SESSION, "--from-step", "1"]);
    assert!(
        steps.contains("--since-ms") && steps.contains("--until-ms"),
        "{steps}"
    );

    let other = cli.root.join("other.sqlite");
    fs::write(&other, b"not a database").unwrap();
    let error = validation_error(cli.art(&[
        "ingest",
        "inspect",
        "zcode",
        "--file",
        other.to_str().unwrap(),
        "--source-anchor",
        SESSION,
    ]));
    assert!(error.contains("(unsupported_zcode_store)"), "{error}");
    let missing = cli.root.join("missing.sqlite");
    let out = cli.art(&[
        "ingest",
        "inspect",
        "zcode",
        "--file",
        missing.to_str().unwrap(),
        "--source-anchor",
        SESSION,
    ]);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["kind"], "runtime", "{error}");
    assert!(
        !cli.root.join("data/data/v1/repos").exists(),
        "nothing was written"
    );
}

/// The preview prints its diagnostics in text as well.
#[test]
fn text_output_names_what_the_import_leaves() {
    let cli = Cli::new();
    cli.start();
    let store = cli.store("store", "");
    let mut all = vec!["--data-repo", "data", "--repo", "demo"];
    all.extend([
        "ingest",
        "inspect",
        "zcode",
        "--file",
        store.as_str(),
        "--source-anchor",
        SESSION,
    ]);
    let out = Command::new(art_bin())
        .env("ART_LANG", "en")
        .current_dir(&cli.root)
        .env("ART_CONFIG", cli.root.join("config.json"))
        .args(&all)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    for line in [
        "open turns        : 1",
        "pending tools     : 3",
        "unplaced tools    : 9",
        "unreconciled turns: 3",
        "question wait ms  : [44000]",
        "redaction : PASS (0 violations)",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}
