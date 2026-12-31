//! Local, rebuildable catalog of which Run file holds each claim, source
//! anchor and counter stream.
//!
//! Claims are unique in a whole data repository. Checking a batch against
//! every other Run file would parse the full data repository on each import,
//! so the catalog remembers what each Run file holds and reparses a file
//! only when its fingerprint changes. Git checkouts, merges and rebases
//! therefore refresh their entries.
//!
//! Only a writer changes the catalog, and only while it holds the ingest
//! lock: it refreshes the catalog over a complete view of the data
//! repository when its transaction begins, so the claims it checks stay as
//! it read them until it commits. Content that cannot be read or classified
//! fails the write, and the refresh is rolled back.
//!
//! A reader never writes the catalog. [`StreamView`] reads it in one
//! read-only transaction, takes the entries of files whose fingerprint is
//! unchanged, and indexes changed or new files in memory. Whatever a reader
//! sees, even a file caught while it is replaced, therefore never changes
//! what a writer relies on. A file with a line that cannot be classified is
//! reported like an unreadable one, so a view through the catalog equals a
//! direct scan.
//!
//! A cumulative record whose counter stream key breaks the counter rules
//! may be a reading of any stream: its file is a candidate for every stream
//! query, as a direct scan would read it.
//!
//! A damaged cache, found by a writer when opening, refreshing or querying
//! it, is removed and rebuilt from the Run files, and the operation is
//! repeated once. Only a cache file that ART created is removed. A reader
//! that finds the cache unusable scans the Run files instead.
//!
//! The catalog lives in the data repository's local state directory. It is a
//! cache: JSONL stays the sole source of truth, and `validate` never reads
//! it. It does not defend against a local user who forges file metadata.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use rusqlite::{Connection, ErrorCode, params};

use crate::cache_file;
use crate::identity::Claim;
use crate::layout::{ReadLayout, SourceError, repo_sources, repo_sources_partial, repos_dir};
use crate::rules::CounterClass;
use crate::schema::EventEnvelope;

/// The version of the catalog: its layout, and every rule whose result it
/// stores for an unchanged file, namely what [`Indexed::of`] derives from its
/// records. A catalog of another version is rebuilt by a writer and not used by
/// a reader, so a rule change never leaves results of the old rule behind.
/// `tests::what_a_line_is_indexed_as_belongs_to_the_catalog_version` fails
/// when the derivation changes without a new version.
const CATALOG_VERSION: u32 = 22;
const CATALOG_FILE: &str = "catalog.sqlite";
/// The stream of files that hold a cumulative record of no known stream.
const SUSPECT_STREAM: &str = "";

/// What identifies one version of a Run file without reading it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Fingerprint {
    len: i64,
    mtime_ns: i64,
    /// Volume and file identity: replacing a file changes it.
    file_id: Vec<u8>,
    /// Status-change time: writing in place advances it.
    changed_ns: i64,
}

fn nanos(time: std::io::Result<std::time::SystemTime>) -> i64 {
    time.ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
}

impl Fingerprint {
    /// The fingerprint of an open file, read through its handle so that it
    /// describes the same file whose contents are read next.
    pub(crate) fn of(file: &File) -> std::io::Result<Self> {
        let meta = file.metadata()?;
        let (file_id, changed_ns) = platform_identity(file, &meta)?;
        Ok(Self {
            len: i64::try_from(meta.len()).unwrap_or(i64::MAX),
            mtime_ns: nanos(meta.modified()),
            file_id,
            changed_ns,
        })
    }

    /// When the file last changed, in nanoseconds of the Unix epoch.
    pub(crate) fn changed_at_ns(&self) -> i64 {
        #[cfg(windows)]
        {
            // `ChangeTime` counts 100 ns from 1601.
            const UNIX_EPOCH_TICKS: i64 = 116_444_736_000_000_000;
            self.changed_ns
                .saturating_sub(UNIX_EPOCH_TICKS)
                .saturating_mul(100)
        }
        #[cfg(unix)]
        {
            self.changed_ns
        }
        #[cfg(not(any(unix, windows)))]
        {
            self.changed_ns.max(self.mtime_ns)
        }
    }

    /// Add every part to a digest of several files.
    pub(crate) fn hash(&self, hash: &mut sha2::Sha256) {
        use sha2::Digest;
        for part in [self.len, self.mtime_ns, self.changed_ns] {
            hash.update(part.to_le_bytes());
        }
        hash.update((self.file_id.len() as u64).to_le_bytes());
        hash.update(&self.file_id);
    }
}

/// The volume and file identity of an open file. Empty where the platform has
/// none.
pub(crate) fn file_identity(file: &File) -> std::io::Result<Vec<u8>> {
    let (id, _) = platform_identity(file, &file.metadata()?)?;
    Ok(id)
}

#[cfg(unix)]
fn platform_identity(_: &File, meta: &fs::Metadata) -> std::io::Result<(Vec<u8>, i64)> {
    use std::os::unix::fs::MetadataExt;
    let mut id = meta.dev().to_le_bytes().to_vec();
    id.extend_from_slice(&meta.ino().to_le_bytes());
    let changed = meta
        .ctime()
        .saturating_mul(1_000_000_000)
        .saturating_add(meta.ctime_nsec());
    Ok((id, changed))
}

#[cfg(windows)]
fn platform_identity(file: &File, _: &fs::Metadata) -> std::io::Result<(Vec<u8>, i64)> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_BASIC_INFO, FILE_ID_INFO, FileBasicInfo, FileIdInfo, GetFileInformationByHandleEx,
    };
    let handle = file.as_raw_handle();
    // SAFETY: the handle belongs to `file`, which outlives both calls, and
    // each buffer has the size passed with it.
    let (id, basic) = unsafe {
        let mut id: FILE_ID_INFO = std::mem::zeroed();
        if GetFileInformationByHandleEx(
            handle,
            FileIdInfo,
            (&raw mut id).cast(),
            u32::try_from(size_of::<FILE_ID_INFO>()).unwrap_or(u32::MAX),
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let mut basic: FILE_BASIC_INFO = std::mem::zeroed();
        if GetFileInformationByHandleEx(
            handle,
            FileBasicInfo,
            (&raw mut basic).cast(),
            u32::try_from(size_of::<FILE_BASIC_INFO>()).unwrap_or(u32::MAX),
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        (id, basic)
    };
    let mut bytes = id.VolumeSerialNumber.to_le_bytes().to_vec();
    bytes.extend_from_slice(&id.FileId.Identifier);
    Ok((bytes, basic.ChangeTime))
}

#[cfg(not(any(unix, windows)))]
fn platform_identity(_: &File, meta: &fs::Metadata) -> std::io::Result<(Vec<u8>, i64)> {
    Ok((Vec::new(), nanos(meta.created())))
}

/// Lossless key of a path relative to the data repository: the platform's
/// native path bytes, never a lossy string.
pub(crate) fn path_key(relative: &Path) -> Vec<u8> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        relative.as_os_str().as_bytes().to_vec()
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        relative
            .as_os_str()
            .encode_wide()
            .flat_map(u16::to_le_bytes)
            .collect()
    }
}

