//! Deferred ends (`agent_run_tracker::deferred`): `art run defer` records
//! what a Run needs to be closed after its session stops, `art run finalize`
//! imports every recorded file and range again with `--finalize` and ends
//! the Run, and `art run deferred` lists the records of the repository.

use std::path::{Path, PathBuf};

use agent_run_tracker::config::{ActiveRunLock, UserConfig, current_git_dir};
use agent_run_tracker::deferred::{self, Deferred, Entry};
use agent_run_tracker::git_dir::common_git_dir;
use agent_run_tracker::identity::{CLAUDE_OTLP, CLAUDE_TRANSCRIPT};
use agent_run_tracker::pending_state::{self, ImportPending};
use agent_run_tracker::run_id::validate_run_id;
use agent_run_tracker::schema::{Completeness, EventEnvelope, EventPayload, RunStatus};
use agent_run_tracker::write::{DataRepo, RunOpen, RunRef, WriteError};
use serde_json::json;

use super::{
    ActiveWrite, CliAdapterKind, CliError, GlobalOpts, Selection, SourceLog, active_data_root,
    format_ms, ingest_log_inner, now_ms, run_end, run_has_ended,
};

/// How a deferred Run is to end, as `art run defer` takes it.
pub(super) struct Plan {
    pub status: RunStatus,
    pub gap_reason: Option<String>,
    pub known_wait_ms: Option<u64>,
    pub until_ms: Option<i64>,
}

/// The sources a deferred Run may hold usage from: those whose readers
/// record what an import left pending, so that `finalize` can tell whether
/// the imports it repeats left anything.
const SOURCES: [&str; 2] = [CLAUDE_TRANSCRIPT, CLAUDE_OTLP];

fn reader(name: &str) -> Option<CliAdapterKind> {
    match name {
        "claude-code" => Some(CliAdapterKind::ClaudeCode),
        "claude-code-otel" => Some(CliAdapterKind::ClaudeCodeOtel),
        _ => None,
    }
}

/// The Git directory of this worktree and the common directory of its
/// repository.
fn git_dirs(cwd: &Path) -> Result<(PathBuf, PathBuf), CliError> {
    let git_dir = current_git_dir(cwd).map_err(CliError::Runtime)?;
    let common = common_git_dir(&git_dir).map_err(CliError::Runtime)?;
    Ok((git_dir, common))
}

/// A gap reason list that names at least one reason, or `None`.
fn declared(gap_reason: Option<&str>) -> Option<&str> {
    gap_reason.filter(|reasons| !reasons.trim().is_empty())
}

