//! 对应 LaneFlow #1683 全部可信度与去重不变量的端到端集成测试。

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_run_tracker::adapters::antigravity::{
    AntigravityFilter, parse_antigravity_jsonl, parse_antigravity_jsonl_with_filter,
};
use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::adapters::mcode;

mod support;
use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::counter::{Reading, attribute};
use agent_run_tracker::dedup::tool_time_stats;
use agent_run_tracker::git_sync::{
    ReplayUnavailable, ReplayVerdict, git_merge_tree_replay_supported, map_rebased_commits,
    map_rebased_commits_with_replay, read_git_commits, verify_rebased_replay,
};
use agent_run_tracker::identity::ANTIGRAVITY;
use agent_run_tracker::identity::{ArtCliEvent, RecordKey, TranscriptRecord};
use agent_run_tracker::model;
use agent_run_tracker::redaction::check_public_redaction;
use agent_run_tracker::run_id::encode_run_id;
use agent_run_tracker::schema::{
    CommitLinkRole, Completeness, CostBasis, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope,
    EventPayload, MetricMode, MetricScope, NormalizedUsage, PrSyncRecord, Provenance, RunRole,
    RunStatus, SCHEMA_VERSION, ToolStatus,
};
use agent_run_tracker::store::TelemetryDb;
use agent_run_tracker::validate::validate_data_repo;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

fn temp_dir(label: &str) -> PathBuf {
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "agent-run-tracker-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn sample_provenance(source: &str, mode: MetricMode, scope: MetricScope) -> Provenance {
    Provenance {
        source: source.to_string(),
        producer_instance_id: "inst-1".to_string(),
        source_anchor: None,
        metric_mode: mode,
        scope,
        completeness: Completeness::Complete,
        gap_reason: None,
        adapter_version: "test-0.1".to_string(),
    }
}

fn run_started(run_id: &str, parent_run_id: Option<&str>, role: RunRole) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: RecordKey::ArtCli {
            run: run_id.to_owned(),
            event: ArtCliEvent::RunStarted,
        }
        .encode(),
        native_event_id: None,
        run_id: run_id.to_string(),
        recorded_at_ms: Some(1_000),
        payload: EventPayload::RunStarted {
            parent_run_id: parent_run_id.map(str::to_string),
            role,
            harness_id: "openai/codex/cli".to_string(),
            harness_version: "0.1.0".to_string(),
            base_oid: Some("0000000000000000000000000000000000000001".to_string()),
            service_tier: None,
            started_at_ms: 1_000,
            provenance: Provenance {
                producer_instance_id: run_id.to_owned(),
                ..sample_provenance("art_cli", MetricMode::Delta, MetricScope::RunSelf)
            },
        },
    }
}

fn task_linked(run_id: &str, task_id: &str) -> EventEnvelope {
    support::linked(run_id, task_id)
}

/// 验收 1：同一会话交错出现多模型/多维度累计快照时，按完整 `counter_stream_key` 分别求差，
/// 绝不交叉相减或误判重置。
#[test]
fn cumulative_counter_stream_diff_separates_interleaved_models() {
    let usage = |input| NormalizedUsage {
        input_tokens: Some(input),
        ..Default::default()
    };
    // 交错到达：A=100, B=10, A=120, B=15 -> 净增量应为 A: +20, B: +5, 总增量 25
    let (a0, b0, a1, b1) = (usage(100), usage(10), usage(120), usage(15));
    let stream = |readings: [(&'static str, i64, &NormalizedUsage); 2]| -> Vec<Option<u64>> {
        let readings: Vec<Reading<'_>> = readings
            .iter()
            .map(|(id, at, usage)| Reading {
                id,
                run_id: "run",
                order_ms: Some(*at),
                fresh: false,
                usage,
            })
            .collect();
        attribute(&readings, false)
            .into_iter()
            .map(|share| share.exact().input_tokens)
            .collect()
    };
    // Each stream is attributed on its own; readings of another model never
    // serve as its baseline.
    let model_a = stream([("a0", 1, &a0), ("a1", 3, &a1)]);
    let model_b = stream([("b0", 2, &b0), ("b1", 4, &b1)]);
    assert_eq!(model_a, [None, Some(20)]);
    assert_eq!(model_b, [None, Some(5)]);
    assert_eq!(model_a[1].unwrap() + model_b[1].unwrap(), 25);
}

/// 验收 2：Codex JSONL 无原生事件 ID、`item_0` 跨 started/completed 复用且重启进程重新编号，
/// 重复导入保持幂等且不丢失终态。
#[test]
fn codex_jsonl_reimport_and_item_lifecycle_are_idempotent() {
    let run_id = encode_run_id(1_700_000_000_100, [1; 10]).unwrap();
    let task_id = "gh:illusion-tech/laneflow#1683";

    let codex_log = "\
{\"type\":\"turn.started\",\"timestamp_ms\":1000}\n\
{\"type\":\"item.started\",\"timestamp_ms\":1100,\"item\":{\"id\":\"item_0\",\"tool_name\":\"shell\",\"tool_category\":\"shell_exec\"}}\n\
{\"type\":\"item.completed\",\"timestamp_ms\":2100,\"item\":{\"id\":\"item_0\",\"tool_name\":\"shell\",\"tool_category\":\"shell_exec\",\"status\":\"succeeded\"}}\n\
{\"type\":\"turn.completed\",\"timestamp_ms\":3000,\"model\":\"openai/gpt-6-astra\",\"effort\":\"high\",\"usage\":{\"input_tokens\":5000,\"cached_input_tokens\":1500,\"output_tokens\":900,\"reasoning_output_tokens\":200}}\n\
{\"type\":\"turn.started\",\"timestamp_ms\":4000}\n\
{\"type\":\"turn.completed\",\"timestamp_ms\":5500,\"model\":\"openai/gpt-6-astra\",\"effort\":\"high\",\"usage\":{\"input_tokens\":8000,\"cached_input_tokens\":3000,\"output_tokens\":1400,\"reasoning_output_tokens\":350}}\n";

    let events = parse_codex_jsonl(
        &run_id,
        Some("sess-codex"),
        "proc-a",
        Some("proc-a"),
        "t0",
        codex_log,
    )
    .unwrap();
    assert_eq!(events.len(), 3, "1 tool_call + 2 turn.completed");

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        run_started(&run_id, None, RunRole::Implementation),
        task_linked(&run_id, task_id),
    ])
    .unwrap();
    assert_eq!(db.ingest_events(&events).unwrap(), 3);
    // 重复导入同一日志必须完全幂等（新增 0 条）
    assert_eq!(db.ingest_events(&events).unwrap(), 0);

    let summary = db.task_summary(task_id).unwrap();
    // 首读 5000/900 缺启动证明，仅第二次读数多出的 3000/500 计入下界。
    assert_eq!(summary.observed_input_tokens, Some(3000));
    assert_eq!(summary.observed_output_tokens, Some(500));
    assert_eq!(summary.total_tokens, None);
    let rows = db.run_details(task_id, None).unwrap();
    let observed = rows[0].direct.tokens.observed.as_ref().unwrap();
    assert_eq!(observed.cache_read_input_tokens, Some(1500));
    assert_eq!(observed.reasoning_output_tokens, Some(150));
    assert_eq!(observed.total_tokens, Some(3500));
    // item_0 的 completed 没有被当作 started 重复丢弃
    assert_eq!(summary.tool_logical_calls, 1);
    assert_eq!(summary.tool_cumulative_time_ms, 1000);
    assert_eq!(summary.tool_active_time_ms, 1000);
}

