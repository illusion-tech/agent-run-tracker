//! Reuse of a projection cache whose sources have not changed.
//!
//! A load reads every source again and replaces the whole projection. When
//! it commits, it also stores a stamp of what it read. A later query whose
//! sources still have that stamp takes the projection as it is.
//!
//! The sources are compared before and after the load. Only when both give
//! the same digest, and nothing had changed shortly before the load, did the
//! load read what the stamp describes. The digest includes the directories,
//! which change when an entry comes or goes, so not even a file that was
//! there only while the load read is missed. The path to the data must have no
//! links. Exchanging a directory above the data repository and back during a
//! load is not noticed.
//!
//! The stamp covers more than a load of one dataset reads: everything under
//! `data/v1`, because a counter or a draft can reach into another dataset,
//! the local draft receipts, the dataset key and the running program, whose
//! rules and registry decide what a record becomes. Files are compared by
//! the fingerprint of the ownership catalog. Whatever cannot be compared
//! that way gives no stamp, and the projection is loaded again.

use std::fs::{self, File, FileType};
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};

use super::{Claim, DRAFT_ENDPOINTS, INVALID_CONTEXT, TelemetryDb, UNAVAILABLE_CONTEXT};
use crate::catalog::{Fingerprint, path_key};
use crate::layout::{data_root_of, repo_location};

/// `projection_state` key: the sources of the projection and its event count.
const SOURCES: &str = "sources";

/// A file changed this recently can change again without a new time stamp, on
/// a file system with coarse times. It is loaded, but not taken as settled.
const SETTLED_NS: i64 = 2_000_000_000;

/// What a load is about to read.
#[derive(Clone)]
pub(super) struct Sources {
    digest: String,
    /// When the comparison began, and the last change before it.
    taken: i64,
    newest: i64,
    /// Whether the directory of the draft receipts exists.
    drafts: bool,
}

impl Sources {
    /// `None` when the sources cannot be compared without reading them.
    pub(super) fn of(repo_data_dir: &Path) -> Option<Self> {
        let taken = now()?;
        let (repos, key) = repo_location(repo_data_dir).ok()?;
        let root = data_root_of(repos)?;
        let data = repos.parent()?;
        real_path(data)?;

        let mut hash = Sha256::new();
        // A program built or installed again may project differently, even
        // under the same version.
        let program = File::open(std::env::current_exe().ok()?).ok()?;
        Fingerprint::of(&program).ok()?.hash(&mut hash);
        field(&mut hash, key.as_bytes());
        field(&mut hash, &path_key(&fs::canonicalize(root).ok()?));

        let mut newest = 0;
        // Moving another directory to the place of the data and back changes
        // the directories that hold it, or the moved ones themselves.
        for dir in [root, data.parent()?] {
            let print = Fingerprint::of(&open_dir(dir).ok()?).ok()?;
            print.hash(&mut hash);
            newest = newest.max(print.changed_at_ns());
        }
        walk(data, &mut hash, &mut newest)?;
        // What the reader of the receipts takes for no receipts. It refuses
        // anything else that is no directory.
        let local = root.join(".art");
        let receipts = local.join("drafts");
        let drafts = match kind_of(&local)? {
            Some(kind) if kind.is_dir() => kind_of(&receipts)?.is_some(),
            Some(kind) if !kind.is_file() => return None,
            _ => false,
        };
        hash.update([u8::from(drafts)]);
        if drafts {
            walk(&receipts, &mut hash, &mut newest)?;
        }
        Some(Self {
            digest: format!("{:x}", hash.finalize()),
            taken,
            newest,
            drafts,
        })
    }

    /// Whether every later change is certain to give another digest.
    fn settled(&self) -> bool {
        self.newest < self.taken.saturating_sub(SETTLED_NS)
    }
}

/// Nanoseconds of the Unix epoch.
fn now() -> Option<i64> {
    #[cfg(test)]
    if let Some(now) = tests::CLOCK.get() {
        return Some(now);
    }
    let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
    let now = i64::try_from(now.as_nanos()).ok()?;
    // Tests wait for another time stamp, not for the whole time.
    Some(if cfg!(test) { now + SETTLED_NS } else { now })
}

/// `None` when a part of the path is a link or no directory. The load follows
/// the path again for every file, and a link can lead elsewhere meanwhile.
fn real_path(path: &Path) -> Option<()> {
    let path = std::path::absolute(path).ok()?;
    path.ancestors()
        .all(|part| fs::symlink_metadata(part).is_ok_and(|meta| meta.is_dir()))
        .then_some(())
}

