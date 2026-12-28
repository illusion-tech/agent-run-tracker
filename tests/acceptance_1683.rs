//! LaneFlow #1683 终审验收集成测试（覆盖 4 项门槛全部正反例）。

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::config::config_lock_path;
use agent_run_tracker::counter::{Reading, attribute};
use agent_run_tracker::fs_atomic::{SingleWriterLock, write_bytes_atomic_short_write_fault};
use agent_run_tracker::git_sync::{
    GitCommitInfo, ReplayUnavailable, ReplayVerdict, git_merge_tree_replay_supported,
    map_rebased_commits, map_rebased_commits_with_replay, read_git_commits, verify_rebased_replay,
};
use agent_run_tracker::identity::{ArtCliEvent, RecordKey};
use agent_run_tracker::run_id::encode_run_id;
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    NormalizedUsage, Provenance, RunRole, RunStatus,
};
use agent_run_tracker::store::TelemetryDb;
use agent_run_tracker::write::acquire_run_write_lock;
use serde_json::Value;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "art-accept-1683-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn art_bin() -> &'static str {
    env!("CARGO_BIN_EXE_art")
}

fn run_art(cwd: &Path, config_path: &Path, args: &[&str]) -> std::process::Output {
    Command::new(art_bin())
        .current_dir(cwd)
        .env("ART_CONFIG", config_path)
        .args(args)
        .output()
        .expect("spawn art binary")
}

fn run_git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(repo)
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

fn lifecycle_key(run_id: &str, event: ArtCliEvent) -> String {
    RecordKey::ArtCli {
        run: run_id.to_owned(),
        event,
    }
    .encode()
}

fn make_run_started(run_id: &str, parent_run_id: Option<&str>, harness: &str) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: lifecycle_key(run_id, ArtCliEvent::RunStarted),
        native_event_id: None,
        run_id: run_id.to_string(),
        recorded_at_ms: Some(1_000),
        payload: EventPayload::RunStarted {
            parent_run_id: parent_run_id.map(str::to_string),
            role: RunRole::Implementation,
            harness_id: harness.to_string(),
            harness_version: "1.0.0".to_string(),
            base_oid: None,
            service_tier: None,
            started_at_ms: 1_000,
            provenance: Provenance {
                source: "art_cli".to_string(),
                producer_instance_id: run_id.to_string(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: MetricScope::RunSelf,
                completeness: Completeness::Complete,
                gap_reason: None,
                adapter_version: "accept-0.1".to_string(),
            },
        },
    }
}

fn make_run_ended(run_id: &str, completeness: Completeness) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: lifecycle_key(run_id, ArtCliEvent::RunEnded),
        native_event_id: None,
        run_id: run_id.to_string(),
        recorded_at_ms: Some(9_000),
        payload: EventPayload::RunEnded {
            status: RunStatus::Succeeded,
            ended_at_ms: 9_000,
            run_wall_time_ms: 8_000,
            known_wait_time_ms: None,
            tool_gaps: Vec::new(),
            removed: Default::default(),
            provenance: Provenance {
                source: "art_cli".to_string(),
                producer_instance_id: run_id.to_string(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: MetricScope::RunSelf,
                completeness,
                gap_reason: None,
                adapter_version: "accept-0.1".to_string(),
            },
        },
    }
}

