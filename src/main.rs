//! `art` (`agent-run-tracker`) CLI 入口。
//!
//! 退出码约定：
//! - `0`：成功
//! - `1`：运行时 / IO 错误
//! - `2`：参数、契约或公开脱敏校验失败

#[macro_use]
mod i18n;
mod help;
use i18n::Lang;
mod capabilities;
mod checkpoint;
#[macro_use]
mod describe;
use describe::Relations;
mod diagnostic;
mod direct;
mod hosted;
mod inspect;
mod locate;
mod preflight;
mod registry;
mod report;
mod run_defer;
mod run_draft;
mod run_end;
mod run_readiness;
mod run_registration;
mod run_restore;
mod task_fields;
mod version;

use std::borrow::Cow;
use std::cell::LazyCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::env;
use std::fs;
use std::io::{BufRead, Read};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;

use agent_run_tracker::adapters::claude_transcript::{
    Held, Pending as TranscriptPending, TranscriptFilter,
};
use agent_run_tracker::adapters::{
    antigravity, claude_code, claude_events, claude_otlp, codex, copilot_otel, copilot_session,
    mcode, opencode, zcode,
};
use agent_run_tracker::baseline::check_against_base;
use agent_run_tracker::commit_oid::{
    Checkout, OidError, object_store_redirected, resolve_commit_oid,
};
use agent_run_tracker::config::{
    ActiveRun, ActiveRunLock, InterruptedStart, UserConfig, active_runs_in_repository,
    configured_data_repo, current_head_oid, load_active_run, load_user_config, persist_producer_id,
    resolve_or_prepare_producer_id, resolve_repo_name, save_user_config,
};
use agent_run_tracker::copilot::COPILOT_SESSION;
use agent_run_tracker::copilot::watch::{self, Archive, PendingEvidence, ReadTo, Reason, Unread};
use agent_run_tracker::deferred;
use agent_run_tracker::git_dir::common_git_dir;
use agent_run_tracker::git_sync::{
    ReplayUnavailable, ReplayVerdict, git_merge_tree_replay_supported,
    map_rebased_commits_with_replay, read_git_commits, verify_rebased_replay,
    verify_rewrites_with_diagnostics,
};
use agent_run_tracker::identity::{ArtCliEvent, PublicAnchor, RecordKey};
use agent_run_tracker::layout::{repo_key, repos_dir, validate_repo_key, validate_year_month};
use agent_run_tracker::pending_state;
use agent_run_tracker::pin::{self, PinCheck};
use agent_run_tracker::publish::{
    FileStatus, GhCli, MergeMethod, PinWatch, Progress, Report as PublishReport,
    Request as PublishRequest, Unit, Via, publish_with_progress,
};
use agent_run_tracker::redaction::check_public_redaction;
use agent_run_tracker::rules::harness_violation;
use agent_run_tracker::run_id::{generate_run_id, validate_run_id};
use agent_run_tracker::schema::{
    CommitLinkRole, Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode,
    MetricScope, PrSyncRecord, Provenance, RunRole, RunStatus, SCHEMA_VERSION, TaskClosureRecord,
};
use agent_run_tracker::store::breakdown::By;
use agent_run_tracker::store::compare::Cohort;
use agent_run_tracker::store::{RunFilter, RunListRow, TelemetryDb};
use agent_run_tracker::validate::validate_data_repo;
use agent_run_tracker::work_item::{
    Datasets, dataset_violation, parse_work_item, task_linked, work_item_violation,
};
use agent_run_tracker::write::{
    CommitReport, DataRepo, RunOpen, RunRef, RunTxn, WriteError, resolve_run_file, run_has_ended,
    sync_pr_with_rewrites, write_task_closure_file,
};

#[derive(Debug)]
struct GlobalOpts {
    lang: Lang,
    data_repo: Option<PathBuf>,
    repo: Option<String>,
    json: bool,
    quiet: bool,
}

impl GlobalOpts {
    // Keep historical machine diagnostics byte-for-byte, including advice.
    fn error_message(&self, original: String, render: impl FnOnce(Lang) -> String) -> String {
        if self.json {
            original
        } else {
            render(self.lang)
        }
    }

    fn error_text(&self, key: &str, machine: &str) -> String {
        if self.json {
            machine.to_owned()
        } else {
            self.lang.text(key)
        }
    }

    fn bounds(&self, source: &str, start: &str, end: &str) -> String {
        if self.json {
            format!("{source} 请用 {start} 和 {end}")
        } else {
            msg!(
                self.lang,
                "adapter-bounds",
                source = source,
                start = start,
                end = end
            )
        }
    }
}

#[derive(Debug)]
enum CliError {
    Links(&'static str),
    Runtime(String),
    Validation(String),
    /// A failure with what was done before it, such as a publication that
    /// failed after its push. With `--json` its fields join the error.
    Detailed(WriteError, serde_json::Value),
}

impl From<String> for CliError {
    fn from(value: String) -> Self {
        Self::Runtime(value)
    }
}

impl From<WriteError> for CliError {
    fn from(err: WriteError) -> Self {
        match err {
            WriteError::Validation(message) => Self::Validation(message),
            WriteError::Runtime(message) => Self::Runtime(message),
        }
    }
}

#[derive(Parser)]
#[command(name = "art", version = version::build().short())]
struct Cli {
    // clap embeds these descriptions, group summaries and leaf descriptions
    // in the JSON error for a missing subcommand. Keep that metadata stable
    // independently of the Fluent overrides used by explicit help.
    /// 公开或本地 JSONL 数据仓根目录（覆盖用户配置与 ART_DATA_REPO）。
    #[arg(long, global = true)]
    data_repo: Option<PathBuf>,

    /// 目标业务仓库名（例如 laneflow；覆盖用户配置与 ART_REPO）。
    #[arg(long, global = true)]
    repo: Option<String>,

    /// 输出结构化 JSON，供 Agent 与脚本消费。
    #[arg(long, global = true)]
    json: bool,

    /// 仅用于 report，配合 --json 将完整报告输出为单行。
    #[arg(long = "minify")]
    minify_report: bool,

    /// 静默常规提示输出。
    #[arg(short, long, global = true)]
    quiet: bool,

    // Append after the original flags to keep clap's inherited display order.
    // Only the localized help tree advertises this new display option.
    #[arg(long, global = true, hide = true, value_parser = ["auto", "en", "zh-CN"])]
    lang: Option<String>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// 离线查询命令、参数、JSON 回执、诊断和副作用。
    #[command(add = receipt!(Offline; schema_version: integer, art_version: string, path: array, subcommands: array, arguments: array, groups: array, diagnostic: object))]
    Describe {
        #[arg(value_name = "COMMAND")]
        path: Vec<String>,
    },

