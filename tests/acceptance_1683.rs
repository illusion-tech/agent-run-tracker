//! LaneFlow #1683 终审验收集成测试（覆盖 4 项门槛全部正反例）。

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::config::config_lock_path;
use agent_run_tracker::counter::{Reading, attribute};
use agent_run_tracker::fs_atomic::{SingleWriterLock, write_bytes_atomic_short_write_fault};
use agent_run_tracker::git_sync::{GitCommitInfo, map_rebased_commits, read_git_commits};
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

fn make_run_started(
    run_id: &str,
    parent_run_id: Option<&str>,
    task_id: &str,
    harness: &str,
) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: lifecycle_key(run_id, ArtCliEvent::RunStarted),
        native_event_id: None,
        run_id: run_id.to_string(),
        recorded_at_ms: Some(1_000),
        payload: EventPayload::RunStarted {
            parent_run_id: parent_run_id.map(str::to_string),
            session_id: format!("sess_{run_id}"),
            task_id: Some(task_id.to_string()),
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
            usage_summary: None,
            raw_usage: None,
            cost_usd: None,
            cost_basis: None,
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
        r#"{{"schema_version":2,"ingest_event_id":"g1:1","native_event_id":null,"run_id":"{run_id}","recorded_at_ms":1000,"event_type":"run_ended","status":"succeeded","ended_at_ms":2000,"run_wall_time_ms":1000,"prompt":"secret user prompt","provenance":{{"source":"test","producer_instance_id":"p1","metric_mode":"delta","scope":"run_self","completeness":"complete","adapter_version":"0.2.0"}}}}"#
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
        r#"{{"schema_version":2,"ingest_event_id":"g1:2","native_event_id":null,"run_id":"{run_id}","recorded_at_ms":1000,"event_type":"run_ended","status":"succeeded","ended_at_ms":2000,"run_wall_time_ms":1000,"extra_debug_blob":"should_not_pass","provenance":{{"source":"test","producer_instance_id":"p1","metric_mode":"delta","scope":"run_self","completeness":"complete","adapter_version":"0.2.0"}}}}"#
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
            "issue#1683-g2",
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
            "issue#1683-g2",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let summary: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(summary["input_tokens"], 285);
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
    db.ingest_events(&[make_run_started(
        &run_missing,
        None,
        "task#missing-base",
        "openai/codex/cli",
    )])
    .unwrap();
    db.ingest_events(&evs_missing).unwrap();
    db.ingest_events(&[make_run_ended(&run_missing, Completeness::Complete)])
        .unwrap();
    let s_missing = db.task_summary("task#missing-base").unwrap();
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
    db2.ingest_events(&[make_run_started(
        &run_tools,
        None,
        "task#tools-ts",
        "openai/codex/cli",
    )])
    .unwrap();
    db2.ingest_events(&evs_tools).unwrap();
    db2.ingest_events(&[make_run_ended(&run_tools, Completeness::Complete)])
        .unwrap();
    let s_tools = db2.task_summary("task#tools-ts").unwrap();
    assert_eq!(s_tools.tool_logical_calls, 1);
    assert_eq!(s_tools.complete_runs, 0, "缺失时间戳的 Run 不得报 complete");
    assert!(s_tools.uncertain_coverage);
    assert_eq!(s_tools.input_tokens, Some(200));
    assert_eq!(s_tools.cache_read_input_tokens, Some(80));
    assert_eq!(s_tools.cache_write_input_tokens, Some(20));
    assert_eq!(s_tools.reasoning_output_tokens, Some(15));
    assert_eq!(s_tools.single_model_requests, 0);
    assert_eq!(s_tools.cumulative_turn_snapshots, 1);
}

