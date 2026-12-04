//! 在原工作树结束活动运行，或核验已有终态后只清理指针。

use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;

use agent_run_tracker::config::{ActiveRun, ActiveRunLock, UserConfig, load_active_run};
use agent_run_tracker::run_id::validate_run_id;
use agent_run_tracker::schema::{
    Completeness, EventEnvelope, EventPayload, MetricMode, MetricScope, Provenance, RunStatus,
    SCHEMA_VERSION,
};
use agent_run_tracker::store::{
    acquire_run_write_lock, append_event_to_run_file, commit_prepared_run_append,
    prepare_events_for_run_file, run_file_path,
};
use serde_json::json;

use super::{CliError, GlobalOpts, format_ms, now_ms, resolve_run_target};

pub(super) struct Outcome {
    pub status: RunStatus,
    pub completeness: Completeness,
    pub gap_reason: Option<String>,
    pub known_wait_ms: Option<u64>,
}

pub(super) enum Action {
    Finish(Outcome, Option<String>),
    ClearEnded(String),
}

struct Terminal {
    status: RunStatus,
    ended_at_ms: i64,
    wall_ms: u64,
}

impl Terminal {
    fn report(&self, cli: &GlobalOpts, id: &str, path: &Path, already_ended: bool) {
        if cli.json {
            println!(
                "{}",
                json!({
                    "ok": true, "run_id": id, "path": path, "status": self.status,
                    "ended_at_ms": self.ended_at_ms, "wall_time_ms": self.wall_ms,
                    "already_ended": already_ended,
                })
            );
        } else if !cli.quiet {
            let action = if already_ended {
                "Cleared pointer for already ended"
            } else {
                "Ended"
            };
            println!(
                "{action} {id} ({:?}, wall={})",
                self.status,
                format_ms(self.wall_ms)
            );
        }
    }
}

impl Outcome {
    fn event(self, id: &str, start: Option<i64>) -> (Terminal, EventEnvelope) {
        let ended_at_ms = now_ms();
        let wall_ms =
            u64::try_from(ended_at_ms.saturating_sub(start.unwrap_or(ended_at_ms))).unwrap_or(0);
        let terminal = Terminal {
            status: self.status,
            ended_at_ms,
            wall_ms,
        };
        let event = EventEnvelope {
            schema_version: SCHEMA_VERSION,
            ingest_event_id: format!("art_cli:{id}:run_ended"),
            native_event_id: None,
            run_id: id.to_owned(),
            recorded_at_ms: Some(ended_at_ms),
            payload: EventPayload::RunEnded {
                status: self.status,
                ended_at_ms,
                run_wall_time_ms: wall_ms,
                known_wait_time_ms: self.known_wait_ms,
                usage_summary: None,
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                provenance: Provenance {
                    source: "art_cli".to_string(),
                    producer_instance_id: id.to_owned(),
                    metric_mode: MetricMode::Delta,
                    scope: MetricScope::RunSelf,
                    completeness: self.completeness,
                    gap_reason: self.gap_reason,
                    adapter_version: env!("CARGO_PKG_VERSION").to_string(),
                },
            },
        };
        (terminal, event)
    }
}

/// 显式操作保留原有的目标和时间解析规则，绝不清理工作树指针。
pub(super) fn explicit(
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
    id: String,
    month: Option<String>,
    outcome: Outcome,
) -> Result<(), CliError> {
    let (id, month, root, repo) = resolve_run_target(cwd, cfg, cli, Some(id), month)?;
    let start = load_active_run(cwd)
        .ok()
        .flatten()
        .filter(|a| a.run_id == id)
        .map(|a| a.started_at_ms);
    let (terminal, event) = outcome.event(&id, start);
    let path =
        append_event_to_run_file(&root, &repo, &month, &event).map_err(CliError::Validation)?;
    terminal.report(cli, &id, &path, false);
    Ok(())
}