    /// 只读核对目标、工作树及采集能力。
    #[command(add = receipt!(Preflight; ok: boolean, preflight_schema_version: integer,
        art_version: string, registry_version: string, decision: string, reasons: array,
        actions: array, target: object, pointer: object, checks: object, art_pin: nullable_object,
        capabilities: object, deferred: nullable_object))]
    Preflight(preflight::Query),

    #[command(add = receipt!(Config; ok: boolean, config_path: string, data_repo: string, repo: string))]
    Init {
        #[arg(long)]
        data_repo: PathBuf,
        #[arg(long, global = true, default_value = "laneflow")]
        repo: String,
        #[arg(long)]
        db: Option<PathBuf>,
    },

    #[command(add = receipt!(ReadConfig; run_id: string))]
    NewId,

    /// 离线查询或校验执行框架与模型 ID，无需配置或数据仓。
    Registry {
        #[command(subcommand)]
        action: registry::Command,
    },

    /// Run 生命周期管理（自动感知当前 Git worktree 的活动 Run）。
    Run {
        #[command(subcommand)]
        action: RunCommand,
    },

    /// 从 Harness 官方出口导入、归一化、脱敏并落盘事件。
    Ingest {
        #[command(subcommand)]
        action: Box<IngestCommand>,
    },

    /// 自动跟踪 Copilot OTel 文件并复用已冻结的公开契约。
    Copilot {
        #[command(subcommand)]
        action: CopilotCommand,
    },

    /// 与 Git / PR / 本地 SQLite 缓存同步。
    Sync {
        #[command(subcommand)]
        action: SyncCommand,
    },

    /// 质量、投入、交付速度与覆盖率统计报告。
    Report {
        /// 分区显示报告，突出状态与覆盖缺口（默认）。
        #[arg(long, global = true, conflicts_with = "json")]
        pretty: bool,
        /// 逐行显示带字段名的简洁摘要，适合 Agent 快速阅读。
        #[arg(long, global = true, conflicts_with_all = ["pretty", "json"])]
        compact: bool,
        /// 配合 --json 将完整报告输出为单行。
        #[arg(long, global = true, conflicts_with_all = ["pretty", "compact"])]
        minify: bool,
        #[command(subcommand)]
        action: ReportCommand,
    },

    #[command(add = receipt!(Validate; ok: boolean, files_checked: integer, events_checked: integer, errors: array, notices: array))]
    Validate {
        #[arg(value_name = "DATA_REPO")]
        root: Option<PathBuf>,

        #[arg(long, value_name = "REV")]
        base: Option<String>,
    },

    #[command(add = receipt!(Publish; ok: boolean, dataset: string, via: string, remote: string, dry_run: boolean, base: string, files: array, published: boolean, selection: string))]
    Publish {
        #[arg(long, value_name = "SELECTION", conflicts_with = "dry_run")]
        expect_scope: Option<String>,
        #[arg(long, value_name = "TASK_ID", conflicts_with = "run", unless = "run")]
        task: Option<String>,

        #[arg(long, value_name = "RUN_ID")]
        run: Option<String>,

        #[arg(long, value_enum)]
        via: CliVia,

        #[arg(long)]
        auto_merge: bool,

        #[arg(long, value_enum, needs = &["auto_merge"])]
        merge_method: Option<CliMergeMethod>,

        #[arg(long, default_value = "origin")]
        remote: String,

        #[arg(long)]
        base_branch: Option<String>,

        #[arg(long)]
        dry_run: bool,
    },

    /// 报告本次构建的版本、提交与来源，用于核对是否为锁定的版本。
    #[command(add = receipt!(Offline; version: string, source: string, target: string, registry_version: string))]
    Version,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliVia {
    Pr,
    Push,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliMergeMethod {
    Merge,
    Rebase,
    Squash,
}

#[derive(Clone, Copy, ValueEnum)]
enum CliRunRole {
    Implementation,
    Review,
    Research,
    Verification,
    Triage,
}

impl From<CliRunRole> for RunRole {
    fn from(value: CliRunRole) -> Self {
        match value {
            CliRunRole::Implementation => RunRole::Implementation,
            CliRunRole::Review => RunRole::Review,
            CliRunRole::Research => RunRole::Research,
            CliRunRole::Verification => RunRole::Verification,
            CliRunRole::Triage => RunRole::Triage,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliRunStatus {
    Succeeded,
    Failed,
    Cancelled,
    Aborted,
    Incomplete,
}

impl From<CliRunStatus> for RunStatus {
    fn from(value: CliRunStatus) -> Self {
        match value {
            CliRunStatus::Succeeded => RunStatus::Succeeded,
            CliRunStatus::Failed => RunStatus::Failed,
            CliRunStatus::Cancelled => RunStatus::Cancelled,
            CliRunStatus::Aborted => RunStatus::Aborted,
            CliRunStatus::Incomplete => RunStatus::Incomplete,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliCompleteness {
    Complete,
    Partial,
    Unknown,
}

impl From<CliCompleteness> for Completeness {
    fn from(value: CliCompleteness) -> Self {
        match value {
            CliCompleteness::Complete => Completeness::Complete,
            CliCompleteness::Partial => Completeness::Partial,
            CliCompleteness::Unknown => Completeness::Unknown,
        }
    }
}

#[derive(Clone, Copy, ValueEnum)]
enum CliLinkRole {
    PrimaryAuthor,
    Contributing,
}

impl From<CliLinkRole> for CommitLinkRole {
    fn from(value: CliLinkRole) -> Self {
        match value {
            CliLinkRole::PrimaryAuthor => CommitLinkRole::PrimaryAuthor,
            CliLinkRole::Contributing => CommitLinkRole::Contributing,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
enum CliAdapterKind {
    Codex,
    ClaudeCode,
    ClaudeCodeOtel,
    ClaudeCodeEvents,
    CopilotOtel,
    CopilotSession,
    Antigravity,
    Mcode,
    Zcode,
    Opencode,
}

/// An explicit destination and a precondition on the active pointer have
/// different ownership and cleanup semantics.
#[derive(clap::Args)]
struct RunSelection {
    #[arg(long)]
    run: Option<String>,
    #[arg(long, value_name = "RUN_ID", conflicts_with = "run")]
    expect_run: Option<String>,
    #[arg(long)]
    year_month: Option<String>,
}

#[derive(Subcommand)]
enum RunCommand {
    /// 在空闲 Git 工作树中写入 `run_started` 并激活新 Run，拒绝覆盖已有指针。
    #[command(add = receipt!(Start; ok: boolean, run_id: string, task_ids: array, year_month: string, started_at_ms: integer, jsonl_path: string))]
    Start {
        #[arg(long = "task", value_name = "TASK_ID")]
        task: Vec<String>,
        #[arg(long, value_enum, default_value_t = CliRunRole::Implementation)]
        role: CliRunRole,
        #[arg(long)]
        harness: String,
        #[arg(long)]
        runtime: Option<String>,
        #[arg(long, needs = &["runtime"])]
        runtime_version: Option<String>,
        #[arg(long, default_value = "unknown")]
        harness_version: String,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 查看当前 worktree 的活动 Run 上下文。
    #[command(add = receipt!(ReadRun; active: nullable_object, task_ids: nullable_array, pointer_state: string, resume_selection: nullable_string))]
    Status,

    /// 暂存未关联的 Run，保留记录并释放当前指针。
    #[command(add = describe::draft(describe::Access::Release))]
    Shelve(run_draft::Release),

    /// 在本地取消未关联的 Run，保留可恢复的记录。
    #[command(add = describe::draft(describe::Access::Release))]
    Abandon(run_draft::Release),

    /// 查看并核实当前工作树的本地草稿。
    #[command(add = receipt!(Drafts; drafts: array))]
    Drafts,

    /// 关联真实工作项，在原工作树恢复草稿。
    #[command(add = describe::draft(describe::Access::Resume))]
    Resume {
        #[arg(long, value_name = "RUN_ID")]
        run: String,
        #[arg(long, value_name = "TASK_ID")]
        task: String,
        #[arg(long)]
        expect_selection: Option<String>,
    },

    /// 预览或确认已释放工作树的交接，保留原 Run 的待收尾证据。
    #[command(add = receipt!(Handoff; ok: boolean, preview: boolean, written: integer))]
    Handoff {
        #[arg(long)]
        evidence_file: PathBuf,
        #[arg(long)]
        expect_selection: Option<String>,
    },

    /// 预览或确认历史漏记工作的追溯登记，保留活动指针。
    #[command(add = receipt!(Register; ok: boolean, preview: boolean, written: integer))]
    Backfill {
        #[arg(long)]
        evidence_file: PathBuf,
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        expect_selection: Option<String>,
    },

    /// 为当前（或指定）Run 追加关联工作项。只增不删：已关联的工作项不重复写入，Run 结束后拒绝新的关联。
    #[command(add = receipt!(Run; ok: boolean, run_id: string, task_ids: array, written: integer, skipped_duplicates: integer, path: string))]
    LinkTask {
        #[arg(long = "task", value_name = "TASK_ID", required = true)]
        task: Vec<String>,
        #[command(flatten)]
        target: RunSelection,
    },

    /// 将提交关联到当前（或指定）Run。
    #[command(add = receipt!(LinkCommit; ok: boolean, run_id: string, original_oid: string, path: string))]
    LinkCommit {
        #[arg(long)]
        oid: Option<String>,
        #[arg(long)]
        pr: Option<u64>,
        #[arg(long, value_enum, default_value_t = CliLinkRole::PrimaryAuthor)]
        role: CliLinkRole,
        #[command(flatten)]
        target: RunSelection,
    },

    /// 按原记录的起点结束 Run。隐式结束可复用已有终态并清理指针，显式 --run 保留指针。
    /// 终态只记录 Run 如何结束，不含用量或成本；token 与估算成本用 `art report task <TASK_ID>` 查看，由各 Run 的记录汇总。
    #[command(add = receipt!(End; ok: boolean, run_id: string, status: string, already_ended: boolean, path: string, ended_at_ms: integer, wall_time_ms: integer, declaration: object, coverage: nullable_object))]
    End {
        #[arg(long, value_enum)]
        status: CliRunStatus,
        #[arg(long, value_enum, default_value_t = CliCompleteness::Complete)]
        completeness: CliCompleteness,
        #[arg(long)]
        gap_reason: Option<String>,
        #[arg(long)]
        known_wait_ms: Option<u64>,
        #[command(flatten)]
        target: RunSelection,
        #[arg(long)]
        require_ready: bool,
        #[arg(long, value_name = "FILE")]
        checkpoint_source: Vec<PathBuf>,
    },

    /// 只读预检当前（或指定）Run 的收尾条件、可声明的完整度和实际测量覆盖。
    #[command(add = receipt!(Readiness; ok: boolean, run_id: string, task_ids: array, state: string,
        can_end: boolean, can_declare_complete: boolean, blockers: array, suggested_declaration: nullable_object,
        needs_confirmation: array, pending: object, tool_gaps: object, end_declaration: nullable_object,
        coverage: object, metric_coverage: object))]
    Readiness {
        #[arg(long)]
        run: Option<String>,
        #[arg(long)]
        year_month: Option<String>,
        #[arg(long, value_name = "FILE")]
        checkpoint_source: Vec<PathBuf>,
    },

    /// 只读列出本地采集检查点，不打开来源文件。
    #[command(add = receipt!(Checkpoints; ok: boolean, schema_version: integer, repo: string, checkpoints: array))]
    Checkpoints {
        #[arg(long)]
        run: Option<String>,
    },

    /// 推迟结束当前工作树的活动 Run：写下待收尾记录并释放指针，待会话停止写入后用 run finalize 收尾。
    #[command(add = receipt!(Defer; ok: boolean, run_id: string, deferred_at_ms: integer, until_ms: integer, selections: integer))]
    Defer {
        #[arg(long, value_name = "RUN_ID")]
        expect_run: Option<String>,
        #[arg(long, value_enum)]
        status: CliRunStatus,
        #[arg(long)]
        gap_reason: Option<String>,
        #[arg(long)]
        known_wait_ms: Option<u64>,
        #[arg(long)]
        until_ms: Option<i64>,
    },

    /// 按待收尾记录以 --finalize 重新导入各文件与区间，再结束 Run。
    #[command(add = receipt!(Finalize; ok: boolean, run_id: string, already_ended: boolean))]
    Finalize {
        #[arg(long)]
        run: String,
        #[arg(long)]
        allow_partial: bool,
    },

    /// 列出本仓库的待收尾记录。
    #[command(add = receipt!(ReadRun; ok: boolean, deferred: array, damaged: array))]
    Deferred,

    /// 按原身份重建一个已结束的 Run，用于从私有上游日志重新采集 ART 不再读取的旧记录。
    /// 新建 Run 文件并写入给定的 `run_started` 与 `run_ended`，不读写工作树指针；文件已存在时拒绝。
    /// 之后用 `ingest --run` 与 `run link-commit --run` 补齐请求与提交关联。
    #[command(add = receipt!(Restore; ok: boolean, run_id: string, status: string, started_at_ms: integer, ended_at_ms: integer, wall_time_ms: integer))]
    Restore {
        #[arg(long)]
        run: String,
        #[arg(long)]
        year_month: String,
        #[arg(long = "task", value_name = "TASK_ID", required = true)]
        task: Vec<String>,
        #[arg(long, value_enum)]
        role: CliRunRole,
        #[arg(long)]
        harness: String,
        #[arg(long)]
        harness_version: String,
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        base_oid: Option<String>,
        #[arg(long)]
        started_at_ms: i64,
        #[arg(long)]
        ended_at_ms: i64,
        #[arg(long, value_enum)]
        status: CliRunStatus,
        #[arg(long, value_enum, default_value_t = CliCompleteness::Complete)]
        completeness: CliCompleteness,
        #[arg(long)]
        gap_reason: Option<String>,
        #[arg(long)]
        known_wait_ms: Option<u64>,
    },

    /// 只清理已结束的活动运行指针。核对指定 ID 和原记录，不写入终态。
    #[command(add = receipt!(Clear; ok: boolean, run_id: string, status: string, already_ended: boolean))]
    ClearEnded { run_id: String },

    /// 列出历史 Run（可按 task、status 过滤）。
    #[command(add = receipt!(List; run_id: string, task_ids: array, timing: object))]
    List {
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        db: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum IngestCommand {
    /// 只读预览独立的请求清单或提供方回执。使用 --expect-selection 后才写入。
    #[command(add = receipt!(Evidence; ok: boolean, dry_run: boolean, run_id: string, selection: string, observation: object_or_array, projected_run: object))]
    Evidence(hosted::Evidence),
    /// 按连续引擎段核对同一 T3 任务的原生用量。复核后使用 --expect-selection 导入。
    #[command(add = receipt!(Timeline; ok: boolean, dry_run: boolean))]
    T3(hosted::timeline::Input),
    /// 在明确授权的本机目录中按原生会话身份只读定位日志。默认不返回路径。
    #[command(add = receipt!(Source; ok: boolean, status: string, source: string, harness_id: string, search_complete: boolean))]
    Locate(locate::Query),

    /// 查询此版本可读取的来源、参数及区间规则。只检查已登记的入口，不探测本机。
    #[command(
        after_help = "art --json ingest capabilities --harness minimax/minimax-code/desktop\nart --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex --workflow inherited-history"
    )]
    #[command(add = receipt!(Offline; ok: boolean, art_version: string, registry_version: string, harness_id: string, supported: boolean, sources: array))]
    Capabilities {
        #[arg(long)]
        harness: String,
        #[arg(long)]
        runtime: Option<String>,
        #[command(flatten)]
        workflows: capabilities::Query,
    },

    /// 自动识别 Codex Desktop 原生 JSONL 与 CLI 事件流并幂等导入。
    #[command(add = describe::import())]
    Codex {
        #[arg(long, needs = &["evidence_file"])]
        primary_source: Option<String>,
        #[command(flatten)]
        host: hosted::Import,
        #[command(flatten)]
        progress: checkpoint::Options,
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        target: RunSelection,
        #[arg(long)]
        execution_id: Option<String>,
        #[arg(long)]
        producer_id: Option<String>,
        #[arg(long, default_value = "0")]
        counter_start: String,
        #[arg(long)]
        source_anchor: Option<String>,
        #[arg(long)]
        from_ordinal: Option<u64>,
        #[arg(long)]
        to_ordinal: Option<u64>,
        #[arg(long)]
        finalize: bool,
    },

    /// 导入 Claude Code 会话转录（Desktop 与交互式终端 CLI 写入的 `~/.claude/projects/<项目>/<会话>.jsonl`）并幂等追加到对应 Run 文件。
    #[command(add = describe::import())]
    ClaudeCode {
        #[arg(long)]
        expect_selection: Option<String>,
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        target: RunSelection,
        #[arg(long)]
        producer_id: Option<String>,
        #[arg(long)]
        source_anchor: Option<String>,
        #[arg(long)]
        since_ms: Option<i64>,
        #[arg(long)]
        until_ms: Option<i64>,
        #[arg(long)]
        finalize: bool,
    },

    /// 导入 Claude Code 经 OpenTelemetry 导出的日志事件（本机 OTLP 接收端写出的 OTLP/JSON 行文件）并幂等追加到对应 Run 文件。
    #[command(add = describe::import())]
    ClaudeCodeOtel {
        #[arg(long)]
        expect_selection: Option<String>,
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        target: RunSelection,
        #[arg(long)]
        producer_id: Option<String>,
        #[arg(long)]
        source_anchor: Option<String>,
        #[arg(long)]
        since_ms: Option<i64>,
        #[arg(long)]
        until_ms: Option<i64>,
        #[arg(long)]
        finalize: bool,
    },

    /// 导入 Claude Code 云端会话（Claude 项目线程）的会话事件页（`list_events` 的返回结果，一页或多页拼成的文件）并幂等追加到对应 Run 文件。
    #[command(add = describe::import())]
    ClaudeCodeEvents {
        #[arg(long)]
        expect_selection: Option<String>,
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        target: RunSelection,
        #[arg(long)]
        producer_id: Option<String>,
        #[arg(long)]
        source_anchor: Option<String>,
        #[arg(long)]
        since_ms: Option<i64>,
        #[arg(long)]
        until_ms: Option<i64>,
    },

    /// 显式导入 GitHub Copilot 本地 OTel file exporter 的一个完整 session 文件。
    #[command(add = describe::import())]
    CopilotOtel {
        #[arg(long)]
        expect_selection: Option<String>,
        #[arg(long)]
        file: PathBuf,
        /// Copilot ownership 不从当前 active Run 推断；显式指定目标 Run。
        #[arg(long)]
        run: String,
        #[arg(long)]
        producer_id: Option<String>,
        #[arg(long)]
        year_month: Option<String>,
        /// 只导入该 source session；App 的 OTel 文件跨会话累积时使用。
        #[arg(long)]
        session: Option<String>,
    },

    /// 用既有 OTel primary 校验一个 Copilot session journal；不写计量 fact。
    #[command(add = receipt!(Reconcile; ok: boolean, dry_run: boolean, run_id: string, reconciliation: object, events_written: integer))]
    CopilotSession {
        #[arg(long)]
        file: PathBuf,
        /// 必须显式指定包含或共享该 session 公共 primary/facts 的 Run。
        #[arg(long)]
        run: String,
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 导入 Antigravity 本地转录 JSONL（`transcript_full.jsonl` / `transcript.jsonl`）并幂等追加到对应 Run 文件。
    #[command(add = describe::import())]
    Antigravity {
        #[command(flatten)]
        host: hosted::Import,
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        target: RunSelection,
        #[arg(long)]
        producer_id: Option<String>,
        #[arg(long)]
        source_anchor: Option<String>,
        #[arg(long)]
        from_step: Option<u64>,
        #[arg(long)]
        to_step: Option<u64>,
        #[arg(long)]
        since_ms: Option<i64>,
        #[arg(long)]
        until_ms: Option<i64>,
        #[arg(long, default_value_t = false)]
        finalize: bool,
    },

    /// 导入 MiniMax Code 本地会话日志（会话目录下的 `messages.jsonl`）并幂等追加到对应 Run 文件。
    #[command(add = describe::import())]
    Mcode {
        #[arg(long)]
        expect_selection: Option<String>,
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        target: RunSelection,
        #[arg(long)]
        producer_id: Option<String>,
        #[arg(long)]
        source_anchor: Option<String>,
        #[arg(long)]
        since_ms: Option<i64>,
        #[arg(long)]
        until_ms: Option<i64>,
        #[arg(long, default_value_t = false)]
        finalize: bool,
    },

    /// 导入 ZCode 本地会话库的用量表（`<data-dir>/db/db.sqlite`，只读打开）并幂等追加到对应 Run 文件。
    #[command(add = describe::import())]
    Zcode {
        #[arg(long)]
        expect_selection: Option<String>,
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        target: RunSelection,
        #[arg(long)]
        producer_id: Option<String>,
        #[arg(long)]
        source_anchor: Option<String>,
        #[arg(long)]
        since_ms: Option<i64>,
        #[arg(long)]
        until_ms: Option<i64>,
        #[arg(long, default_value_t = false)]
        finalize: bool,
    },

    /// 导入 OpenCode 本地会话库（`<data-dir>/opencode.db`，只读打开）并幂等追加到对应 Run 文件。
    #[command(add = describe::import())]
    Opencode {
        #[arg(long)]
        expect_selection: Option<String>,
        #[arg(long)]
        file: PathBuf,
        #[command(flatten)]
        target: RunSelection,
        #[arg(long)]
        producer_id: Option<String>,
        #[arg(long)]
        source_anchor: Option<String>,
        #[arg(long)]
        from_seq: Option<u64>,
        #[arg(long)]
        to_seq: Option<u64>,
        #[arg(long, default_value_t = false)]
        finalize: bool,
    },

    /// 预览所选区间的请求、模型、引擎版本、实际边界与脱敏结果，不落盘（dry-run）。
    #[command(
        after_help = "art --json ingest inspect mcode --file <PATH> --since-ms <START> --until-ms <END>"
    )]
    #[command(add = receipt!(Inspect; ok: boolean, dry_run: boolean))]
    Inspect {
        #[arg(value_enum)]
        adapter: CliAdapterKind,
        #[command(flatten)]
        progress: checkpoint::Options,
        #[arg(long, unless = "located_stdin", conflicts_with = "located_stdin")]
        file: Option<PathBuf>,
        #[command(flatten)]
        located: locate::Stdin,
        #[arg(long, needs = &["harness"], conflicts_with = "located_stdin")]
        runtime: Option<String>,
        #[arg(long, needs = &["evidence_file"])]
        agent_ref: Option<String>,
        #[arg(long, needs = &["evidence_file"])]
        primary_source: Option<String>,
        #[arg(long, needs = &["runtime"], conflicts_with_all = ["located_stdin", "turns"])]
        evidence_file: Option<PathBuf>,
        #[arg(long, needs = &["evidence_file"], conflicts_with = "primary_source")]
        receipts_only: bool,
        #[arg(long, needs = &["run"])]
        year_month: Option<String>,
        #[arg(long)]
        run: Option<String>,
        #[arg(long, conflicts_with_all = ["located_stdin", "turns", "evidence_file"])]
        session: Option<String>,
        #[arg(long)]
        execution_id: Option<String>,
        #[arg(long, default_value = INSPECT_PRODUCER)]
        producer_id: String,
        #[arg(long, default_value = "0")]
        counter_start: String,
        #[arg(long)]
        source_anchor: Option<String>,
        #[arg(long)]
        from_ordinal: Option<u64>,
        #[arg(long)]
        to_ordinal: Option<u64>,
        #[arg(long)]
        from_step: Option<u64>,
        #[arg(long)]
        to_step: Option<u64>,
        #[arg(long)]
        from_seq: Option<u64>,
        #[arg(long)]
        to_seq: Option<u64>,
        #[arg(long)]
        since_ms: Option<i64>,
        #[arg(long)]
        until_ms: Option<i64>,
        #[arg(long, default_value_t = false)]
        finalize: bool,
        #[arg(long, default_value_t = false, conflicts_with = "located_stdin")]
        turns: bool,
        #[arg(long, needs = &["turns"])]
        previous_ended_ms: Option<i64>,
    },
}

#[derive(Subcommand)]
enum CopilotCommand {
    /// 跟踪一个 Copilot OTel file exporter 文件，并显式绑定到给定 Run。
    #[command(add = receipt!(Watch; ok: boolean, run_id: string, events_written: integer, events_skipped_duplicate: integer))]
    Watch {
        /// 要跟踪的 Copilot OTel JSONL 文件。
        #[arg(long)]
        file: PathBuf,
        /// 显式目标 Run；watcher 从不根据当前 active Run 推断历史归属。
        #[arg(long)]
        run: String,
        /// 生产者实例标识；省略时按源文件沿用或新建。
        #[arg(long)]
        producer_id: Option<String>,
        /// 目标年月分桶（`YYYY-MM`）。
        #[arg(long)]
        year_month: Option<String>,
        /// 轮询间隔（毫秒）。
        #[arg(long, default_value_t = 1000)]
        interval_ms: u64,
        /// 只执行一次采集，不进入轮询。
        #[arg(long, default_value_t = false)]
        once: bool,
        /// 作为 Copilot/Claude Code hook 运行：从 stdin 读取事件 JSON，校验
        /// sessionId 后只执行一次采集。
        #[arg(long, default_value_t = false)]
        hook: bool,
    },

    /// 生成 Copilot hook 配置文件，让 sessionEnd 触发单次采集。
    #[command(add = receipt!(Hooks; ok: boolean, hook_file: string, events: array, run_id: string))]
    InstallHooks {
        /// Copilot OTel file exporter 输出路径（写入 hook 命令）。
        #[arg(long)]
        otel_file: PathBuf,
        /// hook 触发的目标 Run。
        #[arg(long)]
        run: String,
        /// 目标年月分桶（`YYYY-MM`）。
        #[arg(long)]
        year_month: Option<String>,
        /// 触发事件，可重复；默认 `sessionEnd`。
        #[arg(long = "event", default_value = "sessionEnd",
            value_parser = clap::builder::PossibleValuesParser::new(HOOK_EVENTS.iter().copied()))]
        events: Vec<String>,
        /// 写入仓库级 `.github/hooks/`（机器相关，默认写用户级）。
        #[arg(long, default_value_t = false)]
        repo_hook: bool,
        /// 显式写入路径（优先于 --repo-hook 与用户级默认）。
        #[arg(long)]
        output: Option<PathBuf>,
        /// 覆盖已有 hook 文件。
        #[arg(long, default_value_t = false)]
        force: bool,
        /// 只打印 hook JSON，不写文件。
        #[arg(long, default_value_t = false)]
        print: bool,
    },
}

#[derive(Subcommand)]
enum SyncCommand {
    /// 仅离线合并明确的修复、重试和验收关联。预览不会写入数据仓。
    #[command(add = receipt!(Links; dry_run: boolean, added: integer, duplicates: integer, preview: string, linked: object))]
    Links {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        dry_run: bool,
        #[arg(long, conflicts_with = "dry_run")]
        expect: Option<String>,
    },
    /// 对齐最终入队 PR 提交序列与合入 main 后的提交序列，写入 `prs/<bucket>/pr-<n>.json`。
    #[command(add = receipt!(SyncGit; ok: boolean, pr: integer, total_commits: integer, resolved: integer, replay: object, path: string))]
    Pr {
        #[arg(long)]
        pr: u64,
        #[arg(long)]
        git_repo: Option<PathBuf>,
        #[arg(long)]
        pr_range: String,
        #[arg(long)]
        main_range: String,
        #[arg(long, value_name = "RUN:OLD:...:FINAL")]
        rewrite: Vec<String>,
        #[arg(long, value_name = "RUN:OLD:...:FINAL")]
        drop_rewrite: Vec<String>,
        #[arg(long, value_name = "OLD", needs = &["rewrite"])]
        keep_base: Vec<String>,
        #[arg(long)]
        task: Option<String>,
        #[arg(long)]
        rework_rounds: Option<u32>,
        #[arg(long)]
        first_review_passed: Option<bool>,
    },

    /// 记录无 PR 的纯调研/评审 Task 闭环状态到 `tasks/<bucket>/task-<n>.json`。
    #[command(add = receipt!(Sync; ok: boolean, task_id: string, status: string, path: string))]
    Task {
        #[arg(long)]
        issue: u64,
        #[arg(long)]
        task: String,
        #[arg(long, default_value = "closed")]
        status: String,
        #[arg(long)]
        note: Option<String>,
    },

    /// 删除并从 JSONL 全量幂等重建本地 SQLite 索引缓存。
    #[command(add = receipt!(Cache; ok: boolean, db: string, events_ingested: integer))]
    Rebuild {
        #[arg(long)]
        db: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ReportCommand {
    /// 核对已关联的小计和依据。仅指定 Run 时展开可选请求引用。
    #[command(add = receipt!(Report; task_id: string, links: array, linked: nullable_object))]
    Links {
        task_id: String,
        #[arg(long)]
        run: Option<String>,
        #[arg(long)]
        same_clock: bool,
        #[arg(long)]
        db: Option<PathBuf>,
    },
    /// 输出单个 Task 的全景报告（质量 / 投入 / 耗时 / 覆盖率）。
    #[command(add = receipt!(TaskReport; task_id: string, total_runs: integer, metric_coverage: object, member_work: object))]
    Task {
        task_id: String,
        #[arg(long)]
        members: bool,
        #[arg(long, value_name = "TASK_ID")]
        include_task: Vec<String>,
        #[command(flatten)]
        projection: task_fields::Projection,
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 读取工作项内所有命中的 Run 明细。至少指定一个筛选条件，多条件取交集。
    #[command(group(clap::ArgGroup::new("selector")
        .args(["run", "failed_or_cancelled", "incomplete", "unmeasured"]).required(true).multiple(true)))]
    #[command(add = receipt!(Report; task_id: string, total_runs: integer, matched_runs: integer, runs: array))]
    Runs {
        task_id: String,
        #[arg(long, value_name = "RUN_ID")]
        run: Option<String>,
        #[arg(long)]
        failed_or_cancelled: bool,
        #[arg(long)]
        incomplete: bool,
        #[arg(long)]
        unmeasured: bool,
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 按维度解释单个工作项的 Token 投入、时间轴和已记录的评审返工。
    #[command(add = receipt!(Report; task_id: string, runs: integer, by: object, metric_coverage: object))]
    Breakdown {
        task_id: String,
        #[arg(long, value_enum, default_value = "role")]
        by: By,
        #[arg(long)]
        same_clock: bool,
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 对照同类工作项的验收、投入与交付时间。仅使用声明的截止快照。
    #[command(add = receipt!(Compare; scope: object, groups: array, all: object))]
    Compare {
        #[arg(long, value_name = "FILE")]
        cohort: PathBuf,
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 输出全局与按模型/档位分组的汇总统计。
    #[command(add = receipt!(Report; total_tasks: integer, total_runs: integer, request_coverage: object))]
    Summary {
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 诊断采集不完整的运行、未解析 main_oid 的提交及缺少评审返工轮次的 PR。
    #[command(add = receipt!(Doctor; metric_coverage: object, member_gaps: object, art_pin: object))]
    Doctor {
        #[arg(long)]
        db: Option<PathBuf>,
    },
}

const INSPECT_RUN: &str = "run_01kbg8m2q4r6t8v9x0z2b4d6f8";
const INSPECT_PRODUCER: &str = "inspect-proc";

fn private_registration_args() -> bool {
    env::args_os().skip_while(|arg| arg != "run").any(|arg| {
        matches!(
            arg.to_str(),
            Some("handoff" | "backfill" | "shelve" | "abandon" | "resume" | "drafts")
        )
    })
}

fn private_preflight_args() -> bool {
    if !env::args_os().skip(1).any(|arg| arg == "preflight") {
        return false;
    }
    // A dataset or directory can also be named "preflight". Keep the
    // normal diagnostic for an identifiable, unrelated command.
    match Cli::command().ignore_errors(true).try_get_matches() {
        Ok(partial) => matches!(partial.subcommand_name(), Some("preflight") | None),
        Err(_) => true,
    }
}

fn private_ingest_args() -> bool {
    let mut args = env::args_os().skip_while(|arg| arg != "ingest").skip(1);
    args.any(|arg| {
        arg == "locate"
            || arg == "t3"
            || matches!(
                arg.to_string_lossy().split('=').next(),
                Some(
                    "--located-stdin"
                        | "--sessions-root"
                        | "--evidence-file"
                        | "--receipts-only"
                        | "--pages"
                        | "--plan"
                        | "--source"
                        | "--expect-selection"
                )
            )
    })
}

// Only retry parsing on errors that could expose a private link batch. Let
// clap distinguish actual commands from values of global options. If a
// missing value swallowed either command name, keep the redacted fallback.
fn private_sync_links() -> bool {
    if !env::args_os()
        .skip(1)
        .skip_while(|arg| arg != "sync")
        .any(|arg| arg == "links")
    {
        return false;
    }
    let Ok(partial) = Cli::command().ignore_errors(true).try_get_matches() else {
        return true;
    };
    match partial.subcommand() {
        Some(("sync", args)) => matches!(args.subcommand_name(), Some("links") | None),
        Some(_) => false,
        None => true,
    }
}

// Prefer the first scoped action after report, skipping global option values.
// On malformed input an option may have swallowed the intended command.
// Keep a conservative fallback so clap still cannot quote private arguments.
fn private_report_action() -> Option<&'static str> {
    let mut value = false;
    let mut fallback = None;
    for arg in env::args_os().skip_while(|arg| arg != "report").skip(1) {
        // Keep legacy task diagnostics unless the caller opts into projection.
        if !value
            && arg == "task"
            && env::args_os().any(|arg| {
                matches!(
                    arg.to_string_lossy().split('=').next(),
                    Some("--fields" | "--limit" | "--offset")
                )
            })
        {
            return Some("task");
        }
        if let Some(action) = ["runs", "breakdown", "compare", "links"]
            .into_iter()
            .find(|&a| arg == a)
        {
            if !value {
                return Some(action);
            }
            fallback = Some(action);
        }
        value = arg == "--repo" || arg == "--data-repo" || arg == "--lang";
    }
    fallback
}

// Clap rejects duplicates at a single level, but a global option on both
// sides of a subcommand can silently override the earlier one. After a
// successful parse only the option names matter, never their values.
fn repeated_long_option(only: Option<&str>) -> bool {
    let mut seen = std::collections::HashSet::new();
    env::args_os()
        .skip(1)
        .take_while(|arg| arg != "--")
        .any(|arg| {
            let raw = arg.to_string_lossy();
            let name = raw.split('=').next().unwrap_or_default();
            let name = if name == "-q" { "--quiet" } else { name };
            name.starts_with("--")
                && name != "--include-task"
                && only.is_none_or(|option| option == name)
                && !seen.insert(name.to_owned())
        })
}

// Accept --minify before report and within its subtree without advertising it
// on unrelated commands. Validate across clap levels through the same error
// path as other argument errors, including private ingest diagnostics.
fn check_report_flags(mut cli: Cli) -> Result<Cli, clap::Error> {
    use clap::error::ErrorKind;
    let usage = |kind, message: &str, key: &'static str| {
        let mut err = clap::Error::raw(kind, message);
        err.insert(
            clap::error::ContextKind::Custom,
            clap::error::ContextValue::String(key.into()),
        );
        err
    };
    let conflict = |message: &str, key| usage(ErrorKind::ArgumentConflict, message, key);
    // Keep the private message constant even when the machine reason differs.
    let private = |kind| usage(kind, "invalid_arguments", "parse-invalid");
    if matches!(
        &cli.command,
        Commands::Run {
            action: RunCommand::Handoff { .. }
                | RunCommand::Backfill { .. }
                | RunCommand::Shelve(_)
                | RunCommand::Abandon(_)
                | RunCommand::Drafts
                | RunCommand::Resume { .. }
        } | Commands::Preflight(_)
    ) {
        if repeated_long_option(None) {
            return Err(private(ErrorKind::ArgumentConflict));
        }
        if cli
            .data_repo
            .as_ref()
            .is_some_and(|p| p.as_os_str().is_empty())
        {
            return Err(private(ErrorKind::InvalidValue));
        }
    }
    if let Commands::Report {
        minify,
        pretty,
        compact,
        action,
    } = &mut cli.command
    {
        // Validate before reading configuration or rebuilding a cache.
        let scoped = match action {
            ReportCommand::Task {
                task_id,
                db,
                projection,
                members,
                ..
            } if projection.requested() => {
                projection.check(cli.json, *members).map_err(private)?;
                Some((parse_work_item(task_id).is_err(), db, None))
            }
            ReportCommand::Runs {
                task_id, run, db, ..
            }
            | ReportCommand::Links {
                task_id, run, db, ..
            } => Some((parse_work_item(task_id).is_err(), db, run.as_deref())),
            ReportCommand::Breakdown { task_id, db, .. } => {
                Some((parse_work_item(task_id).is_err(), db, None))
            }
            ReportCommand::Compare { cohort, db } => {
                Some((cohort.as_os_str().is_empty(), db, None))
            }
            _ => None,
        };
        if let Some((invalid, db, run)) = scoped {
            if repeated_long_option(None) {
                return Err(private(ErrorKind::ArgumentConflict));
            }
            if invalid
                || run.is_some_and(|id| validate_run_id(id).is_err())
                || cli
                    .repo
                    .as_deref()
                    .is_some_and(|key| validate_repo_key(key).is_err())
                || cli
                    .data_repo
                    .as_ref()
                    .is_some_and(|p| p.as_os_str().is_empty())
                || db.as_ref().is_some_and(|p| p.as_os_str().is_empty())
            {
                return Err(private(ErrorKind::InvalidValue));
            }
        } else if (*minify || cli.minify_report) && repeated_long_option(Some("--minify")) {
            return Err(conflict("--minify 只能指定一次", "minify-repeated"));
        }
        *minify |= cli.minify_report;
        if *minify && !cli.json {
            return Err(conflict("--minify 需要 --json", "minify-json"));
        }
        if *pretty && cli.json {
            return Err(conflict("--pretty 与 --json 不能同时使用", "pretty-json"));
        }
        if *compact && (*pretty || cli.json) {
            return Err(conflict(
                "--compact 不能与 --pretty 或 --json 同时使用",
                "compact-conflict",
            ));
        }
    } else if cli.minify_report {
        return Err(conflict("--minify 仅用于 report", "minify-report"));
    }
    Ok(cli)
}

/// The process entry point. The clap-derived dispatch tree needs more stack
/// than the default main thread reserves on Windows, so the real work runs on
/// a dedicated thread with an explicit stack.
fn main() -> ExitCode {
    const STACK_BYTES: usize = 16 * 1024 * 1024;
    let Ok(handle) = std::thread::Builder::new()
        .name("art".to_owned())
        .stack_size(STACK_BYTES)
        .spawn(run)
    else {
        return ExitCode::FAILURE;
    };
    handle.join().unwrap_or(ExitCode::FAILURE)
}

fn run() -> ExitCode {
    let requested = i18n::requested(env::args_os().skip(1));
    let flag = requested.as_ref().ok().and_then(Option::as_ref);
    let lang = Lang::resolve(flag.map(|f| f.value.as_str()));
    let parse = if requested.is_err() {
        Err(clap::Error::raw(
            clap::error::ErrorKind::InvalidValue,
            "invalid --lang (auto, en, zh-CN)",
        ))
    } else {
        Cli::try_parse().and_then(check_report_flags)
    };
    let cli = match parse {
        Ok(cli) => cli,
        Err(err)
            if err.use_stderr()
                && env::args_os()
                    .take_while(|a| a != "--")
                    .any(|a| a == "--json") =>
        {
            // Check the private paths before formatting clap's error. It can
            // contain a supplied value, even when parsing never reached it.
            let protected =
                private_registration_args() || private_sync_links() || private_preflight_args();
            let ingest = !protected && private_ingest_args();
            if protected || ingest || private_report_action().is_some() {
                return diagnostic::parse(&err, "invalid_arguments", ingest);
            }
            return diagnostic::parse(&err, &help::json_error(&err, flag), false);
        }
        Err(err) if err.use_stderr() && private_preflight_args() => {
            eprintln!("invalid_arguments: art preflight --help");
            return ExitCode::from(2);
        }
        Err(err) if err.use_stderr() && private_registration_args() => {
            eprintln!("invalid_arguments: art run --help");
            return ExitCode::from(2);
        }
        Err(err) if err.use_stderr() && private_sync_links() => {
            eprintln!("invalid_arguments: art sync links --help");
            return ExitCode::from(2);
        }
        Err(err) if err.use_stderr() && private_ingest_args() => {
            eprintln!("invalid_arguments: {}", lang.text("check-ingest"));
            return ExitCode::from(2);
        }
        Err(err)
            if err.use_stderr()
                && let Some(action) = private_report_action() =>
        {
            eprintln!(
                "invalid_arguments: {}",
                msg!(lang, "check-report", action = action)
            );
            return ExitCode::from(2);
        }
        Err(err)
            if matches!(
                err.kind(),
                clap::error::ErrorKind::DisplayHelp
                    | clap::error::ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) =>
        {
            help::display(err, lang)
        }
        Err(err) if err.use_stderr() => {
            if requested.is_err() {
                eprintln!("{}", lang.text("invalid-lang"));
            } else {
                help::usage_error(&err, lang);
            }
            return ExitCode::from(2);
        }
        Err(err) => err.exit(),
    };
    let json_mode = cli.json;
    let private_error = match &cli.command {
        Commands::Sync {
            action: SyncCommand::Links { .. },
        }
        | Commands::Report {
            action: ReportCommand::Links { .. },
            ..
        } => Some("links_failed"),
        Commands::Report {
            action: ReportCommand::Runs { .. },
            ..
        } => Some("run_query_failed"),
        Commands::Report {
            action: ReportCommand::Breakdown { .. },
            ..
        } => Some("breakdown_query_failed"),
        Commands::Report {
            action: ReportCommand::Compare { .. },
            ..
        } => Some("compare_query_failed"),
        _ => None,
    };
    // This also covers failures before dispatch, such as a broken config.
    let result = execute(cli, lang).map_err(|err| match (private_error, err) {
        (_, e @ CliError::Links(_)) => e,
        (Some("compare_query_failed"), CliError::Validation(reason)) => {
            // Only these static diagnostics may cross the redaction boundary.
            let code = match reason.as_str() {
                "undeclared_dataset" => "undeclared_dataset",
                "invalid_cohort" => "invalid_cohort",
                _ => "invalid_arguments",
            };
            CliError::Validation(code.into()).coded(code)
        }
        (Some(code), _) => CliError::Runtime(code.into()).coded(code),
        (None, err) => err,
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => err.emit(lang, json_mode),
    }
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 将 Unix 毫秒时间戳转为 UTC `YYYY-MM`（无外部日期库依赖的公历换算）。
fn utc_year_month(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    // Howard Hinnant civil_from_days 算法
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}")
}

fn format_ms(ms: u64) -> String {
    if ms < 1_000 {
        format!("{ms}ms")
    } else if ms < 60_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else {
        let secs = ms / 1000;
        format!("{}m {:02}s", secs / 60, secs % 60)
    }
}

fn require_utf8_path(path: &Path, name: &str) -> Result<(), CliError> {
    if path.to_str().is_none() {
        return Err(format!("{name}路径无法表示为 UTF-8，请更换路径").into());
    }
    Ok(())
}

fn resolve_data_repo(path: Option<&Path>, cfg: &UserConfig) -> Result<PathBuf, CliError> {
    agent_run_tracker::config::resolve_data_repo(path, cfg)
        .map_err(|e| CliError::Runtime(e).coded("data_repo_required"))
}

/// Answer the queries of a report. `read` can run a second time, so it only
/// collects the answer.
fn query_records<T>(
    data_repo: &Path,
    repo: &str,
    db_opt: Option<&Path>,
    cfg: &UserConfig,
    read: impl Fn(&TelemetryDb) -> Result<T, CliError>,
) -> Result<T, CliError> {
    let repos = repos_dir(data_repo);
    let repo_dir = repos.join(repo_key(&repos, repo)?);
    if db_opt.or(cfg.default_db_path.as_deref()).is_none() {
        return TelemetryDb::query_repo_dir(&repo_dir, read).map_err(CliError::projection)?;
    }
    let mut store = query_store(db_opt, cfg)?;
    store
        .refresh_repo_dir(&repo_dir)
        .map_err(CliError::projection)?;
    read(&store)
}

fn query_store(db_opt: Option<&Path>, cfg: &UserConfig) -> Result<TelemetryDb, CliError> {
    let effective_db = db_opt
        .map(Path::to_path_buf)
        .or_else(|| cfg.default_db_path.clone());
    Ok(match effective_db {
        Some(path) => {
            // rusqlite 在 Unix 上接受原生路径，其他平台要求 UTF-8。
            #[cfg(not(unix))]
            require_utf8_path(&path, "SQLite 缓存")?;
            // 打开时只重置 ART 创建的缓存，其他文件保留原字节并报错；加载在
            // 一个事务内整体替换投影，因此无需先删除旧缓存。
            TelemetryDb::open(&path)?
        }
        None => TelemetryDb::open_in_memory()?,
    })
}

fn execute(cli: Cli, lang: Lang) -> Result<(), CliError> {
    if let Commands::Describe { path } = &cli.command {
        return describe::execute(path, lang, cli.json, cli.quiet);
    }
    let cwd = env::current_dir().map_err(|err| format!("无法获取当前工作目录: {err}"))?;
    let cfg = match &cli.command {
        Commands::Registry { .. } | Commands::Version | Commands::Preflight(_) => {
            UserConfig::default()
        }
        Commands::Ingest { action }
            if matches!(
                action.as_ref(),
                IngestCommand::Capabilities { .. }
                    | IngestCommand::Evidence(_)
                    | IngestCommand::T3(_)
                    | IngestCommand::Inspect { .. }
                    | IngestCommand::Locate(_)
            ) =>
        {
            UserConfig::default()
        }
        _ => load_user_config().map_err(|e| CliError::Runtime(e).coded("config_unavailable"))?,
    };
    let opts = GlobalOpts {
        lang,
        data_repo: cli.data_repo,
        repo: cli.repo,
        json: cli.json,
        quiet: cli.quiet,
    };

    match cli.command {
        Commands::Describe { .. } => unreachable!("handled before configuration"),
        Commands::Preflight(query) => preflight::execute(&cwd, &opts, query),
        Commands::Init {
            data_repo,
            repo,
            db,
        } => {
            let repo = repo_key(&repos_dir(&data_repo), &repo)?;
            let new_cfg = UserConfig {
                default_data_repo: Some(data_repo.clone()),
                default_repo: Some(repo.clone()),
                default_db_path: db.clone(),
            };
            let saved = save_user_config(&new_cfg)?;
            if opts.json {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "config_path": saved,
                        "data_repo": data_repo,
                        "repo": repo,
                        "db": db,
                    })
                );
            } else if !opts.quiet {
                println!("{}", msg!(lang, "initialized", path = saved.display()));
                lang.field("data-repo", 10, data_repo.display());
                lang.field("repo", 10, repo);
                if let Some(db_path) = db {
                    lang.field("db-cache", 10, db_path.display());
                }
            }
            Ok(())
        }

        Commands::NewId => {
            let id = generate_run_id()?;
            if opts.json {
                println!("{}", json!({ "run_id": id }));
            } else {
                println!("{id}");
            }
            Ok(())
        }

        Commands::Registry { action } => registry::execute(action, &opts),
        Commands::Version => version::execute(&opts),
        Commands::Run { action } => handle_run(action, &cwd, &cfg, &opts),
        Commands::Ingest { action } => handle_ingest(*action, &cwd, &cfg, &opts),
        Commands::Copilot { action } => handle_copilot(action, &cwd, &cfg, &opts),
        Commands::Sync { action } => handle_sync(action, &cwd, &cfg, &opts),
        Commands::Report {
            action,
            compact,
            minify,
            ..
        } => {
            let output = if minify {
                ReportOutput::MinifiedJson
            } else if opts.json {
                ReportOutput::Json
            } else {
                let pretty = !compact;
                ReportOutput::Text(report::Text::new(pretty, opts.lang))
            };
            handle_report(action, output, &cfg, &opts)
        }

        Commands::Publish {
            expect_scope,
            task,
            run,
            via,
            auto_merge,
            merge_method,
            remote,
            base_branch,
            dry_run,
        } => {
            let data_repo = resolve_data_repo(opts.data_repo.as_deref(), &cfg)?;
            if opts.json {
                require_utf8_path(&data_repo, "数据仓")?;
            }
            let dataset = repo_key(
                &repos_dir(&data_repo),
                &resolve_repo_name(opts.repo.as_deref(), &cfg),
            )?;
            let unit = match (task, run) {
                (Some(task), _) => Unit::Task(task),
                (None, Some(run)) => Unit::Run(run),
                (None, None) => {
                    return Err(CliError::Validation(
                        opts.error_text("publish-unit", "需要 --task 或 --run"),
                    ));
                }
            };
            let request = PublishRequest {
                root: &data_repo,
                dataset: &dataset,
                unit,
                via: match via {
                    CliVia::Pr => Via::Pr,
                    CliVia::Push => Via::Push,
                },
                auto_merge,
                merge_method: merge_method.map(|method| match method {
                    CliMergeMethod::Merge => MergeMethod::Merge,
                    CliMergeMethod::Rebase => MergeMethod::Rebase,
                    CliMergeMethod::Squash => MergeMethod::Squash,
                }),
                remote: &remote,
                base_branch: base_branch.as_deref(),
                dry_run,
            };
            // The note comes before anything is pushed; JSON carries the
            // result in the report, also in the one of a failure.
            let local = version::build().local();
            let notify = |check: &PinCheck| {
                if !opts.json && !opts.quiet {
                    print_pin_notice(check, lang);
                }
            };
            let watch = PinWatch {
                local: &local,
                notify: &notify,
            };
            let mut progress = Progress::default();
            let report = publish_with_progress(
                &request,
                &mut GhCli,
                Some(watch),
                expect_scope.as_deref(),
                &mut progress,
            )
            .map_err(|e| CliError::publication(e, &progress))?;
            if opts.json {
                let mut value = serde_json::to_value(&report)
                    .map_err(|err| format!("序列化发布结果失败: {err}"))?;
                value["ok"] = json!(true);
                println!("{value}");
            } else if !opts.quiet {
                render_publish(&report, lang);
            }
            Ok(())
        }

        Commands::Validate { root, base } => {
            let explicit = root.as_deref().or(opts.data_repo.as_deref());
            let target = configured_data_repo(explicit, &cfg).unwrap_or_else(|| PathBuf::from("."));
            let mut report = validate_data_repo(&target)
                .map_err(|e| CliError::Runtime(e).coded("validation_unavailable"))?;
            // The baseline check runs even when the full validation found
            // errors, so that every violation is listed at once.
            let base_oid = match base.as_deref() {
                Some(rev) => {
                    let check = check_against_base(&target, rev)
                        .map_err(|e| CliError::Runtime(e).coded("baseline_unavailable"))?;
                    report.errors.extend(check.violations);
                    Some(check.base_oid)
                }
                None => None,
            };
            let json_report = |ok: bool| {
                let mut value = json!({
                    "ok": ok,
                    "files_checked": report.files_checked,
                    "events_checked": report.events_checked,
                    "errors": report.errors,
                    "notices": report.notices,
                });
                if let Some(oid) = &base_oid {
                    value["base"] = json!(oid);
                }
                value
            };
            if report.errors.is_empty() {
                if opts.json {
                    println!("{}", json_report(true));
                } else if !opts.quiet {
                    for notice in &report.notices {
                        eprintln!("{}", msg!(lang, "notice", notice = lang.diagnostic(notice)));
                    }
                    let result = msg!(
                        lang,
                        "validated",
                        files = report.files_checked,
                        events = report.events_checked
                    );
                    if let Some(oid) = &base_oid {
                        println!(
                            "{}",
                            msg!(lang, "validated-base", result = result, oid = oid)
                        );
                    } else {
                        println!("{result}");
                    }
                }
                Ok(())
            } else {
                if opts.json {
                    println!("{}", json_report(false));
                } else {
                    for notice in &report.notices {
                        eprintln!("{}", msg!(lang, "notice", notice = lang.diagnostic(notice)));
                    }
                    for err in &report.errors {
                        eprintln!("- {}", lang.diagnostic(err));
                    }
                }
                let count = report.errors.len();
                Err(CliError::Validation(if opts.json {
                    format!("校验失败：共 {count} 项违规")
                } else {
                    msg!(lang, "validation-count", count = count)
                }).details(json!({
                    "code":"validation_failed",
                    "violation_codes":report.errors.iter().filter_map(|e| diagnostic::rule(e)).collect::<BTreeSet<_>>(),
                    "stdout":"receipt",
                })))
            }
        }
    }
}

/// 两个目录可能位于不同文件系统。先写新记录，最后发布指针。
/// 发布失败时仍持有两把锁，只撤回本次新建的 JSONL。
/// Check that the data repository at `root` declares dataset `repo`, and
/// that each of `task_ids` is one of its work items, as the writer and
/// `validate` do. A write without a work item still needs the declaration.
fn check_dataset(root: &Path, repo: &str, task_ids: &[String]) -> Result<(), CliError> {
    let datasets = Datasets::load(root).map_err(CliError::Validation)?;
    let violation = dataset_violation(datasets.as_ref(), repo).or_else(|| {
        task_ids
            .iter()
            .find_map(|task| work_item_violation(datasets.as_ref(), repo, task))
    });
    match violation {
        Some(violation) => Err(CliError::Validation(violation.to_string()).coded(violation.code)),
        None => Ok(()),
    }
}

/// Work item IDs from the command line, each checked and once, in order.
fn work_item_ids(tasks: Vec<String>) -> Result<Vec<String>, CliError> {
    let mut ids: Vec<String> = Vec::with_capacity(tasks.len());
    for task in tasks {
        parse_work_item(&task).map_err(CliError::invalid_work_item)?;
        if !ids.contains(&task) {
            ids.push(task);
        }
    }
    Ok(ids)
}

fn opening(
    active: &ActiveRun,
    tasks: &[String],
    base_oid: Option<String>,
    parent: Option<String>,
) -> Vec<EventEnvelope> {
    let run_id = &active.run_id;
    let started_at_ms = active.started_at_ms;
    let event = EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: RecordKey::ArtCli {
            run: run_id.clone(),
            event: ArtCliEvent::RunStarted,
        }
        .encode(),
        native_event_id: None,
        run_id: run_id.clone(),
        recorded_at_ms: Some(started_at_ms),
        payload: EventPayload::RunStarted {
            parent_run_id: parent,
            role: active.role,
            harness_id: active.harness_id.clone(),
            harness_version: active.harness_version.clone(),
            base_oid,
            service_tier: None,
            started_at_ms,
            provenance: Provenance {
                source: "art_cli".to_string(),
                producer_instance_id: run_id.clone(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: MetricScope::RunSelf,
                completeness: Completeness::Complete,
                gap_reason: None,
                adapter_version: env!("CARGO_PKG_VERSION").to_string(),
            },
        },
    };

    let mut events = vec![event];
    if let Some(root) = &active.declared_root_runtime {
        let fact = agent_run_tracker::schema::ExecutionFact::RootRuntimeDeclared(root.clone());
        events.push(fact.event(run_id, started_at_ms));
    }
    events.extend(tasks.iter().map(|task| task_linked(run_id, task)));
    events
}

fn check_draft_pointer(root: &Path, run_id: &str) -> Result<(), &'static str> {
    match agent_run_tracker::write::drafts::ensure_writable(root, run_id) {
        Ok(()) => Ok(()),
        Err(err) if err.message() == "run_is_draft" => Err("draft_pending"),
        Err(_) => Err("pointer_unverified"),
    }
}

fn pointer_state(active: &ActiveRun) -> &'static str {
    if let Err(reason) = check_draft_pointer(&active.data_repo, &active.run_id) {
        return if reason == "draft_pending" {
            reason
        } else {
            "unverified"
        };
    }
    let Ok(contents) = resolve_run_file(
        &active.data_repo,
        &active.repo,
        &active.year_month,
        &active.run_id,
    )
    .and_then(|path| fs::read_to_string(path).map_err(|e| e.to_string())) else {
        return "unverified";
    };
    let Ok(events) = contents
        .lines()
        .filter(|s| !s.trim().is_empty())
        .map(serde_json::from_str::<EventEnvelope>)
        .collect::<Result<Vec<_>, _>>()
    else {
        return "unverified";
    };
    if events.iter().any(|e| e.run_id != active.run_id)
        || !matches!(events.first().map(|e|&e.payload),
        Some(EventPayload::RunStarted{started_at_ms,role,harness_id,harness_version,..}) if *started_at_ms == active.started_at_ms && *role == active.role && *harness_id == active.harness_id && *harness_version == active.harness_version)
    {
        "unverified"
    } else if events
        .iter()
        .any(|e| matches!(e.payload, EventPayload::RunEnded { .. }))
    {
        "ended_pending_cleanup"
    } else {
        "active"
    }
}

/// The work items that the Run file at `path` links, in file order.
fn linked_tasks(path: &Path) -> Result<Vec<String>, CliError> {
    let text = fs::read_to_string(path)
        .map_err(|err| CliError::Runtime(format!("读取 {} 失败: {err}", path.display())))?;
    Ok(text
        .lines()
        .filter_map(|line| serde_json::from_str::<EventEnvelope>(line).ok())
        .filter_map(|event| match event.payload {
            EventPayload::TaskLinked { task_id } => Some(task_id),
            _ => None,
        })
        .collect())
}

/// What to do with a Run that a killed `art run start` left without a pointer.
fn interrupted_start_text(lang: Lang, found: &InterruptedStart) -> String {
    if let Some(reason) = &found.unverified {
        return msg!(
            lang,
            "interrupted-start-unverified",
            id = found.run_id,
            month = found.year_month,
            path = found.jsonl_path.display(),
            reason = lang.diagnostic(reason)
        );
    }
    msg!(
        lang,
        "interrupted-start",
        id = found.run_id,
        month = found.year_month,
        path = found.jsonl_path.display()
    )
}

/// Add an interrupted start to the JSON of a failure. The lock file that
/// named it is gone when the command ends, so this is its last report.
fn with_interrupted_start(err: CliError, found: &InterruptedStart) -> CliError {
    err.details(json!({ "interrupted_start": found }))
}

/// The error of a command that needs the active Run of an idle worktree.
fn no_current_run(cli: &GlobalOpts, tree: &ActiveRunLock, expected: Option<&str>) -> CliError {
    let error = if expected.is_some() && cli.json {
        "no_active_run".into()
    } else {
        cli.error_text(
            "no-current-run",
            "当前工作树没有活动 Run，请用 art run status 核对",
        )
    };
    match tree.interrupted_start() {
        Some(found) if cli.json => with_interrupted_start(error.into(), &found),
        Some(found) => format!("{error} {}", interrupted_start_text(cli.lang, &found)).into(),
        None => CliError::Runtime(error),
    }
    .coded("no_active_run")
}

fn active_error(code: &'static str) -> CliError {
    CliError::Runtime(code.into()).coded(code)
}

/// Keep the lock from the identity check through the last side effect.
/// In particular, a prepared handoff still names the old Run in the pointer.
fn lock_active_run(
    cwd: &Path,
    cli: &GlobalOpts,
    expected: Option<&str>,
) -> Result<(ActiveRunLock, ActiveRun), CliError> {
    if let Some(id) = expected {
        validate_run_id(id).map_err(|_| {
            CliError::Validation("invalid_expected_run".into()).coded("invalid_expected_run")
        })?;
    }
    let tree = ActiveRunLock::acquire(cwd)?;
    let missing = || no_current_run(cli, &tree, expected);
    let active = if let Some(id) = expected {
        let state = tree.state()?.ok_or_else(missing)?;
        if state.pending_handoff.is_some() {
            return Err(active_error("handoff_pending"));
        }
        if state.active.run_id != id {
            return Err(active_error("active_run_mismatch"));
        }
        state.active
    } else {
        tree.load()?.ok_or_else(missing)?
    };
    Ok((tree, active))
}

fn persist_run_start(
    cli: &GlobalOpts,
    worktree: &ActiveRunLock,
    active: &ActiveRun,
    events: &[EventEnvelope],
) -> Result<(PathBuf, PathBuf), CliError> {
    worktree.announce(active)?;
    let repo = DataRepo::new(&active.data_repo);
    let mut txn = repo.begin(
        RunRef {
            repo: &active.repo,
            month: &active.year_month,
            run_id: &active.run_id,
        },
        RunOpen::Create,
    )?;
    txn.stage(events)?;
    // 提交后仍持有数据仓与 Run 的锁，直到指针发布或撤回完成。
    let committed = txn.commit()?;
    let record = committed.report();
    match worktree.activate(active) {
        Ok(pointer) => Ok((record.path.clone(), pointer)),
        Err(err) => {
            let rollback = fs::remove_file(&record.path);
            let rolled_back = rollback.is_ok();
            let recovery = match rollback {
                Ok(()) => cli.error_text(
                    "rolled-back",
                    "已撤回本次新记录。修复指针写入问题并确认工作树空闲后再启动",
                ),
                Err(cleanup) => cli.error_message(
                    format!(
                        "无法撤回 {} ({cleanup})。保留该记录并核对原始起点，勿重复启动或强行结束",
                        record.path.display()
                    ),
                    |lang| {
                        msg!(
                            lang,
                            "failed-rollback",
                            path = record.path.display(),
                            reason = cleanup
                        )
                    },
                ),
            };
            Err(CliError::Runtime(cli.error_message(
                format!(
                    "未激活 {}: {err}。请用 `art run status` 核对归属。{recovery}",
                    active.run_id
                ),
                |lang| {
                    msg!(
                        lang,
                        "failed-activate",
                        id = active.run_id,
                        reason = lang.diagnostic(&err),
                        recovery = recovery
                    )
                },
            ))
            .details(json!({
                "code":"activation_failed", "run_id":active.run_id,
                "outcome":if rolled_back {"failed"} else {"partial"},
                "steps":{"run_start":"completed","activation":"failed",
                    "rollback":if rolled_back {"completed"} else {"failed"}}
            })))
        }
    }
}

fn handle_run(
    action: RunCommand,
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    match action {
        RunCommand::Start {
            task,
            role,
            harness,
            runtime,
            runtime_version,
            harness_version,
            parent,
            year_month,
        } => {
            if let Some(violation) = harness_violation(&harness) {
                return Err(CliError::Validation(violation.to_string()));
            }
            if let Some(id) = &runtime {
                capabilities::check_runtime(id, cli)?;
            }
            if runtime_version
                .as_deref()
                .is_some_and(|v| !agent_run_tracker::adapters::preview::valid_version(v))
            {
                return Err(CliError::Validation(cli.error_text(
                    "invalid-runtime-version",
                    "引擎版本须为三段数字，未知时省略 (invalid_runtime_version)",
                )));
            }
            let declared_root_runtime =
                runtime.map(|runtime_id| agent_run_tracker::schema::RootRuntime {
                    runtime_id,
                    runtime_version,
                });
            let tasks = work_item_ids(task)?;
            if let Some(ref p) = parent {
                validate_run_id(p).map_err(CliError::invalid_run_id)?;
            }
            if let Some(month) = &year_month {
                validate_year_month(month).map_err(CliError::invalid_month)?;
            }
            let worktree = ActiveRunLock::acquire(cwd)?;
            if let Err(err) = worktree.require_idle() {
                let state = worktree
                    .state()
                    .ok()
                    .flatten()
                    .as_ref()
                    .map_or("unverified", |s| {
                        if s.pending_handoff.is_some() {
                            "handoff_pending"
                        } else {
                            pointer_state(&s.active)
                        }
                    });
                return Err(CliError::Detailed(
                    WriteError::Runtime(err),
                    json!({"pointer_state":state, "code":"active_run_exists"}),
                ));
            }
            // Read before this start announces its own Run in the lock file, and
            // told even if it fails, because the lock is released either way.
            let interrupted = worktree.interrupted_start();
            if let Some(found) = interrupted.as_ref().filter(|_| !cli.json) {
                let notice = interrupted_start_text(cli.lang, found);
                eprintln!("{}", msg!(cli.lang, "notice", notice = notice));
            }
            let start = || -> Result<(), CliError> {
                let requested =
                    run_data_root(cwd, &resolve_data_repo(cli.data_repo.as_deref(), cfg)?)?;
                let repo = repo_key(
                    &repos_dir(&requested),
                    &resolve_repo_name(cli.repo.as_deref(), cfg),
                )?;
                // Refuse an unusable path, an undeclared dataset or a work item
                // before anything is created.
                check_start_root(&requested)?;
                check_dataset(&requested, &repo, &tasks)?;
                let data_repo = prepare_start_root(&requested)?;
                let run_id = generate_run_id()?;
                let started_at_ms = now_ms();
                let ym = year_month.unwrap_or_else(|| utc_year_month(started_at_ms));
                let base_oid = current_head_oid(cwd);
                let run_role: RunRole = role.into();

                let active = ActiveRun {
                    run_id: run_id.clone(),
                    role: run_role,
                    harness_id: harness.clone(),
                    harness_version,
                    declared_root_runtime: declared_root_runtime.clone(),
                    started_at_ms,
                    year_month: ym,
                    repo,
                    data_repo,
                };
                let events = opening(&active, &tasks, base_oid.clone(), parent);
                // Told before the Run is written; it never stops the start.
                let pin = pin::check_remote_head(&active.data_repo, &version::build().local());
                if !cli.json && !cli.quiet {
                    print_pin_notice(&pin, cli.lang);
                }
                let (jsonl_path, ctx_path) = persist_run_start(cli, &worktree, &active, &events)?;

                if cli.json {
                    let mut value = json!({
                        "ok": true,
                        "run_id": run_id,
                        "task_ids": tasks,
                        "registered_at_ms": started_at_ms,
                        "started_at_ms": started_at_ms,
                        "year_month": active.year_month,
                        "base_oid": base_oid,
                        "jsonl_path": jsonl_path,
                        "trailer": format!("Agent-Run: {run_id}"),
                    });
                    if let Some(root) = &declared_root_runtime {
                        value["declared_root_runtime"] = json!(root);
                    }
                    if pin.needs_notice() {
                        value["art_pin"] = json!(pin);
                    }
                    if let Some(found) = &interrupted {
                        value["interrupted_start"] = json!(found);
                    }
                    println!("{value}");
                } else if !cli.quiet {
                    println!("{}", msg!(cli.lang, "started", run = run_id));
                    for task in &tasks {
                        cli.lang.field("task", 9, task);
                    }
                    if tasks.is_empty() {
                        cli.lang.field("task", 9, cli.lang.text("no-task"));
                    }
                    cli.lang.field("harness", 9, harness);
                    if let Some(root) = &declared_root_runtime {
                        cli.lang.field("declared-root-runtime", 9, &root.runtime_id);
                    }
                    if let Some(ref oid) = base_oid {
                        cli.lang.field("base-oid", 9, oid);
                    }
                    cli.lang.field("context", 9, ctx_path.display());
                    cli.lang
                        .field("trailer", 9, format_args!("Agent-Run: {run_id}"));
                }
                Ok(())
            };
            start().map_err(|err| match (&interrupted, cli.json) {
                (Some(found), true) => with_interrupted_start(err, found),
                _ => err,
            })
        }

        RunCommand::Backfill {
            evidence_file,
            file,
            expect_selection,
        } => run_registration::backfill::register(
            cwd,
            cli,
            &evidence_file,
            &file,
            expect_selection.as_deref(),
        ),
        RunCommand::Handoff {
            evidence_file,
            expect_selection,
        } => run_registration::handoff(cwd, cli, &evidence_file, expect_selection.as_deref()),
        RunCommand::Shelve(args) => {
            run_draft::release(cwd, cli, args, run_draft::Disposition::Shelved)
        }
        RunCommand::Abandon(args) => {
            run_draft::release(cwd, cli, args, run_draft::Disposition::Abandoned)
        }
        RunCommand::Drafts => run_draft::list(cwd, cli),
        RunCommand::Resume {
            run,
            task,
            expect_selection,
        } => run_draft::resume(cwd, cli, &run, &task, expect_selection.as_deref()),
        RunCommand::Status => {
            let state = agent_run_tracker::config::active_state(cwd)?;
            let pending = state.as_ref().and_then(|s| s.pending_handoff.as_ref());
            let active = state.as_ref().map(|s| &s.active);
            // The work items come from the Run file; none when it cannot be read.
            let tasks = active.as_ref().and_then(|a| {
                resolve_run_file(&a.data_repo, &a.repo, &a.year_month, &a.run_id)
                    .ok()
                    .and_then(|path| linked_tasks(&path).ok())
            });
            if cli.json {
                println!(
                    "{}",
                    json!({ "active": active, "task_ids": tasks, "pointer_state":if pending.is_some(){"handoff_pending"}else{active.map_or("idle",pointer_state)}, "resume_selection":pending.and_then(|v|v.get("selection")).and_then(|v|v.as_str()) })
                );
            } else if let Some(a) = active {
                let elapsed = u64::try_from((now_ms() - a.started_at_ms).max(0)).unwrap_or(0);
                println!(
                    "{}: {}",
                    i18n::padded(&cli.lang.text("active-run"), 11, false),
                    a.run_id
                );
                match tasks.as_deref() {
                    Some([]) => cli.lang.field("tasks", 9, cli.lang.text("no-task")),
                    Some(tasks) => cli.lang.field("tasks", 9, tasks.join(", ")),
                    None => cli.lang.field("tasks", 9, cli.lang.text("task-unreadable")),
                }
                if let Some(ticket) = pending {
                    cli.lang.field(
                        "handoff-pending",
                        9,
                        ticket["selection"].as_str().unwrap_or("-"),
                    );
                }
                if pending.is_none() && pointer_state(a) == "draft_pending" {
                    println!("{}", cli.lang.text("draft-pending"));
                }
                cli.lang.field("harness", 9, &a.harness_id);
                if let Some(root) = &a.declared_root_runtime {
                    cli.lang.field("declared-root-runtime", 9, &root.runtime_id);
                }
                cli.lang.field("elapsed", 9, format_ms(elapsed));
                cli.lang
                    .field("trailer", 9, format_args!("Agent-Run: {}", a.run_id));
            } else {
                println!("{}", cli.lang.text("no-active"));
            }
            Ok(())
        }

        RunCommand::LinkTask { task, target } => {
            let tasks = work_item_ids(task)?;
            let target = target.resolve(cwd, cfg, cli)?;
            if cli.json {
                require_utf8_path(&target.root, "数据仓")?;
            }
            check_dataset(&target.root, &target.repo, &tasks)?;
            let events: Vec<EventEnvelope> = tasks
                .iter()
                .map(|task| task_linked(&target.id, task))
                .collect();
            let report = target.append(&events, || Ok(()))?;
            let linked = linked_tasks(&report.path).map_err(|e| {
                e.partial(
                    "link_readback_failed",
                    json!({"link_task":"completed","readback":"failed"}),
                )
                .details(json!({"written":report.written,"run_id":target.id}))
            })?;
            if cli.json {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "run_id": target.id,
                        "task_ids": linked,
                        "written": report.written,
                        "skipped_duplicates": report.skipped_duplicates,
                        "path": report.path,
                    })
                );
            } else if !cli.quiet {
                println!(
                    "{}",
                    msg!(
                        cli.lang,
                        "linked-task",
                        tasks = tasks.join(", "),
                        run = target.id
                    )
                );
                cli.lang.field("tasks", 9, linked.join(", "));
            }
            Ok(())
        }

        RunCommand::LinkCommit {
            oid,
            pr,
            role,
            target,
        } => {
            let target = target.resolve(cwd, cfg, cli)?;
            if cli.json {
                require_utf8_path(&target.root, "数据仓")?;
            }
            let run_id = &target.id;
            // A link names its commit in full: `sync pr` maps full OIDs and
            // the cache backfills a link by exact match. Only Git that reads
            // the object database of an open Run may expand an abbreviation;
            // shared history proves no identity.
            let mut expanded = None;
            let original_oid = match oid {
                Some(input) => {
                    let checkout = target.checkout(cwd);
                    let oid = resolve_commit_oid(cwd, &input, checkout)
                        .map_err(|err| oid_error(&input, run_id, err))?;
                    if oid != input.to_ascii_lowercase() {
                        expanded = Some(input);
                    }
                    oid
                }
                None => current_head_oid(cwd).ok_or_else(|| {
                    CliError::Runtime(cli.error_text("no-oid", "无法确定提交 OID：请传入 --oid"))
                })?,
            };
            let ts = now_ms();
            let event = EventEnvelope {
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
                recorded_at_ms: Some(ts),
                payload: EventPayload::CommitLinked {
                    original_oid: original_oid.clone(),
                    main_oid: None,
                    pr_number: pr,
                    link_role: role.into(),
                    unresolved_reason: None,
                },
            };
            let path = target
                .append_with(
                    |txn| match &expanded {
                        // The Run may have ended since it was read.
                        Some(input) if !run_is_open(txn.contents(), run_id) => Err(oid_error(
                            input,
                            run_id,
                            OidError::AbbreviatedUnconfirmedRepository,
                        )),
                        _ => Ok(Cow::Owned(vec![event])),
                    },
                    || Ok(()),
                    || {},
                )?
                .path;
            if cli.json {
                println!(
                    "{}",
                    json!({ "ok": true, "run_id": run_id, "original_oid": original_oid, "path": path })
                );
            } else if !cli.quiet {
                println!(
                    "{}",
                    msg!(cli.lang, "linked-commit", oid = original_oid, run = run_id)
                );
            }
            Ok(())
        }

        RunCommand::End {
            status,
            completeness,
            gap_reason,
            known_wait_ms,
            target,
            require_ready,
            checkpoint_source,
        } => {
            let outcome = run_end::Outcome {
                status: status.into(),
                completeness: completeness.into(),
                gap_reason,
                known_wait_ms,
                checkpoint_source,
            };
            // The arguments alone decide this, before any Run is resolved.
            if pending_state::names_uncollected_tail(outcome.gap_reason.as_deref())
                && outcome.completeness != Completeness::Partial
            {
                return Err(CliError::Validation(
                    "uncollected_tail 只能与 --completeness partial 一起声明 (uncollected_tail_not_partial)"
                        .to_owned(),
                ));
            }
            if let Some(id) = target.run {
                run_end::explicit(cwd, cfg, cli, id, target.year_month, outcome, require_ready)
            } else {
                run_end::active(
                    cwd,
                    cli,
                    target.expect_run.as_deref(),
                    run_end::Action::Finish(outcome, target.year_month, require_ready),
                )
            }
        }

        RunCommand::Readiness {
            run,
            year_month,
            checkpoint_source,
        } => run_readiness::show(cwd, cfg, cli, run, year_month, &checkpoint_source),
        RunCommand::Checkpoints { run } => checkpoint::list(cfg, cli, run.as_deref()),

        RunCommand::Restore {
            run,
            year_month,
            task,
            role,
            harness,
            harness_version,
            parent,
            base_oid,
            started_at_ms,
            ended_at_ms,
            status,
            completeness,
            gap_reason,
            known_wait_ms,
        } => run_restore::restore(
            cwd,
            cfg,
            cli,
            run_restore::Identity {
                run_id: run,
                year_month,
                task_ids: work_item_ids(task)?,
                role: role.into(),
                harness_id: harness,
                harness_version,
                parent_run_id: parent,
                base_oid,
                started_at_ms,
            },
            run_end::Outcome {
                status: status.into(),
                completeness: completeness.into(),
                gap_reason,
                known_wait_ms,
                checkpoint_source: Vec::new(),
            },
            ended_at_ms,
        ),

        RunCommand::Defer {
            expect_run,
            status,
            gap_reason,
            known_wait_ms,
            until_ms,
        } => run_defer::defer(
            cwd,
            cli,
            expect_run.as_deref(),
            run_defer::Plan {
                status: status.into(),
                gap_reason,
                known_wait_ms,
                until_ms,
            },
        ),

        RunCommand::Finalize { run, allow_partial } => {
            run_defer::finalize(cwd, cli, &run, allow_partial)
        }

        RunCommand::Deferred => run_defer::list(cwd, cli),

        RunCommand::ClearEnded { run_id } => {
            run_end::active(cwd, cli, None, run_end::Action::ClearEnded(run_id))
        }

        RunCommand::List { task, status, db } => {
            if let Some(task) = &task {
                parse_work_item(task).map_err(CliError::invalid_work_item)?;
            }
            let data_repo = resolve_data_repo(cli.data_repo.as_deref(), cfg)?;
            let repo = resolve_repo_name(cli.repo.as_deref(), cfg);
            let rows = query_records(&data_repo, &repo, db.as_deref(), cfg, |store| {
                Ok(store.list_runs(task.as_deref(), status.as_deref())?)
            })?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?
                );
            } else {
                render_run_table(&rows, cli.lang);
            }
            Ok(())
        }
    }
}