/// 验收 3：Claude Code 会话转录补齐 input_tokens 包含关系、同一消息的多个内容块只计一次、
/// 父级子代理（run_tree）与子 Run 的不同消息分别计量。
#[test]
fn claude_code_normalizes_input_dedups_message_blocks_and_parent_child_scopes() {
    let parent_run = encode_run_id(1_700_000_000_200, [2; 10]).unwrap();
    let child_run = encode_run_id(1_700_000_000_250, [3; 10]).unwrap();
    let task_id = "gh:illusion-tech/laneflow#1684";
    let categories = |uncached: u64, read: u64, write: u64, output: u64| {
        serde_json::json!({
            "input_tokens": uncached, "cache_read_input_tokens": read,
            "cache_creation_input_tokens": write, "output_tokens": output,
        })
    };

    // 父 Run：顶层消息 msg_parallel 写成两个内容块（并行工具），另有一条子代理消息。
    let top = support::Message {
        usage: Some(categories(1000, 4000, 500, 600)),
        ..support::message("msg_parallel", 0, 0, 0)
    }
    .lines();
    let mut lines: Vec<String> = top.lines().map(str::to_owned).collect();
    let second_block = lines[1].replace("msg_parallel-a", "msg_parallel-b");
    lines.insert(2, second_block);
    let top: String = lines
        .iter()
        .map(|l| {
            format!(
                "{l}
"
            )
        })
        .collect();
    let sub = support::Message {
        sidechain: true,
        usage: Some(categories(1000, 1000, 0, 400)),
        ..support::message("msg_sub", 10, 0, 0)
    }
    .lines();
    let parent_events =
        parse_claude_code_jsonl(&parent_run, "cc-1", None, true, &format!("{top}{sub}")).unwrap();

    // 子 Run：自身消息（input = 1000 + 1000 + 0 = 2000, output = 400）
    let child = support::Message {
        session: "sess-child",
        usage: Some(categories(1000, 1000, 0, 400)),
        ..support::message("msg_child", 20, 0, 0)
    }
    .lines();
    let child_events = parse_claude_code_jsonl(&child_run, "cc-1", None, true, &child).unwrap();

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        run_started(&parent_run, None, RunRole::Implementation),
        task_linked(&parent_run, task_id),
        run_started(&child_run, Some(&parent_run), RunRole::Research),
        task_linked(&child_run, task_id),
    ])
    .unwrap();
    db.ingest_events(&parent_events).unwrap();
    db.ingest_events(&child_events).unwrap();

    let summary = db.task_summary(task_id).unwrap();
    // 父 run_self（msg_parallel 的两个内容块只计一次）：input = 1000+4000+500 = 5500, output = 600
    // msg_sub 与 msg_child 各报告 2000/400，两条独立消息均计入下界。
    assert_eq!(summary.single_model_requests, 3);
    assert_eq!(summary.observed_input_tokens, Some(9500));
    assert_eq!(summary.observed_output_tokens, Some(1400));
    assert_eq!(summary.input_tokens, None);
    assert_eq!(summary.total_tokens, None);
}

/// 验收 4：并发工具的累计耗时与活动时间（区间并集）计算正确。
#[test]
fn concurrent_tool_intervals_compute_cumulative_and_active_union() {
    // 两个完全并行 10s 工具 + 一个 5s 串行工具：累计 25s，活动并集 15s
    let (cum, act) = tool_time_stats(&[(1000, 11_000), (1000, 11_000), (15_000, 20_000)]);
    assert_eq!(cum, 25_000);
    assert_eq!(act, 15_000);
}

/// 验收 5 & 6：失败/取消/无 commit Run 完整保留；未知字段保留 `None`（不填 0）且覆盖率显式可查。
#[test]
fn failed_and_no_commit_runs_preserve_null_usage_and_coverage() {
    let run_fail = encode_run_id(1_700_000_000_300, [4; 10]).unwrap();
    let run_review = encode_run_id(1_700_000_000_350, [5; 10]).unwrap();
    let task_id = "gh:illusion-tech/laneflow#1685";

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        run_started(&run_fail, None, RunRole::Implementation),
        task_linked(&run_fail, task_id),
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: RecordKey::ArtCli {
                run: run_fail.clone(),
                event: ArtCliEvent::RunEnded,
            }
            .encode(),
            native_event_id: None,
            run_id: run_fail.clone(),
            recorded_at_ms: Some(5000),
            payload: EventPayload::RunEnded {
                status: RunStatus::Failed,
                ended_at_ms: 5000,
                run_wall_time_ms: 4000,
                known_wait_time_ms: None,
                tool_gaps: Vec::new(),
                removed: Default::default(),
                provenance: Provenance {
                    source: "art_cli".to_string(),
                    producer_instance_id: "w1".to_string(),
                    source_anchor: None,
                    metric_mode: MetricMode::Delta,
                    scope: MetricScope::RunSelf,
                    completeness: Completeness::Unknown,
                    gap_reason: Some("web_usage_api_unavailable".to_string()),
                    adapter_version: "0.1".to_string(),
                },
            },
        },
        run_started(&run_review, None, RunRole::Review),
        task_linked(&run_review, task_id),
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: RecordKey::ArtCli {
                run: run_review.clone(),
                event: ArtCliEvent::RunEnded,
            }
            .encode(),
            native_event_id: None,
            run_id: run_review.clone(),
            recorded_at_ms: Some(9000),
            payload: EventPayload::RunEnded {
                status: RunStatus::Succeeded,
                ended_at_ms: 9000,
                run_wall_time_ms: 3000,
                known_wait_time_ms: None,
                tool_gaps: Vec::new(),
                removed: Default::default(),
                provenance: sample_provenance("art_cli", MetricMode::Delta, MetricScope::RunSelf),
            },
        },
    ])
    .unwrap();

    let summary = db.task_summary(task_id).unwrap();
    assert_eq!(summary.total_runs, 2);
    assert_eq!(summary.complete_runs, 1);
    assert_eq!(summary.failed_or_cancelled_runs, 1);
    assert_eq!(summary.no_commit_runs, 2);
    // 未知字段必须为 None，严禁被填成 Some(0)
    assert_eq!(summary.input_tokens, None);
    assert_eq!(summary.output_tokens, None);
    assert_eq!(summary.reasoning_output_tokens, None);
    assert_eq!(summary.total_tokens, None);
}

