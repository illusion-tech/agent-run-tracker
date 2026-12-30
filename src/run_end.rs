//! 依据目标 JSONL 的起点结束运行。只有原工作树的隐式结束或清理能删除指针。

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use agent_run_tracker::config::{
    ActiveRun, ActiveRunLock, UserConfig, current_git_dir, load_active_run,
};
use agent_run_tracker::deferred;
use agent_run_tracker::git_dir::common_git_dir;
use agent_run_tracker::identity::{ArtCliEvent, RecordKey};
use agent_run_tracker::layout::validate_year_month;
use agent_run_tracker::outcomes::{ToolGap, tool_gap_counts};
use agent_run_tracker::pending_state;
use agent_run_tracker::run_id::validate_run_id;
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    Provenance, RunStatus,
};
use agent_run_tracker::write::{DataRepo, RunOpen, RunRef, RunTxn, WriteError};
use serde_json::json;

use super::{
    ActiveWrite, CliError, GlobalOpts, active_data_root, check_active_month, format_ms,
    lock_active_run, now_ms, require_utf8_path, resolve_run_target,
};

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

enum Pointer<'a> {
    Keep(Option<&'a ActiveRun>),
    Clear(&'a ActiveRunLock, &'a ActiveRun),
}

pub(super) struct Terminal {
    pub status: RunStatus,
    pub ended_at_ms: i64,
    pub wall_ms: u64,
    tool_gaps: std::collections::BTreeMap<&'static str, usize>,
}

impl Terminal {
    fn report(&self, cli: &GlobalOpts, id: &str, path: &Path, already_ended: bool) {
        if cli.json {
            let mut report = json!({
                "ok": true, "run_id": id, "path": path, "status": self.status,
                "ended_at_ms": self.ended_at_ms, "wall_time_ms": self.wall_ms,
                "already_ended": already_ended,
            });
            if !self.tool_gaps.is_empty() {
                report["tool_gaps"] = json!(self.tool_gaps);
            }
            println!("{report}");
        } else if !cli.quiet {
            let key = if already_ended { "cleared" } else { "ended" };
            println!(
                "{}",
                msg!(
                    cli.lang,
                    key,
                    run = id,
                    status = format!("{:?}", self.status),
                    wall = format_ms(self.wall_ms)
                )
            );
        }
    }
}

impl Outcome {
    fn check_tools(&self, cli: &GlobalOpts, gaps: &[ToolGap]) -> Result<(), CliError> {
        if !gaps.is_empty()
            && (self.completeness != Completeness::Partial
                || !pending_state::names(
                    self.gap_reason.as_deref(),
                    pending_state::UNRESOLVED_TOOL_RESULTS,
                ))
        {
            let counts = tool_gap_counts(gaps);
            let count = |code: &str| counts.get(code).copied().unwrap_or_default();
            let pending = count("pending_tool_result");
            let unknown = count("unknown_tool_status");
            let conflicts = count("conflicting_tool_results");
            return Err(CliError::Validation(cli.error_message(
                format!("工具结果待定 {pending}，状态未知 {unknown}，冲突 {conflicts}。请补导结果，或以 --completeness partial --gap-reason unresolved_tool_results 收尾 (unresolved_tools_at_end)。"),
                |lang| msg!(lang,"unresolved-tools-at-end",pending=pending,unknown=unknown,conflicts=conflicts),
            )));
        }
        Ok(())
    }
    fn event(
        self,
        cli: &GlobalOpts,
        id: &str,
        started_at_ms: i64,
        gaps: Vec<ToolGap>,
    ) -> Result<(Terminal, EventEnvelope), CliError> {
        let ended_at_ms = now_ms();
        if ended_at_ms < started_at_ms {
            return Err(cli.error_message(format!(
                "{id} 当前时间 ({ended_at_ms}) 早于开始时间 ({started_at_ms})，未写入终态。请在系统时钟恢复后重试"
            ),|lang|msg!(lang,"run-clock",id=id,end=ended_at_ms,start=started_at_ms)).into());
        }
        let (mut terminal, mut event) = self.event_at(cli, id, started_at_ms, ended_at_ms)?;
        terminal.tool_gaps = tool_gap_counts(&gaps);
        if let EventPayload::RunEnded { tool_gaps, .. } = &mut event.payload {
            *tool_gaps = gaps;
        }
        Ok((terminal, event))
    }