/// 门槛 1：公开边界——原始 JSON 校验先于反序列化，禁止字段与非白名单字段均不可绕过。
#[test]
fn gate1_raw_json_whitelist_and_forbidden_keys_before_deserialization() {
    let tmp = temp_dir("gate1");
    let config_path = tmp.join("art-config.json");
    let run_id = encode_run_id(1_712_000_000_000, [1u8; 10]).unwrap();

    // 负例 A：事件含禁止键 `prompt`（若直接反序列化 EventEnvelope 会被静默忽略！）
    let data_a = tmp.join("neg-prompt");
    let run_dir_a = data_a.join("data/v1/repos/demo/runs/2026-04");
    fs::create_dir_all(&run_dir_a).unwrap();
    let line_prompt = format!(
        r#"{{"schema_version":3,"ingest_event_id":"g1:1","native_event_id":null,"run_id":"{run_id}","recorded_at_ms":1000,"event_type":"run_ended","status":"succeeded","ended_at_ms":2000,"run_wall_time_ms":1000,"prompt":"secret user prompt","provenance":{{"source":"test","producer_instance_id":"p1","metric_mode":"delta","scope":"run_self","completeness":"complete","adapter_version":"0.2.0"}}}}"#
    );
    fs::write(
        run_dir_a.join(format!("{run_id}.jsonl")),
        format!("{line_prompt}\n"),
    )
    .unwrap();

    let out = run_art(
        &tmp,
        &config_path,
        &["--json", "validate", data_a.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(2));
    let val_a: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(val_a["ok"], false);
    assert!(
        val_a["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e.as_str().unwrap().contains("prompt"))
    );

    // 负例 B：事件含不在白名单中的任意未知字段 `extra_debug_blob`
    let data_b = tmp.join("neg-unlisted");
    let run_dir_b = data_b.join("data/v1/repos/demo/runs/2026-04");
    fs::create_dir_all(&run_dir_b).unwrap();
    let line_unlisted = format!(
        r#"{{"schema_version":3,"ingest_event_id":"g1:2","native_event_id":null,"run_id":"{run_id}","recorded_at_ms":1000,"event_type":"run_ended","status":"succeeded","ended_at_ms":2000,"run_wall_time_ms":1000,"extra_debug_blob":"should_not_pass","provenance":{{"source":"test","producer_instance_id":"p1","metric_mode":"delta","scope":"run_self","completeness":"complete","adapter_version":"0.2.0"}}}}"#
    );
    fs::write(
        run_dir_b.join(format!("{run_id}.jsonl")),
        format!("{line_unlisted}\n"),
    )
    .unwrap();

    let out = run_art(
        &tmp,
        &config_path,
        &["--json", "validate", data_b.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(2));
    let val_b: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        val_b["errors"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e.as_str().unwrap().contains("extra_debug_blob"))
    );

    // 负例 C：prs/*.json 含非白名单字段
    let data_c = tmp.join("neg-pr");
    let pr_dir = data_c.join("data/v1/repos/demo/prs/0000-0999");
    fs::create_dir_all(&pr_dir).unwrap();
    fs::write(
        pr_dir.join("pr-1.json"),
        r#"{"schema_version":1,"repo":"demo","pr_number":1,"task_id":"issue#1","merged":true,"review_rework_rounds":0,"first_review_passed":true,"commit_mappings":[],"unexpected_field":123}"#,
    )
    .unwrap();
    let out = run_art(
        &tmp,
        &config_path,
        &["--json", "validate", data_c.to_str().unwrap()],
    );
    assert_eq!(out.status.code(), Some(2));
}

/// 门槛 2：持久化——原子替换、单写者锁拒绝、旧记录文件上的两处拒写与中途短写注入。
#[test]
fn gate2_persistence_atomic_locks_and_fault_injection_on_existing_run() {
    let tmp = temp_dir("gate2");
    let git_repo = tmp.join("work-repo");
    let data_repo = tmp.join("data-repo");
    let config_dir = tmp.join("cfg-dir");
    let config_path = config_dir.join("art-config.json");
    let db_path = tmp.join("cache.sqlite");
    fs::create_dir_all(&git_repo).unwrap();
    fs::create_dir_all(&data_repo).unwrap();
    fs::create_dir_all(&config_dir).unwrap();
    support::declare(&data_repo, "demo");
    let task = support::task(1683);

    run_git(&git_repo, &["init", "-b", "main"]);
    run_git(&git_repo, &["config", "user.name", "Test Agent"]);
    run_git(&git_repo, &["config", "user.email", "test@example.com"]);
    fs::write(git_repo.join("README.md"), "hello\n").unwrap();
    run_git(&git_repo, &["add", "."]);
    run_git(&git_repo, &["commit", "-m", "chore: initial"]);

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "run",
            "start",
            "--task",
            &task,
            "--role",
            "implementation",
            "--harness",
            "openai/codex/cli",
            "--harness-version",
            "0.2.0",
            "--year-month",
            "2026-04",
        ],
    );
    assert!(out.status.success());
    let run_id = serde_json::from_slice::<Value>(&out.stdout).unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 先写入一条旧记录（120 tokens），确保所有故障均在“已有旧记录的文件”上注入。
    let log_old = tmp.join("old-120.jsonl");
    fs::write(
        &log_old,
        concat!(
            r#"{"type":"thread.started","thread_id":"th_120"}"#,
            "\n",
            r#"{"timestamp_ms":1712000010000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"medium","usage":{"input_tokens":120,"cached_input_tokens":0,"output_tokens":30,"reasoning_output_tokens":0}}"#,
            "\n"
        ),
    )
    .unwrap();
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_old",
            "--file",
            log_old.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());

    let run_file = data_repo
        .join("data/v1/repos/demo/runs/2026-04")
        .join(format!("{run_id}.jsonl"));
    let old_bytes = fs::read(&run_file).unwrap();

    // 故障 1：单写者锁冲突（同一 Run 锁被占用时并发写入明确拒绝，旧文件字节不变）
    let log_new = tmp.join("new-165.jsonl");
    fs::write(
        &log_new,
        concat!(
            r#"{"type":"thread.started","thread_id":"th_165"}"#,
            "\n",
            r#"{"timestamp_ms":1712000020000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"medium","usage":{"input_tokens":165,"cached_input_tokens":0,"output_tokens":45,"reasoning_output_tokens":0}}"#,
            "\n"
        ),
    )
    .unwrap();
    {
        let _held_run_lock =
            acquire_run_write_lock(&data_repo, "demo", "2026-04", &run_id).unwrap();
        let out = run_art(
            &git_repo,
            &config_path,
            &[
                "--json",
                "--data-repo",
                data_repo.to_str().unwrap(),
                "--repo",
                "demo",
                "ingest",
                "codex",
                "--execution-id",
                "exec-log_new",
                "--file",
                log_new.to_str().unwrap(),
            ],
        );
        assert_eq!(out.status.code(), Some(1));
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("并发写入冲突"),
            "stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(fs::read(&run_file).unwrap(), old_bytes);
    }

    // 故障 2：单写者锁冲突（配置目录锁被占用时拒绝写入，旧文件字节不变）
    {
        let cfg_lock = config_dir.join(".art-config.lock");
        let _held_cfg_lock = SingleWriterLock::acquire(&cfg_lock).unwrap();
        let out = run_art(
            &git_repo,
            &config_path,
            &[
                "--json",
                "--data-repo",
                data_repo.to_str().unwrap(),
                "--repo",
                "demo",
                "ingest",
                "codex",
                "--execution-id",
                "exec-log_new",
                "--file",
                log_new.to_str().unwrap(),
            ],
        );
        assert_eq!(out.status.code(), Some(1));
        assert_eq!(fs::read(&run_file).unwrap(), old_bytes);
    }
    // 确认 config_lock_path 正常可用
    let _ = config_lock_path();

    // 故障 3：中途短写注入（向同目录临时文件写入 16 字节后失败），旧 Run 文件逐字节不变且无残留临时文件
    let mut extended = old_bytes.clone();
    extended.extend_from_slice(b"{\"partial_corrupted_line\":true\n");
    let short_err = write_bytes_atomic_short_write_fault(&run_file, &extended, 16)
        .expect_err("short write must fail");
    assert!(short_err.contains("模拟中途短写失败"));
    assert_eq!(fs::read(&run_file).unwrap(), old_bytes);
    let tmp_leftovers: Vec<_> = fs::read_dir(run_file.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().starts_with(".art-tmp-"))
        .collect();
    assert!(tmp_leftovers.is_empty());

    // 恢复正常后重试：新增恰好 1 条（165 tokens），再次重导沿用 ID 新增 0 条，总计 120 + 165 = 285
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_new",
            "--file",
            log_new.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let first_ok: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(first_ok["events_written"], 1);
    let prod_new = first_ok["producer_id"].as_str().unwrap().to_string();

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_new",
            "--file",
            log_new.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let second_ok: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(second_ok["producer_id"], prod_new);
    assert_eq!(second_ok["events_written"], 0);
    assert_eq!(second_ok["events_skipped_duplicate"], 1);

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "report",
            "task",
            &task,
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let summary: Value = serde_json::from_slice(&out.stdout).unwrap();
    // Both independent streams have only their first, unproven reading.
    assert_eq!(summary["observed_input_tokens"], 0);
    assert_eq!(summary["cumulative_turn_snapshots"], 2);
}

