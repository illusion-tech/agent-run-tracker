//! OpenCode session stores through the CLI: preview and import agree, a
//! replay writes nothing, ranges go to adjacent Runs, and `--finalize`
//! publishes a streaming message as it stands.
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::{Value, json};

use super::{art_bin, init_empty_repo, run_art, support, temp_dir};

/// The session of the fixture that an import selects.
const SESSION: &str = "ses_fixture_0001";

struct Cli {
    root: PathBuf,
}

impl Cli {
    fn new() -> Self {
        let root = temp_dir("opencode-cli");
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

    /// Start a Run of OpenCode CLI and give its ID and its file.
    fn start(&self) -> (String, PathBuf) {
        let started = self.json(&[
            "run",
            "start",
            "--task",
            "gh:illusion-tech/demo#1",
            "--harness",
            "anomalyco/opencode/cli",
            "--harness-version",
            "2.4.6",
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
        support::opencode_store(&self.root.join(name), more)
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
        "opencode",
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
            "events": 23,
            "requests": 11,
            "identity": {
                "source": "opencode_session_store",
                "harness_version": "2.4.6", "version_reason": null,
                "registry_version": agent_run_registry::VERSION,
                "observed_models": [{"raw_model_id": "mimo-v2.6-pro", "canonical_id": "xiaomi/mimo-v2.6-pro", "registered": true, "requests": 11}],
                "unattributed_requests": 0
            },
            "range": {"requested": {}, "unit": "message", "inclusive": true, "first_seq": 10, "last_seq": 120},
            "tools": 12,
            "child_tools": 0,
            "redaction_violations": [],
            "pending_messages": 1,
            "pending_tools": 3,
            "subagent_session": false,
            "forked_session": false,
            "copied_history": 0,
        })
    );
    let import = cli.json(&[
        "ingest",
        "opencode",
        "--file",
        &store,
        "--source-anchor",
        SESSION,
    ]);
    assert_eq!(
        import,
        json!({
            "ok": true,
            "adapter": "opencode",
            "run_id": run,
            "producer_id": import["producer_id"],
            "events_written": 23,
            "events_skipped_duplicate": 0,
            "pending_messages": 1,
            "pending_tools": 3,
            "subagent_session": false,
            "forked_session": false,
            "copied_history": 0,
        })
    );
    let replay = cli.json(&[
        "ingest",
        "opencode",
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
        (json!(0), json!(23), import["producer_id"].clone())
    );
    let out = cli.art(&["validate"]);
    assert!(out.status.success(), "{out:?}");
    // The file of the Run holds every record once, names the source of each,
    // and neither the planted text nor the session.
    let text = fs::read_to_string(&file).unwrap();
    assert_eq!(count(&text, r#""event_type":"request_completed""#), 11);
    assert_eq!(count(&text, r#""event_type":"tool_call_completed""#), 12);
    assert_eq!(
        count(
            &text,
            r#""ingest_event_id":"opencode_session_store:req:msg_fix_req_stop""#
        ),
        1
    );
    assert!(!text.contains("PLANTED-opencode-fixture"));
    assert!(!text.contains(SESSION));
}

/// A bound selects whole messages. Two adjacent Runs of one session use
/// bounds that do not overlap, and collecting either range again writes
/// nothing.
#[test]
fn ranges_go_to_adjacent_runs_and_are_collected_once() {
    let cli = Cli::new();
    let store = cli.store("store", "");
    let (first, first_file) = cli.start();
    let early = [
        "ingest",
        "opencode",
        "--file",
        store.as_str(),
        "--source-anchor",
        SESSION,
        "--run",
        first.as_str(),
        "--to-seq",
        "29",
    ];
    assert_eq!(cli.json(&early)["events_written"], 5);
    cli.end();
    let (second, second_file) = cli.start();
    let late = [
        "ingest",
        "opencode",
        "--file",
        store.as_str(),
        "--source-anchor",
        SESSION,
        "--run",
        second.as_str(),
        "--from-seq",
        "30",
    ];
    let dry = cli.json(&[&["ingest", "inspect"][..], &late[1..]].concat());
    assert_eq!(dry["range"]["requested"], json!({"from_seq": 30}));
    assert_eq!(dry["range"]["first_seq"], 30);
    assert_eq!(dry["range"]["last_seq"], 120);
    assert_eq!(dry["events"], 18);
    assert_eq!(cli.json(&late)["events_written"], dry["events"]);
    assert_eq!(cli.json(&early)["events_written"], 0);
    assert_eq!(cli.json(&late)["events_written"], 0);
    // A message and its calls fall in one Run or the other.
    let early_text = fs::read_to_string(&first_file).unwrap();
    let late_text = fs::read_to_string(&second_file).unwrap();
    assert_eq!(
        (
            count(
                &early_text,
                r#""ingest_event_id":"opencode_session_store:req:msg_fix_req_stop""#
            ),
            count(
                &early_text,
                r#""ingest_event_id":"opencode_session_store:tool:call_fix_tool_ok""#
            ),
            count(
                &late_text,
                r#""ingest_event_id":"opencode_session_store:req:msg_fix_req_stop""#
            ),
            count(
                &late_text,
                r#""ingest_event_id":"opencode_session_store:req:msg_fix_req_length""#
            ),
        ),
        (1, 1, 0, 1)
    );
    let out = cli.art(&["validate"]);
    assert!(out.status.success(), "{out:?}");
}

/// `--finalize` states that the session has stopped: a streaming message is
/// published as it stands, and what it published is what the Run keeps.
#[test]
fn finalize_publishes_a_streaming_message_as_it_stands() {
    let cli = Cli::new();
    let open = cli.store("open", "");
    let (finalized, _) = cli.start();
    let import = cli.json(&[
        "ingest",
        "opencode",
        "--file",
        open.as_str(),
        "--source-anchor",
        SESSION,
        "--finalize",
    ]);
    assert_eq!(
        (
            import["events_written"].clone(),
            import["pending_messages"].clone(),
            import["pending_tools"].clone(),
        ),
        (json!(27), json!(0), json!(0))
    );
    // The message settled: its settled content is another content under an
    // identity the Run already holds.
    let settled = cli.store("settled", support::opencode_sql("msg-settled.sql"));
    let conflict = cli.art(&[
        "ingest",
        "opencode",
        "--file",
        settled.as_str(),
        "--source-anchor",
        SESSION,
        "--run",
        finalized.as_str(),
        "--finalize",
    ]);
    let error = validation_error(conflict);
    assert!(error.contains("conflicting_record"), "{error}");
    let out = cli.art(&["validate"]);
    assert!(out.status.success(), "{out:?}");
}

/// A Run that collected a session while a message was streaming publishes
/// what the message holds once it settled: a later import of the same store
/// writes only what was pending.
#[test]
fn a_later_import_publishes_what_was_pending() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let store = cli.store("store", "");
    let first = cli.json(&[
        "ingest",
        "opencode",
        "--file",
        &store,
        "--source-anchor",
        SESSION,
    ]);
    assert_eq!(
        (
            first["events_written"].clone(),
            first["pending_messages"].clone(),
            first["pending_tools"].clone(),
        ),
        (json!(23), json!(1), json!(3))
    );
    // The message settles and its running call ends, in the same file.
    let grown = cli.store("store", support::opencode_sql("msg-settled.sql"));
    assert_eq!(grown, store);
    let later = cli.json(&[
        "ingest",
        "opencode",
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
            later["pending_messages"].clone(),
            later["pending_tools"].clone(),
        ),
        (json!(3), json!(23), json!(0), json!(1))
    );
    let again = cli.json(&[
        "ingest",
        "opencode",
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
        (json!(0), json!(26))
    );
    let out = cli.art(&["validate"]);
    assert!(out.status.success(), "{out:?}");
}

/// What the CLI refuses before any write: a store without a named session, a
/// session the store does not hold or whose engine it cannot name, a file
/// that is no OpenCode session store, and a bound that is not OpenCode's. A
/// file that cannot be opened is a runtime error.
#[test]
fn opencode_refuses_what_it_cannot_read() {
    let cli = Cli::new();
    let store = cli.store("store", "");
    let preview = |args: &[&str]| -> String {
        let mut all = vec!["ingest", "inspect", "opencode", "--file", store.as_str()];
        all.extend_from_slice(args);
        validation_error(cli.art(&all))
    };
    assert!(preview(&[]).contains("(missing_source_anchor)"));
    assert!(
        preview(&["--source-anchor", "ses_fixture_missing"]).contains("(source_anchor_mismatch)")
    );
    assert!(
        preview(&["--source-anchor", "ses_fixture_noversion"]).contains("(missing_engine_version)")
    );
    assert!(
        preview(&["--source-anchor", "ses_fixture_old"]).contains("(unsupported_engine_version)")
    );
    let steps = preview(&["--source-anchor", SESSION, "--from-step", "1"]);
    assert!(
        steps.contains("--from-seq") && steps.contains("--to-seq"),
        "{steps}"
    );
    let times = preview(&["--source-anchor", SESSION, "--since-ms", "1"]);
    assert!(
        times.contains("--from-seq") && times.contains("--to-seq"),
        "{times}"
    );

    // The message bounds of OpenCode are refused on every other source, in
    // the preview as in the import.
    let foreign = cli.art(&[
        "ingest",
        "inspect",
        "claude-code",
        "--file",
        store.as_str(),
        "--from-seq",
        "10",
    ]);
    let error = validation_error(foreign);
    assert!(error.contains("消息序号筛选仅适用于 OpenCode"), "{error}");

    let other = cli.root.join("other.sqlite");
    fs::write(&other, b"not a database").unwrap();
    let error = validation_error(cli.art(&[
        "ingest",
        "inspect",
        "opencode",
        "--file",
        other.to_str().unwrap(),
        "--source-anchor",
        SESSION,
    ]));
    assert!(error.contains("(unsupported_opencode_store)"), "{error}");
    let missing = cli.root.join("missing.db");
    let out = cli.art(&[
        "ingest",
        "inspect",
        "opencode",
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

/// A settled call without a call ID stops the preview and the import before
/// any write, and names its message; a range without that message goes in.
#[test]
fn a_settled_call_without_an_id_is_refused_before_any_write() {
    let cli = Cli::new();
    let (_, file) = cli.start();
    let before = fs::read_to_string(&file).unwrap();
    let store = cli.store(
        "store",
        "UPDATE session_part SET data = json_remove(data, '$.id') \
         WHERE message_id = 'msg_fix_req_stop' AND ordinal = 1;",
    );
    let args = [
        "ingest",
        "opencode",
        "--file",
        store.as_str(),
        "--source-anchor",
        SESSION,
    ];
    for command in [&["ingest", "inspect"][..], &["ingest"][..]] {
        let error = validation_error(cli.art(&[command, &args[1..]].concat()));
        assert!(error.contains("(invalid_opencode_row)"), "{error}");
        assert!(error.contains("`msg_fix_req_stop`（seq 10）"), "{error}");
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), before);

    let later = cli.json(&[&args[..], &["--from-seq", "20"]].concat());
    assert_eq!(later["events_written"], 20);
    let out = cli.art(&["validate"]);
    assert!(out.status.success(), "{out:?}");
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
        "opencode",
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
        "pending messages  : 1",
        "pending tools     : 3",
        "copied history    : 0",
        "redaction : PASS (0 violations)",
    ] {
        assert!(text.contains(line), "{line}\n{text}");
    }
}
