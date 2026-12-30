//! Schema v2 acceptance: one identity rule for writers, readers and validate.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;

use super::{run_art, run_git, temp_dir};

const CODEX_CLI: &str = concat!(
    r#"{"type":"thread.started","thread_id":"th_private"}"#,
    "\n",
    r#"{"timestamp_ms":1000,"type":"turn.completed","model":"demo","usage":{"input_tokens":10,"output_tokens":2}}"#,
    "\n",
);

const DESKTOP: &str = concat!(
    r#"{"ordinal":0,"type":"session_meta","payload":{"id":"S"}}"#,
    "\n",
    r#"{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"R1","usage":{"input_tokens":12,"output_tokens":3}}}"#,
    "\n",
    r#"{"ordinal":2,"type":"token_usage_record","payload":{"response_id":"R2","usage":{"input_tokens":5,"output_tokens":1}}}"#,
    "\n",
);

/// The work item that a test label names, of the repository that
/// `Env::new` declares.
fn item(label: &str) -> String {
    let number = match label {
        "demo" => 1,
        "alpha" => 2,
        "beta" => 3,
        _ => panic!("unknown label {label}"),
    };
    super::support::task(number)
}

struct Env {
    root: PathBuf,
    data: String,
}

impl Env {
    fn new(label: &str) -> Self {
        let root = temp_dir(label);
        run_git(&root, &["init", "--template=", "-b", "main"]);
        let data = root.join("data");
        for repo in ["demo", "demo2"] {
            super::support::declare(&data, repo);
        }
        let data = data.to_str().unwrap().to_owned();
        Self { root, data }
    }

    fn art_in(&self, cwd: &Path, repo: &str, args: &[&str]) -> Output {
        let mut opts = vec!["--data-repo", &self.data, "--repo", repo, "--json"];
        opts.extend_from_slice(args);
        run_art(cwd, &self.root.join("config.json"), &opts)
    }

    fn art(&self, repo: &str, args: &[&str]) -> Output {
        self.art_in(&self.root, repo, args)
    }

