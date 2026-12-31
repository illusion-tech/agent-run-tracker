//! Reuse of a projection cache whose sources have not changed.
//!
//! A load reads every source again and replaces the whole projection. When
//! it commits, it also stores a stamp of what it read. A later query whose
//! sources still have that stamp takes the projection as it is.
//!
//! The stamp covers more than a load of one dataset reads: every file under
//! `data/v1`, because a counter or a draft can reach into another dataset,
//! the local draft receipts, the dataset key and the running program, whose
//! rules and registry decide what a record becomes. Files are compared by
//! the fingerprint of the ownership catalog. Whatever cannot be compared
//! that way gives no stamp, and the projection is loaded again.

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::{INVALID_CONTEXT, TelemetryDb, UNAVAILABLE_CONTEXT};
use crate::catalog::{Fingerprint, path_key};
use crate::layout::{data_root_of, repo_location};

/// `projection_state` key: the sources of the projection and its event count.
const SOURCES: &str = "sources";

/// A file changed this recently can change again without a new time stamp, on
/// a file system with coarse times. It is loaded, but not taken as settled.
const SETTLED_NS: i64 = if cfg!(test) { 0 } else { 2_000_000_000 };

/// What a load is about to read.
pub(super) struct Sources {
    digest: String,
    /// Whether every later change is certain to give another digest.
    settled: bool,
}

impl Sources {
    /// `None` when the sources cannot be compared without reading them.
    pub(super) fn of(repo_data_dir: &Path) -> Option<Self> {
        let now = i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()?
                .as_nanos(),
        )
        .ok()?;
        let (repos, key) = repo_location(repo_data_dir).ok()?;
        let root = data_root_of(repos)?;
        let data = fs::canonicalize(repos.parent()?).ok()?;

        let mut hash = Sha256::new();
        // A program built or installed again may project differently, even
        // under the same version.
        let program = File::open(std::env::current_exe().ok()?).ok()?;
        Fingerprint::of(&program).ok()?.hash(&mut hash);
        field(&mut hash, key.as_bytes());
        field(&mut hash, &path_key(&data));

        let mut newest = 0;
        walk(&data, &mut hash, &mut newest)?;
        // As the reader of the receipts does, accept only real directories.
        let local = root.join(".art");
        if local.is_symlink() {
            return None;
        }
        let drafts = local.join("drafts");
        match fs::symlink_metadata(&drafts) {
            Ok(_) => walk(&drafts, &mut hash, &mut newest)?,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {}
            Err(_) => return None,
        }
        Some(Self {
            digest: format!("{:x}", hash.finalize()),
            settled: newest < now.saturating_sub(SETTLED_NS),
        })
    }
}

/// Hash one field with its length, so that adjacent fields cannot shift.
fn field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

/// Hash the path and fingerprint of every file below `dir`. A link or a
/// special file gives `None`: its target can change without a trace here.
fn walk(dir: &Path, hash: &mut Sha256, newest: &mut i64) -> Option<()> {
    if !fs::symlink_metadata(dir).ok()?.is_dir() {
        return None;
    }
    let mut dirs = vec![dir.to_path_buf()];
    let mut files: Vec<PathBuf> = Vec::new();
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(&dir).ok()? {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                dirs.push(entry.path());
            } else if kind.is_file() {
                files.push(entry.path());
            } else {
                return None;
            }
        }
    }
    files.sort();
    hash.update((files.len() as u64).to_le_bytes());
    for path in files {
        let print = Fingerprint::of(&File::open(&path).ok()?).ok()?;
        field(hash, &path_key(path.strip_prefix(dir).ok()?));
        print.hash(hash);
        *newest = (*newest).max(print.changed_at_ns());
    }
    Some(())
}

impl TelemetryDb {
    /// Like [`load_repo_dir`](Self::load_repo_dir), but keep the projection
    /// of a cache file that an earlier load made from the same, unchanged
    /// sources. Returns the event count of the projection either way.
    ///
    /// # Errors
    /// As for a load. Sources that cannot be compared are loaded.
    pub fn refresh_repo_dir(&mut self, repo_data_dir: &Path) -> Result<usize, String> {
        // A database in memory starts empty: there is nothing to reuse.
        if self.conn.path().is_none_or(str::is_empty) {
            return self.load_repo_dir(repo_data_dir);
        }
        // Taken before the load reads anything: a source that changes during
        // the load no longer matches it.
        let sources = Sources::of(repo_data_dir);
        if let Some(sources) = &sources
            && let Some(count) = self.reusable(sources)
        {
            self.dirty_streams.clear();
            self.meter_context = Some(repo_location(repo_data_dir)?.0.to_path_buf());
            return Ok(count);
        }
        self.atomically(|db| {
            let count = db.reload_repo_dir(repo_data_dir, |_, _| {})?;
            db.stamp(sources.as_ref(), count)?;
            Ok(count)
        })
    }

