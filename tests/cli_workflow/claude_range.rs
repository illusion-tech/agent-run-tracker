//! Range import of Claude Code session transcripts through the CLI.
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::registry::workflow;
use super::{init_empty_repo, run_art, temp_dir};

/// 2026-12-08T10:00:00Z.
pub(super) const T: i64 = 1_796_724_000_000;

fn record(kind: &str, uuid: &str, time: &str) -> Value {
    json!({"type": kind, "sessionId": "S", "uuid": uuid, "parentUuid": null,
           "timestamp": time, "version": "2.1.335", "entrypoint": "claude-desktop"})
}

fn api(id: &str, time: &str) -> String {
    json!({"type": "api-request", "sessionId": "S", "id": id, "timestamp": time,
           "version": "2.1.335", "params": {"model": "claude"}})
    .to_string()
}

fn reply(id: &str, request: &str, time: &str) -> String {
    let mut r = record("assistant", &format!("{id}-a"), time);
    r["requestRef"] = json!(request);
    r["message"] = json!({"id": id, "model": "claude", "stop_reason": "end_turn",
        "content": [{"type": "text", "text": "x"}],
        "usage": {"input_tokens": 7, "cache_read_input_tokens": 0,
                  "cache_creation_input_tokens": 0, "output_tokens": 5}});
    r.to_string()
}

fn progress(time: &str) -> String {
    json!({"type": "progress", "sessionId": "S", "timestamp": time, "version": "2.1.335"})
        .to_string()
}

pub(super) struct Cli {
    pub(super) root: PathBuf,
}

impl Cli {
    pub(super) fn new() -> Self {
        let root = temp_dir("claude-range");
        init_empty_repo(&root);
        super::declare_datasets(&root.join("data"));
        Self { root }
    }

    pub(super) fn art(&self, args: &[&str]) -> std::process::Output {
        let mut all = vec!["--data-repo", "data", "--repo", "demo", "--json"];
        all.extend_from_slice(args);
        run_art(&self.root, &self.root.join("config.json"), &all)
    }

    pub(super) fn json(&self, args: &[&str]) -> Value {
        let out = self.art(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    pub(super) fn start(&self) -> (String, PathBuf) {
        let started = self.json(&[
            "run",
            "start",
            "--task",
            "gh:illusion-tech/demo#1",
            "--harness",
            "anthropic/claude-code/desktop",
        ]);
        (
            started["run_id"].as_str().unwrap().to_owned(),
            started["jsonl_path"].as_str().unwrap().into(),
        )
    }

    pub(super) fn write(&self, lines: &[String]) -> String {
        let path = self.root.join("session.jsonl");
        fs::write(
            &path,
            lines.iter().map(|l| format!("{l}\n")).collect::<String>(),
        )
        .unwrap();
        path.to_str().unwrap().to_owned()
    }
}

impl Drop for Cli {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn requests(file: &Path) -> usize {
    fs::read_to_string(file)
        .unwrap()
        .lines()
        .filter(|l| l.contains(r#""event_type":"request_completed""#))
        .count()
}

#[test]
fn workflow_inherited_transcript_needs_an_explicit_range_for_the_new_session() {
    let cli = Cli::new();
    for harness in ["anthropic/claude-code/desktop", "anthropic/claude-code/cli"] {
        let rows = workflow(
            &cli.root,
            harness,
            &[],
            "inherited-history",
            "claude_code_transcript",
        );
        let row = &rows[0];
        assert_eq!(row["via"], "direct");
        assert_eq!(row["status"], "check_input");
        assert_eq!(row["requires"], json!(["own_range"]));
        assert_eq!(row["limits"], json!(["exclude_copies"]));
    }

    let (_, run_file) = cli.start();
    let parent = |line: String| {
        let mut row: Value = serde_json::from_str(&line).unwrap();
        row["sessionId"] = json!("parent");
        row.to_string()
    };
    let file = cli.write(&[
        parent(api("A-req", "2026-12-08T09:59:58Z")),
        parent(reply("A", "A-req", "2026-12-08T09:59:59Z")),
        api("B-req", "2026-12-08T10:00:00Z"),
        reply("B", "B-req", "2026-12-08T10:00:01Z"),
    ]);
    let source = ["claude-code", "--file", &file, "--finalize"];
    let inspect = ["ingest", "inspect"];
    assert_eq!(cli.json(&[&inspect[..], &source].concat())["requests"], 2);
    let since = T.to_string();
    let range = ["--since-ms", &since];
    let preview = cli.json(&[&inspect[..], &source, &range].concat());
    assert_eq!(preview["requests"], 1);
    assert_eq!(preview["range"]["first_request_at_ms"], T);
    cli.json(&[&["ingest"][..], &source, &range].concat());
    assert_eq!(requests(&run_file), 1);
}

#[test]
fn versions_and_starts_follow_only_the_selected_requests() {
    let cli = Cli::new();
    let file = cli.write(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:02.000Z").replace("2.1.335", "2.1.336"),
        api("B-req", "2026-12-08T10:00:03.000Z"),
        reply("B", "B-req", "2026-12-08T10:00:04.000Z"),
        progress("2026-12-08T10:00:05.000Z"),
    ]);
    let args = ["ingest", "inspect", "claude-code", "--file", &file];
    let both = cli.json(&args);
    assert_eq!(both["identity"]["harness_version"], Value::Null);
    assert_eq!(both["identity"]["version_reason"], "conflict");
    let later = cli.json(&[&args[..], &["--since-ms", &T.to_string()]].concat());
    assert_eq!(later["identity"]["harness_version"], "2.1.335");
    assert_eq!(later["range"]["first_request_at_ms"], T + 3000);
    assert_eq!(later["range"]["last_request_at_ms"], T + 3000);
}

/// A range of an ended Run is collected again with `--run`, while another
/// Run is active, and the active Run's file stays as it was.
#[test]
fn an_ended_run_is_collected_again_by_run_while_another_is_active() {
    let cli = Cli::new();
    let early = (T - 1).to_string();
    let late = T.to_string();
    let (a, a_file) = cli.start();
    let file = cli.write(&[api("A-req", "2026-12-08T09:59:58.000Z")]);
    let first = cli.json(&[
        "ingest",
        "claude-code",
        "--file",
        &file,
        "--until-ms",
        &early,
    ]);
    // Each import writes its coverage proof beside the records it publishes.
    assert_eq!(
        (
            first["events_written"].clone(),
            first["pending_requests"].clone()
        ),
        (json!(1), json!(1))
    );
    cli.json(&[
        "run",
        "end",
        "--status",
        "succeeded",
        "--completeness",
        "partial",
        "--gap-reason",
        "missing_response_records",
    ]);
    let (_, b_file) = cli.start();
    let file = cli.write(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:02.000Z"),
        api("B-req", "2026-12-08T10:00:03.000Z"),
        reply("B", "B-req", "2026-12-08T10:00:04.000Z"),
        progress("2026-12-08T10:00:05.000Z"),
    ]);
    let b = cli.json(&[
        "ingest",
        "claude-code",
        "--file",
        &file,
        "--since-ms",
        &late,
    ]);
    assert_eq!(b["events_written"], 2);
    let before = fs::read(&b_file).unwrap();
    let again = cli.json(&[
        "ingest",
        "claude-code",
        "--file",
        &file,
        "--run",
        &a,
        "--until-ms",
        &early,
    ]);
    // The request, and a proof that states it published, not pending.
    assert_eq!(
        (
            again["events_written"].clone(),
            again["pending_requests"].clone()
        ),
        (json!(2), json!(0))
    );
    assert_eq!(fs::read(&b_file).unwrap(), before);
    assert_eq!((requests(&a_file), requests(&b_file)), (1, 1));
}

/// Preview and import give the same records and pending counts for a range;
/// step bounds are Antigravity's.
#[test]
fn preview_and_import_agree_on_a_range() {
    let cli = Cli::new();
    cli.start();
    let file = cli.write(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:02.000Z"),
        api("B-req", "2026-12-08T10:00:03.000Z"),
    ]);
    let late = T.to_string();
    let range = ["--file", file.as_str(), "--since-ms", late.as_str()];
    let preview = cli.json(&[&["ingest", "inspect", "claude-code"][..], &range].concat());
    assert_eq!(preview["range"]["first_request_at_ms"], Value::Null);
    assert_eq!(preview["identity"]["observed_models"], json!([]));
    assert_eq!(
        (
            preview["requests"].clone(),
            preview["pending_requests"].clone(),
            preview["pending_tools"].clone()
        ),
        (json!(0), json!(1), json!(0))
    );
    let import = cli.json(&[&["ingest", "claude-code"][..], &range].concat());
    // Only the coverage proof: the request is pending.
    assert_eq!(
        (
            import["events_written"].clone(),
            import["pending_requests"].clone()
        ),
        (json!(1), json!(1))
    );
    // A bound after every record selects nothing.
    let after = (T + 3_600_000).to_string();
    let none = cli.json(&[
        "ingest",
        "inspect",
        "claude-code",
        "--file",
        &file,
        "--since-ms",
        &after,
    ]);
    assert_eq!(
        (none["requests"].clone(), none["pending_requests"].clone()),
        (json!(0), json!(0))
    );
    // The preview reports the records it would publish, never a proof.
    assert_eq!(none["events"], 0);
    assert_eq!(preview["events"], 0);
    let steps = cli.art(&[
        "ingest",
        "inspect",
        "claude-code",
        "--file",
        &file,
        "--from-step",
        "1",
    ]);
    assert!(!steps.status.success());
    assert!(
        String::from_utf8_lossy(&steps.stderr).contains("--since-ms"),
        "{steps:?}"
    );
}

#[test]
fn compact_calls_follow_sent_across_end_of_run_replay_and_rebuild() {
    let cli = Cli::new();
    let (id, log) = cli.start();
    let calls = include_str!("../fixtures/claude-compact.jsonl.record");
    let file = cli.root.join("calls.jsonl.record");
    fs::write(&file, calls.lines().next().unwrap()).unwrap();
    let start = "1797465600000";
    let bounds = ["--since-ms", start, "--until-ms", start];
    let preview = [
        "ingest",
        "inspect",
        "claude-code",
        "--file",
        file.to_str().unwrap(),
    ];
    let ingest = [
        "ingest",
        "claude-code",
        "--run",
        &id,
        "--file",
        file.to_str().unwrap(),
    ];
    for args in [&preview[..], &ingest[..]] {
        let pending = cli.json(&[args, &bounds, &["--finalize"]].concat());
        assert_eq!(pending["pending_requests"], 1);
    }
    assert_eq!(requests(&log), 0);
    cli.json(&[
        "run",
        "end",
        "--status",
        "succeeded",
        "--completeness",
        "partial",
        "--gap-reason",
        "missing_response_records",
    ]);
    fs::write(&file, calls).unwrap();
    let report = cli.json(&[&preview[..], &bounds].concat());
    assert_eq!(report["requests"], 1);
    assert_eq!(report["pending_requests"], 0);
    assert_eq!(
        report["range"]["first_request_at_ms"],
        1_797_465_600_000_i64
    );
    assert_eq!(
        report["range"]["last_request_at_ms"],
        report["range"]["first_request_at_ms"]
    );
    assert_eq!(report["identity"]["harness_version"], "2.1.347");
    assert_eq!(
        report["identity"]["observed_models"][0]["raw_model_id"],
        "claude-fable-5-2"
    );
    let later = cli.json(&[&preview[..], &["--since-ms", "1797465600001"]].concat());
    assert_eq!(later["requests"], 0);
    assert_eq!(later["pending_requests"], 0);
    let write = [&ingest[..], &bounds].concat();
    // The call, and a proof that it is published rather than pending.
    assert_eq!(cli.json(&write)["events_written"], 2);
    assert_eq!(requests(&log), 1);
    let before = fs::read(&log).unwrap();
    assert_eq!(cli.json(&write)["events_written"], 0);
    // A copy under another name, imported with the same bounds, is the same
    // import: no record is new.
    let copy = cli.root.join("renamed.jsonl");
    fs::copy(&file, &copy).unwrap();
    let replay = cli.json(
        &[
            &[
                "ingest",
                "claude-code",
                "--file",
                copy.to_str().unwrap(),
                "--run",
                &id,
            ][..],
            &bounds,
        ]
        .concat(),
    );
    assert_eq!(replay["events_written"], 0);
    cli.json(&["validate"]);
    cli.json(&["sync", "rebuild"]);
    assert_eq!(fs::read(&log).unwrap(), before);
}

#[test]
fn a_bad_compaction_fails_before_writes_and_localizes_only_safe_details() {
    let cli = Cli::new();
    let (_, log) = cli.start();
    let calls = include_str!("../fixtures/claude-compact.jsonl.record");
    let mut bad: Value = serde_json::from_str(calls.lines().next().unwrap()).unwrap();
    bad["uuid"] = json!("another");
    bad["attachment"]["source"] = json!("PRIVATE");
    let file = cli.write(&[calls.trim_end().to_owned(), bad.to_string()]);
    let before = fs::read(&log).unwrap();
    let mut errors = Vec::new();
    for lang in ["en", "zh-CN"] {
        let preview = [
            "--lang",
            lang,
            "ingest",
            "inspect",
            "claude-code",
            "--file",
            &file,
        ];
        let import = ["--lang", lang, "ingest", "claude-code", "--file", &file];
        for args in [&preview[..], &import[..]] {
            let out = cli.art(args);
            assert_eq!(out.status.code(), Some(2));
            assert!(out.stdout.is_empty());
            let err: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert!(
                err["error"]
                    .as_str()
                    .unwrap()
                    .contains("unsupported_model_call_source")
            );
            assert!(!err.to_string().contains("PRIVATE"));
            errors.push(err);
        }
        let out = run_art(&cli.root, &cli.root.join("config.json"), &preview);
        assert_eq!(out.status.code(), Some(2));
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            err.contains(if lang == "en" {
                "byte offset"
            } else {
                "字节偏移"
            }),
            "{err}"
        );
        assert!(err.contains("source=compact") && !err.contains("PRIVATE"));
    }
    assert!(errors.windows(2).all(|pair| pair[0] == pair[1]));
    assert_eq!(fs::read(log).unwrap(), before);
}

fn tool_reply(id: &str, request: &str, time: &str, tool: &str) -> String {
    let mut r: Value = serde_json::from_str(&reply(id, request, time)).unwrap();
    r["message"]["content"] = json!([{"type": "tool_use", "id": tool, "name": "Read",
                                      "input": {}}]);
    r.to_string()
}

fn tool_result(tool: &str, time: &str) -> String {
    let mut r = record("user", &format!("{tool}-r"), time);
    r["message"] = json!({"content": [{"type": "tool_result", "tool_use_id": tool,
                                       "content": "x"}]});
    r.to_string()
}

impl Cli {
    fn end(&self, completeness: &str, reason: Option<&str>) -> std::process::Output {
        let mut args = vec![
            "run",
            "end",
            "--status",
            "succeeded",
            "--completeness",
            completeness,
        ];
        if let Some(reason) = reason {
            args.extend(["--gap-reason", reason]);
        }
        self.art(&args)
    }

