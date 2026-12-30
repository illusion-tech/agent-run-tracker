//! Private receipts for unlinked work. A draft is a visibility decision,
//! never a second copy of the Run. The catalog always sees the original.
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{DataRepo, RunOpen, RunRef, WriteError, resolve_run_file, runtime};
use crate::attribution::Header;
use crate::config::{ActiveRun, ActiveRunLock, active_state, current_git_dir};
use crate::fs_atomic::{check_original, replace_verified};
use crate::git_dir::common_git_dir;
use crate::identity::{ArtCliEvent, RecordKey};
use crate::run_id::validate_run_id;
use crate::schema::{EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, ExecutionFact};
use crate::work_item::{Datasets, task_linked, work_item_violation};
use crate::{deferred, pending_state};

type Result<T> = std::result::Result<T, WriteError>;

fn invalid(code: &'static str) -> WriteError {
    WriteError::Validation(code.into())
}

fn io(err: std::io::Error) -> WriteError {
    runtime(err.to_string())
}

fn encode(value: &impl Serialize) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|_| invalid("invalid_draft"))
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

/// A private disposition does not declare a Run outcome.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Disposition {
    Shelved,
    Abandoned,
}

/// Resumption requires the first real work item, bound to the confirmation.
#[derive(Clone, Copy, Debug)]
pub enum Action<'a> {
    Release(Disposition),
    Resume(&'a str),
}

/// Non-sensitive details returned by preview, confirmation and listing.
#[derive(Clone, Debug, Serialize)]
pub struct Summary {
    pub run_id: String,
    pub year_month: String,
    pub disposition: Disposition,
    pub selection: String,
    pub records: usize,
    pub commits: usize,
    pub requests: usize,
    pub pending_imports: usize,
    pub pending_requests: usize,
    pub pending_tools: usize,
    pub resume_task: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    schema_version: u32,
    active: ActiveRun,
    worktree: String,
    repository: String,
    disposition: Disposition,
    length: usize,
    records_digest: String,
    pending_digest: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    evidence: Evidence,
    // Present only while restoring the pointer and appending the first link.
    resume_task: Option<String>,
    selection: String,
}

impl Receipt {
    fn selection(&self) -> Result<String> {
        let scope = ("art-draft-v1", &self.evidence, &self.resume_task);
        Ok(format!("sel_{}", digest(&encode(&scope)?)))
    }

    /// A killed resume can leave exactly one deterministic link after the
    /// reviewed prefix. No other append or replacement is admissible.
    fn original<'a>(&self, contents: &'a str) -> Result<&'a str> {
        let e = &self.evidence;
        let changed = || invalid("draft_record_changed");
        let original = contents.get(..e.length).ok_or_else(changed)?;
        if digest(original.as_bytes()) != e.records_digest {
            return Err(changed());
        }
        if contents.len() != original.len() {
            let task = self.resume_task.as_deref().ok_or_else(changed)?;
            let mut tail = Vec::new();
            if !original.ends_with('\n') {
                tail.push(b'\n');
            }
            tail.extend(encode(&task_linked(&e.active.run_id, task))?);
            tail.push(b'\n');
            if contents.as_bytes()[e.length..] != tail {
                return Err(changed());
            }
        }
        Ok(original)
    }
}

fn directory(root: &Path) -> Result<Option<PathBuf>> {
    let local = root.join(".art");
    let dir = local.join("drafts");
    for path in [&local, &dir] {
        match fs::symlink_metadata(path) {
            // Readers can still scan a checkout where a regular file
            // occupies the cache path. It cannot contain any receipts.
            Ok(m) if path == &local && m.is_file() => return Ok(None),
            Ok(m) if !m.is_dir() => return Err(invalid("invalid_draft_directory")),
            Err(err) if err.kind() != ErrorKind::NotFound => return Err(io(err)),
            _ => {}
        }
    }
    Ok(Some(dir))
}

fn receipt_path(root: &Path, id: &str) -> Result<PathBuf> {
    validate_run_id(id).map_err(WriteError::Validation)?;
    let dir = directory(root)?.ok_or_else(|| invalid("invalid_draft_directory"))?;
    Ok(dir.join(format!("{id}.json")))
}