/// The type of an entry: `Some(None)` when it does not exist.
fn kind_of(path: &Path) -> Option<Option<FileType>> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Some(Some(meta.file_type())),
        Err(err) if err.kind() == ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
}

/// Hash one field with its length, so that adjacent fields cannot shift.
fn field(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

/// Hash the path and fingerprint of `dir` and of everything below it. A link
/// or a special file gives `None`: its target can change without a trace here.
///
/// A directory changes with its entries. It therefore shows an entry that
/// came and went between two walks, and an empty directory where a file
/// belongs.
fn walk(dir: &Path, hash: &mut Sha256, newest: &mut i64) -> Option<()> {
    if !fs::symlink_metadata(dir).ok()?.is_dir() {
        return None;
    }
    let mut found: Vec<(PathBuf, bool, Fingerprint)> = Vec::new();
    let mut dirs = vec![dir.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        // Before its entries, so that a later one is a change.
        let print = Fingerprint::of(&open_dir(&dir).ok()?).ok()?;
        for entry in fs::read_dir(&dir).ok()? {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            let path = entry.path();
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file() {
                let print = Fingerprint::of(&File::open(&path).ok()?).ok()?;
                found.push((path, false, print));
            } else {
                return None;
            }
        }
        found.push((dir, true, print));
    }
    found.sort_by(|(a, ..), (b, ..)| a.cmp(b));
    hash.update((found.len() as u64).to_le_bytes());
    for (path, is_dir, print) in found {
        field(hash, &path_key(path.strip_prefix(dir).ok()?));
        hash.update([u8::from(is_dir)]);
        print.hash(hash);
        *newest = (*newest).max(print.changed_at_ns());
    }
    Some(())
}

/// Open a directory to read its metadata.
fn open_dir(dir: &Path) -> std::io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        };
        options.custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT);
    }
    options.open(dir)
}

/// A file name for any dataset key. Two keys with the same name would only
/// replace each other's projection.
fn shared_name(key: &str) -> String {
    let digest = format!("{:x}", Sha256::digest(key.as_bytes()));
    format!("{}.sqlite", &digest[..16])
}

/// Where the shared cache of the dataset belongs, in a directory that Git
/// ignores by a rule of its own. The rules of the user stay as they are.
fn shared_path(repo_data_dir: &Path) -> Option<PathBuf> {
    let (repos, key) = repo_location(repo_data_dir).ok()?;
    let local = crate::write::local_state_dir(data_root_of(repos)?).ok()?;
    let dir = local.join("projections");
    fs::create_dir_all(&dir).ok()?;
    if !kind_of(&dir)??.is_dir() {
        return None;
    }
    let ignore = dir.join(".gitignore");
    if kind_of(&ignore)?.is_none() {
        let mut file = File::create_new(&ignore).ok()?;
        file.write_all(IGNORE_ALL).ok()?;
    }
    // Git does not follow a link here.
    if !kind_of(&ignore)??.is_file() || fs::read(&ignore).ok()? != IGNORE_ALL {
        return None;
    }
    let path = dir.join(shared_name(&key));
    kind_of(&path)?
        .is_none_or(|kind| kind.is_file())
        .then_some(path)
}

const IGNORE_ALL: &[u8] = b"*\n";

/// How long a query waits for the shared cache of the data repository. Loading
/// in memory instead soon costs less.
const PATIENCE: Duration = Duration::from_secs(1);

impl TelemetryDb {
    /// Answer the queries of one command about one dataset. They read the
    /// cache in the local state of the data repository, or a projection in
    /// memory whenever that cache cannot answer. `read` therefore runs again
    /// if it fails on the cache, and must have no other effect. Its database
    /// refuses writes.
    ///
    /// # Errors
    /// As for a load in memory. A problem with the cache is no failure. The
    /// inner result is that of `read`.
    pub fn query_repo_dir<T, E>(
        repo_data_dir: &Path,
        read: impl Fn(&Self) -> Result<T, E>,
    ) -> Result<Result<T, E>, String> {
        if let Some(answer) = Self::query_shared(repo_data_dir, &read) {
            return Ok(Ok(answer));
        }
        let mut db = Self::open_in_memory()?;
        db.load_repo_dir(repo_data_dir)?;
        db.refuse_writes()?;
        Ok(read(&db))
    }