struct RunTarget {
    id: String,
    month: String,
    root: PathBuf,
    repo: String,
    active: Option<ActiveTarget>,
}

struct ActiveTarget {
    run: ActiveRun,
    // Only --expect-run serializes appends with pointer changes. Ordinary
    // imports can still read different logs concurrently in one worktree.
    guard: Option<ActiveRunLock>,
}

impl RunTarget {
    /// Whether Git in `cwd` may expand an abbreviation for this target: a
    /// worktree of the repository that contains `cwd`, this one or a linked
    /// worktree, holds an active pointer to this very target (Run, dataset,
    /// month and data repository), the target's Run file holds an open Run,
    /// and no environment variable points Git at another repository or
    /// object database than the one on disk whose pointers were read. A
    /// pointer stays after an explicit `run end --run`, and names only its
    /// own data repository, so it alone proves neither.
    fn checkout(&self, cwd: &Path) -> Checkout {
        let tied = self.active.is_some()
            || active_runs_in_repository(cwd, &self.id)
                .iter()
                .any(|active| self.is_target_of(cwd, active));
        if tied && !object_store_redirected() && self.is_open() {
            Checkout::OfRun
        } else {
            Checkout::Unconfirmed
        }
    }

    /// Whether the active pointer `active` names this target.
    fn is_target_of(&self, cwd: &Path, active: &ActiveRun) -> bool {
        active.run_id == self.id
            && active.repo == self.repo
            && active.year_month == self.month
            && canonical_root(&cwd.join(&active.data_repo))
                .is_ok_and(|saved| canonical_root(&self.root).is_ok_and(|root| root == saved))
    }

