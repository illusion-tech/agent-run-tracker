//! Deferred ends (`agent_run_tracker::deferred`): `art run defer` records
//! what a Run needs to be closed after its session stops, `art run finalize`
//! imports every recorded range again with `--finalize` and ends the Run in
//! the same transaction, and `art run deferred` lists the records of the
//! repository.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use agent_run_tracker::adapters::claude_code;
use agent_run_tracker::adapters::claude_transcript::{Cutoff, Held, TranscriptFilter};
use agent_run_tracker::config::current_git_dir;
use agent_run_tracker::deferred::{self, Deferred, DeferredImport, Entry};
use agent_run_tracker::git_dir::common_git_dir;
use agent_run_tracker::identity::CLAUDE_TRANSCRIPT;
use agent_run_tracker::pending_state::{self, ImportPending, Selection};
use agent_run_tracker::run_id::validate_run_id;
use agent_run_tracker::schema::{Completeness, EventEnvelope, RunStatus};
use agent_run_tracker::write::{DataRepo, RunOpen, RunRef, WriteError, run_has_ended};
use serde_json::{Value, json};

use super::{
    ActiveWrite, CliError, GlobalOpts, active_data_root, bytes_digest, format_ms, lock_active_run,
    now_ms, run_end,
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
pub(super) const READER: &str = crate::CliAdapterKind::ClaudeCode.name();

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

fn invalid_record(run_id: &str, reason: &str) -> CliError {
    CliError::Validation(format!(
        "Run `{run_id}` 的待收尾记录无法使用：`{reason}` (deferred_record_invalid)"
    ))
}

fn source_changed(file: &str, len: u64) -> String {
    format!(
        "`{file}` 已不是导入时的来源：其前 `{len}` 字节与记录不符，可能已被替换或截短 (deferred_source_changed)"
    )
}

/// Whether `bytes` begin with the `len` bytes whose SHA-256 is `sha256`.
fn begins_with(bytes: &[u8], len: u64, sha256: &str) -> bool {
    usize::try_from(len)
        .ok()
        .and_then(|len| bytes.get(..len))
        .is_some_and(|prefix| bytes_digest(prefix) == sha256)
}

/// What a Run holds from the transcript, placed where the transcript selects
/// it: a request at its start, a tool at the start of its request. A request
/// starts at its `started_at_ms`, its `api-request` record; without one, at
/// the earliest first record of its message that the ranges read show
/// (`Parsed::starts`), whatever order they were imported in. Where neither is
/// known, its end or the time it was recorded stands in, which come no
/// earlier.
struct Placed {
    /// The latest start of a written unit.
    latest: Option<i64>,
    /// Whether some unit cannot be placed at all.
    unplaced: bool,
}

/// Place the transcript units of a Run file, with `starts` from the ranges
/// read; any other source but `art_cli` is refused as unsupported.
fn place(
    id: &str,
    contents: &str,
    starts: &HashMap<String, i64>,
) -> Result<(Placed, bool), CliError> {
    let mut records = Vec::new();
    let mut linked = false;
    for line in contents.lines().filter(|line| !line.trim().is_empty()) {
        let record: Value = serde_json::from_str(line)
            .map_err(|err| CliError::Validation(format!("解析 Run `{id}` 的记录失败: {err}")))?;
        if record["event_type"] == "task_linked" {
            linked = true;
        }
        match record.pointer("/provenance/source").and_then(Value::as_str) {
            None | Some("art_cli") => {}
            // A coverage proof is no unit: it states no usage and no time
            // of the transcript.
            Some(CLAUDE_TRANSCRIPT) if record["event_type"] == "transcript_coverage" => {}
            Some(CLAUDE_TRANSCRIPT) => records.push(record),
            Some(source) => return Err(unsupported(id, source)),
        }
    }
    let field = |record: &Value, name: &str| record.get(name).and_then(Value::as_i64);
    let own_time = |record: &Value| {
        let read = || {
            record["request_id"]
                .as_str()
                .filter(|_| record["event_type"] == "request_completed")
                .and_then(|request| starts.get(request).copied())
        };
        field(record, "started_at_ms")
            .or_else(read)
            .or_else(|| field(record, "ended_at_ms"))
            .or_else(|| field(record, "recorded_at_ms"))
    };
    let requests: HashMap<&str, Option<i64>> = records
        .iter()
        .filter(|record| record["event_type"] == "request_completed")
        .filter_map(|record| Some((record["request_id"].as_str()?, own_time(record))))
        .collect();
    let mut placed = Placed {
        latest: None,
        unplaced: false,
    };
    for record in &records {
        let at = match (record["event_type"].as_str(), record["request_id"].as_str()) {
            (Some("tool_call_completed"), Some(request)) => requests
                .get(request)
                .copied()
                .unwrap_or_else(|| own_time(record)),
            _ => own_time(record),
        };
        match at {
            Some(at) => placed.latest = placed.latest.max(Some(at)),
            None => placed.unplaced = true,
        }
    }
    Ok((placed, linked))
}

/// Keep the earliest start seen for each request: a message starts no later
/// than any record of it, in whichever file the record is.
fn earliest(starts: &mut HashMap<String, i64>, more: HashMap<String, i64>) {
    for (request, at) in more {
        starts
            .entry(request)
            .and_modify(|known| *known = (*known).min(at))
            .or_insert(at);
    }
}

/// Where the transcript selects the requests of the given ranges, read as
/// they are now, the earliest of them for a request that several show. A
/// range that cannot be read or parsed adds nothing: its requests are placed
/// by what the Run file holds.
fn starts_of<'a>(
    run_id: &str,
    ranges: impl IntoIterator<Item = (&'a Selection, &'a str)>,
) -> HashMap<String, i64> {
    let mut starts = HashMap::new();
    for (selection, producer_id) in ranges {
        let Ok(bytes) = fs::read(&selection.file) else {
            continue;
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            continue;
        };
        let filter = TranscriptFilter {
            since_ms: selection.since_ms,
            until_ms: selection.until_ms,
            finalize: true,
            cutoff: None,
        };
        if let Ok(parsed) = claude_code::parse_claude_code_range(
            run_id,
            producer_id,
            selection.source_anchor.as_deref(),
            &filter,
            text,
        ) {
            earliest(&mut starts, parsed.starts);
        }
    }
    starts
}