fn path_from_key(key: &[u8]) -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(OsString::from_vec(key.to_vec()))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStringExt;
        let wide: Vec<u16> = key
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        PathBuf::from(OsString::from_wide(&wide))
    }
}

/// Why opening or refreshing the catalog failed.
pub(crate) enum CatalogError {
    /// The SQLite file is damaged or not a database; rebuilding fixes it.
    Damaged(String),
    /// A Run file holds a line that is not a record of any known form, so
    /// the data repository fails validation.
    Invalid(String),
    /// Anything else, such as an unreadable Run file or a locked database.
    Other(String),
}

impl CatalogError {
    pub(crate) fn message(self) -> String {
        match self {
            Self::Damaged(message) | Self::Invalid(message) | Self::Other(message) => message,
        }
    }
}

impl From<String> for CatalogError {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}

/// Whether a SQLite error means the cache file itself is unusable.
pub(crate) fn is_damaged(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

fn db_error(what: &str) -> impl Fn(rusqlite::Error) -> CatalogError + '_ {
    move |err| {
        let message = format!("{what}所有权目录失败: {err}");
        if is_damaged(&err) {
            CatalogError::Damaged(message)
        } else {
            CatalogError::Other(message)
        }
    }
}

/// The catalog as a writer holding the ingest lock uses it.
pub(crate) struct Catalog {
    root: PathBuf,
    path: PathBuf,
    conn: RefCell<Connection>,
}

impl Catalog {
    /// Open the catalog in `state_dir` and bring it up to date with every Run
    /// file of `data_root`.
    ///
    /// # Errors
    /// Fails when a Run file or directory cannot be read: claim uniqueness
    /// cannot be proven over an incomplete view.
    /// A Run file with a line that is not a record fails as
    /// [`CatalogError::Invalid`].
    pub(crate) fn open_complete(data_root: &Path, state_dir: &Path) -> Result<Self, CatalogError> {
        cache_file::remove_retired(
            &state_dir.join("ownership.sqlite"),
            &crate::cache_layouts::OWNERSHIP,
        );
        let path = state_dir.join(CATALOG_FILE);
        let attempt = || -> Result<Self, CatalogError> {
            let catalog = Self {
                root: data_root.to_path_buf(),
                path: path.clone(),
                conn: RefCell::new(Self::open_at(&path)?),
            };
            catalog.refresh()?;
            Ok(catalog)
        };
        match attempt() {
            Err(CatalogError::Damaged(cause)) => {
                // The cache is rebuilt from the Run files.
                cache_file::remove_damaged(&path, cache_file::CATALOG, &cause)?;
                attempt()
            }
            other => other,
        }
    }

    /// Run a query. When it finds the cache damaged, the cache is rebuilt
    /// from the Run files and the query runs once more.
    fn query<T>(&self, run: impl Fn(&Connection) -> Result<T, CatalogError>) -> Result<T, String> {
        let first = run(&self.conn.borrow());
        match first {
            Err(CatalogError::Damaged(cause)) => {
                self.rebuild(&cause).map_err(CatalogError::message)?;
                run(&self.conn.borrow()).map_err(CatalogError::message)
            }
            other => other.map_err(CatalogError::message),
        }
    }

    fn rebuild(&self, cause: &str) -> Result<(), CatalogError> {
        {
            let mut conn = self.conn.borrow_mut();
            // Release the damaged file before removing it.
            *conn = Connection::open_in_memory().map_err(db_error("打开"))?;
            cache_file::remove_damaged(&self.path, cache_file::CATALOG, cause)?;
            *conn = Self::open_at(&self.path)?;
        }
        self.refresh()
    }

    fn open_at(path: &Path) -> Result<Connection, CatalogError> {
        let mut conn = Connection::open(path).map_err(db_error("打开"))?;
        conn.busy_timeout(Duration::from_secs(30))
            .map_err(db_error("打开"))?;
        Self::initialize(&mut conn, path)?;
        Ok(conn)
    }

