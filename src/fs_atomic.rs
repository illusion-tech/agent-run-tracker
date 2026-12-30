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

/// The content of a lock file whose holder also holds a guard, an
/// operating-system file lock. Releases up to 0.10.0 write `pid=<n>` instead
/// and hold no guard.
#[derive(serde::Serialize, serde::Deserialize)]
struct LockMark {
    art_lock: u32,
    os: String,
    /// The identity of the guard file. `None` where the file system states
    /// none: such a lock file is never taken over.
    guard: Option<String>,
    pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    note: Option<serde_json::Value>,
}

impl LockMark {
    /// The mark in the lock file at `path`. Any other content, an empty file
    /// included, is no mark.
    fn read(path: &Path) -> std::io::Result<Option<Self>> {
        if !fs::symlink_metadata(path)?.is_file() {
            return Ok(None);
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(64 * 1024)
            .read_to_end(&mut bytes)?;
        Ok(serde_json::from_slice(&bytes).ok())
    }
}

/// What the holder of a guard writes into lock files and accepts in them.
#[derive(Clone, Debug)]
struct Owner {
    /// Windows and WSL reach the same files but do not see each other's file
    /// locks, so a guard proves nothing about a holder on another system.
    os: String,
    guard: Option<String>,
    guard_path: PathBuf,
}

impl Owner {
    fn new(guard_path: &Path, guard: &fs::File) -> Self {
        let identity = crate::catalog::file_identity(guard).unwrap_or_default();
        let hex: String = identity.iter().map(|byte| format!("{byte:02x}")).collect();
        Self {
            os: std::env::consts::OS.to_owned(),
            guard: (!hex.is_empty()).then_some(hex),
            guard_path: guard_path.to_path_buf(),
        }
    }

    /// Whether the guard held here is the one that the holder of a lock file
    /// with this mark held. Two data repositories can reach one record
    /// directory through links and still have a guard each.
    fn proves(&self, mark: &LockMark) -> bool {
        mark.art_lock == LOCK_MARK
            && mark.os == self.os
            && self.guard.is_some()
            && mark.guard == self.guard
    }

    fn mark(&self, note: Option<serde_json::Value>) -> Result<String, String> {
        let text = serde_json::to_string(&LockMark {
            art_lock: LOCK_MARK,
            os: self.os.clone(),
            guard: self.guard.clone(),
            pid: std::process::id(),
            note,
        })
        .map_err(|err| format!("序列化锁标记失败: {err}"))?;
        Ok(format!("{text}\n"))
    }
}

/// The content of a lock file before it takes its place. Each has a name of
/// its own, because a process on another system can stage one for the same
/// lock at the same time.
struct Stage(PathBuf);

impl Stage {
    fn write(guard_path: &Path, text: &str) -> Result<Self, String> {
        let mut id = [0_u8; 8];
        getrandom::fill(&mut id).map_err(|err| format!("生成随机数失败: {err}"))?;
        let path = suffixed(guard_path, &format!(".{:016x}.new", u64::from_le_bytes(id)));
        if !create_lock_file(&path, text)? {
            return Err(format!("临时文件 {} 已存在", path.display()));
        }
        Ok(Self(path))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A lock file for one writer. A second writer is refused.
///
/// The existence of the lock file keeps out releases up to 0.10.0 and
/// processes on another system. Its holder also holds a guard, an
/// operating-system file lock that ends with the process. A lock file left by
/// a killed process is therefore taken over: its `LockMark` names the guard,
/// and whoever holds that guard on the same system knows that no process holds
/// the lock. Any other lock file is never taken over.
#[derive(Debug)]
pub struct SingleWriterLock {
    path: PathBuf,
    owner: Option<Owner>,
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
    /// `lock_unverified` when a lock file is there whose holder this guard
    /// says nothing about.
    pub fn acquire(lock_path: &Path) -> Result<Self, String> {
        Self::with_guard(
            lock_path,
            &suffixed(lock_path, ".guard"),
            PROCESS_LOCK_GRACE,
        )
    }

    /// Take the lock with a guard elsewhere, waiting up to `wait` for the
    /// guard. The directory of the lock file must exist.
    ///
    /// # Errors
    /// As [`Self::acquire`].
    pub fn with_guard(
        lock_path: &Path,
        guard_path: &Path,
        wait: std::time::Duration,
    ) -> Result<Self, String> {
        let guard =
            ProcessLock::acquire_within(guard_path, wait)?.ok_or_else(|| lock_held(lock_path))?;
        let owner = Owner::new(guard_path, &guard.file);
        Self::place(lock_path, owner, Some(guard), |from, to| {
            fs::hard_link(from, to)
        })
    }

    /// Take the lock of one Run file in a data repository whose ingest lock
    /// the caller holds until this lock is dropped. The ingest lock is the
    /// guard. Lock files of other Runs in the same directory that name it have
    /// no holder either, and are removed, because a Run whose start was killed
    /// is not written again.
    pub(crate) fn under_ingest_lock(lock_path: &Path, ingest: &IngestLock) -> Result<Self, String> {
        let owner = Owner::new(&ingest.path, &ingest.file);
        let lock = Self::place(lock_path, owner.clone(), None, |from, to| {
            fs::hard_link(from, to)
        })?;
        let siblings = lock_path.parent().and_then(|dir| fs::read_dir(dir).ok());
        for entry in siblings.into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_name().to_string_lossy().ends_with(".jsonl.lock")
                && Some(entry.file_name().as_os_str()) != lock_path.file_name()
                && LockMark::read(&path)
                    .is_ok_and(|mark| mark.is_some_and(|mark| owner.proves(&mark)))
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
            owner: None,
            interrupted: None,
            _guard: None,
        })
    }

