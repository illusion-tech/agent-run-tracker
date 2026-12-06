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
    assert_eq!(duplicates[0]["events"], copies.len() as u64);
    assert_eq!(doctor["native_event_conflicts"], serde_json::json!([]));
}

fn otel(id: &str, model: &str, tokens: u64, cumulative: bool) -> String {
    format!(
        r#"{{"event_id":"{id}","model":"{model}","started_at_ms":1000,"ended_at_ms":2000,"uncached_input_tokens":{tokens},"output_tokens":{tokens},"includes_subagents":false,"is_cumulative":{cumulative}}}"#
    )
}

const OPUS: &str = "anthropic/claude-opus-5-5";
const SONNET: &str = "anthropic/claude-sonnet-5-5";
const HAIKU: &str = "anthropic/claude-haiku-5-5";

/// 报告中与计数相关的字段，用于比较不同导入方式的结果。
fn report_facts(report: &Value) -> Value {
    serde_json::json!({
        "input_tokens": report["input_tokens"],
        "observed_input_tokens": report["observed_input_tokens"],
        "output_tokens": report["output_tokens"],
        "single_model_requests": report["single_model_requests"],
        "cumulative_turn_snapshots": report["cumulative_turn_snapshots"],
        "tool_logical_calls": report["tool_logical_calls"],
        "request_count_known": report["request_count_known"],
        "uncertain_coverage": report["uncertain_coverage"],
    })
}

/// 公开 JSONL 中不同原生请求事件的数量。
fn jsonl_native_requests(ws: &Workspace, run_id: &str) -> usize {
    let content = fs::read_to_string(ws.run_file(run_id)).unwrap();
    let mut ids = std::collections::BTreeSet::new();
    for line in content.lines() {
        let event: Value = serde_json::from_str(line).unwrap();
        if event["event_type"] == "request_completed" {
            ids.insert(event["native_event_id"].to_string());
        }
    }
    ids.len()
}

/// 混合模型、累计快照与逐请求记录的同一份 OTel 日志。
fn mixed_log() -> Vec<String> {
    vec![
        otel("a1", OPUS, 10, true),
        otel("b1", SONNET, 20, true),
        otel("d1", OPUS, 7, false),
        otel("a2", OPUS, 15, true),
        otel("b2", SONNET, 30, true),
        otel("d2", SONNET, 4, false),
        otel("c1", HAIKU, 5, true),
        otel("a3", OPUS, 22, true),
        otel("c2", HAIKU, 9, true),
    ]
}

fn joined(log: &[String], range: std::ops::Range<usize>) -> String {
    let refs: Vec<&str> = log[range].iter().map(String::as_str).collect();
    lines(&refs)
}

#[test]
fn one_import_appends_and_head_cut_continuations_report_the_same_counts() {
    let log = mixed_log();
    let n = log.len();
    let scenario = |label: &str, imports: &dyn Fn(&Workspace)| {
        let ws = Workspace::new(label);
        let task = format!("issue#10-{label}");
        let run_id = ws.start_run(&task, "anthropic/claude-code/cli");
        imports(&ws);
        let report = ws.task_report(&task);
        let requests = report["single_model_requests"].as_u64().unwrap()
            + report["cumulative_turn_snapshots"].as_u64().unwrap();
        assert_eq!(
            requests as usize,
            jsonl_native_requests(&ws, &run_id),
            "{report}"
        );
        let validated = ws.ok(&["validate"]);
        assert_eq!(validated["warnings"], serde_json::json!([]), "{validated}");
        report_facts(&report)
    };

    let once = scenario("consistency-once", &|ws| {
        ws.ingest(
            "claude-code",
            &ws.log("log.jsonl", &joined(&log, 0..n)),
            &[],
        );
    });
    // 4 个累计流增量 22 + 30 + 9，加 2 条逐请求记录 7 + 4。
    assert_eq!(once["input_tokens"], 72, "{once}");
    assert_eq!(once["uncertain_coverage"], false, "{once}");

    let appended = scenario("consistency-append", &|ws| {
        for end in 1..=n {
            let path = ws.log("log.jsonl", &joined(&log, 0..end));
            ws.ingest("claude-code", &path, &[]);
        }
    });
    assert_eq!(appended, once);

    // 每段与上一段重叠一行，第三段首次出现 c 流。
    let continued = scenario("consistency-head-cut", &|ws| {
        for (index, range) in [0..3, 2..6, 5..n].into_iter().enumerate() {
            let path = ws.log(&format!("part-{index}.jsonl"), &joined(&log, range));
            ws.ingest("claude-code", &path, &[]);
        }
    });
    assert_eq!(continued, once);

    // 沿用同一 producer 截头续写，同样得到一致结果。
    let same_producer = scenario("consistency-same-producer", &|ws| {
        let first = ws.ingest("claude-code", &ws.log("a.jsonl", &joined(&log, 0..4)), &[]);
        let producer = first["producer_id"].as_str().unwrap().to_string();
        let rest = ws.log("b.jsonl", &joined(&log, 3..n));
        ws.ingest("claude-code", &rest, &["--producer-id", &producer]);
    });
    assert_eq!(same_producer, once);
}