    fn initialize(conn: &mut Connection, path: &Path) -> Result<(), CatalogError> {
        // The ingest lock serializes writers. Keep the ownership check, reset,
        // markers and DDL in one transaction so readers never see a partial
        // layout. A current catalog needs only a read transaction.
        let tx = conn.transaction().map_err(db_error("初始化"))?;
        // Ownership is decided before anything is written, whatever the
        // layout version says.
        let owner = cache_file::ownership(&tx, cache_file::CATALOG, &crate::cache_layouts::CATALOG)
            .map_err(db_error("读取"))?;
        if !owner.may_reset() {
            return Err(CatalogError::Other(format!(
                "{} 不是 ART 创建的所有权目录，未作改动",
                path.display()
            )));
        }
        let version: u32 = tx
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(db_error("读取"))?;
        if owner != cache_file::Ownership::Ours || version != CATALOG_VERSION {
            crate::store::drop_schema(&tx).map_err(db_error("重置"))?;
            cache_file::mark(&tx, cache_file::CATALOG).map_err(db_error("写入"))?;
            tx.pragma_update(None, "user_version", CATALOG_VERSION)
                .map_err(db_error("写入"))?;
        }
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS files (
                path BLOB PRIMARY KEY,
                len INTEGER NOT NULL,
                mtime_ns INTEGER NOT NULL,
                file_id BLOB NOT NULL,
                changed_ns INTEGER NOT NULL,
                -- Why a line of the file cannot be classified, if one cannot.
                unclassified TEXT
            );
            CREATE TABLE IF NOT EXISTS claims (
                key TEXT NOT NULL,
                path BLOB NOT NULL,
                PRIMARY KEY (key, path)
            );
            CREATE INDEX IF NOT EXISTS claims_by_path ON claims (path);
            CREATE TABLE IF NOT EXISTS anchors (
                source TEXT NOT NULL,
                anchor TEXT NOT NULL,
                path BLOB NOT NULL,
                PRIMARY KEY (source, anchor, path)
            );
            CREATE INDEX IF NOT EXISTS anchors_by_path ON anchors (path);
            CREATE TABLE IF NOT EXISTS streams (
                stream TEXT NOT NULL,
                path BLOB NOT NULL,
                PRIMARY KEY (stream, path)
            );
            CREATE INDEX IF NOT EXISTS streams_by_path ON streams (path);",
        )
        .map_err(db_error("初始化"))?;
        tx.commit().map_err(db_error("提交"))
    }

    fn relative<'p>(&self, path: &'p Path) -> &'p Path {
        path.strip_prefix(&self.root).unwrap_or(path)
    }

    /// Bring the catalog up to date with every Run file, in one transaction.
    /// A Run file or directory that cannot be read, or a line that cannot be
    /// classified, fails the refresh and changes nothing.
    fn refresh(&self) -> Result<(), CatalogError> {
        let conn = self.conn.borrow();
        let repos = repos_dir(&self.root);
        let files = if repos
            .try_exists()
            .map_err(|err| format!("访问 {} 失败: {err}", repos.display()))?
        {
            let mut layout = ReadLayout::new(&repos);
            repo_sources(&mut layout, None)
                .map_err(SourceError::into_message)?
                .runs
        } else {
            Vec::new()
        };
        let known = known_files(&conn).map_err(db_error("读取"))?;
        // One transaction: a file's fingerprint is never paired with other
        // contents. The fingerprint is taken before the contents, so a file
        // that changes in between is read again on the next refresh.
        let tx = conn.unchecked_transaction().map_err(db_error("更新"))?;
        let mut present = HashSet::new();
        let mut unclassified = Vec::new();
        for file in &files {
            let key = path_key(self.relative(file));
            let (fingerprint, text) = read_if_changed(file, known.get(&key).map(|(f, _)| f))
                .map_err(|err| {
                    CatalogError::Other(format!("读取 {} 失败: {err}", file.display()))
                })?;
            present.insert(key.clone());
            let Some(text) = text else {
                if let Some((_, Some(reason))) = known.get(&key) {
                    unclassified.push(format!("{}: {reason}", file.display()));
                }
                continue;
            };
            let indexed = Indexed::of(&text)?;
            if let Some(reason) = &indexed.unclassified {
                unclassified.push(format!("{}: {reason}", file.display()));
                continue;
            }
            forget(&tx, &key)?;
            indexed.write(&tx, &key)?;
            tx.execute(
                "INSERT INTO files (path, len, mtime_ns, file_id, changed_ns, unclassified)
                 VALUES (?1, ?2, ?3, ?4, ?5, NULL)",
                params![
                    key,
                    fingerprint.len,
                    fingerprint.mtime_ns,
                    fingerprint.file_id,
                    fingerprint.changed_ns,
                ],
            )
            .map_err(db_error("更新"))?;
        }
        if !unclassified.is_empty() {
            // Dropping the transaction rolls the refresh back.
            return Err(CatalogError::Invalid(format!(
                "Run 文件含无法识别的记录，无法确认认领唯一: {}",
                unclassified.join("; ")
            )));
        }
        // A complete walk lists every Run file, so a file it did not list is
        // no longer one.
        for key in known.keys().filter(|key| !present.contains(*key)) {
            forget(&tx, key)?;
        }
        tx.commit().map_err(db_error("提交"))
    }

    fn paths(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<PathBuf>, String> {
        let keys: Vec<Vec<u8>> = self.query(|conn| {
            let mut stmt = conn.prepare_cached(sql).map_err(db_error("查询"))?;
            stmt.query_map(args, |row| row.get::<_, Vec<u8>>(0))
                .map_err(db_error("查询"))?
                .collect::<Result<_, _>>()
                .map_err(db_error("查询"))
        })?;
        Ok(keys
            .into_iter()
            .map(|key| self.root.join(path_from_key(&key)))
            .collect())
    }

    /// Another Run file that already holds `claim`, if any.
    pub(crate) fn other_owner(
        &self,
        claim: &Claim,
        target: &Path,
    ) -> Result<Option<PathBuf>, String> {
        let target = self.root.join(self.relative(target));
        Ok(self
            .paths("SELECT path FROM claims WHERE key = ?1", &[&claim.key()])?
            .into_iter()
            .find(|owner| *owner != target && !same_file(owner, &target)))
    }

    /// Run files of `run_id` other than `target`, in any repository and
    /// month: a Run has one file.
    pub(crate) fn other_run_files(
        &self,
        run_id: &str,
        target: &Path,
    ) -> Result<Vec<PathBuf>, String> {
        let name = format!("{run_id}.jsonl");
        let target = self.root.join(self.relative(target));
        Ok(self
            .paths("SELECT path FROM files ORDER BY path", &[])?
            .into_iter()
            .filter(|file| file.file_name().is_some_and(|n| n == name.as_str()))
            .filter(|file| *file != target && !same_file(file, &target))
            .collect())
    }

    /// A source other than `source` whose records hold `anchor` in a Run
    /// file other than `target`, with that file: the records that share an
    /// anchor are of one source.
    pub(crate) fn other_anchor_source(
        &self,
        source: &str,
        anchor: &str,
        target: &Path,
    ) -> Result<Option<(String, PathBuf)>, String> {
        let target = self.root.join(self.relative(target));
        let rows: Vec<(String, Vec<u8>)> = self.query(|conn| {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT source, path FROM anchors WHERE anchor = ?1 AND source != ?2 ORDER BY path",
                )
                .map_err(db_error("查询"))?;
            stmt.query_map(params![anchor, source], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(db_error("查询"))?
                .collect::<Result<_, _>>()
                .map_err(db_error("查询"))
        })?;
        Ok(rows
            .into_iter()
            .map(|(other, key)| (other, self.root.join(path_from_key(&key))))
            .find(|(_, file)| *file != target && !same_file(file, &target)))
    }

    /// Run files that hold records of one upstream source anchor.
    pub(crate) fn files_with_anchor(
        &self,
        source: &str,
        anchor: &str,
    ) -> Result<Vec<PathBuf>, String> {
        self.paths(
            "SELECT path FROM anchors WHERE source = ?1 AND anchor = ?2 ORDER BY path",
            &[&source, &anchor],
        )
    }
}

/// Catalog entries by path key: fingerprint and unclassified reason.
type KnownFiles = HashMap<Vec<u8>, (Fingerprint, Option<String>)>;

/// The fingerprint and unclassified reason of every file in the catalog.
fn known_files(conn: &Connection) -> rusqlite::Result<KnownFiles> {
    let mut stmt =
        conn.prepare("SELECT path, len, mtime_ns, file_id, changed_ns, unclassified FROM files")?;
    stmt.query_map([], |row| {
        Ok((
            row.get(0)?,
            (
                Fingerprint {
                    len: row.get(1)?,
                    mtime_ns: row.get(2)?,
                    file_id: row.get(3)?,
                    changed_ns: row.get(4)?,
                },
                row.get(5)?,
            ),
        ))
    })?
    .collect()
}

