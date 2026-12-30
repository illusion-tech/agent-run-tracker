use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use agent_run_tracker::identity::{ArtCliEvent, ExecutionDigest, PublicAnchor, RecordKey};
use agent_run_tracker::schema::{
    Completeness, CounterStreamKey, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope,
    EventPayload, MetricMode, MetricScope, NormalizedUsage, Provenance, RunRole, RunStatus,
};
use agent_run_tracker::store::TelemetryDb;
use serde_json::Value;

#[path = "cli_workflow/active_run.rs"]
mod active_run;
#[path = "cli_workflow/claude_events.rs"]
mod claude_events;
#[path = "cli_workflow/claude_range.rs"]
mod claude_range;
#[path = "cli_workflow/codex_desktop.rs"]
mod codex_desktop;
#[path = "cli_workflow/diagnostics.rs"]
mod diagnostics;
#[path = "cli_workflow/direct.rs"]
mod direct;
#[path = "cli_workflow/i18n.rs"]
mod i18n;
#[path = "cli_workflow/inspect.rs"]
mod inspect;
#[path = "cli_workflow/link_commit.rs"]
mod link_commit;
#[path = "cli_workflow/locate.rs"]
mod locate;
#[path = "cli_workflow/lock_recovery.rs"]
mod lock_recovery;
#[path = "cli_workflow/opencode.rs"]
mod opencode;
#[path = "cli_workflow/pin.rs"]
mod pin;
#[path = "cli_workflow/pr_rework.rs"]
mod pr_rework;
#[path = "cli_workflow/preflight.rs"]
mod preflight;
#[path = "cli_workflow/publish.rs"]
mod publish;
#[path = "cli_workflow/registry.rs"]
mod registry;
#[path = "cli_workflow/reports.rs"]
mod reports;
#[path = "cli_workflow/run_restore.rs"]
mod run_restore;
#[path = "cli_workflow/schema_v2.rs"]
mod schema_v2;
#[path = "support/session_events.rs"]
mod session_events;
mod support;
#[path = "cli_workflow/validate.rs"]
mod validate;
#[path = "cli_workflow/validate_base.rs"]
mod validate_base;
#[path = "cli_workflow/work_items.rs"]
mod work_items;
#[path = "cli_workflow/workflow_preflight.rs"]
mod workflow_preflight;
#[path = "cli_workflow/zcode.rs"]
mod zcode;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Place a transcript in Antigravity's `brain/<conversation-id>/` layout.
fn antigravity_transcript(root: &Path, conversation: &str) -> PathBuf {
    let logs = root
        .join("brain")
        .join(conversation)
        .join(".system_generated/logs");
    fs::create_dir_all(&logs).unwrap();
    logs.join("transcript_full.jsonl")
}

fn temp_dir(label: &str) -> PathBuf {
    let n = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "art-cli-workflow-{label}-{}-{n}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

/// An uncovered Run leaves the total open until it supplies a reading.
/// Keep the full measured contribution of its siblings.
fn assert_uncovered_total(report: &Value, input: u64, output: u64, unmeasured: usize) {
    assert!(report["total_tokens"].is_null());
    assert_eq!(report["observed_input_tokens"], input);
    assert_eq!(report["observed_output_tokens"], output);
    let total = &report["metric_coverage"]["total_tokens"];
    assert_eq!(total["state"], "lower_bound");
    assert_eq!(total["value"], input + output);
    assert_eq!(total["reasons"]["unmeasured_run"], unmeasured);
}

fn art_bin() -> &'static str {
    env!("CARGO_BIN_EXE_art")
}

fn run_art(cwd: &Path, config_path: &Path, args: &[&str]) -> std::process::Output {
    Command::new(art_bin())
        .env("ART_LANG", "en")
        // Where the harness writes sessions: inside the test's own directory,
        // never the developer's.
        .env("CLAUDE_CONFIG_DIR", cwd.join(".claude-config"))
        .current_dir(cwd)
        .env("ART_CONFIG", config_path)
        .args(args)
        .output()
        .expect("spawn art binary")
}

/// An empty Git repository in `dir`, in Git's on-disk layout, without
/// starting a Git process.
/// Declare the datasets that the tests write to: `demo` records work items
/// of `gh:illusion-tech/demo`, `laneflow` of `gh:illusion-tech/laneflow`.
fn declare_datasets(data_repo: &Path) {
    support::declare_repository(data_repo, "demo", "gh:illusion-tech/demo");
    support::declare_repository(data_repo, "laneflow", "gh:illusion-tech/laneflow");
}

fn init_empty_repo(dir: &Path) {
    let git = dir.join(".git");
    fs::create_dir_all(git.join("objects")).unwrap();
    fs::create_dir_all(git.join("refs/heads")).unwrap();
    fs::write(
        git.join("HEAD"),
        "ref: refs/heads/main
",
    )
    .unwrap();
}

/// Use a local upload-pack so missing objects can be fetched without a network.
fn partial_clone(source: &Path, dest: &Path) {
    run_git(source, &["config", "uploadpack.allowFilter", "true"]);
    run_git(source, &["config", "uploadpack.allowAnySHA1InWant", "true"]);
    run_git(
        source,
        &[
            "clone",
            "--no-local",
            "--no-checkout",
            "--filter=blob:none",
            ".",
            dest.to_str().unwrap(),
        ],
    );
}