#[test]
fn legacy_head_cut_segments_rebuild_to_the_single_import_counts_in_any_order() {
    let model = OPUS;
    let segments = [
        lines(&[&otel("h1", model, 50, true), &otel("h2", model, 100, true)]),
        lines(&[&otel("h2", model, 100, true), &otel("h3", model, 120, true)]),
    ];
    for reversed in [false, true] {
        let ws = Workspace::new(if reversed {
            "legacy-rebuild-ba"
        } else {
            "legacy-rebuild-ab"
        });
        let task = "issue#10-legacy-rebuild";
        let run_id = ws.start_run(task, "anthropic/claude-code/cli");
        // 模拟旧版本：两段各用独立 producer 原样写入，重叠的 h2 写了两次。
        let mut file = fs::read_to_string(ws.run_file(&run_id)).unwrap();
        let order: Vec<usize> = if reversed { vec![1, 0] } else { vec![0, 1] };
        for index in order {
            let producer = format!("prod_legacy_{index}");
            for event in
                parse_claude_code_jsonl(&run_id, "sess", &producer, &segments[index]).unwrap()
            {
                file.push_str(&serde_json::to_string(&event).unwrap());
                file.push('\n');
            }
        }
        fs::write(ws.run_file(&run_id), file).unwrap();

        let validated = ws.ok(&["validate"]);
        assert_eq!(
            validated["warnings"].as_array().unwrap().len(),
            1,
            "{validated}"
        );
        let report = ws.task_report(task);
        assert_eq!(report["input_tokens"], 120, "{report}");
        assert_eq!(report["uncertain_coverage"], false, "{report}");
    }
}

#[test]
fn head_cut_cumulative_log_continues_the_existing_baseline() {
    let ws = Workspace::new("native-dedup-baseline");
    let task = "issue#10-baseline";
    ws.start_run(task, "anthropic/claude-code/cli");

    let early = ws.log(
        "early.jsonl",
        &lines(&[&otel("e1", OPUS, 5, true), &otel("e2", OPUS, 10, true)]),
    );
    let first = ws.ingest("claude-code", &early, &[]);
    assert_counts(&first, 2, 0, 0);
    assert_eq!(ws.task_report(task)["input_tokens"], 10);

    // 截头续传：重叠的 e2 被跳过，e3 从已有基线 10 继续求差。
    let later = ws.log(
        "later.jsonl",
        &lines(&[&otel("e2", OPUS, 10, true), &otel("e3", OPUS, 15, true)]),
    );
    let continued = ws.ingest("claude-code", &later, &[]);
    assert_ne!(continued["producer_id"], first["producer_id"]);
    assert_counts(&continued, 1, 1, 1);
    assert_counts(&ws.ingest("claude-code", &later, &[]), 0, 2, 1);
    assert_eq!(ws.task_report(task)["input_tokens"], 15);

    // 与已有记录连续衔接时，新出现的计数流此前没有用量，从零起算。
    let other_model = ws.log(
        "other.jsonl",
        &lines(&[&otel("e3", OPUS, 15, true), &otel("f1", SONNET, 7, true)]),
    );
    assert_counts(&ws.ingest("claude-code", &other_model, &[]), 1, 1, 1);
    assert_counts(&ws.ingest("claude-code", &other_model, &[]), 0, 2, 1);
    let report = ws.task_report(task);
    assert_eq!(report["input_tokens"], 22, "{report}");
    assert_eq!(report["uncertain_coverage"], false, "{report}");

    // 从已有记录之前开始的截头日志：新计数流起点未知，首个快照只建立基线。
    let earlier = ws.log(
        "earlier.jsonl",
        &lines(&[
            &otel("e0", OPUS, 3, true),
            &otel("e1", OPUS, 5, true),
            &otel("g1", HAIKU, 4, true),
        ]),
    );
    assert_counts(&ws.ingest("claude-code", &earlier, &[]), 2, 1, 1);
    assert_counts(&ws.ingest("claude-code", &earlier, &[]), 0, 3, 2);
    let report = ws.task_report(task);
    assert_eq!(report["input_tokens"], Value::Null, "{report}");
    assert_eq!(report["observed_input_tokens"], 22, "{report}");
    assert!(
        report["coverage_warnings"]
            .to_string()
            .contains("missing_initial_baseline"),
        "{report}"
    );

    // 第三段重放已补过基线标记的快照，仍能承接该计数流：只增加 9 − 4 = 5。
    let resumed = ws.log(
        "resumed.jsonl",
        &lines(&[&otel("g1", HAIKU, 4, true), &otel("g2", HAIKU, 9, true)]),
    );
    assert_counts(&ws.ingest("claude-code", &resumed, &[]), 1, 1, 1);
    let report = ws.task_report(task);
    assert_eq!(report["observed_input_tokens"], 27, "{report}");
}