    /// Whether the target's Run file holds an open Run. A file that is
    /// missing or cannot be read holds none. Records are only appended, so
    /// it is read without the write lock and checked again under it.
    fn is_open(&self) -> bool {
        resolve_run_file(&self.root, &self.repo, &self.month, &self.id)
            .ok()
            .and_then(|path| fs::read_to_string(path).ok())
            .is_some_and(|contents| run_is_open(&contents, &self.id))
    }

    /// 输入日志可能读取很久。读取后才开启写入事务，并在事务内核验起点、预检和提交。
    fn append(
        &self,
        events: &[EventEnvelope],
        before_commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<CommitReport, CliError> {
        self.append_with(|_| Ok(Cow::Borrowed(events)), before_commit, || {})
    }

    /// Look only at the lifecycle header. The transaction rechecks the
    /// complete file under its lock before accepting any measurement.
    fn is_hosted(&self) -> Result<bool, CliError> {
        if let Some(active) = &self.active {
            return Ok(active.run.harness_id == capabilities::T3);
        }
        let path = resolve_run_file(&self.root, &self.repo, &self.month, &self.id)?;
        let file = match fs::File::open(&path) {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(err) => return Err(format!("读取 {} 失败: {err}", path.display()).into()),
        };
        for line in std::io::BufReader::new(file).lines() {
            let line = line.map_err(|err| CliError::Runtime(err.to_string()))?;
            if !line.trim().is_empty() {
                return Ok(
                    serde_json::from_str::<EventEnvelope>(&line).is_ok_and(|event| {
                        matches!(event.payload, EventPayload::RunStarted { harness_id, .. }
                        if harness_id == capabilities::T3)
                    }),
                );
            }
        }
        Ok(false)
    }

    /// The content of the Run file now, empty for a Run without a file yet.
    fn contents(&self) -> Result<String, CliError> {
        let path = resolve_run_file(&self.root, &self.repo, &self.month, &self.id)?;
        match fs::read_to_string(&path) {
            Ok(contents) => Ok(contents),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
            Err(err) => Err(format!("读取 {} 失败: {err}", path.display()).into()),
        }
    }

    /// The Copilot records in the Run file now, by `ingest_event_id`. A line
    /// that is no record is left for the transaction to refuse.
    fn copilot_records(&self) -> Result<HashMap<String, EventEnvelope>, CliError> {
        Ok(Self::copilot_records_in(&self.contents()?))
    }

    fn copilot_records_in(contents: &str) -> HashMap<String, EventEnvelope> {
        contents
            .lines()
            .filter(|line| line.contains(COPILOT_SESSION))
            .filter_map(|line| serde_json::from_str::<EventEnvelope>(line).ok())
            .map(|event| (event.ingest_event_id.clone(), event))
            .collect()
    }

    /// `prepare` 在事务内读取目标 Run 与同一来源的其他 Run，再决定待写批次。
    /// `after_commit` runs once the records are written, before the Run's
    /// write lock is released.
    fn append_with<'a>(
        &self,
        prepare: impl FnOnce(&RunTxn<'_>) -> Result<Cow<'a, [EventEnvelope]>, CliError>,
        before_commit: impl FnOnce() -> Result<(), String>,
        after_commit: impl FnOnce(),
    ) -> Result<CommitReport, CliError> {
        let repo = DataRepo::new(&self.root);
        Self::commit_with(
            self.begin(&repo)?,
            None,
            prepare,
            before_commit,
            after_commit,
        )
    }

    fn begin<'r>(&self, repo: &'r DataRepo) -> Result<RunTxn<'r>, CliError> {
        let target = RunRef {
            repo: &self.repo,
            month: &self.month,
            run_id: &self.id,
        };
        // 活动 Run 只追加到已有记录；显式 --run 保留按指定目标建档的行为。
        let mode = if self.active.is_some() {
            RunOpen::Existing
        } else {
            RunOpen::CreateOrAppend
        };
        let txn = repo.begin(target, mode)?;
        if let Some(active) = &self.active {
            let end = run_end::check_active_record(&txn, &active.run)?;
            if active.guard.is_some() && end.is_some() {
                return Err(active_error("active_run_ended"));
            }
        }
        Ok(txn)
    }

    fn commit_with<'a>(
        mut txn: RunTxn<'_>,
        checkpoint: Option<(&checkpoint::Batch, usize)>,
        prepare: impl FnOnce(&RunTxn<'_>) -> Result<Cow<'a, [EventEnvelope]>, CliError>,
        before_commit: impl FnOnce() -> Result<(), String>,
        after_commit: impl FnOnce(),
    ) -> Result<CommitReport, CliError> {
        let events = prepare(&txn)?;
        txn.stage(&events)?;
        before_commit()?;
        let pending = checkpoint
            .map(|(batch, index)| {
                let (len, digest) = txn.staged_fingerprint()?;
                batch.begin(index, txn.contents(), checkpoint::Stamp { len, digest })
            })
            .transpose()?;
        let committed = txn.commit_with_error(|err, held| match &pending {
            Some(intent) => intent.records_failed(held.verify_unchanged().is_ok()),
            None => CliError::from(err),
        })?;
        if let Some(pending) = pending {
            let report = committed.report();
            pending
                .confirm(&report.path)
                .map_err(|e| e.checkpoint_failed(report))?;
        }
        after_commit();
        Ok(committed.into_report())
    }
}

/// The error of a `--oid` that names no single commit. Nothing has been
/// written when it is returned.
fn oid_error(input: &str, run: &str, err: OidError) -> CliError {
    let code = err.code();
    match err {
        OidError::Invalid => CliError::Validation(format!(
            "--oid `{input}` 不是提交 OID：需要 4 到 64 位十六进制字符 ({code})"
        )),
        OidError::Unknown => CliError::Validation(format!(
            "当前 Git 仓库没有名为 `{input}` 的提交；请在含该提交的仓库内关联 ({code})"
        )),
        OidError::Ambiguous => CliError::Validation(format!(
            "`{input}` 对应当前仓库的多个提交；请给出更长的前缀或完整 OID ({code})"
        )),
        OidError::AbbreviatedUnconfirmedRepository => CliError::Validation(format!(
            "`{input}` 是缩写 OID；无法确认此处的 Git 读取的是未结束的 Run `{run}` 所用的对象库（此仓库的工作树没有指向该目标的活动指针，目标数据仓中没有未结束的该 Run，这是另一个克隆或 fork，或环境变量把 Git 指向了别的仓库或对象库），不在此展开。请在该 Run 活动的工作树内运行或传入完整 OID ({code})"
        )),
        OidError::AbbreviatedOutsideRepository => CliError::Validation(format!(
            "`{input}` 是缩写 OID；不在 Git 仓库中时只接受完整 OID（SHA-1 为 40 位、SHA-256 为 64 位十六进制），请在仓库内运行或传入完整 OID ({code})"
        )),
        OidError::Git(reason) => CliError::Runtime(format!(
            "无法运行 git 解析 --oid `{input}`：`{reason}` ({code})"
        )),
    }.coded(code)
}

/// Explicit targets never adopt or release a worktree pointer.
fn resolve_run_target(
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
    run_id: String,
    explicit_ym: Option<String>,
) -> Result<RunTarget, CliError> {
    validate_run_id(&run_id).map_err(CliError::invalid_run_id)?;
    let ym = explicit_ym.unwrap_or_else(|| utc_year_month(now_ms()));
    validate_year_month(&ym).map_err(CliError::invalid_month)?;
    let data_repo = run_data_root(cwd, &resolve_data_repo(cli.data_repo.as_deref(), cfg)?)?;
    let repo = repo_key(
        &repos_dir(&data_repo),
        &resolve_repo_name(cli.repo.as_deref(), cfg),
    )?;
    Ok(RunTarget {
        id: run_id,
        month: ym,
        root: data_repo,
        repo,
        active: None,
    })
}

impl RunSelection {
    fn explicit(run: String, year_month: Option<String>) -> Self {
        Self {
            run: Some(run),
            expect_run: None,
            year_month,
        }
    }

    fn resolve(
        self,
        cwd: &Path,
        cfg: &UserConfig,
        cli: &GlobalOpts,
    ) -> Result<RunTarget, CliError> {
        if let Some(id) = self.run {
            return resolve_run_target(cwd, cfg, cli, id, self.year_month);
        }
        let (guard, active) = if let Some(expected) = self.expect_run.as_deref() {
            let (tree, active) = lock_active_run(cwd, cli, Some(expected))?;
            (Some(tree), active)
        } else {
            let active = load_active_run(cwd)?.ok_or_else(|| {
                CliError::Runtime(cli.error_text(
                    "missing-run",
                    "当前 worktree 没有活动 Run：请先运行 `art run start` 或显式传入 --run <RUN_ID>",
                ))
                .coded("no_active_run")
            })?;
            (None, active)
        };
        check_active_month(&active, self.year_month.as_deref())?;
        let root = active_data_root(cwd, cli, &active, ActiveWrite::Append)?;
        let path = resolve_run_file(&root, &active.repo, &active.year_month, &active.run_id)?;
        if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
            return Err(cli
                .error_message(
                    format!("原始记录 {} 不可用，拒绝另建文件", path.display()),
                    |lang| msg!(lang, "missing-original", path = path.display()),
                )
                .into());
        }
        Ok(RunTarget {
            id: active.run_id.clone(),
            month: active.year_month.clone(),
            root,
            repo: active.repo.clone(),
            active: Some(ActiveTarget { run: active, guard }),
        })
    }
}

/// Windows 的 C:records 即使与绝对 cwd 拼接也仍依赖当前目录。
fn run_data_root(cwd: &Path, path: &Path) -> Result<PathBuf, CliError> {
    let root = cwd.join(path);
    if !root.is_absolute() {
        return Err(CliError::Runtime(
            "数据仓不能使用盘符相对路径。请指定绝对路径或不带盘符的相对路径".into(),
        ));
    }
    Ok(root)
}

fn canonical_root(path: &Path) -> Result<PathBuf, CliError> {
    fs::canonicalize(path)
        .map_err(|err| format!("无法核对数据仓目录 {}: {err}", path.display()).into())
}

/// 不创建任何目录，先核对起点的规范路径能否写入 JSON。
fn check_start_root(path: &Path) -> Result<(), CliError> {
    // 新目录尚不能 canonicalize。先核对已有祖先解析后的路径和待创建的后缀。
    let mut ancestor = path;
    while !ancestor
        .try_exists()
        .map_err(|err| format!("无法访问 {}: {err}", ancestor.display()))?
    {
        ancestor = ancestor
            .parent()
            .ok_or_else(|| format!("找不到数据仓所在目录 {}", path.display()))?;
    }
    if ancestor == path {
        return require_utf8_path(&canonical_root(path)?, "数据仓");
    }
    let suffix = path.strip_prefix(ancestor).map_err(|err| err.to_string())?;
    // .. 可能返回已有目录并经过另一个符号链接，只能在解析完毕后判断。
    if !suffix
        .components()
        .any(|c| c == std::path::Component::ParentDir)
    {
        require_utf8_path(&canonical_root(ancestor)?.join(suffix), "数据仓")?;
    }
    Ok(())
}

/// 起点和活动指针使用规范路径。已有目录的别名本身无需写入 JSON。
fn prepare_start_root(path: &Path) -> Result<PathBuf, CliError> {
    check_start_root(path)?;
    fs::create_dir_all(path)
        .map_err(|err| format!("创建数据仓目录 {} 失败: {err}", path.display()))?;
    let root = canonical_root(path)?;
    require_utf8_path(&root, "数据仓")?;
    Ok(root)
}

enum ActiveWrite {
    Append,
    Finish,
}

fn check_active_month(active: &ActiveRun, month: Option<&str>) -> Result<(), CliError> {
    validate_year_month(month.unwrap_or(&active.year_month)).map_err(CliError::invalid_month)?;
    if month.is_some_and(|m| m != active.year_month) {
        return Err(CliError::Runtime(format!(
            "--year-month 与 {} 的活动指针不匹配",
            active.run_id
        ))
        .coded("active_run_mismatch"));
    }
    Ok(())
}

/// 隐式写入始终使用指针的目标。显式参数只能确认目标，不能重定向。
fn active_data_root(
    cwd: &Path,
    cli: &GlobalOpts,
    active: &ActiveRun,
    operation: ActiveWrite,
) -> Result<PathBuf, CliError> {
    let id = &active.run_id;
    let saved = cwd.join(&active.data_repo);
    // v0.2.1 可能留下 C:records。仅在结束或清理时允许按当前目录解析，
    // 不使用另一个盘符的隐式当前目录。随后仍需核对绝对路径和完整的运行归属。
    if !saved.is_absolute()
        && (matches!(operation, ActiveWrite::Append)
            || saved.components().next() != cwd.components().next()
            || !cli.data_repo.as_deref().is_some_and(Path::is_absolute))
    {
        return Err(cli.error_message(format!(
            "{id} 的旧指针含盘符相对路径。请回到同一盘符的原启动目录，核对记录后用绝对 --data-repo 执行 run end 或 run clear-ended"
        ),|lang|msg!(lang,"legacy-pointer",id=id)).into());
    }
    let root = canonical_root(&saved)?;
    let repos = repos_dir(&root);
    let active_key = repo_key(&repos, &active.repo)?;
    if let Some(selected) = &cli.repo
        && repo_key(&repos, selected)? != active_key
    {
        return Err(
            CliError::Runtime(format!("--repo 与 {id} 的活动指针不匹配"))
                .coded("active_run_mismatch"),
        );
    }
    if let Some(selected) = &cli.data_repo {
        let selected = run_data_root(cwd, selected)?;
        if selected != root && canonical_root(&selected)? != root {
            return Err(
                CliError::Runtime(format!("--data-repo 与 {id} 的活动指针不匹配"))
                    .coded("active_run_mismatch"),
            );
        }
    }
    Ok(root)
}

enum CodexUsage<'a> {
    Project,
    Hosted(
        codex::HostedScope,
        &'a [(u64, agent_run_tracker::schema::ToolStatus)],
    ),
    Defer,
}

fn read_codex(
    reader: impl std::io::BufRead,
    run: &str,
    execution_id: Option<&str>,
    (producer, source_anchor): (&str, Option<&str>),
    counter_start: &str,
    filter: &codex::DesktopFilter,
    usage: CodexUsage<'_>,
) -> Result<(Vec<EventEnvelope>, codex::Diagnostics), CliError> {
    // Both readers are read-only. The deferred reader validates the native
    // records without attributing cumulative usage to an assumed range.
    let read = match usage {
        CodexUsage::Hosted(scope, commands) => {
            return codex::read_hosted_with_commands(
                run,
                producer,
                source_anchor,
                reader,
                filter,
                scope,
                commands,
            )
            .map_err(CliError::Validation);
        }
        CodexUsage::Project => codex::read_codex_jsonl,
        CodexUsage::Defer => codex::read_codex_for_import,
    };
    read(
        run,
        execution_id,
        producer,
        source_anchor,
        counter_start,
        reader,
        filter,
    )
    .map_err(CliError::Validation)
}

/// Keep the preview and import diagnostics identical, including for empty ranges.
#[derive(serde::Serialize)]
struct IngestResult<'a> {
    #[serde(flatten)]
    fields: serde_json::Value,
    #[serde(flatten)]
    codex: Option<&'a codex::Diagnostics>,
    #[serde(flatten)]
    claude: Option<&'a TranscriptPending>,
    #[serde(flatten)]
    otel: Option<&'a claude_otlp::Diagnostics>,
    #[serde(flatten)]
    claude_events: Option<&'a claude_events::Diagnostics>,
    #[serde(flatten)]
    zcode: Option<&'a zcode::Diagnostics>,
    #[serde(flatten)]
    opencode: Option<&'a opencode::Diagnostics>,
}

/// 一次解析发布的记录条数。
#[derive(Default)]
struct RecordCounts {
    requests: usize,
    /// 整轮用量：一轮中的一个模型一条，不是请求。
    turn_usage_records: usize,
    tools: usize,
    child_tools: usize,
}