/// 门槛 3B：Claude Code 三层父子孙树（树汇总 100 已含孙节点 30，绝不能得出 130）+ 共享消息 ID 去重 + 不确定覆盖标注。
#[test]
fn gate3_claude_code_three_level_tree_partial_coverage_and_shared_message_id() {
    let parent_id = encode_run_id(1_712_000_030_000, [4u8; 10]).unwrap();
    let child_id = encode_run_id(1_712_000_031_000, [5u8; 10]).unwrap();
    let grandchild_id = encode_run_id(1_712_000_032_000, [6u8; 10]).unwrap();

    // Parent 上报 run_tree = 100（已含 Child 与 Grandchild）；Child 无明细；Grandchild 上报 run_self = 30（含两条共享 message_id 的并行工具调用）
    let parent_log = r#"{"event_id":"p1","message_id":"msg_parent","model":"anthropic/claude-opus-4-6","effort":"high","started_at_ms":1000,"ended_at_ms":5000,"uncached_input_tokens":60,"cache_read_input_tokens":30,"cache_creation_input_tokens":10,"output_tokens":40,"includes_subagents":true,"is_cumulative":false}"#;
    let grandchild_log = concat!(
        r#"{"event_id":"g1","message_id":"msg_gc_shared","model":"anthropic/claude-sonnet-4-6","effort":"medium","started_at_ms":2000,"ended_at_ms":3000,"uncached_input_tokens":20,"cache_read_input_tokens":10,"cache_creation_input_tokens":0,"output_tokens":12,"includes_subagents":false,"is_cumulative":false}"#,
        "\n",
        r#"{"event_id":"g2","message_id":"msg_gc_shared","model":"anthropic/claude-sonnet-4-6","effort":"medium","started_at_ms":2000,"ended_at_ms":3000,"uncached_input_tokens":20,"cache_read_input_tokens":10,"cache_creation_input_tokens":0,"output_tokens":12,"includes_subagents":false,"is_cumulative":false}"#,
        "\n"
    );

    let parent_evs = parse_claude_code_jsonl(&parent_id, "prod_p", None, true, parent_log).unwrap();
    let grandchild_evs =
        parse_claude_code_jsonl(&grandchild_id, "prod_gc", None, true, grandchild_log).unwrap();

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        make_run_started(&parent_id, None, "task#3level", "anthropic/claude-code/cli"),
        make_run_started(
            &child_id,
            Some(&parent_id),
            "task#3level",
            "anthropic/claude-code/cli",
        ),
        make_run_started(
            &grandchild_id,
            Some(&child_id),
            "task#3level",
            "anthropic/claude-code/cli",
        ),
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

    let summary = db.task_summary("task#3level").unwrap();
    // 关键不变量：Parent 的 run_tree (100) 可能已包含 Grandchild (30)，绝不能得出 130。
    // 树记录与后代记录并存时覆盖关系不唯一：观测值取较大的下界，完整值未知。
    assert_eq!(summary.observed_input_tokens, Some(100));
    assert_eq!(summary.observed_output_tokens, Some(40));
    assert_eq!(summary.input_tokens, None);
    assert_eq!(summary.output_tokens, None);
    assert!(summary.uncertain_coverage);
    assert!(
        summary
            .coverage_warnings
            .iter()
            .any(|w| w.contains("partial_subtree_coverage")),
        "warnings={:?}",
        summary.coverage_warnings
    );

    // 单独验证 Grandchild 的共享 message_id 只计一次请求（30 而非 60）
    let mut db_gc = TelemetryDb::open_in_memory().unwrap();
    db_gc
        .ingest_events(&[make_run_started(
            &grandchild_id,
            None,
            "task#gc-only",
            "anthropic/claude-code/cli",
        )])
        .unwrap();
    db_gc.ingest_events(&grandchild_evs).unwrap();
    db_gc
        .ingest_events(&[make_run_ended(&grandchild_id, Completeness::Complete)])
        .unwrap();
    let s_gc = db_gc.task_summary("task#gc-only").unwrap();
    assert_eq!(s_gc.input_tokens, Some(30));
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

/// 门槛 3C：真实 CLI 输出形态（含 UTF-8 BOM、Codex error 项、Claude Code stream-json
/// 共享 message.id 与 result.modelUsage、以及绝对路径零泄露）的合成脱敏回归。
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

    // 2. Claude Code stream-json（带 UTF-8 BOM、system/init 含本地路径、共享 message.id 的 thinking+text+tool_use、user tool_result、result.modelUsage）
    let cc_run = encode_run_id(1_712_000_060_000, [9u8; 10]).unwrap();
    let cc_stream = concat!(
        "\u{feff}",
        r#"{"type":"system","subtype":"init","cwd":"C:\\Users\\alice\\secret","original_cwd":"C:\\Users\\alice\\secret","model":"claude-opus-5-5","written_at":"2026-12-03T12:00:00.000Z"}"#,
        "\n",
        r#"{"type":"assistant","uuid":"u1","timestamp":"2026-12-03T12:00:01.000Z","parent_tool_use_id":null,"message":{"id":"msg_shared_1","model":"claude-opus-5-5","role":"assistant","content":[{"type":"thinking","thinking":"secret"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":80,"cache_read_input_tokens":120,"output_tokens":6}}}"#,
        "\n",
        r#"{"type":"assistant","uuid":"u2","timestamp":"2026-12-03T12:00:02.000Z","parent_tool_use_id":null,"message":{"id":"msg_shared_1","model":"claude-opus-5-5","role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"Read","input":{"file_path":"C:\\Users\\alice\\secret\\a.rs"}},{"type":"text","text":"OK"}],"usage":{"input_tokens":2,"cache_creation_input_tokens":80,"cache_read_input_tokens":120,"output_tokens":6}}}"#,
        "\n",
        r#"{"type":"user","uuid":"u3","timestamp":"2026-12-03T12:00:02.500Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","is_error":false,"content":"secret file body"}]}}"#,
        "\n",
        r#"{"type":"rate_limit_event","uuid":"u4","written_at":"2026-12-03T12:00:03.000Z"}"#,
        "\n",
        r#"{"type":"result","subtype":"success","uuid":"u5","session_id":"sess-native-1","written_at":"2026-12-03T12:00:05.000Z","duration_ms":5000,"duration_api_ms":3200,"num_turns":1,"is_error":false,"total_cost_usd":0.05,"modelUsage":{"claude-opus-5-5":{"inputTokens":2,"outputTokens":68,"cacheReadInputTokens":120,"cacheCreationInputTokens":80,"thinkingTokens":64,"costUSD":0.05}},"model_usage_since_last_result":{"claude-opus-5-5":{"inputTokens":2,"outputTokens":68,"cacheReadInputTokens":120,"cacheCreationInputTokens":80,"thinkingTokens":64,"costUSD":0.05}}}"#,
        "\n"
    );
    let cc_evs = parse_claude_code_jsonl(&cc_run, "prod_cc", None, true, cc_stream).unwrap();
    // 1 条真实 tool_use/tool_result + result 的分模型增量、分模型累计、总成本累计与时间记录，
    // 以及 result 未披露 usage 时的 1 条消息事实（同一观测单元，分模型增量已包含它，不重复计数）。
    assert_eq!(cc_evs.len(), 6);
    for ev in &cc_evs {
        let raw = serde_json::to_string(ev).unwrap();
        assert!(!raw.contains("alice"), "本地路径绝不能泄露");
        assert!(!raw.contains("secret"), "正文/思考内容绝不能泄露");
        let raw_val = serde_json::to_value(ev).unwrap();
        agent_run_tracker::redaction::check_raw_public_event_json(&raw_val).unwrap();
    }

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[make_run_started(
        &cc_run,
        None,
        "task#cc-stream",
        "anthropic/claude-code/cli",
    )])
    .unwrap();
    db.ingest_events(&cc_evs).unwrap();
    db.ingest_events(&[make_run_ended(&cc_run, Completeness::Complete)])
        .unwrap();
    let summary = db.task_summary("task#cc-stream").unwrap();
    assert_eq!(summary.input_tokens, Some(202));
    assert_eq!(summary.cache_read_input_tokens, Some(120));
    assert_eq!(summary.cache_write_input_tokens, Some(80));
    assert_eq!(summary.output_tokens, Some(68));
    assert_eq!(summary.reasoning_output_tokens, Some(64));
    assert_eq!(summary.tool_logical_calls, 1);
    assert_eq!(summary.single_model_requests, 0);
    // 分模型增量、分模型累计与消息事实
    assert_eq!(summary.run_level_usage_summaries, 3);
    assert!(!summary.request_count_known);
    assert!(!summary.request_latency_known);
    assert_eq!(summary.run_api_duration_ms, Some(3200));
    assert!((summary.estimated_cost_usd.unwrap() - 0.05).abs() < 1e-9);
    assert!(
        summary
            .coverage_warnings
            .iter()
            .any(|w| w.contains("观测到 0 条逐请求记录，实际请求数与单次延迟未知"))
    );
    assert_eq!(summary.complete_runs, 1);
}

