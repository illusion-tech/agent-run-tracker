//! The data-repository write transaction: the one way to append Run records.
//!
//! [`DataRepo::begin`] names one Run, takes the data-repo ingest lock,
//! refreshes the local catalog and opens the Run file under its lock. A
//! transaction writes exactly one Run, because only appending to one file is
//! atomic; the transaction itself is the opened Run, so no handle can outlive
//! it. It stages batches and commits once:
//!
//! - staging applies the shared record rules, compares replays with the
//!   records already present, adds anchor evidence, checks claims against
//!   the other Run files, and checks the Run's records against each other;
//! - staged batches are private, and [`RunTxn::commit`] consumes the
//!   transaction, so a batch cannot be changed or committed twice, and a
//!   failed commit leaves the file as it was;
//! - a thread holds at most one transaction, and other threads and processes
//!   wait for it.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::marker::PhantomData;
use std::path::{Path, PathBuf};

use crate::catalog::{Catalog, CatalogError, same_file};
use crate::fs_atomic::{
    IngestLock, SingleWriterLock, append_bytes_atomic, check_original, replace_verified,
};
use crate::identity::{self, DesktopRecord, RecordKey};
use crate::layout::{
    ReadLayout, Section, check_record_destination, pr_file_path, repo_key, repos_dir,
    thousand_bucket, validate_year_month,
};
use crate::rules::{
    RunChecker, Violation, anchor_source_conflict, describe, owned_elsewhere, record_violations,
};
use crate::run_id::validate_run_id;
use crate::schema::{
    CommitRewrite, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, PrSyncRecord,
    TaskClosureRecord,
};
use crate::store::{RewriteSummary, TelemetryDb, parse_pr_source};
use crate::work_item::{Datasets, dataset_violation, work_item_violation};

pub mod drafts;
mod rewrites;

/// Why a write did not happen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteError {
    /// The records break an invariant; retrying the same input fails again.
    Validation(String),
    /// The data repository could not be read, locked or written.
    Runtime(String),
}

impl WriteError {
    pub fn message(&self) -> &str {
        match self {
            Self::Validation(message) | Self::Runtime(message) => message,
        }
    }
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl From<WriteError> for String {
    fn from(err: WriteError) -> Self {
        match err {
            WriteError::Validation(message) | WriteError::Runtime(message) => message,
        }
    }
}

fn runtime(message: String) -> WriteError {
    WriteError::Runtime(message)
}

fn rejected(violations: &[Violation]) -> WriteError {
    WriteError::Validation(describe(violations))
}

/// One Run file in the standard layout.
#[derive(Clone, Copy, Debug)]
pub struct RunRef<'a> {
    pub repo: &'a str,
    pub month: &'a str,
    pub run_id: &'a str,
}

/// How a transaction opens a Run file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOpen {
    /// A new Run: the file must not exist yet.
    Create,
    /// A recorded Run: the file must exist; a moved directory is never rebuilt.
    Existing,
    /// Append to the Run, creating its file if needed.
    CreateOrAppend,
}

/// Outcome of staging one batch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageReport {
    pub written: usize,
    pub skipped_duplicates: usize,
}

/// Outcome of a committed transaction.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommitReport {
    pub path: PathBuf,
    pub created: bool,
    pub written: usize,
    pub skipped_duplicates: usize,
}

/// A data repository as a write target.
#[derive(Clone, Debug)]
pub struct DataRepo {
    root: PathBuf,
}

enum Access {
    Ordinary,
    DraftTransition,
}