fn present(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(true),
        Ok(_) => Err(invalid("invalid_draft")),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(false),
        Err(err) => Err(io(err)),
    }
}

/// Reject ordinary writes, including explicit writes and pending transfers.
///
/// # Errors
/// A private receipt exists or the destination cannot be verified.
pub fn ensure_writable(root: &Path, id: &str) -> Result<()> {
    if present(&receipt_path(root, id)?)? {
        return Err(invalid("run_is_draft"));
    }
    Ok(())
}

fn load(path: &Path) -> Result<(Receipt, Vec<u8>)> {
    let raw = fs::read(path).map_err(io)?;
    let receipt: Receipt = serde_json::from_slice(&raw).map_err(|_| invalid("invalid_draft"))?;
    let e = &receipt.evidence;
    if e.schema_version != 1
        || path.file_stem() != Some(e.active.run_id.as_ref())
        || validate_run_id(&e.active.run_id).is_err()
        || receipt.selection != receipt.selection()?
    {
        return Err(invalid("invalid_draft"));
    }
    Ok((receipt, raw))
}

fn receipts(root: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let Some(dir) = directory(root)? else {
        return Ok(paths);
    };
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(paths),
        Err(err) => return Err(io(err)),
    };
    for entry in entries {
        let path = entry.map_err(io)?.path();
        if path.extension().is_some_and(|ext| ext == "json") && present(&path)? {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

/// Walk receipts, not just files still on disk. A missing or truncated draft
/// must not free any of its claims, even on a cold catalog rebuild. Resolve
/// only inside the caller's data root, never a path supplied by a receipt.
pub(super) fn verify_claim_sources(
    root: &Path,
    mut reserve: impl FnMut(&EventEnvelope) -> std::result::Result<(), String>,
) -> Result<HashMap<String, (PathBuf, Header)>> {
    let mut hidden = HashMap::new();
    for path in receipts(root)? {
        let (receipt, _) = load(&path)?;
        let a = &receipt.evidence.active;
        let target = resolve_run_file(root, &a.repo, &a.year_month, &a.run_id)
            .map_err(WriteError::Validation)?;
        let contents = read_file(&target)?;
        let verified = verify_start(a, receipt.original(&contents)?, &mut reserve)?;
        hidden.insert(a.run_id.clone(), (target, verified.endpoint));
    }
    Ok(hidden)
}

/// Do not turn a broken receipt into permission to hide unrelated records.
/// No per-Run filesystem probes in the common case without any drafts.
pub(crate) fn exclude(
    root: &Path,
    files: &mut Vec<PathBuf>,
    reserve: impl FnMut(&EventEnvelope) -> std::result::Result<(), String>,
) -> Result<BTreeMap<String, Header>> {
    // Claims span the data root. Only endpoints of files in the requested
    // dataset may support its delegation graph.
    let hidden = verify_claim_sources(root, reserve)?;
    let mut endpoints = BTreeMap::new();
    if hidden.is_empty() {
        return Ok(endpoints);
    }
    let mut visible = Vec::with_capacity(files.len());
    for file in files.drain(..) {
        let id = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if let Some((target, endpoint)) = hidden.get(id) {
            if &file != target && !crate::catalog::same_file(&file, target) {
                return Err(invalid("draft_target_mismatch"));
            }
            endpoints.insert(id.to_owned(), endpoint.clone());
        } else {
            visible.push(file);
        }
    }
    *files = visible;
    Ok(endpoints)
}

#[derive(Default)]
struct VerifiedStart {
    endpoint: Header,
    records: usize,
    commits: usize,
    requests: usize,
}

/// Only an ordinary CLI start may be detached. Check the producer as well
/// as the fields visible in the pointer, including the optional root engine.
fn verify_start(
    active: &ActiveRun,
    text: &str,
    mut reserve: impl FnMut(&EventEnvelope) -> std::result::Result<(), String>,
) -> Result<VerifiedStart> {
    let mut verified = VerifiedStart::default();
    let mut root = None;
    let failed = || invalid("draft_identity_mismatch");
    for line in text.lines().filter(|s| !s.trim().is_empty()) {
        let event: EventEnvelope = serde_json::from_str(line).map_err(|_| failed())?;
        if event.run_id != active.run_id
            || event.schema_version != EVENT_SCHEMA_VERSION
            || crate::registration::fact(&event).is_some()
        {
            return Err(failed());
        }
        reserve(&event).map_err(WriteError::Validation)?;
        verified.endpoint.observe_endpoint(&event);
        match event.payload {
            EventPayload::RunStarted {
                role,
                harness_id,
                harness_version,
                started_at_ms,
                provenance,
                ..
            } if verified.records == 0
                && active.role == role
                && active.harness_id == harness_id
                && active.harness_version == harness_version
                && active.started_at_ms == started_at_ms
                && event.recorded_at_ms == Some(started_at_ms)
                && provenance.source == "art_cli"
                && provenance.producer_instance_id == active.run_id
                && event.ingest_event_id
                    == (RecordKey::ArtCli {
                        run: active.run_id.clone(),
                        event: ArtCliEvent::RunStarted,
                    })
                    .encode() => {}
            EventPayload::RunStarted { .. } => return Err(failed()),
            _ if verified.records == 0 => return Err(failed()),
            EventPayload::TaskLinked { .. } | EventPayload::RunEnded { .. } => {
                return Err(invalid("draft_not_unlinked"));
            }
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::RootRuntimeDeclared(runtime),
            } => {
                if root.replace(runtime).is_some() {
                    return Err(failed());
                }
            }
            EventPayload::CommitLinked { .. } => verified.commits += 1,
            EventPayload::RequestCompleted { .. } => verified.requests += 1,
            _ => {}
        }
        verified.records += 1;
    }
    if verified.records == 0 || root != active.declared_root_runtime {
        return Err(failed());
    }
    Ok(verified)
}

fn owner(cwd: &Path) -> Result<(PathBuf, String)> {
    let git = fs::canonicalize(current_git_dir(cwd).map_err(runtime)?).map_err(io)?;
    let identity = digest(&encode(&git)?);
    Ok((git, identity))
}

fn summary(receipt: &Receipt, text: &str, git: &Path) -> Result<Summary> {
    let evidence = &receipt.evidence;
    let active = &evidence.active;
    let verified = verify_start(active, receipt.original(text)?, |_| Ok(()))?;
    let imports = pending_state::load(git, &active.run_id).map_err(runtime)?;
    if digest(&encode(&imports)?) != evidence.pending_digest {
        return Err(invalid("draft_pending_changed"));
    }
    Ok(Summary {
        run_id: active.run_id.clone(),
        year_month: active.year_month.clone(),
        disposition: evidence.disposition,
        selection: receipt.selection.clone(),
        records: verified.records,
        commits: verified.commits,
        requests: verified.requests,
        pending_imports: imports.len(),
        pending_requests: imports.iter().map(|p| p.pending_requests).sum(),
        pending_tools: imports.iter().map(|p| p.pending_tools).sum(),
        resume_task: receipt.resume_task.clone(),
    })
}

fn read_run(a: &ActiveRun) -> Result<String> {
    let path = resolve_run_file(&a.data_repo, &a.repo, &a.year_month, &a.run_id)
        .map_err(WriteError::Validation)?;
    read_file(&path)
}

fn read_file(path: &Path) -> Result<String> {
    if !present(path)? {
        return Err(invalid("draft_record_changed"));
    }
    fs::read_to_string(path).map_err(io)
}

/// List and verify this worktree's drafts without loading any upstream logs.
///
/// # Errors
/// The worktree, receipt, Run or pending record cannot be verified.
pub fn list(cwd: &Path, root: &Path, repo: &str) -> Result<Vec<Summary>> {
    let (git, worktree) = owner(cwd)?;
    let datasets = Datasets::load(root).map_err(WriteError::Validation)?;
    let repository = datasets.as_ref().and_then(|d| d.work_items(repo));
    let mut rows = Vec::new();
    for path in receipts(root)? {
        let (receipt, _) = load(&path)?;
        let e = &receipt.evidence;
        if e.active.repo == repo && e.worktree == worktree {
            if e.active.data_repo != root || repository != Some(e.repository.as_str()) {
                return Err(invalid("draft_target_mismatch"));
            }
            rows.push(summary(&receipt, &read_run(&e.active)?, &git)?);
        }
    }
    Ok(rows)
}

/// Bind the disposition to the full original record, pending evidence and
/// declared repository. A retry can only finish the same reviewed action.
fn review(
    active: &ActiveRun,
    git: &Path,
    worktree: String,
    contents: &str,
    action: Action<'_>,
    saved: Option<&Receipt>,
) -> Result<Receipt> {
    let repo = &active.repo;
    let datasets = Datasets::load(&active.data_repo).map_err(WriteError::Validation)?;
    let repository = datasets
        .as_ref()
        .and_then(|d| d.work_items(repo))
        .ok_or_else(|| invalid("dataset_undeclared"))?;
    let mut receipt = match action {
        Action::Release(disposition) => {
            let imports = pending_state::load(git, &active.run_id).map_err(runtime)?;
            Receipt {
                evidence: Evidence {
                    schema_version: 1,
                    active: active.clone(),
                    worktree,
                    repository: repository.to_owned(),
                    disposition,
                    length: contents.len(),
                    records_digest: digest(contents.as_bytes()),
                    pending_digest: digest(&encode(&imports)?),
                },
                resume_task: None,
                selection: String::new(),
            }
        }
        Action::Resume(task) => {
            if let Some(v) = work_item_violation(datasets.as_ref(), repo, task) {
                return Err(WriteError::Validation(v.to_string()));
            }
            let previous = saved.ok_or_else(|| invalid("draft_not_found"))?;
            let mut receipt = previous.clone();
            if receipt.evidence.repository != repository
                || receipt.resume_task.as_deref().is_some_and(|t| t != task)
            {
                return Err(invalid("draft_target_mismatch"));
            }
            // Before the first confirmation the original must still be exact.
            receipt.original(contents)?;
            receipt.resume_task = Some(task.to_owned());
            receipt
        }
    };
    receipt.selection = receipt.selection()?;
    if let Some(previous) = saved
        && (matches!(action, Action::Release(_)) || previous.resume_task.is_some())
        && previous.selection != receipt.selection
    {
        return Err(invalid("draft_selection_changed"));
    }
    Ok(receipt)
}

/// State of one confirmed draft operation at the point of failure.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    #[default]
    NotStarted,
    Completed,
    AlreadyDone,
    Failed,
    Unknown,
}