/// 门槛 3D：多请求、同一模型的 Claude Code Run 仅含运行级 `result.modelUsage` 汇总时：
/// - 保留完整 token 与估算成本汇总；
/// - 绝不把运行级汇总计作 `single_model_requests = 1` 或把 `duration_api_ms` 填入 `request_latency_ms`；
/// - 报告「观测到 0 条逐请求记录，实际请求数与单次延迟未知」，并将运行级 API 耗时单列为 `run_api_duration_ms`。
#[test]
fn gate3_claude_code_multi_request_same_model_run_summary_not_single_request() {
    let cc_run = encode_run_id(1_712_000_070_000, [10u8; 10]).unwrap();
    // 模拟一次包含 3 轮工具循环（3 个不同 message.id，均使用同一模型 claude-opus-5-5）的 Claude Code Run，
    // 最终由 result.modelUsage 汇总全部 token、估算成本与运行级 duration_api_ms。
    let multi_turn_stream = concat!(
        r#"{"type":"system","subtype":"init","model":"claude-opus-5-5","written_at":"2026-12-03T12:10:00.000Z"}"#,
        "\n",
        r#"{"type":"assistant","uuid":"m1","timestamp":"2026-12-03T12:10:01.000Z","parent_tool_use_id":null,"message":{"id":"msg_turn_1","model":"claude-opus-5-5","role":"assistant","content":[{"type":"tool_use","id":"tu_1","name":"Read","input":{"file_path":"a.rs"}}],"usage":{"input_tokens":10,"cache_creation_input_tokens":100,"cache_read_input_tokens":500,"output_tokens":30}}}"#,
        "\n",
        r#"{"type":"user","uuid":"u1","timestamp":"2026-12-03T12:10:01.400Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu_1","is_error":false,"content":"ok"}]}}"#,
        "\n",
        r#"{"type":"assistant","uuid":"m2","timestamp":"2026-12-03T12:10:03.000Z","parent_tool_use_id":null,"message":{"id":"msg_turn_2","model":"claude-opus-5-5","role":"assistant","content":[{"type":"tool_use","id":"tu_2","name":"Grep","input":{"pattern":"foo"}}],"usage":{"input_tokens":15,"cache_creation_input_tokens":50,"cache_read_input_tokens":800,"output_tokens":45}}}"#,
        "\n",
        r#"{"type":"user","uuid":"u2","timestamp":"2026-12-03T12:10:03.500Z","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"tu_2","is_error":false,"content":"matched"}]}}"#,
        "\n",
        r#"{"type":"assistant","uuid":"m3","timestamp":"2026-12-03T12:10:06.000Z","parent_tool_use_id":null,"message":{"id":"msg_turn_3","model":"claude-opus-5-5","role":"assistant","content":[{"type":"text","text":"Done"}],"usage":{"input_tokens":20,"cache_creation_input_tokens":0,"cache_read_input_tokens":1200,"output_tokens":60}}}"#,
        "\n",
        r#"{"type":"result","subtype":"success","uuid":"res_multi_1","session_id":"sess-multi-1","written_at":"2026-12-03T12:10:08.000Z","duration_ms":8000,"duration_api_ms":6782,"num_turns":3,"is_error":false,"total_cost_usd":0.1845,"modelUsage":{"claude-opus-5-5":{"inputTokens":45,"outputTokens":135,"cacheReadInputTokens":2500,"cacheCreationInputTokens":150,"thinkingTokens":90,"costUSD":0.1845}},"model_usage_since_last_result":{"claude-opus-5-5":{"inputTokens":45,"outputTokens":135,"cacheReadInputTokens":2500,"cacheCreationInputTokens":150,"thinkingTokens":90,"costUSD":0.1845}}}"#,
        "\n"
    );

    let evs =
        parse_claude_code_jsonl(&cc_run, "prod_multi", None, true, multi_turn_stream).unwrap();
    // 2 条真实工具调用 + 运行级汇总的分模型增量、分模型累计、总成本累计与时间记录，
    // 以及 3 条消息事实（同一观测单元）
    assert_eq!(evs.len(), 9);

    // 运行级汇总的记录绝不填入 request_latency_ms；成本由分模型记录陈述，
    // run_api_duration_ms = 6782 由时间记录陈述。
    let unit_record = |part: &str| {
        evs.iter()
            .find(|ev| ev.ingest_event_id.contains(&format!(":{part}:")))
            .unwrap_or_else(|| panic!("应产出摘要{part}记录"))
    };
    for ev in &evs {
        if let EventPayload::RequestCompleted {
            request_latency_ms, ..
        } = &ev.payload
        {
            assert_eq!(
                *request_latency_ms, None,
                "运行级汇总绝不得填入单次请求延迟"
            );
        }
    }
    if let EventPayload::RequestCompleted { cost_usd, .. } = &unit_record("model").payload {
        assert!((cost_usd.unwrap() - 0.1845).abs() < 1e-9);
    }
    if let EventPayload::RequestCompleted {
        run_api_duration_ms,
        ..
    } = &unit_record("time").payload
    {
        assert_eq!(*run_api_duration_ms, Some(6782));
    }
    for ev in &evs {
        let raw_val = serde_json::to_value(ev).unwrap();
        agent_run_tracker::redaction::check_raw_public_event_json(&raw_val).unwrap();
    }

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[make_run_started(
        &cc_run,
        None,
        "task#cc-multi-req",
        "anthropic/claude-code/cli",
    )])
    .unwrap();
    db.ingest_events(&evs).unwrap();
    db.ingest_events(&[make_run_ended(&cc_run, Completeness::Complete)])
        .unwrap();

    let s = db.task_summary("task#cc-multi-req").unwrap();
    // 保留完整 token 与估算成本汇总：45 + 2500 + 150 = 2695
    assert_eq!(s.input_tokens, Some(2695));
    assert_eq!(s.cache_read_input_tokens, Some(2500));
    assert_eq!(s.cache_write_input_tokens, Some(150));
    assert_eq!(s.output_tokens, Some(135));
    assert_eq!(s.reasoning_output_tokens, Some(90));
    assert_eq!(s.total_tokens, Some(2830));
    assert!((s.estimated_cost_usd.unwrap() - 0.1845).abs() < 1e-9);
    // 多请求同模型汇总绝不被算成 single_model_requests = 1
    assert_eq!(s.single_model_requests, 0);
    // 分模型增量、分模型累计与 3 条消息事实都是汇总的事实，不是请求
    assert_eq!(s.run_level_usage_summaries, 5);
    assert!(!s.request_count_known);
    assert!(!s.request_latency_known);
    assert_eq!(s.run_api_duration_ms, Some(6782));
    assert_eq!(s.tool_logical_calls, 2);
    assert!(
        s.coverage_warnings
            .iter()
            .any(|w| w.contains("观测到 0 条逐请求记录，实际请求数与单次延迟未知"))
    );
}
