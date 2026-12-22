//! 同目录临时文件原子替换与单写者锁实现。
//!
//! 约束：
//! - 单写者：对同一配置目录或同一 Run 文件的并发写入被拒绝（fail-closed）；持有者被强制结束后，
//!   锁由下一个进程接管；
//! - 所有关键持久化文件（`config.json`、`producers.json`、`<run_id>.jsonl`）先写同目录临时文件，
//!   完整写入并 `sync_all` 后再原子替换目标文件，防止中途短写破坏已有记录。

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Version of the mark that a release with recoverable locks writes.
const LOCK_MARK: u32 = 1;

/// The content of a lock file whose holder also holds an operating-system
/// file lock, its guard. Releases up to 0.10.0 write `pid=<n>` instead and
/// hold no guard.
#[derive(serde::Serialize, serde::Deserialize)]
struct LockMark {
    art_lock: u32,
    /// Windows and WSL reach the same files but do not see each other's file
    /// locks, so a guard proves nothing about a holder on another system.
    os: String,
    pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<serde_json::Value>,
}

impl LockMark {
    fn new(note: Option<serde_json::Value>) -> Self {
        Self {
            art_lock: LOCK_MARK,
            os: std::env::consts::OS.to_owned(),
            pid: std::process::id(),
            note,
        }
    }

    /// The mark in the lock file at `path`, if a process of this system wrote
    /// it. Any other content, an empty file included, is no mark.
    fn read(path: &Path) -> std::io::Result<Option<Self>> {
        if !fs::symlink_metadata(path)?.is_file() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(64 * 1024)
            .read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice::<Self>(&bytes)
            .ok()
            .filter(|mark| mark.art_lock == LOCK_MARK && mark.os == std::env::consts::OS))
    }

    fn line(&self) -> Result<String, String> {
        let text = serde_json::to_string(self).map_err(|err| format!("序列化锁标记失败: {err}"))?;
        Ok(format!("{text}\n"))
    }
}

/// A lock file for one writer. A second writer is refused.
///
/// The existence of the lock file keeps out releases up to 0.10.0 and
/// processes on another system. Its holder also holds a guard, an
/// operating-system file lock that ends with the process. A lock file left by
/// a killed process is therefore taken over: it carries a [`LockMark`], and
/// whoever holds the guard knows that no process on this system holds the
/// lock. A lock file without a mark of this system is never taken over.
#[derive(Debug)]
pub struct SingleWriterLock {
    path: PathBuf,
    /// Where a new lock file is written before it takes its place.
    stage: Option<PathBuf>,
    interrupted: Option<serde_json::Value>,
    /// Dropped after the lock file is removed.
    _guard: Option<ProcessLock>,
}

impl SingleWriterLock {
    /// Take the lock at `lock_path`, creating its directory. Its guard lies
    /// beside it, at `<lock_path>.guard`, and stays in place.
    ///
    /// # Errors
    /// Fails with `lock_held` when another process holds the lock, and with
    /// `lock_unverified` when the lock file may belong to an earlier release
    /// or to another system.
    pub fn acquire(lock_path: &Path) -> Result<Self, String> {
        Self::with_guard(
            lock_path,
            &suffixed(lock_path, ".guard"),
            PROCESS_LOCK_GRACE,
        )
    }

    /// Take the lock with a guard elsewhere, waiting up to `wait` for the
    /// guard. The directory of the lock file must exist.
    pub(crate) fn with_guard(
        lock_path: &Path,
        guard_path: &Path,
        wait: std::time::Duration,
    ) -> Result<Self, String> {
        let guard =
            ProcessLock::acquire_within(guard_path, wait)?.ok_or_else(|| lock_held(lock_path))?;
        Self::place(lock_path, suffixed(guard_path, ".new"), Some(guard))
    }