/// 验收 7：真实隔离 Git 仓库模拟 Merge Queue Rebase——同一 Run 产出 2 个 commit，
/// 其中第 2 个 commit 还关联另一个 contributing Run；Rebase 后 3 条 CommitLink 全部准确回填；
/// 若发生 squash（提交数不等），失败关闭保留 `main_oid = None`。
#[test]
fn isolated_git_repo_rebase_backfills_multi_commit_run_and_contributing_run() {
    let repo = temp_dir("git-rebase");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };

    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);

    fs::write(repo.join("base.txt"), "base\n").unwrap();
    git(&["add", "base.txt"]);
    git(&["commit", "-m", "chore: init"]);

    // 切特性分支，同一主 Run R 产出 2 个 commit（A 和 B）
    git(&["checkout", "-b", "feat/pr-demo"]);
    let run_primary = encode_run_id(1_700_000_000_400, [6; 10]).unwrap();
    let run_contrib = encode_run_id(1_700_000_000_410, [7; 10]).unwrap();

    fs::write(repo.join("a.txt"), "a\n").unwrap();
    git(&["add", "a.txt"]);
    let msg_a = format!("feat: first commit\n\nAgent-Run: {run_primary}\nRefs: #1683\n");
    git(&["commit", "-m", &msg_a]);
    let oid_a = git(&["rev-parse", "HEAD"]);

    fs::write(repo.join("b.txt"), "b\n").unwrap();
    git(&["add", "b.txt"]);
    let msg_b = format!("feat: second commit\n\nAgent-Run: {run_primary}\nRefs: #1683\n");
    git(&["commit", "-m", &msg_b]);
    let oid_b = git(&["rev-parse", "HEAD"]);

    let pr_commits = read_git_commits(&repo, "main..feat/pr-demo").unwrap();
    assert_eq!(pr_commits.len(), 2);

    // 主干前进一个提交，然后把 PR 分支 Rebase 到最新 main（模拟 Merge Queue 最终 Rebase）
    git(&["checkout", "main"]);
    fs::write(repo.join("main_adv.txt"), "advance\n").unwrap();
    git(&["add", "main_adv.txt"]);
    git(&["commit", "-m", "chore: advance main"]);
    let main_before = git(&["rev-parse", "HEAD"]);

    git(&["checkout", "feat/pr-demo"]);
    git(&["rebase", "main"]);
    git(&["checkout", "main"]);
    git(&["merge", "--ff-only", "feat/pr-demo"]);

    let main_commits = read_git_commits(&repo, &format!("{main_before}..main")).unwrap();
    assert_eq!(main_commits.len(), 2);
    assert_ne!(main_commits[0].oid, oid_a);
    assert_ne!(main_commits[1].oid, oid_b);

    let mappings = map_rebased_commits(&pr_commits, &main_commits);
    assert_eq!(mappings.len(), 2);
    assert_eq!(mappings[0].original_oid, oid_a);
    assert_eq!(
        mappings[0].main_oid.as_deref(),
        Some(main_commits[0].oid.as_str())
    );
    assert_eq!(mappings[1].original_oid, oid_b);
    assert_eq!(
        mappings[1].main_oid.as_deref(),
        Some(main_commits[1].oid.as_str())
    );

    // 写入 SQLite 并应用 PR 同步：3 条 CommitLink（含 contributing Run）全部准确回填
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: RecordKey::ArtCli {
                run: run_primary.clone(),
                event: ArtCliEvent::CommitLinked {
                    original_oid: oid_a.clone(),
                },
            }
            .encode(),
            native_event_id: None,
            run_id: run_primary.clone(),
            recorded_at_ms: Some(100),
            payload: EventPayload::CommitLinked {
                original_oid: oid_a.clone(),
                main_oid: None,
                pr_number: Some(99),
                link_role: CommitLinkRole::PrimaryAuthor,
                unresolved_reason: None,
            },
        },
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: RecordKey::ArtCli {
                run: run_primary.clone(),
                event: ArtCliEvent::CommitLinked {
                    original_oid: oid_b.clone(),
                },
            }
            .encode(),
            native_event_id: None,
            run_id: run_primary.clone(),
            recorded_at_ms: Some(200),
            payload: EventPayload::CommitLinked {
                original_oid: oid_b.clone(),
                main_oid: None,
                pr_number: Some(99),
                link_role: CommitLinkRole::PrimaryAuthor,
                unresolved_reason: None,
            },
        },
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: RecordKey::ArtCli {
                run: run_contrib.clone(),
                event: ArtCliEvent::CommitLinked {
                    original_oid: oid_b.clone(),
                },
            }
            .encode(),
            native_event_id: None,
            run_id: run_contrib.clone(),
            recorded_at_ms: Some(250),
            payload: EventPayload::CommitLinked {
                original_oid: oid_b.clone(),
                main_oid: None,
                pr_number: Some(99),
                link_role: CommitLinkRole::Contributing,
                unresolved_reason: None,
            },
        },
    ])
    .unwrap();

    let mut record = PrSyncRecord {
        schema_version: SCHEMA_VERSION,
        repo: "laneflow".to_string(),
        pr_number: 99,
        task_id: Some("gh:illusion-tech/laneflow#1683".to_string()),
        merged: true,
        review_rework_rounds: None,
        first_review_passed: Some(true),
        commit_mappings: mappings,
        commit_rewrites: Vec::new(),
    };
    db.apply_pr_sync(&record).unwrap();
    let rework = db.global_summary().unwrap().pr_rework;
    assert_eq!(rework.unknown_prs, 1);
    assert_eq!(rework.observed_rounds, None);
    record.review_rework_rounds = Some(0);
    db.apply_pr_sync(&record).unwrap();
    let rework = db.global_summary().unwrap().pr_rework;
    assert_eq!(rework.zero_round_prs, 1);
    assert_eq!(rework.unknown_prs, 0);
    assert_eq!(rework.observed_rounds, Some(0));

    assert_eq!(
        db.commit_link_main_oid(&run_primary, &oid_a)
            .unwrap()
            .0
            .as_deref(),
        Some(main_commits[0].oid.as_str())
    );
    assert_eq!(
        db.commit_link_main_oid(&run_primary, &oid_b)
            .unwrap()
            .0
            .as_deref(),
        Some(main_commits[1].oid.as_str())
    );
    assert_eq!(
        db.commit_link_main_oid(&run_contrib, &oid_b)
            .unwrap()
            .0
            .as_deref(),
        Some(main_commits[1].oid.as_str())
    );

    // 额外验证：squash（2 -> 1）时失败关闭，不任意填入 SHA
    let squashed = map_rebased_commits(&pr_commits, &main_commits[..1]);
    assert!(
        squashed
            .iter()
            .all(|m| m.main_oid.is_none() && m.unresolved_reason.is_some())
    );

    let _ = fs::remove_dir_all(&repo);
}

/// 验收 8：脱敏校验拦截违规字段，合规 JSONL 通过 validate 且本地 SQLite 可完全幂等重建。
#[test]
fn redaction_blocks_sensitive_payloads_and_sqlite_rebuilds_idempotently() {
    let run_id = encode_run_id(1_700_000_000_500, [8; 10]).unwrap();
    let task_id = "gh:illusion-tech/laneflow#1686";

    // 违规：私人实付账单 + 绝对路径 + prompt 键
    let bad_event = EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: "bad-1".to_string(),
        native_event_id: None,
        run_id: run_id.clone(),
        recorded_at_ms: Some(1000),
        payload: EventPayload::RequestCompleted {
            observed_usage: None,
            request_id: "r1".to_string(),
            native_message_id: None,
            raw_model_id: "openai/gpt-6-astra".to_string(),
            effort: EffortTriple::default(),
            status: RunStatus::Succeeded,
            started_at_ms: Some(1000),
            ended_at_ms: Some(2000),
            request_latency_ms: Some(1000),
            run_duration_ms: None,
            run_api_duration_ms: None,
            usage: NormalizedUsage {
                input_tokens: Some(100),
                output_tokens: Some(20),
                ..Default::default()
            },
            raw_usage: Some(Box::new(
                serde_json::json!({"prompt": "secret", "cwd": "C:\\Users\\alice\\repo"}),
            )),
            cost_usd: Some(0.05),
            cost_basis: Some(CostBasis::BilledActual),
            counter_stream: None,
            provenance: sample_provenance("test", MetricMode::Delta, MetricScope::Request),
        },
    };
    let violations = check_public_redaction(&bad_event).unwrap_err();
    assert!(violations.len() >= 3, "{violations:?}");

    // 合规写入数据仓目录，跑 validate，然后重建两遍 SQLite 断言结果一致
    let data_root = temp_dir("data-repo");
    let tool_key = RecordKey::ClaudeTranscript(TranscriptRecord::Tool("toolu_1".into()));
    append_event_to_run_file(
        &data_root,
        "laneflow",
        "2026-12",
        &run_started(&run_id, None, RunRole::Implementation),
    )
    .unwrap();
    append_event_to_run_file(
        &data_root,
        "laneflow",
        "2026-12",
        &task_linked(&run_id, task_id),
    )
    .unwrap();
    append_event_to_run_file(
        &data_root,
        "laneflow",
        "2026-12",
        &EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: tool_key.encode(),
            native_event_id: Some("toolu_1".to_string()),
            run_id: run_id.clone(),
            recorded_at_ms: Some(3000),
            payload: EventPayload::ToolCallCompleted {
                tool_call_id: tool_key.entity(&run_id),
                native_item_id: None,
                request_id: None,
                parent_tool_call_id: None,
                tool_name: "cargo_test".to_string(),
                tool_category: "shell_exec".to_string(),
                status: ToolStatus::Succeeded,
                attempt_count: 2,
                started_at_ms: Some(1500),
                ended_at_ms: Some(3000),
                provenance: sample_provenance(
                    "claude_code_transcript",
                    MetricMode::Delta,
                    MetricScope::RunSelf,
                ),
            },
        },
    )
    .unwrap();

    let report = validate_data_repo(&data_root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.files_checked, 1);
    assert_eq!(report.events_checked, 3);

    let repo_dir = data_root.join("data/v1/repos/laneflow");
    let db_path = data_root.join("telemetry.db");

    let mut db1 = TelemetryDb::open(&db_path).unwrap();
    db1.load_repo_dir(&repo_dir).unwrap();
    let s1 = db1.task_summary(task_id).unwrap();
    drop(db1);

    fs::remove_file(&db_path).unwrap();
    let mut db2 = TelemetryDb::open(&db_path).unwrap();
    db2.load_repo_dir(&repo_dir).unwrap();
    let s2 = db2.task_summary(task_id).unwrap();
    assert_eq!(s1, s2);
    assert_eq!(s2.tool_total_attempts, 2);
    assert_eq!(s2.tool_cumulative_time_ms, 1500);

    let _ = fs::remove_dir_all(&data_root);
}