    /// The terminal event at a given end, which must not precede the start.
    pub(super) fn event_at(
        self,
        cli: &GlobalOpts,
        id: &str,
        started_at_ms: i64,
        ended_at_ms: i64,
    ) -> Result<(Terminal, EventEnvelope), CliError> {
        if ended_at_ms < started_at_ms {
            return Err(CliError::Validation(cli.error_message(
                format!("{id} 结束时间 ({ended_at_ms}) 早于开始时间 ({started_at_ms})，未写入"),
                |lang| {
                    msg!(
                        lang,
                        "invalid-end",
                        id = id,
                        end = ended_at_ms,
                        start = started_at_ms
                    )
                },
            )));
        }
        let wall_ms = ended_at_ms.abs_diff(started_at_ms);
        let terminal = Terminal {
            status: self.status,
            ended_at_ms,
            wall_ms,
            tool_gaps: Default::default(),
        };
        let event = EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: RecordKey::ArtCli {
                run: id.to_owned(),
                event: ArtCliEvent::RunEnded,
            }
            .encode(),
            native_event_id: None,
            run_id: id.to_owned(),
            recorded_at_ms: Some(ended_at_ms),
            payload: EventPayload::RunEnded {
                status: self.status,
                ended_at_ms,
                run_wall_time_ms: wall_ms,
                known_wait_time_ms: self.known_wait_ms,
                tool_gaps: Vec::new(),
                removed: Default::default(),
                provenance: Provenance {
                    source: "art_cli".to_string(),
                    producer_instance_id: id.to_owned(),
                    source_anchor: None,
                    metric_mode: MetricMode::Delta,
                    scope: MetricScope::RunSelf,
                    completeness: self.completeness,
                    gap_reason: self.gap_reason,
                    adapter_version: env!("CARGO_PKG_VERSION").to_string(),
                },
            },
        };
        Ok((terminal, event))
    }
}

/// 显式操作只使用目标记录的起点，绝不清理当前工作树的指针。
pub(super) fn explicit(
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
    id: String,
    month: Option<String>,
    outcome: Outcome,
) -> Result<(), CliError> {
    let target = resolve_run_target(cwd, cfg, cli, id, month)?;
    let active = load_active_run(cwd)
        .ok()
        .flatten()
        .filter(|a| a.run_id == target.id);
    finish(
        cli,
        (&target.root, &target.repo, &target.month),
        &target.id,
        Some(outcome),
        Pointer::Keep(active.as_ref()),
        current_git_dir(cwd).ok().as_deref(),
    )
}

pub(super) fn active(
    cwd: &Path,
    cli: &GlobalOpts,
    expected: Option<&str>,
    action: Action,
) -> Result<(), CliError> {
    // 与 start 同序加锁，直到核验、可能的追加和指针清理都完成。
    let (tree, active) = lock_active_run(cwd, cli, expected)?;
    let id = &active.run_id;
    validate_run_id(id).map_err(CliError::Validation)?;
    let (outcome, month) = match action {
        Action::ClearEnded(expected) => {
            if expected != *id {
                let detail = if cli.json {
                    format!("当前指针不属于 {expected}，请用 art run status 核对")
                } else {
                    msg!(cli.lang, "bad-pointer", id = expected)
                };
                return Err(detail.into());
            }
            // 旧指针可能保留两层年月。仅在显式清理时定位移走的记录。
            let month = active.year_month.replace(['/', '\\'], "-");
            validate_year_month(&month).map_err(CliError::Validation)?;
            (None, month)
        }
        Action::Finish(outcome, month) => {
            check_active_month(&active, month.as_deref())?;
            (Some(outcome), active.year_month.clone())
        }
    };
    let root = active_data_root(cwd, cli, &active, ActiveWrite::Finish)?;
    finish(
        cli,
        (&root, &active.repo, &month),
        id,
        outcome,
        Pointer::Clear(&tree, &active),
        current_git_dir(cwd).ok().as_deref(),
    )
}