impl Step {
    // A failed filesystem call alone cannot tell us what is on disk.
    fn rejected(unchanged: bool) -> Self {
        if unchanged {
            Self::Failed
        } else {
            Self::Unknown
        }
    }
}

/// Durable progress under the original confirmation. Only resume has a
/// task link and removes a receipt. Never include the private selection.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Steps {
    pub receipt: Step,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_link: Option<Step>,
    pub pointer: Step,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub receipt_cleanup: Option<Step>,
}

impl Steps {
    /// A verified receipt remains an effect even if a later step is uncertain.
    pub fn outcome(&self) -> &'static str {
        match self.receipt {
            Step::Completed | Step::AlreadyDone => "partial",
            Step::Unknown => "unknown",
            Step::Failed | Step::NotStarted => "failed",
        }
    }

    fn stopped(self, code: &'static str, error: WriteError) -> TransitionError {
        TransitionError::Confirmation {
            code,
            error,
            steps: self,
        }
    }

    fn write_receipt(
        &mut self,
        path: &Path,
        bytes: &[u8],
        old: Option<&[u8]>,
    ) -> std::result::Result<(), TransitionError> {
        if let Err(err) = replace_verified(path, bytes, old) {
            let unchanged = match old {
                Some(raw) => check_original(path, raw).is_ok(),
                None => matches!(present(path), Ok(false)),
            };
            self.receipt = Step::rejected(unchanged);
            return Err(self.stopped("draft_receipt_failed", runtime(err)));
        }
        self.receipt = Step::Completed;
        Ok(())
    }

    fn restore_pointer(
        &mut self,
        tree: &ActiveRunLock,
        active: &ActiveRun,
        was_idle: bool,
    ) -> std::result::Result<(), TransitionError> {
        if was_idle {
            if let Err(err) = tree.activate(active) {
                self.pointer = Step::rejected(matches!(tree.load(), Ok(None)));
                return Err(self.stopped("activation_failed", runtime(err)));
            }
            self.pointer = Step::Completed;
        } else if tree.load().is_ok_and(|p| p.as_ref() == Some(active)) {
            self.pointer = Step::AlreadyDone;
        } else {
            self.pointer = Step::Unknown;
            return Err(self.stopped("activation_failed", invalid("active_run_mismatch")));
        }
        Ok(())
    }
}

