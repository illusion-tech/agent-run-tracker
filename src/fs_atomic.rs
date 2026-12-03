//! 同目录临时文件原子替换与单写者锁实现。
//!
//! 约束：
//! - 原型限定单写者：对同一配置目录或同一 Run 文件的并发写入立即拒绝（fail-closed）；
//! - 所有关键持久化文件（`config.json`、`producers.json`、`<run_id>.jsonl`）先写同目录临时文件，
//!   完整写入并 `sync_all` 后再原子替换目标文件，防止中途短写破坏已有记录。

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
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
    write_bytes_atomic_inner(target, bytes, None)
}

/// 测试用短写故障注入入口：写入 `fail_after_bytes` 字节后模拟中途短写失败并清理临时文件，
/// 验证旧目标文件逐字节不变。
pub fn write_bytes_atomic_short_write_fault(
    target: &Path,
    bytes: &[u8],
    fail_after_bytes: usize,
) -> Result<(), String> {
    write_bytes_atomic_inner(target, bytes, Some(fail_after_bytes))
}

fn write_bytes_atomic_inner(
    target: &Path,
    bytes: &[u8],
    fail_after_bytes: Option<usize>,
) -> Result<(), String> {
    let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|err| format!("创建目录 {} 失败: {err}", parent.display()))?;

    let file_name = target
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("data");
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".art-tmp-{file_name}-{}-{seq}", std::process::id()));

    let write_res = (|| -> Result<(), String> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)
            .map_err(|err| format!("创建临时文件 {} 失败: {err}", tmp_path.display()))?;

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