/// 验收 8：Antigravity 转录适配器归一化未缓存输入、规范化模型与三层 effort、
/// 估算秒级请求延迟、保留 `ui_status` 工具、统计并发工具并集耗时并严格脱敏。
#[test]
fn antigravity_transcript_normalizes_usage_model_effort_latency_and_parallel_tools() {
    // The record keeps the model name as Antigravity wrote it; the report
    // names the canonical model, without the effort suffix.
    for (raw, id, effort) in [
        (
            "gemini-4-neon-medium",
            "google/gemini-4-neon",
            Some("medium"),
        ),
        (
            "google/gemini-4-neon-high",
            "google/gemini-4-neon",
            Some("high"),
        ),
        (
            "claude-sonnet-4-5-xhigh",
            "anthropic/claude-sonnet-4-5",
            Some("xhigh"),
        ),
    ] {
        assert_eq!(model::canonical(ANTIGRAVITY, raw).id, id);
        assert_eq!(model::canonical(ANTIGRAVITY, raw).effort, effort);
    }

    let transcript = concat!(
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-04T02:39:30Z","content":"<USER_REQUEST>secret sk-123456 C:\\Users\\dev\\proj</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Gemini 4 Neon (Medium).\n</USER_SETTINGS_CHANGE>"}"#,
        "\n",
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":22848,"cache_read_tokens":0,"output_tokens":615,"thinking":"private thought C:\\Users\\dev","tool_calls":[{"name":"update_focus","args":{"focus":"Inspecting"}},{"name":"run_command","args":{"CommandLine":"gh issue view 2"}},{"name":"read_file","args":{"Path":"C:\\Users\\dev\\file.rs"}}]}"#,
        "\n",
        r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:39:43Z","content":"Created At: 2026-12-04T11:39:43+09:00\nCompleted At: 2026-12-04T11:39:43+09:00\nOK"}"#,
        "\n",
        r#"{"step_index":3,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:39:43Z","content":"Created At: 2026-12-04T11:39:43+09:00\nCompleted At: 2026-12-04T11:39:55+09:00\nCommand exited with code 1.\nAccess denied"}"#,
        "\n",
        r#"{"step_index":4,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:39:43Z","content":"Created At: 2026-12-04T11:39:43+09:00\nCompleted At: 2026-12-04T11:40:05+09:00\nShowing lines 1-2 of 2\nCommand exited with code 1."}"#,
        "\n",
        r#"{"step_index":5,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:40:05Z","model":"gemini-4-neon-medium","input_tokens":2876,"cache_read_tokens":22849,"output_tokens":419,"thinking":"final answer"}"#,
        "\n",
    );

    let run_id = encode_run_id(1_764_815_970_000, [0x42; 10]).unwrap();
    let events =
        parse_antigravity_jsonl(&run_id, "prod_ag_1", Some("prod_ag_1"), transcript).unwrap();
    // 2 requests + 3 tools = 5 events
    assert_eq!(events.len(), 5);

    // 全部事件必须通过公开数据仓脱敏红线
    for ev in &events {
        assert!(
            check_public_redaction(ev).is_ok(),
            "event failed redaction: {ev:?}"
        );
    }

    // 第 1 轮请求：带工具调用，秒级近似延迟 = 13_000ms，Complete
    match &events[0].payload {
        EventPayload::RequestCompleted {
            raw_model_id,
            effort,
            request_latency_ms,
            usage,
            provenance,
            ..
        } => {
            assert_eq!(raw_model_id, "gemini-4-neon-medium");
            assert_eq!(effort.configured_effort.as_deref(), Some("medium"));
            // The effort in the model name is derived at report time.
            assert_eq!(effort.requested_effort, None);
            assert_eq!(effort.reported_effort, None);
            assert_eq!(*request_latency_ms, Some(13_000));
            assert_eq!(usage.input_tokens, Some(22_848));
            assert_eq!(usage.cache_read_input_tokens, Some(0));
            assert_eq!(usage.cache_write_input_tokens, None);
            assert_eq!(usage.output_tokens, Some(615));
            assert_eq!(usage.reasoning_output_tokens, None);
            assert_eq!(provenance.metric_mode, MetricMode::Delta);
            assert_eq!(provenance.scope, MetricScope::RunSelf);
            assert_eq!(provenance.completeness, Completeness::Complete);
        }
        other => panic!("expected RequestCompleted, got {other:?}"),
    }

    // 3 条并行工具：update_focus (ui_status, 0ms), run_command (shell_exec, Failed, 12s), read_file (file_read, Succeeded, 22s)
    match &events[1].payload {
        EventPayload::ToolCallCompleted {
            tool_name,
            tool_category,
            status,
            attempt_count,
            ..
        } => {
            assert_eq!(tool_name, "update_focus");
            assert_eq!(tool_category, "ui_status");
            assert_eq!(*status, ToolStatus::Succeeded);
            assert_eq!(*attempt_count, 1);
        }
        other => panic!("expected ToolCallCompleted, got {other:?}"),
    }
    match &events[2].payload {
        EventPayload::ToolCallCompleted {
            tool_name,
            tool_category,
            status,
            ..
        } => {
            assert_eq!(tool_name, "run_command");
            assert_eq!(tool_category, "shell_exec");
            assert_eq!(*status, ToolStatus::Failed);
        }
        other => panic!("expected ToolCallCompleted, got {other:?}"),
    }
    match &events[3].payload {
        EventPayload::ToolCallCompleted {
            tool_name,
            tool_category,
            status,
            ..
        } => {
            assert_eq!(tool_name, "read_file");
            assert_eq!(tool_category, "file_read");
            // read_file 正文包含 "Command exited with code 1." 绝不能误判为失败
            assert_eq!(*status, ToolStatus::Succeeded);
        }
        other => panic!("expected ToolCallCompleted, got {other:?}"),
    }

    // 第 2 轮请求（末轮无工具）：uncached(2876) + cache_read(22849) = 25725；无结束时间戳 -> Partial
    match &events[4].payload {
        EventPayload::RequestCompleted {
            usage,
            request_latency_ms,
            ended_at_ms,
            provenance,
            ..
        } => {
            assert_eq!(usage.input_tokens, Some(25_725));
            assert_eq!(usage.cache_read_input_tokens, Some(22_849));
            assert_eq!(usage.output_tokens, Some(419));
            assert_eq!(*ended_at_ms, None);
            assert_eq!(*request_latency_ms, None);
            assert_eq!(provenance.completeness, Completeness::Partial);
            assert_eq!(
                provenance.gap_reason.as_deref(),
                Some("missing_response_end_timestamp")
            );
        }
        other => panic!("expected RequestCompleted, got {other:?}"),
    }

    // 长会话范围过滤：只导 step >= 5，仍应继承 step 0 的 configured_effort = "medium"
    let filtered = parse_antigravity_jsonl_with_filter(
        &run_id,
        "prod_ag_1",
        Some("prod_ag_1"),
        transcript,
        &AntigravityFilter {
            from_step: Some(5),
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(filtered.len(), 1);
    match &filtered[0].payload {
        EventPayload::RequestCompleted { effort, .. } => {
            assert_eq!(effort.configured_effort.as_deref(), Some("medium"));
            // The effort in the model name is derived at report time.
            assert_eq!(effort.requested_effort, None);
        }
        other => panic!("expected RequestCompleted, got {other:?}"),
    }

    // 写入 SQLite 验证累计与并行并集耗时、总 token 以及重复导入幂等
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let task_id = "gh:illusion-tech/agent-run-tracker#2";
    db.ingest_events(&[
        run_started(&run_id, None, RunRole::Research),
        task_linked(&run_id, task_id),
    ])
    .unwrap();
    assert_eq!(db.ingest_events(&events).unwrap(), events.len());
    // 幂等重导
    assert_eq!(db.ingest_events(&events).unwrap(), 0);

    let summary = db.task_summary(task_id).unwrap();
    assert_eq!(summary.input_tokens, Some(22_848 + 25_725));
    assert_eq!(summary.cache_read_input_tokens, Some(22_849));
    assert_eq!(summary.cache_write_input_tokens, None);
    assert_eq!(summary.output_tokens, Some(615 + 419));
    assert_eq!(summary.reasoning_output_tokens, None);
    assert_eq!(summary.tool_logical_calls, 3);
    assert_eq!(summary.tool_total_attempts, 3);
    // 0s + 12s + 22s = 34s cumulative; 并行区间 [43,43), [43,55), [43,65) -> 并集 22s
    assert_eq!(summary.tool_cumulative_time_ms, 34_000);
    assert_eq!(summary.tool_active_time_ms, 22_000);
}

/// 回归测试：覆蓋 PR #3 审阅项（P2-1 未知输入/输出用量与完整度、P2-2 小数版本号模型名的 configured_effort、
/// P2-3 普通 `<USER_REQUEST>` 正文引用 marker 不得污染 configured_effort、P1-1 `--finalize` 语义）。
#[test]
fn antigravity_review_regressions_missing_usage_decimal_model_and_quoted_marker() {
    let run_id = encode_run_id(1_764_816_000_000, [0x77; 10]).unwrap();

    // 1. P2-2 + P2-3：小数版本号模型名 `Gemini 2.5 Pro (High).` 保留完整 configured_effort，
    //    且后续 `<USER_REQUEST>` 正文中引用 marker 或粘贴标签不得覆盖已有配置。
    let transcript_settings = concat!(
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-04T03:00:00Z","content":"<USER_REQUEST>hello</USER_REQUEST>\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Gemini 2.5 Pro (High). No need to comment.\n</USER_SETTINGS_CHANGE>"}"#,
        "\n",
        r#"{"step_index":1,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-04T03:00:01Z","content":"<USER_REQUEST>请解释下面这句日志，保留现有设置：The user changed setting `Model Selection` from None to Gemini 4 Neon (Low).\n<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Gemini 4 Neon (Low).\n</USER_SETTINGS_CHANGE></USER_REQUEST>"}"#,
        "\n",
        r#"{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T03:00:02Z","model":"gemini-2.5-pro","input_tokens":100,"cache_read_tokens":0,"output_tokens":50,"tool_calls":[{"name":"read_file"}]}"#,
        "\n",
        r#"{"step_index":3,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T03:00:04Z","content":"Created At: 2026-12-04T12:00:04+09:00\nCompleted At: 2026-12-04T12:00:05+09:00\nOK"}"#,
        "\n",
    );
    let evs = parse_antigravity_jsonl(
        &run_id,
        "prod_reg_1",
        Some("prod_reg_1"),
        transcript_settings,
    )
    .unwrap();
    assert_eq!(evs.len(), 2);
    match &evs[0].payload {
        EventPayload::RequestCompleted {
            raw_model_id,
            effort,
            native_message_id,
            ..
        } => {
            assert_eq!(
                model::canonical(ANTIGRAVITY, raw_model_id).id,
                "google/gemini-2.5-pro"
            );
            assert_eq!(effort.configured_effort.as_deref(), Some("high"));
            assert_eq!(effort.requested_effort, None);
            assert_eq!(effort.reported_effort, None);
            assert_eq!(native_message_id, &None);
        }
        other => panic!("expected RequestCompleted, got {other:?}"),
    }

    // 2. P2-3 负例：初始无配置，仅在 `<USER_REQUEST>` 中引用 marker -> configured_effort 保持 None
    let transcript_quoted_only = concat!(
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-04T03:01:00Z","content":"<USER_REQUEST>请解释下面这句日志：The user changed setting `Model Selection` from None to Gemini 4 Neon (High).</USER_REQUEST>"}"#,
        "\n",
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T03:01:01Z","model":"gemini-4-neon","input_tokens":100,"cache_read_tokens":0,"output_tokens":50,"tool_calls":[{"name":"read_file"}]}"#,
        "\n",
        r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T03:01:02Z","content":"Created At: 2026-12-04T12:01:02+09:00\nCompleted At: 2026-12-04T12:01:03+09:00\nOK"}"#,
        "\n",
    );
    let evs_quoted = parse_antigravity_jsonl(
        &run_id,
        "prod_reg_2",
        Some("prod_reg_2"),
        transcript_quoted_only,
    )
    .unwrap();
    match &evs_quoted[0].payload {
        EventPayload::RequestCompleted { effort, .. } => {
            assert_eq!(effort.configured_effort, None);
            assert_eq!(effort.requested_effort, None);
            assert_eq!(effort.reported_effort, None);
        }
        other => panic!("expected RequestCompleted, got {other:?}"),
    }

    // 3. P2-1：缺失未缓存输入但缓存已知 -> input_tokens 保持 None 且 completeness = Partial(missing_usage)
    let transcript_missing_input = concat!(
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T03:02:00Z","model":"gemini-4-neon-medium","cache_read_tokens":500,"output_tokens":100,"tool_calls":[{"name":"read_file"}]}"#,
        "\n",
        r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T03:02:02Z","content":"Created At: 2026-12-04T12:02:02+09:00\nCompleted At: 2026-12-04T12:02:03+09:00\nOK"}"#,
        "\n",
    );
    let evs_mi = parse_antigravity_jsonl(
        &run_id,
        "prod_reg_3",
        Some("prod_reg_3"),
        transcript_missing_input,
    )
    .unwrap();
    match &evs_mi[0].payload {
        EventPayload::RequestCompleted {
            usage, provenance, ..
        } => {
            assert_eq!(usage.input_tokens, None);
            assert_eq!(usage.cache_read_input_tokens, Some(500));
            assert_eq!(usage.output_tokens, Some(100));
            assert_eq!(provenance.completeness, Completeness::Partial);
            assert_eq!(provenance.gap_reason.as_deref(), Some("missing_usage"));
        }
        other => panic!("expected RequestCompleted, got {other:?}"),
    }

    // 4. P2-1：仅输出缺失 -> output_tokens = None 且 completeness = Partial(missing_usage)
    let transcript_missing_output = concat!(
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T03:03:00Z","model":"gemini-4-neon-medium","input_tokens":1000,"cache_read_tokens":0,"tool_calls":[{"name":"read_file"}]}"#,
        "\n",
        r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T03:03:02Z","content":"Created At: 2026-12-04T12:03:02+09:00\nCompleted At: 2026-12-04T12:03:03+09:00\nOK"}"#,
        "\n",
    );
    let evs_mo = parse_antigravity_jsonl(
        &run_id,
        "prod_reg_4",
        Some("prod_reg_4"),
        transcript_missing_output,
    )
    .unwrap();
    match &evs_mo[0].payload {
        EventPayload::RequestCompleted {
            usage, provenance, ..
        } => {
            assert_eq!(usage.input_tokens, Some(1000));
            assert_eq!(usage.output_tokens, None);
            assert_eq!(provenance.completeness, Completeness::Partial);
            assert_eq!(provenance.gap_reason.as_deref(), Some("missing_usage"));
        }
        other => panic!("expected RequestCompleted, got {other:?}"),
    }

    // 5. P1-1：尾部缺少工具结果时默认暂缓（0 事件），显式 finalize=true 时才落盘 dangling_tool
    let transcript_inflight = concat!(
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T03:04:00Z","model":"gemini-4-neon-medium","input_tokens":100,"cache_read_tokens":0,"output_tokens":50,"tool_calls":[{"name":"read_file"},{"name":"run_command"}]}"#,
        "\n",
        r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T03:04:02Z","content":"Created At: 2026-12-04T12:04:02+09:00\nCompleted At: 2026-12-04T12:04:03+09:00\nOK"}"#,
        "\n",
    );
    let deferred = parse_antigravity_jsonl(
        &run_id,
        "prod_reg_5",
        Some("prod_reg_5"),
        transcript_inflight,
    )
    .unwrap();
    assert!(deferred.is_empty());

    let finalized = parse_antigravity_jsonl_with_filter(
        &run_id,
        "prod_reg_5",
        Some("prod_reg_5"),
        transcript_inflight,
        &AntigravityFilter {
            finalize: true,
            ..Default::default()
        },
    )
    .unwrap();
    assert_eq!(finalized.len(), 3);
    match &finalized[2].payload {
        EventPayload::ToolCallCompleted {
            tool_name,
            status,
            provenance,
            ..
        } => {
            assert_eq!(tool_name, "run_command");
            assert_eq!(*status, ToolStatus::Cancelled);
            assert_eq!(provenance.completeness, Completeness::Partial);
            assert_eq!(
                provenance.gap_reason.as_deref(),
                Some("missing_tool_result")
            );
        }
        other => panic!("expected ToolCallCompleted, got {other:?}"),
    }
}

/// 验收 9：MiniMax Code 会话日志适配器发布请求、工具与编排子调用，
/// 把三个互不重叠的输入分量归一化，严格脱敏，重复导入幂等。
#[test]
fn mcode_session_publishes_partitioned_usage_and_reimports_idempotently() {
    let run_id = encode_run_id(1_700_000_000_900, [9; 10]).unwrap();
    let task_id = "gh:illusion-tech/laneflow#1687";

    let fixture_dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcode-session");
    let fixture = fixture_dir.join("messages.jsonl");
    // 源锚点取自会话目录的 manifest.json。
    let anchor = mcode::resolve_source_anchor(&fixture, None).unwrap();
    assert_eq!(
        anchor.as_deref(),
        Some("mvs_0123456789abcdef0123456789abcdef")
    );
    // 显式锚点与清单矛盾时失败。
    let err = mcode::resolve_source_anchor(&fixture, Some("mvs_other")).unwrap_err();
    assert!(err.contains("source_anchor_mismatch"), "{err}");

    let raw = fs::read_to_string(&fixture).expect("read the MCode fixture");
    let parsed = mcode::parse_mcode_jsonl_with_filter(
        &run_id,
        "prod_mc_1",
        &raw,
        &mcode::McodeFilter::default(),
    )
    .unwrap();
    let events = parsed.events;
    // 3 个请求、3 个工具、2 个编排子调用；最后一个请求的工具还没有结果。
    assert_eq!(events.len(), 8);
    assert_eq!(parsed.pending.pending_tools, 1);
    for event in &events {
        assert!(
            check_public_redaction(event).is_ok(),
            "event failed redaction: {event:?}"
        );
    }

    // 身份只由上游稳定 ID 决定：既没有会话 anchor，也没有承载记录的消息 ID。
    for event in &events {
        assert!(
            event
                .ingest_event_id
                .starts_with("minimax_code_session_jsonl:"),
            "{}",
            event.ingest_event_id
        );
        assert!(!event.ingest_event_id.contains("src_"));
        assert!(!event.ingest_event_id.contains("msg_fixture"));
        assert!(
            !event
                .ingest_event_id
                .contains("mvs_0123456789abcdef0123456789abcdef")
        );
    }
    let ids: Vec<&str> = events
        .iter()
        .map(|event| event.ingest_event_id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "minimax_code_session_jsonl:resp:resp_fixture_0001",
            "minimax_code_session_jsonl:call:call_fixture_0001",
            "minimax_code_session_jsonl:child:child_fixture_0001",
            "minimax_code_session_jsonl:child:child_fixture_0002",
            "minimax_code_session_jsonl:resp:resp_fixture_0002",
            "minimax_code_session_jsonl:call:call_fixture_0002",
            "minimax_code_session_jsonl:call:call_fixture_0003",
            "minimax_code_session_jsonl:resp:resp_fixture_0003",
        ]
    );

    // 第一条请求：输入总量是三个互不重叠的分量之和，模型名按上游原文保留。
    match &events[0].payload {
        EventPayload::RequestCompleted {
            native_message_id,
            raw_model_id,
            request_latency_ms,
            started_at_ms,
            ended_at_ms,
            usage,
            cost_usd,
            cost_basis,
            provenance,
            ..
        } => {
            // 承载记录的消息 ID 不参与身份，也不发布；请求由上游回复 ID 锚定。
            assert_eq!(native_message_id.as_deref(), None);
            assert_eq!(
                events[0].native_event_id.as_deref(),
                Some("resp_fixture_0001")
            );
            assert_eq!(raw_model_id, "MiniMax-M4");
            assert_eq!(*request_latency_ms, None);
            // timestamp 是请求创建的时刻；日志没有回复完成时刻。
            assert_eq!(*started_at_ms, Some(1_767_225_601_000));
            assert_eq!(*ended_at_ms, None);
            assert_eq!(usage.input_tokens, Some(29_798));
            assert_eq!(usage.uncached_input_tokens, Some(24_098));
            assert_eq!(usage.cache_read_input_tokens, Some(5_700));
            assert_eq!(usage.cache_write_input_tokens, Some(0));
            assert_eq!(usage.output_tokens, Some(207));
            assert_eq!(usage.reasoning_output_tokens, None);
            assert_eq!(*cost_usd, None);
            assert_eq!(*cost_basis, None);
            assert_eq!(provenance.source, "minimax_code_session_jsonl");
            assert_eq!(provenance.metric_mode, MetricMode::Delta);
            assert_eq!(provenance.scope, MetricScope::RunSelf);
        }
        other => panic!("expected RequestCompleted, got {other:?}"),
    }

    // 工具调用：公告时刻到结果时刻是执行时长的上界。
    match &events[1].payload {
        EventPayload::ToolCallCompleted {
            native_item_id,
            tool_name,
            tool_category,
            status,
            attempt_count,
            started_at_ms,
            ended_at_ms,
            request_id,
            parent_tool_call_id,
            ..
        } => {
            // 工具记录发布自己的调用 ID。
            assert_eq!(native_item_id.as_deref(), Some("call_fixture_0001"));
            assert_eq!(tool_name, "run_code");
            assert_eq!(tool_category, "shell_exec");
            assert_eq!(*status, ToolStatus::Succeeded);
            assert_eq!(*attempt_count, 1);
            // 日志不记录调用发出的时刻：只有结果时刻，没有起点，也就没有耗时。
            assert_eq!(*started_at_ms, None);
            assert_eq!(*ended_at_ms, Some(1_767_225_620_000));
            assert!(request_id.is_some());
            assert_eq!(*parent_tool_call_id, None);
        }
        other => panic!("expected ToolCallCompleted, got {other:?}"),
    }

    // 编排子调用挂在父工具下面，没有自己的时间戳。
    let parent = format!("{run_id}:{}", events[1].ingest_event_id);
    for (index, (name, status)) in [
        ("bash", ToolStatus::Succeeded),
        ("read", ToolStatus::Failed),
    ]
    .iter()
    .enumerate()
    {
        match &events[2 + index].payload {
            EventPayload::ToolCallCompleted {
                tool_name,
                parent_tool_call_id,
                started_at_ms,
                ended_at_ms,
                status: own,
                ..
            } => {
                assert_eq!(tool_name, *name);
                assert_eq!(*own, *status);
                assert_eq!(parent_tool_call_id.as_deref(), Some(parent.as_str()));
                assert_eq!(*started_at_ms, None);
                assert_eq!(*ended_at_ms, None);
            }
            other => panic!("expected ToolCallCompleted, got {other:?}"),
        }
    }

    // 失败的工具调用按上游的 isError 记录。
    match &events[6].payload {
        EventPayload::ToolCallCompleted {
            status, tool_name, ..
        } => {
            assert_eq!(*status, ToolStatus::Failed);
            assert_eq!(tool_name, "task");
        }
        other => panic!("expected ToolCallCompleted, got {other:?}"),
    }

    // 落盘并跑公开数据仓校验：身份、实体键、记录类别与脱敏红线都要通过。
    let data_root = temp_dir("mcode-data-repo");
    append_event_to_run_file(
        &data_root,
        "laneflow",
        "2026-12",
        &run_started(&run_id, None, RunRole::Implementation),
    )
    .unwrap();
    append_event_to_run_file(
        &data_root,
        "laneflow",
        "2026-12",
        &task_linked(&run_id, task_id),
    )
    .unwrap();
    for event in &events {
        append_event_to_run_file(&data_root, "laneflow", "2026-12", event).unwrap();
    }
    let report = validate_data_repo(&data_root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    assert_eq!(report.events_checked, 10);

    // 重复导入幂等。
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        run_started(&run_id, None, RunRole::Implementation),
        task_linked(&run_id, task_id),
    ])
    .unwrap();
    assert_eq!(db.ingest_events(&events).unwrap(), events.len());
    assert_eq!(db.ingest_events(&events).unwrap(), 0);

    let summary = db.task_summary(task_id).unwrap();
    // 会话日志不记录进程的每一次 API 调用，故 Run 的完整总量未知，只有下界。
    assert_eq!(summary.input_tokens, None);
    assert_eq!(summary.observed_input_tokens, Some(109_892));
    assert_eq!(summary.observed_output_tokens, Some(1_007));
    // 子调用不计入工具统计：只有顶层工具算逻辑调用。
    assert_eq!(summary.tool_logical_calls, 3);
    assert_eq!(summary.tool_total_attempts, 3);
    // 工具没有起点就没有耗时：累计与活跃时间都不产出数值，由记录上的
    // tool_announcement_time_unknown 缺口声明。
    assert_eq!(summary.tool_cumulative_time_ms, 0);
    assert_eq!(summary.tool_active_time_ms, 0);

    let _ = fs::remove_dir_all(&data_root);
}