/// A refusal before confirmation, an interrupted start found by the pointer
/// lock, or a failure with progress that a caller must verify before retrying.
#[derive(Debug)]
pub enum TransitionError {
    InterruptedStart(crate::config::InterruptedStart),
    Write(WriteError),
    Confirmation {
        code: &'static str,
        error: WriteError,
        steps: Steps,
    },
}

impl From<WriteError> for TransitionError {
    fn from(error: WriteError) -> Self {
        Self::Write(error)
    }
}

/// Preview without locks or confirm the same operation under all write locks.
/// The caller supplies the canonical data root and the exact dataset.
///
/// # Errors
/// A changed preview, ownership mismatch, unverified record or IO failure.
/// After interruption, repeat the original confirmation in the original tree.
pub fn transition(
    cwd: &Path,
    root: &Path,
    repo: &str,
    id: &str,
    action: Action<'_>,
    expected: Option<&str>,
) -> std::result::Result<Summary, TransitionError> {
    let tree = expected
        .map(|_| ActiveRunLock::acquire(cwd))
        .transpose()
        .map_err(|err| TransitionError::Write(runtime(err)))?;
    if let Some(found) = tree.as_ref().and_then(ActiveRunLock::interrupted_start) {
        return Err(TransitionError::InterruptedStart(found));
    }
    apply(cwd, root, repo, id, action, expected, tree)
}

