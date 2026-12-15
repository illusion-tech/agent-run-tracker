//! `art` (`agent-run-tracker`) CLI 入口。
//!
//! 退出码约定：
//! - `0`：成功
//! - `1`：运行时 / IO / 参数错误
//! - `2`：契约或公开脱敏校验失败

mod capabilities;
mod inspect;
mod locate;
mod registry;
mod report;
mod run_end;
mod run_restore;

use std::borrow::Cow;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::{CommandFactory, Parser, Subcommand, ValueEnum};
use serde::Serialize;
use serde_json::json;

use agent_run_tracker::adapters::claude_transcript::{
    Pending as TranscriptPending, TranscriptFilter,
};
use agent_run_tracker::adapters::{
    antigravity, claude_code, claude_otlp, codex, mcode, opencode, zcode,
};
use agent_run_tracker::baseline::check_against_base;
use agent_run_tracker::config::{
    ActiveRun, ActiveRunLock, UserConfig, configured_data_repo, current_head_oid, load_active_run,
    load_user_config, persist_producer_id, resolve_data_repo, resolve_or_prepare_producer_id,
    resolve_repo_name, save_user_config,
};
use agent_run_tracker::git_sync::{map_rebased_commits, read_git_commits};
use agent_run_tracker::identity::{ArtCliEvent, RecordKey};
use agent_run_tracker::layout::{repo_key, repos_dir, validate_repo_key, validate_year_month};
use agent_run_tracker::publish::{
    FileStatus, GhCli, MergeMethod, PublishError, Report as PublishReport,
    Request as PublishRequest, Unit, Via, publish,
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
    Datasets, dataset_violation, parse_work_item, work_item_violation,
};
use agent_run_tracker::write::{
    CommitReport, DataRepo, RunOpen, RunRef, RunTxn, WriteError, resolve_run_file,
    write_pr_sync_file, write_task_closure_file,
};

#[derive(Debug)]
struct GlobalOpts {
    data_repo: Option<PathBuf>,
    repo: Option<String>,
    json: bool,
    quiet: bool,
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

impl From<PublishError> for CliError {
    fn from(err: PublishError) -> Self {
        match err.report.map(|report| serde_json::to_value(*report)) {
            Some(Ok(done)) => Self::Detailed(err.error, done),
            _ => err.error.into(),
        }
    }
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
#[command(
    name = "art",
    version,
    about = "Agent Run Tracker — 可信采集、去重脱敏与任务级汇总 CLI"
)]
struct Cli {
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

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// 初始化本机默认配置（绑定默认数据仓路径与仓库名）。
    Init {
        /// 默认 JSONL 数据仓根目录。
        #[arg(long)]
        data_repo: PathBuf,
        /// 默认目标仓库名。
        #[arg(long, default_value = "laneflow")]
        repo: String,
        /// 可选本地 SQLite 缓存路径。
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 生成一个新的符合契约 §3.1 规范的 `run_<26 位小写 ULID>`。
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
        action: IngestCommand,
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
        #[arg(long, global = true)]
        minify: bool,
        #[command(subcommand)]
        action: ReportCommand,
    },

    /// 校验公开 JSONL 数据仓的 Schema、文件名一致性、脱敏红线与幂等键唯一性。
    Validate {
        /// 数据仓根目录。省略时依次取 --data-repo、非空 ART_DATA_REPO、用户默认值和当前目录。
        #[arg(value_name = "DATA_REPO")]
        root: Option<PathBuf>,

        /// 再对照这个 Git 提交检查：其中已有的 Run 文件只能追加，已有的 Run 文件与 PR、Task 记录不能删除或移动。
        #[arg(long, value_name = "REV")]
        base: Option<String>,
    },

    /// 把一个工作项或一个 Run 的记录发布到数据仓的远端：在临时 worktree 中对照远端基线校验后提交，再推送或开 PR。数据仓当前的工作树不变。
    Publish {
        /// 发布关联该工作项的全部 Run 文件（含同时关联其他工作项的 Run），以及该工作项的 PR 与 Task 记录。
        #[arg(
            long,
            value_name = "TASK_ID",
            conflicts_with = "run",
            required_unless_present = "run"
        )]
        task: Option<String>,

        /// 只发布这个 Run 的文件。
        #[arg(long, value_name = "RUN_ID")]
        run: Option<String>,

        /// 发布方式：pr 推送本发布单位的分支并开 PR；push 直接推送到基线分支。
        #[arg(long, value_enum)]
        via: CliVia,

        /// 开出或复用 PR 后，在其头部仍是本次发布的提交时打开自动合并（仅 --via pr）。省略时，复用的 PR 保持原有的自动合并状态。
        #[arg(long)]
        auto_merge: bool,

        /// 自动合并的方式；数据仓有合并队列时可省略。
        #[arg(long, value_enum, requires = "auto_merge")]
        merge_method: Option<CliMergeMethod>,

        /// 数据仓的远端名称。
        #[arg(long, default_value = "origin")]
        remote: String,

        /// 基线分支，缺省取远端的默认分支。
        #[arg(long)]
        base_branch: Option<String>,

        /// 只列出将要发布的文件及其与基线的差异：不抓取、不建分支、不推送，基线取本地的远端跟踪分支。
        #[arg(long)]
        dry_run: bool,
    },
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
    Antigravity,
    Mcode,
    Zcode,
    Opencode,
}

