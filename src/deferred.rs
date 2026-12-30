//! Runs whose end waits until their session stops writing (`art run defer`).
//!
//! A Run that imports its own session cannot end while the session runs: the
//! request that runs the import is still in flight. `art run defer` writes
//! what the Run needs to be closed later, and `art run finalize` imports every
//! recorded file and range again with `--finalize` once the session has
//! stopped, then ends the Run.
//!
//! The record lives in the common directory of the repository
//! (`<git-common-dir>/art/deferred/<run_id>.json`), so every worktree of the
//! repository reads it and it outlives the worktree that wrote it. It holds
//! local paths and is never published.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::fs_atomic::{ProcessLock, write_bytes_atomic};
use crate::pending_state::Selection;
use crate::run_id::validate_run_id;
use crate::schema::RunStatus;

/// The version of the record format.
pub const SCHEMA_VERSION: u32 = 1;

/// How long a Run may stay without an end before `art report doctor` lists
/// it: a day.
pub const OPEN_RUN_AFTER_MS: i64 = 24 * 60 * 60 * 1000;

/// What `art run finalize` needs to close a Run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Deferred {
    pub schema_version: u32,
    pub run_id: String,
    /// The business repository key and month of the Run file.
    pub repo: String,
    pub year_month: String,
    /// The data repository root the Run file lives in, on this machine.
    pub data_repo: PathBuf,
    pub deferred_at_ms: i64,
    /// How the Run ends; `art run finalize` decides its completeness.
    pub status: RunStatus,
    /// Gap reasons declared when deferring, kept in the end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known_wait_ms: Option<u64>,
    /// Where the Run's work ends: no recorded range reaches past it.
    pub until_ms: i64,
    /// Every file and range to import again, each with its upper bound.
    pub imports: Vec<DeferredImport>,
}

/// One file and range of a deferred Run, with what binds it to the source
/// the Run imported.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DeferredImport {
    pub selection: Selection,
    /// The producer of the original import, so the import again writes the
    /// same records.
    pub producer_id: String,
    /// The length and SHA-256 of the file when the Run was deferred. The
    /// file may only grow after it: `finalize` refuses one whose first
    /// `source_len` bytes differ, such as a replaced or truncated file.
    pub source_len: u64,
    pub source_sha256: String,
    /// The upper bounds the range had when it was imported, `null` for
    /// none, before the deferral closed it at the cutoff: imports of the
    /// same file with other bounds can close to the same range, and
    /// `finalize` names each range its proofs replace. Absent in a record
    /// of an earlier release, read as one open range.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_until_ms: Vec<Option<i64>>,
}

fn dir(common_dir: &Path) -> PathBuf {
    common_dir.join("art").join("deferred")
}

/// The path of a Run's record.
///
/// # Errors
/// Returns an invalid Run ID.
pub fn path(common_dir: &Path, run_id: &str) -> Result<PathBuf, String> {
    validate_run_id(run_id)?;
    Ok(dir(common_dir).join(format!("{run_id}.json")))
}

pub(crate) const LOCK_BUSY: &str = "另一进程正在推迟、收尾或结束 Run ";

/// The lock of a Run's record, held while the Run is deferred, closed or
/// ended. It fails at once when another process holds it, and the operating
/// system releases it when its holder exits, even after a crash.
///
/// # Errors
/// Returns an invalid Run ID, or a lock that another process holds.
pub fn lock(common_dir: &Path, run_id: &str) -> Result<ProcessLock, String> {
    validate_run_id(run_id)?;
    ProcessLock::try_acquire(
        &dir(common_dir).join(format!("{run_id}.lock")),
        &format!("{LOCK_BUSY}{run_id}"),
    )
}

/// Whether a Run has a record, damaged or not.
///
/// # Errors
/// Returns an invalid Run ID.
pub fn exists(common_dir: &Path, run_id: &str) -> Result<bool, String> {
    Ok(path(common_dir, run_id)?.exists())
}