/// 门槛 3A：Codex 累计基线（120→150→165=45）、缺初始基线（观测 15、总量未知）、重复/乱序不加量、
/// 仅真实工具计入工具调用、无时间戳不填 0 且不报 complete、整轮累计不算单次模型请求。
#[test]
fn gate3_codex_baselines_missing_baseline_out_of_order_tools_and_missing_ts() {
    // 1. 已知基线 120 → 150 → 165，再加乱序 150 与重复 165：净增量必须严格为 45
    let usage = |input| NormalizedUsage {
        input_tokens: Some(input),
        ..Default::default()
    };
    let snapshots = [
        ("base", Some(10), false, usage(120)),
        ("d1", Some(20), true, usage(150)),
        ("d2", Some(30), true, usage(165)),
        ("ooo", Some(40), true, usage(150)),
        ("dup", Some(50), true, usage(165)),
    ];
    let readings: Vec<Reading<'_>> = snapshots
        .iter()
        .map(|(id, at, fresh, usage)| Reading {
            id,
            run_id: "run",
            order_ms: *at,
            fresh: *fresh,
            usage,
        })
        .collect();
    let shares: Vec<Option<u64>> = attribute(&readings, false)
        .into_iter()
        .map(|share| share.exact().input_tokens)
        .collect();
    // 基线快照只建立起点；乱序与重复快照不加量。
    assert_eq!(shares, [None, Some(30), Some(15), Some(0), Some(0)]);
    assert_eq!(shares.iter().flatten().sum::<u64>(), 45);

    // 2. 缺初始基线：仅见 150、165 → observed_input_tokens = Some(15)，input_tokens = None（完整总量未知）
    let run_missing = encode_run_id(1_712_000_010_000, [2u8; 10]).unwrap();
    let codex_missing_base = concat!(
        r#"{"timestamp_ms":1000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"high","missing_initial_baseline":true,"usage":{"input_tokens":150,"cached_input_tokens":20,"cache_write_input_tokens":10,"output_tokens":40,"reasoning_output_tokens":5}}"#,
        "\n",
        r#"{"timestamp_ms":2000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"high","missing_initial_baseline":true,"usage":{"input_tokens":165,"cached_input_tokens":25,"cache_write_input_tokens":10,"output_tokens":50,"reasoning_output_tokens":8}}"#,
        "\n"
    );
    let evs_missing = parse_codex_jsonl(
        &run_missing,
        Some("sess_m"),
        "prod_m",
        Some("prod_m"),
        "0",
        codex_missing_base,
    )
    .unwrap();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        make_run_started(&run_missing, None, "openai/codex/cli"),
        support::linked(&run_missing, "gh:illusion-tech/laneflow#1"),
    ])
    .unwrap();
    db.ingest_events(&evs_missing).unwrap();
    db.ingest_events(&[make_run_ended(&run_missing, Completeness::Complete)])
        .unwrap();
    let s_missing = db.task_summary("gh:illusion-tech/laneflow#1").unwrap();
    assert_eq!(s_missing.observed_input_tokens, Some(15));
    assert_eq!(s_missing.input_tokens, None);
    assert_eq!(s_missing.total_tokens, None);
    assert_eq!(s_missing.single_model_requests, 0);
    assert_eq!(s_missing.cumulative_turn_snapshots, 2);
    assert!(s_missing.uncertain_coverage);

    // 3. 真实工具过滤 + 缺失时间戳不填 0 且不报 complete + 保留 token 子类
    let run_tools = encode_run_id(1_712_000_020_000, [3u8; 10]).unwrap();
    let codex_mixed = concat!(
        r#"{"type":"item.completed","item":{"id":"m1","type":"agent_message","status":"completed"}}"#,
        "\n",
        r#"{"type":"item.completed","item":{"id":"r1","type":"reasoning","status":"completed"}}"#,
        "\n",
        r#"{"type":"item.completed","item":{"id":"c1","type":"command_execution","name":"cargo_test","status":"completed"}}"#,
        "\n",
        r#"{"type":"turn.completed","model":"openai/gpt-5.4","effort":"high","usage":{"input_tokens":200,"cached_input_tokens":80,"cache_write_input_tokens":20,"output_tokens":60,"reasoning_output_tokens":15}}"#,
        "\n"
    );
    let evs_tools = parse_codex_jsonl(
        &run_tools,
        Some("sess_t"),
        "prod_t",
        Some("prod_t"),
        "0",
        codex_mixed,
    )
    .unwrap();
    // 跳过 agent_message 和 reasoning，仅保留 1 条 command_execution + 1 条 turn.completed
    assert_eq!(evs_tools.len(), 2);
    for ev in &evs_tools {
        assert_eq!(ev.recorded_at_ms, None, "缺失时间戳绝不填 0");
    }

    let mut db2 = TelemetryDb::open_in_memory().unwrap();
    db2.ingest_events(&[
        make_run_started(&run_tools, None, "openai/codex/cli"),
        support::linked(&run_tools, "gh:illusion-tech/laneflow#2"),
    ])
    .unwrap();
    db2.ingest_events(&evs_tools).unwrap();
    db2.ingest_events(&[make_run_ended(&run_tools, Completeness::Complete)])
        .unwrap();
    let s_tools = db2.task_summary("gh:illusion-tech/laneflow#2").unwrap();
    assert_eq!(s_tools.tool_logical_calls, 1);
    assert_eq!(s_tools.complete_runs, 0, "缺失时间戳的 Run 不得报 complete");
    assert!(s_tools.uncertain_coverage);
    assert_eq!(s_tools.input_tokens, None);
    assert_eq!(s_tools.observed_input_tokens, Some(0));
    let rows = db2
        .run_details("gh:illusion-tech/laneflow#2", None)
        .unwrap();
    let observed = rows[0].direct.tokens.observed.as_ref().unwrap();
    assert_eq!(observed.cache_read_input_tokens, Some(0));
    assert_eq!(observed.cache_write_input_tokens, Some(0));
    assert_eq!(observed.reasoning_output_tokens, Some(0));
    assert_eq!(s_tools.single_model_requests, 0);
    assert_eq!(s_tools.cumulative_turn_snapshots, 1);
}