    pub(super) fn ingest(&self, file: &str, until: Option<i64>) -> Value {
        let until = until.map(|t| t.to_string());
        let mut args = vec!["ingest", "claude-code", "--file", file];
        if let Some(until) = &until {
            args.extend(["--until-ms", until]);
        }
        self.json(&args)
    }

    pub(super) fn pending_record(&self, run: &str) -> PathBuf {
        self.root
            .join(".git/art/pending")
            .join(format!("{run}.json"))
    }

    fn doctor_ids(&self, key: &str) -> Vec<String> {
        self.json(&["report", "doctor"])[key]
            .as_array()
            .unwrap()
            .iter()
            .map(|gap| gap["run_id"].as_str().unwrap().to_owned())
            .collect()
    }
}

/// The coverage proofs of main transcripts in a Run file.
fn main_proofs(run_file: &Path) -> Vec<Value> {
    fs::read_to_string(run_file)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["event_type"] == "transcript_coverage" && event["file"] == "main")
        .collect()
}

/// A session ID that names a path.
const SESSION: &str = "00000000-0000-4000-8000-0000000000aa";

/// Records of a session as the harness writes it: a session ID of hex
/// digits, records that name the working directory, and an engine that
/// writes the compaction log.
fn at_home(lines: &[String]) -> Vec<String> {
    lines
        .iter()
        .map(|line| {
            let mut value: Value = serde_json::from_str(line).unwrap();
            value["sessionId"] = json!(SESSION);
            if value.get("uuid").is_some() {
                value["cwd"] = json!("/work/repo");
            }
            value.to_string().replace("2.1.335", "2.1.353")
        })
        .collect()
}

fn refused(out: &std::process::Output, code: &str) {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(error_of(out)["code"], code, "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(code),
        "{out:?}"
    );
}

/// A Run that imports its own session leaves the request that runs the
/// import pending. `run end` accepts `uncollected_tail` only on confirmed
/// records of the file's current content in which everything pending is the
/// tail, records it with `missing_response_records`, and doctor counts the
/// Run apart from the gaps.
#[test]
fn uncollected_tail_is_checked_against_current_evidence() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let mut lines = vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
    ];
    let file = cli.write(&lines);
    let tail = cli.ingest(&file, None);
    assert_eq!(
        (&tail["pending_requests"], &tail["pending_tail_only"]),
        (&json!(1), &json!(true))
    );
    // Only with partial, whatever the records say.
    refused(
        &cli.end("complete", Some("uncollected_tail")),
        "uncollected_tail_not_partial",
    );
    // The file grows: B runs a tool that has no result, and C follows. A
    // range that stops before C reads the new content, so the whole-file
    // record of the old content no longer proves the tail.
    lines.push(tool_reply("B", "B-req", "2026-12-08T10:00:03.000Z", "U"));
    lines.push(progress("2026-12-08T10:00:03.500Z"));
    lines.push(api("C-req", "2026-12-08T10:00:04.000Z"));
    lines.push(reply("C", "C-req", "2026-12-08T10:00:05.000Z"));
    lines.push(progress("2026-12-08T10:00:06.000Z"));
    let file = cli.write(&lines);
    let early = cli.ingest(&file, Some(T + 3_000));
    assert_eq!(
        (&early["pending_tools"], &early["pending_tail_only"]),
        (&json!(1), &json!(false))
    );
    refused(
        &cli.end("partial", Some("uncollected_tail")),
        "uncollected_tail_unconfirmed",
    );
    // Importing the whole file again shows B's tool in the middle.
    cli.ingest(&file, None);
    refused(
        &cli.end("partial", Some("uncollected_tail")),
        "uncollected_tail_not_tail",
    );
    // B's tool gets its result and D is in flight: both ranges, imported
    // again at that content, leave only D, the tail.
    lines.push(tool_result("U", "2026-12-08T10:00:06.500Z"));
    lines.push(api("D-req", "2026-12-08T10:00:07.000Z"));
    let file = cli.write(&lines);
    cli.ingest(&file, None);
    refused(
        &cli.end("partial", Some("uncollected_tail")),
        "uncollected_tail_unconfirmed",
    );
    let again = cli.ingest(&file, Some(T + 3_000));
    assert_eq!(again["pending_tools"], json!(0));
    let ended = cli.end("partial", Some("uncollected_tail"));
    assert!(ended.status.success(), "{ended:?}");
    assert!(!cli.pending_record(&run).exists());
    let end = fs::read_to_string(&run_file).unwrap();
    assert!(end.contains(r#""gap_reason":"missing_response_records,uncollected_tail""#));
    // Doctor counts the Run apart from the gaps, and the summary too.
    assert_eq!(cli.doctor_ids("lower_bound_runs"), vec![run.clone()]);
    assert!(cli.doctor_ids("completeness_gaps").is_empty());
    let summary = cli.json(&["report", "summary"]);
    assert_eq!(summary["lower_bound_runs"], json!(1));
    // A later collection of the ended Run keeps no local record.
    let late = cli.json(&["ingest", "claude-code", "--file", &file, "--run", &run]);
    assert_eq!(late["ok"], json!(true));
    assert!(!cli.pending_record(&run).exists());
}

#[test]
fn tail_with_a_pending_tool_preserves_both_gaps() {
    for reason in [
        "uncollected_tail",
        "uncollected_tail,pending_tool_result",
        "missing_response_records",
    ] {
        let cli = Cli::new();
        cli.start();
        let file = cli.write(&[
            api("A-req", "2026-12-08T10:00:00.000Z"),
            tool_reply("A", "A-req", "2026-12-08T10:00:01.000Z", "T"),
            tool_result("T", "2026-12-08T10:00:02.000Z"),
            api("B-req", "2026-12-08T10:00:03.000Z"),
            tool_reply("B", "B-req", "2026-12-08T10:00:04.000Z", "U"),
        ]);
        let tail = cli.ingest(&file, None);
        assert_eq!(tail["pending_requests"], 1);
        assert_eq!(tail["pending_tools"], 1);
        assert_eq!(tail["pending_tail_only"], true);
        let end = cli.end("partial", Some(reason));
        assert!(end.status.success(), "{end:?}");
        cli.json(&["validate"]);
        cli.json(&["sync", "rebuild"]);
        let task = cli.json(&["report", "task", "gh:illusion-tech/demo#1"]);
        let reasons = &task["runs"][0]["end_declaration"]["gap_reason"];
        let expected = if reason.starts_with("uncollected_tail") {
            "missing_response_records,uncollected_tail,pending_tool_result"
        } else {
            "missing_response_records,pending_tool_result"
        };
        assert_eq!(reasons, expected);
        for (key, value) in [
            ("tool_results", 1),
            ("tool_active_time_ms", 1000),
            ("tool_cumulative_time_ms", 1000),
        ] {
            let m = &task["metric_coverage"][key];
            assert_eq!(m["state"], "lower_bound");
            assert_eq!(m["value"], value);
            assert_eq!(m["reasons"]["pending_tool_result"], 1);
        }
    }
}

#[test]
fn confirmed_tool_only_ranges_allow_a_distinct_end_without_model_loss() {
    for defer in [false, true] {
        let cli = Cli::new();
        let (run, _) = cli.start();
        let file = cli.write(&[
            api("A-req", "2026-12-08T09:59:58.000Z"),
            tool_reply("A", "A-req", "2026-12-08T10:00:00.000Z", "T"),
            progress("2026-12-08T10:00:01.000Z"),
            api("B-req", "2026-12-08T10:00:02.000Z"),
            reply("B", "B-req", "2026-12-08T10:00:03.000Z"),
            progress("2026-12-08T10:00:04.000Z"),
        ]);
        let imported = cli.ingest(&file, None);
        assert_eq!(imported["pending_requests"], 0);
        assert_eq!(imported["pending_tools"], 1);
        let task = || cli.json(&["report", "task", "gh:illusion-tech/demo#1"]);
        let before = task();
        let reason = if defer {
            assert!(cli.defer(&[]).status.success());
            let done = cli.json(&["run", "finalize", "--run", &run, "--allow-partial"]);
            assert_eq!(done["gap_reason"], "missing_tool_result");
            "missing_tool_result"
        } else {
            refused(&cli.end("complete", None), "pending_units_at_end");
            let done = cli.end("partial", Some("pending_tool_result"));
            assert!(done.status.success(), "{done:?}");
            "pending_tool_result"
        };
        cli.json(&["validate"]);
        cli.json(&["sync", "rebuild"]);
        let report = task();
        assert_eq!(report["runs"][0]["end_declaration"]["gap_reason"], reason);
        assert_eq!(
            report["metric_coverage"]["tool_results"]["state"],
            "unknown"
        );
        assert_eq!(
            report["metric_coverage"]["total_tokens"],
            before["metric_coverage"]["total_tokens"]
        );
        assert_eq!(report["metric_coverage"]["total_tokens"]["value"], 24);
        assert!(
            !report["runs"][0]["gap_reason"]
                .to_string()
                .contains("missing_response_records")
        );
    }
}

#[test]
fn a_tool_reason_cannot_release_a_pending_request() {
    let cli = Cli::new();
    cli.start();
    let path = cli.write(&[api("A-req", "2026-12-08T09:59:58.000Z")]);
    assert_eq!(cli.ingest(&path, None)["pending_requests"], 1);
    for reason in ["pending_tool_result", "unresolved_tool_results"] {
        refused(&cli.end("partial", Some(reason)), "pending_units_at_end");
    }
}

/// Units known to be pending in the middle rule out `complete`, so the gap
/// they leave stays among the gaps in doctor.
#[test]
fn known_pending_units_rule_out_complete() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let file = cli.write(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        tool_reply("A", "A-req", "2026-12-08T10:00:00.000Z", "T"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
        reply("B", "B-req", "2026-12-08T10:00:03.000Z"),
        progress("2026-12-08T10:00:04.000Z"),
    ]);
    let middle = cli.ingest(&file, None);
    assert_eq!(
        (&middle["pending_tools"], &middle["pending_tail_only"]),
        (&json!(1), &json!(false))
    );
    refused(&cli.end("complete", None), "pending_units_at_end");
    refused(
        &cli.end("unknown", Some("missing_response_records")),
        "pending_units_at_end",
    );
    refused(
        &cli.end("partial", Some("uncertain_run_boundary")),
        "pending_units_at_end",
    );
    let ended = cli.end("partial", Some("missing_response_records"));
    assert!(ended.status.success(), "{ended:?}");
    let current = cli.json(&["report", "task", "gh:illusion-tech/demo#1"]);
    assert_eq!(
        current["runs"][0]["end_declaration"]["gap_reason"],
        "missing_response_records,pending_tool_result"
    );
    assert_eq!(
        current["metric_coverage"]["total_tokens"]["state"],
        "lower_bound"
    );
    assert_eq!(
        current["metric_coverage"]["tool_results"]["reasons"]["pending_tool_result"],
        1
    );
    assert_eq!(cli.doctor_ids("completeness_gaps"), vec![run]);
    assert!(cli.doctor_ids("lower_bound_runs").is_empty());
}

/// A record that cannot be written before the commit stops the import, and
/// one whose counts were never stored is no evidence.
#[test]
fn unconfirmed_records_are_no_evidence() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.write(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
    ]);
    let before = fs::read_to_string(&run_file).unwrap();
    let lock = cli
        .root
        .join(".git/art/pending")
        .join(format!("{run}.lock"));
    fs::create_dir_all(lock.parent().unwrap()).unwrap();
    // Another process holds the lock of the record.
    let holder = fs::File::create(&lock).unwrap();
    holder.lock().unwrap();
    let held = cli.art(&["ingest", "claude-code", "--file", &file]);
    assert!(!held.status.success(), "{held:?}");
    assert_eq!(error_of(&held)["code"], "lock_held");
    assert_eq!(error_of(&held)["retry"], "wait");
    assert_eq!(fs::read_to_string(&run_file).unwrap(), before);
    // A lock file that its holder left behind, as after a crash, holds
    // nothing.
    drop(holder);
    assert!(lock.exists());
    // The import commits but its counts are lost, as after a failed write.
    cli.ingest(&file, None);
    let record = cli.pending_record(&run);
    let text = fs::read_to_string(&record).unwrap();
    fs::write(&record, text.replace(r#""confirmed""#, r#""unconfirmed""#)).unwrap();
    refused(
        &cli.end("partial", Some("uncollected_tail")),
        "uncollected_tail_unconfirmed",
    );
    refused(&cli.end("complete", None), "pending_units_at_end");
    let ended = cli.end("partial", Some("missing_response_records"));
    assert!(ended.status.success(), "{ended:?}");
}

/// Without a recorded import, or when nothing is pending, the reason is
/// refused.
#[test]
fn uncollected_tail_needs_a_pending_tail() {
    let cli = Cli::new();
    cli.start();
    refused(
        &cli.end("partial", Some("uncollected_tail")),
        "uncollected_tail_unrecorded",
    );
    let file = cli.write(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
    ]);
    cli.ingest(&file, None);
    refused(
        &cli.end("partial", Some("uncollected_tail")),
        "uncollected_tail_nothing_pending",
    );
}