/// The fingerprint of `file`, and its contents unless the fingerprint equals
/// `known`.
fn read_if_changed(
    file: &Path,
    known: Option<&Fingerprint>,
) -> std::io::Result<(Fingerprint, Option<String>)> {
    let mut handle = File::open(file)?;
    let fingerprint = Fingerprint::of(&handle)?;
    if known == Some(&fingerprint) {
        return Ok((fingerprint, None));
    }
    let mut text = String::new();
    handle.read_to_string(&mut text)?;
    Ok((fingerprint, Some(text)))
}

/// A reader's view of which Run files may hold readings of each counter
/// stream. It reads the catalog without changing it.
pub(crate) struct StreamView {
    files: Vec<PathBuf>,
    /// The files with readings of each stream, as indices into `files`.
    by_stream: HashMap<String, Vec<usize>>,
    /// The files with a cumulative record of no known stream.
    suspect: Vec<usize>,
}

impl StreamView {
    /// Read the catalog in `state_dir` for every readable Run file of
    /// `data_root`. Returns the view and the parts that could not be read
    /// or classified.
    ///
    /// # Errors
    /// Fails when the catalog is missing, not ART's current catalog, or
    /// cannot be read; the caller then scans the Run files.
    pub(crate) fn read(data_root: &Path, state_dir: &Path) -> Result<(Self, Vec<String>), String> {
        let path = state_dir.join(CATALOG_FILE);
        if cache_file::header(&path, cache_file::CATALOG).ok() != Some(cache_file::Header::Owned) {
            return Err(format!("{} 不是可用的所有权目录", path.display()));
        }
        let fail = |err: rusqlite::Error| format!("读取所有权目录失败: {err}");
        let conn = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(fail)?;
        conn.busy_timeout(Duration::from_secs(30)).map_err(fail)?;
        // One read transaction: every entry comes from one committed state.
        let tx = conn.unchecked_transaction().map_err(fail)?;
        let version: u32 = tx
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .map_err(fail)?;
        if version != CATALOG_VERSION {
            return Err(format!("{} 的版本不是当前版本", path.display()));
        }
        let known = known_files(&tx).map_err(fail)?;
        let mut streams: HashMap<Vec<u8>, HashSet<String>> = HashMap::new();
        {
            let mut stmt = tx
                .prepare("SELECT path, stream FROM streams")
                .map_err(fail)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(fail)?;
            for row in rows {
                let (key, stream) = row.map_err(fail)?;
                streams.entry(key).or_default().insert(stream);
            }
        }
        drop(tx);
        let repos = repos_dir(data_root);
        let (runs, mut unreadable) = if repos
            .try_exists()
            .map_err(|err| format!("访问 {} 失败: {err}", repos.display()))?
        {
            let mut layout = ReadLayout::new(&repos);
            let sources =
                repo_sources_partial(&mut layout, None).map_err(SourceError::into_message)?;
            (sources.runs, sources.unreadable)
        } else {
            (Vec::new(), Vec::new())
        };
        let mut view = Self {
            files: Vec::new(),
            by_stream: HashMap::new(),
            suspect: Vec::new(),
        };
        for file in runs {
            let relative = file.strip_prefix(data_root).unwrap_or(&file);
            let key = path_key(relative);
            let entry = known.get(&key);
            let found = match read_if_changed(&file, entry.map(|(f, _)| f)) {
                Ok((_, None)) => match entry {
                    Some((_, Some(reason))) => Err(reason.clone()),
                    _ => Ok(streams.remove(&key).unwrap_or_default()),
                },
                Ok((_, Some(text))) => match Indexed::of(&text) {
                    Ok(Indexed {
                        unclassified: Some(reason),
                        ..
                    }) => Err(reason),
                    Ok(indexed) => Ok(indexed.streams),
                    Err(err) => Err(err.message()),
                },
                Err(err) => Err(format!("读取失败: {err}")),
            };
            match found {
                Ok(found) => view.add(file, found),
                Err(reason) => {
                    // Keep the gap, but inspect the readable prefix just as a
                    // direct scan does. It may contain a predecessor or a
                    // timestamp relevant to a comparison cutoff.
                    unreadable.push(format!("{}: {reason}", file.display()));
                    view.add(file, HashSet::from([SUSPECT_STREAM.to_owned()]));
                }
            }
        }
        Ok((view, unreadable))
    }

    fn add(&mut self, file: PathBuf, streams: HashSet<String>) {
        let index = self.files.len();
        self.files.push(file);
        for stream in streams {
            if stream == SUSPECT_STREAM {
                self.suspect.push(index);
            } else {
                self.by_stream.entry(stream).or_default().push(index);
            }
        }
    }

    /// Run files that may hold readings of any of the counter streams, each
    /// given as the JSON encoding of its key: files with readings of them,
    /// and files with a cumulative record of no known stream. In path order,
    /// each once.
    pub(crate) fn files_for<'s>(&self, streams: impl IntoIterator<Item = &'s str>) -> Vec<PathBuf> {
        let mut found: Vec<usize> = self.suspect.clone();
        for stream in streams {
            found.extend(self.by_stream.get(stream).into_iter().flatten());
        }
        let mut files: Vec<PathBuf> = found.into_iter().map(|i| self.files[i].clone()).collect();
        files.sort();
        files.dedup();
        files
    }
}

fn forget(tx: &rusqlite::Transaction<'_>, key: &[u8]) -> Result<(), CatalogError> {
    for table in ["files", "claims", "anchors", "streams"] {
        tx.execute(
            &format!("DELETE FROM {table} WHERE path = ?1"),
            params![key],
        )
        .map_err(db_error("更新"))?;
    }
    Ok(())
}

/// Index each side under a different key and look up only the opposite
/// side. Suffix positions may repeat across verified logs. A direct tool
/// at the same thread and ordinal cannot prove that it came from another log.
fn tool_aliases(event: &EventEnvelope) -> Option<(Claim, Claim)> {
    use crate::adapters::codex::tools;
    let direct = tools::is_direct(event);
    let position = if direct {
        crate::identity::RecordKey::decode(&event.ingest_event_id)
            .ok()?
            .described()
            .encode()
    } else {
        tools::suffix_position(event)?
    };
    let plain = Claim::Record(format!("direct-tool:{position}"));
    let suffix = Claim::Record(format!("bound-suffix:{position}"));
    Some(if direct {
        (plain, suffix)
    } else {
        (suffix, plain)
    })
}

// Scoped attempts already have their own claims. This additional index
// compares them only with a direct reader, even at different ordinals.
fn guarded_alias(call: &str) -> Claim {
    Claim::Record(format!("guarded-desktop-call:{call}"))
}