/// Check that a pending record's file still begins with the content its
/// import read, which names its session, and bind its range, closed at
/// `until`, to the file as it is.
fn bind(id: &str, import: ImportPending, until: i64) -> Result<DeferredImport, CliError> {
    if import.selection.adapter != READER {
        return Err(unsupported(id, &import.selection.adapter));
    }
    let (Some(producer_id), Some(read_len)) = (import.producer_id, import.snapshot_len) else {
        return Err(CliError::Validation(format!(
            "Run `{id}` 的导入记录 `{}` 没有记下 producer 与读取内容，请用当前版本重新导入后再推迟 (deferred_import_unbound)",
            import.selection.file
        )));
    };
    let mut selection = import.selection;
    let imported_until_ms = selection.until_ms;
    // The range ends where the Run's work ends, so `finalize` never infers
    // it again and a resumed session stays outside the Run.
    let bound = selection.until_ms.map_or(until, |u| u.min(until));
    if let Some(since) = selection.since_ms
        && since > bound
    {
        return Err(CliError::Validation(format!(
            "--until-ms `{bound}` 早于导入区间的起点 `{since}` (deferred_until_before_since)"
        )));
    }
    let bytes = fs::read(&selection.file)
        .map_err(|err| CliError::Runtime(format!("读取 {} 失败: {err}", selection.file)))?;
    // The file may have grown since the import, never changed.
    if !begins_with(&bytes, read_len, &import.snapshot) {
        return Err(CliError::Validation(source_changed(
            &selection.file,
            read_len,
        )));
    }
    // Growth proves the same session only from content that names it: an
    // empty read, or file history alone, is a prefix of any transcript.
    let read = usize::try_from(read_len).map_or(&bytes[..], |len| &bytes[..len]);
    if !claude_code::names_a_session(&String::from_utf8_lossy(read)) {
        return Err(CliError::Validation(format!(
            "Run `{id}` 的导入记录 `{}` 读取时还没有会话身份，无法确认后来的内容属于同一会话；请在会话写入记录后重新导入，再推迟 (deferred_source_unidentified)",
            selection.file
        )));
    }
    selection.until_ms = Some(bound);
    Ok(DeferredImport {
        selection,
        producer_id,
        source_len: bytes.len() as u64,
        source_sha256: bytes_digest(&bytes),
        imported_until_ms: vec![imported_until_ms],
    })
}