    /// The event count of the stored projection, if it was made from `sources`.
    fn reusable(&self, sources: &Sources) -> Option<usize> {
        // An unreadable state is no failure here: the load replaces it.
        let stamp = self.state(SOURCES).ok()??;
        let (digest, count) = stamp.split_once(' ')?;
        (digest == sources.digest).then(|| count.parse().ok())?
    }

    /// Remember what the projection was made from.
    pub(super) fn stamp(&self, sources: Option<&Sources>, count: usize) -> Result<(), String> {
        let Some(sources) = sources.filter(|sources| sources.settled) else {
            return Ok(());
        };
        // An unreadable part can become readable without any change to a file
        // that the stamp covers.
        if self.state(UNAVAILABLE_CONTEXT)?.is_some() || self.state(INVALID_CONTEXT)?.is_some() {
            return Ok(());
        }
        self.set_state(SOURCES, &format!("{} {count}", sources.digest))
    }

    /// Records added to a loaded projection are not in its sources.
    pub(super) fn forget_sources(&self) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM projection_state WHERE key = ?1", [SOURCES])
            .map(drop)
            .map_err(|err| format!("写入投影状态失败: {err}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::OptionalExtension;

    struct Data {
        root: PathBuf,
        repo: PathBuf,
    }

    impl Data {
        fn new(label: &str) -> Self {
            let root = std::env::temp_dir().join(format!(
                "art-reuse-{label}-{}",
                crate::run_id::generate_run_id().unwrap()
            ));
            let repo = root.join("data/v1/repos/demo");
            let data = Self { root, repo };
            data.run("demo", RUN, "triage");
            data
        }

        fn file(&self, repo: &str, run: &str) -> PathBuf {
            self.root
                .join(format!("data/v1/repos/{repo}/runs/2026-07/{run}.jsonl"))
        }

        fn run(&self, repo: &str, run: &str, role: &str) {
            let file = self.file(repo, run);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, started(run, role)).unwrap();
        }

        fn cache(&self) -> TelemetryDb {
            TelemetryDb::open(&self.root.join("cache.sqlite")).unwrap()
        }

        /// Query the cache as a new process does. Returns whether it kept the
        /// projection, checks it against a load in memory and leaves a mark
        /// that only a load removes.
        fn reused(&self) -> bool {
            self.reused_for(&self.repo)
        }

        fn reused_for(&self, repo: &Path) -> bool {
            let mut db = self.cache();
            let count = db.refresh_repo_dir(repo).unwrap();
            let kept = db.state("mark").unwrap().is_some();
            db.set_state("mark", "1").unwrap();
            let mut fresh = TelemetryDb::open_in_memory().unwrap();
            assert_eq!(fresh.load_repo_dir(repo).unwrap(), count);
            assert_eq!(db.global_summary(), fresh.global_summary());
            assert_eq!(roles(&db), roles(&fresh));
            assert_eq!(db.meter_context, fresh.meter_context);
            kept
        }
    }

    impl Drop for Data {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    const RUN: &str = "run_01kxy7z4000000000000000001";
    const NEXT: &str = "run_01kxy7z4000000000000000002";

    fn started(run: &str, role: &str) -> String {
        let event = serde_json::json!({
            "schema_version": 3, "ingest_event_id": format!("art_cli:{run}:run_started"),
            "native_event_id": null, "run_id": run, "recorded_at_ms": 1, "event_type": "run_started",
            "parent_run_id": null, "role": role, "harness_id": "openai/codex/cli",
            "harness_version": "unknown", "base_oid": null, "service_tier": null, "started_at_ms": 1,
            "provenance": {"source": "art_cli", "producer_instance_id": run, "metric_mode": "delta",
                "scope": "run_self", "completeness": "complete", "adapter_version": "0.13.0"}
        });
        format!("{event}\n")
    }

    fn roles(db: &TelemetryDb) -> Option<String> {
        db.conn
            .query_row(
                "SELECT group_concat(run_id || role) FROM (SELECT * FROM runs ORDER BY run_id)",
                [],
                |row| row.get(0),
            )
            .optional()
            .unwrap()
            .flatten()
    }

    #[test]
    fn unchanged_sources_keep_the_projection() {
        let data = Data::new("same");
        assert!(!data.reused());
        assert!(data.reused());
        assert!(data.reused());
        // An explicit rebuild loads again, and its result can be reused.
        data.cache().rebuild_repo_dir(&data.repo).unwrap();
        assert!(data.cache().state("mark").unwrap().is_none());
        data.cache().set_state("mark", "1").unwrap();
        assert!(data.reused());
    }

    #[test]
    fn every_changed_source_loads_again() {
        let data = Data::new("changed");
        let file = data.file("demo", RUN);
        let drafts = data.root.join(".art/drafts");
        fs::create_dir_all(&drafts).unwrap();
        type Change<'a> = (&'a str, Box<dyn Fn() + 'a>);
        let changes: Vec<Change> = vec![
            ("new Run", Box::new(|| data.run("demo", NEXT, "review"))),
            (
                "in place, same length and modification time",
                Box::new(|| {
                    // Leave the time stamp of the previous write.
                    std::thread::sleep(std::time::Duration::from_millis(50));
                    let modified = fs::metadata(&file).unwrap().modified().unwrap();
                    let text = fs::read_to_string(&file).unwrap();
                    fs::write(&file, text.replace("triage", "review")).unwrap();
                    let open = File::options().write(true).open(&file).unwrap();
                    open.set_modified(modified).unwrap();
                }),
            ),
            (
                "replaced",
                Box::new(|| {
                    let other = data.root.join("other");
                    fs::write(&other, started(RUN, "research")).unwrap();
                    fs::rename(&other, &file).unwrap();
                }),
            ),
            (
                "removed",
                Box::new(|| fs::remove_file(data.file("demo", NEXT)).unwrap()),
            ),
            (
                "PR record",
                Box::new(|| {
                    let prs = data.repo.join("prs/0000-0999");
                    fs::create_dir_all(&prs).unwrap();
                    let record = r#"{"schema_version":1,"repo":"demo","pr_number":7,"task_id":null,"merged":true,"review_rework_rounds":null,"first_review_passed":null,"commit_mappings":[]}"#;
                    fs::write(prs.join("pr-7.json"), record).unwrap();
                }),
            ),
            (
                "another dataset",
                Box::new(|| data.run("other", NEXT, "review")),
            ),
            (
                "dataset declaration",
                Box::new(|| {
                    let file = data.root.join(crate::work_item::DATASETS_FILE);
                    let text =
                        r#"{"schema_version":1,"datasets":{"demo":{"work_items":"gh:a/b"}}}"#;
                    fs::write(file, text).unwrap();
                }),
            ),
            (
                "draft directory",
                Box::new(|| fs::write(drafts.join("note.txt"), "x").unwrap()),
            ),
        ];
        data.reused();
        for (name, change) in changes {
            assert!(data.reused(), "before: {name}");
            change();
            assert!(!data.reused(), "{name}");
        }
        assert!(data.reused());
    }

    #[test]
    fn a_projection_of_something_else_is_not_reused() {
        let data = Data::new("other");
        data.run("other", NEXT, "review");
        let other = data.root.join("data/v1/repos/other");
        data.reused();
        assert!(data.reused());
        assert!(!data.reused_for(&other));
        assert!(!data.reused());

        // Records that no file holds leave with the next load.
        let event = serde_json::from_str(&started("run_01kxy7z4000000000000000003", "review"));
        let mut db = data.cache();
        db.ingest_events(&[event.unwrap()]).unwrap();
        assert_eq!(db.global_summary().unwrap().total_runs, 2);
        drop(db);
        assert!(!data.reused());
        assert!(data.reused());

        // A program with other rules gives another digest.
        let db = data.cache();
        let stamp = db.state(SOURCES).unwrap().unwrap();
        let mut digest = stamp.clone();
        digest.replace_range(..1, if stamp.starts_with('0') { "1" } else { "0" });
        db.set_state(SOURCES, &digest).unwrap();
        drop(db);
        assert!(!data.reused());
    }

    #[test]
    fn a_failed_load_keeps_the_previous_stamp_out_of_use() {
        let data = Data::new("failed");
        data.reused();
        let file = data.file("demo", RUN);
        fs::write(&file, "{}\n").unwrap();
        for _ in 0..2 {
            assert!(data.cache().refresh_repo_dir(&data.repo).is_err());
        }
        fs::write(&file, started(RUN, "review")).unwrap();
        assert!(!data.reused());
    }

    #[test]
    fn a_source_that_may_still_change_is_not_settled() {
        let data = Data::new("settled");
        let mut db = data.cache();
        let mut sources = Sources::of(&data.repo).unwrap();
        assert!(sources.settled);
        sources.settled = false;
        db.load_repo_dir(&data.repo).unwrap();
        db.stamp(Some(&sources), 1).unwrap();
        assert_eq!(db.state(SOURCES).unwrap(), None);
        // Nor is one with parts that could not be read.
        sources.settled = true;
        db.set_state(UNAVAILABLE_CONTEXT, "reason").unwrap();
        db.stamp(Some(&sources), 1).unwrap();
        assert_eq!(db.state(SOURCES).unwrap(), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_always_loaded() {
        let data = Data::new("link");
        let target = data.root.join("data/v1/target.jsonl");
        fs::rename(data.file("demo", RUN), &target).unwrap();
        std::os::unix::fs::symlink(&target, data.file("demo", RUN)).unwrap();
        assert!(Sources::of(&data.repo).is_none());
    }
}