#[test]
fn growing_file_counts_a_new_stream_from_zero() {
    let ws = Workspace::new("native-dedup-growing");
    let task = "issue#10-growing";
    ws.start_run(task, "anthropic/claude-code/cli");
    let path = ws.log("log.jsonl", &lines(&[&otel("a1", OPUS, 10, true)]));
    ws.ingest("claude-code", &path, &[]);
    fs::write(
        &path,
        lines(&[&otel("a1", OPUS, 10, true), &otel("b1", SONNET, 20, true)]),
    )
    .unwrap();
    assert_counts(&ws.ingest("claude-code", &path, &[]), 1, 1, 0);
    let report = ws.task_report(task);
    assert_eq!(report["input_tokens"], 30, "{report}");
    assert_eq!(report["uncertain_coverage"], false, "{report}");
}

#[test]
fn fixed_producer_head_cut_keeps_every_request() {
    let ws = Workspace::new("native-dedup-fixed-producer");
    let task = "issue#10-fixed-producer";
    let run_id = ws.start_run(task, "anthropic/claude-code/cli");
    let first = ws.ingest(
        "claude-code",
        &ws.log(
            "a.jsonl",
            &lines(&[&otel("r1", OPUS, 5, false), &otel("r2", OPUS, 10, false)]),
        ),
        &[],
    );
    let producer = first["producer_id"].as_str().unwrap().to_string();
    let rest = ws.log(
        "b.jsonl",
        &lines(&[&otel("r2", OPUS, 10, false), &otel("r3", OPUS, 15, false)]),
    );
    assert_counts(
        &ws.ingest("claude-code", &rest, &["--producer-id", &producer]),
        1,
        1,
        0,
    );
    let report = ws.task_report(task);
    assert_eq!(report["single_model_requests"], 3, "{report}");
    assert_eq!(report["input_tokens"], 30, "{report}");
    assert_eq!(jsonl_native_requests(&ws, &run_id), 3);
    let doctor = ws.ok(&["report", "doctor"]);
    assert_eq!(
        doctor["entity_id_collisions"],
        serde_json::json!([]),
        "{doctor}"
    );
}

#[test]
fn diverged_logs_with_the_same_first_line_keep_separate_producers() {
    let ws = Workspace::new("native-dedup-diverged");
    let task = "issue#10-diverged";
    ws.start_run(task, "openai/codex/cli");
    let thread = r#"{"type":"thread.started","thread_id":"thread_1"}"#;
    let search = |query: &str, name: &str| {
        format!(
            r#"{{"timestamp_ms":1712000010000,"type":"item.completed","item":{{"id":"item_1","type":"web_search","name":"{name}","query":"{query}"}}}}"#
        )
    };

    let first = ws.log("first.jsonl", &lines(&[thread, &search("a", "search")]));
    let second = ws.log("second.jsonl", &lines(&[thread, &search("b", "search")]));
    let renamed = ws.log("renamed.jsonl", &lines(&[thread, &search("c", "lookup")]));
    let a = ws.ingest("codex", &first, &[]);
    let b = ws.ingest("codex", &second, &[]);
    let c = ws.ingest("codex", &renamed, &[]);
    assert_counts(&a, 1, 0, 0);
    assert_counts(&b, 1, 0, 0);
    assert_counts(&c, 1, 0, 0);
    assert_ne!(a["producer_id"], b["producer_id"]);
    assert_ne!(b["producer_id"], c["producer_id"]);

    // 首次导入的日志继续增长后仍沿用原 producer。
    let grown = ws.log(
        "first-grown.jsonl",
        &lines(&[thread, &search("a", "search"), &search("d", "search")]),
    );
    let grown = ws.ingest("codex", &grown, &[]);
    assert_eq!(grown["producer_id"], a["producer_id"]);
    assert_counts(&grown, 1, 1, 0);

    // 只有线程头时先导入的另一份日志，之后分叉：不再沿用 a 的 producer。
    let late = ws.log("late.jsonl", &lines(&[thread]));
    let header_only = ws.ingest("codex", &late, &[]);
    assert_counts(&header_only, 0, 0, 0);
    fs::write(&late, lines(&[thread, &search("e", "search")])).unwrap();
    let diverged = ws.ingest("codex", &late, &[]);
    assert_ne!(diverged["producer_id"], a["producer_id"]);
    assert_counts(&diverged, 1, 0, 0);
    assert_eq!(ws.task_report(task)["tool_logical_calls"], 5);
}