    /// Take the lock of one Run file in a data repository whose ingest lock
    /// the caller holds until this lock is dropped. The ingest lock is the
    /// guard of every Run lock, so the marked ones of other Runs in the same
    /// directory have no holder either. They are removed, because a Run whose
    /// start was killed is not written again.
    pub(crate) fn under_ingest_lock(lock_path: &Path, ingest: &IngestLock) -> Result<Self, String> {
        let lock = Self::place(lock_path, suffixed(&ingest.path, ".new"), None)?;
        let siblings = lock_path.parent().and_then(|dir| fs::read_dir(dir).ok());
        for entry in siblings.into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().ends_with(".jsonl.lock")
                && Some(entry.file_name().as_os_str()) != lock_path.file_name()
                && LockMark::read(&path).is_ok_and(|mark| mark.is_some())
            {
                let _ = fs::remove_file(path);
            }
        }
        Ok(lock)
    }

    /// Take the lock without a guard, as releases up to 0.10.0 do: a lock
    /// file that a killed process leaves is not taken over.
    pub(crate) fn without_guard(lock_path: &Path) -> Result<Self, String> {
        let text = format!("pid={}\n", std::process::id());
        if !create_lock_file(lock_path, &text)? {
            return Err(lock_unverified(lock_path));
        }
        Ok(Self {
            path: lock_path.to_path_buf(),
            stage: None,
            interrupted: None,
            _guard: None,
        })
    }

    /// Create the lock file, or take over the one that an interrupted process
    /// left. The caller holds the guard, so nobody else writes `stage`.
    fn place(lock_path: &Path, stage: PathBuf, guard: Option<ProcessLock>) -> Result<Self, String> {
        let interrupted = if create_marked(&stage, lock_path)? {
            None
        } else {
            let mark = LockMark::read(lock_path).map_err(|err| match err.kind() {
                // An earlier release just released it.
                ErrorKind::NotFound => lock_held(lock_path),
                _ => format!("读取锁文件 {} 失败: {err}", lock_path.display()),
            })?;
            // The file stays as it is, so no other release can slip in and
            // the note is kept until it is replaced or the lock released.
            mark.ok_or_else(|| lock_unverified(lock_path))?.note
        };
        Ok(Self {
            path: lock_path.to_path_buf(),
            stage: Some(stage),
            interrupted,
            _guard: guard,
        })
    }

    /// Record in the lock file what the holder is about to do. The next
    /// holder reads it with [`Self::interrupted`] if this one is killed.
    pub(crate) fn note(&self, note: serde_json::Value) -> Result<(), String> {
        let stage = self
            .stage
            .as_deref()
            .ok_or("锁没有持有证明，不能写入标记")?;
        write_stage(stage, &LockMark::new(Some(note)).line()?)?;
        fs::rename(stage, &self.path).map_err(|err| {
            let _ = fs::remove_file(stage);
            format!("更新锁文件 {} 失败: {err}", self.path.display())
        })
    }

    /// The note of the killed process whose lock file was taken over.
    pub(crate) fn interrupted(&self) -> Option<&serde_json::Value> {
        self.interrupted.as_ref()
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for SingleWriterLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// Write the content of a lock file before it takes its place.
fn write_stage(stage: &Path, text: &str) -> Result<(), String> {
    // Removed first: it can still be linked to the lock file that a killed
    // process was creating.
    match fs::remove_file(stage) {
        Err(err) if err.kind() != ErrorKind::NotFound => {
            return Err(format!("清理 {} 失败: {err}", stage.display()));
        }
        _ => {}
    }
    fs::write(stage, text).map_err(|err| format!("写入 {} 失败: {err}", stage.display()))
}

/// Publish a marked lock file in one step, so that a process killed here
/// leaves no file without a mark. `false` means that the file exists.
fn create_marked(stage: &Path, lock_path: &Path) -> Result<bool, String> {
    create_marked_by(stage, lock_path, |from, to| fs::hard_link(from, to))
}

fn create_marked_by(
    stage: &Path,
    lock_path: &Path,
    link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<bool, String> {
    let text = LockMark::new(None).line()?;
    write_stage(stage, &text)?;
    let linked = link(stage, lock_path);
    let _ = fs::remove_file(stage);
    match linked {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(false),
        // Not every file system has hard links.
        Err(_) => create_lock_file(lock_path, &text),
    }
}

/// Create a lock file and write its content. `false` means that it exists.
fn create_lock_file(path: &Path, text: &str) -> Result<bool, String> {
    let failed = |err| format!("创建锁文件 {} 失败: {err}", path.display());
    let mut file = match OpenOptions::new().write(true).create_new(true).open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::AlreadyExists => return Ok(false),
        Err(err) => return Err(failed(err)),
    };
    if let Err(err) = file.write_all(text.as_bytes()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(failed(err));
    }
    Ok(true)
}

fn lock_held(path: &Path) -> String {
    format!(
        "检测到并发写入冲突：另一个 art 进程正持有 `{}`，请等它结束后重试 (lock_held)",
        path.display()
    )
}

fn lock_unverified(path: &Path) -> String {
    format!(
        "检测到并发写入冲突：锁文件 `{}` 可能属于 art 0.10.0 或更早版本，或属于另一系统（如 WSL）中的 art，无法确认其持有者已退出；请先确认没有 art 进程在写入，再删除该文件并重试 (lock_unverified)",
        path.display()
    )
}

/// 将完整字节内容写入同目录临时文件并原子替换目标路径。
pub fn write_bytes_atomic(target: &Path, bytes: &[u8]) -> Result<(), String> {
    write_bytes_atomic_inner(target, bytes, Original::Any, None)
}

enum Original<'a> {
    Any,
    Absent,
    Replace(&'a [u8]),
    Append(&'a [u8]),
}

/// 完整替换已核验的记录。新建时也必须确认目标没有在预检后出现。
pub(crate) fn replace_verified(
    target: &Path,
    bytes: &[u8],
    original: Option<&[u8]>,
) -> Result<(), String> {
    let expected = original.map_or(Original::Absent, Original::Replace);
    write_bytes_atomic_inner(target, bytes, expected, None)
}

/// 用预检过的原始字节和增量生成临时文件，发布前核对原文件。
pub(crate) fn append_bytes_atomic(
    target: &Path,
    original: &[u8],
    tail: &[u8],
) -> Result<(), String> {
    if tail.is_empty() {
        return check_original(target, original);
    }
    write_bytes_atomic_inner(target, tail, Original::Append(original), None)
}

/// 分块复核 Run 或 PR 的原文，检测 Git 等其他写入者对已核验记录的改动。
pub(crate) fn check_original(target: &Path, expected: &[u8]) -> Result<(), String> {
    let changed = || {
        format!(
            "原始记录 {} 已移走或内容已变化，请核对数据仓分支后重试",
            target.display()
        )
    };
    let io_err = |err| format!("{}: {err}", changed());
    let meta = fs::symlink_metadata(target).map_err(io_err)?;
    if !meta.is_file() || meta.len() != expected.len() as u64 {
        return Err(changed());
    }
    let mut file = fs::File::open(target).map_err(io_err)?;
    let mut buf = [0; 8192];
    for chunk in expected.chunks(buf.len()) {
        let dst = &mut buf[..chunk.len()];
        file.read_exact(dst).map_err(io_err)?;
        if dst != chunk {
            return Err(changed());
        }
    }
    // 读完后再看路径，避免仅核对已被移走的文件句柄。
    let current = fs::symlink_metadata(target).map_err(io_err)?;
    if !current.is_file()
        || current.len() != meta.len()
        || current.modified().ok() != meta.modified().ok()
    {
        return Err(changed());
    }
    Ok(())
}

/// 测试用短写故障注入入口：写入 `fail_after_bytes` 字节后模拟中途短写失败并清理临时文件，
/// 验证旧目标文件逐字节不变。
pub fn write_bytes_atomic_short_write_fault(
    target: &Path,
    bytes: &[u8],
    fail_after_bytes: usize,
) -> Result<(), String> {
    write_bytes_atomic_inner(target, bytes, Original::Any, Some(fail_after_bytes))
}

#[cfg(target_os = "linux")]
const ACCESS_ACL: &str = "system.posix_acl_access";

/// 仅在属性不存在或文件系统明确不支持时按普通权限位处理。
#[cfg(target_os = "linux")]
fn access_acl(file: &fs::File) -> std::io::Result<Option<Vec<u8>>> {
    use rustix::io::Errno;
    let size = match rustix::fs::fgetxattr_query(file, ACCESS_ACL) {
        Ok(len) => len,
        Err(Errno::NODATA | Errno::OPNOTSUPP) => return Ok(None),
        Err(err) => return Err(err.into()),
    };
    let mut acl = vec![0; size];
    if size == 0 || rustix::fs::fgetxattr(file, ACCESS_ACL, &mut acl[..])? != size {
        return Err(std::io::Error::other("读取期间访问 ACL 已变化"));
    }
    Ok(Some(acl))
}

#[derive(PartialEq, Eq)]
struct FileAccess {
    permissions: fs::Permissions,
    #[cfg(unix)]
    owner: (u32, u32),
    #[cfg(target_os = "linux")]
    acl: Option<Vec<u8>>,
}

impl FileAccess {
    fn read(file: &fs::File) -> std::io::Result<Self> {
        let meta = file.metadata()?;
        Ok(Self {
            #[cfg(not(unix))]
            permissions: meta.permissions(),
            #[cfg(unix)]
            permissions: fs::Permissions::from_mode(meta.mode() & 0o777),
            #[cfg(unix)]
            owner: (meta.uid(), meta.gid()),
            #[cfg(target_os = "linux")]
            acl: access_acl(file)?,
        })
    }

    #[cfg(unix)]
    fn apply(&self, file: &fs::File) -> std::io::Result<()> {
        let meta = file.metadata()?;
        if self.owner != (meta.uid(), meta.gid()) {
            std::os::unix::fs::fchown(file, Some(self.owner.0), Some(self.owner.1))?;
        }
        #[cfg(target_os = "linux")]
        if let Some(acl) = &self.acl {
            rustix::fs::fsetxattr(file, ACCESS_ACL, acl, rustix::fs::XattrFlags::empty())?;
        } else if access_acl(file)?.is_some() {
            // 目录默认 ACL 可能引入原文件未授权的命名用户或组。
            rustix::fs::fremovexattr(file, ACCESS_ACL)?;
        }
        file.set_permissions(self.permissions.clone())?;
        if Self::read(file)? != *self {
            return Err(std::io::Error::other("临时文件的访问权限与原文件不一致"));
        }
        Ok(())
    }
}

/// rename 只要求父目录可写。先以不截断的方式打开现有普通文件，由系统核验写权限。
fn replacement_permissions(target: &Path) -> Result<Option<FileAccess>, String> {
    let meta = match fs::symlink_metadata(target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(format!(
                "读取目标文件 {} 的权限失败: {err}",
                target.display()
            ));
        }
    };
    if !meta.is_file() || meta.permissions().readonly() {
        return Err(format!("目标 {} 不是可写的普通文件", target.display()));
    }
    let file = OpenOptions::new()
        .write(true)
        .open(target)
        .map_err(|err| format!("无法写入目标文件 {}: {err}", target.display()))?;
    FileAccess::read(&file)
        .map(Some)
        .map_err(|err| format!("读取目标文件 {} 的权限失败: {err}", target.display()))
}

fn write_bytes_atomic_inner(
    target: &Path,
    bytes: &[u8],
    original: Original<'_>,
    fail_after_bytes: Option<usize>,
) -> Result<(), String> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    if matches!(original, Original::Any | Original::Absent) {
        fs::create_dir_all(parent)
            .map_err(|err| format!("创建目录 {} 失败: {err}", parent.display()))?;
    }

    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("data");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".art-tmp-{file_name}-{}-{seq}", std::process::id()));

    let permissions = replacement_permissions(target)?;
    if matches!(original, Original::Absent) && permissions.is_some() {
        return Err(format!(
            "目标 {} 已被其他写入者创建，拒绝替换",
            target.display()
        ));
    }
    if matches!(original, Original::Replace(_) | Original::Append(_)) && permissions.is_none() {
        return Err(format!(
            "原始记录 {} 已移走，拒绝另建文件",
            target.display()
        ));
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    if permissions.is_some() {
        // mode 的组权限可能代表 ACL 掩码。还原访问规则前，禁止通过路径打开临时文件。
        options.mode(0o000);
    }
    let mut file = options
        .open(&tmp_path)
        .map_err(|err| format!("创建临时文件 {} 失败: {err}", tmp_path.display()))?;
    let write_res = (|| -> Result<(), String> {
        #[cfg(unix)]
        if let Some(access) = &permissions {
            access
                .apply(&file)
                .map_err(|err| format!("保留目标文件 {} 的权限失败: {err}", target.display()))?;
        }
        if let Original::Append(prefix) = original {
            file.write_all(prefix)
                .map_err(|err| format!("写入原始记录失败: {err}"))?;
        }
        if let Some(limit) = fail_after_bytes {
            let cut = limit.min(bytes.len());
            file.write_all(&bytes[..cut])
                .map_err(|err| format!("写入临时文件失败: {err}"))?;
            return Err(format!(
                "模拟中途短写失败（已写入 {cut}/{} 字节，已中止替换 {}）",
                bytes.len(),
                target.display()
            ));
        }

        file.write_all(bytes)
            .map_err(|err| format!("写入临时文件 {} 失败: {err}", tmp_path.display()))?;
        file.flush()
            .map_err(|err| format!("刷新临时文件 {} 失败: {err}", tmp_path.display()))?;
        file.sync_all()
            .map_err(|err| format!("同步临时文件 {} 失败: {err}", tmp_path.display()))?;
        drop(file);
        if let Original::Replace(expected) | Original::Append(expected) = original {
            check_original(target, expected)?;
        }
        if replacement_permissions(target)? != permissions {
            return Err(format!(
                "目标文件 {} 的权限已变化，请重试",
                target.display()
            ));
        }
        Ok(())
    })();

    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }

    if let Err(err) = fs::rename(&tmp_path, target) {
        let _ = fs::remove_file(&tmp_path);
        return Err(format!("原子替换目标文件 {} 失败: {err}", target.display()));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{LockMark, SingleWriterLock, create_marked_by, replace_verified};
    use std::fs;

    #[test]
    fn a_lock_file_is_never_seen_without_its_mark() {
        let dir = std::env::temp_dir().join(crate::run_id::generate_run_id().unwrap());
        fs::create_dir(&dir).unwrap();
        let (lock, stage) = (dir.join("a.lock"), dir.join("a.lock.guard.new"));
        let marked = || LockMark::read(&lock).unwrap().is_some();
        let names = || {
            let mut names: Vec<_> = fs::read_dir(&dir)
                .unwrap()
                .map(|entry| entry.unwrap().file_name().into_string().unwrap())
                .collect();
            names.sort();
            names
        };
        // A file system without hard links.
        let unsupported = |_: &_, _: &_| Err(std::io::ErrorKind::Unsupported.into());
        assert!(create_marked_by(&stage, &lock, unsupported).unwrap());
        assert!(marked());
        assert!(!create_marked_by(&stage, &lock, unsupported).unwrap());
        assert_eq!(names(), ["a.lock"]);

        // Killed after the link, before the staged name was removed: writing
        // the next mark must not empty the lock file through that name.
        fs::hard_link(&lock, &stage).unwrap();
        let held = SingleWriterLock::acquire(&lock).unwrap();
        assert!(marked() && held.interrupted().is_none());
        held.note(serde_json::json!({"step": 1})).unwrap();
        let left = fs::read(&lock).unwrap();
        assert!(SingleWriterLock::acquire(&lock).is_err());
        assert_eq!(fs::read(&lock).unwrap(), left);
        drop(held);
        assert_eq!(names(), ["a.lock.guard"]);

        // The note of a killed holder stays until its successor is done.
        fs::write(&lock, &left).unwrap();
        for _ in 0..2 {
            let next = SingleWriterLock::acquire(&lock).unwrap();
            assert_eq!(next.interrupted(), Some(&serde_json::json!({"step": 1})));
            assert_eq!(fs::read(&lock).unwrap(), left);
            drop(next);
            assert!(!lock.exists());
            fs::write(&lock, &left).unwrap();
        }
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn verified_replacement_rejects_stale_content_or_existence() {
        let dir = std::env::temp_dir().join(crate::run_id::generate_run_id().unwrap());
        fs::create_dir(&dir).unwrap();
        let file = dir.join("pr-13.json");
        let original = br#"{"repo":"core"}"#;
        let other = br#"{"repo":"demo"}"#;
        assert!(replace_verified(&file, b"update", Some(original)).is_err());
        assert!(!file.exists());
        replace_verified(&file, other, None).unwrap();
        assert!(replace_verified(&file, b"update", None).is_err());
        assert!(replace_verified(&file, b"update", Some(original)).is_err());
        assert_eq!(fs::read(&file).unwrap(), other);
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        fs::remove_dir_all(dir).unwrap();
    }
}

/// How long [`ProcessLock::try_acquire`] tries a busy lock again.
pub const PROCESS_LOCK_GRACE: std::time::Duration = std::time::Duration::from_millis(200);

/// A lock that does not wait for its holder, held through an
/// operating-system file lock, so the operating system releases it when its
/// holder exits, even after a crash. The lock file stays in place; only the
/// lock on it matters. A second guard on the same file fails while the first
/// is held, in this process as in another.
#[derive(Debug)]
pub struct ProcessLock {
    _file: fs::File,
}

impl ProcessLock {
    /// Take the lock at `lock_path`, or fail with `busy` when another guard
    /// holds it.
    ///
    /// A child process started on Unix keeps the lock file open from its
    /// fork until its exec, so a lock just released can stay held for that
    /// moment: a busy lock is tried again for [`PROCESS_LOCK_GRACE`] before
    /// it counts as held.
    ///
    /// # Errors
    /// Returns `busy` with the lock path, or a lock file that cannot be
    /// created or locked.
    pub fn try_acquire(lock_path: &Path, busy: &str) -> Result<Self, String> {
        Self::acquire_within(lock_path, PROCESS_LOCK_GRACE)?
            .ok_or_else(|| format!("{busy}（锁文件: {}）", lock_path.display()))
    }

    /// Take the lock at `lock_path`, trying a busy lock again for `wait`.
    /// `None` means that another guard still holds it.
    fn acquire_within(lock_path: &Path, wait: std::time::Duration) -> Result<Option<Self>, String> {
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| format!("创建锁目录 {} 失败: {err}", parent.display()))?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(|err| format!("打开锁文件 {} 失败: {err}", lock_path.display()))?;
        let deadline = std::time::Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(Self { _file: file })),
                Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(fs::TryLockError::WouldBlock) => return Ok(None),
                Err(fs::TryLockError::Error(err)) => {
                    return Err(format!("锁定 {} 失败: {err}", lock_path.display()));
                }
            }
        }
    }
}