impl DataRepo {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Begin a write transaction on one Run.
    ///
    /// A transaction writes exactly one Run file, because only appending to
    /// one file is atomic. The transaction is the opened Run: nothing that
    /// names it can outlive the transaction.
    ///
    /// # Errors
    /// Fails when this thread already holds a transaction on this data repo,
    /// when another holder keeps the lock for 30 seconds, when part of the
    /// data repo cannot be read, when the target is invalid or does not
    /// satisfy `mode`, and when the Run holds records of another contract.
    pub fn begin(&self, target: RunRef<'_>, mode: RunOpen) -> Result<RunTxn<'_>, WriteError> {
        self.begin_locked(target, mode, Access::Ordinary)
    }

    fn begin_locked(
        &self,
        target: RunRef<'_>,
        mode: RunOpen,
        access: Access,
    ) -> Result<RunTxn<'_>, WriteError> {
        let state = local_state_dir(&self.root).map_err(runtime)?;
        let lock = IngestLock::acquire(
            &state.join("ingest.lock"),
            std::time::Duration::from_secs(30),
        )
        .map_err(runtime)?;
        // A stale explicit target can bypass the worktree but never this lock.
        if matches!(access, Access::Ordinary) {
            drafts::ensure_writable(&self.root, target.run_id)?;
        }
        // A catalog refresh forgets claims when a file disappears or shrinks.
        // Require the evidence behind every outstanding receipt first.
        drafts::verify_claim_sources(&self.root, |_| Ok(()))?;
        let catalog = Catalog::open_complete(&self.root, &state).map_err(|err| match err {
            CatalogError::Invalid(message) => WriteError::Validation(message),
            other => runtime(other.message()),
        })?;
        let run = OpenRun::open(&self.root, target, mode, &lock)?;
        // A Run has one file: a new file is never opened beside another of
        // the same Run, in any repository or month.
        if !run.existed
            && let Some(other) = catalog
                .other_run_files(target.run_id, &run.path)
                .map_err(runtime)?
                .first()
        {
            return Err(WriteError::Validation(format!(
                "Run {} 已有记录文件 {}，同一 Run 只能有一个文件；请核对 --repo 与 --year-month (run_recorded_elsewhere)",
                target.run_id,
                other.display()
            )));
        }
        Ok(RunTxn {
            catalog,
            run,
            _lock: lock,
            _repo: PhantomData,
            _thread: PhantomData,
        })
    }

    /// Append one batch to a Run in its own transaction.
    ///
    /// # Errors
    /// Returns the staging or commit error.
    pub fn append(
        &self,
        target: RunRef<'_>,
        events: &[EventEnvelope],
    ) -> Result<CommitReport, WriteError> {
        let mut txn = self.begin(target, RunOpen::CreateOrAppend)?;
        txn.stage(events)?;
        Ok(txn.commit()?.into_report())
    }
}

struct OpenRun {
    path: PathBuf,
    run_id: String,
    /// The data repository and the dataset the Run belongs to.
    root: PathBuf,
    repo: String,
    contents: String,
    existed: bool,
    mode: RunOpen,
    records: Vec<EventEnvelope>,
    known: HashMap<String, usize>,
    baseline: Option<usize>,
    staged: Vec<EventEnvelope>,
    skipped: usize,
    _lock: SingleWriterLock,
}