/// Write or verify the end of a Run under its file lock. `git_dir` is the
/// worktree whose pending records (`pending_state`) a new end is checked
/// against; the records of the Run are removed once it has ended, and so is
/// its deferred record (`deferred`) in the repository of that worktree.
///
/// A deferred Run is closed by `art run finalize`, which holds the lock of
/// its record and writes the end itself ([`stage_end`]). This end takes that
/// lock, failing at once while `finalize` holds it, and writes no new
/// `complete` end: only `finalize` can show that nothing is missing.
fn finish(
    cli: &GlobalOpts,
    (root, repo, month): (&Path, &str, &str),
    id: &str,
    outcome: Option<Outcome>,
    pointer: Pointer<'_>,
    git_dir: Option<&Path>,
) -> Result<(), CliError> {
    let data = DataRepo::new(root);
    let mut txn = data.begin(
        RunRef {
            repo,
            month,
            run_id: id,
        },
        RunOpen::Existing,
    )?;
    let path = txn.path().to_path_buf();
    if cli.json {
        require_utf8_path(&path, "Run 记录")?;
    }
    let (started_at_ms, saved, unresolved) = recorded_lifecycle(&txn, id, &pointer)?;
    let already_ended = saved.is_some();
    // Taken under the Run file lock, so a deferral that committed before it
    // is seen; never waited for, so the order against `finalize`, which
    // takes it before the Run file lock, cannot deadlock.
    let common = git_dir.and_then(|dir| common_git_dir(dir).ok());
    let deferred_lock = match common.as_deref() {
        Some(common) if deferred::exists(common, id).map_err(CliError::Validation)? => {
            Some(deferred::lock(common, id).map_err(CliError::Runtime)?)
        }
        _ => None,
    };
    // The Run file lock keeps imports of this Run out until the end is
    // written; the record lock keeps out a late confirmation of an import
    // that committed before it.
    let records = match git_dir {
        Some(dir) if pending_state::exists(dir, id).map_err(CliError::Validation)? => Some((
            dir,
            pending_state::lock(dir, id).map_err(CliError::Runtime)?,
        )),
        _ => None,
    };
    let terminal = match saved {
        Some(saved) => {
            if matches!(pointer, Pointer::Keep(_)) {
                return Err(CliError::Validation(cli.error_message(format!(
                    "{id} 已有 run_ended。如原工作树仍有匹配指针，请核对后用 art run clear-ended {id}"
                ),|lang|msg!(lang,"exists-end",id=id))));
            }
            if outcome.is_some_and(|o| o.status != saved.status) {
                let status = format!("{:?}", saved.status);
                let message = cli.error_message(
                    format!("{id} 已有终态 {status}，与 --status 不符。核对后用 art run clear-ended {id} 清理指针"),
                    |lang| msg!(lang, "wrong-end", id = id, status = status),
                );
                return Err(CliError::Detailed(
                    WriteError::Runtime(message),
                    json!({ "code": "run_status_mismatch" }),
                ));
            }
            txn.verify_unchanged()?;
            saved
        }
        None => {
            let outcome = outcome.ok_or_else(|| {
                cli.error_message(
                    format!("{id} 尚无 run_ended，保留活动指针"),
                    |lang| msg!(lang, "missing-end", id = id),
                )
            })?;
            if deferred_lock.is_some() && outcome.completeness == Completeness::Complete {
                return Err(CliError::Validation(format!(
                    "Run `{id}` 已推迟收尾，只有 art run finalize 能以 complete 结束它；请用 art run finalize --run {id}，或以 partial 或 unknown 结束 (deferred_run_needs_finalize)"
                )));
            }
            outcome.check_tools(cli, &unresolved)?;
            let outcome = super::check_pending_at_end(git_dir, id, outcome)?;
            let (terminal, event) = outcome.event(cli, id, started_at_ms, unresolved)?;
            txn.stage(&[event])?;
            terminal
        }
    };
    // 提交后仍持有锁，直到指针清理完成。
    let _committed = txn.commit()?;
    if let Pointer::Clear(tree, active) = pointer {
        if active.year_month != month {
            // 原始年月经验证只可能是 YYYY/MM 或 YYYY\\MM。两处都有文件时无法确认迁移。
            let runs = path.ancestors().nth(2).ok_or_else(|| {
                cli.error_message(
                    format!("缺少 Run 月份目录: {}", path.display()),
                    |lang| msg!(lang, "no-month-dir", path = path.display()),
                )
            })?;
            let old = runs.join(&active.year_month).join(format!("{id}.jsonl"));
            match fs::symlink_metadata(&old) {
                Err(err) if err.kind() == ErrorKind::NotFound => {}
                Err(err) => {
                    return Err(cli
                        .error_message(
                            format!("无法核对旧记录 {}: {err}", old.display()),
                            |lang| msg!(lang, "verify-old", path = old.display(), reason = err),
                        )
                        .into());
                }
                Ok(_) => {
                    return Err(cli
                        .error_message(
                            format!(
                                "{} 与 {} 同时存在，保留活动指针",
                                old.display(),
                                path.display()
                            ),
                            |lang| {
                                msg!(
                                    lang,
                                    "two-records",
                                    old = old.display(),
                                    new = path.display()
                                )
                            },
                        )
                        .into());
                }
            }
        }
        tree.clear(active).map_err(|err| cli.error_message(format!(
            "{id} 已有 run_ended，但{err}。核对 art run status 并修复后，用 art run clear-ended {id} 清理"
        ),|lang|msg!(lang,"failed-clear",id=id,reason=lang.diagnostic(&err))))?;
    }
    if let Some((dir, _lock)) = &records
        && let Err(err) = pending_state::remove(dir, id)
    {
        eprintln!("{}", msg!(cli.lang, "notice", notice = err));
    }
    // An ended Run waits for no `art run finalize`; one that holds its
    // record's lock removes the record itself as well.
    if let Some(common) = &common
        && let Err(err) = deferred::remove(common, id)
    {
        eprintln!("{}", msg!(cli.lang, "notice", notice = err));
    }
    terminal.report(cli, id, &path, already_ended);
    Ok(())
}