    fn json(&self, repo: &str, args: &[&str]) -> Value {
        let out = self.art(repo, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// Start and end a Run so later imports name it explicitly.
    fn run(&self, repo: &str, task: &str) -> (String, String, PathBuf) {
        let task = item(task);
        let started = self.json(
            repo,
            &[
                "run",
                "start",
                "--harness",
                "openai/codex/cli",
                "--task",
                &task,
            ],
        );
        self.json(repo, &["run", "end", "--status", "succeeded"]);
        let path = PathBuf::from(started["jsonl_path"].as_str().unwrap());
        let month = path
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .to_owned();
        (started["run_id"].as_str().unwrap().to_owned(), month, path)
    }

    fn write(&self, name: &str, content: &str) -> String {
        let path = self.root.join(name);
        fs::write(&path, content).unwrap();
        path.to_str().unwrap().to_owned()
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn error(out: &Output) -> Value {
    serde_json::from_slice(&out.stderr).unwrap_or_else(|_| panic!("{out:?}"))
}

#[test]
fn v1_run_files_are_rejected_before_append_and_rebuild() {
    let env = Env::new("v2-reject-v1");
    let (run, month, path) = env.run("demo", "demo");
    let log = env.write("cli.jsonl", CODEX_CLI);
    let import = [
        "ingest",
        "codex",
        "--execution-id",
        "e1",
        "--run",
        &run,
        "--year-month",
        &month,
        "--file",
        &log,
    ];
    env.json("demo", &import);
    let v1: String = fs::read_to_string(&path)
        .unwrap()
        .replace(r#""schema_version":3"#, r#""schema_version":1"#);
    fs::write(&path, &v1).unwrap();

    let out = env.art("demo", &import);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        error(&out)["error"]
            .as_str()
            .unwrap()
            .contains("unsupported_schema_version")
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), v1);

    let rebuild = env.art("demo", &["sync", "rebuild", "--db", "cache.sqlite"]);
    assert_eq!(rebuild.status.code(), Some(1), "{rebuild:?}");
    assert!(String::from_utf8_lossy(&rebuild.stderr).contains("unsupported_schema_version"));
    for (failure, kind) in [(&out, "validation"), (&rebuild, "runtime")] {
        let diag = error(failure);
        assert_eq!(diag["kind"], kind);
        assert_eq!(diag["code"], "unsupported_schema_version");
        assert_eq!(diag["retry"], "never");
    }
}

#[test]
fn validate_rejects_unhashed_or_inconsistent_anchors() {
    let env = Env::new("v2-anchor-format");
    let (run, month, path) = env.run("demo", "demo");
    let log = env.write("cli.jsonl", CODEX_CLI);
    env.json(
        "demo",
        &[
            "ingest",
            "codex",
            "--execution-id",
            "e1",
            "--run",
            &run,
            "--year-month",
            &month,
            "--file",
            &log,
        ],
    );
    let original = fs::read_to_string(&path).unwrap();
    env.json("demo", &["validate"]);
    let anchor = original
        .split(r#""source_anchor":""#)
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_owned();
    assert!(anchor.starts_with("src_") && anchor.len() == 36);

    // A plain upstream ID published as the anchor.
    fs::write(&path, original.replace(&anchor, "th_private")).unwrap();
    assert_eq!(env.art("demo", &["validate"]).status.code(), Some(2));

    // Two different valid digests in provenance and counter stream.
    let other = format!("src_{}", "0".repeat(32));
    let mut lines: Vec<String> = original.lines().map(str::to_owned).collect();
    let request = lines
        .iter()
        .position(|line| line.contains("request_completed"))
        .unwrap();
    let mut event: Value = serde_json::from_str(&lines[request]).unwrap();
    assert!(event["counter_stream"].is_object(), "{event}");
    event["counter_stream"]["source_anchor"] = other.clone().into();
    lines[request] = event.to_string();
    fs::write(&path, lines.join("\n") + "\n").unwrap();
    assert_eq!(env.art("demo", &["validate"]).status.code(), Some(2));
}

#[test]
fn one_desktop_response_is_claimed_once_per_data_repo() {
    let env = Env::new("v2-two-repos");
    let (run_a, month_a, _) = env.run("demo", "demo");
    let (run_b, month_b, _) = env.run("demo2", "demo");
    let log = env.write("desktop.jsonl", DESKTOP);
    let import = |repo: &str, run: &str, month: &str, range: &[&str]| {
        let mut args = vec![
            "ingest",
            "codex",
            "--run",
            run,
            "--year-month",
            month,
            "--file",
            &log,
        ];
        args.extend_from_slice(range);
        env.art(repo, &args)
    };
    let first = import("demo", &run_a, &month_a, &["--to-ordinal", "1"]);
    assert!(first.status.success(), "{first:?}");
    // The other repo cannot claim the same response.
    let claimed = import("demo2", &run_b, &month_b, &["--to-ordinal", "1"]);
    assert_eq!(claimed.status.code(), Some(2), "{claimed:?}");
    // A disjoint range still belongs to the other Run.
    let disjoint = import("demo2", &run_b, &month_b, &["--from-ordinal", "2"]);
    assert!(disjoint.status.success(), "{disjoint:?}");
    env.json("demo", &["validate"]);
}

#[test]
fn a_cumulative_counter_spans_runs_and_worktrees() {
    let env = Env::new("v2-counter");
    let (run_a, month_a, _) = env.run("demo", "demo");
    let (run_b, month_b, _) = env.run("demo", "demo");
    let snapshot = |input: u64| {
        format!(
            "{}
{{\"timestamp_ms\":2000,\"type\":\"turn.completed\",\"model\":\"m\",\"usage\":{{\"input_tokens\":{input},\"output_tokens\":1}}}}
",
            r#"{"type":"thread.started","thread_id":"S"}"#
        )
    };
    let first = env.write("a.jsonl", &snapshot(10));
    let second = env.write("b.jsonl", &snapshot(15));
    let import = |cwd: &Path, run: &str, month: &str, file: &str| {
        let execution = if file.ends_with("a.jsonl") {
            "E1"
        } else {
            "E2"
        };
        env.art_in(
            cwd,
            "demo",
            &[
                "ingest",
                "codex",
                "--execution-id",
                execution,
                "--producer-id",
                "prod_x",
                "--run",
                run,
                "--year-month",
                month,
                "--file",
                file,
            ],
        )
    };
    assert!(import(&env.root, &run_a, &month_a, &first).status.success());
    assert!(
        import(&env.root, &run_b, &month_b, &second)
            .status
            .success()
    );
    // Replaying from another worktree finds the same records.
    let other = env.root.join("other-worktree");
    fs::create_dir(&other).unwrap();
    run_git(&other, &["init", "--template=", "-b", "main"]);
    let replay = import(&other, &run_b, &month_b, &second);
    assert!(replay.status.success(), "{replay:?}");
    let replay: Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(replay["events_written"], 0);

    env.json("demo", &["validate"]);
    env.json("demo", &["sync", "rebuild", "--db", "cache.sqlite"]);
    let report = env.json("demo", &["report", "task", &item("demo")]);
    assert_eq!(report["observed_input_tokens"], 5, "{report}");
}

#[test]
fn adapters_report_input_problems_as_validation_errors() {
    let env = Env::new("v2-error-kinds");
    let (run, month, _) = env.run("demo", "demo");
    let claude = env.write(
        "claude.jsonl",
        r#"{"type":"result","uuid":"U","session_id":"S","usage":{"input_tokens":1,"output_tokens":1}}"#,
    );
    let anonymous = env.write(
        "anonymous.jsonl",
        r#"{"type":"result","usage":{"input_tokens":1,"output_tokens":1}}"#,
    );
    let codex = env.write("codex.jsonl", CODEX_CLI);
    let missing = env.root.join("missing.jsonl");
    let missing = missing.to_str().unwrap();
    let cases: [(&str, &str, &[&str], i32, &str); 6] = [
        (
            "claude-code",
            &claude,
            &["--source-anchor", "T"],
            2,
            "validation",
        ),
        ("claude-code", &anonymous, &[], 2, "validation"),
        ("claude-code", missing, &[], 1, "runtime"),
        (
            "codex",
            &codex,
            &["--execution-id", "e", "--source-anchor", "T"],
            2,
            "validation",
        ),
        ("codex", &codex, &[], 2, "validation"),
        ("codex", missing, &["--execution-id", "e"], 1, "runtime"),
    ];
    for (adapter, file, extra, code, kind) in cases {
        for import in [false, true] {
            let mut args = if import {
                vec![
                    "ingest",
                    adapter,
                    "--run",
                    &run,
                    "--year-month",
                    &month,
                    "--file",
                    file,
                ]
            } else {
                vec!["ingest", "inspect", adapter, "--file", file]
            };
            args.extend_from_slice(extra);
            let out = env.art("demo", &args);
            assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
            assert_eq!(error(&out)["kind"], kind, "{args:?}");
        }
    }
}

#[test]
fn a_counter_continued_in_another_repo_counts_once() {
    let env = Env::new("v2-counter-repos");
    let (run_a, month_a, _) = env.run("demo", "alpha");
    let (run_b, month_b, _) = env.run("demo2", "beta");
    let snapshot = |at: u64, input: u64| {
        format!(
            "{}
{{\"timestamp_ms\":{at},\"type\":\"turn.completed\",\"model\":\"m\",\"usage\":{{\"input_tokens\":{input},\"output_tokens\":1}}}}
",
            r#"{"type":"thread.started","thread_id":"S"}"#
        )
    };
    let first = env.write("a.jsonl", &snapshot(100, 10));
    let second = env.write("b.jsonl", &snapshot(200, 15));
    for (repo, run, month, file, execution) in [
        ("demo", &run_a, &month_a, &first, "E1"),
        ("demo2", &run_b, &month_b, &second, "E2"),
    ] {
        env.json(
            repo,
            &[
                "ingest",
                "codex",
                "--execution-id",
                execution,
                "--run",
                run,
                "--year-month",
                month,
                "--file",
                file,
            ],
        );
    }
    env.json("demo", &["validate"]);
    let observed = |repo: &str, task: &str| {
        env.json(repo, &["report", "task", &item(task)])["observed_input_tokens"].clone()
    };
    assert_eq!(observed("demo", "alpha"), 0);
    assert_eq!(observed("demo2", "beta"), 5);
}

#[test]
fn validate_rejects_native_execution_ids_in_codex_keys() {
    let env = Env::new("v2-execution-keys");
    let (run, month, path) = env.run("demo", "demo");
    let log = env.write("cli.jsonl", CODEX_CLI);
    env.json(
        "demo",
        &[
            "ingest",
            "codex",
            "--execution-id",
            "e1",
            "--run",
            &run,
            "--year-month",
            &month,
            "--file",
            &log,
        ],
    );
    env.json("demo", &["validate"]);
    let original = fs::read_to_string(&path).unwrap();
    let execution = original
        .split(":exe_")
        .nth(1)
        .map(|rest| format!("exe_{}", &rest[..32]))
        .unwrap();
    // A plain execution ID in both keys, and two different valid digests.
    for (from, to, everywhere) in [
        (execution.as_str(), "unhashed-private-execution-123", true),
        (
            execution.as_str(),
            "exe_00000000000000000000000000000000",
            false,
        ),
    ] {
        let edited = if everywhere {
            original.replace(from, to)
        } else {
            original.replacen(from, to, 1)
        };
        fs::write(&path, edited).unwrap();
        assert_eq!(
            env.art("demo", &["validate"]).status.code(),
            Some(2),
            "{to}"
        );
    }
}

#[test]
fn the_ingest_lock_waits_for_holders_and_survives_crashed_ones() {
    let env = Env::new("v2-lock");
    let (run, month, _) = env.run("demo", "demo");
    let log = env.write("cli.jsonl", CODEX_CLI);
    let import = [
        "ingest",
        "codex",
        "--execution-id",
        "e1",
        "--run",
        &run,
        "--year-month",
        &month,
        "--file",
        &log,
    ];
    env.json("demo", &import);

    // Concurrent replays of one accepted record all succeed and write nothing.
    let outputs: Vec<Output> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..12)
            .map(|_| scope.spawn(|| env.art("demo", &import)))
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for out in &outputs {
        assert!(out.status.success(), "{out:?}");
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["events_written"], 0);
    }

    // A lock file left by a crashed importer holds no lock.
    let lock = Path::new(&env.data).join(".art").join("ingest.lock");
    fs::write(&lock, "pid=999999\n").unwrap();
    let started = std::time::Instant::now();
    assert!(env.art("demo", &import).status.success());
    assert!(started.elapsed() < std::time::Duration::from_secs(10));

    // A live holder makes an importer wait, not fail.
    let held = fs::OpenOptions::new().write(true).open(&lock).unwrap();
    held.lock().unwrap();
    let waiting = std::thread::scope(|scope| {
        let handle = scope.spawn(|| env.art("demo", &import));
        std::thread::sleep(std::time::Duration::from_millis(500));
        held.unlock().unwrap();
        handle.join().unwrap()
    });
    assert!(waiting.status.success(), "{waiting:?}");
    env.json("demo", &["validate"]);
}