/// 验收 10：MCode 的身份由上游稳定 ID 锚定，日志原地改写不改变已有记录的身份。
#[test]
fn mcode_identity_survives_a_log_rewritten_in_place() {
    let run_id = encode_run_id(1_700_000_001_100, [6; 10]).unwrap();
    let fixture_dir =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcode-session");
    let fixture = fixture_dir.join("messages.jsonl");
    mcode::resolve_source_anchor(&fixture, None).unwrap();
    let raw = fs::read_to_string(&fixture).expect("read the MCode fixture");
    let before = mcode::parse_mcode_jsonl_with_filter(
        &run_id,
        "prod_mc_1",
        &raw,
        &mcode::McodeFilter::default(),
    )
    .unwrap();
    // 原地改写：把压缩摘要记录移到日志开头，其余记录的顺序不变。
    let mut lines: Vec<&str> = raw.lines().collect();
    let compaction = lines.remove(7);
    lines.insert(0, compaction);
    let rewritten = format!("{}\n", lines.join("\n"));
    let after = mcode::parse_mcode_jsonl_with_filter(
        &run_id,
        "prod_mc_1",
        &rewritten,
        &mcode::McodeFilter::default(),
    )
    .unwrap();
    let ids = |events: &[EventEnvelope]| -> Vec<String> {
        events
            .iter()
            .map(|event| event.ingest_event_id.clone())
            .collect()
    };
    // 记录的位置变了，身份没有变。
    assert_eq!(ids(&before.events), ids(&after.events));
    assert_eq!(after.events.len(), before.events.len());
}

