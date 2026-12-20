//! 同目录临时文件原子替换与单写者锁实现。
//!
//! 约束：
//! - 原型限定单写者：对同一配置目录或同一 Run 文件的并发写入立即拒绝（fail-closed）；
//! - 所有关键持久化文件（`config.json`、`producers.json`、`<run_id>.jsonl`）先写同目录临时文件，
//!   完整写入并 `sync_all` 后再原子替换目标文件，防止中途短写破坏已有记录。

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// 基于 `create_new(true)` 的轻量单写者锁守卫。
#[derive(Debug)]
pub struct SingleWriterLock {
    path: PathBuf,
}

impl SingleWriterLock {
    /// 获取单写者锁；若锁文件已存在，明确拒绝并发写入。
    pub fn acquire(lock_path: &Path) -> Result<Self, String> {
        if let Some(parent) = lock_path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| format!("创建锁目录 {} 失败: {err}", parent.display()))?;
        }
        Self::in_existing_dir(lock_path)
    }

    /// 追加已有记录时，不能为了取锁而重建已移走的数据目录。
    pub(crate) fn in_existing_dir(lock_path: &Path) -> Result<Self, String> {
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(lock_path)
        {
            Ok(mut file) => {
                let _ = writeln!(file, "pid={}", std::process::id());
                Ok(Self {
                    path: lock_path.to_path_buf(),
                })
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => Err(format!(
                "检测到并发写入冲突（锁文件已存在: {}），原型仅支持单写者",
                lock_path.display()
            )),
            Err(err) => Err(format!("创建锁文件 {} 失败: {err}", lock_path.display())),
        }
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
    use super::replace_verified;
    use std::fs;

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
        let deadline = std::time::Instant::now() + PROCESS_LOCK_GRACE;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Self { _file: file }),
                Err(fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                Err(fs::TryLockError::WouldBlock) => {
                    return Err(format!("{busy}（锁文件: {}）", lock_path.display()));
                }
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
