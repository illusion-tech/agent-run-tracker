//! What the last import of each file and range left pending, per Run.
//!
//! An import into a Run that has not ended records, in the Git directory of
//! the worktree that ran it (`<git-dir>/art/pending/<run_id>.json`), what it
//! left pending for its reader, file and range, so that `art run end` checks
//! the declared outcome against what ART saw instead of what the caller
//! states. The record holds a local path and is never published; ending the
//! Run, or clearing its pointer, removes it.
//!
//! The record follows the Run's data in two steps, both taken while the
//! import holds the Run's write lock. Before the import commits, [`begin`]
//! marks its selection unconfirmed under a new generation; after the commit,
//! [`confirm`] stores the counts for that generation only. A failure in
//! between leaves the selection unconfirmed, which `art run end` never takes
//! as evidence. Each selection also keeps the digest of the file content it
//! was read from: reading the file at another content marks every other
//! selection of that file stale until it is imported again, since what was
//! the tail may no longer be. An import that finds, under the lock, that the
//! file changed after it read it calls [`supersede`] instead, which leaves
//! its selection stale unless the selection already holds the current
//! content, so an earlier read never replaces later evidence and never goes
//! unchecked.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fs_atomic::{ProcessLock, write_bytes_atomic};
use crate::run_id::validate_run_id;

/// The gap reason of a Run whose only uncollected units are the tail of its
/// session: in every file and range imported into it, everything the last
/// import left pending belongs to the last request of the file, such as the
/// request that ran the import in its own session. It qualifies
/// [`MISSING_RESPONSE_RECORDS`], which is always recorded with it.
pub const UNCOLLECTED_TAIL: &str = "uncollected_tail";

/// The gap reason of a Run that ended with pending units.
pub const MISSING_RESPONSE_RECORDS: &str = "missing_response_records";
/// A confirmed selection left tools unpublished. It does not identify
/// their attempts, so a different source's receipt cannot discharge it.
pub const PENDING_TOOL_RESULT: &str = "pending_tool_result";
pub const UNRESOLVED_TOOL_RESULTS: &str = "unresolved_tool_results";

/// One file and range of one reader.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Selection {
    /// The reader, as `art ingest` names it.
    pub adapter: String,
    /// The file, as the import resolved it on this machine.
    pub file: String,
    /// The `--source-anchor` the import named, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_anchor: Option<String>,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
}

/// Whether a recorded selection is evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// The import committed and its counts are stored.
    Confirmed,
    /// The import began and its counts were never stored.
    Unconfirmed,
    /// A later import read the same file at another content.
    Stale,
}

/// What one import of one selection left pending.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPending {
    #[serde(flatten)]
    pub selection: Selection,
    /// SHA-256 of the file content the import read.
    pub snapshot: String,
    /// The producer the import wrote its records as, so that a later import
    /// of the selection (`art run finalize`) writes the same records.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub producer_id: Option<String>,
    /// The length in bytes of the content `snapshot` is the SHA-256 of, so
    /// that a later reader can check that the file still begins with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_len: Option<u64>,
    /// The mark of the import that wrote this entry; only its confirmation
    /// stores counts.
    pub generation: u64,
    pub evidence: Evidence,
    pub pending_requests: usize,
    pub pending_tools: usize,
    /// Whether everything pending belongs to the last request of the file.
    pub tail_only: bool,
}

impl ImportPending {
    #[must_use]
    pub const fn has_pending(&self) -> bool {
        self.pending_requests > 0 || self.pending_tools > 0
    }

    /// Whether the selection may hold uncollected units: it has pending
    /// units, or no confirmed counts.
    #[must_use]
    pub fn open(&self) -> bool {
        self.evidence != Evidence::Confirmed || self.has_pending()
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    /// The generation of the next mark.
    next_generation: u64,
    imports: Vec<ImportPending>,
}

impl State {
    /// Mark stale every entry of `adapter` and `file` read at a content other
    /// than `snapshot`, except `keep`.
    fn stale_except(
        &mut self,
        adapter: &str,
        file: &str,
        snapshot: &str,
        keep: Option<&Selection>,
    ) {
        for known in &mut self.imports {
            if known.selection.adapter == adapter
                && known.selection.file == file
                && Some(&known.selection) != keep
                && known.snapshot != snapshot
            {
                known.evidence = Evidence::Stale;
            }
        }
    }
}

/// What the recorded imports of a Run say about its pending units.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TailCheck {
    /// This worktree recorded no import into the Run.
    Unrecorded,
    /// This many selections are unconfirmed or stale.
    Unconfirmed(usize),
    /// No selection left anything pending.
    NothingPending,
    /// Everything pending is the tail of its file.
    Tail,
    /// This many selections left pending units outside the tail.
    NotTail(usize),
}