/// Data-repo ingest lock held through an operating-system file lock, so the
/// operating system releases it when the holder exits, even after a crash.
/// The lock file stays in place; only the lock on it matters.
///
/// One guard serves one write transaction. A thread that already holds the
/// lock cannot take it again: an independent transaction must not run inside
/// another. Other threads and processes wait for the holder.
#[derive(Debug)]
pub struct IngestLock {
    path: PathBuf,
    owner: std::thread::ThreadId,
    _file: fs::File,
}

/// Lock files held by threads of this process.
static HELD_INGEST_LOCKS: std::sync::Mutex<Vec<(PathBuf, std::thread::ThreadId)>> =
    std::sync::Mutex::new(Vec::new());

fn held_ingest_locks() -> std::sync::MutexGuard<'static, Vec<(PathBuf, std::thread::ThreadId)>> {
    HELD_INGEST_LOCKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl IngestLock {
    /// Wait up to `timeout` for the lock at `lock_path`.
    ///
    /// # Errors
    /// Fails at once when this thread already holds the lock or the lock file
    /// cannot be opened; contention fails only after `timeout`.
    pub fn acquire(lock_path: &Path, timeout: std::time::Duration) -> Result<Self, String> {
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| format!("创建锁目录 {} 失败: {err}", parent.display()))?;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(lock_path)
            .map_err(|err| format!("打开锁文件 {} 失败: {err}", lock_path.display()))?;
        let path = fs::canonicalize(lock_path)
            .map_err(|err| format!("解析锁文件 {} 失败: {err}", lock_path.display()))?;
        let me = std::thread::current().id();
        if held_ingest_locks()
            .iter()
            .any(|(held, owner)| *held == path && *owner == me)
        {
            return Err(format!(
                "当前线程已有进行中的数据仓写入事务，请先提交或放弃它: {}",
                lock_path.display()
            ));
        }
        let deadline = std::time::Instant::now() + timeout;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(fs::TryLockError::WouldBlock) => {
                    return Err(format!(
                        "等待数据仓导入锁超时（{} 秒），另一导入仍在进行: {}",
                        timeout.as_secs(),
                        lock_path.display()
                    ));
                }
                Err(fs::TryLockError::Error(err)) => {
                    return Err(format!("锁定 {} 失败: {err}", lock_path.display()));
                }
            }
        }
        held_ingest_locks().push((path.clone(), me));
        Ok(Self {
            path,
            owner: me,
            _file: file,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for IngestLock {
    fn drop(&mut self) {
        held_ingest_locks().retain(|(held, owner)| !(*held == self.path && *owner == self.owner));
    }
}