fn parse(path: &Path, run_id: &str, text: &str) -> Result<Deferred, String> {
    let record: Deferred =
        serde_json::from_str(text).map_err(|err| format!("{} 无法解析: {err}", path.display()))?;
    if record.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "{} 的 schema_version {} 不受支持",
            path.display(),
            record.schema_version
        ));
    }
    if record.run_id != run_id {
        return Err(format!(
            "{} 记录的 Run 是 {}，与文件名不符",
            path.display(),
            record.run_id
        ));
    }
    validate_run_id(&record.run_id)?;
    if record.imports.is_empty() {
        return Err(format!("{} 没有记录任何文件与区间", path.display()));
    }
    // `defer` closes every range at the cutoff or earlier.
    for import in &record.imports {
        let selection = &import.selection;
        let closed = selection.until_ms.is_some_and(|until| {
            until <= record.until_ms && selection.since_ms.is_none_or(|since| since <= until)
        });
        if !closed {
            return Err(format!(
                "{} 中 {} 的区间 {:?}..{:?} 没有在截点 {} 内闭合",
                path.display(),
                selection.file,
                selection.since_ms,
                selection.until_ms,
                record.until_ms
            ));
        }
    }
    Ok(record)
}

/// The record of a Run, or `None` when there is none.
///
/// # Errors
/// Returns an invalid Run ID, or a record that cannot be read, is damaged or
/// names another Run.
pub fn load(common_dir: &Path, run_id: &str) -> Result<Option<Deferred>, String> {
    let path = path(common_dir, run_id)?;
    match fs::read_to_string(&path) {
        Ok(text) => parse(&path, run_id, &text).map(Some),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("读取 {} 失败: {err}", path.display())),
    }
}

/// Write a Run's record, replacing an earlier one. Take [`lock`] first.
///
/// # Errors
/// Returns an invalid Run ID or a failed write.
pub fn save(common_dir: &Path, record: &Deferred) -> Result<PathBuf, String> {
    let path = path(common_dir, &record.run_id)?;
    let text = serde_json::to_string_pretty(record)
        .map_err(|err| format!("序列化待收尾记录失败: {err}"))?;
    write_bytes_atomic(&path, format!("{text}\n").as_bytes())?;
    Ok(path)
}

/// Remove a Run's record, if any.
///
/// # Errors
/// Returns an invalid Run ID or a file that cannot be removed.
pub fn remove(common_dir: &Path, run_id: &str) -> Result<(), String> {
    let path = path(common_dir, run_id)?;
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(()),
        Err(err) => Err(format!("删除 {} 失败: {err}", path.display())),
    }
}

/// One entry of [`list`].
#[derive(Debug)]
pub enum Entry {
    Deferred(Deferred),
    /// A file named like a record that cannot be read as one.
    Damaged {
        file: String,
        reason: String,
    },
}

/// Every record of the repository, ordered by file name.
///
/// # Errors
/// Returns a directory that exists and cannot be read.
pub fn list(common_dir: &Path) -> Result<Vec<Entry>, String> {
    list_entries(common_dir, false)
}

/// List local receipts without following links to arbitrary source files.
///
/// # Errors
/// The metadata directories must be readable ordinary directories when present.
pub fn list_local(common_dir: &Path) -> Result<Vec<Entry>, String> {
    for path in [common_dir.join("art"), dir(common_dir)] {
        match path.symlink_metadata() {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Ok(meta) if meta.is_dir() => {}
            _ => return Err("deferred_unverified".into()),
        }
    }
    list_entries(common_dir, true)
}