/// 数出一次解析发布的请求、整轮用量、顶层工具与编排子调用。
///
/// 报告只数顶层工具（`parent_tool_call_id` 为空），编排子调用单独计数，
/// 预览与导入诊断用同一口径。
fn record_counts(events: &[EventEnvelope]) -> RecordCounts {
    let mut counts = RecordCounts::default();
    for event in events {
        match &event.payload {
            EventPayload::RequestCompleted { .. } if inspect::names_turn(event) => {
                counts.turn_usage_records += 1
            }
            // Only the legacy Desktop summary uses a request envelope.
            // Coverage revisions can describe growth without adding one.
            EventPayload::RequestCompleted { provenance, .. }
                if provenance.source != codex::DESKTOP_SOURCE
                    || provenance.scope != MetricScope::RunSelf =>
            {
                counts.requests += 1
            }
            EventPayload::ToolCallCompleted {
                parent_tool_call_id,
                ..
            } => {
                if parent_tool_call_id.is_none() {
                    counts.tools += 1;
                } else {
                    counts.child_tools += 1;
                }
            }
            _ => {}
        }
    }
    counts
}

/// MiniMax Code 预览与导入共用的尾部诊断：已公告但还没有结果的工具调用，
/// 以及还没写完的末行。
fn print_mcode_pending(lang: Lang, pending: &mcode::Pending) {
    lang.field("pending-tools", 17, pending.pending_tools);
    if pending.incomplete_tail {
        println!("  {}", lang.text("deferred"));
    }
}

/// Selected requests and tools that a Claude Code import left unpublished.
fn print_pending(lang: Lang, pending: &TranscriptPending) {
    lang.field("pending-requests", 17, pending.pending_requests);
    lang.field("pending-tools", 17, pending.pending_tools);
    if pending.tail_only {
        lang.field("pending-tail-only", 17, lang.text("pending-tail-yes"));
    }
}

fn print_otel_diagnostics(lang: Lang, diag: &claude_otlp::Diagnostics) {
    lang.field("skipped-signal-lines", 22, diag.skipped_signal_lines);
    lang.field("suspected-lost-events", 22, diag.suspected_lost_events);
    lang.field("unidentified-requests", 22, diag.unidentified_requests);
    lang.field("orphan-tools", 22, diag.orphan_tools);
}

/// What the turns of a session-event file state beside the records.
fn print_event_diagnostics(lang: Lang, diag: &claude_events::Diagnostics) {
    lang.field("unreconciled-turns", 18, diag.unreconciled_turns);
    lang.field("unmatched-turns", 18, diag.unmatched_turns);
    lang.field("interrupted-turns", 18, diag.interrupted_turns);
    lang.field("auxiliary-totals", 18, diag.auxiliary_totals);
}

/// List the turns of a session-event file that belong to the Run of a time
/// range, for the bounds of an import and the page to read next.
fn list_turns(
    file: &Path,
    source_anchor: Option<&str>,
    filter: &claude_events::EventsFilter,
    previous_ended_ms: Option<i64>,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    let raw =
        fs::read_to_string(file).map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
    let listed = claude_events::turns(source_anchor, &raw, filter, previous_ended_ms)
        .map_err(CliError::Validation)?;
    if cli.json {
        #[derive(serde::Serialize)]
        struct Listing {
            ok: bool,
            dry_run: bool,
            #[serde(flatten)]
            listed: claude_events::Turns,
        }
        println!(
            "{}",
            json!(Listing {
                ok: true,
                dry_run: true,
                listed,
            })
        );
        return Ok(());
    }
    let lang = cli.lang;
    let or_none = |value: Option<String>| value.unwrap_or_else(|| "-".to_owned());
    for turn in &listed.turns {
        lang.field(
            "turn",
            16,
            msg!(
                lang,
                "turn-span",
                start = or_none(turn.started_at_ms.map(|ms| ms.to_string())),
                end = turn
                    .ended_at_ms
                    .map_or_else(|| lang.text("turn-open"), |ms| ms.to_string()),
                refusal = or_none(turn.refusal.clone())
            ),
        );
    }
    let bound = |ms: Option<i64>| or_none(ms.map(|ms| ms.to_string()));
    lang.field("select-since-ms", 16, bound(listed.since_ms));
    lang.field("select-until-ms", 16, bound(listed.until_ms));
    lang.field("read-before-id", 16, or_none(listed.read_before_id));
    Ok(())
}

/// Selected turns and calls that a ZCode import left unpublished, and what
/// its rows state beside the records.
fn print_zcode_diagnostics(lang: Lang, diag: &zcode::Diagnostics) {
    lang.field("open-turns", 18, diag.open_turns);
    lang.field("pending-tools", 18, diag.pending_tools);
    lang.field("unplaced-tools", 18, diag.unplaced_tools);
    lang.field("unreconciled-turns", 18, diag.unreconciled_turns);
    lang.field(
        "question-wait-ms",
        18,
        format_args!("{:?}", diag.question_wait_ms),
    );
}

/// Selected messages and calls that an OpenCode import left unpublished.
fn print_opencode_diagnostics(lang: Lang, diag: &opencode::Diagnostics) {
    lang.field("pending-messages", 18, diag.pending_messages);
    lang.field("pending-tools", 18, diag.pending_tools);
    lang.field("copied-history", 18, diag.copied_history);
    if diag.subagent_session {
        println!("  {}", lang.text("subagent-session"));
    }
    if diag.forked_session {
        println!("  {}", lang.text("forked-session"));
    }
}

fn print_codex_diagnostics(lang: Lang, diag: &codex::Diagnostics) {
    lang.field("source", 10, diag.source.unwrap_or(&lang.text("empty")));
    if let (Some(first), Some(last)) = (diag.first_ordinal, diag.last_ordinal) {
        lang.field("log-ordinals", 13, format_args!("{first}..={last}"));
        lang.field("usage-summaries", 16, diag.usage_summaries);
        lang.field("pending-tools", 16, diag.pending_tools);
        if let Some(tools) = &diag.native_tools {
            lang.field("desktop-attempts", 18, tools.attempts);
            lang.field("desktop-confirmed", 18, tools.confirmed);
            lang.field("host-unknown-tools", 18, tools.unknown);
        }
        if let Some(tools) = &diag.hosted_tools {
            if tools.nonterminal_polls > 0 {
                lang.field("host-live-polls", 18, tools.nonterminal_polls);
            }
            lang.field("host-unknown-tools", 18, tools.unknown);
            lang.field("host-conflicting-tools", 18, tools.conflicts);
        }
    }
    if diag.incomplete_tail {
        println!("  {}", lang.text("deferred"));
    }
    for reason in &diag.gap_reasons {
        lang.field("gap", 10, reason);
    }
}

/// The range options of one log; each source reads the ones it supports.
#[derive(Clone, Copy, Default, Serialize)]
struct Selection {
    #[serde(skip)]
    checkpoint: Option<checkpoint::Bounds>,
    from_ordinal: Option<u64>,
    to_ordinal: Option<u64>,
    from_step: Option<u64>,
    to_step: Option<u64>,
    from_seq: Option<u64>,
    to_seq: Option<u64>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    finalize: bool,
}

impl Selection {
    fn desktop(&self) -> codex::DesktopFilter {
        codex::DesktopFilter {
            from_ordinal: self.from_ordinal,
            to_ordinal: self.to_ordinal,
            finalize: self.finalize,
        }
    }
}

/// The part of a Copilot OTel file that one import takes.
#[derive(Clone, Copy, Default)]
struct CopilotScope<'a> {
    session: Option<&'a str>,
    /// Whether an archive of the session could not be read now, so that a
    /// missing request may still come back.
    incomplete: bool,
}

/// What the Run already holds of the source that an import reads.
#[derive(Default)]
struct Known {
    coverage: Held,
    copilot: HashMap<String, EventEnvelope>,
}

/// One upstream log, as its source reads it for a preview or an import.
struct SourceLog<'a> {
    adapter: CliAdapterKind,
    file: &'a Path,
    execution_id: Option<&'a str>,
    counter_start: &'a str,
    source_anchor: Option<&'a str>,
    selection: Selection,
}

/// The file and range of an import, as its pending record names them
/// (`pending_state`).
fn pending_selection(adapter: &str, log: &SourceLog<'_>) -> pending_state::Selection {
    let file = fs::canonicalize(log.file).unwrap_or_else(|_| log.file.to_path_buf());
    pending_state::Selection {
        adapter: adapter.to_owned(),
        file: file.to_string_lossy().into_owned(),
        source_anchor: log.source_anchor.map(str::to_owned),
        since_ms: log.selection.since_ms,
        until_ms: log.selection.until_ms,
    }
}

/// SHA-256 of the content an import read, in hex.
fn content_digest(text: &str) -> String {
    bytes_digest(text.as_bytes())
}

fn bytes_digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(bytes))
}

/// Whether a Run file holds the start of Run `run_id` and no end.
fn run_is_open(contents: &str, run_id: &str) -> bool {
    let mut started = false;
    for line in contents.lines() {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match record["event_type"].as_str() {
            Some("run_ended") => return false,
            Some("run_started") if record["run_id"] == run_id => started = true,
            _ => {}
        }
    }
    started
}

/// What a source read from a log: its events and what it reports beside them.
#[derive(Default)]
struct SourceOutput {
    preview: agent_run_tracker::adapters::preview::Evidence,
    events: Vec<EventEnvelope>,
    codex: Option<codex::Diagnostics>,
    pending: Option<TranscriptPending>,
    otel: Option<claude_otlp::Diagnostics>,
    claude_events: Option<claude_events::Diagnostics>,
    mcode: Option<mcode::Pending>,
    zcode: Option<zcode::Diagnostics>,
    opencode: Option<opencode::Diagnostics>,
    copilot_otel: Option<copilot_otel::Diagnostics>,
    copilot_session: Option<copilot_session::Diagnostics>,
    /// The parsed Copilot OTel file, kept so a later batch can be rebuilt with
    /// the key scheme the session already registered.
    copilot_parsed: Option<copilot_otel::Parsed>,
    /// SHA-256 of the content read, for a reader that reports pending units.
    content_digest: Option<String>,
    /// The length in bytes of that content.
    content_len: Option<u64>,
}

impl CliAdapterKind {
    const fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
            Self::ClaudeCodeOtel => "claude-code-otel",
            Self::ClaudeCodeEvents => "claude-code-events",
            Self::CopilotOtel => "copilot-otel",
            Self::CopilotSession => "copilot-session",
            Self::Antigravity => "antigravity",
            Self::Mcode => "mcode",
            Self::Zcode => "zcode",
            Self::Opencode => "opencode",
        }
    }
}

/// Share source readers across lookup, preview and import. An import passes
/// what the proofs of its Run already state; the others publish nothing.
fn read_source(
    log: &SourceLog<'_>,
    run_id: &str,
    producer_id: &str,
    codex_usage: CodexUsage<'_>,
    snapshot: Option<&str>,
    publishing: Option<&Known>,
    copilot: CopilotScope<'_>,
) -> Result<SourceOutput, CliError> {
    let read = || {
        if let Some(text) = snapshot {
            return Ok(Cow::Borrowed(text));
        }
        fs::read_to_string(log.file)
            .map(Cow::Owned)
            .map_err(|err| format!("读取 {} 失败: {err}", log.file.display()))
    };
    let selection = &log.selection;
    match log.adapter {
        CliAdapterKind::Codex => {
            let reader: Box<dyn std::io::BufRead + '_> = match snapshot {
                Some(text) => Box::new(text.as_bytes()),
                None => Box::new(std::io::BufReader::new(
                    fs::File::open(log.file)
                        .map_err(|err| format!("无法打开 Codex 日志 ({})", err.kind()))?,
                )),
            };
            let (events, mut diagnostics) = read_codex(
                reader,
                run_id,
                log.execution_id,
                (producer_id, log.source_anchor),
                log.counter_start,
                &selection.desktop(),
                codex_usage,
            )?;
            Ok(SourceOutput {
                preview: std::mem::take(&mut diagnostics.preview),
                events,
                codex: Some(diagnostics),
                ..SourceOutput::default()
            })
        }
        CliAdapterKind::ClaudeCode => {
            let text = read()?;
            let nothing = Held::default();
            let parsed = claude_code::parse_claude_code_into(
                run_id,
                producer_id,
                log.source_anchor,
                &TranscriptFilter {
                    since_ms: selection.since_ms,
                    until_ms: selection.until_ms,
                    finalize: selection.finalize,
                    cutoff: None,
                },
                &text,
                // A confirmed backfill cannot authorize adjacent compaction logs.
                if snapshot.is_some() && publishing.is_some() {
                    None
                } else {
                    claude_code::native_transcript(log.file)
                }
                .as_deref(),
                publishing.map_or(&nothing, |known| &known.coverage),
            )
            .map_err(CliError::Validation)?;
            // The coverage proofs go with the records an import publishes;
            // a preview publishes nothing and reports none.
            let mut events = parsed.events;
            if publishing.is_some() {
                events.extend(parsed.coverage);
            }
            Ok(SourceOutput {
                preview: parsed.preview,
                events,
                pending: Some(parsed.pending),
                content_digest: Some(content_digest(&text)),
                content_len: Some(text.len() as u64),
                ..SourceOutput::default()
            })
        }
        CliAdapterKind::ClaudeCodeOtel => {
            let text = read()?;
            let parsed = claude_otlp::parse(
                run_id,
                producer_id,
                log.source_anchor,
                &text,
                &claude_otlp::OtlpFilter {
                    since_ms: selection.since_ms,
                    until_ms: selection.until_ms,
                    finalize: selection.finalize,
                },
            )
            .map_err(CliError::Validation)?;
            Ok(SourceOutput {
                preview: parsed.preview,
                events: parsed.events,
                pending: Some(parsed.pending),
                otel: Some(parsed.diagnostics),
                content_digest: Some(content_digest(&text)),
                content_len: Some(text.len() as u64),
                ..SourceOutput::default()
            })
        }
        CliAdapterKind::ClaudeCodeEvents => {
            let text = read()?;
            let parsed = claude_events::parse(
                run_id,
                producer_id,
                log.source_anchor,
                &text,
                &claude_events::EventsFilter {
                    since_ms: selection.since_ms,
                    until_ms: selection.until_ms,
                },
            )
            .map_err(CliError::Validation)?;
            Ok(SourceOutput {
                preview: parsed.preview,
                events: parsed.events,
                pending: Some(parsed.pending),
                claude_events: Some(parsed.diagnostics),
                content_digest: Some(content_digest(&text)),
                content_len: Some(text.len() as u64),
                ..SourceOutput::default()
            })
        }
        CliAdapterKind::CopilotOtel => {
            let mut parsed = copilot_otel::parse(&read()?).map_err(CliError::Validation)?;
            if let Some(session) = copilot.session {
                parsed.retain_session(session);
            }
            let events = if let Some(known) = publishing {
                parsed.settle_tools(copilot.incomplete, |id| known.copilot.get(id));
                parsed
                    .events(run_id, producer_id)
                    .map_err(CliError::Validation)?
            } else {
                Vec::new()
            };
            // Keep evidence for the retained spans. Tool settlement under the
            // write lock changes their bindings but never their conversations.
            let mut preview = agent_run_tracker::adapters::preview::Evidence::default();
            for id in parsed.source_sessions() {
                preview.observe_session(&id);
            }
            Ok(SourceOutput {
                preview,
                events,
                copilot_otel: Some(parsed.diagnostics.clone()),
                copilot_parsed: Some(parsed),
                ..SourceOutput::default()
            })
        }
        CliAdapterKind::CopilotSession => {
            let parsed = copilot_session::parse(&read()?).map_err(CliError::Validation)?;
            Ok(SourceOutput {
                copilot_session: Some(parsed.diagnostics),
                ..SourceOutput::default()
            })
        }
        CliAdapterKind::Antigravity => {
            // Read first: an unreadable file is a runtime error before any check of the log.
            let raw = read()?;
            let anchor = antigravity::resolve_source_anchor(log.file, log.source_anchor)
                .map_err(CliError::Validation)?;
            let events = antigravity::parse_antigravity_jsonl_with_filter(
                run_id,
                producer_id,
                anchor.as_deref(),
                &raw,
                &antigravity::AntigravityFilter {
                    from_step: selection.from_step,
                    to_step: selection.to_step,
                    since_ms: selection.since_ms,
                    until_ms: selection.until_ms,
                    finalize: selection.finalize,
                },
            )
            .map_err(CliError::Validation)?;
            let mut preview = agent_run_tracker::adapters::preview::Evidence::default();
            if let Some(id) = anchor {
                preview.observe_session(&id);
            }
            Ok(SourceOutput {
                preview,
                events,
                ..SourceOutput::default()
            })
        }
        CliAdapterKind::Mcode => {
            // Read first: an unreadable file is a runtime error before any check of the log.
            let raw = read()?;
            // 会话 anchor 不再参与身份，也不再发布；这里只保留清单与显式锚点的
            // 一致性检查，指向错误会话时仍然拒绝。
            // Located snapshots have already checked their sibling manifest via
            // the authorized directory handle. Never reopen a supplied path.
            let mut preview = agent_run_tracker::adapters::preview::Evidence::default();
            if snapshot.is_none()
                && let Some(id) = mcode::resolve_source_anchor(log.file, log.source_anchor)
                    .map_err(CliError::Validation)?
            {
                preview.observe_session(&id);
            }
            let parsed = mcode::parse_mcode_jsonl_with_filter(
                run_id,
                producer_id,
                &raw,
                &mcode::McodeFilter {
                    since_ms: selection.since_ms,
                    until_ms: selection.until_ms,
                    finalize: selection.finalize,
                },
            )
            .map_err(CliError::Validation)?;
            Ok(SourceOutput {
                preview,
                events: parsed.events,
                mcode: Some(parsed.pending),
                ..SourceOutput::default()
            })
        }
        CliAdapterKind::Zcode => {
            // Open first: an unreadable file is a runtime error before any
            // check of the store.
            fs::File::open(log.file)
                .map_err(|err| format!("无法打开 ZCode 会话库 ({})", err.kind()))?;
            let parsed = zcode::parse(
                run_id,
                producer_id,
                log.source_anchor,
                log.file,
                &zcode::ZcodeFilter {
                    since_ms: selection.since_ms,
                    until_ms: selection.until_ms,
                    finalize: selection.finalize,
                },
            )
            .map_err(CliError::Validation)?;
            Ok(SourceOutput {
                preview: parsed.preview,
                events: parsed.events,
                zcode: Some(parsed.diagnostics),
                ..SourceOutput::default()
            })
        }
        CliAdapterKind::Opencode => {
            // Open first: an unreadable file is a runtime error before any
            // check of the store.
            fs::File::open(log.file)
                .map_err(|err| format!("无法打开 OpenCode 会话库 ({})", err.kind()))?;
            let parsed = opencode::parse(
                run_id,
                producer_id,
                log.source_anchor,
                log.file,
                &opencode::OcFilter {
                    from_seq: selection.from_seq,
                    to_seq: selection.to_seq,
                    finalize: selection.finalize,
                },
            )
            .map_err(CliError::Validation)?;
            Ok(SourceOutput {
                preview: parsed.preview,
                events: parsed.events,
                opencode: Some(parsed.diagnostics),
                ..SourceOutput::default()
            })
        }
    }
}

/// Import one log into its Run: resolve the target and the producer, read the
/// log through its source, write the batch and report it.
fn ingest_log(
    log: SourceLog<'_>,
    target: (RunSelection, Option<String>),
    session: Option<&str>,
    expected: Option<&str>,
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    // The caller names one file, and no other one is known to be missing.
    let copilot = CopilotScope {
        session,
        incomplete: false,
    };
    ingest_log_inner(
        log,
        target,
        copilot,
        ImportInput::File(expected),
        cwd,
        cfg,
        cli,
    )
}

enum ImportInput<'a> {
    File(Option<&'a str>),
    Watch(&'a str),
}

/// Import one log, optionally from a prepared snapshot instead of the file.
///
/// The watcher uses this to feed a merged view of a rotated generation and
/// the current file, so a late root closes evidence the old file held.
fn ingest_log_inner(
    log: SourceLog<'_>,
    (target, producer_id): (RunSelection, Option<String>),
    copilot: CopilotScope<'_>,
    input: ImportInput<'_>,
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    let name = log.adapter.name();
    let (snapshot, expected) = match input {
        ImportInput::File(expected) => (None, expected),
        ImportInput::Watch(text) => (Some(text), None),
    };
    let target = target.resolve(cwd, cfg, cli)?;
    let run_id = &target.id;
    // Reject an unbound import before reading the native input or
    // creating producer state. RunChecker enforces this under the lock.
    if target.is_hosted()? {
        return Err(CliError::Validation(cli.error_text(
            "host-selection-required",
            "T3 原生导入缺少选区与归属证据 (unverified_host_selection)",
        )));
    }
    // A confirmation reads its native input after acquiring the writer lock.
    // Nothing observed before waiting for another writer can authorize a batch.
    let repo = DataRepo::new(&target.root);
    let locked = expected.map(|_| target.begin(&repo)).transpose()?;
    let (effective_producer_id, should_persist_producer) = match producer_id {
        Some(explicit) => (explicit, false),
        None => resolve_or_prepare_producer_id(run_id, name, log.file)?,
    };
    let direct::Batch {
        source,
        bound,
        selection,
        checkpoint,
    } = direct::read(
        &target,
        &log,
        &effective_producer_id,
        copilot,
        match &locked {
            Some(txn) => direct::Input::Review(txn.contents()),
            None => direct::Input::Unbound(snapshot),
        },
        cli,
    )?;
    if expected != selection.as_deref() {
        return Err(direct::stale(cli));
    }
    let SourceOutput {
        mut events,
        mut codex,
        pending,
        otel,
        claude_events,
        mcode,
        zcode,
        opencode,
        copilot_otel: _,
        copilot_session: _,
        mut copilot_parsed,
        preview: _,
        content_digest,
        content_len,
    } = source;
    let filter = log.selection.desktop();
    // What this import leaves pending is recorded for `art run end` in two
    // steps around the commit, both under the Run's write lock
    // (`pending_state`), and only for a Run that has not ended: a later
    // collection of an ended Run keeps no local record. Content prepared by
    // the caller cannot be checked against the file again, so it records
    // nothing.
    let evidence = match (&pending, &content_digest, content_len, snapshot) {
        (Some(_), Some(digest), Some(len), None) => agent_run_tracker::config::current_git_dir(cwd)
            .ok()
            .map(|dir| (dir, pending_selection(name, &log), (digest.clone(), len))),
        _ => None,
    };
    // A deferred Run takes records only from `art run finalize`, which
    // imports up to the cutoff the deferral fixed.
    let common = agent_run_tracker::config::current_git_dir(cwd)
        .ok()
        .and_then(|dir| common_git_dir(&dir).ok());
    let ended = std::cell::Cell::new(false);
    let mark = std::cell::Cell::new(None);
    let moved = std::cell::Cell::new(false);
    let txn = match locked {
        Some(txn) => txn,
        None => target.begin(&repo)?,
    };
    let stats = RunTarget::commit_with(
        txn,
        checkpoint.as_ref().map(|batch| (batch, 0)),
        |txn| {
            ended.set(run_has_ended(txn.contents()));
            if checkpoint.is_none() {
                checkpoint::guard(&target, txn.contents(), cli)?;
            }
            // An ended Run waits for no `finalize`, even if its record is
            // still here: it was ended elsewhere, or its record could not be
            // removed.
            if !ended.get()
                && let Some(common) = &common
                && deferred::exists(common, run_id).map_err(CliError::Validation)?
            {
                return Err(CliError::Validation(format!(
                    "Run `{run_id}` 已推迟收尾，只能由 art run finalize 导入 (deferred_run_import)"
                )));
            }
            if let Some(parsed) = copilot_parsed.as_mut() {
                // A reviewed batch was already settled against this locked Run.
                if expected.is_none() {
                    parsed.settle_tools(copilot.incomplete, |id| txn.record(id));
                    events = parsed
                        .events(run_id, &effective_producer_id)
                        .map_err(CliError::Validation)?;
                }
                if let Some(anchor) = events
                    .iter()
                    .find(|event| matches!(event.payload, EventPayload::CopilotPrimary { .. }))
                    .and_then(EventEnvelope::source_anchor)
                    .map(str::to_owned)
                {
                    let existing = txn.records_with_anchor(COPILOT_SESSION, &anchor)?;
                    copilot_otel::Parsed::reconcile_existing_primary(&mut events, &existing)
                        .map_err(CliError::Validation)?;
                }
            }
            if let Some(diagnostics) = codex.as_mut()
                && diagnostics.source == Some(codex::DESKTOP_SOURCE)
            {
                if expected.is_none() {
                    direct::project_desktop(
                        diagnostics,
                        &log,
                        run_id,
                        txn.contents(),
                        &mut events,
                    )?;
                }
                // Old CLI rows only have their original anchor. Resolve
                // the counterpart while the native identity is available.
                if let Some(alias) = &diagnostics.cli_thread
                    && events.iter().any(EventEnvelope::is_codex_measurement)
                {
                    let prior = txn.records_with_anchor(codex::SOURCE_NAME, alias.as_str())?;
                    if std::iter::once(txn.contents())
                        .chain(prior.iter().map(String::as_str))
                        .flat_map(str::lines)
                        .any(|l| {
                            serde_json::from_str::<EventEnvelope>(l).is_ok_and(|e| {
                                e.source() == Some(codex::SOURCE_NAME)
                                    && e.source_anchor() == Some(alias.as_str())
                                    && e.is_codex_measurement()
                            })
                        })
                    {
                        return Err(CliError::Validation(
                            "Codex CLI 与 Desktop 计量范围重叠 (anchor_source_conflict)".into(),
                        ));
                    }
                }
                // Records of the same upstream session share one source anchor,
                // whatever path, machine or producer imported them.
                if let Some(anchor) = diagnostics.source_anchor.clone() {
                    for other in txn.records_with_anchor(codex::DESKTOP_SOURCE, &anchor)? {
                        diagnostics
                            .check_other_desktop_usage(&filter, &other)
                            .map_err(CliError::Validation)?;
                    }
                }
            }
            if let Some(receipt) =
                txn.backfill_import(bound.as_ref().map(|b| &b.registration), &events, now_ms())?
            {
                events.push(receipt);
            }
            Ok(Cow::Owned(events))
        },
        || {
            if should_persist_producer {
                persist_producer_id(run_id, name, log.file, &effective_producer_id)?;
            }
            if let Some((dir, selection, (digest, len))) = &evidence
                && !ended.get()
            {
                // The file was read before the lock: an import that read
                // earlier content may commit after one that read later
                // content, so the content is checked again here.
                let current = if let Some(input) = &bound {
                    let selected = run_registration::backfill::read_interval(
                        &input.registration,
                        log.file,
                        cli,
                    )
                    .map_err(|_| "unverified_backfill_source".to_owned())?;
                    bytes_digest(selected.as_bytes())
                } else {
                    fs::read(log.file)
                        .map(|bytes| bytes_digest(&bytes))
                        .map_err(|err| format!("读取 {} 失败: {err}", log.file.display()))?
                };
                if current == *digest {
                    mark.set(Some(pending_state::begin(
                        dir,
                        run_id,
                        selection,
                        (digest, *len),
                        &effective_producer_id,
                    )?));
                } else {
                    pending_state::supersede(
                        dir,
                        run_id,
                        selection,
                        ((digest, *len), &current),
                        &effective_producer_id,
                    )?;
                    moved.set(true);
                }
            }
            Ok(())
        },
        || {
            if let (Some((dir, selection, _)), Some(pending), Some(generation)) =
                (&evidence, &pending, mark.get())
                && let Err(err) = pending_state::confirm(
                    dir,
                    run_id,
                    selection,
                    generation,
                    (
                        pending.pending_requests,
                        pending.pending_tools,
                        pending.tail_only,
                    ),
                )
            {
                cli.warning(
                    "pending_unrecorded",
                    msg!(cli.lang, "pending-unrecorded", error = err),
                );
            }
        },
    )?;
    if moved.get() {
        cli.warning("pending_moved", cli.lang.text("pending-moved"));
    }
    if cli.json {
        let mut fields = json!({
            "ok": true,
            "adapter": name,
            "run_id": run_id,
            "producer_id": effective_producer_id,
            "events_written": stats.written,
            "events_skipped_duplicate": stats.skipped_duplicates,
        });
        if let Some(selection) = selection {
            fields["selection"] = json!(selection);
        }
        if let Some(mcode_pending) = &mcode {
            fields["pending_tools"] = json!(mcode_pending.pending_tools);
            fields["incomplete_tail"] = json!(mcode_pending.incomplete_tail);
        }
        println!(
            "{}",
            json!(IngestResult {
                fields,
                codex: codex.as_ref(),
                claude: pending.as_ref(),
                otel: otel.as_ref(),
                claude_events: claude_events.as_ref(),
                zcode: zcode.as_ref(),
                opencode: opencode.as_ref(),
            })
        );
    } else if !cli.quiet {
        if let Some(pending) = &pending {
            print_pending(cli.lang, pending);
        }
        if let Some(diagnostics) = &claude_events {
            print_event_diagnostics(cli.lang, diagnostics);
        }
        if let Some(mcode_pending) = &mcode {
            print_mcode_pending(cli.lang, mcode_pending);
        }
        if let Some(diagnostics) = &zcode {
            print_zcode_diagnostics(cli.lang, diagnostics);
        }
        if let Some(diagnostics) = &opencode {
            print_opencode_diagnostics(cli.lang, diagnostics);
        }
        let result = msg!(
            cli.lang,
            "ingested",
            n = stats.written,
            name = name,
            run = run_id
        );
        if stats.skipped_duplicates > 0 {
            println!(
                "{}",
                msg!(
                    cli.lang,
                    "skipped-duplicates",
                    result = result,
                    count = stats.skipped_duplicates
                )
            );
        } else {
            println!("{result}");
        }
        if let Some(diagnostics) = &codex {
            print_codex_diagnostics(cli.lang, diagnostics);
        }
        if let Some(diagnostics) = &otel {
            print_otel_diagnostics(cli.lang, diagnostics);
        }
    }
    Ok(())
}

fn reconcile_copilot_session(
    file: &Path,
    run: String,
    year_month: Option<String>,
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    let raw =
        fs::read_to_string(file).map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
    let parsed = copilot_session::parse(&raw).map_err(CliError::Validation)?;
    let target = resolve_run_target(cwd, cfg, cli, run, year_month)?;
    let anchor = parsed.source_anchor().map_err(CliError::Validation)?;
    let repo = DataRepo::new(&target.root);
    let txn = repo.begin(
        RunRef {
            repo: &target.repo,
            month: &target.month,
            run_id: &target.id,
        },
        RunOpen::Existing,
    )?;
    let mut contents = vec![txn.contents().to_owned()];
    contents.extend(txn.records_with_anchor(COPILOT_SESSION, anchor.as_str())?);
    drop(txn);

    let mut existing_events = Vec::new();
    for contents in &contents {
        for (index, line) in contents.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let event = serde_json::from_str::<EventEnvelope>(line).map_err(|err| {
                CliError::Validation(format!(
                    "解析已有 Copilot Run 第 {} 行失败: {err}",
                    index + 1
                ))
            })?;
            existing_events.push(event);
        }
    }
    let report = parsed
        .reconcile(&existing_events)
        .map_err(CliError::Validation)?;
    if cli.json {
        println!(
            "{}",
            json!({
                "ok": true,
                "dry_run": true,
                "adapter": "copilot-session",
                "run_id": target.id,
                "events_written": 0,
                "reconciliation": report,
            })
        );
    } else if !cli.quiet {
        println!(
            "Copilot session reconciliation: {} journal calls, {} matched OTel calls, {} OTel calls without usage",
            report.journal_calls, report.matched_primary_calls, report.primary_calls_without_usage
        );
    }
    Ok(())
}