/// 门槛 3B：三层树的不同消息分别计量，同一消息的多个内容块去重，缺口保留。
#[test]
fn gate3_claude_code_three_level_tree_partial_coverage_and_shared_message_id() {
    let parent_id = encode_run_id(1_712_000_030_000, [4u8; 10]).unwrap();
    let child_id = encode_run_id(1_712_000_031_000, [5u8; 10]).unwrap();
    let grandchild_id = encode_run_id(1_712_000_032_000, [6u8; 10]).unwrap();

    // 父侧子代理与孙 Run 各有一条独立消息，中间 Run 无明细。
    // 孙 Run 的同一消息写成两个内容块，只计一次。
    let categories = |uncached: u64, read: u64, write: u64, output: u64| {
        serde_json::json!({
            "input_tokens": uncached, "cache_read_input_tokens": read,
            "cache_creation_input_tokens": write, "output_tokens": output,
        })
    };
    let parent_log = support::Message {
        session: "sess-parent",
        sidechain: true,
        usage: Some(categories(60, 30, 10, 40)),
        ..support::message("msg_parent", 0, 0, 0)
    }
    .lines();
    let grandchild = support::Message {
        session: "sess-gc",
        usage: Some(categories(20, 10, 0, 12)),
        ..support::message("msg_gc_shared", 10, 0, 0)
    }
    .lines();
    let mut lines: Vec<String> = grandchild.lines().map(str::to_owned).collect();
    let second_block = lines[1].replace("msg_gc_shared-a", "msg_gc_shared-b");
    lines.insert(2, second_block);
    let grandchild_log: String = lines.iter().map(|l| format!("{l}\n")).collect();

    let parent_evs =
        parse_claude_code_jsonl(&parent_id, "prod_p", None, true, &parent_log).unwrap();
    let grandchild_evs =
        parse_claude_code_jsonl(&grandchild_id, "prod_gc", None, true, &grandchild_log).unwrap();

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        make_run_started(&parent_id, None, "anthropic/claude-code/cli"),
        support::linked(&parent_id, "gh:illusion-tech/laneflow#3"),
        make_run_started(&child_id, Some(&parent_id), "anthropic/claude-code/cli"),
        support::linked(&child_id, "gh:illusion-tech/laneflow#3"),
        make_run_started(&grandchild_id, Some(&child_id), "anthropic/claude-code/cli"),
        support::linked(&grandchild_id, "gh:illusion-tech/laneflow#3"),
    ])
    .unwrap();
    db.ingest_events(&parent_evs).unwrap();
    db.ingest_events(&grandchild_evs).unwrap();
    db.ingest_events(&[
        make_run_ended(&parent_id, Completeness::Complete),
        make_run_ended(&child_id, Completeness::Partial),
        make_run_ended(&grandchild_id, Completeness::Complete),
    ])
    .unwrap();

    let summary = db.task_summary("gh:illusion-tech/laneflow#3").unwrap();
    assert_eq!(summary.single_model_requests, 2);
    assert_eq!(summary.observed_input_tokens, Some(130));
    assert_eq!(summary.observed_output_tokens, Some(52));
    assert_eq!(summary.input_tokens, None);
    assert_eq!(summary.output_tokens, None);
    assert!(summary.uncertain_coverage);
    let warned = |code: &str| summary.coverage_warnings.iter().any(|w| w.contains(code));
    assert!(warned("transcript_unrecorded_calls"));
    assert!(!warned("partial_subtree_coverage"));

    // 单独验证 Grandchild 的共享 message_id 只计一次请求（30 而非 60）
    let mut db_gc = TelemetryDb::open_in_memory().unwrap();
    db_gc
        .ingest_events(&[
            make_run_started(&grandchild_id, None, "anthropic/claude-code/cli"),
            support::linked(&grandchild_id, "gh:illusion-tech/laneflow#4"),
        ])
        .unwrap();
    db_gc.ingest_events(&grandchild_evs).unwrap();
    db_gc
        .ingest_events(&[make_run_ended(&grandchild_id, Completeness::Complete)])
        .unwrap();
    let s_gc = db_gc.task_summary("gh:illusion-tech/laneflow#4").unwrap();
    assert_eq!(s_gc.observed_input_tokens, Some(30));
    assert_eq!(s_gc.single_model_requests, 1);
}

/// 门槛 4：隔离 Git Rebase 归因——正例通过，同消息不同改动、顺序不一致、空 diff、重复 patch-id 均失败关闭。
#[test]
fn gate4_git_rebase_positive_and_negative_patch_id_attribution() {
    let tmp = temp_dir("gate4-git");
    run_git(&tmp, &["init", "-b", "main"]);
    run_git(&tmp, &["config", "user.name", "Test"]);
    run_git(&tmp, &["config", "user.email", "test@example.com"]);
    fs::write(tmp.join("base.txt"), "base\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", "chore: base"]);
    let base_oid = run_git(&tmp, &["rev-parse", "HEAD"]);

    let run_a = encode_run_id(1_712_000_040_000, [7u8; 10]).unwrap();

    // 创建 PR 分支（2 提交）
    run_git(&tmp, &["checkout", "-b", "pr/1"]);
    fs::write(tmp.join("a.txt"), "alpha\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(
        &tmp,
        &["commit", "-m", &format!("feat: a\n\nAgent-Run: {run_a}")],
    );
    fs::write(tmp.join("b.txt"), "beta\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(
        &tmp,
        &["commit", "-m", &format!("feat: b\n\nAgent-Run: {run_a}")],
    );
    let pr_commits = read_git_commits(&tmp, &format!("{base_oid}..pr/1")).unwrap();
    assert_eq!(pr_commits.len(), 2);
    assert!(pr_commits.iter().all(|c| c.patch_id.is_some()));

    // 推进 main 并执行真实 rebase（正例）
    run_git(&tmp, &["checkout", "main"]);
    fs::write(tmp.join("main_only.txt"), "main\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", "chore: advance main"]);
    let main_before = run_git(&tmp, &["rev-parse", "HEAD"]);

    run_git(&tmp, &["checkout", "-b", "rebased", "pr/1"]);
    run_git(&tmp, &["rebase", "main"]);
    let main_commits = read_git_commits(&tmp, &format!("{main_before}..rebased")).unwrap();

    let ok_maps = map_rebased_commits(&pr_commits, &main_commits);
    assert_eq!(ok_maps.len(), 2);
    assert!(
        ok_maps
            .iter()
            .all(|m| m.main_oid.is_some() && m.unresolved_reason.is_none())
    );

    // 反例 1：同消息不同改动（patch-id 不同）→ 保留 main_oid = None
    run_git(&tmp, &["checkout", "-b", "diff-content", &main_before]);
    fs::write(tmp.join("a.txt"), "DIFFERENT_ALPHA\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(
        &tmp,
        &["commit", "-m", &format!("feat: a\n\nAgent-Run: {run_a}")],
    );
    fs::write(tmp.join("b.txt"), "beta\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(
        &tmp,
        &["commit", "-m", &format!("feat: b\n\nAgent-Run: {run_a}")],
    );
    let diff_content_commits =
        read_git_commits(&tmp, &format!("{main_before}..diff-content")).unwrap();
    let neg_diff = map_rebased_commits(&pr_commits, &diff_content_commits);
    assert_eq!(neg_diff[0].main_oid, None);
    assert!(
        neg_diff[0]
            .unresolved_reason
            .as_deref()
            .unwrap()
            .contains("patch_id_mismatch")
    );

    // 反例 2：顺序不一致（b 在 a 之前）→ 保留 main_oid = None 并标记 commit_order_mismatch
    let swapped = vec![main_commits[1].clone(), main_commits[0].clone()];
    let neg_order = map_rebased_commits(&pr_commits, &swapped);
    assert!(neg_order.iter().all(|m| m.main_oid.is_none()));
    assert!(
        neg_order[0]
            .unresolved_reason
            .as_deref()
            .unwrap()
            .contains("commit_order_mismatch")
    );

    // 反例 3：空 diff / 无法取证 patch_id → missing_patch_id
    let empty_pr = vec![GitCommitInfo {
        oid: "1111".to_string(),
        message: format!("chore: empty\n\nAgent-Run: {run_a}"),
        patch_id: None,
    }];
    let empty_main = vec![GitCommitInfo {
        oid: "2222".to_string(),
        message: format!("chore: empty\n\nAgent-Run: {run_a}"),
        patch_id: None,
    }];
    let neg_empty = map_rebased_commits(&empty_pr, &empty_main);
    assert_eq!(neg_empty[0].main_oid, None);
    assert!(
        neg_empty[0]
            .unresolved_reason
            .as_deref()
            .unwrap()
            .contains("missing_patch_id")
    );

    // 反例 4：多候选共享相同 patch_id → ambiguous_patch_id
    let dup_pr = vec![pr_commits[0].clone(), pr_commits[0].clone()];
    let dup_main = vec![main_commits[0].clone(), main_commits[0].clone()];
    let neg_ambig = map_rebased_commits(&dup_pr, &dup_main);
    assert!(neg_ambig.iter().all(|m| m.main_oid.is_none()));
    assert!(
        neg_ambig[0]
            .unresolved_reason
            .as_deref()
            .unwrap()
            .contains("ambiguous_patch_id")
    );
}

