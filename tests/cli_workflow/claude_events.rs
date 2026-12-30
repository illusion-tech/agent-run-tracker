//! Claude Code session events through the CLI: preview and import agree, a
//! replay writes nothing, ranges go to adjacent Runs, and a turn is imported
//! once it has ended.
use std::fs;
use std::path::PathBuf;
use std::process::Output;

use serde_json::{Value, json};

use super::session_events::{
    OPUS, SESSION, T0, compacting, fixture, fixture_path, init, listed, page, page_before, reply,
    reply_of, result, starting, total,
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
        self.end_with("uncollected_tail");
    }

    fn end_with(&self, reason: &str) {
        self.json(&[
            "run",
            "end",
            "--status",
            "succeeded",
            "--completeness",
            "partial",
            "--gap-reason",
            reason,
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

/// The one value of `key` in a report, at whatever depth.
fn count(report: &Value, key: &str) -> u64 {
    match report {
        Value::Object(fields) => fields.get(key).map_or_else(
            || fields.values().map(|value| count(value, key)).max(),
            Value::as_u64,
        ),
        Value::Array(items) => items.iter().map(|value| count(value, key)).max(),
        _ => None,
    }
    .unwrap_or(0)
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
    let preview = cli.json(&["ingest", "inspect", "claude-code-events", "--file", path]);
    assert_eq!(
        preview,
        json!({
            "ok": true,
            "dry_run": true,
            "events": 13,
            "requests": 0,
            "request_count_known": false,
            "turn_usage_records": 8,
            "identity": {
                "source": "claude_code_session_events",
                "harness_version": "2.1.357", "version_reason": null,
                "registry_version": agent_run_registry::VERSION,
                "observed_models": [
                    {"raw_model_id": "claude-haiku-5-5", "canonical_id": "anthropic/claude-haiku-5-5", "registered": true, "requests": 0, "turn_usage_records": 1},
                    {"raw_model_id": "claude-opus-5-6", "canonical_id": "anthropic/claude-opus-5-6", "registered": true, "requests": 0, "turn_usage_records": 6},
                ],
                "unattributed_requests": 0,
                "unattributed_turn_usage_records": 1
            },
            "range": {"requested": {}, "unit": "turn", "inclusive": true, "first_turn_at_ms": T0 + 1_000, "last_turn_at_ms": T0 + 70_000, "missing_times": 0},
            "tools": 5,
            "child_tools": 0,
            "redaction_violations": [],
            "pending_requests": 1,
            "pending_tools": 1,
            "pending_tail_only": true,
            "unreconciled_turns": 1,
            "unmatched_turns": 1,
            "interrupted_turns": 0,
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
            "unreconciled_turns": 1,
            "unmatched_turns": 1,
            "interrupted_turns": 0,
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
    // The report counts what the preview counted: turns, and no requests.
    cli.end();
    let report = cli.json(&["report", "task", "gh:illusion-tech/demo#1"]);
    assert_eq!(count(&report, "turn_usage_records"), 8);
    assert_eq!(count(&report, "single_model_requests"), 0);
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
        starting(0, "r0", json!({})),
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
    let path = cli.file(&page(&listed(events.clone())));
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
    assert_eq!(cli.file(&page(&listed(events.clone()))), path);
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
    cli.file(&page(&listed(events.clone())));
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
    let error = cli.refused(&[&inspect[..], &["--turns", "--finalize"]].concat());
    assert!(error.contains("--finalize"), "{error}");
    let other = ["ingest", "inspect", "mcode", "--file", &newer, "--turns"];
    let error = cli.refused(&other);
    assert!(error.contains("--turns"), "{error}");
    assert_eq!(fs::read(&file).unwrap(), before);
}

/// The bounds and the pages of a Run come from the CLI alone, in a session
/// whose older pages are never read and could not be imported.
#[test]
fn a_run_of_a_long_session_is_imported_from_its_own_pages() {
    let cli = Cli::new();
    // Twelve turns, ten seconds apart. The second half of each is the first
    // of its page or not, as it falls.
    let mut session = vec![starting(0, "r0", json!({}))];
    for n in 1..=12_u32 {
        let (at, n64) = (i64::from(n) * 10_000, u64::from(n));
        session.extend([
            init(at + 100, "2.1.357"),
            reply(at + 500, &format!("m{n}"), [1, 10, 2], &[]),
            result(
                at + 2_000,
                &format!("r{n}"),
                [1, 10, 2, 5],
                json!({OPUS: total([n64, n64 * 10, n64 * 2, n64 * 5])}),
            ),
        ]);
    }
    let session = listed(session);
    // Follow the cursor as the Skill does, for a Run that started within the
    // ninth turn and ended within the tenth.
    let bounds = [(T0 + 91_000).to_string(), (T0 + 101_000).to_string()];
    let mut text = page_before(&session, None, 7);
    let mut pages = 1;
    let listed = loop {
        let path = cli.file(&text);
        let listed = cli.json(&[
            "ingest",
            "inspect",
            "claude-code-events",
            "--file",
            &path,
            "--turns",
            "--since-ms",
            &bounds[0],
            "--until-ms",
            &bounds[1],
        ]);
        let Some(cursor) = listed["read_before_id"].as_str() else {
            break listed;
        };
        text.push_str(&page_before(&session, Some(cursor), 7));
        pages += 1;
    };
    assert_eq!(pages, 2, "{listed}");
    crate::diagnostics::check_receipt(&["ingest", "inspect"], &["turns"], &listed);
    assert_eq!(
        listed,
        json!({
            "ok": true,
            "dry_run": true,
            "turns": [
                {"started_at_ms": T0 + 90_000, "ended_at_ms": T0 + 92_000, "refusal": null},
                {"started_at_ms": T0 + 100_000, "ended_at_ms": T0 + 102_000, "refusal": null},
            ],
            "since_ms": T0 + 80_001,
            "until_ms": T0 + 100_000,
            "read_before_id": null,
        })
    );
    let (_, file) = cli.start();
    let path = cli.file(&text);
    let import = cli.json(&[
        "ingest",
        "claude-code-events",
        "--file",
        &path,
        "--since-ms",
        &listed["since_ms"].to_string(),
        "--until-ms",
        &listed["until_ms"].to_string(),
    ]);
    assert_eq!(
        (&import["events_written"], &import["unreconciled_turns"]),
        (&json!(2), &json!(0))
    );
    let text = fs::read_to_string(&file).unwrap();
    for (id, held) in [("r8", false), ("r9", true), ("r10", true), ("r11", false)] {
        let key = format!("claude_code_session_events:turn:{id}:");
        assert_eq!(text.contains(&key), held, "{id}");
    }
    cli.validate();
}

/// The newest page of a session can lie within one long turn: it holds the
/// end of the turn and no `init`. The listing leads back to its start, and
/// only then an import takes it.
#[test]
fn a_turn_longer_than_a_page_is_imported_from_its_last_page_on() {
    let cli = Cli::new();
    let mut session = vec![
        starting(0, "r0", json!({})),
        init(10_100, "2.1.357"),
        reply(10_500, "m0", [1, 10, 2], &[]),
        result(
            12_000,
            "r1",
            [1, 10, 2, 5],
            json!({OPUS: total([1, 10, 2, 5])}),
        ),
        init(20_100, "2.1.357"),
    ];
    for n in 1..=120_i64 {
        let (message, call) = (format!("m{n}"), format!("toolu_{n}"));
        session.push(reply(20_100 + n * 10, &message, [1, 10, 2], &[&call]));
    }
    session.push(result(
        22_000,
        "r2",
        [120, 1200, 240, 600],
        json!({OPUS: total([121, 1210, 242, 605])}),
    ));
    let session = listed(session);

    let (_, file) = cli.start();
    let before = fs::read(&file).unwrap();
    let inspect = ["ingest", "inspect", "claude-code-events", "--file"];
    let since = (T0 + 21_000).to_string();
    let list = |path: &str| {
        let mut args = inspect.to_vec();
        args.extend([path, "--turns", "--since-ms", &since]);
        cli.json(&args)
    };
    // The session is read after the turn has ended.
    let newest = page_before(&session, None, 100);
    assert!(!newest.contains("\"init\""));
    let path = cli.file(&newest);
    let first = list(&path);
    assert_eq!(
        first["turns"],
        json!([{"started_at_ms": T0 + 20_000, "ended_at_ms": T0 + 22_000, "refusal": "missing_turn_baseline"}])
    );
    let cursor = first["read_before_id"].as_str().unwrap();
    // Neither the preview nor the import takes the turn from this page.
    for command in [&["ingest", "inspect"][..], &["ingest"]] {
        let args = [command, &["claude-code-events", "--file", &path]].concat();
        let error = cli.refused(&args);
        assert!(error.contains("(missing_turn_baseline)"), "{error}");
    }
    assert_eq!(fs::read(&file).unwrap(), before);

    let path = cli.file(&format!(
        "{newest}{}",
        page_before(&session, Some(cursor), 100)
    ));
    let second = list(&path);
    assert_eq!(second["turns"][0]["refusal"], Value::Null);
    assert_eq!(second["read_before_id"], Value::Null);
    let start = second["since_ms"].to_string();
    let mut args = inspect.to_vec();
    args.extend([&path, "--since-ms", &start]);
    let preview = cli.json(&args);
    assert_eq!(
        (
            &preview["turn_usage_records"],
            &preview["tools"],
            &preview["unmatched_turns"]
        ),
        (&json!(1), &json!(120), &json!(0))
    );
    args.remove(1);
    let import = cli.json(&args);
    assert_eq!(import["events_written"], 121);
    assert_eq!(cli.json(&args)["events_written"], 0);
    let text = fs::read_to_string(&file).unwrap();
    assert!(!text.contains("claude_code_session_events:turn:r1:"));
    cli.validate();
}

/// A turn whose only reply is missing from the file, on another model than
/// the one that `init` names, has one record without a model. The complete
/// file does not add a second one.
#[test]
fn a_reply_read_later_never_counts_its_turn_twice() {
    const HAIKU: &str = "claude-haiku-5-5";
    let cli = Cli::new();
    let v = [2, 10, 3, 5];
    let whole = listed(vec![
        starting(0, "r0", json!({})),
        init(10_000, "2.1.357"),
        reply(10_500, "m1", [2, 10, 3], &[]),
        result(12_000, "r1", v, json!({OPUS: total(v)})),
        init(20_000, "2.1.357"),
        reply_of(HAIKU, None, 20_500, "m2", [2, 10, 3], &["toolu_2"]),
        result(22_000, "r2", v, json!({OPUS: total(v), HAIKU: total(v)})),
    ]);
    let mut early = whole.clone();
    early.remove(5);
    let (_, file) = cli.start();
    let path = cli.file(&page(&early));
    let ingest = ["ingest", "claude-code-events", "--file", &path];
    let first = cli.json(&ingest);
    assert_eq!(
        (
            &first["events_written"],
            &first["unmatched_turns"],
            &first["unreconciled_turns"]
        ),
        (&json!(2), &json!(1), &json!(1))
    );
    let held = fs::read(&file).unwrap();
    let text = String::from_utf8(held.clone()).unwrap();
    assert!(text.contains("claude_code_session_events:turn:r1:claude-opus-5-6"));
    assert!(text.contains("claude_code_session_events:turn:r2:unknown"));

    cli.file(&page(&whole));
    let error = cli.refused(&ingest);
    assert!(error.contains("(turn_usage_conflict)"), "{error}");
    assert_eq!(fs::read(&file).unwrap(), held);
    // The same file as before still writes nothing.
    cli.file(&page(&early));
    assert_eq!(cli.json(&ingest)["events_written"], 0);
    assert_eq!(fs::read(&file).unwrap(), held);
    cli.validate();

    // Each turn counts once, also from a cache that is built again.
    cli.end_with("missing_response_records");
    let totals = || {
        let report = cli.json(&["report", "task", "gh:illusion-tech/demo#1"]);
        (
            count(&report, "observed_output_tokens"),
            count(&report, "turn_usage_records"),
        )
    };
    assert_eq!(totals(), (10, 2));
    cli.json(&["sync", "rebuild"]);
    assert_eq!(totals(), (10, 2));
}

/// A turn is one Run's, whatever its file held when it was first imported: a
/// later file adds what is new and never counts the turn again.
#[test]
fn a_file_completed_later_never_counts_a_turn_twice() {
    const HAIKU: &str = "claude-haiku-5-5";
    let cli = Cli::new();
    // A turn of two main models, and one with a subagent that the end of the
    // turn states.
    let mut spawned = result(
        22_000,
        "r2",
        [2, 10, 3, 5],
        json!({OPUS: total([4, 20, 6, 8]), HAIKU: total([5, 0, 0, 9])}),
    );
    spawned["result"]["internal_anthropic_catchall"]["subagent_stats"] = json!({"spawned": 1});
    let whole = listed(vec![
        starting(0, "r0", json!({})),
        init(10_000, "2.1.357"),
        reply(10_500, "m1", [2, 10, 3], &[]),
        reply_of(HAIKU, None, 11_000, "m2", [1, 0, 0], &[]),
        result(
            12_000,
            "r1",
            [3, 10, 3, 5],
            json!({OPUS: total([2, 10, 3, 3]), HAIKU: total([1, 0, 0, 2])}),
        ),
        init(20_000, "2.1.357"),
        reply(20_500, "m3", [2, 10, 3], &["toolu_1"]),
        reply_of(HAIKU, Some("toolu_1"), 21_000, "s1", [4, 0, 0], &[]),
        spawned,
    ]);
    let without = |at: usize| {
        let mut events = whole.clone();
        events.remove(at);
        page(&events)
    };
    let (_, file) = cli.start();
    let second_turn = (T0 + 20_000).to_string();
    let import = |raw: &str, range: [&str; 2]| {
        let path = cli.file(raw);
        ["ingest", "claude-code-events", "--file"]
            .into_iter()
            .map(str::to_owned)
            .chain([path])
            .chain(range.map(str::to_owned))
            .collect::<Vec<_>>()
    };
    let run = |args: &[String]| cli.json(&args.iter().map(String::as_str).collect::<Vec<_>>());
    let refuse =
        |args: &[String]| cli.refused(&args.iter().map(String::as_str).collect::<Vec<_>>());
    // Without the reply of the subagent, its model is unproven and left out.
    // The complete file adds it, once.
    let since = ["--since-ms", &second_turn];
    let first = run(&import(&without(7), since));
    assert_eq!(
        (&first["events_written"], &first["auxiliary_totals"]),
        (&json!(2), &json!(1))
    );
    let completed = run(&import(&page(&whole), since));
    assert_eq!(
        (&completed["events_written"], &completed["auxiliary_totals"]),
        (&json!(1), &json!(0))
    );
    assert_eq!(run(&import(&page(&whole), since))["events_written"], 0);
    // Without one of its replies, the first turn has one partial record. The
    // records by model that the complete file gives would count it again.
    let until = (T0 + 10_000).to_string();
    let until = ["--until-ms", &until];
    let partial = run(&import(&without(3), until));
    assert_eq!(
        (&partial["events_written"], &partial["unreconciled_turns"]),
        (&json!(1), &json!(1))
    );
    let before = fs::read(&file).unwrap();
    let error = refuse(&import(&page(&whole), until));
    assert!(error.contains("(turn_usage_conflict)"), "{error}");
    assert_eq!(fs::read(&file).unwrap(), before);
    // Neither turn can go to another Run, under whatever model.
    cli.end_with("missing_response_records");
    let (_, other) = cli.start();
    let before = fs::read(&other).unwrap();
    for range in [since, until] {
        let error = refuse(&import(&page(&whole), range));
        assert!(error.contains("(record_owned_by_other_run)"), "{error}");
    }
    assert_eq!(fs::read(&other).unwrap(), before);
    cli.validate();
    // The report holds what each turn states of itself, once. The usage of
    // the subagent is in the record of its model, but not proven.
    let report = cli.json(&["report", "task", "gh:illusion-tech/demo#1"]);
    assert_eq!(count(&report, "observed_output_tokens"), 5 + 5);
    assert_eq!(count(&report, "turn_usage_records"), 3);
}

/// The engine did not always list the messages of a turn. When the file lacks
/// the `init` and the reply of a turn, those of an interrupted turn just before
/// it can look like its own, also in their input. A later file that holds them
/// counts nothing again, whatever engine wrote the session.
#[test]
fn an_interrupted_turn_nearby_never_counts_the_next_one_twice() {
    const HAIKU: &str = "claude-haiku-5-5";
    for lists in [false, true] {
        let mut whole = listed(vec![
            starting(0, "r0", json!({})),
            init(29_500, "2.1.287"),
            reply(29_600, "x1", [10, 0, 0], &["toolu_x"]),
            init(30_000, "2.1.287"),
            compacting(30_200),
            reply_of(HAIKU, None, 30_500, "b1", [10, 0, 0], &["toolu_b"]),
            result(
                32_000,
                "b",
                [10, 0, 0, 1],
                json!({OPUS: total([10, 0, 0, 3]), HAIKU: total([10, 0, 0, 1])}),
            ),
        ]);
        if !lists {
            let body = &mut whole[6]["result"]["internal_anthropic_catchall"];
            body.as_object_mut().unwrap().remove("begun_message_ids");
        }
        let mut early = whole.clone();
        early.drain(3..6);
        early.insert(3, whole[4].clone());

        let cli = Cli::new();
        let (_, file) = cli.start();
        let path = cli.file(&page(&early));
        let ingest = ["ingest", "claude-code-events", "--file", &path];
        let first = cli.json(&ingest);
        assert_eq!(first["events_written"], 1);
        let held = fs::read_to_string(&file).unwrap();
        assert!(held.contains("claude_code_session_events:turn:b:unknown"));
        assert!(!held.contains("toolu_"));

        cli.file(&page(&whole));
        if lists {
            // Now the turn is known to be of another model.
            let error = cli.refused(&ingest);
            assert!(error.contains("(turn_usage_conflict)"), "{error}");
        } else {
            assert_eq!(cli.json(&ingest)["events_written"], 0);
        }
        assert_eq!(fs::read_to_string(&file).unwrap(), held);
        cli.validate();
        cli.end_with("missing_response_records");
        cli.json(&["sync", "rebuild"]);
        let report = cli.json(&["report", "task", "gh:illusion-tech/demo#1"]);
        assert_eq!(count(&report, "observed_input_tokens"), 10);
        assert_eq!(count(&report, "observed_output_tokens"), 1);
    }
}

/// Pages that an earlier listing saved can leave a gap. The bounds of a listing
/// that asks for no further page are bounds that the import takes.
#[test]
fn the_bounds_of_a_listing_are_taken_beside_an_older_page() {
    let cli = Cli::new();
    let mut session = vec![starting(0, "r0", json!({}))];
    for n in 1..=3_i64 {
        let (at, sum) = (n * 10_000, u64::try_from(n).unwrap());
        session.extend([
            init(at, "2.1.357"),
            reply(
                at + 500,
                &format!("m{n}"),
                [1, 0, 0],
                &[&format!("toolu_{n}")],
            ),
            result(
                at + 2_000,
                &format!("r{n}"),
                [1, 0, 0, 5],
                json!({OPUS: total([sum, 0, 0, sum * 5])}),
            ),
        ]);
    }
    let session = listed(session);
    let (_, file) = cli.start();
    // The first page ends with the first turn, the second begins with the end
    // of the second one, in which the Run before this one ended.
    let raw = format!("{}{}", page(&session[..4]), page_before(&session, None, 4));
    let path = cli.file(&raw);
    let events = ["claude-code-events", "--file", &path];
    let (started, previous) = ((T0 + 21_500).to_string(), (T0 + 21_000).to_string());
    let listing = [
        &["ingest", "inspect"][..],
        &events,
        &[
            "--turns",
            "--since-ms",
            &started,
            "--previous-ended-ms",
            &previous,
        ],
    ];
    let listing = cli.json(&listing.concat());
    assert_eq!(
        listing["turns"],
        json!([{"started_at_ms": T0 + 30_000, "ended_at_ms": T0 + 32_000, "refusal": null}])
    );
    assert_eq!(listing["read_before_id"], Value::Null);
    let start = listing["since_ms"].to_string();
    let bounds = ["--since-ms", &start];
    let preview = cli.json(&[&["ingest", "inspect"][..], &events, &bounds].concat());
    assert_eq!(preview["turn_usage_records"], 1);
    // A range that reaches into the gap is still refused.
    let gap = (T0 + 20_000).to_string();
    let before = fs::read(&file).unwrap();
    let error = cli.refused(&[&["ingest"][..], &events, &["--since-ms", &gap]].concat());
    assert!(error.contains("(unconnected_pages)"), "{error}");
    assert_eq!(fs::read(&file).unwrap(), before);
    let import = cli.json(&[&["ingest"][..], &events, &bounds].concat());
    assert_eq!(import["events_written"], 2);
    assert!(fs::read_to_string(&file).unwrap().contains(":turn:r3:"));
    cli.validate();
}

/// A turn in which one Run ended and the next one started goes to the first of
/// them, whichever imports first, and never keeps the other from its own turns.
#[test]
fn a_turn_of_two_runs_goes_to_the_one_in_which_it_began() {
    let turn = |n: i64| {
        let at = n * 10_000;
        let sum = u64::try_from(n).unwrap();
        [
            init(at + 100, "2.1.357"),
            reply(
                at + 500,
                &format!("m{n}"),
                [1, 0, 0],
                &[&format!("toolu_{n}")],
            ),
            result(
                at + 2_000,
                &format!("r{n}"),
                [1, 0, 0, 5],
                json!({OPUS: total([sum, 0, 0, sum * 5])}),
            ),
        ]
    };
    let mut events = vec![starting(0, "r0", json!({}))];
    events.extend((1..=3).flat_map(turn));
    let events = listed(events);
    // The first Run ended in the second turn, in which the next one started.
    let handoff = [(T0 + 21_000).to_string(), (T0 + 21_500).to_string()];
    let began = (T0 + 10_600).to_string();
    let first = ["--since-ms", &began, "--until-ms", &handoff[0]];
    let second = [
        "--since-ms",
        &handoff[1],
        "--previous-ended-ms",
        &handoff[0],
    ];
    let import = |order: [usize; 2]| {
        let cli = Cli::new();
        let path = cli.file(&page(&events));
        let runs = [(); 2].map(|()| {
            let run = cli.start();
            cli.end_with("missing_response_records");
            run
        });
        for n in order {
            let list = [
                "ingest",
                "inspect",
                "claude-code-events",
                "--file",
                &path,
                "--turns",
            ];
            let range = if n == 0 { &first } else { &second };
            let listed = cli.json(&[&list[..], range].concat());
            assert_eq!(listed["read_before_id"], Value::Null);
            let mut args = vec!["ingest", "claude-code-events", "--file", &path];
            args.extend(["--run", &runs[n].0, "--since-ms"]);
            let bounds = [&listed["since_ms"], &listed["until_ms"]].map(Value::to_string);
            args.push(&bounds[0]);
            if n == 0 {
                args.extend(["--until-ms", &bounds[1]]);
            }
            // One usage record and one tool call a turn.
            let turns = listed["turns"].as_array().unwrap().len();
            assert_eq!(turns, 2 - n);
            assert_eq!(cli.json(&args)["events_written"], turns * 2);
        }
        cli.validate();
        let report = cli.json(&["report", "task", "gh:illusion-tech/demo#1"]);
        assert_eq!(count(&report, "observed_output_tokens"), 15);
        runs.map(|(_, file)| {
            let text = fs::read_to_string(file).unwrap();
            let held = |id: &str| text.contains(&format!(":turn:{id}:"));
            ["r1", "r2", "r3"].map(held)
        })
    };
    for order in [[0, 1], [1, 0]] {
        assert_eq!(import(order), [[true, true, false], [false, false, true]]);
    }

    // The option is one of the listing alone.
    let cli = Cli::new();
    let path = cli.file(&page(&events));
    let mut args = vec!["ingest", "inspect", "claude-code-events", "--file", &path];
    args.extend(second);
    let out = cli.art(&args);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--turns"),
        "{out:?}"
    );
}

/// The text of the preview names turns where the report does.
#[test]
fn the_text_preview_counts_turns_and_lists_them() {
    let cli = Cli::new();
    let path = fixture_path();
    let path = path.to_str().unwrap();
    let text = |lang: &str, args: &[&str]| {
        let mut all = vec!["--data-repo", "data", "--repo", "demo", "--lang", lang];
        all.extend_from_slice(args);
        let out = run_art(&cli.root, &cli.root.join("config.json"), &all);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let inspect = ["ingest", "inspect", "claude-code-events", "--file", path];
    let turns = [&inspect[..], &["--turns"]].concat();
    for (lang, counted, unit, open) in [
        (
            "en",
            "turn usage records: 8",
            "(6 turn records)",
            "end open",
        ),
        (
            "zh-CN",
            "整轮用量记录      : 8",
            "（6 条整轮用量）",
            "终点 未结束",
        ),
    ] {
        let preview = text(lang, &inspect);
        assert!(preview.contains(counted), "{preview}");
        assert!(preview.contains(unit), "{preview}");
        assert!(
            !preview.contains("requests: 8") && !preview.contains("次请求"),
            "{preview}"
        );
        let listed = text(lang, &turns);
        assert!(listed.contains(open), "{listed}");
        assert!(listed.contains(&format!("{}", T0 + 1_000)), "{listed}");
    }
}

/// An auxiliary call to the model of a turn is in its running totals like the
/// compaction of the turn. No report shows it as usage that is known at least.
#[test]
fn no_report_shows_a_possible_auxiliary_call_as_a_lower_bound() {
    let cli = Cli::new();
    // The main loop used 10 tokens, the compaction 5, an auxiliary call 100.
    // The next turn has no more than its own usage, so its cost is known.
    let events = listed(vec![
        starting(0, "r0", json!({})),
        init(10_100, "2.1.357"),
        compacting(10_200),
        reply(10_500, "m1", [4, 3, 2], &[]),
        result(
            12_000,
            "r1",
            [4, 3, 2, 1],
            json!({OPUS: total([84, 13, 12, 6])}),
        ),
        init(20_100, "2.1.357"),
        reply(20_500, "m2", [2, 2, 2], &[]),
        result(
            22_000,
            "r2",
            [2, 2, 2, 1],
            json!({OPUS: total([86, 15, 14, 7])}),
        ),
        init(30_100, "2.1.357"),
        reply(30_500, "m3", [1, 1, 1], &[]),
    ]);
    let (run, file) = cli.start();
    let path = cli.file(&page(&events));
    let import = cli.json(&["ingest", "claude-code-events", "--file", &path]);
    assert_eq!(import["events_written"], 2);
    cli.end();
    cli.validate();

    // The record keeps what upstream states, apart from what is proven.
    let text = fs::read_to_string(&file).unwrap();
    let record: Value = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .find(|record: &Value| record["native_event_id"] == "r1")
        .unwrap();
    assert_eq!(record["raw_usage"]["input_tokens"], 84);
    assert_eq!(record["raw_usage"]["cost_usd"], 0.115);
    assert_eq!(record["observed_usage"]["uncached_input_tokens"], 4);
    assert_eq!(record["usage"]["output_tokens"], Value::Null);
    assert_eq!(record["cost_usd"], Value::Null);

    let task = "gh:illusion-tech/demo#1";
    let runs = ["runs", task, "--run", &run];
    let report = |args: &[&str]| cli.json(&[&["report"][..], args].concat());
    let tokens = &report(&runs)["runs"][0]["direct"]["tokens"];
    assert_eq!(tokens["exact"]["total_tokens"], Value::Null);
    assert_eq!(tokens["observed"]["total_tokens"], 17);
    let summary = report(&["task", task]);
    assert_eq!(summary["observed_input_tokens"], 15);
    assert_eq!(summary["observed_output_tokens"], 2);
    assert_eq!(summary["estimated_cost_usd"], Value::Null);
    assert_eq!(summary["observed_estimated_cost_usd"], 0.007);
    let breakdown = report(&["breakdown", task, "--by", "all"]);
    assert_eq!(breakdown["tokens"], Value::Null);
    assert_eq!(breakdown["observed_tokens"], 17);
    for by in ["role", "harness", "status", "model"] {
        let group = &breakdown["by"][by]["groups"][0];
        assert_eq!(group["observed_tokens"], 17, "{by}");
        assert_eq!(group["observed_estimated_cost_usd"], 0.007, "{by}");
    }
    // Nothing else is missing: the Run needs no action.
    let doctor = report(&["doctor"]);
    assert_eq!(doctor["completeness_gaps"], json!([]));
    let gap = doctor["lower_bound_runs"][0]["gap_reason"].as_str();
    assert!(
        gap.unwrap().contains("unseparated_turn_usage"),
        "{doctor:#}"
    );

    let shown = |format: &str, args: &[&str]| {
        let mut all = vec!["--data-repo", "data", "--repo", "demo", "report", format];
        all.extend_from_slice(args);
        let out = run_art(&cli.root, &cli.root.join("config.json"), &all);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let by_model = ["breakdown", task, "--by", "model"];
    for (format, args, known) in [
        ("--pretty", &runs[..], "≥17 total"),
        ("--pretty", &runs, "0.007 USD observed"),
        ("--pretty", &runs, "2 turn records"),
        ("--pretty", &by_model, "≥17"),
        ("--pretty", &["task", task], "15 input tokens"),
        ("--compact", &runs, "observed_total=17"),
        ("--compact", &by_model, "observed_tokens=17"),
        (
            "--compact",
            &["task", task],
            "input_tokens=15 output_tokens=2",
        ),
    ] {
        let text = shown(format, args);
        assert!(text.contains(known), "{known}: {text}");
        // What the totals grew by in the first turn, and in both.
        for sum in ["115", "122", "109", "0.115", "0.122"] {
            let mut words = text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '.'));
            assert!(words.all(|word| word != sum), "{sum}: {text}");
        }
    }
}
