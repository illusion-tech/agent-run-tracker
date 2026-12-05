//! 同一原生日志换路径、换 producer 或截取后重导时不得重复计数（#10）。

use std::fs;
use std::path::{Path, PathBuf};

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use serde_json::Value;

use super::{run_art, run_git, temp_dir};

const RUN_MONTH: &str = "2026-04";

const SYSTEM_LINE: &str = r#"{"type":"system","subtype":"init","model":"claude-opus-5-5","written_at":"2026-04-03T12:00:00.000Z"}"#;
const ASSISTANT_LINE: &str = r#"{"type":"assistant","uuid":"u2","timestamp":"2026-04-03T12:00:02.000Z","parent_tool_use_id":null,"message":{"id":"msg_1","model":"claude-opus-5-5","role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"Read","input":{}}],"usage":{"input_tokens":2,"cache_creation_input_tokens":80,"cache_read_input_tokens":120,"output_tokens":6}}}"#;
const TOOL_RESULT_LINE: &str = r#"{"type":"user","uuid":"u3","timestamp":"2026-04-03T12:00:02.500Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","is_error":false,"content":"body"}]}}"#;
const RESULT_LINE: &str = r#"{"type":"result","subtype":"success","uuid":"u5","written_at":"2026-04-03T12:00:05.000Z","duration_ms":5000,"duration_api_ms":3200,"num_turns":1,"is_error":false,"modelUsage":{"claude-opus-5-5":{"inputTokens":2,"outputTokens":68,"cacheReadInputTokens":120,"cacheCreationInputTokens":80}}}"#;

fn lines(parts: &[&str]) -> String {
    parts.iter().map(|line| format!("{line}\n")).collect()
}

struct Workspace {
    tmp: PathBuf,
    git_repo: PathBuf,
    data_repo: PathBuf,
    config: PathBuf,
}

impl Workspace {
    fn new(label: &str) -> Self {
        let tmp = temp_dir(label);
        let git_repo = tmp.join("work-repo");
        let data_repo = tmp.join("data-repo");
        let config = tmp.join("art-config.json");
        fs::create_dir_all(&git_repo).unwrap();
        fs::create_dir_all(&data_repo).unwrap();
        run_git(&git_repo, &["init", "-b", "main"]);
        run_git(&git_repo, &["config", "user.name", "Test Agent"]);
        run_git(&git_repo, &["config", "user.email", "test@example.com"]);
        fs::write(git_repo.join("README.md"), "hello\n").unwrap();
        run_git(&git_repo, &["add", "."]);
        run_git(&git_repo, &["commit", "-m", "chore: initial"]);
        let ws = Self {
            tmp,
            git_repo,
            data_repo,
            config,
        };
        let db = ws.tmp.join("cache.sqlite");
        ws.ok(&[
            "init",
            "--data-repo",
            ws.data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "--db",
            db.to_str().unwrap(),
        ]);
        ws
    }

    fn art(&self, args: &[&str]) -> std::process::Output {
        let mut full = vec!["--json"];
        full.extend_from_slice(args);
        run_art(&self.git_repo, &self.config, &full)
    }