/// Probing with cat-file could itself populate the clone.
fn missing_objects(repo: &Path) -> std::collections::BTreeSet<String> {
    run_git(repo, &["rev-list", "--objects", "--all", "--missing=print"])
        .lines()
        .filter_map(|line| line.strip_prefix('?').map(str::to_owned))
        .collect()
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

#[test]
fn full_art_cli_workflow_with_active_run_and_json_output() {
    let tmp = temp_dir("workflow");
    let git_repo = tmp.join("work-repo");
    let data_repo = tmp.join("data-repo");
    let config_path = tmp.join("art-config.json");
    let db_path = tmp.join("cache.sqlite");
    fs::create_dir_all(&git_repo).unwrap();
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);

    // Initialize isolated git repository with an initial commit.
    run_git(&git_repo, &["init", "-b", "main"]);
    run_git(&git_repo, &["config", "user.name", "Test Agent"]);
    run_git(&git_repo, &["config", "user.email", "test@example.com"]);
    fs::write(git_repo.join("README.md"), "hello\n").unwrap();
    run_git(&git_repo, &["add", "."]);
    run_git(&git_repo, &["commit", "-m", "chore: initial"]);

    // 1. art init
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "init",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let init_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(init_json["ok"], true);
    assert_eq!(init_json["repo"], "demo");

    // 2. art new-id
    let out = run_art(&git_repo, &config_path, &["--json", "new-id"]);
    assert!(out.status.success());
    let new_id_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(new_id_json["run_id"].as_str().unwrap().starts_with("run_"));

    // 3. art run start (sets worktree active run)
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "run",
            "start",
            "--task",
            "gh:illusion-tech/demo#42",
            "--role",
            "implementation",
            "--harness",
            "openai/codex/cli",
            "--harness-version",
            "0.1.0",
            "--year-month",
            "2026-04",
        ],
    );
    assert!(
        out.status.success(),
        "run start failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let start_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    let run_id = start_json["run_id"].as_str().unwrap().to_string();

    // 4. art run status
    let out = run_art(&git_repo, &config_path, &["--json", "run", "status"]);
    assert!(out.status.success());
    let status_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status_json["active"]["run_id"], run_id);

    // 5. art ingest inspect codex (dry-run)
    let codex_log = tmp.join("codex.jsonl");
    fs::write(
        &codex_log,
        concat!(
            r#"{"type":"thread.started","thread_id":"th_main"}"#,
            "\n",
            r#"{"timestamp_ms":1712000010000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"high","usage":{"input_tokens":1000,"cached_input_tokens":200,"output_tokens":300,"reasoning_output_tokens":50}}"#,
            "\n",
            r#"{"timestamp":1712000012000,"type":"item.completed","item":{"id":"tc_1","type":"command_execution","name":"cargo_test","status":"completed","duration_ms":1200}}"#,
            "\n"
        ),
    )
    .unwrap();
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "inspect",
            "codex",
            "--execution-id",
            "exec-codex_log",
            "--file",
            codex_log.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "inspect failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let inspect_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(inspect_json["ok"], true);
    assert_eq!(inspect_json["dry_run"], true);
    assert_eq!(inspect_json["requests"], 1);
    assert_eq!(inspect_json["tools"], 1);
    assert_eq!(inspect_json["identity"]["source"], "codex_cli_jsonl");
    assert_eq!(
        inspect_json["identity"]["observed_models"][0]["canonical_id"],
        "openai/gpt-5.4"
    );
    assert_eq!(
        inspect_json["range"],
        serde_json::json!({"unit":null,"inclusive":null,"requested":{}})
    );

    // 6. art ingest codex (uses active run automatically)
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "codex",
            "--execution-id",
            "exec-codex_log",
            "--file",
            codex_log.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "ingest codex failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ingest_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(ingest_json["events_written"], 2);

    // Make a feature commit with Agent-Run trailer and link it.
    run_git(&git_repo, &["checkout", "-b", "feat/42"]);
    fs::write(git_repo.join("lib.rs"), "pub fn f() -> u32 { 42 }\n").unwrap();
    run_git(&git_repo, &["add", "."]);
    let msg = format!("feat: add f\n\nAgent-Run: {run_id}\n");
    run_git(&git_repo, &["commit", "-m", &msg]);

    // 7. art run link-commit
    let out = run_art(&git_repo, &config_path, &["--json", "run", "link-commit"]);
    assert!(
        out.status.success(),
        "link-commit failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 8. art run end (clears active run)
    let out = run_art(
        &git_repo,
        &config_path,
        &["--json", "run", "end", "--status", "succeeded"],
    );
    assert!(
        out.status.success(),
        "run end failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // Active run should now be cleared.
    let out = run_art(&git_repo, &config_path, &["--json", "run", "status"]);
    assert!(out.status.success());
    let status_after: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(status_after["active"].is_null());

    // 9. art sync pr & art sync task & art sync rebuild
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "sync",
            "pr",
            "--pr",
            "101",
            "--pr-range",
            "main..feat/42",
            "--main-range",
            "main..feat/42",
            "--task",
            "gh:illusion-tech/demo#42",
            "--rework-rounds",
            "1",
        ],
    );
    assert!(
        out.status.success(),
        "sync pr failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "sync",
            "task",
            "--issue",
            "42",
            "--task",
            "gh:illusion-tech/demo#42",
            "--status",
            "closed",
        ],
    );
    assert!(
        out.status.success(),
        "sync task failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let out = run_art(&git_repo, &config_path, &["--json", "sync", "rebuild"]);
    assert!(
        out.status.success(),
        "sync rebuild failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(db_path.exists());

    // 10. art run list & art report {task, summary, doctor}
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "run",
            "list",
            "--task",
            "gh:illusion-tech/demo#42",
        ],
    );
    assert!(out.status.success());
    let list_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(list_json.as_array().unwrap().len(), 1);

    let out = run_art(
        &git_repo,
        &config_path,
        &["--json", "report", "task", "gh:illusion-tech/demo#42"],
    );
    assert!(out.status.success());
    let task_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(task_json["total_runs"], 1);
    assert!(task_json["total_tokens"].is_null());
    assert_eq!(task_json["observed_input_tokens"], 0);
    assert_eq!(task_json["observed_output_tokens"], 0);
    assert_eq!(task_json["tool_logical_calls"], 1);
    assert_eq!(task_json["effort_distribution"]["openai/gpt-5.4[high]"], 1);

    // Compact keeps the named fields on one line.
    let out = run_art(
        &git_repo,
        &config_path,
        &["report", "task", "gh:illusion-tech/demo#42", "--compact"],
    );
    assert!(out.status.success());
    let task_text = String::from_utf8_lossy(&out.stdout);
    assert!(task_text.starts_with("Task       | id=gh:illusion-tech/demo#42"));
    assert!(task_text.contains("input_tokens=0 output_tokens=0"));
    assert!(
        task_text.contains("coverage=partial gap=codex_compaction_unverified,missing_initial_baseline,missing_timestamp")
    );

    let out = run_art(&git_repo, &config_path, &["--json", "report", "summary"]);
    assert!(out.status.success());
    let summary_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(summary_json["total_tasks"], 1);
    assert_eq!(summary_json["total_runs"], 1);

    let out = run_art(&git_repo, &config_path, &["--json", "report", "doctor"]);
    assert!(out.status.success());
    let doctor_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    // The CLI fixture's item has no timestamp_ms. Ending the run as complete
    // must not hide the event-level gap already reported by report task.
    assert_eq!(
        doctor_json["completeness_gaps"].as_array().unwrap().len(),
        1
    );
    assert_eq!(
        doctor_json["completeness_gaps"][0]["gap_reason"],
        "codex_compaction_unverified,missing_initial_baseline,missing_timestamp"
    );
    assert_eq!(summary_json["complete_runs"], task_json["complete_runs"]);
    assert_eq!(
        doctor_json["unresolved_commits"].as_array().unwrap().len(),
        0
    );

    // 11. art validate -> exit 0
    let out = run_art(&git_repo, &config_path, &["--json", "validate"]);
    assert_eq!(out.status.code(), Some(0));
    let val_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(val_json["ok"], true);
}