#[derive(Subcommand)]
enum RunCommand {
    /// 在空闲 Git 工作树中写入 `run_started` 并激活新 Run，拒绝覆盖已有指针。
    Start {
        /// 关联工作项 ID（如 `gh:illusion-tech/laneflow#1684`），可重复给出；开工时没有的可之后用 `run link-task` 补充，结束前至少关联一个。
        #[arg(long = "task", value_name = "TASK_ID")]
        task: Vec<String>,
        /// 运行角色。
        #[arg(long, value_enum, default_value_t = CliRunRole::Implementation)]
        role: CliRunRole,
        /// 已登记 Harness 规范 ID（如 `openai/codex/cli`）。
        #[arg(long)]
        harness: String,
        /// Harness 版本号。
        #[arg(long, default_value = "unknown")]
        harness_version: String,
        /// 可选父 Run ID（子 Agent 场景）。
        #[arg(long)]
        parent: Option<String>,
        /// 目标年月分桶（`YYYY-MM`，缺省按当前 UTC 日期计算）。
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 查看当前 worktree 的活动 Run 上下文。
    Status,

    /// 为当前（或指定）Run 追加关联工作项。只增不删：已关联的工作项不重复写入，Run 结束后拒绝新的关联。
    LinkTask {
        /// 工作项 ID（如 `gh:illusion-tech/laneflow#1742`），可重复给出。
        #[arg(long = "task", value_name = "TASK_ID", required = true)]
        task: Vec<String>,
        /// 显式指定 Run ID（缺省取当前 worktree 活动 Run）。
        #[arg(long)]
        run: Option<String>,
        /// 显式指定年月分桶（显式传 --run 时必填）。
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 将提交关联到当前（或指定）Run。
    LinkCommit {
        /// 原始提交 OID（缺省取当前目录 Git HEAD）。
        #[arg(long)]
        oid: Option<String>,
        /// 关联 PR 编号。
        #[arg(long)]
        pr: Option<u64>,
        /// 关联角色（主运行作者或辅助贡献）。
        #[arg(long, value_enum, default_value_t = CliLinkRole::PrimaryAuthor)]
        role: CliLinkRole,
        /// 显式指定 Run ID（缺省取当前 worktree 活动 Run）。
        #[arg(long)]
        run: Option<String>,
        /// 显式指定年月分桶（显式传 --run 时必填）。
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 按原记录的起点结束 Run。隐式结束可复用已有终态并清理指针，显式 --run 保留指针。
    /// 终态只记录 Run 如何结束，不含用量或成本；token 与估算成本用 `art report task <TASK_ID>` 查看，由各 Run 的记录汇总。
    End {
        /// 终态。
        #[arg(long, value_enum)]
        status: CliRunStatus,
        /// 采集完整度。
        #[arg(long, value_enum, default_value_t = CliCompleteness::Complete)]
        completeness: CliCompleteness,
        /// 采集缺口原因（completeness 非 complete 时建议填写）。
        #[arg(long)]
        gap_reason: Option<String>,
        /// 已知等待耗时（毫秒，如审批/CI 等待）。
        #[arg(long)]
        known_wait_ms: Option<u64>,
        /// 显式指定 Run ID（缺省取当前 worktree 活动 Run）。
        #[arg(long)]
        run: Option<String>,
        /// 原记录的年月分桶。显式 --run 未传月份时使用当前 UTC 月。
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 按原身份重建一个已结束的 Run，用于从私有上游日志重新采集 ART 不再读取的旧记录。
    /// 新建 Run 文件并写入给定的 `run_started` 与 `run_ended`，不读写工作树指针；文件已存在时拒绝。
    /// 之后用 `ingest --run` 与 `run link-commit --run` 补齐请求与提交关联。
    Restore {
        /// 原 Run ID。
        #[arg(long)]
        run: String,
        /// 原 Run 的年月分桶（`YYYY-MM`）。
        #[arg(long)]
        year_month: String,
        /// 原 Run 关联的工作项 ID，可重复给出，至少一个。
        #[arg(long = "task", value_name = "TASK_ID", required = true)]
        task: Vec<String>,
        /// 原运行角色。
        #[arg(long, value_enum)]
        role: CliRunRole,
        /// 原 Harness 规范 ID。
        #[arg(long)]
        harness: String,
        /// 原 Harness 版本号。
        #[arg(long)]
        harness_version: String,
        /// 原父 Run ID。
        #[arg(long)]
        parent: Option<String>,
        /// 原起点提交 OID。
        #[arg(long)]
        base_oid: Option<String>,
        /// 原开始时间（Unix 毫秒）。
        #[arg(long)]
        started_at_ms: i64,
        /// 原结束时间（Unix 毫秒），不得早于开始时间。
        #[arg(long)]
        ended_at_ms: i64,
        /// 原终态。
        #[arg(long, value_enum)]
        status: CliRunStatus,
        /// 采集完整度。
        #[arg(long, value_enum, default_value_t = CliCompleteness::Complete)]
        completeness: CliCompleteness,
        /// 采集缺口原因。
        #[arg(long)]
        gap_reason: Option<String>,
        /// 原已知等待耗时（毫秒）。
        #[arg(long)]
        known_wait_ms: Option<u64>,
    },

    /// 只清理已结束的活动运行指针。核对指定 ID 和原记录，不写入终态。
    ClearEnded {
        /// 必须与原工作树中的活动指针匹配。
        run_id: String,
    },

    /// 列出历史 Run（可按 task、status 过滤）。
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
    /// 在明确授权的本机目录中按原生会话身份只读定位日志。默认不返回路径。
    Locate(locate::Query),

    /// 查询此版本可读取的来源、参数及区间规则。只检查已登记的入口，不探测本机。
    #[command(after_help = "art --json ingest capabilities --harness minimax/minimax-code/desktop")]
    Capabilities {
        /// 已登记的完整执行框架 ID，例如 minimax/minimax-code/desktop。
        #[arg(long)]
        harness: String,
    },

    /// 自动识别 Codex Desktop 原生 JSONL 与 CLI 事件流并幂等导入。
    Codex {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        run: Option<String>,
        /// Codex CLI 执行实例标识。同一线程的每次 `exec` / `exec resume` 输出须各取一个稳定值；只发布其摘要。
        #[arg(long)]
        execution_id: Option<String>,
        /// 生产者实例标识（缺省按采集源文件首次生成并持久化独立 `prod_<ulid>`，重导自动沿用）。
        #[arg(long)]
        producer_id: Option<String>,
        #[arg(long, default_value = "0")]
        counter_start: String,
        /// 上游会话 ID。仅在日志不含会话 ID 时需要；只发布其摘要。
        #[arg(long)]
        source_anchor: Option<String>,
        /// Desktop 起始序号（含）。保留此前的上下文和累计基线。
        #[arg(long)]
        from_ordinal: Option<u64>,
        /// Desktop 最后序号（含）。选中调用的结果可以晚于此序号。
        #[arg(long)]
        to_ordinal: Option<u64>,
        /// 仅用于已停止增长的 Desktop 日志。以未知状态记录未返回的工具。
        #[arg(long)]
        finalize: bool,
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 导入 Claude Code 会话转录（Desktop 与交互式终端 CLI 写入的 `~/.claude/projects/<项目>/<会话>.jsonl`）并幂等追加到对应 Run 文件。
    ClaudeCode {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        run: Option<String>,
        /// 生产者实例标识（缺省按采集源文件首次生成并持久化独立 `prod_<ulid>`，重导自动沿用）。
        #[arg(long)]
        producer_id: Option<String>,
        /// 上游会话 ID。须与转录中的 `sessionId` 一致；只发布其摘要。
        #[arg(long)]
        source_anchor: Option<String>,
        /// 可选：只导入起点 `>= since_ms` 的请求（Unix 毫秒，含边界）。起点取请求的 `api-request` 时间，否则取消息最早记录的时间；回复、工具及其结果随起点归属。
        #[arg(long)]
        since_ms: Option<i64>,
        /// 可选：只导入起点 `<= until_ms` 的请求（Unix 毫秒，含边界）。
        #[arg(long)]
        until_ms: Option<i64>,
        /// 仅用于已停止增长的会话转录：发布所有选中而未发布的消息、工具与无回复的请求尝试。
        #[arg(long)]
        finalize: bool,
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 导入 Claude Code 经 OpenTelemetry 导出的日志事件（本机 OTLP 接收端写出的 OTLP/JSON 行文件）并幂等追加到对应 Run 文件。
    ClaudeCodeOtel {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        run: Option<String>,
        /// 生产者实例标识（缺省按采集源文件首次生成并持久化独立 `prod_<ulid>`，重导自动沿用）。
        #[arg(long)]
        producer_id: Option<String>,
        /// 要导入的会话 `session.id`。文件含多个会话时必填；只发布其摘要。
        #[arg(long)]
        source_anchor: Option<String>,
        /// 可选：只导入 `event.timestamp >= since_ms` 的请求（Unix 毫秒，含边界）；工具随它声明的请求归属。
        #[arg(long)]
        since_ms: Option<i64>,
        /// 可选：只导入 `event.timestamp <= until_ms` 的请求（Unix 毫秒，含边界）。
        #[arg(long)]
        until_ms: Option<i64>,
        /// 仅用于已停止增长的日志：以未知状态发布已接受而无结果的工具；请求未到达的工具仍不发布。
        #[arg(long)]
        finalize: bool,
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 导入 Antigravity 本地转录 JSONL（`transcript_full.jsonl` / `transcript.jsonl`）并幂等追加到对应 Run 文件。
    Antigravity {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        run: Option<String>,
        /// 生产者实例标识（缺省按采集源文件首次生成并持久化独立 `prod_<ulid>`，重导自动沿用）。
        #[arg(long)]
        producer_id: Option<String>,
        /// 上游会话 ID。缺省取标准转录目录 `brain/<conversation-id>/`；只发布其摘要。
        #[arg(long)]
        source_anchor: Option<String>,
        /// 可选：按 `PLANNER_RESPONSE` 步号筛选，仅导入 `step_index >= from_step` 的请求及其关联工具组。
        #[arg(long)]
        from_step: Option<u64>,
        /// 可选：按 `PLANNER_RESPONSE` 步号筛选，仅导入 `step_index <= to_step` 的请求及其关联工具组（关联工具步号可越过上界）。
        #[arg(long)]
        to_step: Option<u64>,
        /// 可选：按 `PLANNER_RESPONSE.created_at_ms` 筛选，仅导入 `>= since_ms` 的请求及其关联工具组（Unix 毫秒）。
        #[arg(long)]
        since_ms: Option<i64>,
        /// 可选：按 `PLANNER_RESPONSE.created_at_ms` 筛选，仅导入 `<= until_ms` 的请求及其关联工具组（关联工具时间可越过上界）。
        #[arg(long)]
        until_ms: Option<i64>,
        /// 将文件末尾仍缺少工具结果的 `PLANNER_RESPONSE` 视为已终结并落盘（仅用于确认不再增长的中断日志）。
        #[arg(long, default_value_t = false)]
        finalize: bool,
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 导入 MiniMax Code 本地会话日志（会话目录下的 `messages.jsonl`）并幂等追加到对应 Run 文件。
    Mcode {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        run: Option<String>,
        /// 生产者实例标识（缺省按采集源文件首次生成并持久化独立 `prod_<ulid>`，重导自动沿用）。
        #[arg(long)]
        producer_id: Option<String>,
        /// 上游会话 ID。缺省取会话目录 `manifest.json` 的 `sessionId`；只做一致性校验，不参与身份，也不发布。
        #[arg(long)]
        source_anchor: Option<String>,
        /// 可选：只导入创建时刻 `>= since_ms` 的请求（Unix 毫秒，含边界）。该请求公告的工具调用随请求归属。
        #[arg(long)]
        since_ms: Option<i64>,
        /// 可选：只导入创建时刻 `<= until_ms` 的请求（Unix 毫秒，含边界）。
        #[arg(long)]
        until_ms: Option<i64>,
        /// 仅用于已停止增长的会话日志：把已公告但还没有结果的工具调用也落盘。
        #[arg(long, default_value_t = false)]
        finalize: bool,
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 导入 ZCode 本地会话库的用量表（`<data-dir>/db/db.sqlite`，只读打开）并幂等追加到对应 Run 文件。
    Zcode {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        run: Option<String>,
        /// 生产者实例标识（缺省按采集源文件首次生成并持久化独立 `prod_<ulid>`，重导自动沿用）。
        #[arg(long)]
        producer_id: Option<String>,
        /// 要导入的会话 `session.id`。会话库存有用户的所有会话，必填；只发布其摘要。
        #[arg(long)]
        source_anchor: Option<String>,
        /// 可选：按轮次起点（用户提示时间）筛选 `>= since_ms` 的整轮（Unix 毫秒，含边界）。轮内的请求与工具随轮次走。
        #[arg(long)]
        since_ms: Option<i64>,
        /// 可选：按轮次起点筛选 `<= until_ms` 的整轮（Unix 毫秒，含边界）。
        #[arg(long)]
        until_ms: Option<i64>,
        /// 仅用于已停止发送请求的会话：发布未结束轮次已有的记录，仍在运行的工具按未知状态、不带时间落盘。
        #[arg(long, default_value_t = false)]
        finalize: bool,
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 导入 OpenCode 本地会话库（`<data-dir>/opencode.db`，只读打开）并幂等追加到对应 Run 文件。
    Opencode {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        run: Option<String>,
        /// 生产者实例标识（缺省按采集源文件首次生成并持久化独立 `prod_<ulid>`，重导自动沿用）。
        #[arg(long)]
        producer_id: Option<String>,
        /// 要导入的会话 ID（`ses_…`）。会话库存有用户的所有会话，必填；只发布其摘要。
        #[arg(long)]
        source_anchor: Option<String>,
        /// 可选：按消息 `seq` 筛选 `>= from_seq` 的消息（含边界），其工具调用随消息走。
        #[arg(long)]
        from_seq: Option<u64>,
        /// 可选：按消息 `seq` 筛选 `<= to_seq` 的消息（含边界）。
        #[arg(long)]
        to_seq: Option<u64>,
        /// 仅用于已停止发送请求的会话：按现状发布在途消息与仍在运行的工具（后者按未知状态、不带时间落盘）。
        #[arg(long, default_value_t = false)]
        finalize: bool,
        #[arg(long)]
        year_month: Option<String>,
    },

    /// 预览所选区间的请求、模型、引擎版本、实际边界与脱敏结果，不落盘（dry-run）。
    #[command(
        after_help = "art --json ingest inspect mcode --file <PATH> --since-ms <START> --until-ms <END>\n请先核对日志访问权限和工作项区间。活动日志不要加 --finalize。"
    )]
    Inspect {
        #[arg(value_enum)]
        adapter: CliAdapterKind,
        #[arg(
            long,
            required_unless_present = "located_stdin",
            conflicts_with = "located_stdin"
        )]
        file: Option<PathBuf>,
        #[command(flatten)]
        located: locate::Stdin,
        #[arg(long, default_value = INSPECT_RUN)]
        run: String,
        /// Codex CLI 执行实例标识。
        #[arg(long)]
        execution_id: Option<String>,
        #[arg(long, default_value = INSPECT_PRODUCER)]
        producer_id: String,
        #[arg(long, default_value = "0")]
        counter_start: String,
        /// 上游会话 ID。ZCode、OpenCode 必填。多会话 Claude Code OTel 日志须指定会话，其他格式按来源说明提供。
        #[arg(long)]
        source_anchor: Option<String>,
        /// Codex Desktop 起始序号（含）。
        #[arg(long)]
        from_ordinal: Option<u64>,
        /// Codex Desktop 最后序号（含）。
        #[arg(long)]
        to_ordinal: Option<u64>,
        /// 可选：Antigravity 适配器按 `PLANNER_RESPONSE` 步号筛选 `>= from_step` 的请求组。
        #[arg(long)]
        from_step: Option<u64>,
        /// 可选：Antigravity 适配器按 `PLANNER_RESPONSE` 步号筛选 `<= to_step` 的请求组。
        #[arg(long)]
        to_step: Option<u64>,
        /// 可选：OpenCode 适配器按消息 `seq` 筛选 `>= from_seq` 的消息（含边界）。
        #[arg(long)]
        from_seq: Option<u64>,
        /// 可选：OpenCode 适配器按消息 `seq` 筛选 `<= to_seq` 的消息（含边界）。
        #[arg(long)]
        to_seq: Option<u64>,
        /// 可选：Antigravity 按 `PLANNER_RESPONSE.created_at_ms`、Claude Code 转录按请求起点、Claude Code OTel 日志按请求事件时间、MiniMax Code 按请求创建时刻、ZCode 按轮次起点筛选 `>= since_ms` 的请求。
        #[arg(long)]
        since_ms: Option<i64>,
        /// 可选：Antigravity 按 `PLANNER_RESPONSE.created_at_ms`、Claude Code 转录按请求起点、Claude Code OTel 日志按请求事件时间、MiniMax Code 按请求创建时刻、ZCode 按轮次起点筛选 `<= until_ms` 的请求。
        #[arg(long)]
        until_ms: Option<i64>,
        /// 仅当来源已停止增长时使用，与导入保持一致。Codex CLI 不支持此选项。
        #[arg(long, default_value_t = false)]
        finalize: bool,
    },
}

#[derive(Subcommand)]
enum SyncCommand {
    /// 仅离线合并明确的修复、重试和验收关联。预览不会写入数据仓。
    Links {
        #[arg(long)]
        file: PathBuf,
        #[arg(long)]
        dry_run: bool,
        /// 确认上次预览的结果摘要。证据变化时拒绝写入。
        #[arg(long, conflicts_with = "dry_run")]
        expect: Option<String>,
    },
    /// 对齐最终入队 PR 提交序列与合入 main 后的提交序列，写入 `prs/<bucket>/pr-<n>.json`。
    Pr {
        #[arg(long)]
        pr: u64,
        /// 目标业务 Git 仓库路径（缺省取当前目录）。
        #[arg(long)]
        git_repo: Option<PathBuf>,
        /// 最终入队 PR 分支范围（例如 `base..pr-head`）。
        #[arg(long)]
        pr_range: String,
        /// 合入 main 后的提交范围（例如 `main_before..main_after`）。
        #[arg(long)]
        main_range: String,
        #[arg(long)]
        task: Option<String>,
        /// 已核实的评审返工轮次。省略写入 null，确认无返工时填 0。
        #[arg(long)]
        rework_rounds: Option<u32>,
        /// 首次独立评审是否通过。省略写入 null，需与返工轮次分别核实。
        #[arg(long)]
        first_review_passed: Option<bool>,
    },

    /// 记录无 PR 的纯调研/评审 Task 闭环状态到 `tasks/<bucket>/task-<n>.json`。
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
    Rebuild {
        #[arg(long)]
        db: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum ReportCommand {
    /// 核对已关联的小计和依据。仅指定 Run 时展开可选请求引用。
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
    Task {
        task_id: String,
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 读取工作项内所有命中的 Run 明细。至少指定一个筛选条件，多条件取交集。
    #[command(group(clap::ArgGroup::new("selector")
        .args(["run", "failed_or_cancelled", "incomplete"]).required(true).multiple(true)))]
    Runs {
        task_id: String,
        /// 完整 Run ID，精确匹配。
        #[arg(long, value_name = "RUN_ID")]
        run: Option<String>,
        /// 执行失败、取消或中止的 Run。
        #[arg(long)]
        failed_or_cancelled: bool,
        /// 有效覆盖不完整或未知的 Run。
        #[arg(long)]
        incomplete: bool,
        /// 经核实的专用 SQLite 缓存。
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 按维度解释单个工作项的 Token 投入、时间轴和已记录的评审返工。
    Breakdown {
        task_id: String,
        /// 独立分组方式。all 的四份分布不能相加。
        #[arg(long, value_enum, default_value = "role")]
        by: By,
        /// 已核实所有 Run 时钟可比，允许比较跨 Run 区间。
        #[arg(long)]
        same_clock: bool,
        /// 经核实的专用 SQLite 缓存。
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 对照同类工作项的验收、投入与交付时间。仅使用声明的截止快照。
    Compare {
        /// 本地版本化队列清单，包含分组和独立验收证据。
        #[arg(long, value_name = "FILE")]
        cohort: PathBuf,
        /// 经核实的专用 SQLite 缓存。
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 输出全局与按模型/档位分组的汇总统计。
    Summary {
        #[arg(long)]
        db: Option<PathBuf>,
    },

    /// 诊断采集不完整的运行、未解析 main_oid 的提交及缺少评审返工轮次的 PR。
    Doctor {
        #[arg(long)]
        db: Option<PathBuf>,
    },
}

const INSPECT_RUN: &str = "run_01kbg8m2q4r6t8v9x0z2b4d6f8";
const INSPECT_PRODUCER: &str = "inspect-proc";

fn private_ingest_args() -> bool {
    let mut args = env::args_os().skip_while(|arg| arg != "ingest").skip(1);
    args.any(|arg| {
        arg == "locate"
            || matches!(
                arg.to_string_lossy().split('=').next(),
                Some("--located-stdin" | "--sessions-root")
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
        if let Some(action) = ["runs", "breakdown", "compare", "links"]
            .into_iter()
            .find(|&a| arg == a)
        {
            if !value {
                return Some(action);
            }
            fallback = Some(action);
        }
        value = arg == "--repo" || arg == "--data-repo";
    }
    fallback
}

// Clap rejects duplicates at a single level, but a global option on both
// sides of a subcommand can silently override the earlier one. After a
// successful parse only the option names matter, never their values.
fn repeated_report_option() -> bool {
    let mut seen = std::collections::HashSet::new();
    env::args_os()
        .skip(1)
        .take_while(|arg| arg != "--")
        .any(|arg| {
            let raw = arg.to_string_lossy();
            let name = raw.split('=').next().unwrap_or_default();
            let name = if name == "-q" { "--quiet" } else { name };
            name.starts_with("--") && !seen.insert(name.to_owned())
        })
}

// Accept --minify before report and within its subtree without advertising it
// on unrelated commands. Validate across clap levels through the same error
// path as other argument errors, including private ingest diagnostics.
fn check_report_flags(mut cli: Cli) -> Result<Cli, clap::Error> {
    let conflict =
        |message: &str| clap::Error::raw(clap::error::ErrorKind::ArgumentConflict, message);
    if let Commands::Report {
        minify,
        pretty,
        compact,
        action,
    } = &mut cli.command
    {
        // Validate before reading configuration or rebuilding a cache.
        let scoped = match action {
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
        if let Some((invalid, db, run)) = scoped
            && (invalid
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
                || repeated_report_option())
        {
            return Err(conflict("invalid_arguments"));
        }
        *minify |= cli.minify_report;
        if *minify && !cli.json {
            return Err(conflict("--minify 需要 --json"));
        }
        if *pretty && cli.json {
            return Err(conflict("--pretty 与 --json 不能同时使用"));
        }
        if *compact && (*pretty || cli.json) {
            return Err(conflict("--compact 不能与 --pretty 或 --json 同时使用"));
        }
    } else if cli.minify_report {
        return Err(conflict("--minify 仅用于 report"));
    }
    Ok(cli)
}

fn main() -> ExitCode {
    let cli = match Cli::try_parse().and_then(check_report_flags) {
        Ok(cli) => cli,
        Err(err) if err.use_stderr() && private_sync_links() => {
            if env::args_os().any(|arg| arg == "--json") {
                eprintln!(
                    "{}",
                    json!({"ok":false,"kind":"validation","error":"invalid_arguments"})
                );
            } else {
                eprintln!("invalid_arguments: art sync links --help");
            }
            return ExitCode::from(2);
        }
        Err(err) if err.use_stderr() && private_ingest_args() => {
            // Clap diagnostics can quote a private session ID, path or argument.
            if env::args_os().any(|arg| arg == "--json") {
                eprintln!(
                    "{}",
                    json!({"ok":false, "kind":"validation", "status":"invalid_arguments", "error":"invalid_arguments"})
                );
            } else {
                eprintln!("invalid_arguments: 请核对 ingest locate 或 ingest inspect --help");
            }
            return ExitCode::from(2);
        }
        // A parse failure can contain the offending argument, including a
        // path. The typed command is unavailable until parsing succeeds.
        Err(err)
            if err.use_stderr()
                && let Some(action) = private_report_action() =>
        {
            if env::args_os().any(|arg| arg == "--json") {
                eprintln!(
                    "{}",
                    json!({"ok":false, "kind":"validation", "error":"invalid_arguments"})
                );
            } else {
                eprintln!("invalid_arguments: 请核对 art report {action} --help");
            }
            return ExitCode::from(2);
        }
        Err(err) if err.use_stderr() && env::args_os().any(|arg| arg == "--json") => {
            eprintln!(
                "{}",
                json!({"ok": false, "kind": "validation", "error": err.to_string()})
            );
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
    let result = execute(cli).map_err(|err| match (private_error, err) {
        (_, CliError::Links(code)) => match code {
            "read_failed" | "write_conflict" => CliError::Runtime(code.into()),
            _ => CliError::Validation(code.into()),
        },
        (Some("compare_query_failed"), CliError::Validation(code)) => {
            // Only these static diagnostics may cross the redaction boundary.
            match code.as_str() {
                "undeclared_dataset" | "invalid_cohort" | "invalid_arguments" => {
                    CliError::Validation(code)
                }
                _ => CliError::Validation("invalid_arguments".into()),
            }
        }
        (Some(code), _) => CliError::Runtime(code.into()),
        (None, err) => err,
    });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(CliError::Runtime(msg)) => {
            if json_mode {
                eprintln!(
                    "{}",
                    json!({ "ok": false, "kind": "runtime", "error": msg })
                );
            } else {
                eprintln!("error: {msg}");
            }
            ExitCode::FAILURE
        }
        Err(CliError::Links(_)) => unreachable!("mapped above"),
        Err(CliError::Validation(msg)) => {
            if json_mode {
                eprintln!(
                    "{}",
                    json!({ "ok": false, "kind": "validation", "error": msg })
                );
            } else {
                eprintln!("validation error: {msg}");
            }
            ExitCode::from(2)
        }
        Err(CliError::Detailed(err, mut done)) => {
            let (kind, prefix, code) = match &err {
                WriteError::Validation(_) => ("validation", "validation error", 2),
                WriteError::Runtime(_) => ("runtime", "error", 1),
            };
            if json_mode {
                done["ok"] = json!(false);
                done["kind"] = json!(kind);
                done["error"] = json!(err.message());
                eprintln!("{done}");
            } else {
                eprintln!("{prefix}: {}", err.message());
            }
            ExitCode::from(code)
        }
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

fn format_opt_u64(v: Option<u64>) -> String {
    match v {
        Some(n) => n.to_string(),
        None => "n/a".to_string(),
    }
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

fn load_db_for_query(
    data_repo: &Path,
    repo: &str,
    db_opt: Option<&Path>,
    cfg: &UserConfig,
) -> Result<(TelemetryDb, usize), CliError> {
    let repos = repos_dir(data_repo);
    let repo_dir = repos.join(repo_key(&repos, repo)?);
    let mut store = query_store(db_opt, cfg)?;
    let count = store.load_repo_dir(&repo_dir)?;
    Ok((store, count))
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

fn execute(cli: Cli) -> Result<(), CliError> {
    let cwd = env::current_dir().map_err(|err| format!("无法获取当前工作目录: {err}"))?;
    let cfg = match &cli.command {
        Commands::Registry { .. }
        | Commands::Ingest {
            action:
                IngestCommand::Capabilities { .. }
                | IngestCommand::Inspect { .. }
                | IngestCommand::Locate(_),
        } => UserConfig::default(),
        _ => load_user_config()?,
    };
    let opts = GlobalOpts {
        data_repo: cli.data_repo,
        repo: cli.repo,
        json: cli.json,
        quiet: cli.quiet,
    };

    match cli.command {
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
                println!("Initialized art config: {}", saved.display());
                println!("  data_repo : {}", data_repo.display());
                println!("  repo      : {repo}");
                if let Some(db_path) = db {
                    println!("  db_cache  : {}", db_path.display());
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
        Commands::Run { action } => handle_run(action, &cwd, &cfg, &opts),
        Commands::Ingest { action } => handle_ingest(action, &cwd, &cfg, &opts),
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
                ReportOutput::Text(report::Text::new(pretty))
            };
            handle_report(action, output, &cfg, &opts)
        }

        Commands::Publish {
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
                    return Err(CliError::Validation("需要 --task 或 --run".to_owned()));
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
            let report = publish(&request, &mut GhCli)?;
            if opts.json {
                let mut value = serde_json::to_value(&report)
                    .map_err(|err| format!("序列化发布结果失败: {err}"))?;
                value["ok"] = json!(true);
                println!("{value}");
            } else if !opts.quiet {
                render_publish(&report);
            }
            Ok(())
        }

        Commands::Validate { root, base } => {
            let explicit = root.as_deref().or(opts.data_repo.as_deref());
            let target = configured_data_repo(explicit, &cfg).unwrap_or_else(|| PathBuf::from("."));
            let mut report = validate_data_repo(&target)?;
            // The baseline check runs even when the full validation found
            // errors, so that every violation is listed at once.
            let base_oid = match base.as_deref() {
                Some(rev) => {
                    let check = check_against_base(&target, rev)?;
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
                        eprintln!("注意: {notice}");
                    }
                    match &base_oid {
                        Some(oid) => println!(
                            "validate ok: files={}, events={}, base={oid}",
                            report.files_checked, report.events_checked
                        ),
                        None => println!(
                            "validate ok: files={}, events={}",
                            report.files_checked, report.events_checked
                        ),
                    }
                }
                Ok(())
            } else {
                if opts.json {
                    println!("{}", json_report(false));
                } else {
                    for notice in &report.notices {
                        eprintln!("注意: {notice}");
                    }
                    for err in &report.errors {
                        eprintln!("- {err}");
                    }
                }
                Err(CliError::Validation(format!(
                    "校验失败：共 {} 项违规",
                    report.errors.len()
                )))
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
        Some(violation) => Err(CliError::Validation(violation.to_string())),
        None => Ok(()),
    }
}

/// Work item IDs from the command line, each checked and once, in order.
fn work_item_ids(tasks: Vec<String>) -> Result<Vec<String>, CliError> {
    let mut ids: Vec<String> = Vec::with_capacity(tasks.len());
    for task in tasks {
        parse_work_item(&task).map_err(CliError::Validation)?;
        if !ids.contains(&task) {
            ids.push(task);
        }
    }
    Ok(ids)
}

/// The record that links `task_id` to `run_id`. It carries no time, so
/// linking a work item again writes the same record, which the writer skips.
fn task_linked(run_id: &str, task_id: &str) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: RecordKey::ArtCli {
            run: run_id.to_owned(),
            event: ArtCliEvent::TaskLinked {
                task_id: task_id.to_owned(),
            },
        }
        .encode(),
        native_event_id: None,
        run_id: run_id.to_owned(),
        recorded_at_ms: None,
        payload: EventPayload::TaskLinked {
            task_id: task_id.to_owned(),
        },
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

fn persist_run_start(
    worktree: &ActiveRunLock,
    active: &ActiveRun,
    events: &[EventEnvelope],
) -> Result<(PathBuf, PathBuf), CliError> {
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
            let recovery = match fs::remove_file(&record.path) {
                Ok(()) => "已撤回本次新记录。修复指针写入问题并确认工作树空闲后再启动".to_string(),
                Err(cleanup) => format!(
                    "无法撤回 {} ({cleanup})。保留该记录并核对原始起点，勿重复启动或强行结束",
                    record.path.display()
                ),
            };
            Err(format!(
                "未激活 {}: {err}。请用 `art run status` 核对归属。{recovery}",
                active.run_id
            )
            .into())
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
            harness_version,
            parent,
            year_month,
        } => {
            if let Some(violation) = harness_violation(&harness) {
                return Err(CliError::Validation(violation.to_string()));
            }
            let tasks = work_item_ids(task)?;
            if let Some(ref p) = parent {
                validate_run_id(p).map_err(CliError::Validation)?;
            }
            if let Some(month) = &year_month {
                validate_year_month(month).map_err(CliError::Validation)?;
            }
            let worktree = ActiveRunLock::acquire(cwd)?;
            worktree.require_idle()?;
            let requested = run_data_root(cwd, &resolve_data_repo(cli.data_repo.as_deref(), cfg)?)?;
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
                    role: run_role,
                    harness_id: harness.clone(),
                    harness_version: harness_version.clone(),
                    base_oid: base_oid.clone(),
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
            events.extend(tasks.iter().map(|task| task_linked(&run_id, task)));
            let active = ActiveRun {
                run_id: run_id.clone(),
                role: run_role,
                harness_id: harness.clone(),
                harness_version,
                started_at_ms,
                year_month: ym,
                repo,
                data_repo,
            };
            let (jsonl_path, ctx_path) = persist_run_start(&worktree, &active, &events)?;

            if cli.json {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "run_id": run_id,
                        "task_ids": tasks,
                        "base_oid": base_oid,
                        "jsonl_path": jsonl_path,
                        "trailer": format!("Agent-Run: {run_id}"),
                    })
                );
            } else if !cli.quiet {
                println!("Started {run_id}");
                for task in &tasks {
                    println!("  task     : {task}");
                }
                if tasks.is_empty() {
                    println!(
                        "  task     : none; link one before the end: art run link-task --task <ID>"
                    );
                }
                println!("  harness  : {harness}");
                if let Some(ref oid) = base_oid {
                    println!("  base_oid : {oid}");
                }
                println!("  context  : {}", ctx_path.display());
                println!("  trailer  : Agent-Run: {run_id}");
            }
            Ok(())
        }

        RunCommand::Status => {
            let active = load_active_run(cwd)?;
            // The work items come from the Run file; none when it cannot be read.
            let tasks = active.as_ref().and_then(|a| {
                resolve_run_file(&a.data_repo, &a.repo, &a.year_month, &a.run_id)
                    .ok()
                    .and_then(|path| linked_tasks(&path).ok())
            });
            if cli.json {
                println!("{}", json!({ "active": active, "task_ids": tasks }));
            } else if let Some(a) = active {
                let elapsed = u64::try_from((now_ms() - a.started_at_ms).max(0)).unwrap_or(0);
                println!("Active run : {}", a.run_id);
                match tasks.as_deref() {
                    Some([]) => println!(
                        "  tasks    : none; link one before the end: art run link-task --task <ID>"
                    ),
                    Some(tasks) => println!("  tasks    : {}", tasks.join(", ")),
                    None => println!("  tasks    : unknown (Run file unreadable)"),
                }
                println!("  harness  : {}", a.harness_id);
                println!("  elapsed  : {}", format_ms(elapsed));
                println!("  trailer  : Agent-Run: {}", a.run_id);
            } else {
                println!("No active run in current worktree.");
            }
            Ok(())
        }

        RunCommand::LinkTask {
            task,
            run,
            year_month,
        } => {
            let tasks = work_item_ids(task)?;
            let target = resolve_run_target(cwd, cfg, cli, run, year_month)?;
            if cli.json {
                require_utf8_path(&target.root, "数据仓")?;
            }
            check_dataset(&target.root, &target.repo, &tasks)?;
            let events: Vec<EventEnvelope> = tasks
                .iter()
                .map(|task| task_linked(&target.id, task))
                .collect();
            let report = target.append(&events, || Ok(()))?;
            let linked = linked_tasks(&report.path)?;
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
                println!("Linked {} -> {}", tasks.join(", "), target.id);
                println!("  tasks    : {}", linked.join(", "));
            }
            Ok(())
        }

        RunCommand::LinkCommit {
            oid,
            pr,
            role,
            run,
            year_month,
        } => {
            let target = resolve_run_target(cwd, cfg, cli, run, year_month)?;
            if cli.json {
                require_utf8_path(&target.root, "数据仓")?;
            }
            let run_id = &target.id;
            let original_oid = oid
                .or_else(|| current_head_oid(cwd))
                .ok_or_else(|| CliError::Runtime("无法确定提交 OID：请传入 --oid".to_string()))?;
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
            let path = target.append(&[event], || Ok(()))?.path;
            if cli.json {
                println!(
                    "{}",
                    json!({ "ok": true, "run_id": run_id, "original_oid": original_oid, "path": path })
                );
            } else if !cli.quiet {
                println!("Linked commit {original_oid} -> {run_id}");
            }
            Ok(())
        }

        RunCommand::End {
            status,
            completeness,
            gap_reason,
            known_wait_ms,
            run,
            year_month,
        } => {
            let outcome = run_end::Outcome {
                status: status.into(),
                completeness: completeness.into(),
                gap_reason,
                known_wait_ms,
            };
            if let Some(id) = run {
                run_end::explicit(cwd, cfg, cli, id, year_month, outcome)
            } else {
                run_end::active(cwd, cli, run_end::Action::Finish(outcome, year_month))
            }
        }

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
            },
            ended_at_ms,
        ),

        RunCommand::ClearEnded { run_id } => {
            run_end::active(cwd, cli, run_end::Action::ClearEnded(run_id))
        }

        RunCommand::List { task, status, db } => {
            if let Some(task) = &task {
                parse_work_item(task).map_err(CliError::Validation)?;
            }
            let data_repo = resolve_data_repo(cli.data_repo.as_deref(), cfg)?;
            let repo = resolve_repo_name(cli.repo.as_deref(), cfg);
            let (store, _) = load_db_for_query(&data_repo, &repo, db.as_deref(), cfg)?;
            let rows = store.list_runs(task.as_deref(), status.as_deref())?;
            if cli.json {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&rows).map_err(|e| e.to_string())?
                );
            } else {
                render_run_table(&rows);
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
    active: Option<ActiveRun>,
}

impl RunTarget {
    /// 输入日志可能读取很久。读取后才开启写入事务，并在事务内核验起点、预检和提交。
    fn append(
        &self,
        events: &[EventEnvelope],
        before_commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<CommitReport, CliError> {
        self.append_with(|_| Ok(Cow::Borrowed(events)), before_commit)
    }

    /// `prepare` 在事务内读取目标 Run 与同一来源的其他 Run，再决定待写批次。
    fn append_with<'a>(
        &self,
        prepare: impl FnOnce(&RunTxn<'_>) -> Result<Cow<'a, [EventEnvelope]>, CliError>,
        before_commit: impl FnOnce() -> Result<(), String>,
    ) -> Result<CommitReport, CliError> {
        let repo = DataRepo::new(&self.root);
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
        let mut txn = repo.begin(target, mode)?;
        if let Some(active) = &self.active {
            run_end::check_active_record(&txn, active)?;
        }
        let events = prepare(&txn)?;
        txn.stage(&events)?;
        before_commit()?;
        Ok(txn.commit()?.into_report())
    }
}

fn resolve_run_target(
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
    explicit_run: Option<String>,
    explicit_ym: Option<String>,
) -> Result<RunTarget, CliError> {
    if let Some(run_id) = explicit_run {
        validate_run_id(&run_id).map_err(CliError::Validation)?;
        let ym = explicit_ym.unwrap_or_else(|| utc_year_month(now_ms()));
        validate_year_month(&ym).map_err(CliError::Validation)?;
        let data_repo = run_data_root(cwd, &resolve_data_repo(cli.data_repo.as_deref(), cfg)?)?;
        let repo = repo_key(
            &repos_dir(&data_repo),
            &resolve_repo_name(cli.repo.as_deref(), cfg),
        )?;
        return Ok(RunTarget {
            id: run_id,
            month: ym,
            root: data_repo,
            repo,
            active: None,
        });
    }
    let active = load_active_run(cwd)?.ok_or_else(|| {
        CliError::Runtime(
            "当前 worktree 没有活动 Run：请先运行 `art run start` 或显式传入 --run <RUN_ID>"
                .to_string(),
        )
    })?;
    check_active_month(&active, explicit_ym.as_deref())?;
    let root = active_data_root(cwd, cli, &active, ActiveWrite::Append)?;
    let path = resolve_run_file(&root, &active.repo, &active.year_month, &active.run_id)?;
    if !fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_file()) {
        return Err(format!("原始记录 {} 不可用，拒绝另建文件", path.display()).into());
    }
    Ok(RunTarget {
        id: active.run_id.clone(),
        month: active.year_month.clone(),
        root,
        repo: active.repo.clone(),
        active: Some(active),
    })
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
    validate_year_month(month.unwrap_or(&active.year_month)).map_err(CliError::Validation)?;
    if month.is_some_and(|m| m != active.year_month) {
        return Err(format!("--year-month 与 {} 的活动指针不匹配", active.run_id).into());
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
        return Err(format!(
            "{id} 的旧指针含盘符相对路径。请回到同一盘符的原启动目录，核对记录后用绝对 --data-repo 执行 run end 或 run clear-ended"
        ).into());
    }
    let root = canonical_root(&saved)?;
    let repos = repos_dir(&root);
    let active_key = repo_key(&repos, &active.repo)?;
    if let Some(selected) = &cli.repo
        && repo_key(&repos, selected)? != active_key
    {
        return Err(format!("--repo 与 {id} 的活动指针不匹配").into());
    }
    if let Some(selected) = &cli.data_repo {
        let selected = run_data_root(cwd, selected)?;
        if selected != root && canonical_root(&selected)? != root {
            return Err(format!("--data-repo 与 {id} 的活动指针不匹配").into());
        }
    }
    Ok(root)
}

enum CodexUsage {
    Project,
    Defer,
}

fn read_codex(
    reader: impl std::io::BufRead,
    run: &str,
    execution_id: Option<&str>,
    (producer, source_anchor): (&str, Option<&str>),
    counter_start: &str,
    filter: &codex::DesktopFilter,
    usage: CodexUsage,
) -> Result<(Vec<EventEnvelope>, codex::Diagnostics), CliError> {
    // Both readers are read-only. The deferred reader validates the native
    // records without attributing cumulative usage to an assumed range.
    let read = match usage {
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
    zcode: Option<&'a zcode::Diagnostics>,
    #[serde(flatten)]
    opencode: Option<&'a opencode::Diagnostics>,
}

/// 一次解析发布的记录条数：请求、顶层工具与编排子调用。
///
/// 报告只数顶层工具（`parent_tool_call_id` 为空），编排子调用单独计数，
/// 预览与导入诊断用同一口径。
fn record_counts(events: &[EventEnvelope]) -> (usize, usize, usize) {
    let mut requests = 0usize;
    let mut tools = 0usize;
    let mut child_tools = 0usize;
    for event in events {
        match &event.payload {
            EventPayload::RequestCompleted { .. } => requests += 1,
            EventPayload::ToolCallCompleted {
                parent_tool_call_id,
                ..
            } => {
                if parent_tool_call_id.is_none() {
                    tools += 1;
                } else {
                    child_tools += 1;
                }
            }
            _ => {}
        }
    }
    (requests, tools, child_tools)
}

/// MiniMax Code 预览与导入共用的尾部诊断：已公告但还没有结果的工具调用，
/// 以及还没写完的末行。
fn print_mcode_pending(pending: &mcode::Pending) {
    println!("  pending tools    : {}", pending.pending_tools);
    if pending.incomplete_tail {
        println!("  incomplete final line deferred");
    }
}

/// Selected requests and tools that a Claude Code import left unpublished.
fn print_pending(pending: &TranscriptPending) {
    println!("  pending requests : {}", pending.pending_requests);
    println!("  pending tools    : {}", pending.pending_tools);
}

fn print_otel_diagnostics(diag: &claude_otlp::Diagnostics) {
    println!("  skipped signal lines  : {}", diag.skipped_signal_lines);
    println!("  suspected lost events : {}", diag.suspected_lost_events);
    println!("  unidentified requests : {}", diag.unidentified_requests);
    println!("  orphan tools          : {}", diag.orphan_tools);
}

/// Selected turns and calls that a ZCode import left unpublished, and what
/// its rows state beside the records.
fn print_zcode_diagnostics(diag: &zcode::Diagnostics) {
    println!("  open turns        : {}", diag.open_turns);
    println!("  pending tools     : {}", diag.pending_tools);
    println!("  unplaced tools    : {}", diag.unplaced_tools);
    println!("  unreconciled turns: {}", diag.unreconciled_turns);
    println!("  question wait ms  : {:?}", diag.question_wait_ms);
}

/// Selected messages and calls that an OpenCode import left unpublished.
fn print_opencode_diagnostics(diag: &opencode::Diagnostics) {
    println!("  pending messages  : {}", diag.pending_messages);
    println!("  pending tools     : {}", diag.pending_tools);
    println!("  copied history    : {}", diag.copied_history);
    if diag.subagent_session {
        println!("  subagent session  : its Run names its parent through `art run start --parent`");
    }
    if diag.forked_session {
        println!("  forked session    : copied history belongs to the Run of its origin");
    }
}

fn print_codex_diagnostics(diag: &codex::Diagnostics) {
    println!("  source    : {}", diag.source.unwrap_or("empty"));
    if let (Some(first), Some(last)) = (diag.first_ordinal, diag.last_ordinal) {
        println!("  log ordinals : {first}..={last}");
        println!("  usage summaries : {}", diag.usage_summaries);
        println!("  pending tools   : {}", diag.pending_tools);
    }
    if diag.incomplete_tail {
        println!("  incomplete final line deferred");
    }
    for reason in &diag.gap_reasons {
        println!("  gap       : {reason}");
    }
}

/// The range options of one log; each source reads the ones it supports.
#[derive(Clone, Copy, Default)]
struct Selection {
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

/// One upstream log, as its source reads it for a preview or an import.
struct SourceLog<'a> {
    adapter: CliAdapterKind,
    file: &'a Path,
    execution_id: Option<&'a str>,
    counter_start: &'a str,
    source_anchor: Option<&'a str>,
    selection: Selection,
}

/// What a source read from a log: its events and what it reports beside them.
#[derive(Default)]
struct SourceOutput {
    preview: agent_run_tracker::adapters::preview::Evidence,
    events: Vec<EventEnvelope>,
    codex: Option<codex::Diagnostics>,
    pending: Option<TranscriptPending>,
    otel: Option<claude_otlp::Diagnostics>,
    mcode: Option<mcode::Pending>,
    zcode: Option<zcode::Diagnostics>,
    opencode: Option<opencode::Diagnostics>,
}

impl CliAdapterKind {
    const fn name(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
            Self::ClaudeCodeOtel => "claude-code-otel",
            Self::Antigravity => "antigravity",
            Self::Mcode => "mcode",
            Self::Zcode => "zcode",
            Self::Opencode => "opencode",
        }
    }
}

/// Share source readers across lookup, preview and import.
fn read_source(
    log: &SourceLog<'_>,
    run_id: &str,
    producer_id: &str,
    codex_usage: CodexUsage,
    snapshot: Option<&str>,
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
            let parsed = claude_code::parse_claude_code_range(
                run_id,
                producer_id,
                log.source_anchor,
                &TranscriptFilter {
                    since_ms: selection.since_ms,
                    until_ms: selection.until_ms,
                    finalize: selection.finalize,
                },
                &read()?,
            )
            .map_err(CliError::Validation)?;
            Ok(SourceOutput {
                preview: parsed.preview,
                events: parsed.events,
                pending: Some(parsed.pending),
                ..SourceOutput::default()
            })
        }
        CliAdapterKind::ClaudeCodeOtel => {
            let parsed = claude_otlp::parse(
                run_id,
                producer_id,
                log.source_anchor,
                &read()?,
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
            Ok(SourceOutput {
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
            if snapshot.is_none() {
                mcode::resolve_source_anchor(log.file, log.source_anchor)
                    .map_err(CliError::Validation)?;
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
    (run, year_month, producer_id): (Option<String>, Option<String>, Option<String>),
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    let name = log.adapter.name();
    let target = resolve_run_target(cwd, cfg, cli, run, year_month)?;
    let run_id = &target.id;
    let (effective_producer_id, should_persist_producer) = match producer_id {
        Some(explicit) => (explicit, false),
        None => resolve_or_prepare_producer_id(run_id, name, log.file)?,
    };
    let SourceOutput {
        mut events,
        mut codex,
        pending,
        otel,
        mcode,
        zcode,
        opencode,
        preview: _,
    } = read_source(
        &log,
        run_id,
        &effective_producer_id,
        CodexUsage::Defer,
        None,
    )?;
    let filter = log.selection.desktop();
    let stats = target.append_with(
        |txn| {
            if let Some(diagnostics) = codex.as_mut()
                && diagnostics.source == Some(codex::DESKTOP_SOURCE)
            {
                if let Some(projection) = diagnostics
                    .prepare_desktop_usage(&filter, run_id, txn.contents(), &mut events)
                    .map_err(CliError::Validation)?
                {
                    events.push(projection);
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
            Ok(Cow::Owned(events))
        },
        || {
            if should_persist_producer {
                persist_producer_id(run_id, name, log.file, &effective_producer_id)?;
            }
            Ok(())
        },
    )?;
    if cli.json {
        let mut fields = json!({
            "ok": true,
            "adapter": name,
            "run_id": run_id,
            "producer_id": effective_producer_id,
            "events_written": stats.written,
            "events_skipped_duplicate": stats.skipped_duplicates,
        });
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
                zcode: zcode.as_ref(),
                opencode: opencode.as_ref(),
            })
        );
    } else if !cli.quiet {
        if let Some(pending) = &pending {
            print_pending(pending);
        }
        if let Some(mcode_pending) = &mcode {
            print_mcode_pending(mcode_pending);
        }
        if let Some(diagnostics) = &zcode {
            print_zcode_diagnostics(diagnostics);
        }
        if let Some(diagnostics) = &opencode {
            print_opencode_diagnostics(diagnostics);
        }
        if stats.skipped_duplicates > 0 {
            println!(
                "Ingested {} {name} events into {run_id} (skipped {} duplicates)",
                stats.written, stats.skipped_duplicates
            );
        } else {
            println!("Ingested {} {name} events into {run_id}", stats.written);
        }
        if let Some(diagnostics) = &codex {
            print_codex_diagnostics(diagnostics);
        }
        if let Some(diagnostics) = &otel {
            print_otel_diagnostics(diagnostics);
        }
    }
    Ok(())
}

fn handle_ingest(
    action: IngestCommand,
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    match action {
        IngestCommand::Locate(query) => locate::execute(query, cli),
        IngestCommand::Capabilities { harness } => capabilities::execute(&harness, cli),
        IngestCommand::Codex {
            file,
            run,
            execution_id,
            producer_id,
            counter_start,
            source_anchor,
            from_ordinal,
            to_ordinal,
            finalize,
            year_month,
        } => {
            let log = SourceLog {
                adapter: CliAdapterKind::Codex,
                file: &file,
                execution_id: execution_id.as_deref(),
                counter_start: &counter_start,
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
                    from_ordinal,
                    to_ordinal,
                    finalize,
                    ..Selection::default()
                },
            };
            ingest_log(log, (run, year_month, producer_id), cwd, cfg, cli)
        }

        IngestCommand::ClaudeCode {
            file,
            run,
            producer_id,
            source_anchor,
            since_ms,
            until_ms,
            finalize,
            year_month,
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
            ingest_log(log, (run, year_month, producer_id), cwd, cfg, cli)
        }

        IngestCommand::ClaudeCodeOtel {
            file,
            run,
            producer_id,
            source_anchor,
            since_ms,
            until_ms,
            finalize,
            year_month,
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
            ingest_log(log, (run, year_month, producer_id), cwd, cfg, cli)
        }

        IngestCommand::Antigravity {
            file,
            run,
            producer_id,
            source_anchor,
            from_step,
            to_step,
            since_ms,
            until_ms,
            finalize,
            year_month,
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
            ingest_log(log, (run, year_month, producer_id), cwd, cfg, cli)
        }

        IngestCommand::Mcode {
            file,
            run,
            producer_id,
            source_anchor,
            since_ms,
            until_ms,
            finalize,
            year_month,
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
            ingest_log(log, (run, year_month, producer_id), cwd, cfg, cli)
        }

        IngestCommand::Zcode {
            file,
            run,
            producer_id,
            source_anchor,
            since_ms,
            until_ms,
            finalize,
            year_month,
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
            ingest_log(log, (run, year_month, producer_id), cwd, cfg, cli)
        }

        IngestCommand::Opencode {
            file,
            run,
            producer_id,
            source_anchor,
            from_seq,
            to_seq,
            finalize,
            year_month,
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
            ingest_log(log, (run, year_month, producer_id), cwd, cfg, cli)
        }

        IngestCommand::Inspect {
            adapter,
            file,
            located,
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
        } => {
            validate_run_id(&run).map_err(|err| {
                if located.located_stdin {
                    locate::Error::InvalidArguments.into()
                } else {
                    CliError::Validation(err)
                }
            })?;
            if !matches!(adapter, CliAdapterKind::Codex)
                && (from_ordinal.is_some() || to_ordinal.is_some())
            {
                return Err(CliError::Validation(
                    "序号筛选仅适用于 Codex Desktop".into(),
                ));
            }
            if !matches!(adapter, CliAdapterKind::Opencode)
                && (from_seq.is_some() || to_seq.is_some())
            {
                return Err(CliError::Validation("消息序号筛选仅适用于 OpenCode".into()));
            }
            match adapter {
                CliAdapterKind::Codex
                    if from_step.is_some()
                        || to_step.is_some()
                        || since_ms.is_some()
                        || until_ms.is_some() =>
                {
                    return Err(CliError::Validation(
                        "Codex Desktop 请用 --from-ordinal 和 --to-ordinal".into(),
                    ));
                }
                CliAdapterKind::ClaudeCode | CliAdapterKind::ClaudeCodeOtel
                    if from_step.is_some() || to_step.is_some() =>
                {
                    return Err(CliError::Validation(
                        "Claude Code 请用 --since-ms 和 --until-ms".into(),
                    ));
                }
                CliAdapterKind::Mcode if from_step.is_some() || to_step.is_some() => {
                    return Err(CliError::Validation(
                        "MiniMax Code 请用 --since-ms 和 --until-ms".into(),
                    ));
                }
                CliAdapterKind::Zcode if from_step.is_some() || to_step.is_some() => {
                    return Err(CliError::Validation(
                        "ZCode 请用 --since-ms 和 --until-ms".into(),
                    ));
                }
                CliAdapterKind::Opencode
                    if from_step.is_some()
                        || to_step.is_some()
                        || since_ms.is_some()
                        || until_ms.is_some() =>
                {
                    return Err(CliError::Validation(
                        "OpenCode 请用 --from-seq 和 --to-seq".into(),
                    ));
                }
                _ => {}
            }
            let snapshot = located.recheck(adapter, source_anchor.as_deref())?;
            let log = SourceLog {
                adapter,
                file: file.as_deref().unwrap_or_else(|| Path::new("")),
                execution_id: execution_id.as_deref(),
                counter_start: &counter_start,
                source_anchor: source_anchor.as_deref(),
                selection: Selection {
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
            let SourceOutput {
                preview,
                events,
                codex: diagnostics,
                pending,
                otel,
                mcode,
                zcode,
                opencode,
            } = read_source(
                &log,
                &run,
                &producer_id,
                CodexUsage::Project,
                snapshot.as_deref(),
            )
            .map_err(|e| {
                if snapshot.is_some() {
                    locate::Error::InvalidLog.into()
                } else {
                    e
                }
            })?;
            let mut violations = Vec::new();
            for ev in &events {
                if let Err(mut errs) = check_public_redaction(ev) {
                    violations.append(&mut errs);
                }
            }
            if snapshot.is_some() && !violations.is_empty() {
                return Err(locate::Error::Redaction.into());
            }
            let (mut requests, tools, child_tools) = record_counts(&events);
            if let Some(diag) = &diagnostics {
                requests -= diag.usage_summaries;
            }
            let report = inspect::describe(
                &log,
                diagnostics.as_ref(),
                &events,
                preview,
                violations.is_empty(),
            );
            debug_assert_eq!(report.request_count(), requests);
            if cli.json {
                let mut fields = json!({
                    "ok": violations.is_empty(),
                    "dry_run": true,
                    "identity": report.identity,
                    "range": report.range,
                    "events": events.len(),
                    "requests": requests,
                    "tools": tools,
                    "child_tools": child_tools,
                    "redaction_violations": violations,
                });
                if let Some(mcode_pending) = &mcode {
                    fields["pending_tools"] = json!(mcode_pending.pending_tools);
                    fields["incomplete_tail"] = json!(mcode_pending.incomplete_tail);
                }
                println!(
                    "{}",
                    json!(IngestResult {
                        fields,
                        codex: diagnostics.as_ref(),
                        claude: pending.as_ref(),
                        otel: otel.as_ref(),
                        zcode: zcode.as_ref(),
                        opencode: opencode.as_ref(),
                    })
                );
            } else {
                println!("Parsed {} events (DRY-RUN, not written)", events.len());
                println!("  requests  : {requests}");
                println!("  tools     : {tools}");
                println!("  child tools : {child_tools}");
                report.print();
                if let Some(diag) = &diagnostics {
                    print_codex_diagnostics(diag);
                }
                if let Some(pending) = &pending {
                    print_pending(pending);
                }
                if let Some(diag) = &otel {
                    print_otel_diagnostics(diag);
                }
                if let Some(mcode_pending) = &mcode {
                    print_mcode_pending(mcode_pending);
                }
                if let Some(diagnostics) = &zcode {
                    print_zcode_diagnostics(diagnostics);
                }
                if let Some(diagnostics) = &opencode {
                    print_opencode_diagnostics(diagnostics);
                }
                if violations.is_empty() {
                    println!("  redaction : PASS (0 violations)");
                } else {
                    println!("  redaction : FAIL ({} violations)", violations.len());
                    for v in &violations {
                        eprintln!("    - {v}");
                    }
                }
            }
            if violations.is_empty() {
                Ok(())
            } else {
                Err(CliError::Validation("预检发现脱敏违规".to_string()))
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
                    "{}  added={} duplicates={} preview={}",
                    if dry_run { "Preview" } else { "Synced" },
                    result.added,
                    result.duplicates,
                    result.preview
                );
                print!(
                    "{}",
                    report::Text::new(false).linked_summary(&result.linked)
                );
            }
            Ok(())
        }
        SyncCommand::Pr {
            pr,
            git_repo,
            pr_range,
            main_range,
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
            let mappings = map_rebased_commits(&pr_commits, &main_commits);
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
            };
            let path = write_pr_sync_file(&data_repo, &repo, &record)?;
            if cli.json {
                println!(
                    "{}",
                    json!({
                        "ok": true,
                        "pr": pr,
                        "review_rework_rounds": rework_rounds,
                        "total_commits": record.commit_mappings.len(),
                        "resolved": resolved,
                        "path": path,
                    })
                );
            } else if !cli.quiet {
                println!(
                    "Synced PR #{pr}: {resolved}/{} commits mapped, review_rework_rounds={} -> {}",
                    record.commit_mappings.len(),
                    format_opt_u64(rework_rounds.map(u64::from)),
                    path.display()
                );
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
                println!("Synced task {task} ({status}) -> {}", path.display());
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
            let ingested = store.rebuild_repo_dir(&repos_dir(&data_repo).join(&repo))?;
            if cli.json {
                println!(
                    "{}",
                    json!({ "ok": true, "db": db_path, "events_ingested": ingested })
                );
            } else if !cli.quiet {
                println!(
                    "Rebuilt SQLite cache ({ingested} events) -> {}",
                    db_path.display()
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
        let json = match self {
            Self::Text(text) => {
                print!("{}", render(text, value));
                return Ok(());
            }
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
            let (store, _) = load_db_for_query(&data_repo, &repo, db.as_deref(), cfg)?;
            let result = store
                .report_links(&task_id, run.as_deref(), same_clock)
                .map_err(CliError::Links)?;
            output.print(&result, report::Text::links)
        }
        ReportCommand::Task { task_id, db } => {
            parse_work_item(&task_id).map_err(CliError::Validation)?;
            let (store, _) = load_db_for_query(&data_repo, &repo, db.as_deref(), cfg)?;
            let summary = store.task_summary(&task_id)?;
            output.print(&summary, report::Text::task)
        }

        ReportCommand::Runs {
            task_id,
            run,
            failed_or_cancelled,
            incomplete,
            db,
        } => {
            let (store, _) = load_db_for_query(&data_repo, &repo, db.as_deref(), cfg)?;
            let filter = RunFilter {
                run_id: run.as_deref(),
                failed_or_cancelled,
                incomplete,
            };
            let report = store.filtered_run_details(&task_id, filter)?;
            output.print(&report, report::Text::runs)
        }
        ReportCommand::Breakdown {
            task_id,
            by,
            same_clock,
            db,
        } => {
            let (store, _) = load_db_for_query(&data_repo, &repo, db.as_deref(), cfg)?;
            let report = store.task_breakdown(&task_id, by, same_clock)?;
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
            let (store, _) = load_db_for_query(&data_repo, &repo, db.as_deref(), cfg)?;
            let summary = store.global_summary()?;
            output.print(&summary, report::Text::summary)
        }

        ReportCommand::Doctor { db } => {
            let (store, _) = load_db_for_query(&data_repo, &repo, db.as_deref(), cfg)?;
            let doctor = store.doctor_report()?;
            output.print(&doctor, report::Text::doctor)
        }
    }
}

fn render_publish(report: &PublishReport) {
    let unit = report
        .task
        .as_deref()
        .or(report.run.as_deref())
        .unwrap_or_default();
    let base = format!("{}/{} ({})", report.remote, report.base_branch, report.base);
    if !report.has_changes() {
        println!("Nothing to publish: {unit} is already in {base}");
    } else if report.dry_run {
        println!("Dry run: {unit} would be published against {base}");
        if report.base_current == Some(false) {
            println!("  note    : the remote branch moved; fetch for an exact comparison");
        }
    } else if report.published {
        println!("Published {unit} against {base}");
    } else {
        println!("{unit} is already on its branch; nothing pushed");
    }
    for file in &report.files {
        let status = match file.status {
            FileStatus::Added => "added",
            FileStatus::Appended => "appended",
            FileStatus::Updated => "updated",
            FileStatus::Unchanged => "unchanged",
        };
        println!("  {status:<9} {}", file.path);
    }
    if let (Some(branch), true) = (&report.branch, report.has_changes()) {
        println!("  branch  : {branch}");
    }
    if let Some(commit) = &report.commit {
        println!("  commit  : {commit}");
    }
    if let Some(pr) = &report.pull_request {
        let created = match pr.created {
            Some(true) => "opened",
            Some(false) => "reused",
            None => "found open",
        };
        let merge = match (pr.in_merge_queue, pr.auto_merge) {
            (Some(true), _) => ", in the merge queue",
            (_, Some(true)) => ", auto-merge on",
            (_, Some(false)) => ", auto-merge off",
            _ => "",
        };
        println!("  PR      : {} ({created}{merge})", pr.url);
    }
}

fn render_run_table(rows: &[RunListRow]) {
    if rows.is_empty() {
        println!("No runs found.");
        return;
    }
    println!(
        "{:<30}  {:<14}  {:<10}  {:<10}  {:>7}  {:>8}  TASKS",
        "RUN ID", "ROLE", "STATUS", "COMPLETE", "COMMITS", "WALL"
    );
    for r in rows {
        println!(
            "{:<30}  {:<14}  {:<10}  {:<10}  {:>7}  {:>8}  {}{}",
            r.run_id,
            r.role,
            r.status.as_deref().unwrap_or("active"),
            r.completeness.as_deref().unwrap_or("unknown"),
            r.commit_count,
            r.wall_time_ms
                .map(format_ms)
                .unwrap_or_else(|| "n/a".into()),
            if r.task_ids.is_empty() {
                "none".to_owned()
            } else {
                r.task_ids.join(", ")
            },
            if r.shared { "  (shared)" } else { "" }
        );
    }
}