/// 门槛 4 补充：变基丢弃已被基底吸收的改动块后，`patch-id` 不同但复放树相同即回填 `main_oid`；
/// 复放不成立（树不同、冲突、父提交取不到）仍失败关闭，且原因与现有原因可区分。
#[test]
fn gate4_rebased_replay_recovers_absorbed_hunks_and_fails_closed() {
    let tmp = temp_dir("gate4-replay");
    run_git(&tmp, &["init", "-b", "main"]);
    run_git(&tmp, &["config", "user.name", "Test"]);
    run_git(&tmp, &["config", "user.email", "test@example.com"]);
    fs::write(tmp.join("doc.md"), "Date: OLD\n").unwrap();
    fs::write(tmp.join("x.txt"), "x\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", "chore: base"]);
    let base_oid = run_git(&tmp, &["rev-parse", "HEAD"]);

    let run_a = encode_run_id(1_712_000_060_000, [9u8; 10]).unwrap();
    let run_b = encode_run_id(1_712_000_060_010, [10u8; 10]).unwrap();
    let msg = format!("feat: our change\n\nAgent-Run: {run_a}");

    // 先合入的另一个 PR 把同一行改成相同的值
    run_git(&tmp, &["checkout", "-b", "other"]);
    fs::write(tmp.join("doc.md"), "Date: NEW\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", "docs: bump date"]);
    run_git(&tmp, &["checkout", "main"]);
    run_git(&tmp, &["merge", "--ff-only", "other"]);
    let main_tip = run_git(&tmp, &["rev-parse", "HEAD"]);

    // 本 PR：同一行改成相同值，并新增一个文件
    run_git(&tmp, &["checkout", "-b", "pr/1", &base_oid]);
    fs::write(tmp.join("doc.md"), "Date: NEW\n").unwrap();
    fs::write(tmp.join("y.txt"), "y\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", &msg]);
    let pr_commits = read_git_commits(&tmp, &format!("{base_oid}..pr/1")).unwrap();

    run_git(&tmp, &["rebase", "main"]);
    let main_commits = read_git_commits(&tmp, &format!("{main_tip}..pr/1")).unwrap();
    assert_eq!(pr_commits.len(), 1);
    assert_eq!(main_commits.len(), 1);
    // 前提：落地提交少了已被基底吸收的那一处，patch-id 因此不同
    assert_ne!(pr_commits[0].patch_id, main_commits[0].patch_id);

    // 纯 patch-id 判定仍失败关闭，现有行为与文案不变
    let fallback = map_rebased_commits(&pr_commits, &main_commits);
    assert_eq!(fallback[0].main_oid, None);
    assert!(
        fallback[0]
            .unresolved_reason
            .as_deref()
            .unwrap()
            .contains("patch_id_mismatch")
    );

    if !git_merge_tree_replay_supported(&tmp) {
        // Git 能力不足：退回 patch-id 判定并写明原因，不静默当作已解析
        let skipped = map_rebased_commits_with_replay(&pr_commits, &main_commits, |_, _| {
            ReplayVerdict::Unavailable(ReplayUnavailable::MergeTreeUnsupported)
        });
        assert_eq!(skipped[0].main_oid, None);
        let reason = skipped[0].unresolved_reason.as_deref().unwrap();
        assert!(reason.contains("patch_id_mismatch"));
        assert!(reason.contains("replay unavailable"));
        return;
    }

    let replay_map = |pr: &[GitCommitInfo], main: &[GitCommitInfo]| {
        map_rebased_commits_with_replay(pr, main, |original, landed| {
            verify_rebased_replay(&tmp, &original.oid, &landed.oid).verdict
        })
    };

    // 正例：复放树相同 → 回填 main_oid
    let resolved = replay_map(&pr_commits, &main_commits);
    assert_eq!(
        resolved[0].main_oid.as_deref(),
        Some(main_commits[0].oid.as_str())
    );
    assert_eq!(resolved[0].unresolved_reason, None);

    // 反例 1：同消息不同内容 → 复放无冲突但树不同
    run_git(&tmp, &["checkout", "-b", "neg-different", &main_tip]);
    fs::write(tmp.join("y.txt"), "DIFFERENT\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", &msg]);
    let neg_different = read_git_commits(&tmp, &format!("{main_tip}..neg-different")).unwrap();
    assert_eq!(
        verify_rebased_replay(&tmp, &pr_commits[0].oid, &neg_different[0].oid).verdict,
        ReplayVerdict::TreeMismatch
    );
    let mapped = replay_map(&pr_commits, &neg_different);
    assert_eq!(mapped[0].main_oid, None);
    assert!(
        mapped[0]
            .unresolved_reason
            .as_deref()
            .unwrap()
            .contains("replay_tree_mismatch")
    );

    // 反例 2：落地提交比复放结果多内容 → 树不同
    run_git(&tmp, &["checkout", "-b", "neg-extra", &main_tip]);
    fs::write(tmp.join("y.txt"), "y\n").unwrap();
    fs::write(tmp.join("z.txt"), "z\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", &msg]);
    let neg_extra = read_git_commits(&tmp, &format!("{main_tip}..neg-extra")).unwrap();
    let mapped = replay_map(&pr_commits, &neg_extra);
    assert_eq!(mapped[0].main_oid, None);
    assert!(
        mapped[0]
            .unresolved_reason
            .as_deref()
            .unwrap()
            .contains("replay_tree_mismatch")
    );

    // 反例 3：基底对同一行做了不同改动 → 复放冲突（退出码 1）
    run_git(&tmp, &["checkout", "-b", "conflict-main", &base_oid]);
    fs::write(tmp.join("doc.md"), "Date: CONFLICT\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", "docs: conflicting date"]);
    let conflict_tip = run_git(&tmp, &["rev-parse", "HEAD"]);
    run_git(&tmp, &["checkout", "-b", "neg-conflict", &conflict_tip]);
    fs::write(tmp.join("y.txt"), "y\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", &msg]);
    let neg_conflict = read_git_commits(&tmp, &format!("{conflict_tip}..neg-conflict")).unwrap();
    assert_eq!(
        verify_rebased_replay(&tmp, &pr_commits[0].oid, &neg_conflict[0].oid).verdict,
        ReplayVerdict::Conflict
    );
    let mapped = replay_map(&pr_commits, &neg_conflict);
    assert_eq!(mapped[0].main_oid, None);
    assert!(
        mapped[0]
            .unresolved_reason
            .as_deref()
            .unwrap()
            .contains("replay_conflict")
    );

    // 反例 4：父提交取不到 → 复放不可用，原因与现有原因可区分
    let missing = "0".repeat(pr_commits[0].oid.len());
    assert!(matches!(
        verify_rebased_replay(&tmp, &missing, &main_commits[0].oid).verdict,
        ReplayVerdict::Unavailable(_)
    ));
    let tampered = vec![GitCommitInfo {
        oid: missing,
        ..pr_commits[0].clone()
    }];
    let mapped = replay_map(&tampered, &main_commits);
    assert_eq!(mapped[0].main_oid, None);
    let reason = mapped[0].unresolved_reason.as_deref().unwrap();
    assert!(reason.contains("patch_id_mismatch"));
    assert!(reason.contains("replay unavailable"));

    // 复放通过后 trailer 与提交消息的核对照常执行，不因复放通过而跳过
    run_git(&tmp, &["checkout", "-b", "neg-trailer", "pr/1"]);
    run_git(
        &tmp,
        &[
            "commit",
            "--amend",
            "-m",
            &format!("feat: our change\n\nAgent-Run: {run_b}"),
        ],
    );
    let neg_trailer = read_git_commits(&tmp, &format!("{main_tip}..neg-trailer")).unwrap();
    let mapped = replay_map(&pr_commits, &neg_trailer);
    assert_eq!(mapped[0].main_oid, None);
    assert_eq!(
        mapped[0].unresolved_reason.as_deref(),
        Some("agent_run_trailer_mismatch")
    );

    run_git(&tmp, &["checkout", "-b", "neg-message", "pr/1"]);
    run_git(
        &tmp,
        &[
            "commit",
            "--amend",
            "-m",
            &format!("feat: our change, reworded\n\nAgent-Run: {run_a}"),
        ],
    );
    let neg_message = read_git_commits(&tmp, &format!("{main_tip}..neg-message")).unwrap();
    let mapped = replay_map(&pr_commits, &neg_message);
    assert_eq!(mapped[0].main_oid, None);
    assert_eq!(
        mapped[0].unresolved_reason.as_deref(),
        Some("commit_message_mismatch")
    );
}

