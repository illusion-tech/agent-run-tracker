//! Deferred ends (`agent_run_tracker::deferred`): `art run defer` records
//! what a Run needs to be closed after its session stops, `art run finalize`
//! imports every recorded file and range again with `--finalize` and ends
//! the Run, and `art run deferred` lists the records of the repository.

use std::fs;
use std::path::{Path, PathBuf};

use agent_run_tracker::config::{ActiveRunLock, UserConfig, current_git_dir};
use agent_run_tracker::deferred::{self, Deferred, DeferredImport, Entry};
use agent_run_tracker::git_dir::common_git_dir;
use agent_run_tracker::identity::CLAUDE_TRANSCRIPT;
use agent_run_tracker::pending_state;
use agent_run_tracker::run_id::validate_run_id;
use agent_run_tracker::schema::{Completeness, RunStatus};
use agent_run_tracker::write::{DataRepo, RunOpen, RunRef, WriteError};
use serde_json::{Value, json};

use super::{
    ActiveWrite, CliAdapterKind, CliError, GlobalOpts, Selection, SourceLog, active_data_root,
    bytes_digest, format_ms, ingest_log_inner, now_ms, run_end, run_has_ended,
};

/// How a deferred Run is to end, as `art run defer` takes it.
pub(super) struct Plan {
    pub status: RunStatus,
    pub gap_reason: Option<String>,
    pub known_wait_ms: Option<u64>,
    pub until_ms: Option<i64>,
}

/// The reader a deferred Run may hold usage from: the Claude Code session
/// transcript, which selects a range by where each unit starts, so that a
/// request started before the cutoff stays in the Run when its result comes
/// later. The OTel log selects by completion and is not supported yet.
const READER: &str = "claude-code";

fn unsupported(id: &str, source: &str) -> CliError {
    CliError::Validation(format!(
        "Run `{id}` 含来源 `{source}` 的记录，该来源尚不支持推迟收尾；请在会话内用 art run end 结束 (deferred_unsupported_source)"
    ))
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
    fs::canonicalize(&path).unwrap_or(path)
}

fn error_text(err: &CliError) -> String {
    match err {
        CliError::Links(message) => (*message).to_owned(),
        CliError::Runtime(message) | CliError::Validation(message) => message.clone(),
        CliError::Detailed(err, _) => err.message().to_owned(),
    }
}

fn invalid_record(run_id: &str, reason: &str) -> CliError {
    CliError::Validation(format!(
        "Run `{run_id}` 的待收尾记录无法使用：`{reason}` (deferred_record_invalid)"
    ))
}

/// Where a written unit starts, as far as its record tells: its start, else
/// its end or the time it was recorded, which come no earlier.
fn unit_time(record: &Value) -> Option<i64> {
    ["started_at_ms", "ended_at_ms", "recorded_at_ms"]
        .iter()
        .find_map(|field| record.get(*field).and_then(Value::as_i64))
}

/// The file as it is now, if its first `source_len` bytes are still those
/// the Run was deferred with: the source may only have grown since.
fn read_bound(file: &Path, import: &DeferredImport) -> Result<String, String> {
    let bytes = fs::read(file).map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
    let len = usize::try_from(import.source_len).unwrap_or(usize::MAX);
    if bytes.len() < len || bytes_digest(&bytes[..len]) != import.source_sha256 {
        return Err(format!(
            "`{}` 已不是推迟时的来源：其前 `{}` 字节与记录不符，可能已被替换或截短 (deferred_source_changed)",
            file.display(),
            import.source_len
        ));
    }
    String::from_utf8(bytes).map_err(|_| format!("{} 不是 UTF-8 文本", file.display()))
}