/// The arguments are checked first, then the Run, and the records last:
/// a missing Run or an invalid ID is reported as such, not as a missing
/// record.
#[test]
fn run_end_checks_the_run_before_its_records() {
    let cli = Cli::new();
    let no_run = cli.end("partial", Some("uncollected_tail"));
    assert_eq!(no_run.status.code(), Some(1), "{no_run:?}");
    let error: Value = serde_json::from_slice(&no_run.stderr).unwrap();
    assert!(
        error["error"].as_str().unwrap().contains("没有活动 Run"),
        "{error}"
    );
    let bad_id = cli.art(&[
        "run",
        "end",
        "--status",
        "succeeded",
        "--completeness",
        "partial",
        "--gap-reason",
        "uncollected_tail",
        "--run",
        "not-a-run",
    ]);
    assert_eq!(bad_id.status.code(), Some(2), "{bad_id:?}");
    // Outside a Git working tree the arguments are still checked first.
    let outside = temp_dir("claude-range-outside");
    let out = run_art(
        &outside,
        &cli.root.join("config.json"),
        &[
            "--json",
            "run",
            "end",
            "--status",
            "succeeded",
            "--gap-reason",
            "uncollected_tail",
        ],
    );
    refused(&out, "uncollected_tail_not_partial");
    let _ = fs::remove_dir_all(&outside);
}

/// A Run ended from another worktree leaves this worktree's record until
/// its pointer is cleared here.
#[test]
fn clearing_an_ended_pointer_removes_the_record() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let file = cli.write(&[api("A-req", "2026-12-08T09:59:58.000Z")]);
    cli.ingest(&file, None);
    assert!(cli.pending_record(&run).exists());
    let other = temp_dir("claude-range-other");
    init_empty_repo(&other);
    let data = cli.root.join("data");
    let ended = run_art(
        &other,
        &cli.root.join("config.json"),
        &[
            "--data-repo",
            data.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "run",
            "end",
            "--status",
            "succeeded",
            "--completeness",
            "partial",
            "--gap-reason",
            "missing_response_records",
            "--run",
            &run,
            "--year-month",
            "2026-12",
        ],
    );
    assert!(ended.status.success(), "{ended:?}");
    assert!(cli.pending_record(&run).exists());
    let cleared = cli.json(&["run", "clear-ended", &run]);
    assert_eq!(cleared["ok"], json!(true));
    assert!(!cli.pending_record(&run).exists());
    let _ = fs::remove_dir_all(&other);
}

/// A main transcript states that its session made no compaction call only
/// where the harness wrote it. A backup in a directory of the same name,
/// without the compaction log, cannot tell.
#[test]
fn a_backup_in_a_directory_of_the_same_name_tells_nothing_of_compaction() {
    let cli = Cli::new();
    let (_, run_file) = cli.start();
    let lines = at_home(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
    ]);
    let content: String = lines.iter().map(|line| format!("{line}\n")).collect();
    let file = format!("{SESSION}.jsonl");
    let backup = cli.root.join("backup").join("-work-repo");
    let native = cli
        .root
        .join(".claude-config")
        .join("projects")
        .join("-work-repo");
    for dir in [&backup, &native] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(&file), &content).unwrap();
    }
    let calls = || -> Vec<Value> {
        main_proofs(&run_file)
            .iter()
            .map(|proof| proof["compaction_calls"].clone())
            .collect()
    };
    cli.ingest(backup.join(&file).to_str().unwrap(), None);
    assert_eq!(calls(), vec![Value::Null]);
    cli.ingest(native.join(&file).to_str().unwrap(), None);
    assert_eq!(calls(), vec![Value::Null, json!([])]);
    // A compaction log there that is valid JSON but no transcript: an
    // import refuses it, and the proof cannot tell the session's calls.
    let log = native
        .join(SESSION)
        .join("subagents")
        .join("model-calls")
        .join("calls.jsonl.record");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, "{}\n").unwrap();
    refused(
        &cli.art(&["ingest", "claude-code", "--file", log.to_str().unwrap()]),
        "unsupported_claude_code_log",
    );
    fs::write(
        native.join(&file),
        format!("{content}{}\n", progress("2026-12-08T10:00:02.000Z")),
    )
    .unwrap();
    cli.ingest(native.join(&file).to_str().unwrap(), None);
    assert_eq!(calls(), vec![Value::Null, json!([]), Value::Null]);
}

/// The session's transcript where the harness writes it.
fn native_file(cli: &Cli, lines: &[String]) -> PathBuf {
    let dir = cli
        .root
        .join(".claude-config")
        .join("projects")
        .join("-work-repo");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{SESSION}.jsonl"));
    let content: String = at_home(lines)
        .iter()
        .map(|line| format!("{line}\n"))
        .collect();
    fs::write(&path, content).unwrap();
    path
}

/// An answered compaction call for the segment that record `first` starts,
/// as the session's compaction log holds it.
fn compaction_call(first: &str, sent: &str, came: &str) -> [Value; 2] {
    let call = |uuid: &str, parent: Value, at: &str, side: &str, body: Value| {
        let mut call = json!({"parentUuid": parent, "isSidechain": true, "agentId": "model-calls",
            "type": "attachment", "uuid": uuid, "timestamp": at, "sessionId": SESSION,
            "version": "2.1.353", "attachment": {"type": "model_call", "source": "compact"}});
        call["attachment"][side] = body;
        call
    };
    [
        call(
            "c-sent",
            Value::Null,
            sent,
            "sent",
            json!({"model": "claude", "output_config": {"effort": "low"},
                "from": {"runs": [{"first": first, "last": first, "count": 1}], "edited": []}}),
        ),
        call(
            "c-came",
            json!("c-sent"),
            came,
            "came",
            json!({"requestId": "C-req", "isAborted": false, "isAnswered": true,
                "stop_reason": "end_turn", "usage": {"input_tokens": 1,
                    "cache_creation_input_tokens": 0, "cache_read_input_tokens": 2,
                    "output_tokens": 3}}),
        ),
    ]
}

/// Imports of one file with two upper bounds, or with one and none, close
/// to the same range at the cutoff: `finalize` reads it once and replaces
/// each of them, and the Run is complete.
#[test]
fn finalize_replaces_each_bound_a_range_was_imported_with() {
    for bounds in [[Some(T + 5_000), Some(T + 6_000)], [None, Some(T + 5_000)]] {
        let cli = Cli::new();
        let (run, run_file) = cli.start();
        let mut lines = vec![
            api("A-req", "2026-12-08T09:59:58.000Z"),
            reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
            progress("2026-12-08T10:00:01.000Z"),
            api("B-req", "2026-12-08T10:00:03.000Z"),
        ];
        let file = native_file(&cli, &lines);
        let file = file.to_str().unwrap();
        for until in bounds {
            cli.ingest(file, until);
        }
        let until = (T + 2_500).to_string();
        assert!(cli.defer(&["--until-ms", &until]).status.success());
        let record: Value =
            serde_json::from_str(&fs::read_to_string(cli.deferred_record(&run)).unwrap()).unwrap();
        assert_eq!(
            (
                &record["imports"].as_array().map(Vec::len),
                &record["imports"][0]["imported_until_ms"]
            ),
            (&Some(1), &json!(bounds))
        );
        lines.push(reply("B", "B-req", "2026-12-08T10:00:03.500Z"));
        lines.push(progress("2026-12-08T10:00:04.000Z"));
        native_file(&cli, &lines);
        let closed = cli.json(&["run", "finalize", "--run", &run]);
        assert_eq!(closed["completeness"], json!("complete"));
        let mut replaced: Vec<_> = main_proofs(&run_file)
            .iter()
            .filter(|proof| proof["cutoff"] == json!(true))
            .map(|proof| proof["replaces_until_ms"].as_i64())
            .collect();
        replaced.sort_unstable();
        assert_eq!(replaced, bounds);
        let complete = (json!([]), json!([]), json!(1));
        assert_eq!(cli.coverage(), complete, "{bounds:?}");
        cli.json(&["sync", "rebuild"]);
        assert_eq!(cli.coverage(), complete, "{bounds:?}");
    }
}

/// A compaction log that the import before the deferral read, and that is
/// gone when `finalize` reads the range again, tells nothing: the log only
/// grows, so a call the Run saw in it is never denied by a missing file.
#[test]
fn finalize_cannot_take_a_moved_log_for_no_call() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let mut lines = vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
    ];
    let file = native_file(&cli, &lines);
    let sent = json!({"parentUuid": null, "isSidechain": true, "agentId": "model-calls",
        "type": "attachment", "uuid": "c-sent", "timestamp": "2026-12-08T10:00:01.500Z",
        "sessionId": SESSION, "version": "2.1.353",
        "attachment": {"type": "model_call", "source": "compact", "sent": {
            "model": "claude", "output_config": {"effort": "low"},
            "from": {"runs": [{"first": "A-a", "last": "A-a", "count": 1}], "edited": []}}}});
    let log = file
        .parent()
        .unwrap()
        .join(SESSION)
        .join("subagents")
        .join("model-calls")
        .join("calls.jsonl.record");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, format!("{sent}\n")).unwrap();
    cli.ingest(file.to_str().unwrap(), None);
    let until = (T + 2_500).to_string();
    assert!(cli.defer(&["--until-ms", &until]).status.success());
    fs::remove_file(&log).unwrap();
    lines.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
    lines.push(progress("2026-12-08T10:00:03.500Z"));
    native_file(&cli, &lines);
    cli.json(&["run", "finalize", "--run", &run]);
    let calls: Vec<_> = main_proofs(&run_file)
        .iter()
        .map(|proof| (proof["cutoff"].clone(), proof["compaction_calls"].clone()))
        .map(|(cutoff, calls)| (cutoff, calls.as_array().map(Vec::len)))
        .collect();
    assert_eq!(calls, vec![(json!(false), Some(1)), (json!(true), None)]);
    // The call the Run saw is not denied: the Run keeps its lower bound.
    let unproven = |cli: &Cli| {
        let (lower, _, complete) = cli.coverage();
        (lower[0]["coverage_checks"].clone(), complete)
    };
    let expected = (json!(["compaction_unproven"]), json!(0));
    assert_eq!(unproven(&cli), expected);
    cli.json(&["sync", "rebuild"]);
    assert_eq!(unproven(&cli), expected);
}

/// The log that was gone when `finalize` read the range is back: importing
/// the transcript again up to the cutoff, and the log with its call, into
/// the ended Run settles what `finalize` could not tell, whether the range
/// had no upper bound before the deferral or already the cutoff's. The
/// transcript alone, with the log still missing, settles nothing.
#[test]
fn a_finalized_run_is_complete_once_its_moved_log_is_back() {
    let [sent, came] = compaction_call(
        "A-a",
        "2026-12-08T10:00:01.500Z",
        "2026-12-08T10:00:01.800Z",
    );
    let cutoff = T + 2_500;
    let until = cutoff.to_string();
    for before in [None, Some(cutoff)] {
        let cli = Cli::new();
        let (run, run_file) = cli.start();
        let mut lines = vec![
            api("A-req", "2026-12-08T09:59:58.000Z"),
            reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
            progress("2026-12-08T10:00:01.000Z"),
            api("B-req", "2026-12-08T10:00:02.000Z"),
        ];
        let file = native_file(&cli, &lines);
        let log = file
            .parent()
            .unwrap()
            .join(SESSION)
            .join("subagents")
            .join("model-calls")
            .join("calls.jsonl.record");
        let away = log.with_extension("away");
        fs::create_dir_all(log.parent().unwrap()).unwrap();
        fs::write(&log, format!("{sent}\n{came}\n")).unwrap();
        cli.ingest(file.to_str().unwrap(), before);
        assert!(cli.defer(&["--until-ms", &until]).status.success());
        fs::rename(&log, &away).unwrap();
        lines.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
        lines.push(progress("2026-12-08T10:00:03.500Z"));
        native_file(&cli, &lines);
        cli.json(&["run", "finalize", "--run", &run]);
        let finalized = fs::read(&run_file).unwrap();
        // The checks the Run misses and the complete Runs, which a rebuilt
        // database agrees on.
        let state = || {
            let read = || {
                let (lower, _, complete) = cli.coverage();
                (lower[0]["coverage_checks"].clone(), complete)
            };
            let first = read();
            cli.json(&["sync", "rebuild"]);
            assert_eq!(read(), first, "{before:?}");
            first
        };
        let again = |file: &Path| {
            cli.json(&[
                "ingest",
                "claude-code",
                "--file",
                file.to_str().unwrap(),
                "--run",
                &run,
                "--year-month",
                run_file
                    .parent()
                    .unwrap()
                    .file_name()
                    .unwrap()
                    .to_str()
                    .unwrap(),
                "--until-ms",
                &until,
            ])
        };
        // Of the last main proof: the calls it states, and whether it read
        // the closed range again.
        let last = || {
            let proof = main_proofs(&run_file).pop().unwrap();
            (
                proof["compaction_calls"].as_array().map(Vec::len),
                proof["after_cutoff"] == json!(true),
            )
        };
        let unproven = (json!(["compaction_unproven"]), json!(0));
        assert_eq!((last(), state()), ((None, false), unproven.clone()));
        again(&file);
        assert_eq!((last(), state()), ((None, true), unproven.clone()));
        fs::rename(&away, &log).unwrap();
        again(&file);
        assert_eq!((last(), state()), ((Some(1), true), unproven));
        assert_eq!(again(&log)["pending_requests"], json!(0));
        assert_eq!(state(), (Value::Null, json!(1)), "{before:?}");
        assert_eq!(Cli::requests_in(&run_file), 3);
        assert!(fs::read(&run_file).unwrap().starts_with(&finalized));
        cli.json(&["validate"]);
    }
}