/// 门槛 4 补充：多提交 PR 逐个复放，合并基取各自的父提交。
#[test]
fn gate4_rebased_replay_uses_each_commit_parent_as_merge_base() {
    let tmp = temp_dir("gate4-replay-multi");
    run_git(&tmp, &["init", "-b", "main"]);
    run_git(&tmp, &["config", "user.name", "Test"]);
    run_git(&tmp, &["config", "user.email", "test@example.com"]);
    fs::write(tmp.join("doc.md"), "Date: OLD\n").unwrap();
    fs::write(tmp.join("x.txt"), "x\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", "chore: base"]);
    let base_oid = run_git(&tmp, &["rev-parse", "HEAD"]);

    let run_a = encode_run_id(1_712_000_060_020, [11u8; 10]).unwrap();
    let msg_c1 = format!("feat: c1 adds a\n\nAgent-Run: {run_a}");
    let msg_c2 = format!("feat: c2 edits a and date\n\nAgent-Run: {run_a}");

    // 先合入的另一个 PR 吸收 c2 里的那一处改动
    run_git(&tmp, &["checkout", "-b", "other"]);
    fs::write(tmp.join("doc.md"), "Date: NEW\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", "docs: bump date"]);
    run_git(&tmp, &["checkout", "main"]);
    run_git(&tmp, &["merge", "--ff-only", "other"]);
    let main_tip = run_git(&tmp, &["rev-parse", "HEAD"]);

    run_git(&tmp, &["checkout", "-b", "pr-orig", &base_oid]);
    fs::write(tmp.join("a.txt"), "alpha\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", &msg_c1]);
    fs::write(tmp.join("a.txt"), "alpha2\n").unwrap();
    fs::write(tmp.join("doc.md"), "Date: NEW\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", &msg_c2]);
    let pr_commits = read_git_commits(&tmp, &format!("{base_oid}..pr-orig")).unwrap();

    run_git(&tmp, &["checkout", "-b", "pr-rebased", "pr-orig"]);
    run_git(&tmp, &["rebase", "main"]);
    let main_commits = read_git_commits(&tmp, &format!("{main_tip}..pr-rebased")).unwrap();
    assert_eq!(pr_commits.len(), 2);
    assert_eq!(main_commits.len(), 2);
    // c1 未被吸收，patch-id 不变；c2 少了已被基底吸收的那一处
    assert_eq!(pr_commits[0].patch_id, main_commits[0].patch_id);
    assert_ne!(pr_commits[1].patch_id, main_commits[1].patch_id);

    if !git_merge_tree_replay_supported(&tmp) {
        return;
    }

    // c2 的复放只有以它自己的父提交（c1）为合并基才成立：PR 分叉点会让 a.txt 冲突。
    assert_eq!(
        verify_rebased_replay(&tmp, &pr_commits[1].oid, &main_commits[1].oid).verdict,
        ReplayVerdict::Matched
    );
    let mappings =
        map_rebased_commits_with_replay(&pr_commits, &main_commits, |original, landed| {
            verify_rebased_replay(&tmp, &original.oid, &landed.oid).verdict
        });
    assert_eq!(mappings.len(), 2);
    assert!(
        mappings
            .iter()
            .all(|m| m.main_oid.is_some() && m.unresolved_reason.is_none())
    );
    assert_eq!(
        mappings[0].main_oid.as_deref(),
        Some(main_commits[0].oid.as_str())
    );
    assert_eq!(
        mappings[1].main_oid.as_deref(),
        Some(main_commits[1].oid.as_str())
    );
}