#[test]
fn validate_returns_exit_code_2_on_redaction_violation() {
    let tmp = temp_dir("validate-fail");
    let data_repo = tmp.join("bad-data");
    let config_path = tmp.join("art-config.json");
    let run_dir = data_repo
        .join("data")
        .join("v1")
        .join("repos")
        .join("demo")
        .join("runs")
        .join("2026-04");
    fs::create_dir_all(&run_dir).unwrap();

    // Write an unredacted JSONL line with a secret-like token and billed_actual directly to disk.
    let bad_event = r#"{"schema_version":3,"ingest_event_id":"bad:1","native_event_id":null,"run_id":"run_01k6z8f7q2w9x4m3n5p6q7r8s9","recorded_at_ms":1712000000000,"event_type":"run_ended","status":"failed","ended_at_ms":1712000005000,"run_wall_time_ms":5000,"cost_usd":1.23,"cost_basis":"billed_actual","provenance":{"source":"test","producer_instance_id":"p1","metric_mode":"delta","scope":"run_self","completeness":"partial","gap_reason":"leaked sk-1234567890abcdefghij","adapter_version":"0.2.0"}}"#;
    fs::write(
        run_dir.join("run_01k6z8f7q2w9x4m3n5p6q7r8s9.jsonl"),
        format!("{bad_event}\n"),
    )
    .unwrap();

    let out = run_art(
        &tmp,
        &config_path,
        &["validate", data_repo.to_str().unwrap()],
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit code 2, got {:?}, stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn counter_stream_baselines_persist_across_sqlite_reopen() {
    let tmp = temp_dir("persist-baselines");
    let db_path = tmp.join("persisted.sqlite");
    let data_repo = tmp.join("data-repo");
    let run_id = "run_01k6z8f7q2w9x4m3n5p6q7r8s9";
    let cli_key = |event| RecordKey::ArtCli {
        run: run_id.to_owned(),
        event,
    };
    let anchor = PublicAnchor::derive("codex_cli_jsonl", "thread_persist");
    let execution = ExecutionDigest::derive("codex_cli_jsonl", "exec_persist");

    let started = EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: cli_key(ArtCliEvent::RunStarted).encode(),
        native_event_id: None,
        run_id: run_id.to_string(),
        recorded_at_ms: Some(1_000),
        payload: EventPayload::RunStarted {
            parent_run_id: None,
            role: RunRole::Implementation,
            harness_id: "openai/codex/cli".to_string(),
            harness_version: "0.1.0".to_string(),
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
                adapter_version: "0.2.0".to_string(),
            },
        },
    };

    let make_cumulative_req = |idx: u32, ts_ms: i64, inp: u64, outp: u64| {
        let mut dims = BTreeMap::new();
        dims.insert("model".to_string(), "openai/gpt-5.4".to_string());
        let key = RecordKey::CodexCli {
            anchor: anchor.clone(),
            execution: execution.clone(),
            ordinal: u64::from(idx),
        };
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: None,
            run_id: run_id.to_string(),
            recorded_at_ms: Some(ts_ms),
            payload: EventPayload::RequestCompleted {
                observed_usage: None,
                request_id: key.entity(run_id),
                native_message_id: None,
                raw_model_id: "gpt-5.4".to_string(),
                effort: EffortTriple {
                    configured_effort: None,
                    requested_effort: None,
                    reported_effort: Some("high".to_string()),
                },
                status: RunStatus::Succeeded,
                started_at_ms: Some(ts_ms - 500),
                ended_at_ms: Some(ts_ms),
                request_latency_ms: Some(500),
                run_duration_ms: None,
                run_api_duration_ms: None,
                usage: NormalizedUsage {
                    input_tokens: Some(inp),
                    output_tokens: Some(outp),
                    cache_read_input_tokens: Some(0),
                    cache_write_input_tokens: Some(0),
                    reasoning_output_tokens: Some(0),
                    uncached_input_tokens: None,
                },
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                counter_stream: Some(Box::new(CounterStreamKey {
                    desktop_thread: None,
                    source: "codex_cli_jsonl".to_string(),
                    source_anchor: anchor.to_string(),
                    scope: "session_total".to_string(),
                    owner_id: anchor.to_string(),
                    metric_name: "token.usage".to_string(),
                    dimensions_canonical: dims,
                    counter_start_time: "1000".to_string(),
                })),
                provenance: Provenance {
                    source: "codex_cli_jsonl".to_string(),
                    producer_instance_id: "proc_1".to_string(),
                    source_anchor: Some(anchor.to_string()),
                    metric_mode: MetricMode::CumulativeSnapshot,
                    scope: MetricScope::SessionTotal,
                    completeness: Completeness::Complete,
                    gap_reason: None,
                    adapter_version: "0.2.0".to_string(),
                },
            },
        }
    };

    let req1 = make_cumulative_req(1, 2_000, 1_000, 200);
    let req2 = make_cumulative_req(2, 3_000, 1_600, 450);
    let ended = EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: cli_key(ArtCliEvent::RunEnded).encode(),
        native_event_id: None,
        run_id: run_id.to_string(),
        recorded_at_ms: Some(4_000),
        payload: EventPayload::RunEnded {
            status: RunStatus::Succeeded,
            ended_at_ms: 4_000,
            run_wall_time_ms: 3_000,
            known_wait_time_ms: None,
            tool_gaps: Vec::new(),
            removed: Default::default(),
            provenance: Provenance {
                source: "art_cli".to_string(),
                producer_instance_id: run_id.to_string(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: MetricScope::RunSelf,
                completeness: Completeness::Complete,
                gap_reason: None,
                adapter_version: "0.2.0".to_string(),
            },
        },
    };

    // Persist JSONL source of truth.
    let task = support::task(99);
    let linked = support::linked(run_id, &task);
    for ev in [&started, &linked, &req1, &req2, &ended] {
        append_event_to_run_file(&data_repo, "demo", "2026-04", ev).unwrap();
    }

    // Process 1: ingest start + req1 into disk SQLite, then drop connection.
    {
        let mut db = TelemetryDb::open(&db_path).unwrap();
        db.ingest_events(&[started.clone(), linked, req1.clone()])
            .unwrap();
    }

    // Process 2: reopen disk SQLite and ingest req2 + end.
    let incremental_summary = {
        let mut db = TelemetryDb::open(&db_path).unwrap();
        db.ingest_events(&[req2.clone(), ended.clone()]).unwrap();
        db.task_summary(&task).unwrap()
    };

    // Compare against a clean in-memory rebuild from JSONL.
    let mut fresh = TelemetryDb::open_in_memory().unwrap();
    fresh
        .load_repo_dir(&data_repo.join("data/v1/repos/demo"))
        .unwrap();
    let rebuilt_summary = fresh.task_summary(&task).unwrap();

    assert_eq!(incremental_summary.observed_input_tokens, Some(600));
    assert_eq!(incremental_summary.observed_output_tokens, Some(250));
    assert_eq!(incremental_summary, rebuilt_summary);
}