fn apply(
    cwd: &Path,
    root: &Path,
    repo: &str,
    id: &str,
    action: Action<'_>,
    expected: Option<&str>,
    tree: Option<ActiveRunLock>,
) -> std::result::Result<Summary, TransitionError> {
    let state = match &tree {
        Some(lock) => lock.state(),
        None => active_state(cwd),
    }
    .map_err(runtime)?;
    if state.as_ref().is_some_and(|s| s.pending_handoff.is_some()) {
        return Err(invalid("handoff_pending").into());
    }
    let pointer = state.map(|s| s.active);
    if pointer.as_ref().is_some_and(|a| a.run_id != id) {
        return Err(invalid("active_run_mismatch").into());
    }
    let path = receipt_path(root, id)?;
    let (git, worktree) = owner(cwd)?;
    let saved = present(&path)?.then(|| load(&path)).transpose()?;
    let active = match action {
        Action::Release(_) => pointer.as_ref().ok_or_else(|| invalid("no_active_run"))?,
        Action::Resume(_) => {
            let (receipt, _) = saved.as_ref().ok_or_else(|| invalid("draft_not_found"))?;
            if pointer
                .as_ref()
                .is_some_and(|a| *a != receipt.evidence.active || receipt.resume_task.is_none())
            {
                return Err(invalid("draft_release_pending").into());
            }
            &receipt.evidence.active
        }
    };
    if active.data_repo != root
        || active.repo != repo
        || active.run_id != id
        || saved
            .as_ref()
            .is_some_and(|(r, _)| r.evidence.worktree != worktree || r.evidence.active != *active)
    {
        return Err(invalid("draft_target_mismatch").into());
    }

    // Serialize with explicit --run writes too. Hold the pending lock while
    // taking the snapshot and changing the pointer, just as an end does.
    let data = DataRepo::new(root);
    let txn = tree
        .as_ref()
        .map(|_| {
            data.begin_locked(
                RunRef {
                    repo,
                    month: &active.year_month,
                    run_id: id,
                },
                RunOpen::Existing,
                super::Access::DraftTransition,
            )
        })
        .transpose()?;
    let common = common_git_dir(&git).map_err(runtime)?;
    if deferred::exists(&common, id).map_err(runtime)? {
        return Err(invalid("draft_deferred").into());
    }
    let _pending = tree
        .as_ref()
        .map(|_| pending_state::lock(&git, id))
        .transpose()
        .map_err(runtime)?;
    let preview;
    let contents = match &txn {
        Some(t) => t.contents(),
        None => {
            preview = read_run(active)?;
            &preview
        }
    };
    let receipt = review(
        active,
        &git,
        worktree,
        contents,
        action,
        saved.as_ref().map(|(r, _)| r),
    )?;
    let row = summary(&receipt, contents, &git)?;
    let (Some(tree), Some(mut txn)) = (tree, txn) else {
        return Ok(row);
    };
    if expected != Some(&receipt.selection) {
        return Err(invalid("draft_selection_changed").into());
    }
    txn.verify_unchanged()?;
    let bytes = encode(&receipt)?;
    let mut steps = Steps::default();
    if let Action::Resume(task) = action {
        txn.stage(&[task_linked(id, task)])?;
        steps.task_link = Some(Step::NotStarted);
        steps.receipt_cleanup = Some(Step::NotStarted);
    }
    // A matching selection covers the entire verified receipt, including
    // the first task on resume. Preserve the actual bytes for cleanup.
    let stored = if let Some((previous, raw)) = &saved
        && previous.selection == receipt.selection
    {
        check_original(&path, raw).map_err(runtime)?;
        steps.receipt = Step::AlreadyDone;
        raw
    } else {
        let old = saved.as_ref().map(|(_, raw)| raw.as_slice());
        steps.write_receipt(&path, &bytes, old)?;
        &bytes
    };
    match action {
        Action::Release(_) => {
            if let Err(err) = tree.clear(active) {
                steps.pointer =
                    Step::rejected(tree.load().is_ok_and(|p| p.as_ref() == Some(active)));
                return Err(steps.stopped("pointer_cleanup_failed", runtime(err)));
            }
        }
        Action::Resume(_) => {
            // Keep the ingest and Run locks through pointer activation and
            // receipt cleanup. The first link is deterministic on retry.
            let committed = txn.commit().map_err(|err| {
                let unchanged = read_run(active).is_ok_and(|text| {
                    text.len() == receipt.evidence.length && receipt.original(&text).is_ok()
                });
                steps.task_link = Some(Step::rejected(unchanged));
                steps.stopped("draft_task_link_failed", err)
            })?;
            steps.task_link = Some(if committed.report().written == 0 {
                Step::AlreadyDone
            } else {
                Step::Completed
            });
            steps.restore_pointer(&tree, active, pointer.is_none())?;
            if let Err(err) = check_original(&path, stored)
                .map_err(runtime)
                .and_then(|()| fs::remove_file(&path).map_err(io))
            {
                steps.receipt_cleanup = Some(Step::rejected(check_original(&path, stored).is_ok()));
                return Err(steps.stopped("draft_receipt_cleanup_failed", err));
            }
        }
    }
    Ok(row)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changed_receipt_cannot_be_reported_as_an_unchanged_failure() {
        let path = std::env::temp_dir().join(crate::run_id::generate_run_id().unwrap());
        fs::write(&path, b"concurrent update").unwrap();
        for old in [None, Some(b"original".as_slice())] {
            let mut progress = Steps::default();
            let Err(TransitionError::Confirmation { code, steps, .. }) =
                progress.write_receipt(&path, b"new", old)
            else {
                panic!("a changed path must stop confirmation")
            };
            assert_eq!(code, "draft_receipt_failed");
            assert_eq!(steps.receipt, Step::Unknown);
            assert_eq!(steps.outcome(), "unknown");
            assert_eq!(fs::read(&path).unwrap(), b"concurrent update");
        }
        fs::remove_file(path).unwrap();
    }
}