impl OpenRun {
    /// Open a Run file under its file lock and read its records. `ingest` is
    /// the ingest lock of `root`; it proves that a Run lock left by a killed
    /// process has no holder.
    fn open(
        root: &Path,
        target: RunRef<'_>,
        mode: RunOpen,
        ingest: &IngestLock,
    ) -> Result<Self, WriteError> {
        let path = resolve_run_file(root, target.repo, target.month, target.run_id)
            .map_err(WriteError::Validation)?;
        let lock_path = lock_for_run(&path, target.run_id);
        // 追加已有记录时，不能为了取锁而重建已移走的数据目录。
        if mode != RunOpen::Existing
            && let Some(dir) = lock_path.parent()
        {
            fs::create_dir_all(dir)
                .map_err(|err| runtime(format!("创建目录 {} 失败: {err}", dir.display())))?;
        }
        let lock = SingleWriterLock::under_ingest_lock(&lock_path, ingest).map_err(runtime)?;
        let unavailable = |err: std::io::Error| {
            runtime(format!(
                "原始记录 {} 不可用，请核对数据仓分支后重试: {err}",
                path.display()
            ))
        };
        let (existed, contents) = match fs::symlink_metadata(&path) {
            Ok(meta) if !meta.is_file() => {
                return Err(runtime(format!("原始记录 {} 不是普通文件", path.display())));
            }
            Ok(_) if mode == RunOpen::Create => {
                return Err(WriteError::Validation(format!(
                    "Run {} 的文件已存在，拒绝覆盖",
                    target.run_id
                )));
            }
            Ok(_) => (true, fs::read_to_string(&path).map_err(unavailable)?),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound && mode != RunOpen::Existing => {
                (false, String::new())
            }
            Err(err) => return Err(unavailable(err)),
        };
        let mut records = Vec::new();
        let mut known = HashMap::new();
        for (idx, line) in contents.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let event: EventEnvelope = serde_json::from_str(line).map_err(|err| {
                WriteError::Validation(format!(
                    "解析已有 JSONL {} 第 {} 行失败: {err}",
                    path.display(),
                    idx + 1
                ))
            })?;
            if event.schema_version != EVENT_SCHEMA_VERSION {
                return Err(WriteError::Validation(format!(
                    "{} 第 {} 行为 schema_version {}，当前仅支持 {EVENT_SCHEMA_VERSION}；{} (unsupported_schema_version)",
                    path.display(),
                    idx + 1,
                    event.schema_version,
                    crate::schema::upgrade_hint(event.schema_version)
                )));
            }
            known.insert(event.ingest_event_id.clone(), records.len());
            records.push(event);
        }
        Ok(Self {
            path,
            run_id: target.run_id.to_owned(),
            root: root.to_owned(),
            repo: target.repo.to_owned(),
            contents,
            existed,
            mode,
            records,
            known,
            baseline: None,
            staged: Vec::new(),
            skipped: 0,
            _lock: lock,
        })
    }

    fn record(&self, id: &str) -> Option<&EventEnvelope> {
        let idx = *self.known.get(id)?;
        self.records
            .get(idx)
            .or_else(|| self.staged.get(idx - self.records.len()))
    }

    fn all(&self) -> impl Iterator<Item = &EventEnvelope> {
        self.records.iter().chain(&self.staged)
    }

    fn checker<'a>(&'a self, extra: impl IntoIterator<Item = &'a EventEnvelope>) -> RunChecker {
        let mut checker = RunChecker::new(&self.run_id);
        for (idx, event) in self.all().chain(extra).enumerate() {
            checker.push(idx + 1, event);
        }
        checker
    }
}

/// A write transaction on one Run of a data repository. It stays on the
/// thread that began it.
pub struct RunTxn<'r> {
    catalog: Catalog,
    run: OpenRun,
    /// Declared last, so it is dropped last: the Run lock and the catalog
    /// are released before the next writer can take the ingest lock.
    _lock: IngestLock,
    _repo: PhantomData<&'r DataRepo>,
    _thread: PhantomData<*const ()>,
}

impl<'r> RunTxn<'r> {
    /// The Run file's content as read under its lock.
    pub fn contents(&self) -> &str {
        &self.run.contents
    }

    pub fn path(&self) -> &Path {
        &self.run.path
    }

    /// The Run's record with this `ingest_event_id`.
    pub fn record(&self, id: &str) -> Option<&EventEnvelope> {
        self.run.record(id)
    }

    /// Prepare a receipt for the records this log import would actually add.
    /// The adapter must have parsed exactly the selected bytes validated
    /// against `registration`. Recheck that registration under the writer lock.
    ///
    /// # Errors
    /// Refuses a changed registration or a conflicting replay.
    pub fn backfill_import(
        &self,
        registration: Option<&crate::registration::Registration>,
        events: &[EventEnvelope],
        at: i64,
    ) -> Result<Option<EventEnvelope>, WriteError> {
        use crate::execution::record_digest;
        use crate::registration::{BackfillImport, Origin, fact, measurement};
        let held = self.run.all().find_map(|event| {
            fact(event)
                .filter(|r| matches!(r.origin, Origin::Backfill { .. }))
                .map(|r| (event, r))
        });
        if held.map(|(_, r)| r) != registration {
            return Err(WriteError::Validation(
                "backfill_registration_changed".into(),
            ));
        }
        let Some((original, _)) = held else {
            return Ok(None);
        };
        // Coverage markers can be omitted on first import. A later replay
        // may also add anchor evidence. Bind only newly persisted measurements.
        let (fresh, _) = replay(&self.run, events)?;
        let mut records: Vec<_> = fresh
            .iter()
            .filter(|e| measurement(e))
            .map(record_digest)
            .collect();
        records.sort_unstable();
        Ok((!records.is_empty()).then(|| {
            crate::schema::ExecutionFact::BackfillImport(BackfillImport {
                registration: record_digest(original),
                records,
            })
            .event(&self.run.run_id, at)
        }))
    }