pub(crate) fn conflicting_claims(event: &EventEnvelope) -> impl Iterator<Item = Claim> {
    use crate::adapters::codex::tools;
    crate::identity::claims(event)
        .into_iter()
        .chain(tool_aliases(event).map(|(_, other)| other))
        .chain(tools::call_key(event).map(guarded_alias))
        .chain(tools::guarded_call(event).map(crate::identity::desktop_tool_claim))
}

/// What one Run file holds.
#[derive(Default)]
struct Indexed {
    claims: HashSet<String>,
    anchors: HashSet<(String, String)>,
    streams: HashSet<String>,
    /// Why a line cannot be classified, if one cannot: the claims of the
    /// file are then unknown.
    unclassified: Option<String>,
}

impl Indexed {
    fn of(text: &str) -> Result<Self, CatalogError> {
        let mut out = Self::default();
        let mut calls = crate::adapters::codex::tools::GuardedCalls::default();
        for (idx, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            // The record decoded as the writer, `validate` and the
            // projection decode it: a line they cannot read is unclassified.
            let event = match serde_json::from_str::<EventEnvelope>(line) {
                Ok(event) => event,
                Err(err) => {
                    out.unclassified
                        .get_or_insert_with(|| format!("第 {} 行无法识别: {err}", idx + 1));
                    continue;
                }
            };
            out.claims
                .extend(crate::identity::claims(&event).iter().map(Claim::key));
            if let Err(code) = calls.observe(&event) {
                out.unclassified.get_or_insert_with(|| code.to_owned());
            }
            if let Some((alias, _)) = tool_aliases(&event) {
                out.claims.insert(alias.key());
            }
            if let Some(call) = crate::adapters::codex::tools::guarded_call(&event) {
                out.claims.insert(guarded_alias(call).key());
            }
            // A record of a retired source is never read as usage, so its
            // anchor joins nothing.
            if crate::identity::retired_source(&event.ingest_event_id).is_none() {
                for (source, anchor) in crate::execution::meter_anchors(&event) {
                    out.anchors.insert((source.to_owned(), anchor.into_owned()));
                }
            }
            match crate::rules::counter_class(&event) {
                CounterClass::NotCounter => {}
                CounterClass::Stream(key) => {
                    out.streams.insert(key);
                }
                CounterClass::Suspect => {
                    out.streams.insert(SUSPECT_STREAM.to_owned());
                }
            }
        }
        out.claims.extend(calls.claims().map(|claim| claim.key()));
        Ok(out)
    }

    fn write(&self, tx: &rusqlite::Transaction<'_>, key: &[u8]) -> Result<(), CatalogError> {
        for claim in &self.claims {
            tx.execute(
                "INSERT OR IGNORE INTO claims (key, path) VALUES (?1, ?2)",
                params![claim, key],
            )
            .map_err(db_error("更新"))?;
        }
        for (source, anchor) in &self.anchors {
            tx.execute(
                "INSERT OR IGNORE INTO anchors (source, anchor, path) VALUES (?1, ?2, ?3)",
                params![source, anchor, key],
            )
            .map_err(db_error("更新"))?;
        }
        for stream in &self.streams {
            tx.execute(
                "INSERT OR IGNORE INTO streams (stream, path) VALUES (?1, ?2)",
                params![stream, key],
            )
            .map_err(db_error("更新"))?;
        }
        Ok(())
    }
}