impl TailCheck {
    #[must_use]
    pub fn of(imports: &[ImportPending]) -> Self {
        if imports.is_empty() {
            return Self::Unrecorded;
        }
        let unconfirmed = imports
            .iter()
            .filter(|import| import.evidence != Evidence::Confirmed)
            .count();
        if unconfirmed > 0 {
            return Self::Unconfirmed(unconfirmed);
        }
        let pending = imports.iter().filter(|import| import.has_pending());
        let outside = pending.clone().filter(|import| !import.tail_only).count();
        if outside > 0 {
            Self::NotTail(outside)
        } else if pending.count() == 0 {
            Self::NothingPending
        } else {
            Self::Tail
        }
    }
}

/// Whether a gap reason list names `reason`.
#[must_use]
pub fn names(gap_reason: Option<&str>, reason: &str) -> bool {
    gap_reason.is_some_and(|reasons| reasons.split(',').any(|known| known.trim() == reason))
}

/// Whether a gap reason list names [`UNCOLLECTED_TAIL`].
#[must_use]
pub fn names_uncollected_tail(gap_reason: Option<&str>) -> bool {
    names(gap_reason, UNCOLLECTED_TAIL)
}

fn dir(git_dir: &Path) -> PathBuf {
    git_dir.join("art").join("pending")
}

fn path(git_dir: &Path, run_id: &str) -> Result<PathBuf, String> {
    validate_run_id(run_id)?;
    Ok(dir(git_dir).join(format!("{run_id}.json")))
}

pub(crate) const LOCK_BUSY: &str = "另一进程正在写 Run ";

/// The lock of a Run's record, held while the record is read and changed.
///
/// # Errors
/// Returns an invalid Run ID, or a lock that another writer holds.
pub fn lock(git_dir: &Path, run_id: &str) -> Result<ProcessLock, String> {
    validate_run_id(run_id)?;
    ProcessLock::try_acquire(
        &dir(git_dir).join(format!("{run_id}.lock")),
        &format!("{LOCK_BUSY}{run_id} 的未完成记录"),
    )
}

fn read(path: &Path) -> Result<Option<State>, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map(Some)
            .map_err(|err| format!("读取未完成记录 {} 失败: {err}", path.display())),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("读取未完成记录 {} 失败: {err}", path.display())),
    }
}

fn write(path: &Path, state: &State) -> Result<(), String> {
    let text = serde_json::to_string_pretty(state)
        .map_err(|err| format!("序列化未完成记录失败: {err}"))?;
    write_bytes_atomic(path, format!("{text}\n").as_bytes())
}

/// The recorded imports of a Run, in the order they were first recorded.
/// Take [`lock`] first when the answer decides a write.
///
/// # Errors
/// Returns an invalid Run ID, or a record that cannot be read.
pub fn load(git_dir: &Path, run_id: &str) -> Result<Vec<ImportPending>, String> {
    Ok(read(&path(git_dir, run_id)?)?.unwrap_or_default().imports)
}

/// Before an import commits, with the Run's write lock held and `snapshot`
/// checked to be the file's content under it: mark its selection
/// unconfirmed at `snapshot` under a new generation, which it returns, and
/// every other selection of the same reader and file read at another content
/// stale.
///
/// # Errors
/// Returns an invalid Run ID, a held lock or a failed write; the import must
/// not commit then.
pub fn begin(
    git_dir: &Path,
    run_id: &str,
    selection: &Selection,
    (snapshot, snapshot_len): (&str, u64),
    producer_id: &str,
) -> Result<u64, String> {
    let target = path(git_dir, run_id)?;
    let _lock = lock(git_dir, run_id)?;
    let mut state = read(&target)?.unwrap_or_default();
    state.stale_except(
        &selection.adapter,
        &selection.file,
        snapshot,
        Some(selection),
    );
    let generation = state.next_generation;
    state.next_generation += 1;
    let marker = ImportPending {
        selection: selection.clone(),
        snapshot: snapshot.to_owned(),
        producer_id: Some(producer_id.to_owned()),
        snapshot_len: Some(snapshot_len),
        generation,
        evidence: Evidence::Unconfirmed,
        pending_requests: 0,
        pending_tools: 0,
        tail_only: false,
    };
    match state
        .imports
        .iter_mut()
        .find(|known| known.selection == *selection)
    {
        Some(known) => *known = marker,
        None => state.imports.push(marker),
    }
    write(&target, &state)?;
    Ok(generation)
}