    /// Confirm that the Run file still holds the content read under its lock.
    ///
    /// # Errors
    /// Fails when the file was moved or changed.
    pub fn verify_unchanged(&self) -> Result<(), WriteError> {
        check_original(&self.run.path, self.run.contents.as_bytes()).map_err(runtime)
    }

    /// The contents of the other Run files that hold records of one upstream
    /// source anchor.
    ///
    /// # Errors
    /// Fails when a listed Run file cannot be read.
    pub fn records_with_anchor(
        &self,
        source: &str,
        anchor: &str,
    ) -> Result<Vec<String>, WriteError> {
        self.catalog
            .files_with_anchor(source, anchor)
            .map_err(runtime)?
            .into_iter()
            .filter(|file| !same_file(file, &self.run.path))
            .map(|file| {
                fs::read_to_string(&file)
                    .map_err(|err| runtime(format!("读取 {} 失败: {err}", file.display())))
            })
            .collect()
    }

    /// Stage a batch for the Run.
    ///
    /// # Errors
    /// Rejects the whole batch when any record breaks a rule, conflicts with
    /// a recorded fact, or claims what another Run holds.
    pub fn stage(&mut self, events: &[EventEnvelope]) -> Result<StageReport, WriteError> {
        let open = &self.run;
        // Only a declared dataset takes records, and a work item belongs to
        // the repository that the declaration names for it.
        let datasets = Datasets::load(&open.root).map_err(WriteError::Validation)?;
        if let Some(violation) = dataset_violation(datasets.as_ref(), &open.repo) {
            return Err(WriteError::Validation(violation.to_string()));
        }
        for (idx, event) in events.iter().enumerate() {
            let mut violations = record_violations(event);
            if let Some(r) = crate::registration::fact(event) {
                r.check_location(&open.path)
                    .map_err(|e| WriteError::Validation(e.into()))?;
            }
            if let EventPayload::TaskLinked { task_id } = &event.payload {
                violations.extend(work_item_violation(datasets.as_ref(), &open.repo, task_id));
            }
            // Records of a retired source stay where earlier versions wrote
            // them; no new one is written.
            if let Some(source) = identity::retired_source(&event.ingest_event_id) {
                violations.push(Violation {
                    code: "retired_source",
                    message: format!(
                        "来源 `{source}` 已退役：ART 不再写入它的记录，Claude Code 只从会话转录导入"
                    ),
                });
            }
            if event.run_id != open.run_id {
                violations.push(Violation {
                    code: "run_id_mismatch",
                    message: format!(
                        "事件 run_id ({}) 与目标 run_id ({}) 不一致",
                        event.run_id, open.run_id
                    ),
                });
            }
            if !violations.is_empty() {
                return Err(WriteError::Validation(format!(
                    "待写入批次第 {} 条: {}",
                    idx + 1,
                    describe(&violations)
                )));
            }
        }

        let (to_write, skipped) = replay(open, events)?;

        if crate::attribution::needs_graph(open.all(), to_write.iter()) {
            // The ingest lock protects both endpoints. Check the whole proposed
            // history, including earlier calls to stage() in this transaction.
            crate::attribution::check_append(
                &open.root,
                &open.repo,
                &open.run_id,
                open.all().chain(&to_write),
                datasets.as_ref(),
            )
            .map_err(|code| WriteError::Validation(code.into()))?;
        }

        if open.existed
            && to_write
                .iter()
                .any(|e| crate::registration::fact(e).is_some())
        {
            return Err(WriteError::Validation("late_run_registration".into()));
        }
        // The root declaration belongs to the creation transaction.
        // Replaying it later is harmless. A new declaration cannot be
        // backdated into a Run that was already committed.
        if open.existed
            && to_write.iter().any(|event| {
                matches!(
                    event.payload,
                    EventPayload::ExecutionEvidence {
                        fact: crate::schema::ExecutionFact::RootRuntimeDeclared(_)
                    }
                )
            })
        {
            return Err(WriteError::Validation(
                "根主体声明须随 Run 起点提交 (late_root_declaration)".into(),
            ));
        }

        for event in &to_write {
            // The records that share an anchor are of one source, in every
            // Run file of the data repository.
            if identity::retired_source(&event.ingest_event_id).is_none() {
                for (source, anchor) in crate::execution::meter_anchors(event) {
                    if let Some((held, owner)) = self
                        .catalog
                        .other_anchor_source(source, &anchor, &open.path)
                        .map_err(runtime)?
                    {
                        let mut violation = anchor_source_conflict(&anchor, &held, source);
                        violation.message = format!("{}（{}）", violation.message, owner.display());
                        return Err(rejected(&[violation]));
                    }
                }
            }
        }
        // A later locator may corroborate an attempt from a previous
        // transaction. Join the two before consulting other Runs' claims.
        let mut calls = crate::adapters::codex::tools::GuardedCalls::default();
        if to_write
            .iter()
            .any(|e| crate::adapters::codex::tools::guarded_call(e).is_some())
        {
            for event in open.all().chain(&to_write) {
                calls
                    .observe(event)
                    .map_err(|code| WriteError::Validation(code.into()))?;
            }
        }
        for claim in to_write
            .iter()
            .flat_map(crate::catalog::conflicting_claims)
            .chain(calls.claims())
        {
            if let Some(owner) = self
                .catalog
                .other_owner(&claim, &open.path)
                .map_err(runtime)?
            {
                return Err(rejected(&[owned_elsewhere(&claim, Some(&owner))]));
            }
        }

        // The Run's records must stay consistent with each other.
        let open = &mut self.run;
        let baseline = match open.baseline {
            Some(count) => count,
            None => open.checker([]).finish().len(),
        };
        let found = open.checker(&to_write).finish();
        if found.len() > baseline {
            let found: Vec<Violation> = found.into_iter().map(|(_, v)| v).collect();
            return Err(rejected(&found));
        }

        for event in &to_write {
            open.known.insert(
                event.ingest_event_id.clone(),
                open.records.len() + open.staged.len(),
            );
            open.staged.push(event.clone());
        }
        open.skipped += skipped;
        open.baseline = Some(baseline);
        Ok(StageReport {
            written: to_write.len(),
            skipped_duplicates: skipped,
        })
    }