#[test]
fn default_codex_ingest_is_isolated_across_runs_and_idempotent_on_reimport() {
    let tmp = temp_dir("ingest-idempotency");
    let git_repo = tmp.join("work-repo");
    let data_repo = tmp.join("data-repo");
    let config_path = tmp.join("art-config.json");
    let db_path = tmp.join("cache.sqlite");
    fs::create_dir_all(&git_repo).unwrap();
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);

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
            "init",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());

    let log_120 = tmp.join("codex-120.jsonl");
    fs::write(
        &log_120,
        concat!(
            r#"{"type":"thread.started","thread_id":"th_120"}"#,
            "\n",
            r#"{"timestamp_ms":1712000010000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"medium","usage":{"input_tokens":120,"cached_input_tokens":0,"output_tokens":30,"reasoning_output_tokens":0}}"#,
            "\n"
        ),
    )
    .unwrap();

    let log_165 = tmp.join("codex-165.jsonl");
    fs::write(
        &log_165,
        concat!(
            r#"{"type":"thread.started","thread_id":"th_165"}"#,
            "\n",
            r#"{"timestamp_ms":1712000020000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"medium","usage":{"input_tokens":165,"cached_input_tokens":0,"output_tokens":45,"reasoning_output_tokens":0}}"#,
            "\n"
        ),
    )
    .unwrap();

    // Run 1: default ingest (no --producer-id)
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "run",
            "start",
            "--task",
            "gh:illusion-tech/demo#1683",
            "--role",
            "implementation",
            "--harness",
            "openai/codex/cli",
            "--harness-version",
            "0.1.0",
            "--year-month",
            "2026-04",
        ],
    );
    assert!(out.status.success());
    let run_1 = serde_json::from_slice::<Value>(&out.stdout).unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_120",
            "--file",
            log_120.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let ing_1: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(ing_1["events_written"], 1);
    assert_eq!(ing_1["events_skipped_duplicate"], 0);

    let out = run_art(
        &git_repo,
        &config_path,
        &["--json", "run", "end", "--status", "succeeded"],
    );
    assert!(out.status.success());

    // Run 2: default ingest (no --producer-id) with a second Codex log
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "run",
            "start",
            "--task",
            "gh:illusion-tech/demo#1683",
            "--role",
            "implementation",
            "--harness",
            "openai/codex/cli",
            "--harness-version",
            "0.1.0",
            "--year-month",
            "2026-04",
        ],
    );
    assert!(out.status.success());
    let run_2 = serde_json::from_slice::<Value>(&out.stdout).unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_165",
            "--file",
            log_165.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let ing_2: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(ing_2["events_written"], 1);
    assert_eq!(ing_2["events_skipped_duplicate"], 0);

    let out = run_art(
        &git_repo,
        &config_path,
        &["--json", "run", "end", "--status", "succeeded"],
    );
    assert!(out.status.success());

    let run_1_file = data_repo
        .join("data/v1/repos/demo/runs/2026-04")
        .join(format!("{run_1}.jsonl"));
    let lines_before = fs::read_to_string(&run_1_file).unwrap().lines().count();

    // Re-import Run 1's log (default producer_id): must be a no-op on JSONL.
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_120",
            "--run",
            &run_1,
            "--year-month",
            "2026-04",
            "--file",
            log_120.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let reing_1: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reing_1["events_written"], 0);
    assert_eq!(reing_1["events_skipped_duplicate"], 1);
    let lines_after = fs::read_to_string(&run_1_file).unwrap().lines().count();
    assert_eq!(lines_before, lines_after);

    // Re-import Run 2's log with an explicit --producer-id: the producer is
    // provenance only, so the upstream records are duplicates both times.
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_165",
            "--run",
            &run_2,
            "--year-month",
            "2026-04",
            "--producer-id",
            "explicit-proc-2",
            "--file",
            log_165.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let exp_1: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(exp_1["events_written"], 0);
    assert_eq!(exp_1["events_skipped_duplicate"], 1);

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_165",
            "--run",
            &run_2,
            "--year-month",
            "2026-04",
            "--producer-id",
            "explicit-proc-2",
            "--file",
            log_165.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let exp_2: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(exp_2["events_written"], 0);
    assert_eq!(exp_2["events_skipped_duplicate"], 1);

    // Validate and rebuild SQLite: zero duplicates, both runs preserved.
    let out = run_art(&git_repo, &config_path, &["--json", "validate"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "validate failed: {}",
        String::from_utf8_lossy(&out.stdout)
    );

    let out = run_art(&git_repo, &config_path, &["--json", "sync", "rebuild"]);
    assert!(out.status.success());

    let out = run_art(
        &git_repo,
        &config_path,
        &["--json", "report", "task", "gh:illusion-tech/demo#1683"],
    );
    assert!(out.status.success());
    let task_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(task_json["total_runs"], 2);
    // Two unrelated first readings. Re-import adds neither a reading nor an origin.
    assert_eq!(task_json["observed_input_tokens"], 0);
    assert_eq!(task_json["cumulative_turn_snapshots"], 2);
}

#[test]
fn same_run_multiple_ingests_preserve_both_reimport_is_noop_and_conflict_fails() {
    let tmp = temp_dir("same-run-multi-ingest");
    let git_repo = tmp.join("work-repo");
    let data_repo = tmp.join("data-repo");
    let config_path = tmp.join("art-config.json");
    let db_path = tmp.join("cache.sqlite");
    fs::create_dir_all(&git_repo).unwrap();
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);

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
            "init",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());

    // Two distinct Codex logs whose turn.completed events both start at byte offset 0.
    let log_120 = tmp.join("codex-a-120.jsonl");
    fs::write(
        &log_120,
        concat!(
            r#"{"type":"thread.started","thread_id":"th_120"}"#,
            "\n",
            r#"{"timestamp_ms":1712000010000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"medium","usage":{"input_tokens":120,"cached_input_tokens":0,"output_tokens":30,"reasoning_output_tokens":0}}"#,
            "\n"
        ),
    )
    .unwrap();

    let log_165 = tmp.join("codex-b-165.jsonl");
    fs::write(
        &log_165,
        concat!(
            r#"{"type":"thread.started","thread_id":"th_165"}"#,
            "\n",
            r#"{"timestamp_ms":1712000020000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"medium","usage":{"input_tokens":165,"cached_input_tokens":0,"output_tokens":45,"reasoning_output_tokens":0}}"#,
            "\n"
        ),
    )
    .unwrap();

    // Start a single Run.
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "run",
            "start",
            "--task",
            "gh:illusion-tech/demo#1684",
            "--role",
            "implementation",
            "--harness",
            "openai/codex/cli",
            "--harness-version",
            "0.1.0",
            "--year-month",
            "2026-04",
        ],
    );
    assert!(out.status.success());
    let run_id = serde_json::from_slice::<Value>(&out.stdout).unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();

    // 1. Default ingest of log_120 and log_165 into the SAME run.
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_120",
            "--file",
            log_120.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let ing_a: Value = serde_json::from_slice(&out.stdout).unwrap();
    let prod_a = ing_a["producer_id"].as_str().unwrap().to_string();
    assert!(prod_a.starts_with("prod_"));
    assert_eq!(ing_a["events_written"], 1);
    assert_eq!(ing_a["events_skipped_duplicate"], 0);

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_165",
            "--file",
            log_165.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let ing_b: Value = serde_json::from_slice(&out.stdout).unwrap();
    let prod_b = ing_b["producer_id"].as_str().unwrap().to_string();
    assert!(prod_b.starts_with("prod_"));
    assert_ne!(prod_a, prod_b);
    assert_eq!(ing_b["events_written"], 1);
    assert_eq!(ing_b["events_skipped_duplicate"], 0);

    let out = run_art(
        &git_repo,
        &config_path,
        &["--json", "run", "end", "--status", "succeeded"],
    );
    assert!(out.status.success());

    let run_file = data_repo
        .join("data/v1/repos/demo/runs/2026-04")
        .join(format!("{run_id}.jsonl"));
    let bytes_after_two = fs::read(&run_file).unwrap();

    // 2. Re-importing either log with default flags reuses persisted producer_id and is a byte-exact no-op.
    for (log_path, expected_prod, execution) in [
        (&log_120, &prod_a, "exec-log_120"),
        (&log_165, &prod_b, "exec-log_165"),
    ] {
        let out = run_art(
            &git_repo,
            &config_path,
            &[
                "--json",
                "ingest",
                "codex",
                "--execution-id",
                execution,
                "--run",
                &run_id,
                "--year-month",
                "2026-04",
                "--file",
                log_path.to_str().unwrap(),
            ],
        );
        assert!(out.status.success());
        let reing: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(reing["producer_id"], *expected_prod);
        assert_eq!(reing["events_written"], 0);
        assert_eq!(reing["events_skipped_duplicate"], 1);
        assert_eq!(fs::read(&run_file).unwrap(), bytes_after_two);
    }

    // Validate both readings and preserve their unknown baselines on rebuild.
    let out = run_art(&git_repo, &config_path, &["--json", "validate"]);
    assert_eq!(out.status.code(), Some(0));

    let out = run_art(&git_repo, &config_path, &["--json", "sync", "rebuild"]);
    assert!(out.status.success());

    let out = run_art(
        &git_repo,
        &config_path,
        &["--json", "report", "task", "gh:illusion-tech/demo#1684"],
    );
    assert!(out.status.success());
    let task_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(task_json["total_runs"], 1);
    assert_eq!(task_json["observed_input_tokens"], 0);
    assert_eq!(task_json["cumulative_turn_snapshots"], 2);

    // 4. The producer never enters identity: reusing prod_a for log_165 replays
    //    log_165's own records as duplicates.
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_165",
            "--run",
            &run_id,
            "--year-month",
            "2026-04",
            "--producer-id",
            &prod_a,
            "--file",
            log_165.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let reused: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(reused["events_written"], 0);
    assert_eq!(reused["events_skipped_duplicate"], 1);
    assert_eq!(fs::read(&run_file).unwrap(), bytes_after_two);

    // 5. Overwriting log_120 in place with different content and re-importing must also fail with exit code 2!
    fs::write(
        &log_120,
        concat!(
            r#"{"type":"thread.started","thread_id":"th_120"}"#,
            "\n",
            r#"{"timestamp_ms":1712000010000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"medium","usage":{"input_tokens":999,"cached_input_tokens":0,"output_tokens":30,"reasoning_output_tokens":0}}"#,
            "\n"
        ),
    )
    .unwrap();
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "codex",
            "--execution-id",
            "exec-log_120",
            "--run",
            &run_id,
            "--year-month",
            "2026-04",
            "--file",
            log_120.to_str().unwrap(),
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(2),
        "expected exit code 2 when overwritten log collides with persisted producer_id"
    );
    assert_eq!(fs::read(&run_file).unwrap(), bytes_after_two);
}