#[test]
fn copied_single_record_without_trailing_newline_is_skipped() {
    let ws = Workspace::new("native-dedup-no-newline");
    ws.start_run("issue#10-no-newline", "openai/codex/cli");
    let record = r#"{"timestamp_ms":1712000010000,"type":"item.completed","item":{"id":"item_1","type":"command_execution"}}"#;
    let original = ws.log("a.jsonl", record);
    let copy = ws.log("b.jsonl", record);
    let first = ws.ingest("codex", &original, &[]);
    assert_counts(&first, 1, 0, 0);
    let copied = ws.ingest("codex", &copy, &[]);
    assert_eq!(copied["producer_id"], first["producer_id"]);
    assert_counts(&copied, 0, 1, 0);

    // 补上末尾换行后仍是同一份日志。
    let terminated = ws.log("c.jsonl", &lines(&[record]));
    assert_counts(&ws.ingest("codex", &terminated, &[]), 0, 1, 0);
}

#[test]
fn crlf_copy_of_a_codex_log_is_skipped() {
    let ws = Workspace::new("native-dedup-crlf");
    let task = "issue#10-crlf";
    ws.start_run(task, "openai/codex/cli");
    let records = [
        r#"{"timestamp_ms":1712000010000,"type":"item.completed","item":{"id":"item_1","type":"command_execution"}}"#,
        r#"{"timestamp_ms":1712000020000,"type":"item.completed","item":{"id":"item_2","type":"command_execution"}}"#,
    ];
    let lf = ws.log("lf.jsonl", &lines(&records));
    let crlf = ws.log("crlf.jsonl", &records.map(|r| format!("{r}\r\n")).concat());
    let first = ws.ingest("codex", &lf, &[]);
    assert_counts(&first, 2, 0, 0);
    let copied = ws.ingest("codex", &crlf, &[]);
    assert_eq!(copied["producer_id"], first["producer_id"]);
    assert_counts(&copied, 0, 2, 0);
    assert_eq!(ws.task_report(task)["tool_logical_calls"], 2);
}

#[test]
fn replaying_a_head_cut_copy_with_the_same_producer_is_not_a_conflict() {
    let ws = Workspace::new("native-dedup-same-producer");
    let run_id = ws.start_run("issue#10-same-producer", "anthropic/claude-code/cli");
    let full = ws.log(
        "full.jsonl",
        &lines(&[&otel("e1", OPUS, 10, false), &otel("e2", OPUS, 20, false)]),
    );
    let first = ws.ingest("claude-code", &full, &[]);
    assert_counts(&first, 2, 0, 0);
    let bytes = fs::read(ws.run_file(&run_id)).unwrap();

    let cut = ws.log("cut.jsonl", &lines(&[&otel("e2", OPUS, 20, false)]));
    let producer = first["producer_id"].as_str().unwrap();
    assert_counts(
        &ws.ingest("claude-code", &cut, &["--producer-id", producer]),
        0,
        1,
        0,
    );
    assert_eq!(fs::read(ws.run_file(&run_id)).unwrap(), bytes);

    // 普通 OTel 请求只改模型：同一原生事件内容冲突。
    let other_model = ws.log("model.jsonl", &lines(&[&otel("e1", SONNET, 10, false)]));
    let out = ws.art(&[
        "ingest",
        "claude-code",
        "--file",
        other_model.to_str().unwrap(),
    ]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("原生事件冲突"));
    assert_eq!(fs::read(ws.run_file(&run_id)).unwrap(), bytes);
}

