//! `agent-run-tracker` CLI 入口。

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use agent_run_tracker::run_id::generate_run_id;
use agent_run_tracker::store::TelemetryDb;
use agent_run_tracker::validate::validate_data_repo;

#[derive(Parser)]
#[command(
    name = "agent-run-tracker",
    version,
    about = "Trustworthy CLI for collecting, deduplicating, redacting, and summarizing AI coding agent runs."
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// 生成一个新的符合契约 §3.1 规范的 `run_<26 位小写 ULID>`。
    NewId,
    /// 校验公开 JSONL 数据仓的 Schema、文件名一致性、脱敏红线与幂等键唯一性。
    Validate {
        /// 数据仓根目录（包含 `data/v1/...`）。
        #[arg(default_value = ".")]
        data_repo: PathBuf,
    },
    /// 从数据仓目录全量重建本地 SQLite 索引并按 Task 输出汇总。
    Report {
        /// 单个仓库数据目录（例如 `<data-repo>/data/v1/repos/laneflow`）。
        repo_data_dir: PathBuf,
        /// 目标工作项 ID（例如 `gh:illusion-tech/laneflow#1682`）。
        task_id: String,
        /// 可选本地 SQLite 缓存路径；缺省使用内存库。
        #[arg(long)]
        db: Option<PathBuf>,
    },
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<(), String> {
    match cli.command {
        Commands::NewId => {
            println!("{}", generate_run_id()?);
            Ok(())
        }
        Commands::Validate { data_repo } => {
            let report = validate_data_repo(&data_repo)?;
            if report.errors.is_empty() {
                println!(
                    "validate ok: files={}, events={}",
                    report.files_checked, report.events_checked
                );
                Ok(())
            } else {
                for err in &report.errors {
                    eprintln!("- {err}");
                }
                Err(format!("校验失败：共 {} 项违规", report.errors.len()))
            }
        }
        Commands::Report {
            repo_data_dir,
            task_id,
            db,
        } => {
            let mut store = match db {
                Some(path) => {
                    if path.exists() {
                        std::fs::remove_file(&path)
                            .map_err(|err| format!("清理旧 SQLite 缓存失败: {err}"))?;
                    }
                    TelemetryDb::open(&path)?
                }
                None => TelemetryDb::open_in_memory()?,
            };
            let ingested = store.load_repo_dir(&repo_data_dir)?;
            let summary = store.task_summary(&task_id)?;
            println!(
                "task={} events_ingested={} runs={} complete={} failed_or_cancelled={} no_commit={} input_tokens={:?} output_tokens={:?} total_tokens={:?} tool_calls={} tool_attempts={} tool_cumulative_ms={} tool_active_ms={}",
                summary.task_id,
                ingested,
                summary.total_runs,
                summary.complete_runs,
                summary.failed_or_cancelled_runs,
                summary.no_commit_runs,
                summary.input_tokens,
                summary.output_tokens,
                summary.total_tokens,
                summary.tool_logical_calls,
                summary.tool_total_attempts,
                summary.tool_cumulative_time_ms,
                summary.tool_active_time_ms,
            );
            Ok(())
        }
    }
}