/// A session whose boundary at 10:00:07 waited for a compaction call sent at
/// 10:00:01, where the harness writes it: the transcript and the path of its
/// compaction log, which is not written yet. A is sent at 10:00:05 and B at
/// 10:00:08.
fn session_with_an_early_call(cli: &Cli) -> (PathBuf, PathBuf) {
    let mut prompt = record("user", "R", "2026-12-08T09:59:50.000Z");
    prompt["message"] = json!({"role": "user", "content": "x"});
    let mut boundary = record("system", "K", "2026-12-08T10:00:07.000Z");
    boundary["subtype"] = json!("compact_boundary");
    boundary["compactMetadata"] = json!({"trigger": "auto", "precomputed": true});
    let file = native_file(
        cli,
        &[
            prompt.to_string(),
            api("A-req", "2026-12-08T10:00:05.000Z"),
            reply("A", "A-req", "2026-12-08T10:00:06.000Z"),
            boundary.to_string(),
            api("B-req", "2026-12-08T10:00:08.000Z"),
            reply("B", "B-req", "2026-12-08T10:00:09.000Z"),
            progress("2026-12-08T10:00:10.000Z"),
        ],
    );
    let log = file
        .parent()
        .unwrap()
        .join(SESSION)
        .join("subagents")
        .join("model-calls")
        .join("calls.jsonl.record");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    (file, log)
}

/// Write the log with one answered call, for the segment that `first` starts.
fn write_early_call(log: &Path, first: &str) {
    let calls = compaction_call(
        first,
        "2026-12-08T10:00:01.000Z",
        "2026-12-08T10:00:02.000Z",
    );
    fs::write(log, calls.map(|call| format!("{call}\n")).concat()).unwrap();
}

impl Cli {
    /// Import `file` into `run` with both bounds, in milliseconds after `T`.
    fn import_range(&self, run: &str, file: &Path, since: i64, until: i64) -> Value {
        self.json(&[
            "ingest",
            "claude-code",
            "--file",
            file.to_str().unwrap(),
            "--run",
            run,
            "--since-ms",
            &(T + since).to_string(),
            "--until-ms",
            &(T + until).to_string(),
        ])
    }

    /// The coverage of a valid data repository, which a rebuilt database
    /// agrees on.
    fn settled(&self) -> (Value, Value, Value) {
        let first = self.coverage();
        self.json(&["sync", "rebuild"]);
        assert_eq!(self.coverage(), first);
        self.json(&["validate"]);
        first
    }
}

/// Claude Code sent the compaction call while no Run was active and wrote
/// its boundary into the next Run. No Run holds the call, and the Run whose
/// range holds the boundary is complete without it. A log that does not
/// show the call keeps the lower bound until it does.
#[test]
fn a_run_is_complete_when_its_boundary_waited_for_an_earlier_call() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let (file, log) = session_with_an_early_call(&cli);
    // The Run starts at 10:00:04.
    let import = |file: &Path| cli.import_range(&run, file, 4_000, 20_000);
    // The log holds a call, but none for the segment.
    write_early_call(&log, "elsewhere");
    import(&file);
    import(&log);
    cli.json(&["run", "end", "--status", "succeeded"]);
    let (lower, gaps, complete) = cli.settled();
    assert_eq!(
        lower[0]["coverage_checks"],
        json!(["compaction_unmatched"]),
        "{lower}"
    );
    assert_eq!((gaps, complete), (json!([]), json!(0)));
    let ended = fs::read(&run_file).unwrap();
    // The log shows the call: reading the transcript again with the same
    // bounds adds one proof and no request.
    write_early_call(&log, "R");
    assert_eq!(import(&file)["events_written"], json!(1));
    assert_eq!(cli.settled(), (json!([]), json!([]), json!(1)));
    assert_eq!(Cli::requests_in(&run_file), 2);
    assert!(fs::read(&run_file).unwrap().starts_with(&ended));
    // Neither file adds anything when it is read again.
    assert_eq!(import(&file)["events_written"], json!(0));
    assert_eq!(import(&log)["events_written"], json!(0));
}

/// The Run's start was added after its proof had seen the earlier call, as a
/// range over the whole session or as one that ends before the first, while
/// the log was away. The call is then the Run's own, so the Run keeps its
/// lower bound until the log is back and the call is imported, once.
#[test]
fn a_range_added_without_the_log_does_not_hide_a_call_the_run_saw() {
    for until in [20_000, 3_000] {
        let cli = Cli::new();
        let (run, run_file) = cli.start();
        let (file, log) = session_with_an_early_call(&cli);
        write_early_call(&log, "R");
        cli.import_range(&run, &file, 4_000, 20_000);
        cli.json(&["run", "end", "--status", "succeeded"]);
        assert_eq!(cli.settled(), (json!([]), json!([]), json!(1)));
        let away = log.with_extension("away");
        fs::rename(&log, &away).unwrap();
        let missing = |step: &str| {
            let (lower, gaps, complete) = cli.settled();
            assert_eq!(
                lower[0]["coverage_checks"],
                json!(["compaction_unmatched", "compaction_unproven"]),
                "{until} {step}"
            );
            assert_eq!((gaps, complete), (json!([]), json!(0)), "{until} {step}");
            assert_eq!(Cli::requests_in(&run_file), 2, "{until} {step}");
        };
        cli.import_range(&run, &file, 0, until);
        missing("log away");
        fs::rename(&away, &log).unwrap();
        cli.import_range(&run, &file, 0, until);
        missing("transcript read again");
        cli.import_range(&run, &log, 0, until);
        assert_eq!(cli.settled(), (json!([]), json!([]), json!(1)), "{until}");
        assert_eq!(Cli::requests_in(&run_file), 3, "{until}");
    }
}

/// The boundary of the second Run waited for a call sent before both Runs.
/// The first Run holds another call for the segment, which got no answer:
/// that call stays the first Run's gap and keeps no lower bound on the
/// second Run, before and after the first Run imports it.
#[test]
fn a_call_without_an_answer_stays_the_gap_of_the_run_that_holds_it() {
    let cli = Cli::new();
    let (file, log) = session_with_an_early_call(&cli);
    write_early_call(&log, "R");
    let [mut sent, mut came] =
        compaction_call("R", "2026-12-08T10:00:06.000Z", "2026-12-08T10:00:06.400Z");
    sent["uuid"] = json!("d-sent");
    came["uuid"] = json!("d-came");
    came["parentUuid"] = json!("d-sent");
    came["attachment"]["came"] = json!({"isAborted": false, "isAnswered": false});
    let mut calls = fs::read_to_string(&log).unwrap();
    calls.push_str(&format!("{sent}\n{came}\n"));
    fs::write(&log, calls).unwrap();
    // A and the unanswered call are in the first Run, the boundary and B in
    // the second.
    let (first, first_file) = cli.start();
    cli.import_range(&first, &file, 4_000, 6_500);
    cli.json(&["run", "end", "--status", "succeeded"]);
    let (second, second_file) = cli.start();
    cli.import_range(&second, &file, 7_000, 20_000);
    cli.json(&["run", "end", "--status", "succeeded"]);
    let (lower, gaps, complete) = cli.settled();
    assert_eq!(lower.as_array().unwrap().len(), 1, "{lower}");
    assert_eq!(lower[0]["run_id"], json!(first));
    assert_eq!(
        lower[0]["coverage_checks"],
        json!(["compaction_unproven"]),
        "{lower}"
    );
    assert_eq!((gaps, complete), (json!([]), json!(1)));
    // The first Run holds the call: its missing answer is a gap of the
    // record. The call before both Runs is in neither.
    cli.import_range(&first, &log, 4_000, 6_500);
    let (lower, gaps, complete) = cli.settled();
    let named = [&lower, &gaps].map(|list| {
        let list = list.as_array().unwrap();
        assert!(list.iter().all(|run| run["run_id"] == json!(first)));
        assert!(list.iter().all(|run| run["coverage_checks"].is_null()));
        list.len()
    });
    assert_eq!(named.iter().sum::<usize>(), 1, "{lower} {gaps}");
    assert_eq!(complete, json!(1));
    assert_eq!(Cli::requests_in(&first_file), 2);
    assert_eq!(Cli::requests_in(&second_file), 1);
}

/// A Run ended before its subagent file was imported keeps its lower
/// bound and names the missing check; importing the file into the ended
/// Run passes it, and the Run becomes complete.
#[test]
fn an_ended_run_becomes_complete_once_its_subagent_file_is_imported() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let verified = |line: String| line.replace("2.1.335", "2.1.353");
    let mut launch = record("assistant", "A-a", "2026-12-08T10:00:02.000Z");
    launch["requestRef"] = json!("A-req");
    launch["message"] = json!({"id": "A", "model": "claude", "stop_reason": "tool_use",
        "content": [{"type": "tool_use", "id": "T", "name": "Agent", "input": {}}],
        "usage": {"input_tokens": 7, "cache_read_input_tokens": 0,
                  "cache_creation_input_tokens": 0, "output_tokens": 5}});
    let mut result = record("user", "T-r", "2026-12-08T10:00:03.000Z");
    result["message"] =
        json!({"content": [{"type": "tool_result", "tool_use_id": "T", "content": "x"}]});
    result["toolUseResult"] = json!({"agentId": "agent-x", "status": "completed", "totalToolUseCount": 0,
        "usage": {"input_tokens": 7, "cache_creation_input_tokens": 0,
                  "cache_read_input_tokens": 0, "output_tokens": 5}});
    let mut sdk: Value = serde_json::from_str(&api("A-req", "2026-12-08T10:00:00.000Z")).unwrap();
    sdk["querySource"] = json!("sdk");
    // The session as the harness writes it: a session ID of hex digits,
    // records that name the working directory, and its transcript in the
    // directory named after that working directory.
    let session = "00000000-0000-4000-8000-0000000000aa";
    let home = |mut value: Value| {
        value["sessionId"] = json!(session);
        if value.get("uuid").is_some() {
            value["cwd"] = json!("/work/repo");
        }
        verified(value.to_string())
    };
    let lines = [
        sdk,
        launch,
        result,
        serde_json::from_str(&progress("2026-12-08T10:00:04.000Z")).unwrap(),
    ]
    .map(home);
    // Read from a copy, the import cannot tell whether the session made a
    // compaction call.
    let copy = cli.write(&lines);
    cli.json(&["ingest", "claude-code", "--file", &copy, "--finalize"]);
    cli.json(&["run", "end", "--status", "succeeded"]);
    let doctor = cli.json(&["report", "doctor"]);
    assert_eq!(doctor["completeness_gaps"], json!([]));
    assert_eq!(doctor["lower_bound_runs"][0]["run_id"], run.as_str());
    assert_eq!(
        doctor["lower_bound_runs"][0]["coverage_checks"],
        json!(["compaction_unproven", "subagent_unproven"])
    );
    // Read where the harness wrote it, it shows that the session has no
    // compaction log.
    let dir = cli
        .root
        .join(".claude-config")
        .join("projects")
        .join("-work-repo");
    fs::create_dir_all(&dir).unwrap();
    let main = dir.join(format!("{session}.jsonl"));
    fs::write(&main, lines.map(|line| format!("{line}\n")).concat()).unwrap();
    cli.json(&[
        "ingest",
        "claude-code",
        "--file",
        main.to_str().unwrap(),
        "--run",
        &run,
        "--finalize",
    ]);
    let doctor = cli.json(&["report", "doctor"]);
    assert_eq!(
        doctor["lower_bound_runs"][0]["coverage_checks"],
        json!(["subagent_unproven"])
    );
    // The subagent's file: its prompt, its request, the reply that hands
    // its result back with the usage the launch reports, and the result of
    // the handback, one chain.
    let sidechain = |mut value: Value| {
        value["isSidechain"] = json!(true);
        value["agentId"] = json!("agent-x");
        home(value)
    };
    let mut child = record("user", "s1", "2026-12-08T10:00:02.100Z");
    child["message"] = json!({"role": "user", "content": "x"});
    let request: Value = serde_json::from_str(&api("X-req", "2026-12-08T10:00:02.200Z")).unwrap();
    let mut answer: Value =
        serde_json::from_str(&reply("X", "X-req", "2026-12-08T10:00:02.500Z")).unwrap();
    answer["parentUuid"] = json!("s1");
    answer["message"]["content"] =
        json!([{"type": "tool_use", "id": "X-hb", "name": "SubagentHandback", "input": {}}]);
    let mut handed = record("user", "X-hr", "2026-12-08T10:00:02.600Z");
    handed["parentUuid"] = json!("X-a");
    handed["message"] =
        json!({"content": [{"type": "tool_result", "tool_use_id": "X-hb", "content": "x"}]});
    let subagent = cli.root.join("agent-agent-x.jsonl");
    fs::write(
        &subagent,
        [child, request, answer, handed]
            .map(|line| format!("{}\n", sidechain(line)))
            .concat(),
    )
    .unwrap();
    let imported = cli.json(&[
        "ingest",
        "claude-code",
        "--file",
        subagent.to_str().unwrap(),
        "--run",
        &run,
        "--finalize",
    ]);
    // The reply, its handback tool call and the proof.
    assert_eq!(imported["events_written"], 3);
    let doctor = cli.json(&["report", "doctor"]);
    assert_eq!(doctor["lower_bound_runs"], json!([]));
    assert_eq!(doctor["completeness_gaps"], json!([]));
    let summary = cli.json(&["report", "summary"]);
    assert_eq!(summary["complete_runs"], 1);
    cli.json(&["validate"]);
}

impl Cli {
    /// The doctor's lower bounds and gaps, and the summary's complete Runs.
    fn coverage(&self) -> (Value, Value, Value) {
        let doctor = self.json(&["report", "doctor"]);
        let summary = self.json(&["report", "summary"]);
        (
            doctor["lower_bound_runs"].clone(),
            doctor["completeness_gaps"].clone(),
            summary["complete_runs"].clone(),
        )
    }

    /// A session file where the harness writes it.
    fn native(&self, lines: &[String]) -> PathBuf {
        let dir = self
            .root
            .join(".claude-config")
            .join("projects")
            .join("-work-repo");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{SESSION}.jsonl"));
        let content: String = at_home(lines)
            .iter()
            .map(|line| format!("{line}\n"))
            .collect();
        fs::write(&path, content).unwrap();
        path
    }
}