pub(super) fn active(cwd: &Path, cli: &GlobalOpts, action: Action) -> Result<(), CliError> {
    // 与 start 同序加锁，直到核验、可能的追加和指针清理都完成。
    let tree = ActiveRunLock::acquire(cwd)?;
    let active = tree
        .load()?
        .ok_or_else(|| "当前工作树没有活动 Run，请用 art run status 核对".to_string())?;
    let id = &active.run_id;
    validate_run_id(id).map_err(CliError::Validation)?;
    let outcome = match action {
        Action::ClearEnded(expected) => {
            if expected != *id {
                return Err(format!("当前指针不属于 {expected}，请用 art run status 核对").into());
            }
            None
        }
        Action::Finish(outcome, month) => {
            if month.is_some_and(|m| m != active.year_month) {
                return Err(format!("--year-month 与 {id} 的活动指针不匹配").into());
            }
            Some(outcome)
        }
    };
    let root = cwd.join(&active.data_repo);
    if cli.repo.as_ref().is_some_and(|r| *r != active.repo)
        || cli.data_repo.as_ref().is_some_and(|p| cwd.join(p) != root)
    {
        return Err(format!("--repo 或 --data-repo 与 {id} 的活动指针不匹配").into());
    }
    let path = run_file_path(&root, &active.repo, &active.year_month, id);
    // 锁会创建缺失的父目录。原记录不可用时，不要重建数据目录。
    if !path.is_file() {
        return Err(format!("原始记录 {} 不可用，保留指针", path.display()).into());
    }
    let _run_lock = acquire_run_write_lock(&root, &active.repo, &active.year_month, id)?;
    let saved = recorded_end(&path, &active)?;
    let already_ended = saved.is_some();
    let terminal = match saved {
        Some(saved) => {
            if outcome.is_some_and(|o| o.status != saved.status) {
                return Err(format!(
                    "{id} 已有终态 {:?}，与 --status 不符。核对后用 art run clear-ended {id} 清理指针",
                    saved.status
                ).into());
            }
            saved
        }
        None => {
            let outcome = outcome.ok_or_else(|| format!("{id} 尚无 run_ended，保留活动指针"))?;
            let (terminal, event) = outcome.event(id, Some(active.started_at_ms));
            let prepared =
                prepare_events_for_run_file(&root, &active.repo, &active.year_month, id, &[event])
                    .map_err(CliError::Validation)?;
            commit_prepared_run_append(&prepared)?;
            terminal
        }
    };
    tree.clear(&active).map_err(|err| format!(
        "{id} 已有 run_ended，但{err}。核对 art run status 并修复后，用 art run clear-ended {id} 清理"
    ))?;
    terminal.report(cli, id, &path, already_ended);
    Ok(())
}

/// 核对整份原始记录。归属不明、起点缺失或有多个终态时，保留指针和 JSONL。
fn recorded_end(path: &Path, active: &ActiveRun) -> Result<Option<Terminal>, CliError> {
    let io_err = |err| format!("读取原始记录 {} 失败: {err}，保留指针", path.display());
    if !fs::symlink_metadata(path).map_err(io_err)?.is_file() {
        return Err(format!("原始记录 {} 不是普通文件，保留指针", path.display()).into());
    }
    let reader = BufReader::new(fs::File::open(path).map_err(io_err)?);
    let id = &active.run_id;
    let start_key = format!("art_cli:{id}:run_started");
    let end_key = format!("art_cli:{id}:run_ended");
    let mut started = false;
    let mut end = None;
    for (idx, line) in reader.lines().enumerate() {
        let line = line.map_err(io_err)?;
        if line.trim().is_empty() {
            continue;
        }
        let invalid = |why: &str| {
            CliError::Validation(format!(
                "{}:{}: {why}，保留指针和原始记录",
                path.display(),
                idx + 1
            ))
        };
        let event: EventEnvelope = serde_json::from_str(&line)
            .map_err(|err| invalid(&format!("无法解析运行记录: {err}")))?;
        if event.run_id != *id || event.schema_version != SCHEMA_VERSION {
            return Err(invalid("Run ID 或 schema_version 不符"));
        }
        match event.payload {
            EventPayload::RunStarted {
                session_id,
                task_id,
                role,
                harness_id,
                harness_version,
                started_at_ms,
                provenance,
                ..
            } => {
                if started
                    || event.ingest_event_id != start_key
                    || event.recorded_at_ms != Some(started_at_ms)
                    || provenance.source != "art_cli"
                    || provenance.producer_instance_id != *id
                    || session_id != active.session_id
                    || task_id != active.task_id
                    || role != active.role
                    || harness_id != active.harness_id
                    || harness_version != active.harness_version
                    || started_at_ms != active.started_at_ms
                {
                    return Err(invalid("run_started 重复或与活动指针不匹配"));
                }
                started = true;
            }
            _ if !started => return Err(invalid("首条事件必须是 run_started")),
            EventPayload::RunEnded {
                status,
                ended_at_ms,
                run_wall_time_ms,
                provenance,
                ..
            } => {
                if end.is_some()
                    || event.ingest_event_id != end_key
                    || event.recorded_at_ms != Some(ended_at_ms)
                    || ended_at_ms < active.started_at_ms
                    || provenance.source != "art_cli"
                    || provenance.producer_instance_id != *id
                {
                    return Err(invalid("run_ended 重复、归属不符或早于起点"));
                }
                // 历史显式结束可能记录零时长。清理只回报原值，不能重算或改写。
                end = Some(Terminal {
                    status,
                    ended_at_ms,
                    wall_ms: run_wall_time_ms,
                });
            }
            _ if event.ingest_event_id == start_key || event.ingest_event_id == end_key => {
                return Err(invalid("其他事件占用了运行起点或终态的标识"));
            }
            _ => {}
        }
    }
    if !started {
        return Err(CliError::Validation(format!(
            "{id} 缺少 run_started，保留指针"
        )));
    }
    Ok(end)
}