fn handle_copilot(
    action: CopilotCommand,
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    match action {
        CopilotCommand::Watch {
            file,
            run,
            producer_id,
            year_month,
            interval_ms,
            once,
            hook,
        } => {
            let mut imports = 0;
            watch_copilot_otel(
                &file,
                CopilotWatchOptions {
                    run,
                    producer_id,
                    year_month,
                    interval_ms,
                    once,
                    hook,
                },
                cwd,
                cfg,
                cli,
                &mut imports,
            )
            .map_err(|err| {
                if imports == 0 {
                    err
                } else {
                    err.details(json!({"outcome":"partial", "imports_completed":imports,
                    "steps":{"imports":"completed","watch":"failed"},"stdout":"prior_receipts"}))
                }
            })
        }
        CopilotCommand::InstallHooks {
            otel_file,
            run,
            year_month,
            events,
            repo_hook,
            output,
            force,
            print,
        } => install_copilot_hooks(
            &otel_file,
            InstallHooksOptions {
                run,
                year_month,
                events,
                repo_hook,
                output,
                force,
                print,
            },
            cwd,
            cli,
        ),
    }
}

/// The events a Copilot hook file may name. Claude Code spellings are accepted
/// by the runtime, so they are valid here too.
const HOOK_EVENTS: &[&str] = &[
    "sessionStart",
    "sessionEnd",
    "userPromptSubmitted",
    "preToolUse",
    "postToolUse",
    "agentStop",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "SessionStart",
    "SessionEnd",
    "UserPromptSubmit",
    "ErrorOccurred",
    "Stop",
    "SubagentStop",
    "PreCompact",
];

/// Quote a value for a POSIX shell.
fn quote_bash(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

/// Quote a value for PowerShell.
fn quote_powershell(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Build the hook command that performs one validated poll.
fn hook_command(
    otel_file: &Path,
    run: &str,
    year_month: Option<&str>,
    data_repo: Option<&Path>,
    repo: Option<&str>,
    quote: fn(&str) -> String,
) -> String {
    let mut parts = vec![
        "art".to_owned(),
        "copilot".to_owned(),
        "watch".to_owned(),
        "--file".to_owned(),
        quote(&otel_file.to_string_lossy()),
        "--run".to_owned(),
        quote(run),
        "--hook".to_owned(),
    ];
    if let Some(month) = year_month {
        parts.extend(["--year-month".to_owned(), quote(month)]);
    }
    if let Some(root) = data_repo {
        parts.extend(["--data-repo".to_owned(), quote(&root.to_string_lossy())]);
    }
    if let Some(name) = repo {
        parts.extend(["--repo".to_owned(), quote(name)]);
    }
    parts.join(" ")
}

/// The explicit choices of one hook install.
struct InstallHooksOptions {
    run: String,
    year_month: Option<String>,
    events: Vec<String>,
    repo_hook: bool,
    output: Option<PathBuf>,
    force: bool,
    print: bool,
}

/// Where the hook file goes and what it contains.
fn install_copilot_hooks(
    otel_file: &Path,
    options: InstallHooksOptions,
    cwd: &Path,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    let InstallHooksOptions {
        run,
        year_month,
        events,
        repo_hook,
        output,
        force,
        print,
    } = options;
    let data_repo = cli.data_repo.as_deref();
    let repo = cli.repo.as_deref();
    let path = if print {
        None
    } else if let Some(explicit) = output {
        Some(if explicit.is_absolute() {
            explicit
        } else {
            cwd.join(explicit)
        })
    } else if repo_hook {
        Some(cwd.join(".github").join("hooks").join("art-copilot.json"))
    } else {
        // The user-level hook directory is `~/.copilot/hooks`. An explicit
        // COPILOT_HOME already names the Copilot home, so only its `hooks`
        // subdirectory is appended; the home fallback needs `.copilot` first,
        // or Copilot never discovers the file.
        let (base, needs_copilot_dir) = match env::var_os("COPILOT_HOME") {
            Some(home) => (PathBuf::from(home), false),
            None => {
                let home = env::var_os("USERPROFILE")
                    .or_else(|| env::var_os("HOME"))
                    .ok_or_else(|| {
                        CliError::Runtime(
                            "无法确定 Copilot 主目录：请设置 COPILOT_HOME 或 USERPROFILE/HOME"
                                .to_string(),
                        )
                    })?;
                (PathBuf::from(home), true)
            }
        };
        let base = if needs_copilot_dir {
            base.join(".copilot")
        } else {
            base
        };
        Some(base.join("hooks").join("art-copilot.json"))
    };

    let mut hooks = serde_json::Map::new();
    for event in &events {
        hooks.insert(
            event.clone(),
            json!([{
                "type": "command",
                "bash": hook_command(otel_file, &run, year_month.as_deref(), data_repo, repo, quote_bash),
                "powershell": hook_command(otel_file, &run, year_month.as_deref(), data_repo, repo, quote_powershell),
                "timeoutSec": 60,
            }]),
        );
    }
    let document = json!({ "version": 1, "hooks": hooks });

    match path {
        Some(path) => {
            if path.exists() && !force {
                return Err(CliError::Validation(format!(
                    "{} 已存在；拒绝覆盖（需要时加 --force）",
                    path.display()
                ))
                .coded("overwrite_authorization_required"));
            }
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|err| {
                    CliError::Runtime(format!("创建 {} 失败: {err}", parent.display()))
                })?;
            }
            fs::write(
                &path,
                format!(
                    "{}\n",
                    serde_json::to_string_pretty(&document).expect("hook JSON")
                ),
            )
            .map_err(|err| CliError::Runtime(format!("写入 {} 失败: {err}", path.display())))?;
            if cli.json {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "hook_file": path,
                        "events": events,
                        "run_id": run,
                    })
                );
            } else if !cli.quiet {
                println!("Wrote Copilot hook file: {}", path.display());
                println!("  events: {}", events.join(", "));
                println!("  run   : {run}");
                if repo_hook {
                    println!("  note  : repository hook runs only after the folder is trusted");
                }
            }
        }
        None => {
            println!(
                "{}",
                serde_json::to_string_pretty(&document).expect("hook JSON")
            );
        }
    }
    Ok(())
}

/// The explicit choices of one watcher invocation.
struct CopilotWatchOptions {
    run: String,
    producer_id: Option<String>,
    year_month: Option<String>,
    interval_ms: u64,
    once: bool,
    hook: bool,
}

/// Watch one Copilot OTel file and import its canonical facts into `run`.
///
/// Ownership is the explicit `--run`; the current active Run is never
/// consulted. The private state records the file generation and the earliest
/// pending evidence, and is advanced only after the public facts commit.
fn watch_copilot_otel(
    file: &Path,
    options: CopilotWatchOptions,
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
    imports: &mut usize,
) -> Result<(), CliError> {
    let CopilotWatchOptions {
        run,
        producer_id,
        year_month,
        interval_ms,
        once,
        hook,
    } = options;
    // Validate before any public write: a zero interval with a watching run
    // must fail before the first import, not after it.
    if interval_ms == 0 && !once && !hook {
        return Err(CliError::Validation(
            "--interval-ms 必须大于 0；只执行一次请用 --once".into(),
        ));
    }
    // A hook invocation reads one event from stdin and performs exactly one
    // poll; it never watches.
    let hook_session = if hook {
        let input = std::io::read_to_string(std::io::stdin())
            .map_err(|err| CliError::Runtime(format!("读取 hook stdin 失败: {err}")))?;
        let payload: serde_json::Value = serde_json::from_str(&input)
            .map_err(|err| CliError::Validation(format!("hook 事件不是 JSON: {err}")))?;
        payload
            .get("sessionId")
            .or_else(|| payload.get("session_id"))
            .and_then(serde_json::Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
    } else {
        None
    };
    let once = once || hook;
    let target = resolve_run_target(cwd, cfg, cli, run, year_month)?;
    let canonical = watched_path(file)
        .map_err(|err| CliError::Runtime(format!("无法解析源文件 {}: {err}", file.display())))?;
    let state_path = watch::state_path(&target.root, &canonical).map_err(CliError::Runtime)?;
    // Hooks of several sessions share one state file. Serialize the read,
    // update and save so one session's hook cannot overwrite another's
    // pending evidence or binding.
    let lock_path = state_path.with_extension("lock");
    // The archives that the last round of each session waited for. A later round
    // only reports the others.
    let mut reported = HashMap::new();
    // The sessions that are still to be read after the one of the current file,
    // because they go on in a file that was replaced. A hook names its session.
    let mut others = BTreeSet::new();

    loop {
        // The whole read-modify-write of one round runs under the lock. Two
        // polls of the same session therefore cannot interleave, so an older
        // round cannot overwrite the state a newer one already saved. The
        // lock is released before the polling sleep, so a hook never waits
        // behind an idle watcher.
        let _lock = agent_run_tracker::fs_atomic::IngestLock::acquire(
            &lock_path,
            std::time::Duration::from_secs(30),
        )
        .map_err(CliError::Runtime)?;
        let mut state = watch::load(&state_path).map_err(CliError::Runtime)?;
        let is_known = state.is_known();
        let bytes = match fs::read(&canonical) {
            Ok(bytes) => bytes,
            // Copilot keeps the file that it opened. After a rename, the next
            // file only comes with the next process.
            Err(err) if is_known && err.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(err) => {
                let path = canonical.display();
                return Err(CliError::Runtime(format!("读取 {path} 失败: {err}")));
            }
        };
        let generation = watch::generation_fingerprint(&bytes);
        // The time is taken after the read, so the file that this one replaced
        // had been renamed by then.
        state.enter(generation.clone(), now_ms());
        let raw =
            String::from_utf8(bytes.clone()).map_err(|_| CliError::Validation(NOT_TEXT.into()))?;
        let current_parsed = copilot_otel::parse(&raw).map_err(CliError::Validation)?;

        // The session this round serves. A hook names it; otherwise the
        // current file, or — only when the current generation names no
        // session at all — the one session the pending archives can resolve.
        // A current generation that names several sessions is an error, not
        // a fallback: silently switching to an archived session would drop
        // the spans that are actually present.
        let other = others.pop_first();
        let is_other = other.is_some();
        let session_id = match hook_session.clone().or(other) {
            Some(session) => session,
            None => {
                let current = current_parsed.source_sessions();
                match current.len() {
                    1 => current
                        .into_iter()
                        .next()
                        .expect("the preceding check proves one session"),
                    0 => match pending_session(&mut state, &canonical, &generation, &target.id)
                        .map_err(CliError::Validation)?
                    {
                        Some(session) => session,
                        // The next file is still to come, or its first lines
                        // name no session yet.
                        None if is_known => {
                            watch::save(&state_path, &state).map_err(CliError::Runtime)?;
                            if once {
                                return Ok(());
                            }
                            drop(_lock);
                            std::thread::sleep(std::time::Duration::from_millis(interval_ms));
                            continue;
                        }
                        None => {
                            return Err(CliError::Validation(
                                "OTel 文件没有可识别的 source session，归档也无待恢复证据 (copilot_missing_chat)"
                                    .into(),
                            ));
                        }
                    },
                    many => {
                        return Err(CliError::Validation(format!(
                            "当前 Copilot OTel 代含 {many} 个 source session，一次只导入一个 (copilot_multiple_source_sessions)"
                        )));
                    }
                }
            }
        };
        let anchor = PublicAnchor::derive(COPILOT_SESSION, &session_id).to_string();
        let published = target.copilot_records()?;

        // Recover every generation that still holds unfinished evidence for
        // this session, or lines that no round has read, and feed those tails
        // together with the current file to the import. Concatenating the raw
        // text lets a late root in a newer generation re-evaluate an older
        // chat's terminal state, which merging already-parsed results cannot do.
        let mut merged = String::new();
        // Each entry with the place of its text in `merged`, or `None` when the
        // archive could not be read now. Such an entry is kept, so a later
        // round retries instead of dropping the evidence.
        let mut older = Vec::new();
        let mut waiting = BTreeSet::new();
        // Taken before the files are read, so that a later round finds what is
        // added in between.
        let copies = LazyCell::new(|| rotated_copies(&canonical));
        let copies = |generation: &str| copies.get(generation).map_or(&[][..], Vec::as_slice);
        let sound_part = |text: &str, bytes: u64| {
            watch::sound_part(text, bytes, |part| {
                takes(part, None, &session_id, &target.id, |id| published.get(id)).is_ok()
            })
        };
        let unread = state.unread(&anchor).into_iter();
        let unread =
            unread.filter(|file| !file.again || file.has_grown(copies(&file.entry.generation)));
        let mut files = state.held(&anchor);
        files.extend(unread);
        files.sort_by_key(|file| file.entry.replaced_ms.unwrap_or(i64::MAX));
        for Unread {
            mut entry, read, ..
        } in files
        {
            let found = copies(&entry.generation).to_vec();
            state.found_archive(&anchor, &entry.generation, found);
            let before = state.archive_read(&anchor, &entry.generation);
            let refused = match rotated_source(&canonical, &entry) {
                Archive::Found(archive) => {
                    let bytes = archive.len() as u64;
                    if before.is_none_or(|before| before < bytes) {
                        // What was added can need a line that was done before
                        // it, such as the root of a late subagent.
                        entry.offset = 0;
                    }
                    let text = archive.get(entry.offset as usize..).unwrap_or_default();
                    // A file in which no round found an unfinished unit is of
                    // use only for lines that the session has not read.
                    let from = (entry.reason == Reason::Unproven).then_some(read);
                    match takes(text, from, &session_id, &target.id, |id| published.get(id)) {
                        Ok(true) => {
                            state.read_archive(&anchor, &entry.generation, Some(bytes));
                            let start = merged.len() as u64;
                            merged.push_str(text);
                            older.push((entry, Some(start..merged.len() as u64)));
                            if !merged.is_empty() && !merged.ends_with('\n') {
                                merged.push('\n');
                            }
                            continue;
                        }
                        Ok(false) => {
                            let read = Some(sound_part(&archive, bytes));
                            state.read_archive(&anchor, &entry.generation, read);
                            continue;
                        }
                        Err(reason) => Ok((archive, reason)),
                    }
                }
                Archive::NotText(part) => Ok((part, NOT_TEXT.into())),
                Archive::Missing => {
                    // Its files can be there and out of reach.
                    state.found_archive(&anchor, &entry.generation, Vec::new());
                    Err(Wait::Missing)
                }
                Archive::Ambiguous => Err(Wait::Ambiguous),
            };
            // A refused file must not stop the import of the others. But it can
            // hold what they need, and it can be corrected. It then still has the
            // sound part of what was read, unlike a copy from before that.
            let wait = match refused {
                Ok((text, reason)) => {
                    let sound = sound_part(&text, entry.bytes);
                    (entry.offset, entry.bytes) = (0, sound);
                    let read = before.map(|before| before.min(sound));
                    state.read_archive(&anchor, &entry.generation, read);
                    Wait::Refused(reason)
                }
                Err(wait) => wait,
            };
            waiting.insert((entry.generation.clone(), wait));
            older.push((entry, None));
        }
        let before = reported.insert(anchor.clone(), waiting.clone());
        report_waiting(cli, waiting.difference(&before.unwrap_or_default()));
        let current_start = merged.len() as u64;
        merged.push_str(&raw);
        // The verified immutable snapshot is what the session check, the
        // import and the cursor all use, so none of them re-reads the file
        // after the check.
        let snapshot = merged;
        let mut parsed = copilot_otel::parse(&snapshot).map_err(CliError::Validation)?;
        if let Some(session) = &hook_session {
            // A multi-session file holds the hook's session alongside
            // others, so the whole-file match cannot answer on its own:
            // accept the session when it is present, and only reject when
            // the file holds chat spans of another session alone. A session
            // that had a round before can still be in a renamed file, which
            // need not have anything new.
            match parsed.session_matches(session) {
                Some(true) => {}
                Some(false) if parsed.contains_session(session) => {}
                _ if state.bindings.contains_key(&anchor) => {}
                Some(false) => {
                    return Err(CliError::Validation(
                        "hook sessionId 与 OTel 文件的 source session 不一致，拒绝导入错误文件 (copilot_hook_session_mismatch)"
                            .to_string(),
                    ));
                }
                None => {
                    return Err(CliError::Runtime(
                        "OTel 文件尚无 chat span，hook 无法校验 session，稍后重试 (copilot_hook_no_calls)"
                            .to_string(),
                    ).coded("copilot_hook_no_calls"));
                }
            }
        }
        parsed.retain_session(&session_id);
        // Tools wait for the request they name, whatever else of the session
        // has finished.
        let scope = CopilotScope {
            session: Some(&session_id),
            incomplete: older.iter().any(|(_, place)| place.is_none()),
        };
        parsed.settle_tools(scope.incomplete, |id| published.get(id));
        match state.bindings.get(&anchor) {
            Some(owner) if owner != &target.id => {
                return Err(CliError::Validation(
                    "Copilot session 已绑定到其他 Run，拒绝隐式切换 (copilot_session_owner_conflict)"
                        .to_string(),
                ));
            }
            None => {
                state.bindings.insert(anchor.clone(), target.id.clone());
            }
            _ => {}
        }

        let log = SourceLog {
            adapter: CliAdapterKind::CopilotOtel,
            file: &canonical,
            execution_id: None,
            counter_start: "0",
            source_anchor: None,
            selection: Selection::default(),
        };
        // A file whose chat spans are exported but whose root invocation is
        // not yet is a normal mid-session state, and so is one whose tools
        // have finished before any chat span has. Skip the import this round
        // and keep the pending watermark instead of failing the watcher.
        if parsed.is_importable() {
            // The same verified snapshot and the same verified session the
            // check used are imported, so the check, the import and the
            // cursor never disagree.
            ingest_log_inner(
                log,
                (
                    RunSelection::explicit(target.id.clone(), Some(target.month.clone())),
                    producer_id.clone(),
                ),
                scope,
                ImportInput::Watch(&snapshot),
                cwd,
                cfg,
                cli,
            )?;
            *imports += 1;
        }

        // Map what a later round still needs back to the generations that hold
        // it and to physical byte offsets inside their files.
        let current = generation
            .as_deref()
            .map(|generation| (generation, current_start..snapshot.len() as u64));
        let kept = watch::retain(
            older,
            current,
            &parsed.pending_offsets(),
            |place, time_ms| parsed.has_span_started_by(place, time_ms),
        );
        if kept.given_up > 0 {
            let lang = if cli.json { Lang::En } else { cli.lang };
            cli.watch_warning(
                "pending_recovery_given_up",
                kept.given_up,
                msg!(lang, "copilot-recovery-given-up", count = kept.given_up),
            );
        }
        if kept.entries.is_empty() {
            state.pending.remove(&anchor);
        } else {
            state.pending.insert(anchor.clone(), kept.entries);
        }
        if !is_other {
            let entries = state.pending.get(&anchor).into_iter().flatten();
            state.committed_offset = entries
                .filter(|entry| entry.is_in(generation.as_deref().unwrap_or_default()))
                .map(|entry| entry.offset)
                .next()
                .unwrap_or(bytes.len() as u64);
        }
        if let Some(generation) = generation {
            let mut bytes = bytes.len() as u64;
            if current_parsed.diagnostics.content_attributes > 0 {
                bytes = sound_part(&raw, bytes);
            }
            state.read.insert(anchor, ReadTo { generation, bytes });
        }
        if hook_session.is_none() && !is_other {
            others = changed_sessions(&mut state, &canonical, &target.id);
            others.remove(&session_id);
        }
        // The lock covers this whole round, so the state read at the top is
        // still current and no merge is needed.
        watch::save(&state_path, &state)
            .map_err(|e| CliError::Runtime(e).coded("watch_state_failed"))?;

        if !others.is_empty() {
            continue;
        }
        if once {
            return Ok(());
        }
        // Drop the lock before sleeping: a hook of the same or another
        // session must not wait behind an idle watcher.
        drop(_lock);
        std::thread::sleep(std::time::Duration::from_millis(interval_ms));
    }
}

/// The path of the watched file, which names the state.
///
/// The file can be missing between its rename and the start of the next process.
/// The path must be the same then, also when `file` is a link to it.
fn watched_path(file: &Path) -> std::io::Result<PathBuf> {
    let mut path = file.to_path_buf();
    // As many links as Linux follows.
    for _ in 0..40 {
        if let Ok(path) = fs::canonicalize(&path) {
            return Ok(path);
        }
        let parent = path.parent().filter(|dir| !dir.as_os_str().is_empty());
        let directory = fs::canonicalize(parent.unwrap_or(Path::new(".")))?;
        let name = path.file_name().ok_or(std::io::ErrorKind::InvalidInput)?;
        path = directory.join(name);
        match fs::read_link(&path) {
            Ok(target) => path = directory.join(target),
            Err(_) => return Ok(path),
        }
    }
    Err(std::io::ErrorKind::InvalidInput.into())
}

const NOT_TEXT: &str = "Copilot OTel 文件不是 UTF-8 文本";

/// Why the watcher waits for a replaced file.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Wait {
    Missing,
    Ambiguous,
    /// An import refuses it, for this reason.
    Refused(String),
}