    /// `None` when the cache cannot answer, whatever the reason. The cache
    /// then stays as it is: by now the path can lead to a file that another
    /// command has made anew.
    ///
    /// Everything happens in one transaction, so another command cannot
    /// replace the projection before the queries have read it.
    fn query_shared<T, E>(
        repo_data_dir: &Path,
        read: &impl Fn(&Self) -> Result<T, E>,
    ) -> Option<T> {
        // Data that is still changing would be written for nothing.
        let sources = Sources::of(repo_data_dir).filter(Sources::settled)?;
        let path = shared_path(repo_data_dir)?;
        let mut db = Self::open_with(&path, PATIENCE, Claim::NewOrMarked).ok()?;
        db.conn.execute_batch("BEGIN").ok()?;
        if db.reusable(&sources).is_none() {
            // To write, wait for the lock and look again.
            db.conn.execute_batch("ROLLBACK; BEGIN IMMEDIATE").ok()?;
            if db.reusable(&sources).is_none() {
                db.load_stamped(repo_data_dir, Some(sources.clone()), |_| Ok(()))
                    .ok()?;
            }
        }
        db.meter_context = Some(repo_location(repo_data_dir).ok()?.0.to_path_buf());
        db.refuse_writes().ok()?;
        let answer = read(&db).ok()?;
        // The answer holds even if the projection cannot be kept: without a
        // stamp, or while other commands read the previous one.
        if db.reusable(&sources).is_some() {
            let _ = db.conn.execute_batch("COMMIT");
        }
        Some(answer)
    }