    /// Create the lock file, or take over the one that an interrupted process
    /// left. The caller holds the guard of `owner`.
    fn place(
        lock_path: &Path,
        owner: Owner,
        guard: Option<ProcessLock>,
        link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<Self, String> {
        let interrupted = if create_marked(&owner, lock_path, link)? {
            None
        } else {
            let mark = LockMark::read(lock_path).map_err(|err| match err.kind() {
                // Its holder just released it.
                ErrorKind::NotFound => lock_held(lock_path),
                _ => format!("读取锁文件 {} 失败: {err}", lock_path.display()),
            })?;
            // The file stays as it is, so nobody can slip in, and the note is
            // kept until it is replaced or the lock released.
            mark.filter(|mark| owner.proves(mark))
                .ok_or_else(|| lock_unverified(lock_path))?
                .note
        };
        Ok(Self {
            path: lock_path.to_path_buf(),
            owner: Some(owner),
            interrupted,
            _guard: guard,
        })
    }

    /// Record in the lock file what the holder is about to do. The next
    /// holder reads it with [`Self::interrupted`] if this one is killed.
    pub(crate) fn note(&self, note: serde_json::Value) -> Result<(), String> {
        self.note_by(note, |from, to| fs::rename(from, to))
    }

    fn note_by(
        &self,
        note: serde_json::Value,
        rename: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
    ) -> Result<(), String> {
        let owner = self.owner.as_ref().ok_or("锁没有持有证明，不能写入标记")?;
        let stage = Stage::write(&owner.guard_path, &owner.mark(Some(note))?)?;
        rename(&stage.0, &self.path)
            .map_err(|err| format!("更新锁文件 {} 失败: {err}", self.path.display()))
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

/// Publish a marked lock file in one step, so that a process killed here
/// leaves no file without a mark. `false` means that the file exists.
fn create_marked(
    owner: &Owner,
    lock_path: &Path,
    link: impl FnOnce(&Path, &Path) -> std::io::Result<()>,
) -> Result<bool, String> {
    let text = owner.mark(None)?;
    let stage = Stage::write(&owner.guard_path, &text)?;
    match link(&stage.0, lock_path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Ok(false),
        // Without hard links, or between two mounts, the file exists for a
        // moment before its mark does. A process killed in that moment leaves
        // an empty file, which nobody takes over.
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
        "检测到并发写入冲突：无法确认锁文件 `{}` 的持有者已退出。它可能属于 art 0.10.0 或更早版本、另一系统（如 WSL）中的 art，或经另一个数据仓目录写入的 art；在不支持硬链接的文件系统上，取锁时被强制结束也会留下空的锁文件。请先确认没有 art 进程在写入，再删除该文件并重试 (lock_unverified)",
        path.display()
    )
}

/// The stable code of a writer, ingest or Run record lock conflict.
pub fn lock_code(err: &str) -> Option<&'static str> {
    // Preserve the public string errors. Only a busy ProcessLock uses
    // the record-specific prefix supplied by the caller.
    if err.starts_with("等待数据仓导入锁超时（")
        || err.starts_with(crate::deferred::LOCK_BUSY)
        || err.starts_with(crate::pending_state::LOCK_BUSY)
    {
        return Some("lock_held");
    }
    if !err.starts_with("检测到并发写入冲突：") {
        return None;
    }
    ["lock_held", "lock_unverified"]
        .into_iter()
        .find(|code| err.ends_with(&format!(" ({code})")))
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
    use super::{
        IngestLock, LockMark, Owner, ProcessLock, SingleWriterLock, lock_code, replace_verified,
    };
    use std::fs;
    use std::path::{Path, PathBuf};

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(crate::run_id::generate_run_id().unwrap());
        fs::create_dir(&dir).unwrap();
        dir
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn unsupported(_: &Path, _: &Path) -> std::io::Result<()> {
        Err(std::io::ErrorKind::Unsupported.into())
    }

    fn code(result: Result<SingleWriterLock, String>) -> &'static str {
        lock_code(&result.unwrap_err()).unwrap()
    }

    /// Windows and WSL can both hold the guard of one lock, because neither
    /// sees the file lock of the other. They even see one guard file.
    #[test]
    fn two_systems_never_hold_one_lock() {
        let dir = temp_dir();
        let lock = dir.join("a.lock");
        let owner = |os: &str| Owner {
            os: os.to_owned(),
            guard: Some("01".to_owned()),
            guard_path: dir.join("a.lock.guard"),
        };
        let holder = || LockMark::read(&lock).unwrap().unwrap();
        type Link = fn(&Path, &Path) -> std::io::Result<()>;
        let hard_link: Link = |from, to| fs::hard_link(from, to);
        for link in [hard_link, unsupported] {
            // Both have staged their mark when the first one places its own.
            let mut wsl = None;
            let windows = SingleWriterLock::place(&lock, owner("windows"), None, |from, to| {
                let mut placed = None;
                wsl = Some(SingleWriterLock::place(
                    &lock,
                    owner("linux"),
                    None,
                    |wsl_from, wsl_to| {
                        placed = Some(fs::hard_link(from, to));
                        link(wsl_from, wsl_to)
                    },
                ));
                placed.unwrap()
            })
            .unwrap();
            assert_eq!(code(wsl.unwrap()), "lock_unverified");
            assert_eq!(holder().os, "windows");

            // The other one tries again while the holder replaces its mark.
            windows
                .note_by(serde_json::json!({"step": 1}), |from, to| {
                    let wsl = SingleWriterLock::place(&lock, owner("linux"), None, link);
                    assert_eq!(code(wsl), "lock_unverified");
                    fs::rename(from, to)
                })
                .unwrap();
            assert_eq!(
                (holder().os.as_str(), holder().note),
                ("windows", Some(serde_json::json!({"step": 1})))
            );
            drop(windows);

            // The other one is done before the first one places its mark.
            let mut wsl = None;
            let windows = SingleWriterLock::place(&lock, owner("windows"), None, |from, to| {
                wsl = Some(SingleWriterLock::place(
                    &lock,
                    owner("linux"),
                    None,
                    hard_link,
                ));
                link(from, to)
            });
            assert_eq!(code(windows), "lock_unverified");
            assert_eq!(holder().os, "linux");
            drop(wsl.unwrap().unwrap());
            assert_eq!(names(&dir), [] as [&str; 0]);
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// Two data repositories can reach one record directory through links, and
    /// still have an ingest lock each.
    #[test]
    fn a_lock_is_only_taken_over_with_the_guard_of_its_holder() {
        let dir = temp_dir();
        let (one, other) = (dir.join(".r1.jsonl.lock"), dir.join(".r2.jsonl.lock"));
        let wait = std::time::Duration::from_millis(50);
        let ingest = |root: &str| IngestLock::acquire(&dir.join(root), wait).unwrap();
        let (a, b) = (ingest("a"), ingest("b"));
        let held = SingleWriterLock::under_ingest_lock(&one, &a).unwrap();
        let mark = fs::read(&one).unwrap();
        assert_eq!(
            code(SingleWriterLock::under_ingest_lock(&one, &b)),
            "lock_unverified"
        );
        // Nor does a write to another Run remove it.
        drop(SingleWriterLock::under_ingest_lock(&other, &b).unwrap());
        assert_eq!(fs::read(&one).unwrap(), mark);
        drop(held);
        drop(SingleWriterLock::under_ingest_lock(&one, &b).unwrap());

        // Left by a killed process: only its own data repository proves that.
        fs::write(&one, &mark).unwrap();
        assert_eq!(
            code(SingleWriterLock::under_ingest_lock(&one, &b)),
            "lock_unverified"
        );
        drop(SingleWriterLock::under_ingest_lock(&other, &b).unwrap());
        assert!(one.exists());
        drop(SingleWriterLock::under_ingest_lock(&other, &a).unwrap());
        assert!(!one.exists());
        fs::write(&one, &mark).unwrap();
        drop(SingleWriterLock::under_ingest_lock(&one, &a).unwrap());
        assert_eq!(names(&dir), ["a", "b"]);

        // Where a file has no identity, nothing is taken over.
        let unknown = Owner {
            guard: None,
            ..Owner::new(&dir.join("a"), &a.file)
        };
        fs::write(&one, unknown.mark(None).unwrap()).unwrap();
        let again =
            SingleWriterLock::place(&one, unknown, None, |from, to| fs::hard_link(from, to));
        assert_eq!(code(again), "lock_unverified");
        drop((a, b));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_mark_of_a_killed_holder_is_kept_until_its_successor_is_done() {
        let dir = temp_dir();
        let lock = dir.join("a.lock");
        let held = SingleWriterLock::acquire(&lock).unwrap();
        assert!(held.interrupted().is_none());
        held.note(serde_json::json!({"step": 1})).unwrap();
        let left = fs::read(&lock).unwrap();
        assert_eq!(code(SingleWriterLock::acquire(&lock)), "lock_held");
        assert_eq!(fs::read(&lock).unwrap(), left);
        drop(held);
        assert_eq!(names(&dir), ["a.lock.guard"]);
        for _ in 0..2 {
            fs::write(&lock, &left).unwrap();
            let next = SingleWriterLock::acquire(&lock).unwrap();
            assert_eq!(next.interrupted(), Some(&serde_json::json!({"step": 1})));
            assert_eq!(fs::read(&lock).unwrap(), left);
            drop(next);
            assert!(!lock.exists());
        }
        fs::remove_dir_all(dir).unwrap();
    }

    /// Without hard links the lock file exists before its mark does. What a
    /// kill in between leaves could belong to anyone, and the error says so.
    #[test]
    fn without_hard_links_a_kill_can_leave_a_lock_that_stays() {
        let dir = temp_dir();
        let lock = dir.join("a.lock");
        let guard = ProcessLock::try_acquire(&dir.join("a.lock.guard"), "busy").unwrap();
        let owner = Owner::new(&dir.join("a.lock.guard"), &guard.file);
        let take = || SingleWriterLock::place(&lock, owner.clone(), None, unsupported);
        let held = take().unwrap();
        let mark = fs::read(&lock).unwrap();
        drop(held);
        // Killed after the mark was written.
        fs::write(&lock, &mark).unwrap();
        drop(take().unwrap());
        assert!(!lock.exists());
        // Killed before.
        fs::write(&lock, "").unwrap();
        let refused = take().unwrap_err();
        assert_eq!(lock_code(&refused), Some("lock_unverified"));
        assert!(refused.contains("硬链接"), "{refused}");
        assert_eq!(fs::read(&lock).unwrap(), b"");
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
    file: fs::File,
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
                Ok(()) => return Ok(Some(Self { file })),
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
    file: fs::File,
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
            file,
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