/// Warn of the replaced files that the watcher begins to wait for.
fn report_waiting<'a>(cli: &GlobalOpts, files: impl Iterator<Item = &'a (String, Wait)>) {
    let lang = if cli.json { Lang::En } else { cli.lang };
    let mut counts = BTreeMap::new();
    for (_, wait) in files {
        *counts.entry(wait).or_insert(0) += 1;
    }
    for (wait, count) in counts {
        let warning = match wait {
            Wait::Missing => msg!(lang, "copilot-rotated-file-missing", count = count),
            Wait::Ambiguous => msg!(lang, "copilot-rotated-file-ambiguous", count = count),
            Wait::Refused(reason) => msg!(
                lang,
                "copilot-rotated-file-refused",
                count = count,
                reason = reason
            ),
        };
        let code = match wait {
            Wait::Missing => "pending_recovery_unavailable",
            Wait::Ambiguous => "rotated_file_ambiguous",
            Wait::Refused(_) => "rotated_file_refused",
        };
        cli.watch_warning(code, count, warning);
    }
}

/// Whether an import has to read `text`, a replaced file. With `from`, it has to
/// only if a span of `session` is on a line from that byte on.
///
/// # Errors
/// Fails when an import would refuse the file.
fn takes<'r>(
    text: &str,
    from: Option<u64>,
    session: &str,
    run: &str,
    published: impl Fn(&str) -> Option<&'r EventEnvelope>,
) -> Result<bool, String> {
    if from.is_some_and(|from| text.len() as u64 <= from) {
        return Ok(false);
    }
    let mut parsed = copilot_otel::parse(text)?;
    if from.is_some_and(|from| !parsed.contains_session_from(session, from)) {
        return Ok(false);
    }
    parsed.retain_session(session);
    parsed.settle_tools(true, published);
    if parsed.is_importable() || parsed.diagnostics.content_attributes > 0 {
        parsed.events(run, "producer")?;
    }
    Ok(true)
}

/// The sessions of `target_run` that a round can do something for because of a
/// change in the replaced files: one has lines that no round of the session has
/// read, or one that the session waits for is there again or was corrected. The
/// latter need not name the session, because its part can be in another file.
///
/// The files that a session waits for can be of use only together. So when one of
/// them has changed, all are searched. If they are of no use, what was found of
/// each is recorded, so that they are not searched again before the next change.
/// A file that is away is one of them: its return is a change, also as it was.
///
/// A file that cannot be used is left to the next round of the session, which
/// reports it. So does the session of the current file, whose rounds read all of
/// these files as well.
fn changed_sessions(
    state: &mut watch::WatchState,
    canonical: &Path,
    target_run: &str,
) -> BTreeSet<String> {
    let copies = LazyCell::new(|| rotated_copies(canonical));
    let copies = |file: &Unread| {
        let copies = copies.get(&file.entry.generation);
        copies.map_or(&[][..], Vec::as_slice)
    };
    let has_changed = |file: &Unread| file.has_changed(copies(file));
    let is_new = |file: &Unread| !copies(file).is_empty() && file.last_found() != copies(file);
    let search = |entry: &PendingEvidence| match rotated_source(canonical, entry) {
        Archive::Found(text) => Some(copilot_otel::parse(&text).ok()),
        Archive::NotText(_) | Archive::Ambiguous => Some(None),
        // It can be within reach again without a change.
        Archive::Missing => None,
    };
    let mut sessions = BTreeSet::new();
    let mut parsed = HashMap::new();
    let own = state.bindings.iter().filter(|(_, run)| *run == target_run);
    let own: Vec<_> = own.map(|(key, _)| key.clone()).collect();
    for key in own {
        let Ok(anchor) = PublicAnchor::parse(&key) else {
            continue;
        };
        let mut files = state.held(&key);
        if !(files.iter().any(has_changed) && files.iter().any(is_new)) {
            files.retain(|file| copies(file).is_empty());
        }
        let unread = state.unread(&key).into_iter();
        files.extend(unread.filter(|file| is_new(file) && file.has_grown(copies(file))));
        let mut found = BTreeSet::new();
        let mut searched = Vec::new();
        for file in &files {
            // Another session can have read more of the file.
            let place = (file.entry.generation.clone(), file.entry.bytes);
            let parsed = match copies(file) {
                [] => &None,
                _ => parsed.entry(place).or_insert_with(|| search(&file.entry)),
            };
            let Some(parsed) = parsed else {
                searched.push((file, &[][..]));
                continue;
            };
            searched.push((file, copies(file)));
            let named = parsed.iter().flat_map(|parsed| {
                let named = parsed.source_sessions().into_iter();
                named.filter(|session| parsed.contains_session_from(session, file.read))
            });
            found.extend(
                named.filter(|session| PublicAnchor::derive(COPILOT_SESSION, session) == anchor),
            );
        }
        if found.is_empty() {
            searched.retain(|(file, copies)| file.last_found() != *copies);
            for (file, copies) in searched {
                state.searched_archive(&key, &file.entry.generation, copies.to_vec());
            }
        }
        sessions.extend(found);
    }
    sessions
}

/// The session whose archived evidence is still pending, when the current
/// generation names no session at all. Without one, the session that had a round
/// before and has lines in a replaced file which that round did not read.
///
/// A long invocation exports its chat spans first and its root only at the
/// end, so a generation that holds only the late root still belongs to the
/// session the archive is waiting for.
///
/// A candidate is considered only while it is still bound to `target_run`;
/// an anchor that another Run already owns is excluded before the ambiguity
/// check, because importing it here would fail that Run's ownership check
/// anyway.
///
/// A candidate is business-unique only when exactly one pending anchor has
/// exactly one session in exactly one readable archive. Anything else —
/// several pending sessions, or one anchor spread over several archives —
/// is ambiguous and is not guessed at.
///
/// # Errors
/// Fails with `copilot_ambiguous_session` when the archives hold more than
/// one plausible candidate, so the caller reports the ambiguity instead of
/// picking the first entry. Without a current generation there is nothing to
/// assign, so each session whose files have changed has its turn.
fn pending_session(
    state: &mut watch::WatchState,
    canonical: &Path,
    generation: &Option<String>,
    target_run: &str,
) -> Result<Option<String>, String> {
    if generation.is_none() {
        return Ok(changed_sessions(state, canonical, target_run).pop_first());
    }
    let mut candidates: BTreeSet<String> = BTreeSet::new();
    for key in state.pending.keys() {
        let owner = state.bindings.get(key);
        let is_own = owner.is_none_or(|owner| owner == target_run);
        let Some(anchor) = PublicAnchor::parse(key).ok().filter(|_| is_own) else {
            continue;
        };
        let mut found: BTreeSet<String> = BTreeSet::new();
        for pending in state.held(key) {
            let Archive::Found(text) = rotated_source(canonical, &pending.entry) else {
                continue;
            };
            let Ok(parsed) = copilot_otel::parse(&text) else {
                continue;
            };
            for session in parsed.source_sessions() {
                if PublicAnchor::derive(COPILOT_SESSION, &session) == anchor {
                    found.insert(session);
                }
            }
        }
        candidates.extend(found);
    }
    if candidates.is_empty() {
        candidates = changed_sessions(state, canonical, target_run);
    }
    match candidates.len() {
        0 => Ok(None),
        1 => Ok(candidates.pop_first()),
        _ => Err(
            "归档中存在多个可恢复的 source session，无法确定当前迟到 root 属于哪一个 (copilot_ambiguous_session)"
                .into(),
        ),
    }
}

/// Find the rotated file of `entry`: a file beside the current one whose name
/// starts with the same stem and whose first line is that of the generation.
///
/// The text is what the fingerprint was computed from, so the caller uses
/// one read for the session decision, the concatenation and the offset
/// write-back instead of re-opening the path.
fn rotated_source(canonical: &Path, entry: &PendingEvidence) -> Archive {
    let mut copies = Vec::new();
    for path in rotated_files(canonical) {
        match copy_of(&path, &entry.generation) {
            Ok(copy) => copies.extend(copy),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            // This one can be the archive, whatever the others are.
            Err(_) => return Archive::Missing,
        }
    }
    watch::archive(copies, entry.bytes)
}

/// The files beside the current one whose names start with the same stem.
fn rotated_files(canonical: &Path) -> Vec<PathBuf> {
    let names = canonical.parent().zip(canonical.file_stem());
    let Some((dir, stem)) = names else {
        return Vec::new();
    };
    let stem = stem.to_string_lossy();
    let files = fs::read_dir(dir).into_iter().flatten().flatten();
    files
        .map(|file| file.path())
        .filter(|path| {
            let is_beside = path.file_name() != canonical.file_name()
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(&*stem));
            is_beside && !fs::metadata(path).is_ok_and(|data| !data.is_file())
        })
        .collect()
}

/// The files beside the current one by their generation. Only their first lines
/// are read for this.
fn rotated_copies(canonical: &Path) -> HashMap<String, Vec<watch::Copy>> {
    let mut copies: HashMap<_, Vec<_>> = HashMap::new();
    for path in rotated_files(canonical) {
        if let Ok(copy) = open_copy(&path)
            && let Some(generation) = copy.generation
        {
            copies.entry(generation).or_default().push(copy.found);
        }
    }
    copies.values_mut().for_each(|copies| copies.sort());
    copies
}

/// A file of which only the first line has been read.
struct Opened {
    generation: Option<String>,
    first: Vec<u8>,
    rest: std::io::BufReader<fs::File>,
    found: watch::Copy,
}

fn open_copy(path: &Path) -> std::io::Result<Opened> {
    let file = fs::File::open(path)?;
    // The length that the directory lists can be old while the file is open.
    let data = file.metadata()?;
    let modified = data.modified().ok();
    let modified = modified.and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok());
    let modified_ns = modified.map_or(0, |time| time.as_nanos() as i64);
    let mut rest = std::io::BufReader::new(file);
    let mut first = Vec::new();
    rest.read_until(b'\n', &mut first)?;
    Ok(Opened {
        generation: watch::generation_fingerprint(&first),
        first,
        rest,
        found: (data.len(), modified_ns),
    })
}

/// The content of the file at `path` if its first line is that of `generation`.
/// Other files are not read further.
fn copy_of(path: &Path, generation: &str) -> std::io::Result<Option<Vec<u8>>> {
    let mut copy = open_copy(path)?;
    if copy.generation.as_deref() != Some(generation) {
        return Ok(None);
    }
    copy.rest.read_to_end(&mut copy.first)?;
    Ok(Some(copy.first))
}

fn handle_ingest(
    action: IngestCommand,
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    match action {
        IngestCommand::Locate(query) => locate::execute(query, cli),
        IngestCommand::Evidence(args) => args.execute(cli, cwd, cfg),
        IngestCommand::T3(args) => args.execute(cli, cwd, cfg),
        IngestCommand::Capabilities {
            harness,
            runtime,
            workflows,
        } => capabilities::execute(&harness, runtime.as_deref(), &workflows, cli),
        IngestCommand::Codex {
            progress,
            primary_source,
            host,
            file,
            target,
            execution_id,
            producer_id,
            counter_start,
            source_anchor,
            from_ordinal,
            to_ordinal,
            finalize,
        } => {
            let checkpoint = progress.bounds(cli)?;
            if checkpoint.is_some()
                && (!host.direct_confirmation()
                    || primary_source.is_some()
                    || (target.run.is_none() && target.expect_run.is_none())
                    || cli.repo.is_none()
                    || cli.data_repo.is_none())
            {
                return Err(checkpoint::unsupported(cli));
            }
            let log = SourceLog {
                adapter: CliAdapterKind::Codex,
                file: &file,
                execution_id: execution_id.as_deref(),
                counter_start: &counter_start,
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
                    checkpoint,
                    from_ordinal,
                    to_ordinal,
                    finalize,
                    ..Selection::default()
                },
            };
            if let Some(source) = primary_source {
                if producer_id.is_some() {
                    return Err(hosted::meter::invalid(cli));
                }
                let target = resolve_run_target(
                    cwd,
                    cfg,
                    cli,
                    target.run.ok_or_else(|| hosted::meter::invalid(cli))?,
                    target.year_month,
                )?;
                return host.meter(&log, &target, &source, cli);
            }
            host.ingest(log, (target, producer_id), cwd, cfg, cli)
        }

        IngestCommand::ClaudeCode {
            expect_selection,
            file,
            target,
            producer_id,
            source_anchor,
            since_ms,
            until_ms,
            finalize,
        } => {
            let log = SourceLog {
                adapter: CliAdapterKind::ClaudeCode,
                file: &file,
                execution_id: None,
                counter_start: "0",
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
                    since_ms,
                    until_ms,
                    finalize,
                    ..Selection::default()
                },
            };
            ingest_log(
                log,
                (target, producer_id),
                None,
                expect_selection.as_deref(),
                cwd,
                cfg,
                cli,
            )
        }

        IngestCommand::ClaudeCodeOtel {
            expect_selection,
            file,
            target,
            producer_id,
            source_anchor,
            since_ms,
            until_ms,
            finalize,
        } => {
            let log = SourceLog {
                adapter: CliAdapterKind::ClaudeCodeOtel,
                file: &file,
                execution_id: None,
                counter_start: "0",
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
                    since_ms,
                    until_ms,
                    finalize,
                    ..Selection::default()
                },
            };
            ingest_log(
                log,
                (target, producer_id),
                None,
                expect_selection.as_deref(),
                cwd,
                cfg,
                cli,
            )
        }

        IngestCommand::ClaudeCodeEvents {
            expect_selection,
            file,
            target,
            producer_id,
            source_anchor,
            since_ms,
            until_ms,
        } => {
            let log = SourceLog {
                adapter: CliAdapterKind::ClaudeCodeEvents,
                file: &file,
                execution_id: None,
                counter_start: "0",
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
                    since_ms,
                    until_ms,
                    ..Selection::default()
                },
            };
            ingest_log(
                log,
                (target, producer_id),
                None,
                expect_selection.as_deref(),
                cwd,
                cfg,
                cli,
            )
        }

        IngestCommand::CopilotOtel {
            expect_selection,
            file,
            run,
            producer_id,
            year_month,
            session,
        } => {
            let log = SourceLog {
                adapter: CliAdapterKind::CopilotOtel,
                file: &file,
                execution_id: None,
                counter_start: "0",
                source_anchor: None,
                selection: Selection::default(),
            };
            ingest_log(
                log,
                (RunSelection::explicit(run, year_month), producer_id),
                session.as_deref(),
                expect_selection.as_deref(),
                cwd,
                cfg,
                cli,
            )
        }

        IngestCommand::CopilotSession {
            file,
            run,
            year_month,
        } => reconcile_copilot_session(&file, run, year_month, cwd, cfg, cli),

        IngestCommand::Antigravity {
            host,
            file,
            target,
            producer_id,
            source_anchor,
            from_step,
            to_step,
            since_ms,
            until_ms,
            finalize,
        } => {
            let log = SourceLog {
                adapter: CliAdapterKind::Antigravity,
                file: &file,
                execution_id: None,
                counter_start: "0",
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
                    from_step,
                    to_step,
                    since_ms,
                    until_ms,
                    finalize,
                    ..Selection::default()
                },
            };
            host.ingest(log, (target, producer_id), cwd, cfg, cli)
        }

        IngestCommand::Mcode {
            expect_selection,
            file,
            target,
            producer_id,
            source_anchor,
            since_ms,
            until_ms,
            finalize,
        } => {
            let log = SourceLog {
                adapter: CliAdapterKind::Mcode,
                file: &file,
                execution_id: None,
                counter_start: "0",
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
                    since_ms,
                    until_ms,
                    finalize,
                    ..Selection::default()
                },
            };
            ingest_log(
                log,
                (target, producer_id),
                None,
                expect_selection.as_deref(),
                cwd,
                cfg,
                cli,
            )
        }

        IngestCommand::Zcode {
            expect_selection,
            file,
            target,
            producer_id,
            source_anchor,
            since_ms,
            until_ms,
            finalize,
        } => {
            let log = SourceLog {
                adapter: CliAdapterKind::Zcode,
                file: &file,
                execution_id: None,
                counter_start: "0",
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
                    since_ms,
                    until_ms,
                    finalize,
                    ..Selection::default()
                },
            };
            ingest_log(
                log,
                (target, producer_id),
                None,
                expect_selection.as_deref(),
                cwd,
                cfg,
                cli,
            )
        }

        IngestCommand::Opencode {
            expect_selection,
            file,
            target,
            producer_id,
            source_anchor,
            from_seq,
            to_seq,
            finalize,
        } => {
            let log = SourceLog {
                adapter: CliAdapterKind::Opencode,
                file: &file,
                execution_id: None,
                counter_start: "0",
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
                    from_seq,
                    to_seq,
                    finalize,
                    ..Selection::default()
                },
            };
            ingest_log(
                log,
                (target, producer_id),
                None,
                expect_selection.as_deref(),
                cwd,
                cfg,
                cli,
            )
        }

        IngestCommand::Inspect {
            adapter,
            progress,
            session,
            file,
            located,
            runtime,
            primary_source,
            agent_ref,
            evidence_file,
            receipts_only,
            year_month,
            run,
            execution_id,
            producer_id,
            counter_start,
            source_anchor,
            from_ordinal,
            to_ordinal,
            from_step,
            to_step,
            from_seq,
            to_seq,
            since_ms,
            until_ms,
            finalize,
            turns,
            previous_ended_ms,
        } => {
            let explicit_run = run.is_some();
            let checkpoint = progress.bounds(cli)?;
            if checkpoint.is_some()
                && (!matches!(adapter, CliAdapterKind::Codex)
                    || !explicit_run
                    || cli.repo.is_none()
                    || cli.data_repo.is_none()
                    || located.located_stdin
                    || evidence_file.is_some()
                    || turns
                    || located.harness.as_deref() == Some(capabilities::T3))
            {
                return Err(checkpoint::unsupported(cli));
            }
            let run = run.unwrap_or_else(|| INSPECT_RUN.to_owned());
            if session.is_some() && !matches!(adapter, CliAdapterKind::CopilotOtel) {
                return Err(CliError::Validation(
                    cli.error_text("direct-session", "invalid_session_selector"),
                ));
            }
            validate_run_id(&run).map_err(|err| {
                if located.located_stdin {
                    locate::Error::InvalidArguments.into()
                } else {
                    CliError::invalid_run_id(err)
                }
            })?;
            if !matches!(adapter, CliAdapterKind::Codex)
                && (from_ordinal.is_some() || to_ordinal.is_some())
            {
                return Err(CliError::Validation(
                    cli.error_text("ordinal-range", "序号筛选仅适用于 Codex Desktop"),
                ));
            }
            if !matches!(adapter, CliAdapterKind::Opencode)
                && (from_seq.is_some() || to_seq.is_some())
            {
                return Err(CliError::Validation(
                    cli.error_text("seq-range", "消息序号筛选仅适用于 OpenCode"),
                ));
            }
            match adapter {
                CliAdapterKind::Codex
                    if from_step.is_some()
                        || to_step.is_some()
                        || since_ms.is_some()
                        || until_ms.is_some() =>
                {
                    return Err(CliError::Validation(cli.bounds(
                        "Codex Desktop",
                        "--from-ordinal",
                        "--to-ordinal",
                    )));
                }
                CliAdapterKind::ClaudeCodeEvents if finalize => {
                    return Err(CliError::Validation(cli.error_text(
                        "events-finalize",
                        "Claude Code 会话事件不支持 --finalize：未结束的一轮没有用量",
                    )));
                }
                CliAdapterKind::ClaudeCode
                | CliAdapterKind::ClaudeCodeOtel
                | CliAdapterKind::ClaudeCodeEvents
                    if from_step.is_some() || to_step.is_some() =>
                {
                    return Err(CliError::Validation(cli.bounds(
                        "Claude Code",
                        "--since-ms",
                        "--until-ms",
                    )));
                }
                CliAdapterKind::Mcode if from_step.is_some() || to_step.is_some() => {
                    return Err(CliError::Validation(cli.bounds(
                        "MiniMax Code",
                        "--since-ms",
                        "--until-ms",
                    )));
                }
                CliAdapterKind::Zcode if from_step.is_some() || to_step.is_some() => {
                    return Err(CliError::Validation(cli.bounds(
                        "ZCode",
                        "--since-ms",
                        "--until-ms",
                    )));
                }
                CliAdapterKind::Opencode
                    if from_step.is_some()
                        || to_step.is_some()
                        || since_ms.is_some()
                        || until_ms.is_some() =>
                {
                    return Err(CliError::Validation(cli.bounds(
                        "OpenCode",
                        "--from-seq",
                        "--to-seq",
                    )));
                }
                CliAdapterKind::CopilotOtel | CliAdapterKind::CopilotSession
                    if from_ordinal.is_some()
                        || to_ordinal.is_some()
                        || from_step.is_some()
                        || to_step.is_some()
                        || from_seq.is_some()
                        || to_seq.is_some()
                        || since_ms.is_some()
                        || until_ms.is_some()
                        || finalize =>
                {
                    return Err(CliError::Validation(
                        "Copilot Phase 0 probe 只检查完整文件，不支持区间或 --finalize".into(),
                    ));
                }
                _ => {}
            }
            let harness = if located.located_stdin {
                None
            } else {
                located.harness.clone()
            };
            if let Some(id) = harness.as_deref() {
                capabilities::check_source(id, runtime.as_deref(), adapter, None, cli)?;
            }
            if turns {
                if !matches!(adapter, CliAdapterKind::ClaudeCodeEvents) {
                    return Err(CliError::Validation(cli.error_text(
                        "turns-source",
                        "--turns 仅适用于 Claude Code 会话事件",
                    )));
                }
                return list_turns(
                    file.as_deref().unwrap_or_else(|| Path::new("")),
                    source_anchor.as_deref(),
                    &claude_events::EventsFilter { since_ms, until_ms },
                    previous_ended_ms,
                    cli,
                );
            }
            let from_locate = located.located_stdin;
            let snapshot = located.recheck(adapter, source_anchor.as_deref())?;
            let mut log = SourceLog {
                adapter,
                file: file.as_deref().unwrap_or_else(|| Path::new("")),
                execution_id: execution_id.as_deref(),
                counter_start: &counter_start,
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
                    checkpoint,
                    from_ordinal,
                    to_ordinal,
                    from_step,
                    to_step,
                    from_seq,
                    to_seq,
                    since_ms,
                    until_ms,
                    finalize,
                },
            };
            if let Some(source) = primary_source {
                if harness.as_deref() != Some(agent_run_tracker::codex_meter::HARNESS)
                    || run == INSPECT_RUN
                    || runtime.as_deref() != Some(agent_run_tracker::execution::CODEX)
                    || agent_ref.is_some()
                {
                    return Err(hosted::meter::invalid(cli));
                }
                let target = resolve_run_target(cwd, cfg, cli, run, year_month)?;
                return hosted::meter::Input {
                    log: &log,
                    proof: evidence_file
                        .as_deref()
                        .ok_or_else(|| hosted::meter::invalid(cli))?,
                    primary: hosted::meter::primary(&source, cli)?,
                    target: &target,
                }
                .execute(None, cli);
            }
            let context = if let Some(proof) = evidence_file {
                if harness.as_deref() != Some(capabilities::T3)
                    || run == INSPECT_RUN
                    || cli.repo.is_none()
                    || cli.data_repo.is_none()
                {
                    return Err(hosted::Reason::Context.error(cli));
                }
                let target = resolve_run_target(cwd, cfg, cli, run.clone(), year_month.clone())?;
                let guard = hosted::Guard::read(
                    &mut log,
                    &proof,
                    runtime.as_deref(),
                    agent_ref.as_deref(),
                    &target,
                    cli,
                )?;
                Some((target, guard))
            } else {
                None
            };
            let copilot = CopilotScope {
                session: session.as_deref(),
                incomplete: false,
            };
            // Never infer a destination for a standalone preview. In particular,
            // a locate snapshot cannot authorize reopening an arbitrary path.
            let bind_direct = explicit_run
                && cli.data_repo.is_some()
                && cli.repo.is_some()
                && context.is_none()
                && !from_locate
                && harness.as_deref() != Some(capabilities::T3)
                && !matches!(adapter, CliAdapterKind::CopilotSession);
            let (source, direct_selection) = if bind_direct {
                let target = resolve_run_target(cwd, cfg, cli, run.clone(), year_month)?;
                if target.is_hosted()? {
                    return Err(hosted::Reason::Selection.error(cli));
                }
                let batch = direct::read(
                    &target,
                    &log,
                    &producer_id,
                    copilot,
                    direct::Input::Review(&target.contents()?),
                    cli,
                )?;
                (batch.source, batch.selection)
            } else {
                let source = read_source(
                    &log,
                    &run,
                    &producer_id,
                    context
                        .as_ref()
                        .map_or(CodexUsage::Project, |(_, guard)| guard.codex_usage()),
                    context
                        .as_ref()
                        .map(|(_, g)| g.snapshot.as_str())
                        .or(snapshot.as_deref()),
                    None,
                    copilot,
                )
                .map_err(|e| {
                    if from_locate {
                        locate::Error::InvalidLog.into()
                    } else if context.is_some() {
                        hosted::Reason::Native.error(cli)
                    } else {
                        e
                    }
                })?;
                (source, None)
            };
            let SourceOutput {
                preview,
                mut events,
                codex: mut diagnostics,
                pending,
                otel,
                claude_events,
                mcode,
                zcode,
                opencode,
                copilot_otel,
                copilot_session,
                copilot_parsed: _,
                content_digest: _,
                content_len: _,
            } = source;
            let mut violations = Vec::new();
            for ev in &events {
                if let Err(mut errs) = check_public_redaction(ev) {
                    violations.append(&mut errs);
                }
            }
            if from_locate && !violations.is_empty() {
                return Err(locate::Error::Redaction.into());
            }
            let direct_selection = direct_selection.filter(|_| violations.is_empty());
            let authorization = if let Some((target, guard)) = context {
                if !violations.is_empty() {
                    return Err(hosted::Reason::Redaction.error(cli));
                }
                let batch = guard.bind(
                    &target,
                    &target.contents()?,
                    &log,
                    (&mut events, diagnostics.as_ref()),
                    receipts_only,
                    cli,
                )?;
                batch.preview(
                    &target,
                    &events,
                    diagnostics.as_ref().map(|d| (log.selection.desktop(), d)),
                    cli,
                )?;
                if batch.complete_usage
                    && let Some(diag) = &mut diagnostics
                {
                    diag.gap_reasons.remove("missing_usage");
                }
                Some(batch)
            } else {
                None
            };
            let mut counts = record_counts(&events);
            let attempts = diagnostics
                .as_ref()
                .and_then(|d| d.hosted_tools.as_ref())
                .map_or(0, |t| t.attempts);
            counts.tools += attempts;
            let parsed = events.len() + attempts;
            let request_coverage = (harness.is_some()
                || matches!(adapter, CliAdapterKind::Codex | CliAdapterKind::Antigravity))
            .then(|| agent_run_tracker::request_coverage::selected(&events).resolve());
            let mut report = inspect::describe(
                &log,
                diagnostics.as_ref(),
                &events,
                preview,
                violations.is_empty(),
            );
            if let Some(id) = harness.as_deref() {
                report.bind_context(id, runtime.as_deref(), adapter, cli)?;
            }
            debug_assert_eq!(
                report.usage_records(),
                counts.requests + counts.turn_usage_records
            );
            if cli.json {
                let mut fields = json!({
                    "ok": violations.is_empty(),
                    "dry_run": true,
                    "identity": report.identity,
                    "range": report.range,
                    "events": parsed,
                    "requests": counts.requests,
                    "tools": counts.tools,
                    "child_tools": counts.child_tools,
                    "redaction_violations": violations,
                });
                if let Some(coverage) = &request_coverage {
                    fields["request_coverage"] = json!(coverage);
                }
                if let Some(batch) = &authorization {
                    fields["selection"] = json!(batch.selection);
                    fields["binding"] = batch.summary();
                } else if let Some(selection) = direct_selection {
                    fields["selection"] = json!(selection);
                }
                if claude_events.is_some() {
                    fields["request_count_known"] = json!(false);
                    fields["turn_usage_records"] = json!(counts.turn_usage_records);
                }
                if let Some(mcode_pending) = &mcode {
                    fields["pending_tools"] = json!(mcode_pending.pending_tools);
                    fields["incomplete_tail"] = json!(mcode_pending.incomplete_tail);
                }
                if let Some(probe) = &copilot_otel {
                    fields["phase0_copilot_otel"] = json!(probe);
                }
                if let Some(probe) = &copilot_session {
                    fields["phase0_copilot_session"] = json!(probe);
                }
                println!(
                    "{}",
                    json!(IngestResult {
                        fields,
                        codex: diagnostics.as_ref(),
                        claude: pending.as_ref(),
                        otel: otel.as_ref(),
                        claude_events: claude_events.as_ref(),
                        zcode: zcode.as_ref(),
                        opencode: opencode.as_ref(),
                    })
                );
            } else {
                println!("{}", msg!(cli.lang, "parsed", n = parsed));
                if let Some(batch) = &authorization {
                    if let Some(review) = batch.backfill_summary() {
                        cli.lang.field("host-backfill", 18, review);
                    }
                    cli.lang.field("selection", 18, &batch.selection);
                } else if let Some(selection) = direct_selection {
                    cli.lang.field("selection", 18, selection);
                }
                if claude_events.is_some() {
                    cli.lang
                        .field("turn-usage-records", 18, counts.turn_usage_records);
                } else {
                    cli.lang.field("requests", 10, counts.requests);
                }
                cli.lang.field("tools", 10, counts.tools);
                if let Some(coverage) = request_coverage {
                    cli.lang
                        .field("observed-requests", 18, coverage.observed_request_count);
                    cli.lang.field(
                        "exact-requests",
                        18,
                        coverage
                            .exact_request_count
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| cli.lang.text("unknown")),
                    );
                }
                cli.lang.field("child-tools", 12, counts.child_tools);
                report.print(cli.lang);
                if let Some(diag) = &diagnostics {
                    print_codex_diagnostics(cli.lang, diag);
                }
                if let Some(pending) = &pending {
                    print_pending(cli.lang, pending);
                }
                if let Some(probe) = &copilot_otel {
                    println!(
                        "Phase 0 Copilot OTel probe (inspect-only): {}",
                        serde_json::to_string_pretty(probe)
                            .expect("serializing Copilot OTel diagnostics cannot fail")
                    );
                }
                if let Some(probe) = &copilot_session {
                    println!(
                        "Phase 0 Copilot session probe (inspect-only): {}",
                        serde_json::to_string_pretty(probe)
                            .expect("serializing Copilot session diagnostics cannot fail")
                    );
                }
                if let Some(diag) = &otel {
                    print_otel_diagnostics(cli.lang, diag);
                }
                if let Some(diagnostics) = &claude_events {
                    print_event_diagnostics(cli.lang, diagnostics);
                }
                if let Some(mcode_pending) = &mcode {
                    print_mcode_pending(cli.lang, mcode_pending);
                }
                if let Some(diagnostics) = &zcode {
                    print_zcode_diagnostics(cli.lang, diagnostics);
                }
                if let Some(diagnostics) = &opencode {
                    print_opencode_diagnostics(cli.lang, diagnostics);
                }
                if violations.is_empty() {
                    cli.lang
                        .field("redaction", 10, cli.lang.text("redaction-pass"));
                } else {
                    cli.lang.field(
                        "redaction",
                        10,
                        msg!(cli.lang, "redaction-fail", n = violations.len()),
                    );
                    for v in &violations {
                        eprintln!("    - {}", cli.lang.diagnostic(&v.to_string()));
                    }
                }
            }
            if violations.is_empty() {
                Ok(())
            } else {
                Err(
                    CliError::Validation(cli.error_text("redaction-violation", "预检发现脱敏违规"))
                        .details(json!({"code":"redaction","stdout":"receipt"})),
                )
            }
        }
    }
}