    fn encoded_tail(&self) -> Result<Vec<u8>, WriteError> {
        let open = &self.run;
        let mut tail = Vec::new();
        if !open.staged.is_empty() && open.contents.as_bytes().last().is_some_and(|&c| c != b'\n') {
            tail.push(b'\n');
        }
        for event in &open.staged {
            serde_json::to_writer(&mut tail, event)
                .map_err(|err| runtime(format!("序列化事件失败: {err}")))?;
            tail.push(b'\n');
        }
        Ok(tail)
    }

    /// Byte length and SHA-256 of the Run after appending the current stage.
    /// A recovery journal can compare this with the durable prefix after a
    /// crash. Staging another batch invalidates this prediction.
    ///
    /// # Errors
    /// Fails if a staged event cannot be serialized.
    pub fn staged_fingerprint(&self) -> Result<(usize, String), WriteError> {
        use sha2::{Digest, Sha256};
        let tail = self.encoded_tail()?;
        let original = self.contents().as_bytes();
        let digest = Sha256::new()
            .chain_update(original)
            .chain_update(&tail)
            .finalize();
        Ok((original.len() + tail.len(), format!("{digest:x}")))
    }

    /// Append the staged records. The Run file is replaced atomically after
    /// verifying that it still holds the content read under its lock, so a
    /// failed commit leaves the file as it was.
    ///
    /// The returned value keeps every lock, so the caller can publish what
    /// depends on the new records (for example an active Run pointer) or undo
    /// a created file before another writer sees the data repo.
    ///
    /// # Errors
    /// Fails when the Run file changed or cannot be written.
    pub fn commit(self) -> Result<Committed<'r>, WriteError> {
        self.commit_with_error(|err, _| err)
    }

    /// Like [`Self::commit`], but let the caller inspect the locked Run on
    /// failure. A journaled writer must check the original bytes before
    /// another transaction can change them.
    ///
    /// # Errors
    /// Maps a commit failure through `on_error` before releasing either lock.
    pub fn commit_with_error<E>(
        self,
        on_error: impl FnOnce(WriteError, &Self) -> E,
    ) -> Result<Committed<'r>, E> {
        let report = self.write_staged().map_err(|err| on_error(err, &self))?;
        Ok(Committed { _txn: self, report })
    }

    fn write_staged(&self) -> Result<CommitReport, WriteError> {
        let open = &self.run;
        let tail = self.encoded_tail()?;
        let creates = !open.existed && (!tail.is_empty() || open.mode == RunOpen::Create);
        if open.existed && tail.is_empty() {
            check_original(&open.path, open.contents.as_bytes()).map_err(runtime)?;
        } else if open.existed {
            append_bytes_atomic(&open.path, open.contents.as_bytes(), &tail).map_err(runtime)?;
        } else if creates {
            replace_verified(&open.path, &tail, None).map_err(runtime)?;
        }
        Ok(CommitReport {
            path: open.path.clone(),
            created: creates,
            written: open.staged.len(),
            skipped_duplicates: open.skipped,
        })
    }
}

