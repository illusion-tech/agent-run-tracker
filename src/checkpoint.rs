//! Private progress for reviewed imports. The Run transaction owns the data
//! repository lock across both journal writes. Only JSONL proves a measurement.
mod desktop;
mod journal;

pub(crate) const SCHEMA_VERSION: u32 = 1;

use crate::{
    CliError, GlobalOpts, RunTarget, UserConfig, WriteError, bytes_digest, content_digest,
    resolve_data_repo, resolve_repo_name,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub(super) struct Options {
    #[arg(long, num_args=2, value_names=["FIRST","LAST"])]
    checkpoint: Vec<u64>,
}

impl Options {
    pub fn bounds(&self, cli: &GlobalOpts) -> Result<Option<Bounds>, CliError> {
        match self.checkpoint.as_slice() {
            [] => Ok(None),
            &[first, last] if first <= last && last < u64::MAX => Ok(Some(Bounds { first, last })),
            _ => Err(error(cli, "checkpoint_scope_changed")),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Bounds {
    pub first: u64,
    pub last: u64,
}

impl Bounds {
    pub(crate) fn contains(self, other: Self) -> bool {
        self.first <= other.first && other.first <= other.last && other.last <= self.last
    }
    fn overlaps(self, other: Self) -> bool {
        self.first <= other.last && other.first <= self.last
    }
}

pub(crate) fn error(cli: &GlobalOpts, code: &'static str) -> CliError {
    let text = match code {
        "checkpoint_scope_changed" => "checkpoint-scope",
        "checkpoint_source_changed" => "checkpoint-source-changed",
        "checkpoint_run_changed" => "checkpoint-run-changed",
        "checkpoint_replay_required" => "checkpoint-replay",
        "checkpoint_unsupported" => "checkpoint-unsupported",
        "checkpoint_unavailable" => "checkpoint-unavailable",
        _ => "checkpoint-check",
    };
    CliError::Detailed(
        WriteError::Validation(cli.error_text(text, code)),
        json!({"code":code}),
    )
}

pub(crate) fn unsupported(cli: &GlobalOpts) -> CliError {
    error(cli, "checkpoint_unsupported")
}

// An open root cannot switch back to an import outside its checkpoint.
// Ended Runs retain the ordinary late-import path.
pub(crate) fn guard(target: &RunTarget, contents: &str, cli: &GlobalOpts) -> Result<(), CliError> {
    guard_hosted(target, contents, cli, None)
}

/// Only a separately bound child of the checkpoint's own T3 thread may
/// write between batches. It cannot advance its parent's launch coverage.
pub(super) fn guard_hosted(
    target: &RunTarget,
    contents: &str,
    cli: &GlobalOpts,
    child_root: Option<&str>,
) -> Result<(), CliError> {
    if crate::run_has_ended(contents) {
        return Ok(());
    }
    let book = journal::load_for_run(&target.root, &target.repo, &target.id, cli)?;
    let Some(entry) = book.entries.iter().find(|e| e.has(&target.id)) else {
        return Ok(());
    };
    if entry.scope.adapter != Adapter::T3
        || child_root.is_none_or(|root| content_digest(root) != entry.scope.source_id)
    {
        return Err(error(cli, "checkpoint_scope_changed"));
    }
    entry
        .verify_runs(&target.root, &target.repo)
        .map_err(|code| error(cli, code))
}

pub(crate) fn require_replay(
    target: &RunTarget,
    range: Bounds,
    cli: &GlobalOpts,
) -> Result<(), CliError> {
    let book = journal::load(&journal::path(&target.root, &target.repo), cli)?;
    if !book
        .entries
        .iter()
        .any(|e| e.can_replay(&target.id, &target.month, range))
    {
        return Err(unsupported(cli));
    }
    Ok(())
}

pub(super) fn read(path: &Path, cli: &GlobalOpts) -> Result<String, CliError> {
    fs::read_to_string(path).map_err(|_| error(cli, "checkpoint_source_unreadable"))
}

pub(super) fn direct<'a>(
    cli: &'a GlobalOpts,
    target: &RunTarget,
    held: &str,
    log: &crate::SourceLog<'_>,
    source: &crate::SourceOutput,
    raw: &str,
    selection: &mut String,
) -> Result<Batch<'a>, CliError> {
    let diag = source
        .codex
        .as_ref()
        .filter(|d| d.source == Some(crate::codex::DESKTOP_SOURCE))
        .ok_or_else(|| unsupported(cli))?;
    let anchor = diag
        .source_anchor
        .as_deref()
        .ok_or_else(|| unsupported(cli))?;
    let (Some(first), Some(last), Some(bounds)) = (
        log.selection.from_ordinal,
        log.selection.to_ordinal,
        log.selection.checkpoint,
    ) else {
        return Err(unsupported(cli));
    };
    let mut task_ids = BTreeSet::new();
    let mut desktop = false;
    for line in held.lines().filter(|line| !line.trim().is_empty()) {
        let event: crate::EventEnvelope =
            serde_json::from_str(line).map_err(|_| unsupported(cli))?;
        match event.payload {
            crate::EventPayload::RunStarted { harness_id, .. } => {
                desktop = harness_id == "openai/codex/desktop"
            }
            crate::EventPayload::TaskLinked { task_id } => {
                task_ids.insert(task_id);
            }
            _ => (),
        }
    }
    if !desktop || crate::run_has_ended(held) {
        return Err(unsupported(cli));
    }
    let mut sources = Sources::new();
    let primary = observe(&mut sources, log.file, raw, cli)?;
    let mut gaps = Vec::new();
    let range = Bounds { first, last };
    if let Some((reason, ordinal)) = desktop::review(raw, bounds, range, selection) {
        gaps.push(Gap {
            ordinal,
            reason: reason.into(),
            pending_tools: 0,
        });
    }
    let mut gap = |reason: &str| {
        gaps.push(Gap {
            ordinal: first,
            reason: reason.to_owned(),
            pending_tools: diag.pending_tools as u64,
        })
    };
    if diag.pending_tools > 0 {
        gap("pending_tool_result");
    }
    for reason in diag
        .gap_reasons
        .iter()
        .filter(|s| s.as_str() != "missing_request_latency")
    {
        gap(reason);
    }
    let scope = Scope {
        adapter: Adapter::CodexDesktop,
        source_id: content_digest(anchor),
        bounds,
        task_ids,
    };
    let segments = vec![Segment::new(target, range, BTreeSet::from([primary]), gaps)];
    Batch::review(
        cli,
        target,
        scope,
        Window { segments, sources },
        vec![log.file.to_owned()],
        selection,
    )
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Stamp {
    pub(super) len: usize,
    pub(super) digest: String,
}

impl Stamp {
    fn of(bytes: &[u8]) -> Self {
        Self {
            len: bytes.len(),
            digest: bytes_digest(bytes),
        }
    }

    fn matches_prefix(&self, bytes: &[u8]) -> bool {
        bytes
            .get(..self.len)
            .is_some_and(|prefix| bytes_digest(prefix) == self.digest)
    }
}

pub(crate) type Sources = BTreeMap<String, Stamp>;

fn key(path: &Path) -> Result<String, &'static str> {
    fs::canonicalize(path)
        .map(|p| bytes_digest(p.as_os_str().as_encoded_bytes()))
        .map_err(|_| "checkpoint_source_unreadable")
}

pub(crate) fn observe(
    sources: &mut Sources,
    path: &Path,
    raw: &str,
    cli: &GlobalOpts,
) -> Result<String, CliError> {
    let id = key(path).map_err(|code| error(cli, code))?;
    let stamp = Stamp::of(raw.as_bytes());
    if sources
        .insert(id.clone(), stamp.clone())
        .is_some_and(|prior| prior != stamp)
    {
        return Err(error(cli, "checkpoint_source_changed"));
    }
    Ok(id)
}

// No path from disk is ever opened. The caller must supply the files again.
// A newer batch may extend a verified prefix. An end needs the exact snapshot.
fn verify(paths: &[PathBuf], current: &Sources, previous: &Sources) -> Result<(), &'static str> {
    let mut seen = BTreeSet::new();
    for path in paths {
        let id = key(path)?;
        let stamp = current.get(&id).ok_or("checkpoint_scope_changed")?;
        if !seen.insert(id.clone()) {
            return Err("checkpoint_scope_changed");
        }
        let raw = fs::read(path).map_err(|_| "checkpoint_source_unreadable")?;
        if previous
            .get(&id)
            .is_some_and(|old| !old.matches_prefix(&raw))
        {
            return Err("checkpoint_source_changed");
        }
        if !stamp.matches_prefix(&raw) {
            return Err("checkpoint_source_changed");
        }
        if raw.len() > stamp.len {
            return Err("checkpoint_source_grew");
        }
    }
    if seen.len() != current.len() {
        return Err("checkpoint_sources_required");
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Adapter {
    CodexDesktop,
    T3,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Gap {
    pub ordinal: u64,
    pub reason: String,
    pub pending_tools: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Segment {
    pub run_id: String,
    pub year_month: String,
    pub range: Bounds,
    // The primary transcript fixes ownership. Diagnostic inputs are
    // explicitly selected for a batch and need not exist in earlier ones.
    pub sources: BTreeSet<String>,
    // A launch can gain a diagnostic log, but cannot switch to another
    // file once the binding has been confirmed.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub auxiliary_sources: BTreeMap<u64, String>,
    pub gaps: Vec<Gap>,
    // A missing header can later be resolved on a new Run. The original
    // interval stays visible without claiming ownership of that launch.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub reassigned: BTreeSet<u64>,
}

impl Segment {
    pub fn new(
        target: &RunTarget,
        range: Bounds,
        sources: BTreeSet<String>,
        gaps: Vec<Gap>,
    ) -> Self {
        Self {
            run_id: target.id.clone(),
            year_month: target.month.clone(),
            range,
            sources,
            auxiliary_sources: BTreeMap::new(),
            gaps,
            reassigned: BTreeSet::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scope {
    pub adapter: Adapter,
    pub source_id: String,
    pub task_ids: BTreeSet<String>,
    pub bounds: Bounds,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Window {
    pub segments: Vec<Segment>,
    pub sources: Sources,
}

pub(crate) struct Batch<'a> {
    cli: &'a GlobalOpts,
    path: PathBuf,
    root: PathBuf,
    repo: String,
    scope: Scope,
    window: Window,
    files: Vec<PathBuf>,
    recovery: Option<String>,
}

impl<'a> Batch<'a> {
    pub fn review(
        cli: &'a GlobalOpts,
        target: &RunTarget,
        scope: Scope,
        window: Window,
        files: Vec<PathBuf>,
        selection: &mut String,
    ) -> Result<Self, CliError> {
        if scope.task_ids.is_empty()
            || window.segments.is_empty()
            || window
                .segments
                .iter()
                .any(|s| !scope.bounds.contains(s.range))
        {
            return Err(error(cli, "checkpoint_scope_changed"));
        }
        let path = journal::path(&target.root, &target.repo);
        let mut book = journal::load(&path, cli)?;
        let prior = book.entry(&scope, &window, cli)?;
        prior
            .verify_runs(&target.root, &target.repo)
            .map_err(|code| error(cli, code))?;
        prior.verify_sources(&files, &window.sources, cli)?;
        let recovery = prior.recovery_key();
        if scope.adapter == Adapter::T3 {
            prior
                .recover_commits(&target.root, &target.repo, &window)
                .map_err(|code| error(cli, code))?;
        }
        // The underlying selections bind the inspected evidence, including
        // joins outside the batch. Include paths and owners here. Whole-file
        // stamps are for continuity between writes, since an unrelated tail
        // can grow between preview and confirmation in the caller's session.
        *selection = format!(
            "sel_{}",
            bytes_digest(
                &serde_json::to_vec(&(
                    "art-checkpoint-v1",
                    &selection,
                    &scope,
                    &window.segments,
                    &recovery,
                    bytes_digest(
                        crate::canonical_root(&target.root)?
                            .as_os_str()
                            .as_encoded_bytes()
                    ),
                ))
                .expect("checkpoint selection")
            )
        );
        Ok(Self {
            cli,
            path,
            root: target.root.clone(),
            repo: target.repo.clone(),
            scope,
            window,
            files,
            recovery,
        })
    }
}

pub(super) fn list(cfg: &UserConfig, cli: &GlobalOpts, run: Option<&str>) -> Result<(), CliError> {
    let root = resolve_data_repo(cli.data_repo.as_deref(), cfg)?;
    let repo = crate::repo_key(
        &crate::repos_dir(&root),
        &resolve_repo_name(cli.repo.as_deref(), cfg),
    )?;
    let book = if let Some(id) = run {
        crate::validate_run_id(id).map_err(CliError::Validation)?;
        journal::load_for_run(&root, &repo, id, cli)?
    } else {
        journal::load(&journal::path(&root, &repo), cli)?
    };
    let rows: Vec<Value> = book
        .entries
        .iter()
        .filter(|e| run.is_none_or(|id| e.has(id)))
        .map(|e| e.summary())
        .collect();
    if cli.json {
        println!(
            "{}",
            json!({"ok":true,"schema_version":SCHEMA_VERSION,"repo":repo,"checkpoints":rows})
        );
    } else if !cli.quiet {
        println!("{}", cli.lang.text("checkpoint-list"));
        for row in rows {
            println!("{row:#}");
        }
    }
    Ok(())
}

#[derive(PartialEq)]
pub(super) struct Check {
    pub summary: Value,
    pub blocker: Option<&'static str>,
    pub tasks: BTreeSet<String>,
}

pub(super) fn check(
    root: &Path,
    repo: &str,
    id: &str,
    files: &[PathBuf],
    cli: &GlobalOpts,
) -> Result<Option<Check>, CliError> {
    let book = journal::load_for_run(root, repo, id, cli)?;
    let Some(entry) = book.entries.iter().find(|e| e.has(id)) else {
        return if files.is_empty() {
            Ok(None)
        } else {
            Err(error(cli, "checkpoint_missing"))
        };
    };
    let blocker = entry
        .blocker()
        .or_else(|| entry.verify_runs(root, repo).err())
        .or_else(|| verify(files, &entry.sources, &Sources::new()).err());
    Ok(Some(Check {
        tasks: entry.scope.task_ids.clone(),
        summary: entry.summary(),
        blocker,
    }))
}