#[test]
fn legacy_native_conflicts_fail_validation_and_are_excluded_in_any_order() {
    let ws = Workspace::new("native-dedup-legacy-conflict");
    let task = "issue#10-legacy-conflict";
    let run_id = ws.start_run(task, "anthropic/claude-code/cli");
    let log = ws.log(
        "a.jsonl",
        &lines(&[&otel("keep", OPUS, 7, false), &otel("e1", OPUS, 10, false)]),
    );
    ws.ingest("claude-code", &log, &[]);

    // 模拟旧版本写入的同一原生事件、不同用量的两条记录。
    let changed = lines(&[&otel("e1", OPUS, 90, false)]);
    let conflicting = parse_claude_code_jsonl(&run_id, "sess", "prod_legacy", &changed).unwrap();
    let original = fs::read_to_string(ws.run_file(&run_id)).unwrap();
    let conflict_line = format!("{}\n", serde_json::to_string(&conflicting[0]).unwrap());
    let mut rows: Vec<String> = original.lines().map(|line| format!("{line}\n")).collect();
    let e1_row = rows.len() - 1;
    rows.push(conflict_line);

    let mut reports = Vec::new();
    for swap in [false, true] {
        let mut ordered = rows.clone();
        if swap {
            ordered.swap(e1_row, e1_row + 1);
        }
        fs::write(ws.run_file(&run_id), ordered.concat()).unwrap();

        let out = ws.art(&["validate"]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let validated: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            validated["errors"].to_string().contains("内容不一致"),
            "{validated}"
        );

        let doctor = ws.ok(&["report", "doctor"]);
        let conflicts = doctor["native_event_conflicts"].as_array().unwrap();
        assert_eq!(conflicts.len(), 1, "{doctor}");
        assert_eq!(conflicts[0]["events"], 2);

        // 已确认的 7 计入观测值；完整总量、请求数与覆盖状态体现被排除的请求。
        let report = ws.task_report(task);
        assert_eq!(report["observed_input_tokens"], 7, "{report}");
        assert_eq!(report["input_tokens"], Value::Null, "{report}");
        assert_eq!(report["request_count_known"], false, "{report}");
        assert_eq!(report["complete_runs"], 0, "{report}");
        assert_eq!(report["uncertain_coverage"], true, "{report}");
        assert!(
            report["coverage_warnings"]
                .to_string()
                .contains("excluded_conflicting_events")
        );
        reports.push(report_facts(&report));
    }
    assert_eq!(reports[0], reports[1]);
}

fn otel_message(message: &str, tokens: u64) -> String {
    format!(
        r#"{{"message_id":"{message}","model":"{OPUS}","started_at_ms":1000,"ended_at_ms":2000,"uncached_input_tokens":{tokens},"output_tokens":{tokens},"includes_subagents":false,"is_cumulative":false}}"#
    )
}

/// 旧版本按各自 producer 原样写入的事件，追加到 Run 文件末尾。
fn append_legacy(ws: &Workspace, run_id: &str, producer: &str, log: &str, mark_first: bool) {
    let mut events = parse_claude_code_jsonl(run_id, "sess", producer, log).unwrap();
    if mark_first {
        agent_run_tracker::dedup::mark_missing_initial_baseline(&mut events[0]);
    }
    let mut file = fs::read_to_string(ws.run_file(run_id)).unwrap();
    for event in events {
        file.push_str(&serde_json::to_string(&event).unwrap());
        file.push('\n');
    }
    fs::write(ws.run_file(run_id), file).unwrap();
}

#[test]
fn overlap_through_a_segment_without_snapshots_still_continues_the_stream() {
    let log = [
        otel("s1", OPUS, 10, true),
        otel("s2", OPUS, 1, false),
        otel("s3", OPUS, 2, false),
        otel("s4", OPUS, 20, true),
    ];
    let whole = Workspace::new("native-dedup-chain-whole");
    whole.start_run("issue#10-chain", "anthropic/claude-code/cli");
    whole.ingest(
        "claude-code",
        &whole.log("log.jsonl", &joined(&log, 0..4)),
        &[],
    );
    let expected = report_facts(&whole.task_report("issue#10-chain"));
    assert_eq!(expected["input_tokens"], 23, "{expected}");

    let ws = Workspace::new("native-dedup-chain-parts");
    ws.start_run("issue#10-chain", "anthropic/claude-code/cli");
    for (index, range) in [0..2, 1..3, 2..4].into_iter().enumerate() {
        let path = ws.log(&format!("part-{index}.jsonl"), &joined(&log, range));
        let expected = if index == 0 { (2, 0, 0) } else { (1, 1, 1) };
        let out = ws.ingest("claude-code", &path, &[]);
        assert_counts(&out, expected.0, expected.1, expected.2);
    }
    assert_eq!(report_facts(&ws.task_report("issue#10-chain")), expected);
}