/// The name a status has on the command line and in JSON.
fn status_name(status: RunStatus) -> String {
    serde_json::to_value(status)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// A path as the file system resolves it, or as given when it cannot.
fn resolved(cwd: &Path, path: &Path) -> PathBuf {
    let path = cwd.join(path);
    std::fs::canonicalize(&path).unwrap_or(path)
}

fn error_text(err: &CliError) -> String {
    match err {
        CliError::Links(message) => (*message).to_owned(),
        CliError::Runtime(message) | CliError::Validation(message) => message.clone(),
        CliError::Detailed(err, _) => err.message().to_owned(),
    }
}

/// Defer the end of this worktree's active Run: under the pointer lock and
/// the Run's file lock, move what its imports left pending
/// (`pending_state`) into the deferred record, each range closed at the
/// moment of deferring, and release the pointer.
pub(super) fn defer(cwd: &Path, cli: &GlobalOpts, mut plan: Plan) -> Result<(), CliError> {
    // An empty list declares no gap, so `finalize` can still end complete.
    plan.gap_reason = declared(plan.gap_reason.as_deref()).map(str::to_owned);
    if pending_state::names_uncollected_tail(plan.gap_reason.as_deref()) {
        return Err(CliError::Validation(
            "推迟收尾不声明 uncollected_tail：run finalize 会补导会话末段 (deferred_uncollected_tail)"
                .to_owned(),
        ));
    }
    let tree = ActiveRunLock::acquire(cwd)?;
    let active = tree.load()?.ok_or_else(|| {
        cli.error_text(
            "no-current-run",
            "当前工作树没有活动 Run，请用 art run status 核对",
        )
    })?;
    let id = active.run_id.clone();
    validate_run_id(&id).map_err(CliError::Validation)?;
    let root = active_data_root(cwd, cli, &active, ActiveWrite::Finish)?;
    let (git_dir, common) = git_dirs(cwd)?;
    // No import of the Run commits while its records move.
    let data = DataRepo::new(&root);
    let txn = data.begin(
        RunRef {
            repo: &active.repo,
            month: &active.year_month,
            run_id: &id,
        },
        RunOpen::Existing,
    )?;
    run_end::check_active_record(&txn, &active)?;
    if run_has_ended(txn.contents()) {
        return Err(CliError::Validation(format!(
            "Run `{id}` 已结束，不能推迟收尾；核对后用 art run clear-ended 清理指针 (deferred_run_ended)"
        )));
    }
    let mut linked = false;
    for line in txn
        .contents()
        .lines()
        .filter(|line| !line.trim().is_empty())
    {
        let event: EventEnvelope = serde_json::from_str(line)
            .map_err(|err| CliError::Validation(format!("解析 Run `{id}` 的记录失败: {err}")))?;
        if matches!(event.payload, EventPayload::TaskLinked { .. }) {
            linked = true;
        }
        if let Some(source) = event.source()
            && source != "art_cli"
            && !SOURCES.contains(&source)
        {
            return Err(CliError::Validation(format!(
                "Run `{id}` 含来源 `{source}` 的记录，该来源尚不支持推迟收尾；请在会话内用 art run end 结束 (deferred_unsupported_source)"
            )));
        }
    }
    if !linked {
        return Err(CliError::Validation(
            "Run 没有关联任何工作项；先用 `art run link-task` 关联 (run_without_work_item)"
                .to_owned(),
        ));
    }
    let _records = pending_state::lock(&git_dir, &id).map_err(CliError::Runtime)?;
    let recorded = pending_state::load(&git_dir, &id).map_err(CliError::Runtime)?;
    if recorded.is_empty() {
        return Err(CliError::Validation(format!(
            "本工作树没有导入 Run `{id}` 的记录，无法推迟收尾；请先导入，或用 art run end 结束 (deferred_without_imports)"
        )));
    }
    let deferred_at_ms = now_ms();
    let until = plan.until_ms.unwrap_or(deferred_at_ms);
    let mut imports: Vec<ImportPending> = Vec::new();
    for mut import in recorded {
        if reader(&import.selection.adapter).is_none() {
            return Err(CliError::Validation(format!(
                "Run `{id}` 含来源 `{}` 的记录，该来源尚不支持推迟收尾；请在会话内用 art run end 结束 (deferred_unsupported_source)",
                import.selection.adapter
            )));
        }
        if let Some(since) = import.selection.since_ms
            && since > until
        {
            return Err(CliError::Validation(format!(
                "--until-ms `{until}` 早于导入区间的起点 `{since}` (deferred_until_before_since)"
            )));
        }
        // The range ends where the Run's work ends, so `finalize` never
        // infers it again and a resumed session stays outside the Run.
        import.selection.until_ms = Some(import.selection.until_ms.map_or(until, |u| u.min(until)));
        if !imports
            .iter()
            .any(|known| known.selection == import.selection)
        {
            imports.push(import);
        }
    }
    let record = Deferred {
        schema_version: deferred::SCHEMA_VERSION,
        run_id: id.clone(),
        repo: active.repo.clone(),
        year_month: active.year_month.clone(),
        data_repo: root,
        deferred_at_ms,
        status: plan.status,
        gap_reason: plan.gap_reason,
        known_wait_ms: plan.known_wait_ms,
        imports,
    };
    let _deferred = deferred::lock(&common, &id).map_err(CliError::Runtime)?;
    let path = deferred::save(&common, &record).map_err(CliError::Runtime)?;
    tree.clear(&active).map_err(CliError::Runtime)?;
    if let Err(err) = pending_state::remove(&git_dir, &id) {
        eprintln!("{}", msg!(cli.lang, "notice", notice = err));
    }
    drop(txn);
    let n = record.imports.len();
    if cli.json {
        println!(
            "{}",
            json!({
                "ok": true,
                "run_id": id,
                "path": path,
                "deferred_at_ms": deferred_at_ms,
                "until_ms": until,
                "status": record.status,
                "selections": n,
            })
        );
    } else if !cli.quiet {
        println!("{}", msg!(cli.lang, "deferred-run", run = id, n = n));
    }
    Ok(())
}

/// Close a deferred Run: under its record's lock, import every recorded
/// file and range again with `--finalize`, then end the Run as complete when
/// nothing is left pending and no file changed, or as partial with
/// `--allow-partial`.
pub(super) fn finalize(
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
    run_id: &str,
    allow_partial: bool,
) -> Result<(), CliError> {
    validate_run_id(run_id).map_err(CliError::Validation)?;
    let (git_dir, common) = git_dirs(cwd)?;
    let _lock = deferred::lock(&common, run_id).map_err(CliError::Runtime)?;
    let record = deferred::load(&common, run_id)
        .map_err(|err| {
            CliError::Validation(format!(
                "Run `{run_id}` 的待收尾记录无法使用：`{err}` (deferred_record_invalid)"
            ))
        })?
        .ok_or_else(|| {
            CliError::Validation(format!(
                "本仓库没有 Run `{run_id}` 的待收尾记录 (deferred_record_missing)"
            ))
        })?;
    if let Some(repo) = &cli.repo
        && *repo != record.repo
    {
        return Err(CliError::Validation(format!(
            "--repo `{repo}` 与待收尾记录的 `{}` 不符 (deferred_repo_mismatch)",
            record.repo
        )));
    }
    if let Some(data_repo) = &cli.data_repo
        && resolved(cwd, data_repo) != resolved(cwd, &record.data_repo)
    {
        return Err(CliError::Validation(format!(
            "--data-repo `{}` 与待收尾记录的 `{}` 不符 (deferred_data_repo_mismatch)",
            data_repo.display(),
            record.data_repo.display()
        )));
    }
    let data = DataRepo::new(&record.data_repo);
    let txn = data.begin(
        RunRef {
            repo: &record.repo,
            month: &record.year_month,
            run_id,
        },
        RunOpen::Existing,
    )?;
    let ended = run_has_ended(txn.contents());
    drop(txn);
    if ended {
        // What an earlier attempt here left pending checks no end any more.
        let _records = pending_state::lock(&git_dir, run_id).map_err(CliError::Runtime)?;
        pending_state::remove(&git_dir, run_id).map_err(CliError::Runtime)?;
        deferred::remove(&common, run_id).map_err(CliError::Runtime)?;
        if cli.json {
            println!(
                "{}",
                json!({"ok": true, "run_id": run_id, "already_ended": true})
            );
        } else if !cli.quiet {
            println!("{}", msg!(cli.lang, "finalize-already-ended", run = run_id));
        }
        return Ok(());
    }
    // The imports and the end write as the record names the Run, silently:
    // this command reports for them, a changed file included.
    let quiet = GlobalOpts {
        lang: cli.lang,
        data_repo: Some(record.data_repo.clone()),
        repo: Some(record.repo.clone()),
        json: false,
        quiet: true,
        notices: !cli.json,
    };
    let mut rows = Vec::new();
    let mut open = 0_usize;
    for import in &record.imports {
        let selection = &import.selection;
        let adapter = reader(&selection.adapter).ok_or_else(|| {
            CliError::Validation(format!(
                "Run `{run_id}` 的待收尾记录无法使用：`{}` (deferred_record_invalid)",
                selection.adapter
            ))
        })?;
        let file = PathBuf::from(&selection.file);
        let log = SourceLog {
            adapter,
            file: &file,
            execution_id: None,
            counter_start: "0",
            source_anchor: selection.source_anchor.as_deref(),
            selection: Selection {
                since_ms: selection.since_ms,
                until_ms: selection.until_ms,
                finalize: true,
                ..Selection::default()
            },
        };
        let target = (
            Some(run_id.to_owned()),
            Some(record.year_month.clone()),
            import.producer_id.clone(),
        );
        let mut row = json!({
            "adapter": selection.adapter,
            "file": selection.file,
            "since_ms": selection.since_ms,
            "until_ms": selection.until_ms,
        });
        match ingest_log_inner(log, target, None, None, cwd, cfg, &quiet) {
            Ok(summary) => {
                let (requests, tools) = summary.pending.unwrap_or((0, 0));
                if requests > 0 || tools > 0 || summary.moved {
                    open += 1;
                }
                row["events_written"] = json!(summary.written);
                row["events_skipped_duplicate"] = json!(summary.skipped);
                row["pending_requests"] = json!(requests);
                row["pending_tools"] = json!(tools);
                row["changed"] = json!(summary.moved);
                if !cli.json && !cli.quiet {
                    let key = if summary.moved {
                        "finalize-import-changed"
                    } else {
                        "finalize-import"
                    };
                    println!(
                        "{}",
                        msg!(
                            cli.lang,
                            key,
                            adapter = selection.adapter,
                            file = selection.file,
                            written = summary.written,
                            requests = requests,
                            tools = tools
                        )
                    );
                }
            }
            Err(err) => {
                open += 1;
                let text = error_text(&err);
                if !cli.json {
                    eprintln!(
                        "{}",
                        msg!(
                            cli.lang,
                            "finalize-import-failed",
                            adapter = selection.adapter,
                            file = selection.file,
                            error = cli.lang.diagnostic(&text)
                        )
                    );
                }
                row["error"] = json!(text);
            }
        }
        rows.push(row);
    }
    let declared_reason = declared(record.gap_reason.as_deref());
    let (completeness, gap_reason) = if open == 0 {
        match declared_reason {
            Some(reason) => (Completeness::Partial, Some(reason.to_owned())),
            None => (Completeness::Complete, None),
        }
    } else if allow_partial {
        let missing = pending_state::MISSING_RESPONSE_RECORDS;
        let reason = match declared_reason {
            Some(reason) if pending_state::names(Some(reason), missing) => reason.to_owned(),
            Some(reason) => format!("{reason},{missing}"),
            None => missing.to_owned(),
        };
        (Completeness::Partial, Some(reason))
    } else {
        // One error object carries what each import found, so `--json`
        // keeps a single error line.
        return Err(CliError::Detailed(
            WriteError::Validation(format!(
                "Run `{run_id}` 有 `{open}` 个文件或区间补导后仍有未完成项、读取失败或文件仍在变化，Run 保持未结束；请在会话停止写入后重试，或加 --allow-partial 以 partial 结束 (finalize_incomplete)"
            )),
            json!({"run_id": run_id, "imports": rows}),
        ));
    };
    let outcome = run_end::Outcome {
        status: record.status,
        completeness,
        gap_reason: gap_reason.clone(),
        known_wait_ms: record.known_wait_ms,
    };
    run_end::explicit(
        cwd,
        cfg,
        &quiet,
        run_id.to_owned(),
        Some(record.year_month.clone()),
        outcome,
    )?;
    deferred::remove(&common, run_id).map_err(CliError::Runtime)?;
    let completeness = match completeness {
        Completeness::Complete => "complete",
        Completeness::Partial => "partial",
        Completeness::Unknown => "unknown",
    };
    if cli.json {
        println!(
            "{}",
            json!({
                "ok": true,
                "run_id": run_id,
                "already_ended": false,
                "status": record.status,
                "completeness": completeness,
                "gap_reason": gap_reason,
                "imports": rows,
            })
        );
    } else if !cli.quiet {
        println!(
            "{}",
            msg!(
                cli.lang,
                "finalize-ended",
                run = run_id,
                status = status_name(record.status),
                completeness = completeness
            )
        );
    }
    Ok(())
}

/// List the deferred records of the repository, with how long each waited.
pub(super) fn list(cwd: &Path, cli: &GlobalOpts) -> Result<(), CliError> {
    let (_, common) = git_dirs(cwd)?;
    let now = now_ms();
    let entries = deferred::list(&common).map_err(CliError::Runtime)?;
    let mut records = Vec::new();
    let mut damaged = Vec::new();
    for entry in entries {
        match entry {
            Entry::Deferred(record) => records.push(record),
            Entry::Damaged { file, reason } => damaged.push((file, reason)),
        }
    }
    if cli.json {
        let records: Vec<_> = records
            .iter()
            .map(|record| {
                json!({
                    "run_id": record.run_id,
                    "repo": record.repo,
                    "year_month": record.year_month,
                    "deferred_at_ms": record.deferred_at_ms,
                    "waited_ms": now.saturating_sub(record.deferred_at_ms).max(0),
                    "status": record.status,
                    "selections": record.imports.len(),
                })
            })
            .collect();
        let damaged: Vec<_> = damaged
            .iter()
            .map(|(file, reason)| json!({"file": file, "reason": reason}))
            .collect();
        println!(
            "{}",
            json!({"ok": true, "deferred": records, "damaged": damaged})
        );
    } else if !cli.quiet {
        if records.is_empty() && damaged.is_empty() {
            println!("{}", cli.lang.text("deferred-none"));
        }
        for record in &records {
            let waited = u64::try_from(now.saturating_sub(record.deferred_at_ms)).unwrap_or(0);
            println!(
                "{}",
                msg!(
                    cli.lang,
                    "deferred-entry",
                    run = record.run_id,
                    repo = record.repo,
                    waited = format_ms(waited),
                    n = record.imports.len()
                )
            );
        }
        for (file, reason) in &damaged {
            println!(
                "{}",
                msg!(cli.lang, "deferred-damaged", file = file, reason = reason)
            );
        }
    }
    Ok(())
}