/// Import, defer, finalize, report, rebuild: the ranges that `finalize`
/// closes at the cutoff replace the open ones that left B pending, so the
/// Run holds A and B, not C, and is complete; a rebuilt cache agrees.
#[test]
fn a_finalized_run_is_complete_by_the_proofs_finalize_writes() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let mut lines = vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
    ];
    let file = cli.native(&lines);
    let file = file.to_str().unwrap();
    assert_eq!(cli.ingest(file, None)["pending_requests"], json!(1));
    // The proof was recorded after the cutoff: no unit, it moves nothing.
    let until = (T + 2_500).to_string();
    let deferred = cli.defer(&["--until-ms", &until]);
    assert!(deferred.status.success(), "{deferred:?}");
    // B is answered after the cutoff, C starts after it.
    lines.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
    lines.push(progress("2026-12-08T10:00:03.500Z"));
    lines.push(api("C-req", "2026-12-08T10:00:04.000Z"));
    lines.push(reply("C", "C-req", "2026-12-08T10:00:05.000Z"));
    cli.native(&lines);
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["completeness"], json!("complete"));
    assert_eq!(Cli::requests_in(&run_file), 2);
    // The open range still states B pending; the closed one replaces it.
    let pending: Vec<_> = main_proofs(&run_file)
        .iter()
        .map(|proof| (proof["until_ms"].clone(), proof["pending_requests"].clone()))
        .collect();
    assert_eq!(
        pending,
        vec![(Value::Null, json!(1)), (json!(T + 2_500), json!(0))]
    );
    let complete = (json!([]), json!([]), json!(1));
    assert_eq!(cli.coverage(), complete);
    cli.json(&["sync", "rebuild"]);
    assert_eq!(cli.coverage(), complete);
    cli.json(&["validate"]);
}

/// A session whose request A launched subagent X, which finished, and whose
/// request B was sent before the cutoff.
fn launching_session() -> Vec<String> {
    let mut launch = record("assistant", "A-a", "2026-12-08T10:00:00.000Z");
    launch["requestRef"] = json!("A-req");
    launch["message"] = json!({"id": "A", "model": "claude", "stop_reason": "tool_use",
        "content": [{"type": "tool_use", "id": "T", "name": "Agent", "input": {}}],
        "usage": {"input_tokens": 7, "cache_read_input_tokens": 0,
                  "cache_creation_input_tokens": 0, "output_tokens": 5}});
    let mut result = record("user", "T-r", "2026-12-08T10:00:01.000Z");
    result["message"] =
        json!({"content": [{"type": "tool_result", "tool_use_id": "T", "content": "x"}]});
    result["toolUseResult"] = json!({"agentId": "agent-x", "status": "completed",
        "totalToolUseCount": 0, "usage": {"input_tokens": 7, "cache_creation_input_tokens": 0,
                  "cache_read_input_tokens": 0, "output_tokens": 5}});
    vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        launch.to_string(),
        result.to_string(),
        progress("2026-12-08T10:00:01.500Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
    ]
}

/// Subagent X's file where the harness writes it: its prompt, its request
/// and the reply that hands its result back, with the usage its launch
/// reports, then the result of the handback.
fn subagent_x(cli: &Cli) -> PathBuf {
    let sidechain = |mut value: Value| {
        value["isSidechain"] = json!(true);
        value["agentId"] = json!("agent-x");
        value.to_string()
    };
    let mut prompt = record("user", "s1", "2026-12-08T10:00:00.100Z");
    prompt["message"] = json!({"role": "user", "content": "x"});
    let request: Value = serde_json::from_str(&api("X-req", "2026-12-08T10:00:00.200Z")).unwrap();
    let mut answer: Value =
        serde_json::from_str(&reply("X", "X-req", "2026-12-08T10:00:00.500Z")).unwrap();
    answer["parentUuid"] = json!("s1");
    answer["message"]["content"] =
        json!([{"type": "tool_use", "id": "X-hb", "name": "SubagentHandback", "input": {}}]);
    let mut handed = record("user", "X-hr", "2026-12-08T10:00:00.600Z");
    handed["parentUuid"] = json!("X-a");
    handed["message"] =
        json!({"content": [{"type": "tool_result", "tool_use_id": "X-hb", "content": "x"}]});
    let lines = at_home(&[prompt, request, answer, handed].map(sidechain));
    let dir = cli
        .root
        .join(".claude-config")
        .join("projects")
        .join("-work-repo")
        .join(SESSION)
        .join("subagents");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("agent-agent-x.jsonl");
    fs::write(
        &path,
        lines
            .iter()
            .map(|line| format!("{line}\n"))
            .collect::<String>(),
    )
    .unwrap();
    path
}

/// A subagent imported while the session ran, before the deferral, whose
/// reply that hands its result back was still the last of its file:
/// `finalize` reads its file again and closes its range with the main one.
#[test]
fn a_finalized_run_proves_a_subagent_imported_before_the_deferral() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let mut lines = launching_session();
    let file = cli.native(&lines);
    cli.ingest(file.to_str().unwrap(), None);
    let subagent = subagent_x(&cli);
    assert_eq!(
        cli.ingest(subagent.to_str().unwrap(), None)["pending_requests"],
        json!(1)
    );
    let until = (T + 2_500).to_string();
    assert!(cli.defer(&["--until-ms", &until]).status.success());
    lines.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
    lines.push(progress("2026-12-08T10:00:03.500Z"));
    cli.native(&lines);
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["completeness"], json!("complete"));
    // A, the subagent's request and B.
    assert_eq!(Cli::requests_in(&run_file), 3);
    let complete = (json!([]), json!([]), json!(1));
    assert_eq!(cli.coverage(), complete);
    cli.json(&["sync", "rebuild"]);
    assert_eq!(cli.coverage(), complete);
}

/// What `finalize` did not read keeps the lower bound: a subagent launched
/// before the cutoff whose file no import read.
#[test]
fn a_finalized_run_keeps_its_lower_bound_for_a_subagent_it_never_read() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let mut lines = launching_session();
    let file = cli.native(&lines);
    cli.ingest(file.to_str().unwrap(), None);
    let until = (T + 2_500).to_string();
    assert!(cli.defer(&["--until-ms", &until]).status.success());
    lines.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
    lines.push(progress("2026-12-08T10:00:03.500Z"));
    cli.native(&lines);
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["completeness"], json!("complete"));
    let (lower, gaps, complete) = cli.coverage();
    assert_eq!((gaps, complete), (json!([]), json!(0)));
    assert_eq!(lower[0]["coverage_checks"], json!(["subagent_unproven"]));
    cli.json(&["sync", "rebuild"]);
    let (lower, _, _) = cli.coverage();
    assert_eq!(lower[0]["coverage_checks"], json!(["subagent_unproven"]));
}

/// A range imported up to a bound past the cutoff, while B, which starts
/// between them, was still being answered: `finalize` closes that range at
/// the cutoff and replaces it, so the Run holds A only and is complete.
/// Had B been written, the deferral could not cut it out.
#[test]
fn a_finalized_run_replaces_the_bounded_range_it_imported() {
    let lines = vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:03.000Z"),
    ];
    let until = (T + 2_500).to_string();
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.native(&lines);
    let file = file.to_str().unwrap();
    assert_eq!(
        cli.ingest(file, Some(T + 5_000))["pending_requests"],
        json!(1)
    );
    let deferred = cli.defer(&["--until-ms", &until]);
    assert!(deferred.status.success(), "{deferred:?}");
    let mut later = lines.clone();
    later.push(reply("B", "B-req", "2026-12-08T10:00:03.500Z"));
    later.push(progress("2026-12-08T10:00:04.000Z"));
    cli.native(&later);
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["completeness"], json!("complete"));
    assert_eq!(Cli::requests_in(&run_file), 1);
    let replaced: Vec<_> = main_proofs(&run_file)
        .iter()
        .filter(|proof| proof["cutoff"] == json!(true))
        .map(|proof| {
            (
                proof["until_ms"].clone(),
                proof["replaces_until_ms"].clone(),
            )
        })
        .collect();
    assert_eq!(replaced, vec![(json!(T + 2_500), json!(T + 5_000))]);
    let complete = (json!([]), json!([]), json!(1));
    assert_eq!(cli.coverage(), complete);
    cli.json(&["sync", "rebuild"]);
    assert_eq!(cli.coverage(), complete);
    // B answered before the import is written, and the cutoff cannot move
    // it out of the Run.
    let cli = Cli::new();
    cli.start();
    let file = cli.native(&later);
    cli.ingest(file.to_str().unwrap(), Some(T + 5_000));
    refused(
        &cli.defer(&["--until-ms", &until]),
        "deferred_until_before_written",
    );
}

/// A compaction call that the session sent after the cutoff, which the
/// open range saw in the log while B was still being answered, is no work
/// of the Run: `finalize` reads the range again up to the cutoff, and the
/// Run is complete without the log.
#[test]
fn a_finalized_run_leaves_out_a_compaction_call_sent_after_its_cutoff() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let mut lines = vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
    ];
    let file = cli.native(&lines);
    let sent = json!({"parentUuid": null, "isSidechain": true, "agentId": "model-calls",
        "type": "attachment", "uuid": "c-sent", "timestamp": "2026-12-08T10:00:04.000Z",
        "sessionId": SESSION, "version": "2.1.353",
        "attachment": {"type": "model_call", "source": "compact", "sent": {
            "model": "claude", "output_config": {"effort": "low"},
            "from": {"runs": [{"first": "A-a", "last": "A-a", "count": 1}], "edited": []}}}});
    let log = file
        .parent()
        .unwrap()
        .join(SESSION)
        .join("subagents")
        .join("model-calls")
        .join("calls.jsonl.record");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, format!("{sent}\n")).unwrap();
    cli.ingest(file.to_str().unwrap(), None);
    let saw: Vec<_> = main_proofs(&run_file)
        .iter()
        .map(|proof| proof["compaction_calls"].as_array().map(Vec::len))
        .collect();
    assert_eq!(saw, vec![Some(1)]);
    let until = (T + 2_500).to_string();
    assert!(cli.defer(&["--until-ms", &until]).status.success());
    lines.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
    lines.push(progress("2026-12-08T10:00:03.500Z"));
    cli.native(&lines);
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["completeness"], json!("complete"));
    assert_eq!(Cli::requests_in(&run_file), 2);
    let complete = (json!([]), json!([]), json!(1));
    assert_eq!(cli.coverage(), complete);
    cli.json(&["sync", "rebuild"]);
    assert_eq!(cli.coverage(), complete);
}

#[test]
fn workflow_compaction_distinguishes_a_file_from_t3_membership_and_version() {
    let cli = Cli::new();
    let direct = "anthropic/claude-code/desktop";
    let t3 = "t3tools/t3code/desktop";
    let engine = "anthropic/claude-code";
    let source = "claude_code_transcript";
    let calls = compaction_call("a", "2026-12-08T10:00:01Z", "2026-12-08T10:00:02Z");
    let file = cli.write(&calls.map(|line| line.to_string()));
    let routes = workflow(&cli.root, t3, &["--runtime", engine], "compaction", source);
    assert_eq!(routes[0]["status"], "requires_evidence");
    assert_eq!(routes[0]["via"], "timeline");
    assert!(routes[0].get("preview_adapter").is_none());
    assert_eq!(
        workflow(&cli.root, t3, &["--runtime", engine], "defer", source)[0]["status"],
        "unsupported"
    );
    let preview = cli.json(&[
        "ingest",
        "inspect",
        "claude-code",
        "--file",
        &file,
        "--harness",
        t3,
        "--runtime",
        engine,
    ]);
    assert_eq!(preview["requests"], 1);
    let (run, run_file) = cli.start();
    let routes = workflow(
        &cli.root,
        direct,
        &["--native-version", "2.1.353"],
        "compaction",
        source,
    );
    assert_eq!(routes[0]["status"], "check_input");
    assert_eq!(routes[0]["first_observed"], "2.1.340");
    assert_eq!(routes[0]["native_versions"], ">=2.1.335");
    assert_eq!(
        workflow(&cli.root, direct, &[], "defer", "claude_code_otlp")[0]["status"],
        "unsupported"
    );
    let before = fs::read(&run_file).unwrap();
    let old = fs::read_to_string(&file)
        .unwrap()
        .replace("2.1.353", "2.1.334");
    fs::write(&file, &old).unwrap();
    let rows = workflow(
        &cli.root,
        direct,
        &["--native-version", "2.1.334"],
        "compaction",
        source,
    );
    assert_eq!(rows[0]["status"], "unsupported");
    refused(
        &cli.art(&["ingest", "claude-code", "--file", &file]),
        "unsupported_engine_version",
    );
    assert_eq!(fs::read(&run_file).unwrap(), before);
    // The first observed log is newer than the reader's actual version gate.
    let rows = workflow(
        &cli.root,
        direct,
        &["--native-version", "2.1.335"],
        "compaction",
        source,
    );
    assert_eq!(rows[0]["status"], "check_input");
    assert_eq!(rows[0]["native_version_match"], true);
    fs::write(&file, old.replace("2.1.334", "2.1.335")).unwrap();
    cli.ingest(&file, None);
    cli.ingest(&file, None);
    assert_eq!(Cli::requests_in(&run_file), 1);
    assert_eq!(cli.json(&["run", "status"])["active"]["run_id"], run);
}