#[test]
fn non_overlapping_segments_of_one_counter_keep_the_total_unknown() {
    let ws = Workspace::new("native-dedup-gap");
    let task = "issue#10-gap";
    ws.start_run(task, "anthropic/claude-code/cli");
    let first = lines(&[&otel("g1", OPUS, 5, true), &otel("g2", OPUS, 10, true)]);
    let second = lines(&[&otel("g3", OPUS, 15, true), &otel("g4", OPUS, 20, true)]);
    ws.ingest("claude-code", &ws.log("a.jsonl", &first), &[]);
    let path = ws.log("b.jsonl", &second);
    assert_counts(&ws.ingest("claude-code", &path, &[]), 2, 0, 0);
    // 首个快照已带基线标记，从原路径重放不得报冲突（标记只差在写入时补充，按原生重复计）。
    assert_counts(&ws.ingest("claude-code", &path, &[]), 0, 2, 1);
    let report = ws.task_report(task);
    assert_eq!(report["input_tokens"], Value::Null, "{report}");
    assert_eq!(report["observed_input_tokens"], 15, "{report}");
    assert!(
        report["coverage_warnings"]
            .to_string()
            .contains("missing_initial_baseline"),
        "{report}"
    );
}

#[test]
fn legacy_rebuild_with_a_marked_baseline_is_independent_of_row_order() {
    let a = lines(&[&otel("m1", OPUS, 50, true), &otel("m2", OPUS, 100, true)]);
    let b = lines(&[&otel("m2", OPUS, 100, true), &otel("m3", OPUS, 120, true)]);
    for reversed in [false, true] {
        let ws = Workspace::new(if reversed {
            "legacy-mark-ba"
        } else {
            "legacy-mark-ab"
        });
        let task = "issue#10-legacy-mark";
        let run_id = ws.start_run(task, "anthropic/claude-code/cli");
        let parts = [("prod_legacy_a", &a, true), ("prod_legacy_b", &b, false)];
        let order: Vec<usize> = if reversed { vec![1, 0] } else { vec![0, 1] };
        for index in order {
            let (producer, log, mark) = parts[index];
            append_legacy(&ws, &run_id, producer, log, mark);
        }
        let report = ws.task_report(task);
        assert_eq!(report["observed_input_tokens"], 70, "{report}");
        assert_eq!(report["input_tokens"], Value::Null, "{report}");
    }
}

#[test]
fn sqlite_batches_across_restarts_match_a_single_rebuild() {
    use agent_run_tracker::schema::EventEnvelope;
    use agent_run_tracker::store::TelemetryDb;

    let ws = Workspace::new("native-dedup-sqlite-batches");
    let task = "issue#10-sqlite";
    let run_id = ws.start_run(task, "anthropic/claude-code/cli");
    append_legacy(
        &ws,
        &run_id,
        "prod_legacy_a",
        &lines(&[&otel("q1", OPUS, 50, true), &otel("q2", OPUS, 100, true)]),
        false,
    );
    append_legacy(
        &ws,
        &run_id,
        "prod_legacy_b",
        &lines(&[&otel("q2", OPUS, 100, true), &otel("q3", OPUS, 150, true)]),
        false,
    );
    let events: Vec<EventEnvelope> = fs::read_to_string(ws.run_file(&run_id))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();

    let mut single = TelemetryDb::open_in_memory().unwrap();
    single.ingest_events(&events).unwrap();
    let expected = single.task_summary(task).unwrap();
    assert_eq!(expected.input_tokens, Some(150));

    let path = ws.tmp.join("batches.sqlite");
    for batch in [&events[..3], &events[3..4], &events[4..]] {
        let mut db = TelemetryDb::open(&path).unwrap();
        db.ingest_events(batch).unwrap();
    }
    let batched = TelemetryDb::open(&path)
        .unwrap()
        .task_summary(task)
        .unwrap();
    assert_eq!(batched, expected);
}