/// Before an import commits, with the Run's write lock held, when the file
/// no longer holds the content `read` that the import read: mark stale every
/// selection of the same reader and file read at a content other than
/// `current`, the content under the lock, and record the import's own
/// selection as stale when it has no entry yet. An entry of the selection
/// that already holds `current` stays as it is: it is newer than this read.
///
/// # Errors
/// Returns an invalid Run ID, a held lock or a failed write; the import must
/// not commit then.
pub fn supersede(
    git_dir: &Path,
    run_id: &str,
    selection: &Selection,
    ((read_snapshot, read_len), current): ((&str, u64), &str),
    producer_id: &str,
) -> Result<(), String> {
    let target = path(git_dir, run_id)?;
    let _lock = lock(git_dir, run_id)?;
    let mut state = read(&target)?.unwrap_or_default();
    state.stale_except(&selection.adapter, &selection.file, current, None);
    if !state
        .imports
        .iter()
        .any(|known| known.selection == *selection)
    {
        let generation = state.next_generation;
        state.next_generation += 1;
        state.imports.push(ImportPending {
            selection: selection.clone(),
            snapshot: read_snapshot.to_owned(),
            producer_id: Some(producer_id.to_owned()),
            snapshot_len: Some(read_len),
            generation,
            evidence: Evidence::Stale,
            pending_requests: 0,
            pending_tools: 0,
            tail_only: false,
        });
    }
    write(&target, &state)
}

/// After an import commits, with the Run's write lock still held: store its
/// counts, when the selection still holds the mark of `generation` that
/// [`begin`] returned and nothing has removed the record since, such as the
/// end of the Run. Returns whether it stored them.
///
/// # Errors
/// Returns an invalid Run ID, a held lock or a failed write; the selection
/// stays unconfirmed then.
pub fn confirm(
    git_dir: &Path,
    run_id: &str,
    selection: &Selection,
    generation: u64,
    (pending_requests, pending_tools, tail_only): (usize, usize, bool),
) -> Result<bool, String> {
    let target = path(git_dir, run_id)?;
    let _lock = lock(git_dir, run_id)?;
    let Some(mut state) = read(&target)? else {
        return Ok(false);
    };
    let Some(known) = state.imports.iter_mut().find(|known| {
        known.selection == *selection
            && known.generation == generation
            && known.evidence == Evidence::Unconfirmed
    }) else {
        return Ok(false);
    };
    known.evidence = Evidence::Confirmed;
    known.pending_requests = pending_requests;
    known.pending_tools = pending_tools;
    known.tail_only = tail_only;
    write(&target, &state)?;
    Ok(true)
}

/// Remove the record of a Run. Take [`lock`] first.
///
/// # Errors
/// Returns an invalid Run ID or a file that cannot be removed.
pub fn remove(git_dir: &Path, run_id: &str) -> Result<(), String> {
    let target = path(git_dir, run_id)?;
    match fs::remove_file(&target) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("删除未完成记录 {} 失败: {err}", target.display())),
    }
}