#[test]
fn unwritable_config_dir_aborts_before_writing_jsonl_and_retry_does_not_double_count() {
    let tmp = temp_dir("unwritable-config-retry");
    let git_repo = tmp.join("work-repo");
    let data_repo = tmp.join("data-repo");
    let config_dir = tmp.join("cfg-dir");
    let config_path = config_dir.join("art-config.json");
    let db_path = tmp.join("cache.sqlite");
    fs::create_dir_all(&git_repo).unwrap();
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);

    run_git(&git_repo, &["init", "-b", "main"]);
    run_git(&git_repo, &["config", "user.name", "Test Agent"]);
    run_git(&git_repo, &["config", "user.email", "test@example.com"]);
    fs::write(git_repo.join("README.md"), "hello\n").unwrap();
    run_git(&git_repo, &["add", "."]);
    run_git(&git_repo, &["commit", "-m", "chore: initial"]);

    // Start a run with a normal writable config first.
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
            "gh:illusion-tech/demo#1685",
            "--role",
            "implementation",
            "--harness",
            "openai/codex/cli",
            "--harness-version",
            "0.1.0",
            "--year-month",
            "2026-04",
        ],
    );
    assert!(out.status.success());
    let run_id = serde_json::from_slice::<Value>(&out.stdout).unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();

    let run_file = data_repo
        .join("data/v1/repos/demo/runs/2026-04")
        .join(format!("{run_id}.jsonl"));
    let bytes_before_ingest = fs::read(&run_file).unwrap();

    let log_165 = tmp.join("codex-165.jsonl");
    fs::write(
        &log_165,
        concat!(
            r#"{"type":"thread.started","thread_id":"th_165"}"#,
            "\n",
            r#"{"timestamp_ms":1712000020000,"type":"turn.completed","model":"openai/gpt-5.4","effort":"medium","usage":{"input_tokens":165,"cached_input_tokens":0,"output_tokens":45,"reasoning_output_tokens":0}}"#,
            "\n"
        ),
    )
    .unwrap();

    // Make config_dir unwritable cross-platform by placing a regular file where the directory should be.
    let _ = fs::remove_dir_all(&config_dir);
    fs::write(&config_dir, "blocker-not-a-dir").unwrap();

    // Attempt 1: ingest must fail (exit 1) BEFORE mutating JSONL!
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
            "exec-log_165",
            "--file",
            log_165.to_str().unwrap(),
        ],
    );
    assert_eq!(
        out.status.code(),
        Some(1),
        "expected exit code 1 when config dir is unwritable, got {:?}",
        out.status.code()
    );
    assert_eq!(
        fs::read(&run_file).unwrap(),
        bytes_before_ingest,
        "JSONL must not be modified when persisting producers.json fails"
    );

    // Restore writability of config_dir and retry the exact same command.
    fs::remove_file(&config_dir).unwrap();
    fs::create_dir_all(&config_dir).unwrap();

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
            "exec-log_165",
            "--file",
            log_165.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "retry ingest failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ing_retry: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(ing_retry["events_written"], 1);
    assert_eq!(ing_retry["events_skipped_duplicate"], 0);

    // Re-importing once more is a no-op.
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
            "exec-log_165",
            "--file",
            log_165.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let ing_third: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(ing_third["events_written"], 0);
    assert_eq!(ing_third["events_skipped_duplicate"], 1);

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
            "end",
            "--status",
            "succeeded",
        ],
    );
    assert!(out.status.success());

    // Validate one surviving reading with no proven initial baseline.
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "validate",
        ],
    );
    assert_eq!(out.status.code(), Some(0));

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "sync",
            "rebuild",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());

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
            "gh:illusion-tech/demo#1685",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let task_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(task_json["total_runs"], 1);
    assert_eq!(task_json["observed_input_tokens"], 0);
    assert_eq!(task_json["cumulative_turn_snapshots"], 1);
}

#[test]
fn antigravity_ingest_and_inspect_workflow_is_idempotent_and_validated() {
    let root = temp_dir("antigravity-cli");
    let git_repo = root.join("work-repo");
    fs::create_dir_all(&git_repo).unwrap();
    run_git(&git_repo, &["init"]);
    let data_repo = root.join("data-repo");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config_path = root.join("art-config.json");
    let db_path = root.join("telemetry.db");

    let transcript_path = antigravity_transcript(&root, "conv-main");
    let transcript = concat!(
        r#"{"step_index":0,"source":"USER_EXPLICIT","type":"USER_INPUT","status":"DONE","created_at":"2026-12-04T02:39:30Z","content":"<USER_SETTINGS_CHANGE>\nThe user changed setting `Model Selection` from None to Gemini 4 Neon (Medium).\n</USER_SETTINGS_CHANGE>"}"#,
        "\n",
        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":1000,"cache_read_tokens":500,"output_tokens":200,"tool_calls":[{"name":"update_focus","args":{"focus":"Checking"}},{"name":"read_file","args":{"Path":"C:\\Users\\secret\\a.rs"}}]}"#,
        "\n",
        r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:39:35Z","content":"Created At: 2026-12-04T11:39:35+09:00\nCompleted At: 2026-12-04T11:39:35+09:00\nOK"}"#,
        "\n",
        r#"{"step_index":3,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:39:35Z","content":"Created At: 2026-12-04T11:39:35+09:00\nCompleted At: 2026-12-04T11:39:40+09:00\nShowing lines 1-1 of 1"}"#,
        "\n",
    );
    fs::write(&transcript_path, transcript).unwrap();

    // 1. Inspect dry-run
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "ingest",
            "inspect",
            "antigravity",
            "--file",
            transcript_path.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let inspect_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(inspect_json["ok"], true);
    assert_eq!(inspect_json["requests"], 1);
    assert_eq!(inspect_json["tools"], 2);
    assert_eq!(inspect_json["range"]["first_step"], 1);
    assert_eq!(inspect_json["range"]["last_step"], 1);
    assert_eq!(
        inspect_json["range"]["first_request_at_ms"],
        1_796_351_970_000_i64
    );
    assert_eq!(
        inspect_json["identity"]["observed_models"][0]["canonical_id"],
        "google/gemini-4-neon"
    );

    // 2. Start run with google/antigravity/desktop
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "run",
            "start",
            "--task",
            "gh:illusion-tech/laneflow#2",
            "--role",
            "implementation",
            "--harness",
            "google/antigravity/desktop",
            "--harness-version",
            "2.0.0",
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 3. First ingest
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "ingest",
            "antigravity",
            "--file",
            transcript_path.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ingest1: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(ingest1["adapter"], "antigravity");
    assert_eq!(ingest1["events_written"], 3);
    assert_eq!(ingest1["events_skipped_duplicate"], 0);

    // 4. Idempotent re-ingest
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "ingest",
            "antigravity",
            "--file",
            transcript_path.to_str().unwrap(),
        ],
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let ingest2: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(ingest2["events_written"], 0);
    assert_eq!(ingest2["events_skipped_duplicate"], 3);

    // 5. End run, validate, rebuild, and report
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "run",
            "end",
            "--status",
            "succeeded",
        ],
    );
    assert!(out.status.success());

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "validate",
        ],
    );
    assert_eq!(out.status.code(), Some(0));

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "report",
            "task",
            "gh:illusion-tech/laneflow#2",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let task_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(task_json["total_runs"], 1);
    assert_eq!(task_json["input_tokens"], 1500);
    assert_eq!(task_json["cache_read_input_tokens"], 500);
    assert_eq!(task_json["output_tokens"], 200);
    assert_eq!(task_json["tool_logical_calls"], 2);
    assert_eq!(task_json["tool_active_time_ms"], 5000);
}

