//! What the last import of each file and range left pending, per Run.
//!
//! An import that reports pending units records them in the Git directory of
//! the worktree that ran it (`<git-dir>/art/pending/<run_id>.json`), keyed by
//! reader, file and range, so that `art run end` can check a declared
//! [`UNCOLLECTED_TAIL`] against what ART saw instead of what the caller
//! states. The file holds a local path and is never published; ending the
//! Run removes it.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fs_atomic::{SingleWriterLock, write_bytes_atomic};
use crate::run_id::validate_run_id;

/// The gap reason of a Run whose only uncollected units are the tail of its
/// session: in every file and range imported into it, everything the last
/// import left pending belongs to the last request of the file, such as the
/// request that ran the import in its own session.
pub const UNCOLLECTED_TAIL: &str = "uncollected_tail";

/// What one import of one file and range left pending.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPending {
    /// The reader, as `art ingest` names it.
    pub adapter: String,
    /// The file, as the import resolved it on this machine.
    pub file: String,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    pub pending_requests: usize,
    pub pending_tools: usize,
    /// Whether everything pending belongs to the last request of the file.
    pub tail_only: bool,
}

impl ImportPending {
    fn same_selection(&self, other: &Self) -> bool {
        self.adapter == other.adapter
            && self.file == other.file
            && self.since_ms == other.since_ms
            && self.until_ms == other.until_ms
    }

    #[must_use]
    pub const fn has_pending(&self) -> bool {
        self.pending_requests > 0 || self.pending_tools > 0
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct State {
    imports: Vec<ImportPending>,
}

/// What the recorded imports of a Run say about [`UNCOLLECTED_TAIL`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TailCheck {
    /// This worktree recorded no import into the Run.
    Unrecorded,
    /// No recorded import left anything pending.
    NothingPending,
    /// Everything pending is the tail of its file.
    Tail,
    /// This many files or ranges left pending units outside the tail.
    NotTail(usize),
}

impl TailCheck {
    #[must_use]
    pub fn of(imports: &[ImportPending]) -> Self {
        if imports.is_empty() {
            return Self::Unrecorded;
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

/// Whether a gap reason list names [`UNCOLLECTED_TAIL`].
#[must_use]
pub fn names_uncollected_tail(gap_reason: Option<&str>) -> bool {
    gap_reason.is_some_and(|reasons| {
        reasons
            .split(',')
            .any(|reason| reason.trim() == UNCOLLECTED_TAIL)
    })
}

fn path(git_dir: &Path, run_id: &str) -> Result<PathBuf, String> {
    validate_run_id(run_id)?;
    Ok(git_dir
        .join("art")
        .join("pending")
        .join(format!("{run_id}.json")))
}

fn lock_path(git_dir: &Path) -> PathBuf {
    git_dir.join("art").join("pending").join(".lock")
}

fn read(path: &Path) -> Result<State, String> {
    match fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .map_err(|err| format!("读取未完成记录 {} 失败: {err}", path.display())),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(State::default()),
        Err(err) => Err(format!("读取未完成记录 {} 失败: {err}", path.display())),
    }
}

/// The recorded imports of a Run, in the order they were first recorded.
///
/// # Errors
/// Returns an invalid Run ID, or a record that cannot be read.
pub fn load(git_dir: &Path, run_id: &str) -> Result<Vec<ImportPending>, String> {
    Ok(read(&path(git_dir, run_id)?)?.imports)
}

/// Record what an import left pending, replacing the earlier record of the
/// same reader, file and range.
///
/// # Errors
/// Returns an invalid Run ID, a held lock or a failed write.
pub fn record(git_dir: &Path, run_id: &str, import: ImportPending) -> Result<(), String> {
    let target = path(git_dir, run_id)?;
    let _lock = SingleWriterLock::acquire(&lock_path(git_dir))?;
    let mut state = read(&target)?;
    match state
        .imports
        .iter_mut()
        .find(|known| known.same_selection(&import))
    {
        Some(known) => *known = import,
        None => state.imports.push(import),
    }
    let text = serde_json::to_string_pretty(&state)
        .map_err(|err| format!("序列化未完成记录失败: {err}"))?;
    write_bytes_atomic(&target, format!("{text}\n").as_bytes())
}

/// Remove the records of a Run that has ended.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn import(
        file: &str,
        until: Option<i64>,
        pending: (usize, usize),
        tail: bool,
    ) -> ImportPending {
        ImportPending {
            adapter: "claude-code".into(),
            file: file.into(),
            since_ms: Some(1),
            until_ms: until,
            pending_requests: pending.0,
            pending_tools: pending.1,
            tail_only: tail,
        }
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
        assert_eq!(TailCheck::of(&[tail, middle]), TailCheck::NotTail(1));
    }

    #[test]
    fn a_later_import_of_the_same_selection_replaces_the_record() {
        let git_dir = std::env::temp_dir().join(format!("art-pending-{}", std::process::id()));
        let run = "run_01ma8ffy0asf7nsv8z70f0tjcz";
        record(&git_dir, run, import("a", None, (1, 0), false)).unwrap();
        record(&git_dir, run, import("a", Some(9), (0, 1), true)).unwrap();
        record(&git_dir, run, import("a", None, (0, 0), false)).unwrap();
        let saved = load(&git_dir, run).unwrap();
        assert_eq!(
            saved,
            vec![
                import("a", None, (0, 0), false),
                import("a", Some(9), (0, 1), true)
            ]
        );
        remove(&git_dir, run).unwrap();
        assert!(load(&git_dir, run).unwrap().is_empty());
        remove(&git_dir, run).unwrap();
        let _ = fs::remove_dir_all(&git_dir);
    }

    #[test]
    fn only_the_reason_itself_names_the_tail() {
        assert!(names_uncollected_tail(Some("uncollected_tail")));
        assert!(names_uncollected_tail(Some(
            "missing_usage, uncollected_tail"
        )));
        assert!(!names_uncollected_tail(Some("uncollected_tail_x")));
        assert!(!names_uncollected_tail(None));
    }
}