    fn ok(&self, args: &[&str]) -> Value {
        let out = self.art(args);
        assert!(
            out.status.success(),
            "art {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn start_run(&self, task: &str, harness: &str) -> String {
        let started = self.ok(&[
            "run",
            "start",
            "--task",
            task,
            "--harness",
            harness,
            "--year-month",
            RUN_MONTH,
        ]);
        started["run_id"].as_str().unwrap().to_string()
    }

    fn log(&self, name: &str, content: &str) -> PathBuf {
        let path = self.tmp.join(name);
        fs::write(&path, content).unwrap();
        path
    }

    fn ingest(&self, adapter: &str, file: &Path, extra: &[&str]) -> Value {
        let mut args = vec!["ingest", adapter, "--file", file.to_str().unwrap()];
        args.extend_from_slice(extra);
        self.ok(&args)
    }

    fn run_file(&self, run_id: &str) -> PathBuf {
        self.data_repo
            .join("data/v1/repos/demo/runs")
            .join(RUN_MONTH)
            .join(format!("{run_id}.jsonl"))
    }

    fn task_report(&self, task: &str) -> Value {
        self.ok(&["sync", "rebuild"]);
        self.ok(&["report", "task", task])
    }
}

fn assert_counts(ingest: &Value, written: u64, skipped: u64, native: u64) {
    assert_eq!(ingest["events_written"], written, "{ingest}");
    assert_eq!(ingest["events_skipped_duplicate"], skipped, "{ingest}");
    assert_eq!(
        ingest["events_skipped_native_duplicate"], native,
        "{ingest}"
    );
}

fn usage_facts(report: &Value) -> [Value; 4] {
    [
        report["input_tokens"].clone(),
        report["output_tokens"].clone(),
        report["tool_logical_calls"].clone(),
        report["single_model_requests"].clone(),
    ]
}

#[test]
fn copied_or_cut_claude_code_log_is_not_counted_twice() {
    let ws = Workspace::new("native-dedup-claude");
    let task = "issue#10-copy";
    let run_id = ws.start_run(task, "anthropic/claude-code/cli");
    let full = lines(&[SYSTEM_LINE, ASSISTANT_LINE, TOOL_RESULT_LINE, RESULT_LINE]);
    let log_a = ws.log("a.jsonl", &full);

    // 1–2. 首次导入写入；原路径重导按 ingest_event_id 跳过。
    let first = ws.ingest("claude-code", &log_a, &[]);
    assert_counts(&first, 2, 0, 0);
    let prod_a = first["producer_id"].as_str().unwrap().to_string();
    assert_counts(&ws.ingest("claude-code", &log_a, &[]), 0, 2, 0);
    let bytes = fs::read(ws.run_file(&run_id)).unwrap();
    let baseline = usage_facts(&ws.task_report(task));

    // 3. 复制到其他路径：沿用原 producer，全部按 ingest_event_id 跳过。
    let log_b = ws.log("b.jsonl", &full);
    let copied = ws.ingest("claude-code", &log_b, &[]);
    assert_eq!(copied["producer_id"], prod_a.as_str());
    assert_counts(&copied, 0, 2, 0);

    // 显式传入其他 producer、或截掉首行后导入：按原生身份跳过。
    let other = ws.ingest("claude-code", &log_b, &["--producer-id", "prod_other"]);
    assert_counts(&other, 0, 2, 2);
    let log_cut = ws.log(
        "cut.jsonl",
        &lines(&[ASSISTANT_LINE, TOOL_RESULT_LINE, RESULT_LINE]),
    );
    let cut = ws.ingest("claude-code", &log_cut, &[]);
    assert_ne!(cut["producer_id"], prod_a.as_str());
    assert_counts(&cut, 0, 2, 2);
    assert_eq!(fs::read(ws.run_file(&run_id)).unwrap(), bytes);

    // 原生 ID 相同但内容不同：报冲突，不写入。
    let changed = full.replace(r#""outputTokens":68"#, r#""outputTokens":99"#);
    let log_changed = ws.log("changed.jsonl", &changed);
    let out = ws.art(&[
        "ingest",
        "claude-code",
        "--file",
        log_changed.to_str().unwrap(),
        "--producer-id",
        "prod_changed",
    ]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("原生事件冲突"));
    assert_eq!(fs::read(ws.run_file(&run_id)).unwrap(), bytes);

    let validated = ws.ok(&["validate"]);
    assert_eq!(validated["warnings"], serde_json::json!([]));
    assert_eq!(usage_facts(&ws.task_report(task)), baseline);
}

#[test]
fn tail_truncated_codex_copy_reuses_producer() {
    let ws = Workspace::new("native-dedup-codex");
    let run_id = ws.start_run("issue#10-codex", "openai/codex/cli");
    let turn_1 = r#"{"timestamp_ms":1712000010000,"type":"turn.completed","model":"openai/gpt-5.4","usage":{"input_tokens":120,"cached_input_tokens":0,"output_tokens":30,"reasoning_output_tokens":0}}"#;
    let turn_2 = r#"{"timestamp_ms":1712000020000,"type":"turn.completed","model":"openai/gpt-5.4","usage":{"input_tokens":165,"cached_input_tokens":0,"output_tokens":45,"reasoning_output_tokens":0}}"#;

    // 先导入截到首轮的快照，再导入继续增长后的原日志：不重复写入首轮。
    let snapshot = ws.log("snapshot.jsonl", &lines(&[turn_1]));
    let first = ws.ingest("codex", &snapshot, &[]);
    assert_counts(&first, 1, 0, 0);
    let grown = ws.log("live.jsonl", &lines(&[turn_1, turn_2]));
    let second = ws.ingest("codex", &grown, &[]);
    assert_eq!(second["producer_id"], first["producer_id"]);
    assert_counts(&second, 1, 1, 0);

    // 原地覆写为另一份日志时仍按路径沿用 producer，并报冲突。
    fs::write(&grown, lines(&[turn_2])).unwrap();
    let before = fs::read(ws.run_file(&run_id)).unwrap();
    let out = ws.art(&["ingest", "codex", "--file", grown.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert_eq!(fs::read(ws.run_file(&run_id)).unwrap(), before);
}

#[test]
fn legacy_duplicate_native_events_are_reported_and_counted_once() {
    let ws = Workspace::new("native-dedup-legacy");
    let task = "issue#10-legacy";
    let run_id = ws.start_run(task, "anthropic/claude-code/cli");
    let log = ws.log(
        "a.jsonl",
        &lines(&[SYSTEM_LINE, ASSISTANT_LINE, TOOL_RESULT_LINE, RESULT_LINE]),
    );
    ws.ingest("claude-code", &log, &[]);
    let baseline = usage_facts(&ws.task_report(task));

    // 模拟旧版本换路径重导后写入的重复事件。
    let content = fs::read_to_string(&log).unwrap();
    let copies = parse_claude_code_jsonl(&run_id, "sess", "prod_legacy", &content).unwrap();
    let mut file = fs::read_to_string(ws.run_file(&run_id)).unwrap();
    for event in &copies {
        file.push_str(&serde_json::to_string(event).unwrap());
        file.push('\n');
    }
    fs::write(ws.run_file(&run_id), file).unwrap();

    let validated = ws.ok(&["validate"]);
    assert_eq!(validated["ok"], true);
    assert_eq!(
        validated["warnings"].as_array().unwrap().len(),
        copies.len()
    );

    assert_eq!(usage_facts(&ws.task_report(task)), baseline);
    let doctor = ws.ok(&["report", "doctor"]);
    let duplicates = doctor["duplicate_native_events"].as_array().unwrap();
    assert_eq!(duplicates.len(), 1, "{doctor}");
    assert_eq!(duplicates[0]["run_id"], run_id.as_str());
    assert_eq!(duplicates[0]["task_id"], task);
    assert_eq!(duplicates[0]["duplicates"], copies.len() as u64);
}