#[test]
fn legacy_crlf_codex_log_continues_after_upgrade() {
    use agent_run_tracker::adapters::{codex::parse_codex_jsonl, with_legacy_crlf_offsets};
    use agent_run_tracker::schema::{EventEnvelope, EventPayload};

    let ws = Workspace::new("native-dedup-legacy-crlf");
    let task = "issue#10-legacy-crlf";
    let run_id = ws.start_run(task, "openai/codex/cli");
    let header = r#"{"type":"thread.started","thread_id":"thread_1"}"#;
    let turn = r#"{"timestamp_ms":1712000010000,"type":"turn.completed","model":"openai/gpt-5.4","usage":{"input_tokens":12,"cached_input_tokens":0,"output_tokens":3,"reasoning_output_tokens":0}}"#;
    let tool = r#"{"timestamp_ms":1712000020000,"type":"item.completed","item":{"id":"item_1","type":"command_execution"}}"#;
    let crlf = |parts: &[&str]| parts.iter().map(|p| format!("{p}\r\n")).collect::<String>();
    let path = ws.log("crlf.jsonl", &crlf(&[header, turn]));
    let first = ws.ingest("codex", &path, &[]);
    let producer = first["producer_id"].as_str().unwrap().to_string();

    // 模拟旧版本：同一事件按 CRLF 计 2 个字节的位置写入。
    let content = fs::read_to_string(ws.run_file(&run_id)).unwrap();
    let mut kept = Vec::new();
    let mut session = String::new();
    for line in content.lines() {
        let event: EventEnvelope = serde_json::from_str(line).unwrap();
        match &event.payload {
            EventPayload::RequestCompleted {
                counter_stream: Some(key),
                ..
            } => session = key.owner_id.clone(),
            _ => kept.push(format!("{line}\n")),
        }
    }
    let raw = fs::read_to_string(&path).unwrap();
    let legacy =
        with_legacy_crlf_offsets(|| parse_codex_jsonl(&run_id, &session, &producer, "0", &raw))
            .unwrap();
    let current = parse_codex_jsonl(&run_id, &session, &producer, "0", &raw).unwrap();
    assert_ne!(legacy[0].ingest_event_id, current[0].ingest_event_id);
    for event in &legacy {
        kept.push(format!("{}\n", serde_json::to_string(event).unwrap()));
    }
    fs::write(ws.run_file(&run_id), kept.concat()).unwrap();

    assert_counts(&ws.ingest("codex", &path, &[]), 0, 1, 1);
    fs::write(&path, crlf(&[header, turn, tool])).unwrap();
    assert_counts(&ws.ingest("codex", &path, &[]), 1, 1, 1);
    let report = ws.task_report(task);
    assert_eq!(report["input_tokens"], 12, "{report}");
    assert_eq!(report["tool_logical_calls"], 1, "{report}");
}

#[test]
fn excluded_events_in_a_run_without_usage_still_make_the_task_uncertain() {
    let ws = Workspace::new("native-dedup-multi-run");
    let task = "issue#10-multi-run";
    let run_a = ws.start_run(task, "anthropic/claude-code/cli");
    ws.ingest(
        "claude-code",
        &ws.log("a.jsonl", &lines(&[&otel("x1", OPUS, 10, false)])),
        &[],
    );
    append_legacy(
        &ws,
        &run_a,
        "prod_legacy",
        &lines(&[&otel("x1", OPUS, 90, false)]),
        false,
    );
    ws.ok(&["run", "end", "--status", "succeeded"]);
    ws.start_run(task, "anthropic/claude-code/cli");
    ws.ingest(
        "claude-code",
        &ws.log("b.jsonl", &lines(&[&otel("y1", OPUS, 7, false)])),
        &[],
    );
    let report = ws.task_report(task);
    assert_eq!(report["observed_input_tokens"], 7, "{report}");
    assert_eq!(report["input_tokens"], Value::Null, "{report}");
    assert_eq!(report["request_count_known"], false, "{report}");
    assert_eq!(report["uncertain_coverage"], true, "{report}");
}

#[test]
fn tail_cut_in_place_does_not_erase_the_fingerprint() {
    let ws = Workspace::new("native-dedup-tail-cut-in-place");
    let task = "issue#10-tail-cut-in-place";
    ws.start_run(task, "openai/codex/cli");
    let thread = r#"{"type":"thread.started","thread_id":"thread_1"}"#;
    let search = |query: &str| {
        format!(
            r#"{{"timestamp_ms":1712000010000,"type":"item.completed","item":{{"id":"item_1","type":"web_search","name":"search","query":"{query}"}}}}"#
        )
    };
    let a = ws.log("a.jsonl", &lines(&[thread, &search("a")]));
    let first = ws.ingest("codex", &a, &[]);
    fs::write(&a, lines(&[thread])).unwrap();
    assert_eq!(
        ws.ingest("codex", &a, &[])["producer_id"],
        first["producer_id"]
    );
    let b = ws.log("b.jsonl", &lines(&[thread, &search("b")]));
    let other = ws.ingest("codex", &b, &[]);
    assert_ne!(other["producer_id"], first["producer_id"]);
    assert_counts(&other, 1, 0, 0);
    assert_eq!(ws.task_report(task)["tool_logical_calls"], 2);
}

