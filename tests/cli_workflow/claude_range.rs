//! Range import of Claude Code session transcripts through the CLI.
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{init_empty_repo, run_art, temp_dir};

/// 2026-12-08T10:00:00Z.
const T: i64 = 1_796_724_000_000;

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

struct Cli {
    root: PathBuf,
}

impl Cli {
    fn new() -> Self {
        let root = temp_dir("claude-range");
        init_empty_repo(&root);
        super::declare_datasets(&root.join("data"));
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

    fn start(&self) -> (String, PathBuf) {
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

    fn write(&self, lines: &[String]) -> String {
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
    assert_eq!(
        (
            first["events_written"].clone(),
            first["pending_requests"].clone()
        ),
        (json!(0), json!(1))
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
    assert_eq!(b["events_written"], 1);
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
    assert_eq!(
        (
            again["events_written"].clone(),
            again["pending_requests"].clone()
        ),
        (json!(1), json!(0))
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
    assert_eq!(
        (
            import["events_written"].clone(),
            import["pending_requests"].clone()
        ),
        (json!(0), json!(1))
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
    assert_eq!(cli.json(&write)["events_written"], 1);
    assert_eq!(requests(&log), 1);
    let before = fs::read(&log).unwrap();
    assert_eq!(cli.json(&write)["events_written"], 0);
    let copy = cli.root.join("renamed.jsonl");
    fs::copy(&file, &copy).unwrap();
    let replay = cli.json(&[
        "ingest",
        "claude-code",
        "--file",
        copy.to_str().unwrap(),
        "--run",
        &id,
    ]);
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

    fn ingest(&self, file: &str, until: Option<i64>) -> Value {
        let until = until.map(|t| t.to_string());
        let mut args = vec!["ingest", "claude-code", "--file", file];
        if let Some(until) = &until {
            args.extend(["--until-ms", until]);
        }
        self.json(&args)
    }

    fn pending_record(&self, run: &str) -> PathBuf {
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

fn refused(out: &std::process::Output, code: &str) {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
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
    fs::write(&lock, "").unwrap();
    let held = cli.art(&["ingest", "claude-code", "--file", &file]);
    assert!(!held.status.success(), "{held:?}");
    assert_eq!(fs::read_to_string(&run_file).unwrap(), before);
    fs::remove_file(&lock).unwrap();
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

impl Cli {
    fn defer(&self, extra: &[&str]) -> std::process::Output {
        let mut args = vec!["run", "defer", "--status", "succeeded"];
        args.extend_from_slice(extra);
        self.art(&args)
    }

    fn deferred_record(&self, run: &str) -> PathBuf {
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

/// A Run that imports its own session defers its end: the record keeps
/// every range, closed at the moment of deferring, and releases the
/// pointer; once the session stops, `finalize` imports the ranges again
/// with `--finalize` and ends the Run as complete.
#[test]
fn a_deferred_run_is_closed_once_its_session_stops() {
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

/// A deferred Run that another worktree ended needs no import: `finalize`
/// removes its record. An end in this repository removes it as well.
#[test]
fn an_ended_run_waits_for_no_finalize() {
    let cli = Cli::new();
    let (run, _) = cli.start();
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