/// Whether this worktree holds a record of the Run, without taking its lock.
///
/// # Errors
/// Returns an invalid Run ID.
pub fn exists(git_dir: &Path, run_id: &str) -> Result<bool, String> {
    Ok(path(git_dir, run_id)?.exists())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "run_01ma8ffy0asf7nsv8z70f0tjcz";

    fn selection(file: &str, until: Option<i64>) -> Selection {
        Selection {
            adapter: "claude-code".into(),
            file: file.into(),
            source_anchor: None,
            since_ms: Some(1),
            until_ms: until,
        }
    }

    fn import(
        file: &str,
        until: Option<i64>,
        pending: (usize, usize),
        tail: bool,
    ) -> ImportPending {
        ImportPending {
            selection: selection(file, until),
            snapshot: "s".into(),
            producer_id: None,
            snapshot_len: None,
            generation: 0,
            evidence: Evidence::Confirmed,
            pending_requests: pending.0,
            pending_tools: pending.1,
            tail_only: tail,
        }
    }

    fn git_dir(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("art-pending-{name}-{}", std::process::id()))
    }

    #[test]
    fn the_check_follows_every_recorded_file_and_range() {
        assert_eq!(TailCheck::of(&[]), TailCheck::Unrecorded);
        let done = import("a", None, (0, 0), false);
        assert_eq!(
            TailCheck::of(std::slice::from_ref(&done)),
            TailCheck::NothingPending
        );
        let tail = import("a", None, (1, 2), true);
        let side = import("b", None, (0, 0), false);
        assert_eq!(TailCheck::of(&[tail.clone(), side]), TailCheck::Tail);
        let middle = import("a", Some(5), (0, 1), false);
        assert_eq!(
            TailCheck::of(&[tail.clone(), middle]),
            TailCheck::NotTail(1)
        );
        let mut stale = done;
        stale.evidence = Evidence::Stale;
        assert_eq!(TailCheck::of(&[tail, stale]), TailCheck::Unconfirmed(1));
    }

    #[test]
    fn only_the_mark_of_the_same_import_is_confirmed() {
        let dir = git_dir("confirm");
        let whole = selection("a", None);
        let first = begin(&dir, RUN, &whole, ("s1", 1), "p").unwrap();
        // A failure after the commit leaves the selection unconfirmed.
        assert_eq!(
            TailCheck::of(&load(&dir, RUN).unwrap()),
            TailCheck::Unconfirmed(1)
        );
        // A second import of the same bytes and range marks it again, as a
        // finalizing import may, with other counts.
        let second = begin(&dir, RUN, &whole, ("s1", 1), "p").unwrap();
        assert_ne!(first, second);
        // The first import's late confirmation does not claim the mark.
        assert!(!confirm(&dir, RUN, &whole, first, (0, 0, false)).unwrap());
        assert_eq!(
            TailCheck::of(&load(&dir, RUN).unwrap()),
            TailCheck::Unconfirmed(1)
        );
        assert!(confirm(&dir, RUN, &whole, second, (1, 0, true)).unwrap());
        assert_eq!(TailCheck::of(&load(&dir, RUN).unwrap()), TailCheck::Tail);
        // A confirmed mark is not confirmed again.
        assert!(!confirm(&dir, RUN, &whole, second, (0, 0, false)).unwrap());
        // Once the record is removed, a late confirmation writes nothing.
        remove(&dir, RUN).unwrap();
        assert!(!confirm(&dir, RUN, &whole, second, (1, 0, true)).unwrap());
        assert!(!exists(&dir, RUN).unwrap());
        remove(&dir, RUN).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn another_content_of_the_file_makes_other_ranges_stale() {
        let dir = git_dir("stale");
        let whole = selection("a", None);
        let early = selection("a", Some(9));
        let other = selection("b", None);
        for (sel, snapshot) in [(&whole, "s1"), (&other, "t1")] {
            let generation = begin(&dir, RUN, sel, (snapshot, 1), "p").unwrap();
            confirm(&dir, RUN, sel, generation, (1, 0, true)).unwrap();
        }
        // The file grew: the early range reads it at s2.
        let generation = begin(&dir, RUN, &early, ("s2", 1), "p").unwrap();
        confirm(&dir, RUN, &early, generation, (0, 0, false)).unwrap();
        let evidence = |sel: &Selection| {
            load(&dir, RUN)
                .unwrap()
                .into_iter()
                .find(|known| known.selection == *sel)
                .unwrap()
                .evidence
        };
        assert_eq!(evidence(&whole), Evidence::Stale);
        assert_eq!(evidence(&other), Evidence::Confirmed);
        assert_eq!(
            TailCheck::of(&load(&dir, RUN).unwrap()),
            TailCheck::Unconfirmed(1)
        );
        // Importing the whole range again at s2 confirms it; the early range
        // read the same content and stays.
        let generation = begin(&dir, RUN, &whole, ("s2", 1), "p").unwrap();
        confirm(&dir, RUN, &whole, generation, (1, 0, true)).unwrap();
        assert_eq!(evidence(&early), Evidence::Confirmed);
        assert_eq!(TailCheck::of(&load(&dir, RUN).unwrap()), TailCheck::Tail);
        remove(&dir, RUN).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_earlier_read_never_replaces_later_evidence() {
        let dir = git_dir("supersede");
        let whole = selection("a", None);
        let early = selection("a", Some(9));
        let generation = begin(&dir, RUN, &whole, ("s1", 1), "p").unwrap();
        confirm(&dir, RUN, &whole, generation, (1, 0, true)).unwrap();
        let generation = begin(&dir, RUN, &early, ("s2", 1), "p").unwrap();
        confirm(&dir, RUN, &early, generation, (0, 0, false)).unwrap();
        let entries = || load(&dir, RUN).unwrap();
        // An import of the whole range that read s1 commits after the file
        // moved on to s2: it leaves the s2 evidence as it was, while the s1
        // entry stays stale.
        supersede(&dir, RUN, &whole, (("s1", 1), "s2"), "p").unwrap();
        let after = entries();
        let whole_entry = after.iter().find(|known| known.selection == whole).unwrap();
        assert_eq!(
            (whole_entry.snapshot.as_str(), whole_entry.evidence),
            ("s1", Evidence::Stale)
        );
        let early_entry = after.iter().find(|known| known.selection == early).unwrap();
        assert_eq!(early_entry.evidence, Evidence::Confirmed);
        // An import of the early range that read s1 finds its own entry at
        // s2, newer than its read, and leaves it.
        supersede(&dir, RUN, &early, (("s1", 1), "s2"), "p").unwrap();
        let early_entry = entries()
            .into_iter()
            .find(|known| known.selection == early)
            .unwrap();
        assert_eq!(
            (early_entry.snapshot.as_str(), early_entry.evidence),
            ("s2", Evidence::Confirmed)
        );
        // Content seen under the lock that is newer still makes s2 stale.
        supersede(&dir, RUN, &early, (("s2", 1), "s3"), "p").unwrap();
        assert_eq!(TailCheck::of(&entries()), TailCheck::Unconfirmed(2));
        remove(&dir, RUN).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_moved_read_of_a_new_selection_is_left_for_recheck() {
        let dir = git_dir("moved");
        let whole = selection("a", None);
        let other = selection("b", None);
        // No record yet: the first import of the Run finds its file moved on.
        supersede(&dir, RUN, &whole, (("s1", 1), "s2"), "p").unwrap();
        let entries = load(&dir, RUN).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(
            (&entries[0].selection, entries[0].evidence),
            (&whole, Evidence::Stale)
        );
        assert_eq!(TailCheck::of(&entries), TailCheck::Unconfirmed(1));
        assert!(entries[0].open());
        remove(&dir, RUN).unwrap();
        // Another file holds tail evidence; a range not recorded yet moves.
        let generation = begin(&dir, RUN, &other, ("t1", 1), "p").unwrap();
        confirm(&dir, RUN, &other, generation, (1, 0, true)).unwrap();
        assert_eq!(TailCheck::of(&load(&dir, RUN).unwrap()), TailCheck::Tail);
        supersede(&dir, RUN, &whole, (("s1", 1), "s2"), "p").unwrap();
        assert_eq!(
            TailCheck::of(&load(&dir, RUN).unwrap()),
            TailCheck::Unconfirmed(1)
        );
        // Importing it again at the current content clears the way.
        let generation = begin(&dir, RUN, &whole, ("s2", 1), "p").unwrap();
        confirm(&dir, RUN, &whole, generation, (0, 0, false)).unwrap();
        assert_eq!(TailCheck::of(&load(&dir, RUN).unwrap()), TailCheck::Tail);
        remove(&dir, RUN).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn only_the_reason_itself_is_named() {
        assert!(names_uncollected_tail(Some("uncollected_tail")));
        assert!(names_uncollected_tail(Some(
            "missing_response_records, uncollected_tail"
        )));
        assert!(!names_uncollected_tail(Some("uncollected_tail_x")));
        assert!(!names_uncollected_tail(None));
        assert!(names(
            Some("uncollected_tail,missing_response_records"),
            MISSING_RESPONSE_RECORDS
        ));
    }
}