/// 门槛 4 补充：对象库故障使 `git merge-tree` 真实失败时，公共记录只写稳定分类与退出码，
/// Git 原始错误文本（含本机绝对路径）只留在本地诊断。
#[test]
fn gate4_replay_runtime_failure_keeps_git_stderr_out_of_the_record() {
    /// 让 `git merge-tree --write-tree` 真实失败：先算出复放结果树，再把该松散对象
    /// 换成同名目录，git 再次复放即以非 0/1 退出码结束，错误文本含本机对象库路径。
    /// 返回是否成功制造；复放仍能完成时返回 false，由调用方跳过。
    fn break_result_tree_object(
        repo: &Path,
        original: &str,
        original_parent: &str,
        landed_parent: &str,
    ) -> bool {
        let merge_tree = || {
            Command::new("git")
                .current_dir(repo)
                .arg("merge-tree")
                .arg("--write-tree")
                .arg(format!("--merge-base={original_parent}"))
                .arg(landed_parent)
                .arg(original)
                .output()
                .expect("spawn git merge-tree")
        };
        let first = merge_tree();
        if first.status.code() != Some(0) {
            return false;
        }
        let tree = String::from_utf8_lossy(&first.stdout);
        let tree = tree.lines().next().unwrap_or_default().trim().to_string();
        if tree.len() < 3 {
            return false;
        }
        let (fanout, rest) = tree.split_at(2);
        let object = repo.join(".git/objects").join(fanout).join(rest);
        if object.is_file() {
            fs::remove_file(&object).unwrap();
        }
        fs::create_dir_all(&object).unwrap();
        !matches!(merge_tree().status.code(), Some(0) | Some(1))
    }

    let tmp = temp_dir("gate4-replay-broken-object");
    run_git(&tmp, &["init", "-b", "main"]);
    run_git(&tmp, &["config", "user.name", "Test"]);
    run_git(&tmp, &["config", "user.email", "test@example.com"]);
    run_git(&tmp, &["config", "gc.auto", "0"]);
    fs::write(tmp.join("doc.md"), "Date: OLD\n").unwrap();
    fs::write(tmp.join("x.txt"), "x\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", "chore: base"]);
    let base_oid = run_git(&tmp, &["rev-parse", "HEAD"]);

    let run_a = encode_run_id(1_712_000_060_030, [12u8; 10]).unwrap();
    let msg = format!("feat: our change\n\nAgent-Run: {run_a}");

    // 先合入的另一个 PR 吸收同一行改动，并多带一个文件
    run_git(&tmp, &["checkout", "-b", "other"]);
    fs::write(tmp.join("doc.md"), "Date: NEW\n").unwrap();
    fs::write(tmp.join("m.txt"), "m\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", "docs: bump date"]);
    run_git(&tmp, &["checkout", "main"]);
    run_git(&tmp, &["merge", "--ff-only", "other"]);
    let main_tip = run_git(&tmp, &["rev-parse", "HEAD"]);

    // 原提交：同一行改成相同值，并新增一个文件
    run_git(&tmp, &["checkout", "-b", "pr-orig", &base_oid]);
    fs::write(tmp.join("doc.md"), "Date: NEW\n").unwrap();
    fs::write(tmp.join("y.txt"), "y\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", &msg]);
    let pr_commits = read_git_commits(&tmp, &format!("{base_oid}..pr-orig")).unwrap();

    // 落地提交：少了已被吸收的那一处，多一个文件。复放结果树不在对象库中，
    // `git merge-tree --write-tree` 必须写入新对象。
    run_git(&tmp, &["checkout", "-b", "pr-landed", &main_tip]);
    fs::write(tmp.join("y.txt"), "y\n").unwrap();
    fs::write(tmp.join("z.txt"), "z\n").unwrap();
    run_git(&tmp, &["add", "."]);
    run_git(&tmp, &["commit", "-m", &msg]);
    let main_commits = read_git_commits(&tmp, &format!("{main_tip}..pr-landed")).unwrap();

    assert_eq!(pr_commits.len(), 1);
    assert_eq!(main_commits.len(), 1);
    assert_ne!(pr_commits[0].patch_id, main_commits[0].patch_id);

    if !git_merge_tree_replay_supported(&tmp) {
        eprintln!("skip: git merge-tree lacks --write-tree/--merge-base");
        return;
    }

    // 复放在对象库可写时不成立（树不同），先确认这个前提
    assert_eq!(
        verify_rebased_replay(&tmp, &pr_commits[0].oid, &main_commits[0].oid).verdict,
        ReplayVerdict::TreeMismatch
    );

    let original_parent = run_git(&tmp, &["rev-parse", &format!("{}^", pr_commits[0].oid)]);
    let landed_parent = run_git(&tmp, &["rev-parse", &format!("{}^", main_commits[0].oid)]);
    if !break_result_tree_object(&tmp, &pr_commits[0].oid, &original_parent, &landed_parent) {
        let _ = fs::remove_dir_all(&tmp);
        eprintln!("skip: git still completed the replay after the object store was broken");
        return;
    }

    let outcome = verify_rebased_replay(&tmp, &pr_commits[0].oid, &main_commits[0].oid);
    let ReplayVerdict::Unavailable(unavailable) = outcome.verdict else {
        panic!("运行期失败必须归为 Unavailable: {:?}", outcome.verdict);
    };
    assert!(
        matches!(
            unavailable,
            ReplayUnavailable::MergeTreeFailed { exit_code: Some(_) }
        ),
        "真实对象写入失败必须归为运行期失败: {unavailable:?}"
    );
    let diagnostic = outcome
        .diagnostic
        .clone()
        .expect("Git 原始错误文本留在本地诊断");
    assert!(!diagnostic.trim().is_empty());

    let mappings =
        map_rebased_commits_with_replay(&pr_commits, &main_commits, |original, landed| {
            verify_rebased_replay(&tmp, &original.oid, &landed.oid).verdict
        });
    assert_eq!(mappings[0].main_oid, None);
    let reason = mappings[0].unresolved_reason.as_deref().unwrap();
    assert_eq!(
        reason,
        format!(
            "patch_id_mismatch: same position/message has different diff (replay unavailable: {})",
            unavailable.reason()
        )
    );
    // 公共记录不得含本机路径或 Git 原始错误文本
    assert!(!reason.contains(&tmp.to_string_lossy().to_string()));
    assert!(!reason.contains("objects"), "{reason}");
    assert!(!reason.contains("fatal"), "{reason}");
    for line in diagnostic.lines() {
        let line = line.trim();
        if !line.is_empty() {
            assert!(
                !reason.contains(line),
                "记录不得包含 Git 原始错误行: {line}"
            );
        }
    }

    let _ = fs::remove_dir_all(&tmp);
}