fn list_entries(common_dir: &Path, regular_only: bool) -> Result<Vec<Entry>, String> {
    let dir = dir(common_dir);
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(format!("读取 {} 失败: {err}", dir.display())),
    };
    let mut names = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|err| format!("读取 {} 失败: {err}", dir.display()))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(run_id) = name.strip_suffix(".json") {
            names.push((name.clone(), run_id.to_owned()));
        }
    }
    names.sort();
    Ok(names
        .into_iter()
        .map(|(file, run_id)| {
            let path = dir.join(&file);
            let read = validate_run_id(&run_id).and_then(|()| {
                if regular_only && !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
                    return Err("deferred_unverified".into());
                }
                fs::read_to_string(&path)
                    .map_err(|err| format!("读取 {} 失败: {err}", path.display()))
                    .and_then(|text| parse(&path, &run_id, &text))
            });
            match read {
                Ok(record) => Entry::Deferred(record),
                Err(reason) => Entry::Damaged { file, reason },
            }
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUN: &str = "run_01ma8ffy0asf7nsv8z70f0tjcz";

    fn record() -> Deferred {
        Deferred {
            schema_version: SCHEMA_VERSION,
            run_id: RUN.into(),
            repo: "demo".into(),
            year_month: "2026-12".into(),
            data_repo: PathBuf::from("data"),
            deferred_at_ms: 10,
            status: RunStatus::Succeeded,
            gap_reason: None,
            known_wait_ms: None,
            until_ms: 10,
            imports: vec![DeferredImport {
                selection: Selection {
                    adapter: "claude-code".into(),
                    file: "a".into(),
                    source_anchor: None,
                    since_ms: Some(1),
                    until_ms: Some(10),
                },
                producer_id: "prod_x".into(),
                source_len: 3,
                source_sha256: "s".into(),
                imported_until_ms: Vec::new(),
            }],
        }
    }

    fn common(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!("art-deferred-{name}-{}", std::process::id()))
    }

    #[test]
    fn a_record_reads_back_and_is_removed() {
        let dir = common("roundtrip");
        assert_eq!(load(&dir, RUN).unwrap(), None);
        let _lock = lock(&dir, RUN).unwrap();
        // Another writer cannot take the lock while it is held.
        assert!(lock(&dir, RUN).is_err());
        save(&dir, &record()).unwrap();
        assert_eq!(load(&dir, RUN).unwrap(), Some(record()));
        assert!(matches!(&list(&dir).unwrap()[..], [Entry::Deferred(r)] if *r == record()));
        remove(&dir, RUN).unwrap();
        assert_eq!(load(&dir, RUN).unwrap(), None);
        remove(&dir, RUN).unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_or_foreign_record_is_refused() {
        let dir = common("damaged");
        let path = path(&dir, RUN).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "{").unwrap();
        assert!(load(&dir, RUN).unwrap_err().contains("无法解析"));
        let mut other = record();
        other.run_id = "run_01ma8vcbf2rcxby4d6x7cas3mv".into();
        fs::write(&path, serde_json::to_string(&other).unwrap()).unwrap();
        assert!(load(&dir, RUN).unwrap_err().contains("与文件名不符"));
        let mut empty = record();
        empty.imports.clear();
        fs::write(&path, serde_json::to_string(&empty).unwrap()).unwrap();
        assert!(load(&dir, RUN).is_err());
        let mut future = record();
        future.schema_version = 2;
        fs::write(&path, serde_json::to_string(&future).unwrap()).unwrap();
        assert!(load(&dir, RUN).unwrap_err().contains("schema_version"));
        assert!(matches!(&list(&dir).unwrap()[..], [Entry::Damaged { .. }]));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_range_not_closed_at_the_cutoff_is_refused() {
        let dir = common("unclosed");
        let path = path(&dir, RUN).unwrap();
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        for (since, until) in [(Some(1), None), (Some(1), Some(11)), (Some(9), Some(8))] {
            let mut open = record();
            open.imports[0].selection.since_ms = since;
            open.imports[0].selection.until_ms = until;
            fs::write(&path, serde_json::to_string(&open).unwrap()).unwrap();
            assert!(
                load(&dir, RUN).unwrap_err().contains("没有在截点"),
                "{since:?}..{until:?}"
            );
        }
        let mut whole = record();
        whole.imports[0].selection.since_ms = None;
        fs::write(&path, serde_json::to_string(&whole).unwrap()).unwrap();
        assert_eq!(load(&dir, RUN).unwrap(), Some(whole));
        let _ = fs::remove_dir_all(&dir);
    }
}