/// A compaction call that was still running when the Run imported the log
/// is answered after the deferral, two `user` records away from its
/// `sent`: `finalize` reads it in the log and beside the transcript, and
/// the Run is complete.
#[test]
fn a_finalized_run_takes_a_compaction_call_answered_past_two_users() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.native(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
    ]);
    let line = |kind: &str, uuid: &str, parent: Value, at: &str, attachment: Value| {
        json!({"parentUuid": parent, "isSidechain": true, "agentId": "model-calls",
            "type": kind, "uuid": uuid, "timestamp": at, "sessionId": SESSION,
            "version": "2.1.353", "attachment": attachment})
    };
    let start = "2026-12-08T10:00:01.500Z";
    let running = [
        line(
            "attachment",
            "c-sent",
            Value::Null,
            start,
            json!({"type": "model_call", "source": "compact", "sent": {
                "model": "claude", "output_config": {"effort": "low"},
                "from": {"runs": [{"first": "A-a", "last": "A-a", "count": 1}], "edited": []}}}),
        ),
        line("user", "c-u1", json!("c-sent"), start, Value::Null),
        line("user", "c-u2", json!("c-u1"), start, Value::Null),
    ]
    .map(|line| format!("{line}\n"))
    .concat();
    let came = line(
        "attachment",
        "c-came",
        json!("c-u2"),
        "2026-12-08T10:00:03.000Z",
        json!({"type": "model_call", "source": "compact", "came": {
            "requestId": "C-req", "isAborted": false, "isAnswered": true,
            "stop_reason": "end_turn", "usage": {"input_tokens": 1,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 2,
                "output_tokens": 3}}}),
    );
    let log = file
        .parent()
        .unwrap()
        .join(SESSION)
        .join("subagents")
        .join("model-calls")
        .join("calls.jsonl.record");
    fs::create_dir_all(log.parent().unwrap()).unwrap();
    fs::write(&log, &running).unwrap();
    cli.ingest(file.to_str().unwrap(), None);
    let pending = cli.ingest(log.to_str().unwrap(), None);
    assert_eq!(pending["pending_requests"], json!(1));
    let until = (T + 2_500).to_string();
    assert!(cli.defer(&["--until-ms", &until]).status.success());
    fs::write(&log, format!("{running}{came}\n")).unwrap();
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["completeness"], json!("complete"));
    assert_eq!(Cli::requests_in(&run_file), 2);
    let complete = (json!([]), json!([]), json!(1));
    assert_eq!(cli.coverage(), complete);
    cli.json(&["sync", "rebuild"]);
    assert_eq!(cli.coverage(), complete);
    cli.json(&["validate"]);
}

impl Cli {
    pub(super) fn defer(&self, extra: &[&str]) -> std::process::Output {
        let mut args = vec!["run", "defer", "--status", "succeeded"];
        args.extend_from_slice(extra);
        self.art(&args)
    }

    pub(super) fn deferred_record(&self, run: &str) -> PathBuf {
        self.root
            .join(".git/art/deferred")
            .join(format!("{run}.json"))
    }

    fn requests_in(run_file: &Path) -> usize {
        fs::read_to_string(run_file)
            .unwrap()
            .lines()
            .filter(|line| line.contains(r#""event_type":"request_completed""#))
            .count()
    }
}

#[test]
fn workflow_defer_requires_a_linked_work_item_before_releasing_the_run() {
    let cli = Cli::new();
    let harness = "anthropic/claude-code/desktop";
    let routes = workflow(&cli.root, harness, &[], "defer", "claude_code_transcript");
    let started = cli.json(&["run", "start", "--harness", harness]);
    let id = started["run_id"].as_str().unwrap();
    let path = started["jsonl_path"].as_str().unwrap();
    let file = cli.write(&[
        api("req", "2026-12-08T10:00:00Z"),
        reply("msg", "req", "2026-12-08T10:00:01Z"),
        progress("2026-12-08T10:00:02Z"),
    ]);
    cli.ingest(&file, None);
    let before = fs::read(path).unwrap();
    let until = (T + 3000).to_string();
    let args = ["--until-ms", &until];
    refused(&cli.defer(&args), "run_without_work_item");
    assert_eq!(fs::read(path).unwrap(), before);
    assert_eq!(cli.json(&["run", "status"])["active"]["run_id"], id);
    assert!(cli.pending_record(id).exists());
    assert!(!cli.deferred_record(id).exists());

    cli.json(&["run", "link-task", "--task", "gh:illusion-tech/demo#1"]);
    let deferred = cli.defer(&args);
    assert!(deferred.status.success(), "{deferred:?}");
    assert!(cli.json(&["run", "status"])["active"].is_null());
    let end = cli.json(&["run", "finalize", "--run", id]);
    assert_eq!(end["completeness"], "complete", "{end}");
    assert_eq!(requests(Path::new(path)), 1);
    let required = routes[0]["requires"].as_array().unwrap();
    assert!(required.contains(&json!("linked_work_item")), "{routes:?}");
}

/// A Run that imports its own session defers its end: the record keeps
/// every range, closed at the moment of deferring, and releases the
/// pointer; once the session stops, `finalize` imports the ranges again
/// with `--finalize` and ends the Run as complete.
#[test]
fn preflight_distinguishes_previous_deferrals_from_an_interrupted_defer() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let pointer = cli.root.join(".git/art/active-run.json");
    let original = fs::read(&pointer).unwrap();
    let file = cli.write(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
    ]);
    cli.ingest(&file, None);
    let out = cli.defer(&["--until-ms", &(T + 2500).to_string()]);
    assert!(out.status.success(), "{out:?}");
    let receipt = cli.deferred_record(&run);
    let bytes = fs::read(&receipt).unwrap();
    let args = [
        "preflight",
        "--harness",
        "anthropic/claude-code/desktop",
        "--task",
        "gh:illusion-tech/demo#1",
    ];
    let report = super::workflow_preflight::without_opens(&[Path::new(&file)], || cli.json(&args));
    fs::remove_file(&file).unwrap();
    assert_eq!(cli.json(&args), report);
    assert_eq!(report["decision"], "review_deferred", "{report}");
    assert_eq!(report["pointer"]["state"], "idle");
    assert_eq!(report["deferred"]["matches"][0]["run_id"], run);
    assert!(!report.to_string().contains("session.jsonl"));
    assert_eq!(
        cli.json(&[&args[..4], &["gh:illusion-tech/demo#2"]].concat())["decision"],
        "start"
    );
    fs::write(&pointer, original).unwrap();
    assert_eq!(cli.json(&args)["reasons"][0], "deferred_pointer_overlap");
    fs::remove_file(&pointer).unwrap();
    cli.start();
    let current = cli.json(&args);
    assert_eq!(current["decision"], "verify_owner");
    assert_eq!(current["deferred"]["matches"][0]["run_id"], run);
    assert_eq!(fs::read(&receipt).unwrap(), bytes);
    let mut foreign: Value = serde_json::from_slice(&bytes).unwrap();
    foreign["data_repo"] = json!(cli.root.join("private-foreign"));
    fs::write(&receipt, foreign.to_string()).unwrap();
    let skipped = cli.json(&args);
    assert_eq!(skipped["deferred"], json!({"matches":[],"unverified":0}));
    assert!(!skipped.to_string().contains("private-foreign"));
    foreign["data_repo"] = json!("private-relative");
    fs::write(&receipt, foreign.to_string()).unwrap();
    assert_eq!(cli.json(&args)["reasons"][0], "deferred_unverified");
    fs::write(&receipt, b"{").unwrap();
    let damaged = cli.json(&args);
    assert_eq!(damaged["decision"], "stop");
    assert_eq!(damaged["deferred"]["unverified"], 1);
    assert_eq!(fs::read(&receipt).unwrap(), b"{");
}

#[test]
fn a_deferred_run_is_closed_once_its_session_stops() {
    let cli = Cli::new();
    let routes = workflow(
        &cli.root,
        "anthropic/claude-code/desktop",
        &[],
        "defer",
        "claude_code_transcript",
    );
    assert_eq!(routes[0]["status"], "requires_evidence");
    let (run, run_file) = cli.start();
    let mut lines = vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
    ];
    let file = cli.write(&lines);
    let tail = cli.ingest(&file, None);
    assert_eq!(tail["pending_requests"], json!(1));
    let until = (T + 2_500).to_string();
    // An empty gap reason declares no gap.
    let deferred = cli.defer(&["--until-ms", &until, "--gap-reason", " "]);
    assert!(deferred.status.success(), "{deferred:?}");
    let out: Value = serde_json::from_slice(&deferred.stdout).unwrap();
    assert_eq!(
        (&out["selections"], &out["until_ms"]),
        (&json!(1), &json!(T + 2_500))
    );
    // The pointer is free, the worktree's record moved into the repository's.
    assert_eq!(cli.json(&["run", "status"])["active"], Value::Null);
    assert!(!cli.pending_record(&run).exists());
    let record: Value =
        serde_json::from_str(&fs::read_to_string(cli.deferred_record(&run)).unwrap()).unwrap();
    assert_eq!(record.get("gap_reason"), None);
    assert_eq!(record["schema_version"], routes[0]["schema_version"]);
    let listed = cli.json(&["run", "deferred"]);
    assert_eq!(listed["deferred"][0]["run_id"], json!(run));
    assert_eq!(listed["deferred"][0]["selections"], json!(1));
    // The worktree takes a new Run while the deferred one waits.
    let other = cli.json(&[
        "run",
        "start",
        "--task",
        "gh:illusion-tech/demo#2",
        "--harness",
        "anthropic/claude-code/desktop",
    ]);
    assert_ne!(other["run_id"], json!(run));
    // The session answers B and moves on to C after the deferral.
    lines.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
    lines.push(progress("2026-12-08T10:00:03.500Z"));
    lines.push(api("C-req", "2026-12-08T10:00:04.000Z"));
    lines.push(reply("C", "C-req", "2026-12-08T10:00:05.000Z"));
    cli.write(&lines);
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(
        (&closed["completeness"], &closed["already_ended"]),
        (&json!("complete"), &json!(false))
    );
    assert_eq!(closed["imports"][0]["pending_requests"], json!(0));
    let end = fs::read_to_string(&run_file).unwrap();
    assert!(
        end.contains(r#""event_type":"run_ended""#) && end.contains(r#""completeness":"complete""#)
    );
    // A and B belong to the Run; C started after the deferral.
    assert_eq!(Cli::requests_in(&run_file), 2);
    // The proof of the range closed at the cutoff lists both, nothing
    // pending, written with them.
    let closing: Vec<_> = main_proofs(&run_file)
        .into_iter()
        .filter(|proof| proof["until_ms"] == json!(T + 2_500))
        .collect();
    assert_eq!(closing.len(), 1, "{closing:?}");
    assert_eq!(
        (
            &closing[0]["finalize"],
            &closing[0]["cutoff"],
            &closing[0]["replaces_until_ms"],
            &closing[0]["pending_requests"],
            closing[0]["requests"].as_array().map(Vec::len)
        ),
        (&json!(true), &json!(true), &Value::Null, &json!(0), Some(2))
    );
    // The import before the deferral closed nothing.
    assert!(
        main_proofs(&run_file)
            .iter()
            .filter(|proof| proof["until_ms"].is_null())
            .all(|proof| proof["cutoff"] == json!(false))
    );
    assert!(!cli.deferred_record(&run).exists());
    refused(
        &cli.art(&["run", "finalize", "--run", &run]),
        "deferred_record_missing",
    );
}

/// `finalize` leaves the Run open when an import fails, unless told to end
/// it as partial.
#[test]
fn finalize_ends_a_run_as_partial_only_when_told() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.write(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
    ]);
    cli.ingest(&file, None);
    assert!(cli.defer(&[]).status.success());
    fs::remove_file(&file).unwrap();
    let incomplete = cli.art(&["run", "finalize", "--run", &run]);
    refused(&incomplete, "finalize_incomplete");
    // One JSON error carries what each import found.
    let error: Value = serde_json::from_slice(&incomplete.stderr).unwrap();
    assert_eq!(
        (&error["kind"], &error["run_id"]),
        (&json!("validation"), &json!(run))
    );
    assert!(error["imports"][0]["error"].is_string(), "{error}");
    // Another data repository is refused, not silently replaced.
    let other = cli.root.join("other-data");
    fs::create_dir_all(&other).unwrap();
    let elsewhere = run_art(
        &cli.root,
        &cli.root.join("config.json"),
        &[
            "--data-repo",
            other.to_str().unwrap(),
            "--json",
            "run",
            "finalize",
            "--run",
            &run,
        ],
    );
    refused(&elsewhere, "deferred_data_repo_mismatch");
    assert!(!fs::read_to_string(&run_file).unwrap().contains("run_ended"));
    assert!(cli.deferred_record(&run).exists());
    let closed = cli.json(&["run", "finalize", "--run", &run, "--allow-partial"]);
    assert_eq!(
        (&closed["completeness"], &closed["gap_reason"]),
        (&json!("partial"), &json!("missing_response_records"))
    );
    assert!(closed["imports"][0]["error"].is_string());
    assert!(!cli.deferred_record(&run).exists());
}

/// What `defer` cannot close later it refuses, and leaves the Run active.
#[test]
fn defer_refuses_what_finalize_could_not_close() {
    let cli = Cli::new();
    let no_run = cli.defer(&[]);
    assert_eq!(no_run.status.code(), Some(1), "{no_run:?}");
    let (run, _) = cli.start();
    refused(&cli.defer(&[]), "deferred_without_imports");
    refused(
        &cli.defer(&["--gap-reason", "uncollected_tail"]),
        "deferred_uncollected_tail",
    );
    refused(
        &cli.defer(&["--gap-reason", "missing_usage, uncollected_tail "]),
        "deferred_uncollected_tail",
    );
    let file = cli.write(&[api("A-req", "2026-12-08T09:59:58.000Z")]);
    let since = T.to_string();
    cli.json(&[
        "ingest",
        "claude-code",
        "--file",
        &file,
        "--since-ms",
        &since,
    ]);
    refused(
        &cli.defer(&["--until-ms", "1"]),
        "deferred_until_before_since",
    );
    // A Codex log in the Run has no pending record to finalize against.
    let codex = cli.root.join("codex.jsonl");
    fs::write(
        &codex,
        concat!(
            r#"{"type":"thread.started","thread_id":"th_1"}"#,
            "\n",
            r#"{"timestamp_ms":1796724010000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"medium","usage":{"input_tokens":120,"cached_input_tokens":0,"output_tokens":30,"reasoning_output_tokens":0}}"#,
            "\n"
        ),
    )
    .unwrap();
    cli.json(&[
        "ingest",
        "codex",
        "--execution-id",
        "exec-1",
        "--file",
        codex.to_str().unwrap(),
    ]);
    refused(&cli.defer(&[]), "deferred_unsupported_source");
    assert_eq!(cli.json(&["run", "status"])["active"]["run_id"], json!(run));
    assert!(!cli.deferred_record(&run).exists());
}