/// 读日志期间目标可能已被换成同名文件。隐式追加前核对起点和活动指针。
pub(super) fn check_active_record(
    txn: &RunTxn<'_>,
    active: &ActiveRun,
) -> Result<Option<Terminal>, CliError> {
    let (_, end, _) = recorded_lifecycle(txn, &active.run_id, &Pointer::Keep(Some(active)))?;
    Ok(end)
}

/// 核对整份原始记录。归属不明、起点缺失或有多个终态时，保留指针和 JSONL。
/// Stage the end of a Run without one in an open transaction, for a caller
/// that commits it together with other records (`art run finalize`).
pub(super) fn stage_end(
    txn: &mut RunTxn<'_>,
    cli: &GlobalOpts,
    id: &str,
    outcome: Outcome,
) -> Result<Terminal, CliError> {
    let (started_at_ms, saved, unresolved) = recorded_lifecycle(txn, id, &Pointer::Keep(None))?;
    if saved.is_some() {
        return Err(CliError::Validation(cli.error_message(
            format!(
                "{id} 已有 run_ended。如原工作树仍有匹配指针，请核对后用 art run clear-ended {id}"
            ),
            |lang| msg!(lang, "exists-end", id = id),
        )));
    }
    outcome.check_tools(cli, &unresolved)?;
    let (terminal, event) = outcome.event(cli, id, started_at_ms, unresolved)?;
    txn.stage(&[event])?;
    Ok(terminal)
}