/// 门槛 3C：真实 CLI 输出形态（含 UTF-8 BOM、Codex error 项与 Claude Code 会话转录）
/// 以及绝对路径零泄露的合成脱敏回归。
#[test]
fn gate3_native_cli_stream_formats_with_bom_and_redaction() {
    // 1. Codex CLI 原生 JSONL（带 UTF-8 BOM、error/agent_message 非工具项、无时间戳）
    let codex_run = encode_run_id(1_712_000_050_000, [8u8; 10]).unwrap();
    let codex_bom = concat!(
        "\u{feff}",
        r#"{"type":"thread.started","thread_id":"th_synth_1"}"#,
        "\n",
        r#"{"type":"item.completed","item":{"id":"item_0","type":"error","message":"synthetic warning"}}"#,
        "\n",
        r#"{"type":"turn.started"}"#,
        "\n",
        r#"{"type":"item.completed","item":{"id":"item_1","type":"agent_message","text":"OK"}}"#,
        "\n",
        r#"{"type":"turn.completed","usage":{"input_tokens":500,"cached_input_tokens":100,"cache_write_input_tokens":50,"output_tokens":20,"reasoning_output_tokens":12}}"#,
        "\n"
    );
    let codex_evs =
        parse_codex_jsonl(&codex_run, Some("sess_c"), "prod_c", None, "0", codex_bom).unwrap();
    assert_eq!(
        codex_evs.len(),
        1,
        "仅保留 turn.completed，跳过 error 与 agent_message"
    );
    assert_eq!(codex_evs[0].recorded_at_ms, None);
    let codex_val = serde_json::to_value(&codex_evs[0]).unwrap();
    agent_run_tracker::redaction::check_raw_public_event_json(&codex_val).unwrap();

    // 2. Claude Code 会话转录（带 UTF-8 BOM、记录含本地路径、同一 message.id 的 thinking 与
    //    tool_use 两个内容块、user tool_result）
    let cc_run = encode_run_id(1_712_000_060_000, [9u8; 10]).unwrap();
    let envelope = r#""sessionId":"sess-native-1","parentUuid":null,"version":"2.1.335","entrypoint":"cli","cwd":"C:\\Users\\alice\\secret""#;
    let usage = r#""usage":{"input_tokens":2,"cache_creation_input_tokens":80,"cache_read_input_tokens":120,"output_tokens":68,"output_tokens_details":{"thinking_tokens":64}}"#;
    let cc_transcript = [
        format!(
            "\u{feff}{}",
            r#"{"type":"api-request","sessionId":"sess-native-1","id":"req_1","timestamp":"2026-12-03T12:00:00.000Z","version":"2.1.335","params":{"model":"claude-opus-5-5","output_config":{"effort":"high"}}}"#
        ),
        format!(
            r#"{{"type":"assistant","uuid":"u1",{envelope},"timestamp":"2026-12-03T12:00:01.000Z","requestRef":"req_1","message":{{"id":"msg_shared_1","model":"claude-opus-5-5","stop_reason":"tool_use","content":[{{"type":"thinking","thinking":"secret"}}],{usage}}}}}"#
        ),
        format!(
            r#"{{"type":"assistant","uuid":"u2",{envelope},"timestamp":"2026-12-03T12:00:02.000Z","requestRef":"req_1","message":{{"id":"msg_shared_1","model":"claude-opus-5-5","stop_reason":"tool_use","content":[{{"type":"tool_use","id":"toolu_1","name":"Read","input":{{"file_path":"C:\\Users\\alice\\secret\\a.rs"}}}}],{usage}}}}}"#
        ),
        format!(
            r#"{{"type":"user","uuid":"u3",{envelope},"timestamp":"2026-12-03T12:00:02.500Z","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"toolu_1","is_error":false,"content":"secret file body"}}]}}}}"#
        ),
        format!(
            r#"{{"type":"user","uuid":"u4",{envelope},"timestamp":"2026-12-03T12:00:05.000Z","message":{{"role":"user","content":"secret prompt"}}}}"#
        ),
    ]
    .join("\n")
        + "\n";
    let cc_evs = parse_claude_code_jsonl(&cc_run, "prod_cc", None, true, &cc_transcript).unwrap();
    // 1 个请求（两个内容块同属一条消息）与 1 次工具调用。
    assert_eq!(cc_evs.len(), 2);
    for ev in &cc_evs {
        let raw = serde_json::to_string(ev).unwrap();
        assert!(!raw.contains("alice"), "本地路径绝不能泄露");
        assert!(!raw.contains("secret"), "正文/思考内容绝不能泄露");
        let raw_val = serde_json::to_value(ev).unwrap();
        agent_run_tracker::redaction::check_raw_public_event_json(&raw_val).unwrap();
    }

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        make_run_started(&cc_run, None, "anthropic/claude-code/cli"),
        support::linked(&cc_run, "gh:illusion-tech/laneflow#5"),
    ])
    .unwrap();
    db.ingest_events(&cc_evs).unwrap();
    db.ingest_events(&[make_run_ended(&cc_run, Completeness::Complete)])
        .unwrap();
    let summary = db.task_summary("gh:illusion-tech/laneflow#5").unwrap();
    assert_eq!(summary.observed_input_tokens, Some(202));
    assert_eq!(summary.observed_output_tokens, Some(68));
    assert_eq!(summary.single_model_requests, 1);
    assert_eq!(summary.tool_logical_calls, 1);
    // 转录不记录所有调用：请求数与精确合计未知。
    assert!(!summary.request_count_known);
    assert_eq!(summary.input_tokens, None);
}