/// Defer the end of this worktree's active Run: under the pointer lock, the
/// Run's file lock and the lock of its deferred record, move what its
/// imports left pending (`pending_state`) into the deferred record, each
/// range closed at the cutoff and bound to its file, which must still begin
/// with what the import read, and release the pointer.
///
/// A record left by an interrupted deferral of the same Run is completed,
/// never replaced: its cutoff stays.
pub(super) fn defer(
    cwd: &Path,
    cli: &GlobalOpts,
    expected: Option<&str>,
    mut plan: Plan,
) -> Result<(), CliError> {
    // An empty list declares no gap, so `finalize` can still end complete.
    plan.gap_reason = declared(plan.gap_reason.as_deref()).map(str::to_owned);
    if pending_state::names_uncollected_tail(plan.gap_reason.as_deref()) {
        return Err(CliError::Validation(
            "推迟收尾不声明 uncollected_tail：run finalize 会补导会话末段 (deferred_uncollected_tail)"
                .to_owned(),
        ));
    }
    let (tree, active) = lock_active_run(cwd, cli, expected)?;
    let id = active.run_id.clone();
    validate_run_id(&id).map_err(CliError::invalid_run_id)?;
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
    if run_end::check_active_record(&txn, &active)?.is_some() {
        if expected.is_some() {
            return Err(super::active_error("active_run_ended"));
        }
        return Err(CliError::Validation(format!(
            "Run `{id}` 已结束，不能推迟收尾；核对后用 art run clear-ended 清理指针 (deferred_run_ended)"
        )));
    }
    let _deferred = deferred::lock(&common, &id).map_err(CliError::Runtime)?;
    let existing = deferred::load(&common, &id).map_err(|err| invalid_record(&id, &err))?;
    let _records = pending_state::lock(&git_dir, &id).map_err(CliError::Runtime)?;
    if crate::checkpoint::check(&root, &active.repo, &id, &[], cli)?.is_some() {
        return Err(crate::checkpoint::unsupported(cli));
    }
    let recorded = pending_state::load(&git_dir, &id).map_err(CliError::Runtime)?;
    let starts = starts_of(
        &id,
        recorded
            .iter()
            .map(|import| {
                (
                    &import.selection,
                    import.producer_id.as_deref().unwrap_or_default(),
                )
            })
            .chain(existing.iter().flat_map(|record| {
                record
                    .imports
                    .iter()
                    .map(|import| (&import.selection, import.producer_id.as_str()))
            })),
    );
    let (placed, linked) = place(&id, txn.contents(), &starts)?;
    if !linked {
        return Err(CliError::Validation(
            "Run 没有关联任何工作项；先用 `art run link-task` 关联 (run_without_work_item)"
                .to_owned(),
        ));
    }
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
    if placed.latest.is_some_and(|at| at > until) || (placed.unplaced && plan.until_ms.is_some()) {
        return Err(CliError::Validation(format!(
            "--until-ms `{until}` 早于 Run 已写入的用量，截点不能把已写入的记录移出 Run (deferred_until_before_written)"
        )));
    }
    // Imports of one file with other upper bounds can close to the same
    // range: it is read once, and replaces each of them.
    for import in recorded {
        let bound = bind(&id, import, until)?;
        match imports
            .iter_mut()
            .find(|known| known.selection == bound.selection)
        {
            Some(known) => {
                known.imported_until_ms.extend(bound.imported_until_ms);
                known.imported_until_ms.sort_unstable();
                known.imported_until_ms.dedup();
            }
            None => imports.push(bound),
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
        until_ms: until,
        imports,
    };
    let path = deferred::save(&common, &record).map_err(CliError::Runtime)?;
    tree.clear(&active).map_err(|err| CliError::Runtime(err)
        .partial("pointer_cleanup_failed", json!({"defer":"completed","clear_pointer":"failed","pending_cleanup":"not_started"}))
        .details(json!({"run_id":id})))?;
    if let Err(err) = pending_state::remove(&git_dir, &id) {
        cli.warning(
            "pending_cleanup_failed",
            msg!(cli.lang, "notice", notice = err),
        );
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

/// One recorded range as `finalize` read it.
struct Read {
    bytes: Vec<u8>,
    /// The usage records the range publishes, then the coverage proofs of
    /// what it read, as an import writes them.
    events: Vec<EventEnvelope>,
    starts: HashMap<String, i64>,
    row: Value,
    missing_requests: bool,
    missing_tools: bool,
}

/// Read and parse one recorded range from its bound file, writing nothing.
/// The file is read where it is, as an import reads it, so that a main
/// transcript's proof can state its session's compaction calls, as long as
/// the log still holds each call the Run's proofs saw in it (`held`). The
/// range writes one set of proofs for each range it replaces.
fn read_range(run_id: &str, import: &DeferredImport, held: &Held) -> Result<Read, String> {
    let selection = &import.selection;
    let bytes =
        fs::read(&selection.file).map_err(|err| format!("读取 {} 失败: {err}", selection.file))?;
    // The source may have grown since the deferral, never changed.
    if !begins_with(&bytes, import.source_len, &import.source_sha256) {
        return Err(source_changed(&selection.file, import.source_len));
    }
    let text =
        std::str::from_utf8(&bytes).map_err(|_| format!("{} 不是 UTF-8 文本", selection.file))?;
    let transcript = claude_code::native_transcript(Path::new(&selection.file));
    let parse = |replaces_until_ms: Option<i64>| {
        claude_code::parse_claude_code_into(
            run_id,
            &import.producer_id,
            selection.source_anchor.as_deref(),
            &TranscriptFilter {
                since_ms: selection.since_ms,
                until_ms: selection.until_ms,
                finalize: true,
                cutoff: Some(Cutoff { replaces_until_ms }),
            },
            text,
            transcript.as_deref(),
            held,
        )
    };
    // A record of an earlier release names no bound: one open range.
    let replaced: &[Option<i64>] = if import.imported_until_ms.is_empty() {
        &[None]
    } else {
        &import.imported_until_ms
    };
    let parsed = parse(replaced[0])?;
    let mut coverage = parsed.coverage;
    for bound in &replaced[1..] {
        coverage.extend(parse(*bound)?.coverage);
    }
    let pending = parsed.pending;
    let missing_requests = pending.pending_requests > 0 || pending.forced > pending.forced_tools;
    let missing_tools = pending.pending_tools > 0 || pending.forced_tools > 0;
    let row = json!({
        "events": parsed.events.len(),
        "pending_requests": pending.pending_requests,
        "pending_tools": pending.pending_tools,
        "unterminated": pending.forced,
    });
    let mut events = parsed.events;
    events.extend(coverage);
    Ok(Read {
        events,
        starts: parsed.starts,
        bytes,
        row,
        missing_requests,
        missing_tools,
    })
}

/// The files of `reads` that no longer hold the bytes that were read.
fn changed_since_read<'a>(reads: &[(&'a DeferredImport, Read)]) -> Vec<&'a str> {
    reads
        .iter()
        .filter(|(import, read)| {
            fs::read(&import.selection.file).map_or(true, |now| now != read.bytes)
        })
        .map(|(import, _)| import.selection.file.as_str())
        .collect()
}