/// 验收 12：fork 继承的历史仍是同一条记录，不会被再计一次。
#[test]
fn mcode_inherited_history_is_not_counted_twice() {
    let run_id = encode_run_id(1_700_000_001_300, [5; 10]).unwrap();
    let task_id = "gh:illusion-tech/agent-run-tracker#45";
    let fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/mcode-session/messages.jsonl");
    let raw = fs::read_to_string(&fixture).expect("read the MCode fixture");

    let parent = mcode::parse_mcode_jsonl_with_filter(
        &run_id,
        "prod_mc_1",
        &raw,
        &mcode::McodeFilter::default(),
    )
    .unwrap();

    // fork 继承父会话的全部记录（消息 ID 不变，会话 anchor 换成 fork 自己的），
    // 再追加一条它自己的新回复。
    let own = serde_json::json!({
        "message_id": "msg_fork_0001",
        "turn_id": "turn_fork_1",
        "message": {
            "role": "assistant",
            "api": "anthropic-messages",
            "provider": "minimax",
            "model": "MiniMax-M4",
            "responseId": "resp_fork_0001",
            "stopReason": "stop",
            "timestamp": 1_767_225_700_000i64,
            "usage": {
                "input": 7,
                "output": 3,
                "cacheRead": 0,
                "cacheWrite": 0,
                "totalTokens": 10,
                "cost": {"input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0},
            },
            "content": [{"type": "text", "text": "synthetic fork reply"}],
        }
    });
    let fork_raw = format!("{}\n{own}\n", raw.trim_end());
    let fork = mcode::parse_mcode_jsonl_with_filter(
        &run_id,
        "prod_mc_2",
        &fork_raw,
        &mcode::McodeFilter::default(),
    )
    .unwrap();
    assert_eq!(fork.events.len(), parent.events.len() + 1);

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        run_started(&run_id, None, RunRole::Implementation),
        task_linked(&run_id, task_id),
    ])
    .unwrap();
    assert_eq!(
        db.ingest_events(&parent.events).unwrap(),
        parent.events.len()
    );
    // 继承的历史全部判为同一条：只写入 fork 自己的那一条新回复。
    assert_eq!(db.ingest_events(&fork.events).unwrap(), 1);
}