/// A committed transaction. Its locks are released on drop.
pub struct Committed<'r> {
    _txn: RunTxn<'r>,
    report: CommitReport,
}

impl Committed<'_> {
    pub fn report(&self) -> &CommitReport {
        &self.report
    }

    pub fn into_report(self) -> CommitReport {
        self.report
    }
}

/// Compare a batch with the Run's records: skip identical replays, keep a
/// later anchor as evidence, reject different content under one identity.
fn replay(
    open: &OpenRun,
    events: &[EventEnvelope],
) -> Result<(Vec<EventEnvelope>, usize), WriteError> {
    let mut to_write: Vec<EventEnvelope> = Vec::new();
    let mut fresh: HashMap<String, usize> = HashMap::new();
    let mut skipped = 0usize;
    let mismatch = |id: &str| {
        WriteError::Validation(format!(
            "ingest_event_id 冲突: `{id}` 的上游会话与已知锚点不一致 (source_anchor_mismatch)"
        ))
    };
    let lookup = |id: &str, to_write: &[EventEnvelope], fresh: &HashMap<String, usize>| {
        fresh
            .get(id)
            .map(|&idx| to_write[idx].clone())
            .or_else(|| open.record(id).cloned())
    };
    let covered: HashSet<String> = open
        .all()
        .map(|event| event.ingest_event_id.clone())
        .collect();
    for event in events {
        let key = RecordKey::decode(&event.ingest_event_id)
            .map_err(|err| WriteError::Validation(err.to_string()))?;
        if let RecordKey::CodexDesktop {
            anchor,
            record: DesktopRecord::CoverageConfirmed { ordinal, run },
        } = &key
        {
            let marker = RecordKey::CodexDesktop {
                anchor: anchor.clone(),
                record: DesktopRecord::Coverage {
                    ordinal: *ordinal,
                    run: run.clone(),
                },
            };
            if !covered.contains(&marker.encode()) {
                // A fresh Run built from the full file has no gap to retire.
                continue;
            }
        }
        let Some(existing) = lookup(&event.ingest_event_id, &to_write, &fresh) else {
            fresh.insert(event.ingest_event_id.clone(), to_write.len());
            to_write.push(event.clone());
            continue;
        };
        if !existing.same_record(event) {
            if let (Some(known), Some(new)) = (existing.source_anchor(), event.source_anchor())
                && known != new
            {
                return Err(mismatch(&event.ingest_event_id));
            }
            return Err(WriteError::Validation(format!(
                "ingest_event_id 冲突: `{}` 已存在但内容不一致（同一上游记录内容不一致：请检查是否改写了原日志或误用了 --source-anchor） (conflicting_record)",
                event.ingest_event_id
            )));
        }
        skipped += 1;
        // Keep a later anchor for a record first written without one, so a
        // third, different anchor is still a contradiction.
        let evidence_id = RecordKey::AnchorEvidence(Box::new(key)).encode();
        let known = existing.source_anchor().map(str::to_owned).or_else(|| {
            lookup(&evidence_id, &to_write, &fresh)
                .and_then(|evidence| evidence.source_anchor().map(str::to_owned))
        });
        match (known, event.source_anchor()) {
            (Some(known), Some(new)) if known != new => {
                return Err(mismatch(&event.ingest_event_id));
            }
            (None, Some(_)) => {
                if let Some(evidence) = existing.anchor_evidence(event) {
                    fresh.insert(evidence_id, to_write.len());
                    to_write.push(evidence);
                }
            }
            _ => {}
        }
    }
    Ok((to_write, skipped))
}