#[test]
fn defer_recognizes_an_ended_run_behind_the_pointer() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    cli.json(&["run", "end", "--run", &run, "--status", "succeeded"]);
    let out = cli.defer(&[]);
    refused(&out, "deferred_run_ended");
    assert_eq!(error_of(&out)["retry"], "verify_target");
}

/// A deferred Run that another worktree ended needs no import: `finalize`
/// removes its record. An end in this repository removes it as well.
#[test]
fn an_ended_run_waits_for_no_finalize() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.write(&[api("A-req", "2026-12-08T09:59:58.000Z")]);
    cli.ingest(&file, None);
    assert!(cli.defer(&[]).status.success());
    let other = temp_dir("claude-range-defer-other");
    init_empty_repo(&other);
    let data = cli.root.join("data");
    let end = |cwd: &Path| {
        run_art(
            cwd,
            &cli.root.join("config.json"),
            &[
                "--data-repo",
                data.to_str().unwrap(),
                "--repo",
                "demo",
                "--json",
                "run",
                "end",
                "--status",
                "succeeded",
                "--completeness",
                "partial",
                "--gap-reason",
                "missing_response_records",
                "--run",
                &run,
                "--year-month",
                "2026-12",
            ],
        )
    };
    assert!(end(&other).status.success());
    assert!(cli.deferred_record(&run).exists());
    let before = fs::read(&run_file).unwrap();
    // Block pending cleanup without touching the committed Run or its deferral.
    let pending = cli.pending_record(&run);
    fs::create_dir(&pending).unwrap();
    for lang in ["en", "zh-CN"] {
        let out = cli.art(&["--lang", lang, "run", "finalize", "--run", &run]);
        assert_eq!(out.status.code(), Some(1));
        let diag = error_of(&out);
        assert_eq!(diag["code"], "deferred_cleanup_failed");
        assert_eq!(diag["retry"], "verify_target");
        assert_eq!(diag["outcome"], "partial");
        assert_eq!(diag["run_id"], run);
        assert_eq!(diag["events_written"], 0);
        assert_eq!(
            diag["steps"],
            json!({"run_end":"already_done",
            "pending_cleanup":"failed","deferred_cleanup":"not_started"})
        );
        assert_eq!(fs::read(&run_file).unwrap(), before);
    }
    fs::remove_dir(pending).unwrap();
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["already_ended"], json!(true));
    assert!(!cli.deferred_record(&run).exists());
    let _ = fs::remove_dir_all(&other);

    // A second deferred Run ended here directly.
    let (second, _) = cli.start();
    let file = cli.write(&[api("B-req", "2026-12-08T10:00:02.000Z")]);
    cli.ingest(&file, None);
    assert!(cli.defer(&[]).status.success());
    assert!(cli.deferred_record(&second).exists());
    let ended = run_art(
        &cli.root,
        &cli.root.join("config.json"),
        &[
            "--data-repo",
            data.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "run",
            "end",
            "--status",
            "succeeded",
            "--completeness",
            "partial",
            "--gap-reason",
            "missing_response_records",
            "--run",
            &second,
            "--year-month",
            "2026-12",
        ],
    );
    assert!(ended.status.success(), "{ended:?}");
    assert!(!cli.deferred_record(&second).exists());
}

/// The lines of a session whose last request has no answer yet.
pub(super) fn unanswered() -> Vec<String> {
    vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
    ]
}

/// The JSON error a refused command printed.
fn error_of(out: &std::process::Output) -> Value {
    serde_json::from_slice(&out.stderr).unwrap()
}

/// A Run deferred in a linked worktree is closed from another worktree of
/// the repository once the first is gone, and its end leaves the pointer of
/// that other worktree alone.
#[test]
fn a_deferred_run_outlives_its_worktree() {
    let cli = Cli::new();
    let wt = cli.root.join("wt");
    let linked = cli.root.join(".git/worktrees/wt");
    fs::create_dir_all(&linked).unwrap();
    fs::write(linked.join("commondir"), "../..\n").unwrap();
    fs::write(linked.join("HEAD"), "ref: refs/heads/wt\n").unwrap();
    fs::create_dir_all(&wt).unwrap();
    fs::write(wt.join(".git"), "gitdir: ../.git/worktrees/wt\n").unwrap();
    let data = cli.root.join("data");
    let config = cli.root.join("config.json");
    let in_wt = |args: &[&str]| {
        let mut all = vec![
            "--data-repo",
            data.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
        ];
        all.extend_from_slice(args);
        let out = run_art(&wt, &config, &all);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice::<Value>(&out.stdout).unwrap()
    };
    let started = in_wt(&[
        "run",
        "start",
        "--task",
        "gh:illusion-tech/demo#1",
        "--harness",
        "anthropic/claude-code/desktop",
    ]);
    let run = started["run_id"].as_str().unwrap().to_owned();
    let mut lines = unanswered();
    let file = cli.write(&lines);
    in_wt(&["ingest", "claude-code", "--file", &file]);
    in_wt(&["run", "defer", "--status", "succeeded"]);
    // The record lives in the common directory, not in the worktree's.
    assert!(cli.deferred_record(&run).exists());
    let (other, _) = cli.start();
    lines.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
    cli.write(&lines);
    fs::remove_dir_all(&wt).unwrap();
    fs::remove_dir_all(&linked).unwrap();
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["completeness"], json!("complete"));
    assert_eq!(
        cli.json(&["run", "status"])["active"]["run_id"],
        json!(other)
    );
}

/// The cutoff closes ranges where a unit starts. A request that started
/// before it stays in the Run when its result comes later (as B does in
/// `a_deferred_run_is_closed_once_its_session_stops`), but a cutoff before
/// a unit already written is refused: a shorter range cannot take it back.
#[test]
fn a_cutoff_cannot_take_back_written_usage() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.write(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
        reply("B", "B-req", "2026-12-08T10:00:03.000Z"),
        progress("2026-12-08T10:00:04.000Z"),
    ]);
    cli.ingest(&file, None);
    assert_eq!(Cli::requests_in(&run_file), 2);
    let before_b = (T + 1_000).to_string();
    refused(
        &cli.defer(&["--until-ms", &before_b]),
        "deferred_until_before_written",
    );
    assert_eq!(cli.json(&["run", "status"])["active"]["run_id"], json!(run));
    assert!(!cli.deferred_record(&run).exists());
}

/// Windows lets another process read the record while preventing deletion.
#[cfg(windows)]
#[test]
fn repeated_finalize_cleanup_reports_the_committed_end() {
    use std::os::windows::fs::OpenOptionsExt;
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.write(&unanswered());
    cli.ingest(&file, None);
    assert!(cli.defer(&[]).status.success());
    let held = fs::File::options()
        .read(true)
        .share_mode(3)
        .open(cli.deferred_record(&run))
        .unwrap();
    let finalize = ["run", "finalize", "--run", &run, "--allow-partial"];
    let attempt = |step: &str| {
        let out = cli.art(&finalize);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let diag = error_of(&out);
        assert_eq!(diag["code"], "deferred_cleanup_failed");
        assert_eq!(diag["retry"], "verify_target");
        assert_eq!(diag["outcome"], "partial");
        assert_eq!(diag["steps"]["run_end"], step);
        assert_eq!(diag["steps"]["deferred_cleanup"], "failed");
        assert_eq!(diag["run_id"], run);
        diag
    };
    assert!(attempt("completed")["events_written"].as_u64().unwrap() > 0);
    let before = fs::read(&run_file).unwrap();
    let again = attempt("already_done");
    assert_eq!(again["steps"]["pending_cleanup"], "completed");
    assert_eq!(again["events_written"], 0);
    drop(held);
    assert_eq!(cli.json(&finalize)["already_ended"], true);
    assert_eq!(fs::read(&run_file).unwrap(), before);
}

/// Only finalize ends a deferred Run as complete. Another end takes the
/// lock of its record, fails while finalize holds it, and ends the Run only
/// as partial or unknown.
#[test]
fn run_end_yields_to_finalize() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.write(&unanswered());
    cli.ingest(&file, None);
    assert!(cli.defer(&[]).status.success());
    let end = |extra: &[&str]| {
        let mut args = vec![
            "run",
            "end",
            "--status",
            "succeeded",
            "--run",
            &run,
            "--year-month",
            "2026-12",
        ];
        args.extend_from_slice(extra);
        cli.art(&args)
    };
    refused(&end(&[]), "deferred_run_needs_finalize");
    let partial = [
        "--completeness",
        "partial",
        "--gap-reason",
        "missing_response_records",
    ];
    let lock = cli
        .root
        .join(".git/art/deferred")
        .join(format!("{run}.lock"));
    let holder = fs::File::create(&lock).unwrap();
    holder.lock().unwrap();
    for busy in [
        end(&partial),
        cli.art(&["run", "finalize", "--run", &run]),
        cli.art(&["--lang", "zh-CN", "run", "finalize", "--run", &run]),
    ] {
        assert_eq!(busy.status.code(), Some(1), "{busy:?}");
        let diag = error_of(&busy);
        assert_eq!(diag["code"], "lock_held");
        assert_eq!(diag["retry"], "wait");
        assert_eq!(diag["outcome"], "failed");
    }
    assert!(!fs::read_to_string(&run_file).unwrap().contains("run_ended"));
    drop(holder);
    let ended = end(&partial);
    assert!(ended.status.success(), "{ended:?}");
    assert!(!cli.deferred_record(&run).exists());
}

/// A unit that only `--finalize` would publish, without a terminal record,
/// proves no complete Run: finalize writes nothing and leaves the Run open
/// unless told to end it as partial.
#[test]
fn finalize_writes_no_unterminated_unit_by_default() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.write(&unanswered());
    cli.ingest(&file, None);
    assert!(cli.defer(&[]).status.success());
    let before = fs::read_to_string(&run_file).unwrap();
    // The session stops without answering B.
    let held = cli.art(&["run", "finalize", "--run", &run]);
    refused(&held, "finalize_incomplete");
    let error = error_of(&held);
    assert_eq!(error["imports"][0]["unterminated"], json!(1));
    assert_eq!(error["imports"][0].get("events_written"), None);
    assert_eq!(fs::read_to_string(&run_file).unwrap(), before);
    let closed = cli.json(&["run", "finalize", "--run", &run, "--allow-partial"]);
    assert_eq!(
        (&closed["completeness"], &closed["gap_reason"]),
        (&json!("partial"), &json!("missing_response_records"))
    );
    assert!(closed["imports"][0]["events_written"].as_u64().unwrap() > 0);
}

/// finalize imports only the source the Run was deferred with, grown or
/// not: another file at the same path is refused.
#[test]
fn finalize_refuses_another_source_at_the_same_path() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.write(&unanswered());
    cli.ingest(&file, None);
    assert!(cli.defer(&[]).status.success());
    let before = fs::read_to_string(&run_file).unwrap();
    cli.write(&[
        api("X-req", "2026-12-08T09:59:58.000Z"),
        reply("X", "X-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
    ]);
    let out = cli.art(&["run", "finalize", "--run", &run]);
    refused(&out, "finalize_incomplete");
    let error = error_of(&out);
    assert!(
        error["imports"][0]["error"]
            .as_str()
            .unwrap()
            .contains("deferred_source_changed"),
        "{error}"
    );
    assert_eq!(fs::read_to_string(&run_file).unwrap(), before);
    assert!(cli.deferred_record(&run).exists());
}

/// A deferral stopped after its record was saved is completed by running it
/// again: the record keeps its cutoff, other options are refused, and a lock
/// file its holder left behind blocks nothing.
#[test]
fn an_interrupted_deferral_is_completed_not_replaced() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let file = cli.write(&unanswered());
    cli.ingest(&file, None);
    let pointer = cli.root.join(".git/art/active-run.json");
    let pending = cli.pending_record(&run);
    let (saved_pointer, saved_pending) = (fs::read(&pointer).unwrap(), fs::read(&pending).unwrap());
    let until = (T + 2_500).to_string();
    assert!(cli.defer(&["--until-ms", &until]).status.success());
    let first = fs::read_to_string(cli.deferred_record(&run)).unwrap();
    // As if the process had stopped after saving the record.
    fs::write(&pointer, saved_pointer).unwrap();
    fs::write(&pending, saved_pending).unwrap();
    fs::write(
        cli.root
            .join(".git/art/deferred")
            .join(format!("{run}.lock")),
        "pid=1\n",
    )
    .unwrap();
    let conflict = cli.art(&["run", "defer", "--status", "failed"]);
    refused(&conflict, "deferred_record_conflict");
    assert_eq!(error_of(&conflict)["retry"], "verify_target");
    let again = cli.defer(&[]);
    assert!(again.status.success(), "{again:?}");
    let out: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(out["until_ms"], json!(T + 2_500));
    assert_eq!(
        fs::read_to_string(cli.deferred_record(&run)).unwrap(),
        first
    );
    assert_eq!(cli.json(&["run", "status"])["active"], Value::Null);
    assert!(!pending.exists());
}

/// defer binds each range to the content its import read: a file replaced
/// before the deferral is refused, a file that only grew is accepted.
#[test]
fn defer_binds_the_content_the_import_read() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let mut lines = unanswered();
    let file = cli.write(&lines);
    cli.ingest(&file, None);
    // Old pending records can predate the length used to bind the prefix.
    let pending = cli.pending_record(&run);
    let saved = fs::read(&pending).unwrap();
    let mut old: Value = serde_json::from_slice(&saved).unwrap();
    old["imports"][0]
        .as_object_mut()
        .unwrap()
        .remove("snapshot_len");
    fs::write(&pending, old.to_string()).unwrap();
    refused(&cli.defer(&[]), "deferred_import_unbound");
    fs::write(pending, saved).unwrap();
    // Another session's transcript takes the path before the deferral.
    cli.write(&[
        api("X-req", "2026-12-08T09:59:58.000Z"),
        reply("X", "X-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        progress("2026-12-08T10:00:02.000Z"),
    ]);
    let changed = cli.defer(&[]);
    refused(&changed, "deferred_source_changed");
    assert_eq!(error_of(&changed)["retry"], "verify_target");
    assert_eq!(cli.json(&["run", "status"])["active"]["run_id"], json!(run));
    assert!(!cli.deferred_record(&run).exists());
    // The source the import read, grown since, is accepted.
    lines.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
    cli.write(&lines);
    let deferred = cli.defer(&[]);
    assert!(deferred.status.success(), "{deferred:?}");
}