/// Defer the end of this worktree's active Run: under the pointer lock, the
/// Run's file lock and the lock of its deferred record, move what its
/// imports left pending (`pending_state`) into the deferred record, each
/// range closed at the cutoff and bound to its file as it is, and release
/// the pointer.
///
/// A record left by an interrupted deferral of the same Run is completed,
/// never replaced: its cutoff stays.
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
    // No import or end of the Run commits while its records move.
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
    let _deferred = deferred::lock(&common, &id).map_err(CliError::Runtime)?;
    let existing = deferred::load(&common, &id).map_err(|err| invalid_record(&id, &err))?;
    let mut linked = false;
    let mut latest: Option<i64> = None;
    let mut unplaced = false;
    for line in txn
        .contents()
        .lines()
        .filter(|line| !line.trim().is_empty())
    {
        let record: Value = serde_json::from_str(line)
            .map_err(|err| CliError::Validation(format!("解析 Run `{id}` 的记录失败: {err}")))?;
        if record["event_type"] == "task_linked" {
            linked = true;
        }
        match record.pointer("/provenance/source").and_then(Value::as_str) {
            None | Some("art_cli") => {}
            Some(CLAUDE_TRANSCRIPT) => match unit_time(&record) {
                Some(at) => latest = latest.max(Some(at)),
                None => unplaced = true,
            },
            Some(source) => return Err(unsupported(&id, source)),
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
    if recorded.is_empty() && existing.is_none() {
        return Err(CliError::Validation(format!(
            "本工作树没有导入 Run `{id}` 的记录，无法推迟收尾；请先导入，或用 art run end 结束 (deferred_without_imports)"
        )));
    }
    let (deferred_at_ms, until, mut imports) = match existing {
        Some(record) => {
            if plan.until_ms.is_some_and(|until| until != record.until_ms)
                || plan.status != record.status
                || plan.gap_reason != record.gap_reason
                || plan.known_wait_ms != record.known_wait_ms
            {
                return Err(CliError::Validation(format!(
                    "Run `{id}` 已有待收尾记录，本次参数与之不符；按原参数重试以完成推迟，或用 art run finalize --run {id} 收尾 (deferred_record_conflict)"
                )));
            }
            (record.deferred_at_ms, record.until_ms, record.imports)
        }
        None => {
            let now = now_ms();
            (now, plan.until_ms.unwrap_or(now), Vec::new())
        }
    };
    // A shorter range cannot take back what the Run already holds: the
    // cutoff may not precede a unit already written.
    if latest.is_some_and(|at| at > until) || (unplaced && plan.until_ms.is_some()) {
        return Err(CliError::Validation(format!(
            "--until-ms `{until}` 早于 Run 已写入的用量，截点不能把已写入的记录移出 Run (deferred_until_before_written)"
        )));
    }
    for import in recorded {
        if import.selection.adapter != READER {
            return Err(unsupported(&id, &import.selection.adapter));
        }
        let Some(producer_id) = import.producer_id else {
            return Err(CliError::Validation(format!(
                "Run `{id}` 的导入记录 `{}` 没有记下 producer，请用当前版本重新导入后再推迟 (deferred_import_unbound)",
                import.selection.file
            )));
        };
        let mut selection = import.selection;
        if let Some(since) = selection.since_ms
            && since > until
        {
            return Err(CliError::Validation(format!(
                "--until-ms `{until}` 早于导入区间的起点 `{since}` (deferred_until_before_since)"
            )));
        }
        // The range ends where the Run's work ends, so `finalize` never
        // infers it again and a resumed session stays outside the Run.
        selection.until_ms = Some(selection.until_ms.map_or(until, |u| u.min(until)));
        if imports.iter().any(|known| known.selection == selection) {
            continue;
        }
        let bytes = fs::read(&selection.file)
            .map_err(|err| CliError::Runtime(format!("读取 {} 失败: {err}", selection.file)))?;
        imports.push(DeferredImport {
            selection,
            producer_id,
            source_len: bytes.len() as u64,
            source_sha256: bytes_digest(&bytes),
        });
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
        until_ms: until,
        imports,
    };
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
/// file and range again with `--finalize`, each from the file it was bound
/// to and only from a read the file has not moved past, then end the Run.
///
/// It ends as complete only when every import is clean: nothing pending and
/// nothing published only because of `--finalize`, without a terminal
/// record. An import that is not clean writes nothing and the Run stays
/// open, unless `--allow-partial` ends it as partial. A file that changed
/// while it was read always leaves the Run open: its session is still
/// writing.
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
        .map_err(|err| invalid_record(run_id, &err))?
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
    if let Some(import) = record
        .imports
        .iter()
        .find(|import| import.selection.adapter != READER)
    {
        return Err(invalid_record(run_id, &import.selection.adapter));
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
    let mut moving = 0_usize;
    for import in &record.imports {
        let selection = &import.selection;
        let file = PathBuf::from(&selection.file);
        let mut row = json!({
            "adapter": selection.adapter,
            "file": selection.file,
            "since_ms": selection.since_ms,
            "until_ms": selection.until_ms,
        });
        // The import parses exactly the bytes checked against the source.
        let imported = read_bound(&file, import)
            .map_err(CliError::Validation)
            .and_then(|text| {
                let log = SourceLog {
                    adapter: CliAdapterKind::ClaudeCode,
                    file: &file,
                    execution_id: None,
                    counter_start: "0",
                    source_anchor: selection.source_anchor.as_deref(),
                    selection: Selection {
                        since_ms: selection.since_ms,
                        until_ms: selection.until_ms,
                        finalize: true,
                        stable_only: true,
                        clean_only: !allow_partial,
                        ..Selection::default()
                    },
                };
                let target = (
                    Some(run_id.to_owned()),
                    Some(record.year_month.clone()),
                    Some(import.producer_id.clone()),
                );
                ingest_log_inner(log, target, None, Some(&text), cwd, cfg, &quiet)
            });
        match imported {
            Ok(summary) => {
                let (requests, tools) = summary.pending.unwrap_or((0, 0));
                if summary.moved {
                    moving += 1;
                } else if summary.held || requests + tools + summary.forced > 0 {
                    open += 1;
                }
                row["events_written"] = json!(summary.written);
                row["events_skipped_duplicate"] = json!(summary.skipped);
                row["pending_requests"] = json!(requests);
                row["pending_tools"] = json!(tools);
                row["unterminated"] = json!(summary.forced);
                row["held"] = json!(summary.held);
                row["changed"] = json!(summary.moved);
                if !cli.json && !cli.quiet {
                    let key = if summary.moved {
                        "finalize-import-changed"
                    } else if summary.held {
                        "finalize-import-held"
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
                            tools = tools,
                            unterminated = summary.forced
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
    // One error object carries what each import found, so `--json` keeps a
    // single error line.
    if moving > 0 {
        return Err(CliError::Detailed(
            WriteError::Validation(format!(
                "Run `{run_id}` 有 `{moving}` 个文件在读取期间仍有变化，这些区间未写入，Run 保持未结束；请在会话停止写入后重试 (finalize_unstable)"
            )),
            json!({"run_id": run_id, "imports": rows}),
        ));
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
        return Err(CliError::Detailed(
            WriteError::Validation(format!(
                "Run `{run_id}` 有 `{open}` 个文件或区间补导后仍有未完成项、没有终态的记录或读取失败，这些区间未写入，Run 保持未结束；请在会话停止写入后重试，或加 --allow-partial 以 partial 结束 (finalize_incomplete)"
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
        true,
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