/// Private state outside Git includes the ingest lock and the rebuildable
/// catalog. Preserve draft receipts and collection checkpoints across
/// catalog rebuilds. Dataset readers and `validate` only traverse `data/`.
pub(crate) fn local_state_dir(data_root: &Path) -> Result<PathBuf, String> {
    let dir = data_root.join(".art");
    fs::create_dir_all(&dir).map_err(|err| format!("创建 {} 失败: {err}", dir.display()))?;
    let ignore = dir.join(".gitignore");
    if !ignore.exists() {
        fs::write(&ignore, "*\n")
            .map_err(|err| format!("写入 {} 失败: {err}", ignore.display()))?;
    }
    Ok(dir)
}

/// 构造标准布局的 Run 路径，不访问磁盘。读写已有目录请使用 [`resolve_run_file`]。
pub fn run_file_path(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
) -> PathBuf {
    repos_dir(data_repo_root)
        .join(repo_name)
        .join(Section::Runs.name())
        .join(year_month)
        .join(format!("{run_id}.jsonl"))
}

/// 校验输入并按分类目录的实际拼写定位 Run。取锁和写入共用此路径。
pub fn resolve_run_file(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
) -> Result<PathBuf, String> {
    validate_run_id(run_id)?;
    validate_year_month(year_month)?;
    let repos = repos_dir(data_repo_root);
    let repo = repos.join(repo_key(&repos, repo_name)?);
    let file = Section::Runs
        .dir(data_repo_root, &repo)?
        .join(year_month)
        .join(format!("{run_id}.jsonl"));
    check_record_destination(data_repo_root, &file)?;
    Ok(file)
}

/// Whether a Run file already holds its end.
pub fn run_has_ended(contents: &str) -> bool {
    contents.lines().any(|line| {
        serde_json::from_str::<serde_json::Value>(line)
            .is_ok_and(|record| record["event_type"] == "run_ended")
    })
}

fn lock_for_run(path: &Path, run_id: &str) -> PathBuf {
    path.with_file_name(format!(".{run_id}.jsonl.lock"))
}

/// 构造标准布局的 Run 锁路径，不访问磁盘。
pub fn run_write_lock_path(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
) -> PathBuf {
    lock_for_run(
        &run_file_path(data_repo_root, repo_name, year_month, run_id),
        run_id,
    )
}

/// 获取单个 Run JSONL 文件的单写者锁；同一 Run 并发写入被拒绝。
///
/// 供不经 [`DataRepo`] 写入的调用方使用。它不持有数据仓的 `ingest.lock`，所以进程被强制
/// 结束后留下的锁文件不会被接管，须手动核对并删除。
pub fn acquire_run_write_lock(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
) -> Result<SingleWriterLock, String> {
    let path = resolve_run_file(data_repo_root, repo_name, year_month, run_id)?;
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|err| format!("创建目录 {} 失败: {err}", dir.display()))?;
    }
    SingleWriterLock::without_guard(&lock_for_run(&path, run_id))
}

/// Lock the PR and link records of the dataset in `dir`.
///
/// One guard serves the whole data repository, because two dataset names can
/// lead to one directory through links. A writer waits for the guard, so that
/// writes to different datasets still do not refuse each other.
pub(crate) fn metadata_lock(root: &Path, dir: &Path) -> Result<SingleWriterLock, String> {
    SingleWriterLock::with_guard(
        &dir.join(".art-metadata.lock"),
        &local_state_dir(root)?.join("metadata.lock"),
        std::time::Duration::from_secs(10),
    )
}

fn record_dir(root: &Path, key: &str, recorded: &str) -> Result<PathBuf, String> {
    let repos = repos_dir(root);
    let dir = repos.join(repo_key(&repos, key)?);
    fs::create_dir_all(&dir)
        .map_err(|err| format!("创建仓库目录 {} 失败: {err}", dir.display()))?;
    // 并发创建目录时，以实际落盘的拼写为准。
    if recorded != repo_key(&repos, key)? {
        return Err(format!("记录的 repo 与仓库目录 {} 不一致", dir.display()));
    }
    Ok(dir)
}