/// 验收 11：累计时间是各顶层工具耗时的算术和，活跃时间是区间并集；
/// MCode 不再有批次墙钟的例外。
#[test]
fn other_sources_keep_the_sum_of_their_tool_intervals() {
    let run_id = encode_run_id(1_700_000_001_200, [7; 10]).unwrap();
    let task_id = "gh:illusion-tech/agent-run-tracker#46";
    let request = RecordKey::ClaudeTranscript(TranscriptRecord::Message("msg_other_1".into()));
    let request_id = request.entity(&run_id);
    let mut events = vec![EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: request.encode(),
        native_event_id: None,
        run_id: run_id.clone(),
        recorded_at_ms: Some(1_000),
        payload: EventPayload::RequestCompleted {
            observed_usage: None,
            request_id: request_id.clone(),
            native_message_id: Some("msg_other_1".to_string()),
            raw_model_id: "claude-sonnet-4-5".to_string(),
            effort: EffortTriple::default(),
            status: RunStatus::Succeeded,
            started_at_ms: Some(1_000),
            ended_at_ms: Some(1_000),
            request_latency_ms: Some(0),
            run_duration_ms: None,
            run_api_duration_ms: None,
            usage: NormalizedUsage::default(),
            raw_usage: None,
            cost_usd: None,
            cost_basis: None,
            counter_stream: None,
            provenance: sample_provenance(
                "claude_code_transcript",
                MetricMode::Delta,
                MetricScope::RunSelf,
            ),
        },
    }];
    // 两个互相重叠的工具区间：累计时间仍是各区间之和（10_000 + 10_000），
    // 活跃时间才是并集（11_000）。
    for (id, start, end) in [
        ("toolu_other_1", 1_000, 11_000),
        ("toolu_other_2", 2_000, 12_000),
    ] {
        let key = RecordKey::ClaudeTranscript(TranscriptRecord::Tool(id.into()));
        events.push(EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(id.to_string()),
            run_id: run_id.clone(),
            recorded_at_ms: Some(end),
            payload: EventPayload::ToolCallCompleted {
                tool_call_id: key.entity(&run_id),
                native_item_id: Some(id.to_string()),
                request_id: Some(request_id.clone()),
                parent_tool_call_id: None,
                tool_name: "bash".to_string(),
                tool_category: "shell_exec".to_string(),
                status: ToolStatus::Succeeded,
                attempt_count: 1,
                started_at_ms: Some(start),
                ended_at_ms: Some(end),
                provenance: sample_provenance(
                    "claude_code_transcript",
                    MetricMode::Delta,
                    MetricScope::RunSelf,
                ),
            },
        });
    }

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        run_started(&run_id, None, RunRole::Implementation),
        task_linked(&run_id, task_id),
    ])
    .unwrap();
    db.ingest_events(&events).unwrap();
    let summary = db.task_summary(task_id).unwrap();
    assert_eq!(summary.tool_logical_calls, 2);
    assert_eq!(summary.tool_cumulative_time_ms, 20_000);
    assert_eq!(summary.tool_active_time_ms, 11_000);
}

fn append_event_to_run_file(
    root: &std::path::Path,
    repo: &str,
    month: &str,
    event: &agent_run_tracker::schema::EventEnvelope,
) -> Result<std::path::PathBuf, String> {
    support::declare_repository(root, repo, "gh:illusion-tech/laneflow");
    agent_run_tracker::write::DataRepo::new(root)
        .append(
            agent_run_tracker::write::RunRef {
                repo,
                month,
                run_id: &event.run_id,
            },
            std::slice::from_ref(event),
        )
        .map(|report| report.path)
        .map_err(String::from)
}