#[test]
fn result_total_and_model_breakdown_of_one_result_count_once() {
    let ws = Workspace::new("native-dedup-result-breakdown");
    let task = "issue#10-result-breakdown";
    let run_id = ws.start_run(task, "anthropic/claude-code/cli");
    let head = r#""type":"result","subtype":"success","uuid":"r1","written_at":"2026-04-03T12:00:05.000Z","duration_ms":5000,"duration_api_ms":3200,"num_turns":1,"is_error":false"#;
    let total = format!(r#"{{{head},"usage":{{"input_tokens":10,"output_tokens":4}}}}"#);
    let breakdown = format!(
        r#"{{{head},"modelUsage":{{"claude-opus-5-5":{{"inputTokens":10,"outputTokens":4}}}}}}"#
    );
    assert_counts(
        &ws.ingest("claude-code", &ws.log("a.jsonl", &lines(&[&total])), &[]),
        1,
        0,
        0,
    );
    let copied = ws.ingest(
        "claude-code",
        &ws.log("b.jsonl", &lines(&[&breakdown])),
        &[],
    );
    assert_counts(&copied, 0, 1, 1);
    let report = ws.task_report(task);
    assert_eq!(report["input_tokens"], 10, "{report}");
    assert_eq!(report["output_tokens"], 4, "{report}");

    // 用量不同的另一版本是冲突。
    let changed = format!(
        r#"{{{head},"modelUsage":{{"claude-opus-5-5":{{"inputTokens":11,"outputTokens":4}}}}}}"#
    );
    let path = ws.log("c.jsonl", &lines(&[&changed]));
    let out = ws.art(&["ingest", "claude-code", "--file", path.to_str().unwrap()]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");

    // 旧版本写入的两个等价版本：validate 只警告，重建只计一个版本。
    append_legacy(&ws, &run_id, "prod_legacy", &lines(&[&breakdown]), false);
    let validated = ws.ok(&["validate"]);
    assert_eq!(
        validated["warnings"].as_array().unwrap().len(),
        1,
        "{validated}"
    );
    assert_eq!(ws.task_report(task)["input_tokens"], 10);
}

#[test]
fn copied_message_only_requests_are_skipped_and_reported() {
    let ws = Workspace::new("native-dedup-message-only");
    let task = "issue#10-message-only";
    let run_id = ws.start_run(task, "anthropic/claude-code/cli");
    let log = lines(&[&otel_message("msg_1", 5), &otel_message("msg_2", 6)]);
    ws.ingest("claude-code", &ws.log("a.jsonl", &log), &[]);
    let cut = lines(&[&otel_message("msg_2", 6)]);
    let copied = ws.ingest("claude-code", &ws.log("b.jsonl", &cut), &[]);
    assert_counts(&copied, 0, 1, 1);

    // 旧版本写入的副本：validate 警告，doctor 列出，汇总只计一次。
    append_legacy(&ws, &run_id, "prod_legacy", &cut, false);
    let validated = ws.ok(&["validate"]);
    assert_eq!(
        validated["warnings"].as_array().unwrap().len(),
        1,
        "{validated}"
    );
    let report = ws.task_report(task);
    assert_eq!(report["input_tokens"], 11, "{report}");
    let doctor = ws.ok(&["report", "doctor"]);
    assert_eq!(
        doctor["duplicate_native_events"].as_array().unwrap().len(),
        1,
        "{doctor}"
    );
}

#[test]
fn marking_a_missing_baseline_is_idempotent() {
    let mut events = parse_claude_code_jsonl(
        "run_01",
        "sess",
        "prod_a",
        &lines(&[&otel("i1", OPUS, 5, true)]),
    )
    .unwrap();
    agent_run_tracker::dedup::mark_missing_initial_baseline(&mut events[0]);
    let once = events[0].clone();
    agent_run_tracker::dedup::mark_missing_initial_baseline(&mut events[0]);
    assert_eq!(events[0], once);
}

#[test]
fn streamed_and_in_memory_fingerprints_agree() {
    use agent_run_tracker::config::LogFingerprint;

    let tmp = temp_dir("native-dedup-fingerprint");
    fs::create_dir_all(&tmp).unwrap();
    let samples = [
        "",
        "\n\n",
        "{\"a\":1}\n{\"b\":2}\n",
        "{\"a\":1}\r\n{\"b\":2}\r\n",
        "\u{feff}\n  {\"a\":1}\n{\"b\":2}",
        "{\"a\":1}\r\n{\"b\":2}\r",
    ];
    for (index, sample) in samples.iter().enumerate() {
        let path = tmp.join(format!("sample-{index}.jsonl"));
        fs::write(&path, sample).unwrap();
        let streamed = LogFingerprint::from_file(&path).unwrap();
        assert_eq!(streamed, LogFingerprint::from_text(sample), "{sample:?}");
        assert_eq!(streamed.has_crlf(), sample.contains("\r\n"), "{sample:?}");
    }
    // LF 与 CRLF 版本的指纹相同，只有换行标记不同。
    let lf = LogFingerprint::from_text(samples[2]);
    let crlf = LogFingerprint::from_text(samples[3]);
    assert_ne!(lf, crlf);
    assert!(crlf.has_crlf() && !lf.has_crlf());
}