/// Whether two paths name the same file, whatever their spelling. A path that
/// does not exist yet is compared through its existing parent directory.
pub(crate) fn same_file(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    fn resolved(path: &Path) -> Option<PathBuf> {
        fs::canonicalize(path).ok().or_else(|| {
            let parent = fs::canonicalize(path.parent()?).ok()?;
            Some(parent.join(path.file_name()?))
        })
    }
    match (resolved(a), resolved(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CATALOG_VERSION, Catalog, CatalogError, Indexed, SUSPECT_STREAM, path_from_key, path_key,
    };
    use crate::cache_file;
    use rusqlite::Connection;
    use std::path::Path;

    fn old_layout(conn: &Connection) {
        cache_file::mark(conn, cache_file::CATALOG).unwrap();
        conn.execute_batch("PRAGMA user_version=1; CREATE TABLE previous AS SELECT 42 AS n;")
            .unwrap();
    }

    fn previous_value(conn: &Connection) -> i32 {
        conn.query_row("SELECT n FROM previous", [], |r| r.get(0))
            .unwrap()
    }

    fn layout(conn: &Connection) -> (i32, u32, usize) {
        conn.query_row(
            "SELECT application_id, user_version,
                    (SELECT count(*) FROM sqlite_master WHERE sql IS NOT NULL)
             FROM pragma_application_id, pragma_user_version",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap()
    }

    #[test]
    fn failed_catalog_ddl_rolls_back_creation_and_upgrade() {
        let path = Path::new(":memory:");
        for stale in [false, true] {
            let mut conn = Connection::open_in_memory().unwrap();
            if stale {
                old_layout(&conn);
            }
            let before = layout(&conn);
            // Enough space for the markers and first tables, but not all indexes.
            conn.execute_batch("PRAGMA max_page_count=6").unwrap();
            let err = Catalog::initialize(&mut conn, path).unwrap_err().message();
            assert!(err.starts_with("初始化所有权目录失败"), "{err}");
            assert!(conn.is_autocommit());
            assert_eq!(layout(&conn), before);
            if stale {
                assert_eq!(previous_value(&conn), 42);
            }
            conn.execute_batch("PRAGMA max_page_count=10000").unwrap();
            Catalog::initialize(&mut conn, path)
                .map_err(CatalogError::message)
                .unwrap();
            assert_eq!(layout(&conn), (cache_file::CATALOG, CATALOG_VERSION, 7));
        }
    }

    fn catalog_path(label: &str) -> std::path::PathBuf {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "art-catalog-{label}-{}-{stamp}.sqlite",
            std::process::id()
        ))
    }

    #[test]
    fn a_reader_blocking_catalog_commit_leaves_the_old_layout_retryable() {
        let path = catalog_path("reader");
        let mut writer = Connection::open(&path).unwrap();
        writer.execute_batch("PRAGMA journal_mode=DELETE").unwrap();
        writer.busy_timeout(std::time::Duration::ZERO).unwrap();
        old_layout(&writer);
        let mut reader = Connection::open(&path).unwrap();
        let snapshot = reader.transaction().unwrap();
        // Hold a real read lock until the writer has attempted COMMIT.
        assert_eq!(previous_value(&snapshot), 42);
        let err = Catalog::initialize(&mut writer, &path)
            .unwrap_err()
            .message();
        assert!(err.starts_with("提交所有权目录失败"), "{err}");
        assert!(writer.is_autocommit());
        assert_eq!(previous_value(&snapshot), 42);
        snapshot.commit().unwrap();
        assert_eq!(previous_value(&writer), 42);
        Catalog::initialize(&mut writer, &path)
            .map_err(CatalogError::message)
            .unwrap();
        assert_eq!(layout(&reader), (cache_file::CATALOG, CATALOG_VERSION, 7));
        drop((writer, reader));
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn reopening_a_current_catalog_needs_no_write() {
        let path = catalog_path("current");
        let mut conn = Catalog::open_at(&path)
            .map_err(CatalogError::message)
            .unwrap();
        conn.execute_batch("PRAGMA query_only=ON").unwrap();
        Catalog::initialize(&mut conn, &path)
            .map_err(CatalogError::message)
            .unwrap();
        drop(conn);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn a_matching_version_does_not_authorize_a_foreign_catalog() {
        let path = catalog_path("foreign");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE unrelated AS SELECT 42 AS n;")
            .unwrap();
        conn.pragma_update(None, "user_version", CATALOG_VERSION)
            .unwrap();
        drop(conn);
        let bytes = std::fs::read(&path).unwrap();
        assert!(matches!(
            Catalog::open_at(&path),
            Err(CatalogError::Other(_))
        ));
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::remove_file(path).unwrap();
    }

    /// What [`Indexed::of`] derives from a Run file, in a stable form.
    fn indexed(line: &str) -> String {
        match Indexed::of(line) {
            Ok(i) => {
                let sorted = |items: Vec<String>| {
                    let mut items = items;
                    items.sort_unstable();
                    items.join(" ")
                };
                let claims = sorted(i.claims.into_iter().collect());
                let anchors = sorted(
                    i.anchors
                        .into_iter()
                        .map(|(s, a)| format!("{s}/{a}"))
                        .collect(),
                );
                let streams = sorted(
                    i.streams
                        .into_iter()
                        .map(|s| {
                            if s == SUSPECT_STREAM {
                                "suspect".to_owned()
                            } else {
                                s
                            }
                        })
                        .collect(),
                );
                format!(
                    "claims=[{claims}] anchors=[{anchors}] streams=[{streams}] unclassified={}",
                    i.unclassified.is_some()
                )
            }
            Err(err) => format!("error: {}", err.message()),
        }
    }

    #[test]
    fn what_a_line_is_indexed_as_belongs_to_the_catalog_version() {
        // A catalog keeps these results for files that did not change. When
        // this table changes, raise CATALOG_VERSION and record the new table
        // under it, so catalogs of the old rule are rebuilt.
        let run = crate::run_id::encode_run_id(1_800_000_000_001, [1; 10]).unwrap();
        let log = concat!(
            r#"{"type":"thread.started","thread_id":"th"}"#,
            "
",
            r#"{"timestamp_ms":100,"type":"turn.completed","model":"m","effort":"low","usage":{"input_tokens":10,"output_tokens":1}}"#,
            "
",
        );
        let events =
            crate::adapters::codex::parse_codex_jsonl(&run, Some("e1"), "prod", None, "0", log)
                .unwrap();
        let reading = serde_json::to_value(&events[0]).unwrap();
        let edited = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut value = reading.clone();
            change(&mut value);
            value.to_string()
        };
        let ended = serde_json::json!({
            "schema_version": 3,
            "ingest_event_id": format!("art_cli:{run}:run_ended"),
            "native_event_id": null,
            "run_id": run,
            "recorded_at_ms": 10,
            "event_type": "run_ended",
            "status": "succeeded",
            "ended_at_ms": 10,
            "run_wall_time_ms": 9,
            "known_wait_time_ms": null,
            "provenance": {
                "source": "art_cli",
                "producer_instance_id": run,
                "metric_mode": "delta",
                "scope": "run_self",
                "completeness": "complete",
                "adapter_version": "test"
            }
        });
        let with_ended = |change: &dyn Fn(&mut serde_json::Value)| {
            let mut value = ended.clone();
            change(&mut value);
            value.to_string()
        };
        let turn = serde_json::json!({
            "schema_version": 3,
            "ingest_event_id": "claude_code_session_events:turn:r1:claude-opus-5-6",
            "native_event_id": "r1",
            "run_id": run,
            "recorded_at_ms": 10,
            "event_type": "request_completed",
            "request_id": "r",
            "raw_model_id": "claude-opus-5-6",
            "effort": reading["effort"].clone(),
            "status": "succeeded",
            "usage": reading["usage"].clone(),
            "provenance": {
                "source": "claude_code_session_events",
                "producer_instance_id": "prod",
                "source_anchor": "src_a69b32d57f1a6e9ead31b3687f1504e0",
                "metric_mode": "delta",
                "scope": "run_self",
                "completeness": "complete",
                "adapter_version": "test"
            }
        })
        .to_string();
        let compaction = serde_json::json!({
            "schema_version": 3,
            "ingest_event_id": "claude_code_transcript:compact_req:req_1",
            "native_event_id": "req_1",
            "run_id": run,
            "recorded_at_ms": 10,
            "event_type": "request_completed",
            "request_id": "r",
            "raw_model_id": "claude-opus-5-6",
            "effort": reading["effort"].clone(),
            "status": "succeeded",
            "usage": reading["usage"].clone(),
            "provenance": {
                "source": "claude_code_transcript",
                "producer_instance_id": "prod",
                "source_anchor": "src_a69b32d57f1a6e9ead31b3687f1504e0",
                "metric_mode": "delta",
                "scope": "run_self",
                "completeness": "complete",
                "adapter_version": "test"
            }
        })
        .to_string();
        let native = crate::adapters::codex::parse_codex_jsonl(
            &run,
            None,
            "prod",
            None,
            "0",
            r#"{"type":"session_meta","payload":{"id":"th"}}
{"type":"response_item","payload":{"type":"function_call","call_id":"c1","name":"lookup"}}"#,
        )
        .unwrap();
        let revision = crate::adapters::codex::parse_codex_jsonl(
            &run,
            None,
            "prod",
            None,
            "0",
            r#"{"type":"session_meta","payload":{"id":"th"}}
{"type":"token_usage_record","payload":{"response_id":"r","usage":{"input_tokens":1,"output_tokens":1}}}
{"type":"token_usage_record","payload":{"response_id":"r","model":"demo","usage":{"input_tokens":1,"output_tokens":1}}}"#,
        ).unwrap().into_iter().find(|e| e.ingest_event_id.ends_with(":metadata:2")).unwrap();
        let scope = crate::identity::PublicAnchor::derive("test", "scope");
        let call = crate::outcomes::call(&scope, "call");
        let attempt = crate::outcomes::native_attempt(&call);
        let initiation =
            crate::schema::ExecutionFact::Outcome(Box::new(crate::outcomes::Fact::ToolAttempt {
                scope,
                call,
                attempt: attempt.clone(),
                request: None,
            }))
            .event(&run, 1);
        let suffix = crate::schema::ExecutionFact::Outcome(Box::new(
            crate::outcomes::Fact::CodexToolPosition {
                attempt,
                thread: crate::identity::PublicAnchor::parse(native[0].source_anchor().unwrap())
                    .unwrap(),
                log: Some(crate::identity::PublicAnchor::derive("test", "suffix")),
                ordinal: 1,
                desktop_call: Some(
                    crate::identity::PublicAnchor::parse(
                        crate::adapters::codex::tools::call_key(&native[0]).unwrap(),
                    )
                    .unwrap(),
                ),
            },
        ))
        .event(&run, 1);
        // The scope and digest live on different lines, in arbitrary order.
        let suffix = serde_json::to_string(&suffix).unwrap();
        let initiation = serde_json::to_string(&initiation).unwrap();
        let joined = format!("{suffix}\n{initiation}");
        assert_eq!(
            indexed(&joined),
            indexed(&format!("{initiation}\n{suffix}"))
        );
        let cases = [
            ("reading", reading.to_string()),
            ("native tool", serde_json::to_string(&native[0]).unwrap()),
            ("suffix tool", joined),
            (
                "response revision",
                serde_json::to_string(&revision).unwrap(),
            ),
            (
                "forged owner",
                edited(&|v| v["counter_stream"]["owner_id"] = "forged".into()),
            ),
            (
                "no stream key",
                edited(&|v| {
                    v.as_object_mut().unwrap().remove("counter_stream");
                }),
            ),
            (
                "retired reading",
                edited(&|v| {
                    v["ingest_event_id"] = "claude_code_otel:id:e1".into();
                    v["provenance"]["source"] = "claude_code_otel".into();
                    v["counter_stream"]["source"] = "claude_code_otel".into();
                }),
            ),
            ("run ended", ended.to_string()),
            (
                "run ended, removed nulls",
                with_ended(&|v| {
                    for key in ["usage_summary", "raw_usage", "cost_usd", "cost_basis"] {
                        v[key] = serde_json::Value::Null;
                    }
                }),
            ),
            (
                "run ended, removed summary",
                with_ended(&|v| v["usage_summary"] = serde_json::json!({"input_tokens": 1})),
            ),
            (
                "task linked",
                serde_json::json!({
                    "schema_version": 3,
                    "ingest_event_id": format!("art_cli:{run}:task:gh%3Aillusion-tech/demo#1"),
                    "native_event_id": null,
                    "run_id": run,
                    "recorded_at_ms": null,
                    "event_type": "task_linked",
                    "task_id": "gh:illusion-tech/demo#1"
                })
                .to_string(),
            ),
            ("session event turn", turn),
            ("transcript compaction", compaction),
            (
                "planner origin",
                serde_json::to_string(
                    &crate::schema::ExecutionFact::PlannerOrigin(Box::new(
                        crate::observations::planner::Origin {
                            subject: crate::identity::PublicAnchor::derive("test", "subject"),
                            interval: Some(crate::identity::PublicAnchor::derive(
                                "test", "interval",
                            )),
                            tools: vec![crate::identity::PublicAnchor::derive("test", "tool")],
                        },
                    ))
                    .event(&run, 1),
                )
                .unwrap(),
            ),
            ("identity only", r#"{"ingest_event_id":"X"}"#.to_owned()),
            ("not JSON", "{".to_owned()),
        ];
        let table: Vec<(&str, String)> = cases
            .iter()
            .map(|(label, line)| (*label, indexed(line)))
            .collect();
        let expected: (u32, Vec<(&str, &str)>) = (
            22,
            vec![
                (
                    "reading",
                    r#"claims=[id:codex_cli_jsonl:src_a69b32d57f1a6e9ead31b3687f1504e0:exe_8d19ad4f7b6c3571c72a51a8d87f7da7:rec:1] anchors=[codex_cli_jsonl/codex-usage:src_9734860a082e074b2c707dac72030b97 codex_cli_jsonl/src_a69b32d57f1a6e9ead31b3687f1504e0] streams=[{"source":"codex_cli_jsonl","source_anchor":"src_a69b32d57f1a6e9ead31b3687f1504e0","scope":"session_total","owner_id":"src_a69b32d57f1a6e9ead31b3687f1504e0","metric_name":"turn.completed.usage","dimensions_canonical":{},"counter_start_time":"0"}] unclassified=false"#,
                ),
                (
                    "native tool",
                    "claims=[id:codex_desktop_jsonl:src_9734860a082e074b2c707dac72030b97:ord:1 id:direct-tool:codex_desktop_jsonl:src_9734860a082e074b2c707dac72030b97:ord:1 msg:art-desktop-tool:src_42e8ebb5abf4db2f4761191818d6da6a] anchors=[codex_desktop_jsonl/src_9734860a082e074b2c707dac72030b97] streams=[] unclassified=false",
                ),
                (
                    "suffix tool",
                    "claims=[id:art_cli:run_01mcc5rm01040g2081040g2081:execution:ctx_158e442703962064599b6083edbf81dd id:art_cli:run_01mcc5rm01040g2081040g2081:execution:ctx_251a4b277c66953467022489d3432d50 id:bound-suffix:codex_desktop_jsonl:src_9734860a082e074b2c707dac72030b97:ord:1 id:codex-rollout:src_f4591f93a86ef8ae0e8ef3656a5a667d:1 id:guarded-desktop-call:src_42e8ebb5abf4db2f4761191818d6da6a id:scoped-desktop-call:src_584f0a83c9b12a84f7ef0b5255f3df6f:src_42e8ebb5abf4db2f4761191818d6da6a id:tool-attempt:src_bd386d28d7386f25ff307b9d5090ee43 msg:art-tool-call:src_8b761556c24629b328925d77e1b88703] anchors=[] streams=[] unclassified=false",
                ),
                (
                    "response revision",
                    "claims=[id:codex_desktop_jsonl:src_9734860a082e074b2c707dac72030b97:ord:1 id:codex_desktop_jsonl:src_9734860a082e074b2c707dac72030b97:ord:1:metadata:2] anchors=[codex_desktop_jsonl/codex-usage:src_9734860a082e074b2c707dac72030b97 codex_desktop_jsonl/src_9734860a082e074b2c707dac72030b97] streams=[] unclassified=false",
                ),
                (
                    "forged owner",
                    r#"claims=[id:codex_cli_jsonl:src_a69b32d57f1a6e9ead31b3687f1504e0:exe_8d19ad4f7b6c3571c72a51a8d87f7da7:rec:1] anchors=[codex_cli_jsonl/codex-usage:src_9734860a082e074b2c707dac72030b97 codex_cli_jsonl/src_a69b32d57f1a6e9ead31b3687f1504e0] streams=[suspect] unclassified=false"#,
                ),
                (
                    "no stream key",
                    r#"claims=[id:codex_cli_jsonl:src_a69b32d57f1a6e9ead31b3687f1504e0:exe_8d19ad4f7b6c3571c72a51a8d87f7da7:rec:1] anchors=[codex_cli_jsonl/src_a69b32d57f1a6e9ead31b3687f1504e0] streams=[suspect] unclassified=false"#,
                ),
                (
                    "retired reading",
                    "claims=[id:claude_code_otel:id:e1] anchors=[] streams=[] unclassified=false",
                ),
                (
                    "run ended",
                    "claims=[id:art_cli:run_01mcc5rm01040g2081040g2081:run_ended] anchors=[] streams=[] unclassified=false",
                ),
                (
                    "run ended, removed nulls",
                    "claims=[id:art_cli:run_01mcc5rm01040g2081040g2081:run_ended] anchors=[] streams=[] unclassified=false",
                ),
                (
                    "run ended, removed summary",
                    "claims=[] anchors=[] streams=[] unclassified=true",
                ),
                (
                    "task linked",
                    "claims=[id:art_cli:run_01mcc5rm01040g2081040g2081:task:gh%3Aillusion-tech/demo#1] anchors=[] streams=[] unclassified=false",
                ),
                (
                    "session event turn",
                    "claims=[id:claude_code_session_events:turn:r1:claude-opus-5-6 turn:claude_code_session_events:r1] anchors=[claude_code_session_events/src_a69b32d57f1a6e9ead31b3687f1504e0] streams=[] unclassified=false",
                ),
                (
                    "transcript compaction",
                    "claims=[id:claude_code_transcript:compact_req:req_1 msg:claude_code_transcript:src_21dd6d88c00dbaa4a8a9cccfb8f79f23] anchors=[claude_code_transcript/src_a69b32d57f1a6e9ead31b3687f1504e0] streams=[] unclassified=false",
                ),
                (
                    "planner origin",
                    "claims=[id:art_cli:run_01mcc5rm01040g2081040g2081:execution:ctx_53b2e2c7f625d993d160db93f8e08fa2 msg:art-planner-origin:src_6824dd2267b938d69f7315d5ffb7b840 msg:art-planner-origin:src_fa5522189d9b534b45c2f84db0ee8045] anchors=[] streams=[] unclassified=false",
                ),
                (
                    "identity only",
                    "claims=[] anchors=[] streams=[] unclassified=true",
                ),
                (
                    "not JSON",
                    "claims=[] anchors=[] streams=[] unclassified=true",
                ),
            ],
        );
        let expected_table: Vec<(&str, String)> = expected
            .1
            .iter()
            .map(|(label, found)| (*label, (*found).to_owned()))
            .collect();
        assert_eq!(
            (CATALOG_VERSION, table),
            (expected.0, expected_table),
            "the catalog derives other results: raise CATALOG_VERSION"
        );
    }

    /// A catalog of version 7 indexed a `run_ended` with a usage summary as
    /// readable, and keeps that entry for the unchanged file. After the
    /// upgrade neither a reader nor a writer may use it.
    #[test]
    fn a_version_7_entry_for_a_removed_run_ended_field_is_never_used() {
        use super::{CATALOG_FILE, Fingerprint, StreamView};
        let root = std::env::temp_dir().join(format!(
            "art-catalog-upgrade-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let state = root.join(".art");
        std::fs::create_dir_all(&state).unwrap();
        let run = crate::run_id::encode_run_id(1_800_000_000_001, [1; 10]).unwrap();
        let file = crate::layout::repos_dir(&root)
            .join("demo")
            .join("runs")
            .join("2026-12")
            .join(format!("{run}.jsonl"));
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let line = |extra: &str| {
            format!(
                r#"{{"schema_version":3,"ingest_event_id":"art_cli:{run}:run_ended","native_event_id":null,"run_id":"{run}","recorded_at_ms":10,"event_type":"run_ended","status":"succeeded","ended_at_ms":10,"run_wall_time_ms":9,"known_wait_time_ms":null,{extra}"provenance":{{"source":"art_cli","producer_instance_id":"{run}","metric_mode":"delta","scope":"run_self","completeness":"complete","adapter_version":"test"}}}}"#
            ) + "
"
        };
        std::fs::write(&file, line("")).unwrap();
        assert!(Catalog::open_complete(&root, &state).is_ok());
        // The same bytes as an earlier version indexed them: a summary that
        // no report reads, entered as readable under the file's fingerprint.
        std::fs::write(&file, line(r#""usage_summary":{"input_tokens":1},"#)).unwrap();
        let stale = |version: u32| {
            let print = Fingerprint::of(&std::fs::File::open(&file).unwrap()).unwrap();
            let conn = rusqlite::Connection::open(state.join(CATALOG_FILE)).unwrap();
            // The catalog holds this one file.
            let changed = conn
                .execute(
                    "UPDATE files SET len = ?1, mtime_ns = ?2, file_id = ?3, changed_ns = ?4,
                        unclassified = NULL",
                    rusqlite::params![print.len, print.mtime_ns, print.file_id, print.changed_ns],
                )
                .unwrap();
            assert_eq!(changed, 1);
            conn.pragma_update(None, "user_version", version).unwrap();
        };
        // The entry is trusted only by the version that wrote it.
        stale(CATALOG_VERSION);
        let (_, unreadable) = StreamView::read(&root, &state).unwrap();
        assert!(unreadable.is_empty(), "{unreadable:?}");
        stale(7);
        assert!(StreamView::read(&root, &state).is_err());
        let refused = Catalog::open_complete(&root, &state)
            .err()
            .unwrap()
            .message();
        assert!(refused.contains("已从 run_ended 移除"), "{refused}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn path_keys_round_trip() {
        let path = Path::new("data").join("v1").join("ünï").join("run.jsonl");
        assert_eq!(path_from_key(&path_key(&path)), path);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_paths_round_trip() {
        use std::ffi::OsString;
        use std::os::unix::ffi::OsStringExt;
        let path = std::path::PathBuf::from(OsString::from_vec(b"repo-\xff/run.jsonl".to_vec()));
        assert_eq!(path_from_key(&path_key(&path)), path);
    }
}