/// Close a deferred Run: under its record's lock and the Run's file lock,
/// read and parse every recorded range from the file it is bound to, then
/// write all of them and the end in one transaction of the Run.
///
/// It ends as complete only when every range is clean: nothing pending and
/// nothing published only because of `--finalize`, without a terminal
/// record. Otherwise it writes nothing and the Run stays open, unless
/// `--allow-partial` ends it as partial. Before the commit it checks that
/// the Run holds nothing after the cutoff and that no file changed since it
/// was read; otherwise it writes nothing.
pub(super) fn finalize(
    cwd: &Path,
    cli: &GlobalOpts,
    run_id: &str,
    allow_partial: bool,
) -> Result<(), CliError> {
    validate_run_id(run_id).map_err(CliError::invalid_run_id)?;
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
    let mut txn = data.begin(
        RunRef {
            repo: &record.repo,
            month: &record.year_month,
            run_id,
        },
        RunOpen::Existing,
    )?;
    if run_has_ended(txn.contents()) {
        drop(txn);
        // What an earlier attempt here left pending checks no end any more.
        let cleanup = |err: String, pending: &str, deferred: &str| {
            CliError::Runtime(err)
                .partial(
                    "deferred_cleanup_failed",
                    json!({"run_end":"already_done","pending_cleanup":pending,"deferred_cleanup":deferred}),
                )
                .details(json!({"run_id":run_id,"already_ended":true,"events_written":0}))
        };
        let _records = pending_state::lock(&git_dir, run_id)
            .map_err(|err| cleanup(err, "not_started", "not_started"))?;
        pending_state::remove(&git_dir, run_id)
            .map_err(|err| cleanup(err, "failed", "not_started"))?;
        deferred::remove(&common, run_id).map_err(|err| cleanup(err, "completed", "failed"))?;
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
    let held = Held::read(txn.contents());
    let mut rows = Vec::new();
    let mut reads = Vec::new();
    let mut open = 0_usize;
    for import in &record.imports {
        let selection = &import.selection;
        let mut row = json!({
            "adapter": selection.adapter,
            "file": selection.file,
            "since_ms": selection.since_ms,
            "until_ms": selection.until_ms,
        });
        match read_range(run_id, import, &held) {
            Ok(read) => {
                if read.missing_requests || read.missing_tools {
                    open += 1;
                }
                if let (Some(row), Some(found)) = (row.as_object_mut(), read.row.as_object()) {
                    row.extend(found.clone());
                }
                reads.push((import, read));
            }
            Err(err) => {
                open += 1;
                if !cli.json {
                    eprintln!(
                        "{}",
                        msg!(
                            cli.lang,
                            "finalize-import-failed",
                            adapter = selection.adapter,
                            file = selection.file,
                            error = cli.lang.diagnostic(&err)
                        )
                    );
                }
                row["error"] = json!(err);
            }
        }
        rows.push(row);
    }
    // One error object carries what each range held, so `--json` keeps a
    // single error line.
    let refuse = |message: String, rows: &[Value]| {
        CliError::Detailed(
            WriteError::Validation(message),
            json!({"run_id": run_id, "imports": rows}),
        )
    };
    let declared_reason = declared(record.gap_reason.as_deref());
    let (completeness, gap_reason) = if open == 0 {
        match declared_reason {
            Some(reason) => (Completeness::Partial, Some(reason.to_owned())),
            None => (Completeness::Complete, None),
        }
    } else if allow_partial {
        let unread = reads.len() != record.imports.len();
        let mut reasons = declared_reason.into_iter().collect::<Vec<_>>();
        for (present, code) in [
            (
                unread || reads.iter().any(|(_, read)| read.missing_requests),
                pending_state::MISSING_RESPONSE_RECORDS,
            ),
            (
                reads.iter().any(|(_, read)| read.missing_tools),
                "missing_tool_result",
            ),
        ] {
            if present && !pending_state::names(declared_reason, code) {
                reasons.push(code);
            }
        }
        (Completeness::Partial, Some(reasons.join(",")))
    } else {
        return Err(refuse(
            format!(
                "Run `{run_id}` 有 `{open}` 个文件或区间补导后仍有未完成项、没有终态的记录或读取失败，未写入任何记录，Run 保持未结束；请在会话停止写入后重试，或加 --allow-partial 以 partial 结束 (finalize_incomplete)"
            ),
            &rows,
        ));
    };
    // Whatever wrote to the Run since the deferral must lie inside it.
    let mut starts = HashMap::new();
    for (_, read) in &reads {
        earliest(&mut starts, read.starts.clone());
    }
    let (placed, _) = place(run_id, txn.contents(), &starts)?;
    if placed.latest.is_some_and(|at| at > record.until_ms) {
        return Err(refuse(
            format!(
                "Run `{run_id}` 含截点 `{}` 之后开始的用量，未写入任何记录，Run 保持未结束 (deferred_run_outside_cutoff)",
                record.until_ms
            ),
            &rows,
        ));
    }
    // Counts reach the output only once they are committed.
    let mut counts = Vec::with_capacity(reads.len());
    for (_, read) in &reads {
        let staged = txn.stage(&read.events)?;
        counts.push((staged.written, staged.skipped_duplicates));
    }
    let outcome = run_end::Outcome {
        checkpoint_source: Vec::new(),
        status: record.status,
        completeness,
        gap_reason: gap_reason.clone(),
        known_wait_ms: record.known_wait_ms,
    };
    run_end::stage_end(&mut txn, cli, run_id, outcome)?;
    // A file that changed since it was read, or can no longer be read, says
    // its session is still writing: nothing is written then.
    let moving = changed_since_read(&reads);
    if !moving.is_empty() {
        let n = moving.len();
        return Err(refuse(
            format!(
                "Run `{run_id}` 有 `{n}` 个文件在读取后有变化或已无法读取，未写入任何记录，Run 保持未结束；请在会话停止写入后重试 (finalize_unstable)"
            ),
            &rows,
        ));
    }
    let committed = txn.commit()?;
    deferred::remove(&common, run_id).map_err(|err| {
        CliError::Runtime(err)
            .partial(
                "deferred_cleanup_failed",
                json!({"run_end":"completed","deferred_cleanup":"failed"}),
            )
            .details(json!({"run_id":run_id,"already_ended":false,"events_written":committed.report().written}))
    })?;
    let (mut written, mut skipped) = (0, 0);
    for (row, (w, s)) in rows
        .iter_mut()
        .filter(|row| row.get("error").is_none())
        .zip(counts)
    {
        written += w;
        skipped += s;
        row["events_written"] = json!(w);
        row["events_skipped_duplicate"] = json!(s);
    }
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
                "events_written": written,
                "events_skipped_duplicate": skipped,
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
                completeness = completeness,
                written = written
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

#[cfg(test)]
mod tests {
    use super::*;

    fn import(file: &Path) -> DeferredImport {
        DeferredImport {
            selection: Selection {
                adapter: READER.into(),
                file: file.display().to_string(),
                source_anchor: None,
                since_ms: None,
                until_ms: Some(10),
            },
            producer_id: "prod_x".into(),
            source_len: 0,
            source_sha256: String::new(),
            imported_until_ms: Vec::new(),
        }
    }

    fn read(bytes: &[u8]) -> Read {
        Read {
            bytes: bytes.to_vec(),
            events: Vec::new(),
            starts: HashMap::new(),
            row: Value::Null,
            missing_requests: false,
            missing_tools: false,
        }
    }

    #[test]
    fn a_file_that_changed_or_went_away_since_it_was_read_is_named() {
        let dir = std::env::temp_dir().join(format!("art-run-defer-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (same, grown, gone) = (dir.join("same"), dir.join("grown"), dir.join("gone"));
        fs::write(&same, "a\n").unwrap();
        fs::write(&grown, "a\nb\n").unwrap();
        let (a, b, c) = (import(&same), import(&grown), import(&gone));
        let reads = [(&a, read(b"a\n")), (&b, read(b"a\n")), (&c, read(b"a\n"))];
        let named = changed_since_read(&reads);
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            named,
            [b.selection.file.as_str(), c.selection.file.as_str()]
        );
    }
}