#[test]
fn finalized_antigravity_tools_need_an_actual_result_to_count_as_cancelled() {
    for cancelled in [false, true] {
        let cli = claude_range::Cli::new();
        let task = "gh:illusion-tech/demo#1";
        cli.json(&[
            "run",
            "start",
            "--task",
            task,
            "--harness",
            "google/antigravity/desktop",
        ]);
        let file = antigravity_transcript(&cli.root, "pending-result");
        let mut calls = vec![serde_json::json!({"name":"read_file"})];
        if cancelled {
            calls.push(serde_json::json!({"name":"run_command"}));
        }
        let planner = serde_json::json!({"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE",
            "created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":11,"output_tokens":3,"tool_calls":calls});
        let mut log = format!("{planner}\n");
        if cancelled {
            log.push_str(r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"CANCELLED","created_at":"2026-12-04T02:39:35Z","content":"Cancelled"}"#);
        }
        fs::write(&file, log).unwrap();
        let args = [
            "ingest",
            "antigravity",
            "--file",
            file.to_str().unwrap(),
            "--finalize",
        ];
        cli.json(&args);
        assert_eq!(cli.json(&args)["events_written"], 0);
        cli.json(&["run", "end", "--status", "succeeded"]);
        cli.json(&["validate"]);
        cli.json(&["sync", "rebuild"]);
        let report = cli.json(&["report", "task", task]);
        let tools = &report["metric_coverage"]["tool_results"];
        assert_eq!(tools["measured"], u64::from(cancelled));
        assert_eq!(tools["eligible"], u64::from(cancelled) + 1);
        assert_eq!(
            tools["state"],
            if cancelled { "lower_bound" } else { "unknown" }
        );
        assert_eq!(
            tools["reasons"],
            serde_json::json!({"missing_tool_result":1})
        );
        assert_eq!(report["total_tokens"], 14);
    }
}

/// P1-1 端到端回归：转录持续增长（0→1 单工具、1→2 双工具）分批追加导入与完整文件一次导入
/// 在 JSONL 重建和 report 统计上完全等价（无内容冲突、无 dangling_tool 双计）。
#[test]
fn antigravity_growing_transcript_incremental_ingest_matches_full_ingest() {
    let root = temp_dir("antigravity-growing");
    let git_repo = root.join("work-repo");
    fs::create_dir_all(&git_repo).unwrap();
    run_git(&git_repo, &["init"]);
    let data_repo = root.join("data-repo");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config_path = root.join("art-config.json");
    let db_path = root.join("telemetry.db");

    let step1_req = r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":1000,"cache_read_tokens":0,"output_tokens":100,"tool_calls":[{"name":"read_file"}]}"#;
    let step2_gen = r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:39:35Z","content":"Created At: 2026-12-04T11:39:35+09:00\nCompleted At: 2026-12-04T11:39:37+09:00\nOK"}"#;
    let step3_req = r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:37Z","model":"gemini-4-neon-medium","input_tokens":500,"cache_read_tokens":1000,"output_tokens":200,"tool_calls":[{"name":"update_focus"},{"name":"run_command"}]}"#;
    let step4_gen = r#"{"step_index":4,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:39:40Z","content":"Created At: 2026-12-04T11:39:40+09:00\nCompleted At: 2026-12-04T11:39:40+09:00\nOK"}"#;
    let step5_gen = r#"{"step_index":5,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:39:40Z","content":"Created At: 2026-12-04T11:39:40+09:00\nCompleted At: 2026-12-04T11:39:45+09:00\nCommand exited with code 0."}"#;

    let growing_path = antigravity_transcript(&root, "conv-growing");

    // Start Run A (incremental growing)
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "run",
            "start",
            "--task",
            "gh:illusion-tech/laneflow#5",
            "--role",
            "implementation",
            "--harness",
            "google/antigravity/desktop",
            "--harness-version",
            "2.0.0",
        ],
    );
    assert!(out.status.success());

    // 阶段 1 (0/1 工具结果)：应暂缓，写入 0 事件
    fs::write(&growing_path, format!("{step1_req}\n")).unwrap();
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "ingest",
            "antigravity",
            "--file",
            growing_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let j: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(j["events_written"], 0);

    // 阶段 2 (1/1 工具结果到齐)：应干净落盘 2 事件（1 req + 1 tool），绝不发生内容冲突
    fs::write(&growing_path, format!("{step1_req}\n{step2_gen}\n")).unwrap();
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "ingest",
            "antigravity",
            "--file",
            growing_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let j: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(j["events_written"], 2);
    assert_eq!(j["events_skipped_duplicate"], 0);

    // 阶段 3 (双工具请求仅 1/2 结果)：前轮 2 事件幂等跳过，尾部未齐请求暂缓（写入 0）
    fs::write(
        &growing_path,
        format!("{step1_req}\n{step2_gen}\n{step3_req}\n{step4_gen}\n"),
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
            "laneflow",
            "ingest",
            "antigravity",
            "--file",
            growing_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let j: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(j["events_written"], 0);
    assert_eq!(j["events_skipped_duplicate"], 2);

    // 阶段 4 (双工具请求 2/2 结果到齐)：前轮 2 事件跳过，第 2 轮 3 事件落盘
    fs::write(
        &growing_path,
        format!("{step1_req}\n{step2_gen}\n{step3_req}\n{step4_gen}\n{step5_gen}\n"),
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
            "laneflow",
            "ingest",
            "antigravity",
            "--file",
            growing_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let j: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(j["events_written"], 3);
    assert_eq!(j["events_skipped_duplicate"], 2);

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "run",
            "end",
            "--status",
            "succeeded",
        ],
    );
    assert!(out.status.success());

    // Rebuild & report
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "sync",
            "rebuild",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "report",
            "task",
            "gh:illusion-tech/laneflow#5",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let task_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(task_json["total_runs"], 1);
    assert_eq!(task_json["complete_runs"], 1);
    assert_eq!(task_json["uncertain_coverage"], false);
    assert_eq!(task_json["input_tokens"], 2500);
    assert_eq!(task_json["cache_read_input_tokens"], 1000);
    assert_eq!(task_json["output_tokens"], 300);
    // 严格 3 次工具调用（1 + 2），绝无 dangling 双计
    assert_eq!(task_json["tool_logical_calls"], 3);
    assert_eq!(task_json["tool_total_attempts"], 3);
    assert_eq!(task_json["tool_active_time_ms"], 7000);
}