/// 验收 13：适配器声明未知的请求结束时间，在 SQLite 请求行里仍是未知，
/// 不得用 `recorded_at_ms`（请求创建时刻）回填成精确事实。
#[test]
fn mcode_request_end_stays_unknown_in_the_projection() {
    let run_id = encode_run_id(1_700_000_001_400, [8; 10]).unwrap();
    let task_id = "gh:illusion-tech/agent-run-tracker#47";
    let raw = format!(
        "{}\n",
        serde_json::json!({
            "message_id": "msg_end_0001",
            "turn_id": "turn_end_1",
            "message": {
                "role": "assistant",
                "api": "anthropic-messages",
                "provider": "minimax",
                "model": "MiniMax-M4",
                "responseId": "resp_end_0001",
                "stopReason": "stop",
                "timestamp": 1_000i64,
                "usage": {
                    "input": 7,
                    "output": 3,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                    "totalTokens": 10
                },
                "content": [{"type": "text", "text": "synthetic reply"}]
            }
        })
    );
    let parsed = mcode::parse_mcode_jsonl_with_filter(
        &run_id,
        "prod_mc_end",
        &raw,
        &mcode::McodeFilter::default(),
    )
    .unwrap();
    assert_eq!(parsed.events.len(), 1);
    // JSONL 事实：结束时间未知，创建时刻在 recorded_at_ms。
    let request_id = match &parsed.events[0].payload {
        EventPayload::RequestCompleted {
            request_id,
            ended_at_ms,
            ..
        } => {
            assert_eq!(*ended_at_ms, None);
            request_id.clone()
        }
        other => panic!("expected RequestCompleted, got {other:?}"),
    };
    assert_eq!(parsed.events[0].recorded_at_ms, Some(1_000));

    let dir = temp_dir("mcode-unknown-end");
    let path = dir.join("cache.sqlite");
    {
        let mut db = TelemetryDb::open(&path).unwrap();
        db.ingest_events(&[
            run_started(&run_id, None, RunRole::Implementation),
            task_linked(&run_id, task_id),
        ])
        .unwrap();
        db.ingest_events(&parsed.events).unwrap();
    }
    // 直接查询 SQLite 请求行：未知不得被写入时刻回填。
    let conn = rusqlite::Connection::open(&path).unwrap();
    let ended: Option<i64> = conn
        .query_row(
            "SELECT ended_at_ms FROM requests WHERE request_id = ?1",
            [&request_id],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(ended, None, "未知结束时间不得被 recorded_at_ms 回填");
    let _ = fs::remove_dir_all(&dir);
}

/// 验收 14：中断或失败的回复在 SQLite 请求行里不发布任何精确计量，只保留下界列；
/// `error` 记为 failed，`aborted` 记为 aborted。
#[test]
fn mcode_interrupted_reply_publishes_no_exact_usage_in_the_projection() {
    let run_id = encode_run_id(1_700_000_001_500, [9; 10]).unwrap();
    let task_id = "gh:illusion-tech/agent-run-tracker#48";
    let reply = |response_id: &str, stop_reason: &str| {
        serde_json::json!({
            "message_id": format!("msg_{response_id}"),
            "turn_id": "turn_int_1",
            "message": {
                "role": "assistant",
                "api": "openai-chat",
                "provider": "openai-compatible",
                "model": "MiniMax-M4",
                "responseId": response_id,
                "stopReason": stop_reason,
                "timestamp": 1_000i64,
                // 用量到达之前就中断：日志留下的是尚未计量的初值。
                "usage": {
                    "input": 0,
                    "output": 0,
                    "cacheRead": 0,
                    "cacheWrite": 0,
                    "totalTokens": 0
                },
                "content": [{"type": "text", "text": "synthetic partial reply"}]
            }
        })
        .to_string()
    };
    let raw = format!(
        "{}\n{}\n",
        reply("resp_int_aborted", "aborted"),
        reply("resp_int_error", "error")
    );
    let parsed = mcode::parse_mcode_jsonl_with_filter(
        &run_id,
        "prod_mc_int",
        &raw,
        &mcode::McodeFilter::default(),
    )
    .unwrap();
    assert_eq!(parsed.events.len(), 2);
    let mut statuses = Vec::new();
    let mut request_ids = Vec::new();
    for event in &parsed.events {
        match &event.payload {
            EventPayload::RequestCompleted {
                request_id,
                status,
                usage,
                observed_usage,
                ..
            } => {
                statuses.push(*status);
                request_ids.push(request_id.clone());
                // 记录层：没有任何精确计量。
                assert_eq!(*usage, NormalizedUsage::default());
                assert!(observed_usage.is_some(), "披露的值只作为观测下界");
            }
            other => panic!("expected RequestCompleted, got {other:?}"),
        }
    }
    assert_eq!(statuses, vec![RunStatus::Aborted, RunStatus::Failed]);

    let dir = temp_dir("mcode-interrupted");
    let path = dir.join("cache.sqlite");
    {
        let mut db = TelemetryDb::open(&path).unwrap();
        db.ingest_events(&[
            run_started(&run_id, None, RunRole::Implementation),
            task_linked(&run_id, task_id),
        ])
        .unwrap();
        db.ingest_events(&parsed.events).unwrap();
    }
    // 直接查询 SQLite 请求行：精确列全为 NULL，下界列不超过披露的初值。
    let conn = rusqlite::Connection::open(&path).unwrap();
    for request_id in &request_ids {
        let row: [Option<i64>; 6] = conn
            .query_row(
                "SELECT input_tokens, uncached_input_tokens, cache_read_input_tokens,
                        cache_write_input_tokens, output_tokens, lo_uncached_input_tokens
                 FROM requests WHERE request_id = ?1",
                [request_id],
                |row| {
                    let mut values = [None; 6];
                    for (index, slot) in values.iter_mut().enumerate() {
                        *slot = row.get(index)?;
                    }
                    Ok(values)
                },
            )
            .unwrap();
        assert_eq!(row[0], None, "精确输入不得发布成 0");
        assert_eq!(row[1], None, "精确未缓存输入不得发布成 0");
        assert_eq!(row[2], None, "精确缓存读不得发布成 0");
        assert_eq!(row[3], None, "精确缓存写不得发布成 0");
        assert_eq!(row[4], None, "精确输出不得发布成 0");
        assert!(
            matches!(row[5], None | Some(0)),
            "下界列只保留观测值: {row:?}"
        );
    }
    let _ = fs::remove_dir_all(&dir);
}

/// 验收 7 补充：变基丢弃已被基底吸收的改动块后，复放取证回填 `main_oid` 并写入 CommitLink。
#[test]
fn isolated_git_repo_rebase_replay_backfills_absorbed_hunk() {
    let repo = temp_dir("git-rebase-replay");
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .current_dir(&repo)
            .args(args)
            .output()
            .expect("spawn git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };

    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    fs::write(repo.join("doc.md"), "Date: OLD\n").unwrap();
    git(&["add", "doc.md"]);
    git(&["commit", "-m", "chore: base"]);
    let base_oid = git(&["rev-parse", "HEAD"]);

    let run_id = encode_run_id(1_700_000_000_420, [9; 10]).unwrap();

    // 先合入的另一个 PR 把同一行改成相同的值
    git(&["checkout", "-b", "other"]);
    fs::write(repo.join("doc.md"), "Date: NEW\n").unwrap();
    git(&["add", "doc.md"]);
    git(&["commit", "-m", "docs: bump date"]);
    git(&["checkout", "main"]);
    git(&["merge", "--ff-only", "other"]);
    let main_tip = git(&["rev-parse", "HEAD"]);

    // 本 PR：同一行改成相同值，并新增一个文件
    git(&["checkout", "-b", "feat/pr-replay", &base_oid]);
    fs::write(repo.join("doc.md"), "Date: NEW\n").unwrap();
    fs::write(repo.join("y.txt"), "y\n").unwrap();
    git(&["add", "doc.md", "y.txt"]);
    let msg = format!("feat: our change\n\nAgent-Run: {run_id}\n");
    git(&["commit", "-m", &msg]);
    let pr_commits = read_git_commits(&repo, &format!("{base_oid}..feat/pr-replay")).unwrap();

    git(&["rebase", "main"]);
    let main_commits = read_git_commits(&repo, &format!("{main_tip}..feat/pr-replay")).unwrap();
    assert_eq!(pr_commits.len(), 1);
    assert_eq!(main_commits.len(), 1);
    assert_ne!(pr_commits[0].patch_id, main_commits[0].patch_id);
    let original_oid = pr_commits[0].oid.clone();

    let supported = git_merge_tree_replay_supported(&repo);
    let mappings = if supported {
        map_rebased_commits_with_replay(&pr_commits, &main_commits, |original, landed| {
            verify_rebased_replay(&repo, &original.oid, &landed.oid).verdict
        })
    } else {
        map_rebased_commits_with_replay(&pr_commits, &main_commits, |_, _| {
            ReplayVerdict::Unavailable(ReplayUnavailable::MergeTreeUnsupported)
        })
    };

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: RecordKey::ArtCli {
            run: run_id.clone(),
            event: ArtCliEvent::CommitLinked {
                original_oid: original_oid.clone(),
            },
        }
        .encode(),
        native_event_id: None,
        run_id: run_id.clone(),
        recorded_at_ms: Some(100),
        payload: EventPayload::CommitLinked {
            original_oid: original_oid.clone(),
            main_oid: None,
            pr_number: Some(117),
            link_role: CommitLinkRole::PrimaryAuthor,
            unresolved_reason: None,
        },
    }])
    .unwrap();

    let record = PrSyncRecord {
        schema_version: SCHEMA_VERSION,
        repo: "laneflow".to_string(),
        pr_number: 117,
        task_id: Some("gh:illusion-tech/laneflow#117".to_string()),
        merged: true,
        review_rework_rounds: None,
        first_review_passed: None,
        commit_mappings: mappings.clone(),
        commit_rewrites: Vec::new(),
    };
    db.apply_pr_sync(&record).unwrap();

    if supported {
        assert_eq!(
            mappings[0].main_oid.as_deref(),
            Some(main_commits[0].oid.as_str())
        );
        assert_eq!(mappings[0].unresolved_reason, None);
        assert_eq!(
            db.commit_link_main_oid(&run_id, &original_oid)
                .unwrap()
                .0
                .as_deref(),
            Some(main_commits[0].oid.as_str())
        );
    } else {
        assert_eq!(mappings[0].main_oid, None);
        assert!(
            mappings[0]
                .unresolved_reason
                .as_deref()
                .unwrap()
                .contains("replay unavailable")
        );
    }

    let _ = fs::remove_dir_all(&repo);
}
