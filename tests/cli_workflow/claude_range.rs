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