/// P1-2 + P2-1 端到端回归：
/// 1. 同一 Run 导入两个不同文件（均从 step_index=1 起）绝不因 native_message_id 碰撞静默丢请求；
/// 2. 缺失未缓存输入或仅缺失输出的 Run 在最终 report 中必须标记 uncertain_coverage=true 且 complete_runs=0。
#[test]
fn antigravity_multi_source_same_step_and_missing_usage_coverage() {
    let root = temp_dir("antigravity-multi-src");
    let git_repo = root.join("work-repo");
    fs::create_dir_all(&git_repo).unwrap();
    run_git(&git_repo, &["init"]);
    let data_repo = root.join("data-repo");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config_path = root.join("art-config.json");
    let db_path = root.join("telemetry.db");

    let file_a = antigravity_transcript(&root, "conv-a");
    let file_b = antigravity_transcript(&root, "conv-b");
    fs::write(
        &file_a,
        concat!(
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":1000,"cache_read_tokens":0,"output_tokens":100,"tool_calls":[{"name":"read_file"}]}"#,
            "\n",
            r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:39:35Z","content":"Created At: 2026-12-04T11:39:35+09:00\nCompleted At: 2026-12-04T11:39:36+09:00\nOK"}"#,
            "\n",
        ),
    )
    .unwrap();
    fs::write(
        &file_b,
        concat!(
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:40:30Z","model":"gemini-4-neon-high","input_tokens":2000,"cache_read_tokens":0,"output_tokens":200,"tool_calls":[{"name":"run_command"}]}"#,
            "\n",
            r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:40:35Z","content":"Created At: 2026-12-04T11:40:35+09:00\nCompleted At: 2026-12-04T11:40:37+09:00\nCommand exited with code 0."}"#,
            "\n",
        ),
    )
    .unwrap();

    // Run 1：同 Run 导入两个同 step_index=1 的文件
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "run",
            "start",
            "--task",
            "gh:illusion-tech/laneflow#3",
            "--role",
            "implementation",
            "--harness",
            "google/antigravity/desktop",
            "--harness-version",
            "2.0.0",
        ],
    );
    assert!(out.status.success());

    for f in [&file_a, &file_b] {
        let out = run_art(
            &git_repo,
            &config_path,
            &[
                "--json",
                "--data-repo",
                data_repo.to_str().unwrap(),
                "--repo",
                "laneflow",
                "ingest",
                "antigravity",
                "--file",
                f.to_str().unwrap(),
            ],
        );
        assert!(out.status.success());
        let j: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(j["events_written"], 2);
    }

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "run",
            "end",
            "--status",
            "succeeded",
        ],
    );
    assert!(out.status.success());

    // Run 2：缺失 input_tokens 但有 cache_read_tokens=500 -> 必须降级为 partial / uncertain_coverage
    let file_missing = antigravity_transcript(&root, "conv-missing");
    fs::write(
        &file_missing,
        concat!(
            r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:45:00Z","model":"gemini-4-neon-medium","cache_read_tokens":500,"output_tokens":100,"tool_calls":[{"name":"read_file"}]}"#,
            "\n",
            r#"{"step_index":2,"source":"MODEL","type":"GENERIC","status":"DONE","created_at":"2026-12-04T02:45:02Z","content":"Created At: 2026-12-04T11:45:02+09:00\nCompleted At: 2026-12-04T11:45:03+09:00\nOK"}"#,
            "\n",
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
            "laneflow",
            "run",
            "start",
            "--task",
            "gh:illusion-tech/laneflow#4",
            "--role",
            "implementation",
            "--harness",
            "google/antigravity/desktop",
            "--harness-version",
            "2.0.0",
        ],
    );
    assert!(out.status.success());

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "ingest",
            "antigravity",
            "--file",
            file_missing.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "run",
            "end",
            "--status",
            "succeeded",
        ],
    );
    assert!(out.status.success());

    // Rebuild and verify both tasks
    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "sync",
            "rebuild",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "report",
            "task",
            "gh:illusion-tech/laneflow#3",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let multi_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(multi_json["input_tokens"], 3000);
    assert_eq!(multi_json["output_tokens"], 300);
    assert_eq!(multi_json["tool_logical_calls"], 2);
    assert_eq!(multi_json["single_model_requests"], 2);
    let dist = multi_json["effort_distribution"].as_object().unwrap();
    let total_reqs: u64 = dist.values().map(|v| v.as_u64().unwrap()).sum();
    assert_eq!(total_reqs, 2);

    let out = run_art(
        &git_repo,
        &config_path,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "laneflow",
            "report",
            "task",
            "gh:illusion-tech/laneflow#4",
            "--db",
            db_path.to_str().unwrap(),
        ],
    );
    assert!(out.status.success());
    let missing_json: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(missing_json["input_tokens"].is_null());
    assert_eq!(missing_json["cache_read_input_tokens"], 500);
    assert_eq!(missing_json["output_tokens"], 100);
    assert_eq!(missing_json["complete_runs"], 0);
    assert_eq!(missing_json["uncertain_coverage"], true);
}

/// The conversation directory anchors a transcript however the path is spelled,
/// and an explicit anchor can only agree with it.
#[test]
fn antigravity_anchor_comes_from_the_resolved_conversation_directory() {
    let root = temp_dir("antigravity-anchor");
    let config = root.join("config.json");
    let transcript = antigravity_transcript(&root, "conv-a");
    let line = r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":10,"output_tokens":2}"#;
    fs::write(&transcript, format!("{line}\n")).unwrap();
    let logs = transcript.parent().unwrap();
    let inspect = |cwd: &Path, file: &str, extra: &[&str]| {
        let mut args = vec!["--json", "ingest", "inspect", "antigravity", "--file", file];
        args.extend_from_slice(extra);
        run_art(cwd, &config, &args)
    };
    let absolute = inspect(&root, transcript.to_str().unwrap(), &[]);
    assert!(absolute.status.success(), "{absolute:?}");
    let relative = inspect(logs, "transcript_full.jsonl", &[]);
    assert!(relative.status.success(), "{relative:?}");
    let events = |out: &std::process::Output| -> Value {
        serde_json::from_slice::<Value>(&out.stdout).unwrap()["events"].clone()
    };
    assert_eq!(events(&absolute), events(&relative));
    let matching = inspect(
        logs,
        "transcript_full.jsonl",
        &["--source-anchor", "conv-a"],
    );
    assert!(matching.status.success(), "{matching:?}");

    let mismatch = inspect(
        &root,
        transcript.to_str().unwrap(),
        &["--source-anchor", "conv-b"],
    );
    assert_eq!(mismatch.status.code(), Some(2), "{mismatch:?}");
    let err: Value = serde_json::from_slice(&mismatch.stderr).unwrap();
    assert_eq!(err["kind"], "validation");
    assert!(
        err["error"]
            .as_str()
            .unwrap()
            .contains("source_anchor_mismatch")
    );

    // A copy outside the layout needs, and accepts, an explicit anchor.
    let copy = root.join("copy.jsonl");
    fs::copy(&transcript, &copy).unwrap();
    let missing = inspect(&root, "copy.jsonl", &[]);
    assert_eq!(missing.status.code(), Some(2), "{missing:?}");
    let explicit = inspect(&root, "copy.jsonl", &["--source-anchor", "conv-b"]);
    assert!(explicit.status.success(), "{explicit:?}");

    // An unreadable file is a runtime error before any anchor check.
    let absent = logs.join("transcript.jsonl");
    let absent = inspect(
        &root,
        absent.to_str().unwrap(),
        &["--source-anchor", "conv-b"],
    );
    assert_eq!(absent.status.code(), Some(1), "{absent:?}");
    let _ = fs::remove_dir_all(&root);
}