/// 回填沿用读取时的仓库键与编号校验，并保留核验过的原文供原子替换前复核。
fn previous_pr(root: &Path, path: &Path) -> Result<Option<(String, PrSyncRecord)>, String> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("无法核对 {}，{err}", path.display())),
        Ok(meta) if !meta.is_file() => return Err(format!("{} 不是普通 PR 文件", path.display())),
        Ok(_) => {}
    }
    let content = fs::read_to_string(path)
        .map_err(|err| format!("无法读取原 PR 记录 {}，{err}", path.display()))?;
    let repos = repos_dir(root);
    let record = parse_pr_source(&mut ReadLayout::new(&repos), path, &content)
        .map_err(|err| format!("无法确认原记录的 repo 和 pr_number，拒绝替换。{err}"))?;
    Ok(Some((content, record)))
}

/// 将 PR 逐提交映射记录写入 `data/v1/repos/<repo>/prs/<thousand-bucket>/pr-<n>.json`。
pub fn write_pr_sync_file(
    data_repo_root: &Path,
    repo_name: &str,
    record: &PrSyncRecord,
) -> Result<PathBuf, String> {
    sync_pr_with_rewrites(data_repo_root, repo_name, record, &[], |_| {
        Ok(record.commit_rewrites.clone())
    })
    .map(|(path, _)| path)
}

/// Verify against the record being replaced, even when this checkout
/// cannot currently project all of its links. Only an explicit full path
/// in `drop_rewrites` can retire evidence recorded on the wrong PR.
pub fn sync_pr_with_rewrites(
    data_repo_root: &Path,
    repo_name: &str,
    record: &PrSyncRecord,
    drop_rewrites: &[String],
    verify: impl FnOnce(&[CommitRewrite]) -> Result<Vec<CommitRewrite>, String>,
) -> Result<(PathBuf, Option<RewriteSummary>), String> {
    let dir = record_dir(data_repo_root, repo_name, &record.repo)?;
    let prs = Section::Prs.dir(data_repo_root, &dir)?;
    let path = pr_file_path(&prs, record.pr_number);
    check_record_destination(data_repo_root, &path)?;
    let _guard = metadata_lock(data_repo_root, &dir)?;
    let previous = previous_pr(data_repo_root, &path)?;
    let original = previous.as_ref().map(|(text, _)| text.as_str());
    let prior = previous.as_ref().map(|(_, pr)| pr);
    let mut record = record.clone();
    let verified = rewrites::prepare(prior, &mut record, drop_rewrites, verify)?;
    let links = TelemetryDb::preview_rewrite_links(&dir, &record)?;
    if let Some(summary) = &links {
        rewrites::check_projection(prior, &record, &verified, summary)?;
    }
    crate::store::links::check_pr(data_repo_root, &dir, &record, original)
        .map_err(str::to_owned)?;
    let text = serde_json::to_string_pretty(&record)
        .map_err(|err| format!("序列化 PR 记录失败: {err}"))?;
    replace_verified(
        &path,
        format!("{text}\n").as_bytes(),
        original.map(str::as_bytes),
    )?;
    Ok((path, links))
}

/// 将无 PR 工作项闭环记录写入 `data/v1/repos/<repo>/tasks/<thousand-bucket>/task-<n>.json`。
pub fn write_task_closure_file(
    data_repo_root: &Path,
    repo_name: &str,
    issue_number: u64,
    record: &TaskClosureRecord,
) -> Result<PathBuf, String> {
    let bucket = thousand_bucket(issue_number);
    let repo = record_dir(data_repo_root, repo_name, &record.repo)?;
    let dir = Section::Tasks.dir(data_repo_root, &repo)?.join(bucket);
    let path = dir.join(format!("task-{issue_number}.json"));
    check_record_destination(data_repo_root, &path)?;
    fs::create_dir_all(&dir).map_err(|err| format!("创建 tasks 目录失败: {err}"))?;
    let text = serde_json::to_string_pretty(record)
        .map_err(|err| format!("序列化 Task 记录失败: {err}"))?;
    fs::write(&path, format!("{text}\n")).map_err(|err| format!("写入 Task 记录失败: {err}"))?;
    Ok(path)
}