    fn refuse_writes(&self) -> Result<(), String> {
        self.conn
            .pragma_update(None, "query_only", true)
            .map_err(|err| format!("设置只读查询失败: {err}"))
    }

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
        let sources = Sources::of(repo_data_dir);
        if let Some(sources) = &sources
            && let Some(count) = self.reusable(sources)
        {
            self.dirty_streams.clear();
            self.meter_context = Some(repo_location(repo_data_dir)?.0.to_path_buf());
            return Ok(count);
        }
        self.load_stamped(repo_data_dir, sources, |_| Ok(()))
    }

    /// Load the projection, `check` it and stamp it with what it was made of.
    /// `sources` were taken before the load.
    pub(super) fn load_stamped(
        &mut self,
        repo_data_dir: &Path,
        sources: Option<Sources>,
        check: impl FnOnce(&Self) -> Result<(), String>,
    ) -> Result<usize, String> {
        self.atomically(|db| {
            #[cfg(test)]
            tests::reach(tests::Step::Compared);
            let count = db.reload_repo_dir(repo_data_dir, |_, _| {})?;
            check(db)?;
            #[cfg(test)]
            tests::reach(tests::Step::Loaded);
            // The settled sources are older than the load, so whatever changed
            // since they were taken has another time stamp now.
            if let Some(sources) = sources.filter(Sources::settled)
                && Sources::of(repo_data_dir).is_some_and(|now| now.digest == sources.digest)
            {
                db.stamp(&sources, count)?;
            }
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
    fn stamp(&self, sources: &Sources, count: usize) -> Result<(), String> {
        // An unreadable part can become readable without any change to a file
        // that the stamp covers.
        if self.state(UNAVAILABLE_CONTEXT)?.is_some() || self.state(INVALID_CONTEXT)?.is_some() {
            return Ok(());
        }
        // The receipts came with a directory that has left again.
        if !sources.drafts && self.state(DRAFT_ENDPOINTS)?.is_some() {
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

/// A cache is about to be initialized or reset.
#[cfg(test)]
pub(super) fn claimed() {
    tests::reach(tests::Step::Claimed);
}

#[cfg(test)]
mod tests {
    use super::super::GlobalSummary;
    use super::*;
    use rusqlite::OptionalExtension;

    struct Data {
        /// Holds the data repository, the cache and what a test sets aside.
        base: PathBuf,
        root: PathBuf,
        repo: PathBuf,
    }

    impl Data {
        fn new(label: &str) -> Self {
            // The temporary directory of macOS is behind a link.
            let temp = std::path::absolute(std::env::temp_dir()).unwrap();
            let temp = if cfg!(unix) {
                fs::canonicalize(temp).unwrap()
            } else {
                temp
            };
            let base = temp.join(format!(
                "art-reuse-{label}-{}",
                crate::run_id::generate_run_id().unwrap()
            ));
            let root = base.join("data-repo");
            let repo = root.join("data/v1/repos/demo");
            let data = Self { base, root, repo };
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
            TelemetryDb::open(&self.base.join("cache.sqlite")).unwrap()
        }

        /// Query the cache as a new process does. Returns whether it kept the
        /// projection, checks it against a load in memory and leaves a mark
        /// that only a load removes.
        fn reused(&self) -> bool {
            self.reused_for(&self.repo)
        }

        fn reused_for(&self, repo: &Path) -> bool {
            settle();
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
            let _ = fs::remove_dir_all(&self.base);
        }
    }

    /// A moment in a load at which a test changes the sources.
    #[derive(Clone, Copy)]
    pub(in crate::store) enum Step {
        /// After an opener has decided to initialize or reset a cache.
        Claimed,
        /// Before the load reads anything.
        Compared,
        /// After the load read everything.
        Loaded,
    }

    type Hook = Box<dyn FnMut(Step)>;
    thread_local! {
        /// What `now` returns, instead of the time of the system.
        pub(super) static CLOCK: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
        static HOOK: std::cell::RefCell<Option<Hook>> = const { std::cell::RefCell::new(None) };
    }

    pub(super) fn reach(step: Step) {
        // A load inside the hook has none.
        if let Some(mut hook) = HOOK.take() {
            hook(step);
            HOOK.set(Some(hook));
        }
    }

    /// Run `load` while `change` acts at the steps of the load.
    fn during<T>(change: impl FnMut(Step) + 'static, load: impl FnOnce() -> T) -> T {
        HOOK.set(Some(Box::new(change)));
        let result = load();
        HOOK.set(None);
        result
    }

    type Load = fn(&mut TelemetryDb, &Path) -> Result<usize, String>;
    const LOADS: [(&str, Load); 2] = [
        ("refresh", TelemetryDb::refresh_repo_dir),
        ("rebuild", TelemetryDb::rebuild_repo_dir),
    ];

    /// Let a later change have another time stamp than those until now.
    fn settle() {
        std::thread::sleep(std::time::Duration::from_millis(50));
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
        settle();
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
                    let other = data.base.join("other");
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
    fn what_was_there_only_during_a_load_is_not_reused() {
        for (name, load) in LOADS {
            // A second Run arrives after the comparison. It leaves again
            // before the load ends, or only after it.
            for early in [true, false] {
                let data = Data::new("arrives");
                data.run("demo", NEXT, "review");
                let file = data.file("demo", NEXT);
                let aside = data.base.join("aside");
                fs::rename(&file, &aside).unwrap();
                settle();
                let (from, to) = (aside.clone(), file.clone());
                let mut db = data.cache();
                let count = during(
                    move |step| match step {
                        Step::Compared => fs::rename(&from, &to).unwrap(),
                        Step::Loaded if early => fs::rename(&to, &from).unwrap(),
                        _ => {}
                    },
                    || load(&mut db, &data.repo).unwrap(),
                );
                assert_eq!(count, 2, "{name}: the load reads both");
                assert_eq!(db.global_summary().unwrap().total_runs, 2);
                drop(db);
                if !early {
                    fs::rename(&file, &aside).unwrap();
                }
                assert!(!data.reused(), "{name}, early: {early}");
                assert_eq!(data.cache().global_summary().unwrap().total_runs, 1);
                assert!(data.reused());
            }

            // A Run is away only while the load reads.
            let data = Data::new("away");
            data.run("demo", NEXT, "review");
            settle();
            let (file, aside) = (data.file("demo", NEXT), data.base.join("aside"));
            let mut db = data.cache();
            let count = during(
                move |step| match step {
                    Step::Claimed => {}
                    Step::Compared => fs::rename(&file, &aside).unwrap(),
                    Step::Loaded => fs::rename(&aside, &file).unwrap(),
                },
                || load(&mut db, &data.repo).unwrap(),
            );
            assert_eq!(count, 1);
            drop(db);
            assert!(!data.reused(), "{name}: away");
        }
    }

    /// `root` itself, or a part of it.
    fn at(root: &Path, part: &str) -> PathBuf {
        root.components()
            .chain(Path::new(part).components())
            .collect()
    }

    /// Load while `path` leads to `other`, then as before.
    fn exchanged(data: &Data, repo: &Path, path: &Path, other: &Path, load: Load) {
        let away = data.base.join("away");
        let (path, other) = (path.to_path_buf(), other.to_path_buf());
        let mut db = data.cache();
        let count = during(
            move |step| match step {
                Step::Claimed => {}
                Step::Compared => {
                    fs::rename(&path, &away).unwrap();
                    fs::rename(&other, &path).unwrap();
                }
                Step::Loaded => {
                    fs::rename(&path, &other).unwrap();
                    fs::rename(&away, &path).unwrap();
                }
            },
            || load(&mut db, repo).unwrap(),
        );
        assert_eq!(count, 2, "the load reads the other data");
        drop(db);
        assert!(!data.reused_for(repo));
        assert_eq!(data.cache().global_summary().unwrap().total_runs, 1);
    }

    #[test]
    fn data_that_was_exchanged_only_during_a_load_is_not_reused() {
        for (_, load) in LOADS {
            for part in ["", "data", "data/v1"] {
                let (data, other) = (Data::new("one"), Data::new("two"));
                other.run("demo", NEXT, "review");
                settle();
                let (path, with) = (at(&data.root, part), at(&other.root, part));
                exchanged(&data, &data.repo, &path, &with, load);
                assert!(data.reused(), "{part}");
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_that_was_switched_only_during_a_load_is_not_reused() {
        use std::os::unix::fs::symlink;
        for (_, load) in LOADS {
            for part in ["", "data", "data/v1"] {
                let (data, other) = (Data::new("one"), Data::new("two"));
                other.run("demo", NEXT, "review");
                let current = data.base.join("current");
                let entry = at(&current, part);
                fs::create_dir_all(entry.parent().unwrap()).unwrap();
                symlink(at(&data.root, part), &entry).unwrap();
                let switched = data.base.join("switched");
                symlink(at(&other.root, part), &switched).unwrap();
                settle();
                let repo = current.join("data/v1/repos/demo");
                exchanged(&data, &repo, &entry, &switched, load);
            }
        }
    }

    impl Data {
        /// Whether the shared cache holds a projection of the sources.
        fn reusable(&self) -> bool {
            let db = TelemetryDb::open(&self.shared()).unwrap();
            db.reusable(&Sources::of(&self.repo).unwrap()).is_some()
        }

        fn shared(&self) -> PathBuf {
            self.root.join(".art/projections").join(shared_name("demo"))
        }

        /// Query as the CLI does without a cache file. Returns whether the
        /// shared cache answered, and checks the answer against memory.
        fn queried(&self) -> bool {
            type Answer = (GlobalSummary, Option<String>, Option<PathBuf>);
            let read = |db: &TelemetryDb| -> Result<(Answer, bool), String> {
                let shared = db.conn.path().is_some_and(|path| !path.is_empty());
                let context = db.meter_context.clone();
                Ok(((db.global_summary()?, roles(db), context), shared))
            };
            let (answer, shared) = TelemetryDb::query_repo_dir(&self.repo, read)
                .unwrap()
                .unwrap();
            let mut fresh = TelemetryDb::open_in_memory().unwrap();
            fresh.load_repo_dir(&self.repo).unwrap();
            assert_eq!(answer, read(&fresh).unwrap().0);
            shared
        }

        fn marked(&self) -> bool {
            let db = TelemetryDb::open(&self.shared()).unwrap();
            db.state("mark").unwrap().is_some()
        }

        fn mark(&self) {
            let db = TelemetryDb::open(&self.shared()).unwrap();
            db.set_state("mark", "1").unwrap();
        }
    }

    #[test]
    fn queries_share_a_cache_in_the_local_state() {
        let data = Data::new("shared");
        settle();
        // Creating the local state changes the data repository: the load
        // answers, but is not kept.
        assert!(data.queried());
        assert!(!data.reusable());
        settle();
        assert!(data.queried());
        data.mark();
        assert!(data.queried());
        assert!(data.marked(), "reused");

        data.run("demo", NEXT, "review");
        settle();
        assert!(data.queried());
        assert!(!data.marked(), "loaded again");

        // Another dataset has its own file.
        data.mark();
        let other = data.root.join("data/v1/repos/other");
        TelemetryDb::query_repo_dir(&other, TelemetryDb::global_summary)
            .unwrap()
            .unwrap();
        assert!(data.marked());
    }

    #[test]
    fn a_load_that_cannot_be_kept_answers_once() {
        let data = Data::new("once");
        settle();
        data.queried();
        settle();
        data.queried();
        data.mark();
        data.run("demo", NEXT, "review");
        settle();
        // The sources change once more while the load reads.
        let file = data.file("demo", "run_01kxy7z4000000000000000003");
        let loads = std::rc::Rc::new(std::cell::Cell::new(0));
        let seen = loads.clone();
        let (runs, shared) = during(
            move |step| {
                if matches!(step, Step::Loaded) {
                    seen.set(seen.get() + 1);
                    fs::write(&file, started("run_01kxy7z4000000000000000003", "review")).unwrap();
                }
            },
            || {
                TelemetryDb::query_repo_dir(&data.repo, |db| {
                    let shared = db.conn.path().is_some_and(|path| !path.is_empty());
                    db.global_summary().map(|all| (all.total_runs, shared))
                })
                .unwrap()
                .unwrap()
            },
        );
        // Not loaded again in memory, and the previous projection stays.
        assert_eq!((runs, shared, loads.get()), (2, true, 1));
        assert!(data.marked());
        settle();
        assert!(data.queried());
    }

    #[test]
    fn queries_use_memory_when_the_shared_cache_cannot_serve() {
        // Nothing to compare, or not settled: nothing is written.
        let data = Data::new("memory");
        let nowhere = data.base.join("none/data/v1/repos/demo");
        let empty = TelemetryDb::query_repo_dir(&nowhere, TelemetryDb::global_summary);
        assert_eq!(empty.unwrap().unwrap().total_runs, 0);
        assert!(!data.base.join("none").exists());
        CLOCK.set(Some(Sources::of(&data.repo).unwrap().newest));
        assert!(!data.queried());
        CLOCK.set(None);
        assert!(!data.root.join(".art").exists());

        // Another command holds the cache.
        settle();
        assert!(data.queried());
        settle();
        assert!(data.queried());
        let writer = TelemetryDb::open(&data.shared()).unwrap();
        writer.conn.execute_batch("BEGIN EXCLUSIVE").unwrap();
        assert!(!data.queried());
        writer.conn.execute_batch("ROLLBACK").unwrap();
        drop(writer);
        assert!(data.queried());

        // Invalid data and a failing query give the error of memory.
        let refused = TelemetryDb::query_repo_dir(&data.repo, |_| Err::<(), _>("refused"));
        assert_eq!(refused, Ok(Err("refused")));
        assert!(data.shared().exists(), "the cache is not at fault");
        fs::write(data.file("demo", RUN), "{}\n").unwrap();
        settle();
        let direct = TelemetryDb::open_in_memory()
            .unwrap()
            .load_repo_dir(&data.repo)
            .unwrap_err();
        let found = TelemetryDb::query_repo_dir(&data.repo, TelemetryDb::global_summary);
        assert_eq!(found, Err(direct));
    }

    #[test]
    fn a_file_of_someone_else_keeps_its_bytes() {
        let data = Data::new("foreign");
        settle();
        data.queried();
        let path = data.shared();
        let sqlite = |sql: &str| {
            fs::remove_file(&path).unwrap();
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch(sql).unwrap();
        };
        let foreign: [&dyn Fn(); 4] = [
            &|| fs::write(&path, "not a cache").unwrap(),
            // No table, but not empty either.
            &|| sqlite("PRAGMA user_version = 23"),
            &|| sqlite("CREATE TABLE mine (x)"),
            &|| sqlite("PRAGMA application_id = 7"),
        ];
        for make in foreign {
            make();
            let bytes = fs::read(&path).unwrap();
            assert!(!bytes.is_empty());
            settle();
            assert!(!data.queried());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        // An empty file is a new cache.
        fs::write(&path, "").unwrap();
        settle();
        assert!(data.queried() && data.reusable());
    }

    /// Another process that tries to write to the database of this variable.
    const PROBE: &str = "ART_TEST_LOCK_PROBE";

    /// Not a test of its own: the other process of the next one.
    #[test]
    fn lock_probe() {
        let Some(path) = std::env::var_os(PROBE) else {
            return;
        };
        let conn = rusqlite::Connection::open(path).unwrap();
        conn.busy_timeout(Duration::ZERO).unwrap();
        let free = conn.execute_batch("BEGIN IMMEDIATE").is_ok();
        std::process::exit(if free { 10 } else { 11 });
    }

    fn writable_by_another_process(path: &Path) -> bool {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "store::reuse::tests::lock_probe"])
            .env(PROBE, path)
            .output()
            .unwrap();
        match out.status.code() {
            Some(10) => true,
            Some(11) => false,
            _ => panic!("{out:?}"),
        }
    }

    /// Reading the file by another descriptor would release the lock on Unix.
    #[test]
    fn initializing_the_shared_cache_keeps_the_lock() {
        let data = Data::new("lock");
        settle();
        data.queried();
        let path = data.shared();
        let earlier = "PRAGMA user_version = 1";
        for old in [None, Some(earlier)] {
            if let Some(sql) = old {
                let conn = rusqlite::Connection::open(&path).unwrap();
                conn.execute_batch(sql).unwrap();
            } else {
                fs::remove_file(&path).unwrap();
            }
            settle();
            let seen = std::rc::Rc::new(std::cell::Cell::new(None));
            let (held, probe) = (seen.clone(), path.clone());
            during(
                move |step| {
                    if matches!(step, Step::Claimed) {
                        held.set(Some(!writable_by_another_process(&probe)));
                    }
                },
                || TelemetryDb::query_repo_dir(&data.repo, TelemetryDb::global_summary),
            )
            .unwrap()
            .unwrap();
            assert_eq!(seen.get(), Some(true), "{old:?}");
            assert!(writable_by_another_process(&path));
        }
    }

    #[test]
    fn a_cache_that_fails_a_query_stays_and_memory_answers() {
        let data = Data::new("damaged");
        settle();
        data.queried();
        settle();
        data.queried();
        assert!(data.reusable());
        // Damage the pages of a table that the check of the stamp never reads.
        let conn = rusqlite::Connection::open(data.shared()).unwrap();
        let number = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, u64>(0)).unwrap();
        let size = number("PRAGMA page_size");
        let page = number("SELECT rootpage FROM sqlite_master WHERE name = 'runs'");
        drop(conn);
        let mut bytes = fs::read(data.shared()).unwrap();
        let start = usize::try_from((page - 1) * size).unwrap();
        bytes[start..start + usize::try_from(size).unwrap()].fill(0xff);
        fs::write(data.shared(), &bytes).unwrap();
        assert!(data.reusable(), "the stamp is still readable");

        for _ in 0..2 {
            assert!(!data.queried(), "memory answers");
            assert_eq!(fs::read(data.shared()).unwrap(), bytes);
        }
        // Damage that already prevents opening it.
        bytes[100..].fill(0xff);
        fs::write(data.shared(), &bytes).unwrap();
        assert!(!data.queried());
        assert_eq!(fs::read(data.shared()).unwrap(), bytes);
        fs::remove_file(data.shared()).unwrap();
        assert!(data.queried() && data.reusable(), "a new cache");
    }

    #[test]
    fn queries_need_a_directory_that_git_ignores() {
        let data = Data::new("ignored");
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(&data.root)
                .output()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            String::from_utf8(out.stdout).unwrap()
        };
        git(&["init", "--quiet"]);
        // The user keeps other rules for the local state.
        let rules = data.root.join(".art/.gitignore");
        fs::create_dir(data.root.join(".art")).unwrap();
        fs::write(&rules, "catalog.sqlite\n").unwrap();
        settle();
        assert!(data.queried() && data.reusable());
        fs::write(data.shared().with_extension("sqlite-journal"), "x").unwrap();
        assert_eq!(fs::read(&rules).unwrap(), b"catalog.sqlite\n");
        let status = git(&["status", "--porcelain", "-uall"]);
        assert!(status.contains(".art/.gitignore"), "{status}");
        assert!(!status.contains("projections"), "{status}");
        fs::remove_file(data.shared().with_extension("sqlite-journal")).unwrap();

        // Rules of someone else in the directory itself are not replaced.
        let own = data.shared().with_file_name(".gitignore");
        fs::remove_file(data.shared()).unwrap();
        fs::write(&own, "# none\n").unwrap();
        settle();
        assert!(!data.queried());
        assert_eq!(fs::read(&own).unwrap(), b"# none\n");
        assert!(!data.shared().exists());
    }

    #[test]
    fn a_query_reads_one_projection_and_writes_nothing() {
        let data = Data::new("mix");
        settle();
        data.queried();
        settle();
        data.queried();
        let record: crate::schema::PrSyncRecord = serde_json::from_str(
            r#"{"schema_version":1,"repo":"demo","pr_number":7,"task_id":null,"merged":true,
                "review_rework_rounds":0,"first_review_passed":null,"commit_mappings":[]}"#,
        )
        .unwrap();
        let runs = TelemetryDb::query_repo_dir(&data.repo, |db| {
            assert!(db.apply_pr_sync(&record).is_err());
            let before = db.global_summary()?.total_runs;
            // Another command with newer data cannot replace what this reads.
            data.run("demo", NEXT, "review");
            settle();
            let newer = TelemetryDb::query_repo_dir(&data.repo, TelemetryDb::global_summary)??;
            Ok::<_, String>((before, newer.total_runs, db.global_summary()?.total_runs))
        });
        assert_eq!(runs, Ok(Ok((1, 2, 1))));
        // A projection in memory refuses writes as well.
        CLOCK.set(Some(0));
        let refused = TelemetryDb::query_repo_dir(&data.repo, |db| {
            Ok::<_, String>(db.apply_pr_sync(&record).is_err())
        });
        CLOCK.set(None);
        assert_eq!(refused, Ok(Ok(true)));
    }

    #[test]
    fn a_pr_record_written_to_the_cache_is_not_reused() {
        let data = Data::new("pr");
        data.reused();
        let record: crate::schema::PrSyncRecord = serde_json::from_str(
            r#"{"schema_version":1,"repo":"demo","pr_number":7,"task_id":null,"merged":true,
                "review_rework_rounds":0,"first_review_passed":null,"commit_mappings":[]}"#,
        )
        .unwrap();

        // A failed write leaves the projection, so it can still be reused.
        let db = data.cache();
        db.conn
            .execute_batch(
                "CREATE TEMP TRIGGER refuse BEFORE INSERT ON main.pr_reviews
                 BEGIN SELECT RAISE(ABORT, 'refused'); END",
            )
            .unwrap();
        assert!(db.apply_pr_sync(&record).is_err());
        drop(db);
        assert!(data.reused());

        let db = data.cache();
        db.apply_pr_sync(&record).unwrap();
        assert_eq!(db.global_summary().unwrap().pr_rework.zero_round_prs, 1);
        drop(db);
        assert!(!data.reused());
        assert!(data.reused());
    }

    #[test]
    fn a_receipt_that_is_no_file_fails_every_query() {
        let data = Data::new("receipt");
        let drafts = data.root.join(".art/drafts");
        fs::create_dir_all(&drafts).unwrap();
        data.reused();
        assert!(data.reused());
        let receipt = drafts.join(format!("{RUN}.json"));
        fs::create_dir(&receipt).unwrap();
        for _ in 0..2 {
            settle();
            let direct = TelemetryDb::open_in_memory()
                .unwrap()
                .load_repo_dir(&data.repo);
            assert!(direct.is_err());
            assert_eq!(data.cache().refresh_repo_dir(&data.repo), direct);
        }
        fs::remove_dir(&receipt).unwrap();
        assert!(!data.reused());
        assert!(data.reused());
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
        let newest = Sources::of(&data.repo).unwrap().newest;
        for (age, stamped) in [
            (0, false),
            (SETTLED_NS - 1, false),
            (SETTLED_NS, false),
            (SETTLED_NS + 1, true),
        ] {
            CLOCK.set(Some(newest + age));
            db.refresh_repo_dir(&data.repo).unwrap();
            assert_eq!(db.state(SOURCES).unwrap().is_some(), stamped, "{age}");
        }
        db.set_state("mark", "1").unwrap();
        db.refresh_repo_dir(&data.repo).unwrap();
        assert!(db.state("mark").unwrap().is_some(), "reused");
        CLOCK.set(None);

        let sources = Sources::of(&data.repo).unwrap();
        assert!(!sources.drafts);
        // Nor is one with parts that could not be read, or with receipts
        // that were there only during the load.
        for state in [UNAVAILABLE_CONTEXT, INVALID_CONTEXT, DRAFT_ENDPOINTS] {
            db.load_repo_dir(&data.repo).unwrap();
            db.set_state(state, "{}").unwrap();
            db.stamp(&sources, 1).unwrap();
            assert_eq!(db.state(SOURCES).unwrap(), None, "{state}");
        }
    }

    #[test]
    fn only_a_file_in_the_place_of_the_local_state_means_no_receipts() {
        let data = Data::new("local");
        let local = data.root.join(".art");
        fs::write(&local, "x").unwrap();
        assert!(!data.reused());
        assert!(data.reused());
        #[cfg(unix)]
        {
            fs::remove_file(&local).unwrap();
            let _socket = std::os::unix::net::UnixListener::bind(&local).unwrap();
            assert!(Sources::of(&data.repo).is_none());
            assert!(data.cache().refresh_repo_dir(&data.repo).is_err());
        }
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