fn append_event_to_run_file(
    root: &std::path::Path,
    repo: &str,
    month: &str,
    event: &agent_run_tracker::schema::EventEnvelope,
) -> Result<std::path::PathBuf, String> {
    support::declare(root, repo);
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

#[test]
fn a_db_path_that_is_not_an_art_cache_keeps_its_bytes() {
    let root = temp_dir("db-not-cache");
    let git_repo = root.join("work-repo");
    fs::create_dir_all(&git_repo).unwrap();
    init_empty_repo(&git_repo);
    let data_repo = root.join("data-repo");
    fs::create_dir_all(data_repo.join("data/v1/repos/demo")).unwrap();
    let config_path = root.join("art-config.json");
    // A Run file passed as the cache by mistake.
    let mistaken = root.join("run.jsonl");
    let bytes = br#"{"schema_version":3,"ingest_event_id":"x"}
"#;
    fs::write(&mistaken, bytes).unwrap();
    for command in [
        &["sync", "rebuild"][..],
        &["report", "task", "gh:illusion-tech/demo#1"][..],
    ] {
        let mut args = vec![
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
        ];
        args.extend_from_slice(command);
        args.extend(["--db", mistaken.to_str().unwrap()]);
        let out = run_art(&git_repo, &config_path, &args);
        assert!(!out.status.success(), "{command:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("不是 ART 创建的"),
            "{command:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(fs::read(&mistaken).unwrap(), bytes, "{command:?}");
    }
    let _ = fs::remove_dir_all(&root);
}

/// Antigravity model names reach the report whatever they are: a name that
/// is not ASCII is read whole, a registered name that ends like an effort
/// is never split, and only an unregistered name gives an effort suffix.
#[test]
fn antigravity_model_names_are_split_only_when_unregistered() {
    let root = temp_dir("antigravity-models");
    let git_repo = root.join("work-repo");
    fs::create_dir_all(&git_repo).unwrap();
    run_git(&git_repo, &["init"]);
    let data = root.join("data-repo");
    fs::create_dir_all(&data).unwrap();
    declare_datasets(&data);
    let config = root.join("art-config.json");
    let path = antigravity_transcript(&root, "conv-models");
    let step = |i: u32, model: &str| {
        format!(
            r#"{{"step_index":{i},"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:40:0{i}Z","model":"{model}","input_tokens":10,"cache_read_tokens":0,"output_tokens":1}}"#
        )
    };
    let models = [
        "通义千问",
        "vispark/vision-medium",
        "vision-medium",
        "vispark/vision-medium-high",
    ];
    let transcript: String = models
        .iter()
        .zip(0..)
        .map(|(model, i)| step(i, model) + "\n")
        .collect();
    fs::write(&path, transcript).unwrap();
    let file = path.to_str().unwrap();
    let data_arg = data.to_str().unwrap();
    let art = |args: &[&str]| -> Value {
        let mut all = vec!["--json", "--data-repo", data_arg, "--repo", "demo"];
        all.extend_from_slice(args);
        let out = run_art(&git_repo, &config, &all);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    assert_eq!(
        art(&["ingest", "inspect", "antigravity", "--file", file])["requests"],
        4
    );
    art(&[
        "run",
        "start",
        "--task",
        "gh:illusion-tech/demo#1",
        "--harness",
        "google/antigravity/desktop",
    ]);
    art(&["ingest", "antigravity", "--file", file]);
    let run_dir = data.join("data/v1/repos/demo");
    let mut lines = Vec::new();
    for entry in walk(&run_dir) {
        lines.extend(
            fs::read_to_string(entry)
                .unwrap()
                .lines()
                .map(str::to_owned),
        );
    }
    let requests: Vec<Value> = lines
        .iter()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|ev| ev["event_type"] == "request_completed")
        .collect();
    let raw: Vec<&str> = requests
        .iter()
        .map(|ev| ev["raw_model_id"].as_str().unwrap())
        .collect();
    assert_eq!(raw, models);
    assert!(
        requests
            .iter()
            .all(|ev| ev["effort"]["requested_effort"].is_null())
    );
    art(&["run", "end", "--status", "succeeded"]);
    art(&["validate"]);
    for report in [
        art(&["report", "task", "gh:illusion-tech/demo#1"]),
        art(&["report", "summary"]),
    ] {
        let text = report.to_string();
        assert!(text.contains("通义千问[unspecified]"), "{text}");
        assert!(
            text.contains("vispark/vision-medium[unspecified]\":2"),
            "{text}"
        );
        assert!(text.contains("vispark/vision-medium[high]\":1"), "{text}");
        assert!(!text.contains("vispark/vision["), "{text}");
        assert_eq!(
            report["unregistered_models"],
            serde_json::json!(["通义千问"])
        );
    }
    let _ = fs::remove_dir_all(&root);
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(walk(&path));
        } else if path.extension().is_some_and(|ext| ext == "jsonl") {
            found.push(path);
        }
    }
    found
}

/// `run_ended` carries no usage summary or cost: `art run end` writes none,
/// a preview record that states them as `null` still passes `validate` in
/// place, and any other value is rejected.
#[test]
fn run_ended_has_no_usage_summary_and_preview_nulls_stay_valid() {
    let root = temp_dir("run-ended-fields");
    init_empty_repo(&root);
    declare_datasets(&root.join("data"));
    let config = root.join("config.json");
    let art = |args: &[&str]| {
        let mut all = vec!["--data-repo", "data", "--repo", "demo", "--json"];
        all.extend_from_slice(args);
        run_art(&root, &config, &all)
    };
    let started = art(&[
        "run",
        "start",
        "--task",
        "gh:illusion-tech/demo#1",
        "--harness",
        "openai/codex/cli",
    ]);
    assert!(started.status.success(), "{started:?}");
    let started: Value = serde_json::from_slice(&started.stdout).unwrap();
    let file = PathBuf::from(started["jsonl_path"].as_str().unwrap());
    assert!(
        art(&["run", "end", "--status", "succeeded"])
            .status
            .success()
    );
    let text = fs::read_to_string(&file).unwrap();
    let end = text.lines().last().unwrap().to_owned();
    for key in ["usage_summary", "raw_usage", "cost_usd", "cost_basis"] {
        assert!(!end.contains(key), "{end}");
    }
    let rewrite = |extra: &str| {
        let line = end.replacen(r#""provenance""#, &format!(r#"{extra},"provenance""#), 1);
        fs::write(&file, text.replacen(&end, &line, 1)).unwrap();
        art(&["validate"])
    };
    let preview =
        rewrite(r#""usage_summary":null,"raw_usage":null,"cost_usd":null,"cost_basis":null"#);
    assert!(preview.status.success(), "{preview:?}");
    let report = art(&[
        "report",
        "task",
        "gh:illusion-tech/demo#1",
        "--db",
        "cache.sqlite",
    ]);
    assert!(report.status.success(), "{report:?}");
    for extra in [
        r#""usage_summary":{"input_tokens":1}"#,
        r#""cost_usd":0.5"#,
        r#""cost_basis":"estimated""#,
    ] {
        let out = rewrite(extra);
        assert!(!out.status.success(), "{extra}");
        let all = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(all.contains("已从 run_ended 移除"), "{extra}: {all}");
        // A report or a rebuild never reads past it either: the value states
        // usage that no report reads, so leaving it out would undercount.
        for args in [
            &[
                "report",
                "task",
                "gh:illusion-tech/demo#1",
                "--db",
                "fresh.sqlite",
            ][..],
            &["report", "summary", "--db", "fresh.sqlite"],
            &["sync", "rebuild", "--db", "fresh.sqlite"],
        ] {
            let _ = fs::remove_file(root.join("fresh.sqlite"));
            let out = art(args);
            assert!(!out.status.success(), "{extra} {args:?}");
            let all = format!(
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                all.contains("已从 run_ended 移除") && all.contains("第 3 行"),
                "{extra} {args:?}: {all}"
            );
        }
    }
    let _ = fs::remove_dir_all(&root);
}