fn recorded_lifecycle(
    txn: &RunTxn<'_>,
    id: &str,
    pointer: &Pointer<'_>,
) -> Result<(i64, Option<Terminal>, Vec<ToolGap>), CliError> {
    let active = match *pointer {
        Pointer::Keep(active) => active,
        Pointer::Clear(_, active) => Some(active),
    };
    // Rust 调用方自行分配事件键。只有工作树指针的清理要求 CLI 创建的边界事件。
    let clearing = matches!(pointer, Pointer::Clear(..));
    let cli_key = |event| {
        RecordKey::ArtCli {
            run: id.to_owned(),
            event,
        }
        .encode()
    };
    let mut start_key = cli_key(ArtCliEvent::RunStarted);
    let end_key = cli_key(ArtCliEvent::RunEnded);
    let path = txn.path();
    let mut start = None;
    let mut declared_root_runtime = None;
    let mut progress = agent_run_tracker::outcomes::ToolProgress::default();
    let mut end = None;
    for (idx, line) in txn.contents().lines().enumerate() {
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
        let event: EventEnvelope = serde_json::from_str(line)
            .map_err(|err| invalid(&format!("无法解析运行记录: {err}")))?;
        if event.run_id != id || event.schema_version != EVENT_SCHEMA_VERSION {
            return Err(invalid("Run ID 或 schema_version 不符"));
        }
        progress.observe(&event);
        let from_cli = |key: &str, timestamp: i64, provenance: &Provenance| {
            event.ingest_event_id == key
                && event.recorded_at_ms == Some(timestamp)
                && provenance.source == "art_cli"
                && provenance.producer_instance_id == id
        };
        match event.payload {
            EventPayload::RunStarted {
                role,
                harness_id,
                harness_version,
                started_at_ms,
                provenance,
                ..
            } => {
                if start.is_some()
                    || event.ingest_event_id.trim().is_empty()
                    || event.ingest_event_id == end_key
                    || (clearing && !from_cli(&start_key, started_at_ms, &provenance))
                    || active.is_some_and(|a| {
                        role != a.role
                            || harness_id != a.harness_id
                            || harness_version != a.harness_version
                            || started_at_ms != a.started_at_ms
                    })
                {
                    return Err(invalid("run_started 重复或归属不符"));
                }
                start_key = event.ingest_event_id;
                start = Some(started_at_ms);
            }
            _ if start.is_none() => return Err(invalid("首条事件必须是 run_started")),
            EventPayload::ExecutionEvidence {
                fact: agent_run_tracker::schema::ExecutionFact::RootRuntimeDeclared(root),
            } => {
                if declared_root_runtime.replace(root).is_some() {
                    return Err(invalid("根主体的引擎声明重复"));
                }
            }
            EventPayload::RunEnded {
                status,
                ended_at_ms,
                run_wall_time_ms,
                tool_gaps,
                provenance,
                ..
            } => {
                if end.is_some()
                    || start.is_some_and(|ts| ended_at_ms < ts)
                    || (clearing && !from_cli(&end_key, ended_at_ms, &provenance))
                {
                    return Err(invalid("run_ended 重复、归属不符或早于起点"));
                }
                // 历史显式结束可能记录零时长。清理只回报原值，不能重算或改写。
                end = Some(Terminal {
                    status,
                    ended_at_ms,
                    wall_ms: run_wall_time_ms,
                    tool_gaps: tool_gap_counts(&tool_gaps),
                });
            }
            _ if event.ingest_event_id == start_key || event.ingest_event_id == end_key => {
                return Err(invalid("其他事件占用了运行起点或终态的标识"));
            }
            _ => {}
        }
    }
    let start =
        start.ok_or_else(|| CliError::Validation(format!("{id} 缺少 run_started，保留指针")))?;
    if active.is_some_and(|a| a.declared_root_runtime != declared_root_runtime) {
        return Err(CliError::Validation(format!(
            "{id} 根主体的引擎声明与活动指针不符，保留指针"
        )));
    }
    Ok((start, end, progress.gaps()))
}