fn handle_sync(
    action: SyncCommand,
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    let data_repo = resolve_data_repo(cli.data_repo.as_deref(), cfg)?;
    let repo = repo_key(
        &repos_dir(&data_repo),
        &resolve_repo_name(cli.repo.as_deref(), cfg),
    )?;

    match action {
        SyncCommand::Links {
            file,
            dry_run,
            expect,
        } => {
            use std::io::Read;
            const LIMIT: u64 = 8 * 1024 * 1024;
            if !fs::symlink_metadata(&file).is_ok_and(|m| m.is_file()) {
                return Err(CliError::Links("invalid_batch_file"));
            }
            let mut bytes = Vec::new();
            fs::File::open(file)
                .and_then(|f| f.take(LIMIT + 1).read_to_end(&mut bytes))
                .map_err(|_| CliError::Links("read_failed"))?;
            if bytes.len() as u64 > LIMIT {
                return Err(CliError::Links("batch_too_large"));
            }
            let result = agent_run_tracker::store::links::sync_links(
                &data_repo,
                &repo,
                &bytes,
                dry_run,
                expect.as_deref(),
            )
            .map_err(CliError::Links)?;
            if cli.json {
                println!("{}", json!(result));
            } else {
                println!(
                    "{}",
                    msg!(
                        cli.lang,
                        "sync-links",
                        mode = cli
                            .lang
                            .text(if dry_run { "sync-preview" } else { "sync-done" }),
                        added = result.added,
                        duplicates = result.duplicates,
                        preview = result.preview
                    )
                );
                print!(
                    "{}",
                    report::Text::new(true, cli.lang).linked_summary(&result.linked)
                );
            }
            Ok(())
        }
        SyncCommand::Pr {
            pr,
            git_repo,
            pr_range,
            main_range,
            rewrite,
            drop_rewrite,
            keep_base,
            task,
            rework_rounds,
            first_review_passed,
        } => {
            if cli.json {
                require_utf8_path(&data_repo, "数据仓")?;
            }
            check_dataset(&data_repo, &repo, task.as_slice())?;
            let repo_dir = git_repo.unwrap_or_else(|| cwd.to_path_buf());
            let pr_commits = read_git_commits(&repo_dir, &pr_range)?;
            let main_commits = read_git_commits(&repo_dir, &main_range)?;
            // patch-id 不同时的复放取证：合并基取每个提交自己的父提交。能力不足时退回
            // patch-id 判定并写明原因，不静默当作已解析。
            let replay_supported = git_merge_tree_replay_supported(&repo_dir);
            let mut replay_attempted = 0usize;
            let mut replay_matched = 0usize;
            let mut replay_unavailable = 0usize;
            let mut replay_unsupported = 0usize;
            let mappings =
                map_rebased_commits_with_replay(&pr_commits, &main_commits, |original, landed| {
                    if !replay_supported {
                        replay_unavailable += 1;
                        replay_unsupported += 1;
                        return ReplayVerdict::Unavailable(ReplayUnavailable::MergeTreeUnsupported);
                    }
                    replay_attempted += 1;
                    let outcome = verify_rebased_replay(&repo_dir, &original.oid, &landed.oid);
                    if let Some(detail) = &outcome.diagnostic {
                        // Git 原始错误文本可能含本机路径，只写本地诊断，不进入记录。
                        cli.warning(
                            "replay_unavailable",
                            format!(
                                "art: replay of {} could not be completed: {detail}",
                                &original.oid[..original.oid.len().min(12)]
                            ),
                        );
                    }
                    match outcome.verdict {
                        ReplayVerdict::Matched => replay_matched += 1,
                        ReplayVerdict::Unavailable(_) => replay_unavailable += 1,
                        _ => {}
                    }
                    outcome.verdict
                });
            let resolved = mappings.iter().filter(|m| m.main_oid.is_some()).count();
            let record = PrSyncRecord {
                schema_version: SCHEMA_VERSION,
                repo: repo.clone(),
                pr_number: pr,
                task_id: task,
                merged: true,
                review_rework_rounds: rework_rounds,
                first_review_passed,
                commit_mappings: mappings,
                commit_rewrites: Vec::new(),
            };
            let (path, links) =
                sync_pr_with_rewrites(&data_repo, &repo, &record, &drop_rewrite, |verified| {
                    verify_rewrites_with_diagnostics(
                        &repo_dir,
                        &pr_commits,
                        &rewrite,
                        &keep_base,
                        verified,
                        |message| cli.warning("rewrite_replay_unavailable", message),
                    )
                })?;
            if cli.json {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "pr": pr,
                        "review_rework_rounds": rework_rounds,
                        "total_commits": record.commit_mappings.len(),
                        "run_links": links,
                        "resolved": resolved,
                        "replay": {
                            "supported": replay_supported,
                            "attempted": replay_attempted,
                            "matched": replay_matched,
                            "unavailable": replay_unavailable,
                        },
                        "path": path,
                    })
                );
            } else if !cli.quiet {
                println!(
                    "{}",
                    msg!(
                        cli.lang,
                        "sync-pr",
                        pr = pr,
                        resolved = resolved,
                        total = record.commit_mappings.len(),
                        rounds = rework_rounds
                            .map(|n| n.to_string())
                            .unwrap_or_else(|| cli.lang.text("na")),
                        path = path.display()
                    )
                );
                if let Some(links) = links {
                    println!(
                        "{}",
                        msg!(
                            cli.lang,
                            "sync-pr-rewrites",
                            resolved = links.resolved,
                            total = links.total
                        )
                    );
                }
                if replay_unsupported > 0 {
                    println!(
                        "{}",
                        msg!(
                            cli.lang,
                            "sync-pr-replay-unavailable",
                            reason = ReplayUnavailable::MergeTreeUnsupported.reason(),
                            count = replay_unsupported
                        )
                    );
                }
                if replay_unavailable > replay_unsupported {
                    println!(
                        "{}",
                        msg!(
                            cli.lang,
                            "sync-pr-replay-failed",
                            count = replay_unavailable - replay_unsupported
                        )
                    );
                }
                if replay_attempted > 0 {
                    println!(
                        "{}",
                        msg!(
                            cli.lang,
                            "sync-pr-replay",
                            matched = replay_matched,
                            attempted = replay_attempted
                        )
                    );
                }
            }
            Ok(())
        }

        SyncCommand::Task {
            issue,
            task,
            status,
            note,
        } => {
            if cli.json {
                require_utf8_path(&data_repo, "数据仓")?;
            }
            check_dataset(&data_repo, &repo, std::slice::from_ref(&task))?;
            let record = TaskClosureRecord {
                schema_version: SCHEMA_VERSION,
                repo: repo.clone(),
                task_id: task.clone(),
                status: status.clone(),
                note,
                recorded_at_ms: now_ms(),
            };
            let path = write_task_closure_file(&data_repo, &repo, issue, &record)?;
            if cli.json {
                println!(
                    "{}",
                    json!({ "ok": true, "task_id": task, "status": status, "path": path })
                );
            } else if !cli.quiet {
                println!(
                    "{}",
                    msg!(
                        cli.lang,
                        "sync-task",
                        task = task,
                        status = status,
                        path = path.display()
                    )
                );
            }
            Ok(())
        }

        SyncCommand::Rebuild { db } => {
            let db_path = db
                .or_else(|| cfg.default_db_path.clone())
                .unwrap_or_else(|| data_repo.join(".cache").join("telemetry.db"));
            // rebuild 返回最终缓存路径。必须在删除旧文件前核验，数据仓只是输入。
            require_utf8_path(&db_path, "SQLite 缓存")?;
            let mut store = query_store(Some(&db_path), cfg)?;
            let ingested = store
                .rebuild_repo_dir(&repos_dir(&data_repo).join(&repo))
                .map_err(CliError::projection)?;
            if cli.json {
                println!(
                    "{}",
                    json!({ "ok": true, "db": db_path, "events_ingested": ingested })
                );
            } else if !cli.quiet {
                println!(
                    "{}",
                    msg!(
                        cli.lang,
                        "rebuilt",
                        count = ingested,
                        path = db_path.display()
                    )
                );
            }
            Ok(())
        }
    }
}

enum ReportOutput {
    Text(report::Text),
    Json,
    MinifiedJson,
}

impl ReportOutput {
    fn print<T: Serialize>(
        self,
        value: &T,
        render: impl FnOnce(report::Text, &T) -> String,
    ) -> Result<(), CliError> {
        if let Self::Text(text) = self {
            print!("{}", render(text, value));
            return Ok(());
        }
        self.print_json(value)
    }

    fn print_json(self, value: &impl Serialize) -> Result<(), CliError> {
        let json = match self {
            Self::Text(_) => return Err(CliError::Validation("invalid_arguments".into())),
            Self::Json => serde_json::to_string_pretty(value),
            Self::MinifiedJson => serde_json::to_string(value),
        };
        println!("{}", json.map_err(|e| e.to_string())?);
        Ok(())
    }
}

fn handle_report(
    action: ReportCommand,
    output: ReportOutput,
    cfg: &UserConfig,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    let data_repo = resolve_data_repo(cli.data_repo.as_deref(), cfg)?;
    let repo = resolve_repo_name(cli.repo.as_deref(), cfg);

    match action {
        ReportCommand::Links {
            task_id,
            run,
            same_clock,
            db,
        } => {
            let repo = repo_key(&repos_dir(&data_repo), &repo)?;
            agent_run_tracker::store::links::check_link_task(&data_repo, &repo, &task_id)
                .map_err(CliError::Links)?;
            let result = query_records(&data_repo, &repo, db.as_deref(), cfg, |store| {
                store
                    .report_links(&task_id, run.as_deref(), same_clock)
                    .map_err(CliError::Links)
            })?;
            output.print(&result, report::Text::links)
        }
        ReportCommand::Task {
            task_id,
            db,
            members,
            mut include_task,
            projection,
        } => {
            let primary = parse_work_item(&task_id).map_err(CliError::invalid_work_item)?;
            for extra in &include_task {
                if parse_work_item(extra)
                    .map_err(CliError::invalid_work_item)?
                    .repository
                    != primary.repository
                {
                    return Err(CliError::Validation("member_work_item_elsewhere".into())
                        .coded("member_work_item_elsewhere"));
                }
            }
            include_task.push(task_id.clone());
            let summary = query_records(&data_repo, &repo, db.as_deref(), cfg, |store| {
                Ok(store.task_member_summary(&task_id, &include_task, members)?)
            })?;
            if projection.requested() {
                output.print_json(&projection.select(&summary))
            } else {
                output.print(&summary, report::Text::task)
            }
        }

        ReportCommand::Runs {
            task_id,
            run,
            failed_or_cancelled,
            incomplete,
            unmeasured,
            db,
        } => {
            let report = query_records(&data_repo, &repo, db.as_deref(), cfg, |store| {
                let filter = RunFilter {
                    run_id: run.as_deref(),
                    failed_or_cancelled,
                    incomplete,
                    unmeasured,
                };
                Ok(store.filtered_run_details(&task_id, filter)?)
            })?;
            output.print(&report, report::Text::runs)
        }
        ReportCommand::Breakdown {
            task_id,
            by,
            same_clock,
            db,
        } => {
            let report = query_records(&data_repo, &repo, db.as_deref(), cfg, |store| {
                Ok(store.task_breakdown(&task_id, by, same_clock)?)
            })?;
            output.print(&report, report::Text::breakdown)
        }
        ReportCommand::Compare { cohort, db } => {
            use std::io::Read;
            // Read once, before opening (and potentially resetting) a cache.
            if !fs::metadata(&cohort).map_err(|e| e.to_string())?.is_file() {
                return Err(CliError::Validation("invalid_cohort".into()));
            }
            let file = fs::File::open(cohort).map_err(|e| e.to_string())?;
            let mut bytes = Vec::new();
            const LIMIT: u64 = 8 * 1024 * 1024;
            if !file.metadata().map_err(|e| e.to_string())?.is_file()
                || file
                    .take(LIMIT + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| e.to_string())? as u64
                    > LIMIT
            {
                return Err(CliError::Validation("invalid_cohort".into()));
            }
            let repos = repos_dir(&data_repo);
            let key = repo_key(&repos, &repo)?;
            let datasets = Datasets::load(&data_repo)?;
            let repository = datasets
                .as_ref()
                .and_then(|d| d.work_items(&key))
                .ok_or_else(|| CliError::Validation("undeclared_dataset".into()))?;
            let cohort = Cohort::parse(&bytes, &key, repository)
                .map_err(|code| CliError::Validation(code.into()))?;
            let report =
                query_store(db.as_deref(), cfg)?.compare_repo_dir(&repos.join(key), cohort)?;
            output.print(&report, report::Text::compare)
        }
        ReportCommand::Summary { db } => {
            let summary = query_records(&data_repo, &repo, db.as_deref(), cfg, |store| {
                Ok(store.global_summary()?)
            })?;
            output.print(&summary, report::Text::summary)
        }

        ReportCommand::Doctor { db } => {
            let mut doctor = query_records(&data_repo, &repo, db.as_deref(), cfg, |store| {
                Ok(store.doctor_report()?)
            })?;
            doctor.art_pin = Some(pin::check_remote_head(
                &data_repo,
                &version::build().local(),
            ));
            output.print(&doctor, report::Text::doctor)
        }
    }
}

/// Tells the user about a pin this build does not match, on stderr.
fn print_pin_notice(check: &PinCheck, lang: Lang) {
    if check.needs_notice() {
        let notice = version::pin_message(check, lang);
        eprintln!("{}", msg!(lang, "notice", notice = notice));
    }
}

fn render_publish(report: &PublishReport, lang: Lang) {
    lang.field("selection", 18, &report.selection);
    if let Some(scope) = &report.member_scope {
        lang.field(
            "member-tasks",
            18,
            scope
                .affected_tasks
                .iter()
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
        );
        if !scope.required_runs.is_empty() {
            lang.field(
                "member-dependencies",
                18,
                scope
                    .required_runs
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
    }
    let unit = report
        .task
        .as_deref()
        .or(report.run.as_deref())
        .unwrap_or_default();
    let base = format!("{}/{} ({})", report.remote, report.base_branch, report.base);
    if !report.has_changes() {
        println!(
            "{}",
            msg!(lang, "publish-unchanged", unit = unit, base = base)
        );
    } else if report.dry_run {
        println!("{}", msg!(lang, "publish-dry", unit = unit, base = base));
        if report.base_current == Some(false) {
            println!("  {}", lang.text("publish-fetch"));
        }
    } else if report.published {
        println!("{}", msg!(lang, "published", unit = unit, base = base));
    } else {
        println!("{}", msg!(lang, "not-pushed", unit = unit));
    }
    for file in &report.files {
        let status = match file.status {
            FileStatus::Added => "added",
            FileStatus::Appended => "appended",
            FileStatus::Updated => "updated",
            FileStatus::Unchanged => "unchanged",
        };
        println!(
            "  {} {}",
            i18n::padded(&lang.text(status), 9, false),
            file.path
        );
    }
    if let (Some(branch), true) = (&report.branch, report.has_changes()) {
        lang.field("branch", 8, branch);
    }
    if let Some(commit) = &report.commit {
        lang.field("commit", 8, commit);
    }
    if let Some(pr) = &report.pull_request {
        let created = match pr.created {
            Some(true) => "opened",
            Some(false) => "reused",
            None => "found-open",
        };
        let state = lang.text(created);
        let status = match (pr.in_merge_queue, pr.auto_merge) {
            (Some(true), _) => msg!(lang, "queued", state = state),
            (Some(false), Some(true)) => msg!(lang, "auto-merge-on", state = state),
            (Some(false), Some(false)) => msg!(lang, "auto-merge-off", state = state),
            // An unknown merge queue is never shown as not queued.
            (None, Some(true)) => msg!(lang, "auto-merge-on-queue-unknown", state = state),
            (None, Some(false)) => msg!(lang, "auto-merge-off-queue-unknown", state = state),
            _ => state,
        };
        println!("  PR      : {} ({status})", pr.url);
        if let Some(reason) = &pr.merge_queue_unknown {
            println!("  {}", msg!(lang, "merge-queue-unknown", reason = reason));
        }
    }
}

fn render_run_table(rows: &[RunListRow], lang: Lang) {
    if rows.is_empty() {
        println!("{}", lang.text("empty-run-list"));
        return;
    }
    let row = |values: [&str; 7]| {
        let fields = values
            .into_iter()
            .zip([30, 14, 10, 10, 7, 8, 0])
            .enumerate()
            .map(|(i, (s, width))| i18n::padded(s, width, i == 4 || i == 5));
        println!("{}", fields.collect::<Vec<_>>().join("  "));
    };
    let labels = [
        "run-id",
        "role",
        "status",
        "completeness",
        "commits",
        "wall",
        "run-tasks",
    ]
    .map(|key| lang.text(key));
    row(labels.each_ref().map(String::as_str));
    for r in rows {
        let mut tasks = if r.task_ids.is_empty() {
            lang.text("none")
        } else {
            r.task_ids.join(", ")
        };
        if r.shared {
            tasks.push_str("  ");
            tasks.push_str(&lang.text("shared"));
        }
        row([
            &r.run_id,
            &r.role,
            r.status.as_deref().unwrap_or(&lang.text("active")),
            r.completeness.as_deref().unwrap_or(&lang.text("unknown")),
            &r.commit_count.to_string(),
            &r.wall_time_ms
                .map(format_ms)
                .unwrap_or_else(|| lang.text("na")),
            &tasks,
        ]);
    }
}