/// A range that ends before it starts selects nothing; the import fails
/// rather than record it.
#[test]
fn an_inverted_range_is_refused() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let file = cli.write(&unanswered());
    let (since, until) = ((T + 2_000).to_string(), (T - 2_000).to_string());
    for reader in ["claude-code", "claude-code-otel"] {
        refused(
            &cli.art(&[
                "ingest",
                reader,
                "--file",
                &file,
                "--since-ms",
                &since,
                "--until-ms",
                &until,
            ]),
            "inverted_range",
        );
    }
    assert_eq!(Cli::requests_in(&run_file), 0);
    assert!(!cli.pending_record(&run).exists());
}

/// What an import read binds the source only once it names its session:
/// an empty read, or file history alone, begins any transcript, so another
/// session taking the path would pass for growth.
#[test]
fn defer_needs_the_session_the_import_read() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let file = cli.write(&unanswered());
    cli.ingest(&file, None);
    let second = cli.root.join("second.jsonl");
    let other = second.to_str().unwrap();
    let history = r#"{"type":"file-history-snapshot","messageId":"m1","snapshot":{"messageId":"m1","trackedFileBackups":{},"timestamp":"2026-12-08T09:59:57.000Z"},"isSnapshotUpdate":false}"#;
    let session = [
        api("D-req", "2026-12-08T10:00:01.000Z"),
        reply("D", "D-req", "2026-12-08T10:00:01.500Z"),
        progress("2026-12-08T10:00:01.800Z"),
    ]
    .map(|line| line.replace(r#""sessionId":"S""#, r#""sessionId":"S2""#));
    for read in ["", &format!("{history}\n")] {
        fs::write(&second, read).unwrap();
        cli.ingest(other, None);
        // A session then writes to the path: growth, as far as bytes go.
        fs::write(&second, format!("{read}{}\n", session.join("\n"))).unwrap();
        refused(&cli.defer(&[]), "deferred_source_unidentified");
        assert_eq!(cli.json(&["run", "status"])["active"]["run_id"], json!(run));
        assert!(!cli.deferred_record(&run).exists());
    }
    // Imported once the session has written to it, the source is bound.
    cli.ingest(other, None);
    let deferred = cli.defer(&[]);
    assert!(deferred.status.success(), "{deferred:?}");
}

/// After the deferral only finalize imports into the Run: an explicit
/// import is refused, so nothing past the cutoff enters it this way, and
/// finalize still takes the late answer of a request started before it.
#[test]
fn a_deferred_run_takes_imports_only_from_finalize() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let mut lines = unanswered();
    let file = cli.write(&lines);
    cli.ingest(&file, None);
    let until = (T + 2_500).to_string();
    assert!(cli.defer(&["--until-ms", &until]).status.success());
    lines.extend([
        reply("B", "B-req", "2026-12-08T10:00:03.000Z"),
        progress("2026-12-08T10:00:03.500Z"),
        api("C-req", "2026-12-08T10:00:04.000Z"),
        reply("C", "C-req", "2026-12-08T10:00:05.000Z"),
        progress("2026-12-08T10:00:06.000Z"),
    ]);
    cli.write(&lines);
    refused(
        &cli.art(&[
            "ingest",
            "claude-code",
            "--file",
            &file,
            "--run",
            &run,
            "--year-month",
            "2026-12",
        ]),
        "deferred_run_import",
    );
    assert_eq!(Cli::requests_in(&run_file), 1);
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["completeness"], json!("complete"));
    // A and B, started before the cutoff; not C.
    assert_eq!(Cli::requests_in(&run_file), 2);
}

/// What another repository wrote into a deferred Run is checked before the
/// end: usage past the cutoff leaves the Run open and nothing written.
#[test]
fn finalize_refuses_a_run_written_past_its_cutoff() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let mut lines = unanswered();
    let file = cli.write(&lines);
    cli.ingest(&file, None);
    let until = (T + 2_500).to_string();
    assert!(cli.defer(&["--until-ms", &until]).status.success());
    lines.extend([
        reply("B", "B-req", "2026-12-08T10:00:03.000Z"),
        progress("2026-12-08T10:00:03.500Z"),
        api("C-req", "2026-12-08T10:00:04.000Z"),
        reply("C", "C-req", "2026-12-08T10:00:05.000Z"),
        progress("2026-12-08T10:00:06.000Z"),
    ]);
    cli.write(&lines);
    // A clone of the repository sees no deferred record.
    let other = temp_dir("claude-range-defer-clone");
    init_empty_repo(&other);
    let data = cli.root.join("data");
    let imported = run_art(
        &other,
        &cli.root.join("config.json"),
        &[
            "--data-repo",
            data.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
            "ingest",
            "claude-code",
            "--file",
            &file,
            "--run",
            &run,
            "--year-month",
            "2026-12",
        ],
    );
    assert!(imported.status.success(), "{imported:?}");
    let before = fs::read_to_string(&run_file).unwrap();
    refused(
        &cli.art(&["run", "finalize", "--run", &run]),
        "deferred_run_outside_cutoff",
    );
    assert_eq!(fs::read_to_string(&run_file).unwrap(), before);
    assert!(cli.deferred_record(&run).exists());
    let _ = fs::remove_dir_all(&other);
}

/// A tool belongs to the range of its request: a cutoff after the request's
/// start but before the tool's keeps both, and the Run closes as complete.
#[test]
fn a_tool_is_placed_at_its_request() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let file = cli.write(&[
        api("A-req", "2026-12-08T09:59:58.000Z"),
        tool_reply("A", "A-req", "2026-12-08T10:00:00.000Z", "t1"),
        tool_result("t1", "2026-12-08T10:00:01.000Z"),
        progress("2026-12-08T10:00:02.000Z"),
    ]);
    cli.ingest(&file, None);
    let between = (T - 1_000).to_string();
    let deferred = cli.defer(&["--until-ms", &between]);
    assert!(deferred.status.success(), "{deferred:?}");
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["completeness"], json!("complete"));
}

/// A request without its `api-request` record starts at the first record of
/// its message, as the transcript selects it, not at its end: a cutoff
/// between the two keeps it in the Run.
#[test]
fn a_request_without_its_api_request_is_placed_at_its_first_record() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let block = |uuid: &str, time: &str, stop: Value| {
        let mut r: Value = serde_json::from_str(&reply("A", "A-req", time)).unwrap();
        r["uuid"] = json!(uuid);
        r["message"]["stop_reason"] = stop;
        r.to_string()
    };
    let file = cli.write(&[
        block("A-a1", "2026-12-08T09:59:59.000Z", Value::Null),
        block("A-a2", "2026-12-08T10:00:01.000Z", json!("end_turn")),
        progress("2026-12-08T10:00:02.000Z"),
    ]);
    cli.ingest(&file, None);
    assert_eq!(Cli::requests_in(&run_file), 1);
    let cutoff = T.to_string();
    let deferred = cli.defer(&["--until-ms", &cutoff]);
    assert!(deferred.status.success(), "{deferred:?}");
    let closed = cli.json(&["run", "finalize", "--run", &run]);
    assert_eq!(closed["completeness"], json!("complete"));
    assert_eq!(Cli::requests_in(&run_file), 1);
}

/// A request that two files show starts at its `api-request` when the Run
/// holds one, else at the earliest first record of its message in either
/// file: a copy holding only its later block moves it past no cutoff, in
/// whichever order the files were imported.
#[test]
fn a_request_from_two_files_is_placed_alike_in_either_order() {
    let block = |uuid: &str, time: &str, stop: Value| {
        let mut r: Value = serde_json::from_str(&reply("A", "A-req", time)).unwrap();
        r["uuid"] = json!(uuid);
        r["message"]["stop_reason"] = stop;
        r.to_string()
    };
    let last = block("A-a2", "2026-12-08T10:00:01.000Z", json!("end_turn"));
    for with_api in [false, true] {
        let first = if with_api {
            api("A-req", "2026-12-08T09:59:59.000Z")
        } else {
            block("A-a1", "2026-12-08T09:59:59.000Z", Value::Null)
        };
        for copy_first in [false, true] {
            let cli = Cli::new();
            let (run, run_file) = cli.start();
            let full = cli.write(&[
                first.clone(),
                last.clone(),
                progress("2026-12-08T10:00:02.000Z"),
            ]);
            // The copy holds the later block only, still unanswered as far
            // as it shows, so it writes nothing and stays pending.
            let copy = cli.root.join("copy.jsonl");
            fs::write(&copy, format!("{last}\n")).unwrap();
            let copy = copy.to_str().unwrap().to_owned();
            let order = if copy_first {
                [&copy, &full]
            } else {
                [&full, &copy]
            };
            for file in order {
                cli.ingest(file, None);
            }
            assert_eq!(Cli::requests_in(&run_file), 1);
            let cutoff = T.to_string();
            let deferred = cli.defer(&["--until-ms", &cutoff]);
            assert!(
                deferred.status.success(),
                "api {with_api}, copy first {copy_first}: {deferred:?}"
            );
            let closed = cli.json(&["run", "finalize", "--run", &run]);
            assert_eq!(closed["completeness"], json!("complete"));
            assert_eq!(Cli::requests_in(&run_file), 1);
        }
    }
}

/// An ended Run takes imports again, even while a deferred record of it is
/// left here, as when it was ended from a clone that cannot see the record.
#[test]
fn an_ended_run_takes_imports_despite_a_left_record() {
    let cli = Cli::new();
    let (run, _) = cli.start();
    let file = cli.write(&unanswered());
    cli.ingest(&file, None);
    assert!(cli.defer(&[]).status.success());
    let record = fs::read(cli.deferred_record(&run)).unwrap();
    cli.json(&[
        "run",
        "end",
        "--status",
        "succeeded",
        "--run",
        &run,
        "--year-month",
        "2026-12",
        "--completeness",
        "partial",
        "--gap-reason",
        "missing_response_records",
    ]);
    fs::write(cli.deferred_record(&run), record).unwrap();
    cli.json(&[
        "ingest",
        "claude-code",
        "--file",
        &file,
        "--run",
        &run,
        "--year-month",
        "2026-12",
    ]);
    assert!(!cli.pending_record(&run).exists());
}

/// finalize commits every range and the end together or nothing: a range
/// that is not clean keeps the late records of a clean one out too, and
/// `--allow-partial` writes both with the end.
#[test]
fn finalize_writes_all_ranges_or_none() {
    let cli = Cli::new();
    let (run, run_file) = cli.start();
    let mut first = vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
        api("B-req", "2026-12-08T10:00:02.000Z"),
    ];
    let file = cli.write(&first);
    cli.ingest(&file, None);
    let second = cli.root.join("second.jsonl");
    let other_session = |line: String| line.replace(r#""sessionId":"S""#, r#""sessionId":"S2""#);
    fs::write(
        &second,
        [
            api("D-req", "2026-12-08T10:00:01.000Z"),
            reply("D", "D-req", "2026-12-08T10:00:01.500Z"),
            progress("2026-12-08T10:00:01.800Z"),
            api("E-req", "2026-12-08T10:00:02.000Z"),
        ]
        .into_iter()
        .map(|line| format!("{}\n", other_session(line)))
        .collect::<String>(),
    )
    .unwrap();
    cli.ingest(second.to_str().unwrap(), None);
    assert!(cli.defer(&[]).status.success());
    // The first session answers B; the second never answers E.
    first.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
    cli.write(&first);
    let before = fs::read_to_string(&run_file).unwrap();
    let out = cli.art(&["run", "finalize", "--run", &run]);
    refused(&out, "finalize_incomplete");
    assert_eq!(fs::read_to_string(&run_file).unwrap(), before);
    let closed = cli.json(&["run", "finalize", "--run", &run, "--allow-partial"]);
    assert_eq!(closed["completeness"], json!("partial"));
    let end = fs::read_to_string(&run_file).unwrap();
    assert!(end.contains(r#""event_type":"run_ended""#));
    // A, B and D, and the unanswered E as an incomplete attempt.
    assert_eq!(Cli::requests_in(&run_file), 4);
}

#[test]
fn transcript_run_self_requests_share_the_usage_and_timing_population() {
    let at = 1607421600000_i64;
    let cli = Cli::new();
    cli.start();
    let file = cli.write(&[
        api("A-req", "2020-12-08T10:00:00.000Z"),
        reply("A", "A-req", "2020-12-08T10:00:01.000Z"),
        api("B-req", "2020-12-08T10:00:03.000Z"),
        reply("B", "B-req", "2020-12-08T10:00:04.000Z"),
    ]);
    let args = ["ingest", "claude-code", "--file", &file, "--finalize"];
    cli.json(&args);
    assert_eq!(cli.json(&args)["events_written"], 0);
    cli.json(&["run", "end", "--status", "succeeded"]);
    let report = || cli.json(&["report", "task", "gh:illusion-tech/demo#1"]);
    let row = report();
    let timing = &row["runs"][0]["timing"];
    assert_eq!(row["single_model_requests"], 2);
    assert_eq!(timing["observed_requests"], 2);
    assert_eq!(timing["timed_requests"], 2);
    assert_eq!(timing["first_observed_at_ms"], at);
    assert_eq!(timing["last_observed_at_ms"], at + 4000);
    assert_eq!(timing["observation_span_ms"], 4000);
    assert_eq!(
        timing["diagnostics"],
        json!(["all_observed_requests_before_registration"])
    );
    cli.json(&["validate"]);
    cli.json(&["sync", "rebuild"]);
    assert_eq!(report(), row);
}

#[path = "readiness.rs"]
mod readiness;
