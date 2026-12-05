//! 用户级配置（`~/.config/art/config.json`）与 worktree 级活动运行上下文
//! （`<git-dir>/art/active-run.json`）。
//!
//! 活动运行指针保存在 `.git/` 内部，天然不被 Git 跟踪，且多个 Git worktree 并行运行
//! 多个 Agent 时彼此隔离、互不串号。

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::fs_atomic::{SingleWriterLock, write_bytes_atomic};
use crate::run_id::generate_run_id;
use crate::schema::RunRole;

/// 用户级默认配置。
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UserConfig {
    pub default_data_repo: Option<PathBuf>,
    pub default_repo: Option<String>,
    pub default_db_path: Option<PathBuf>,
}

/// 当前 worktree 的活动运行指针。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveRun {
    pub run_id: String,
    pub session_id: String,
    pub task_id: Option<String>,
    pub role: RunRole,
    pub harness_id: String,
    pub harness_version: String,
    pub started_at_ms: i64,
    pub year_month: String,
    pub repo: String,
    pub data_repo: PathBuf,
}

/// 解析用户配置文件路径：优先 `ART_CONFIG` 环境变量，否则 `~/.config/art/config.json`。
pub fn user_config_path() -> Result<PathBuf, String> {
    if let Ok(explicit) = env::var("ART_CONFIG")
        && !explicit.trim().is_empty()
    {
        return Ok(PathBuf::from(explicit));
    }
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .ok_or("无法确定用户主目录（未设置 HOME 或 USERPROFILE）")?;
    Ok(PathBuf::from(home)
        .join(".config")
        .join("art")
        .join("config.json"))
}

pub fn load_user_config() -> Result<UserConfig, String> {
    let path = user_config_path()?;
    if !path.exists() {
        return Ok(UserConfig::default());
    }
    let text = fs::read_to_string(&path)
        .map_err(|err| format!("读取配置 {} 失败: {err}", path.display()))?;
    serde_json::from_str(&text).map_err(|err| format!("解析配置 {} 失败: {err}", path.display()))
}

pub fn config_lock_path() -> Result<PathBuf, String> {
    let cfg_path = user_config_path()?;
    let dir = cfg_path
        .parent()
        .ok_or("无法确定用户配置目录")?
        .to_path_buf();
    Ok(dir.join(".art-config.lock"))
}

pub fn save_user_config(config: &UserConfig) -> Result<PathBuf, String> {
    let path = user_config_path()?;
    let _lock = SingleWriterLock::acquire(&config_lock_path()?)?;
    let text =
        serde_json::to_string_pretty(config).map_err(|err| format!("序列化配置失败: {err}"))?;
    write_bytes_atomic(&path, format!("{text}\n").as_bytes())?;
    Ok(path)
}

/// 解析当前工作目录所属 Git worktree 的 `.git` 目录。
pub fn current_git_dir(cwd: &Path) -> Result<PathBuf, String> {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(["rev-parse", "--is-inside-work-tree", "--git-dir"])
        .output()
        .map_err(|err| format!("无法执行 git rev-parse --git-dir: {err}"))?;
    if !out.status.success() {
        return Err("当前目录不是 Git 仓库（无法定位 worktree 活动运行指针）".to_string());
    }
    let raw =
        String::from_utf8(out.stdout).map_err(|err| format!("git-dir 输出不是 UTF-8: {err}"))?;
    let mut lines = raw.lines();
    if lines.next() != Some("true") {
        return Err("请在 Git 工作树内操作活动运行，裸仓或 Git 元数据目录不可用".into());
    }
    let dir = lines
        .next()
        .filter(|dir| !dir.is_empty())
        .ok_or("缺少 Git 目录")?;
    if lines.next().is_some() {
        return Err("无法确定 Git 工作树目录".into());
    }
    let path = PathBuf::from(dir);
    if path.is_absolute() {
        Ok(path)
    } else {
        Ok(cwd.join(path))
    }
}

/// 读取当前 Git 仓库的 HEAD 提交哈希（无提交时返回 `None`）。
pub fn current_head_oid(cwd: &Path) -> Option<String> {
    let out = Command::new("git")
        .current_dir(cwd)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let oid = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!oid.is_empty()).then_some(oid)
}

pub fn active_run_path(cwd: &Path) -> Result<PathBuf, String> {
    Ok(current_git_dir(cwd)?.join("art").join("active-run.json"))
}

pub fn load_active_run(cwd: &Path) -> Result<Option<ActiveRun>, String> {
    read_active_run(&active_run_path(cwd)?)
}

fn read_active_run(path: &Path) -> Result<Option<ActiveRun>, String> {
    // 只有路径确实不存在才是空闲。不可读文件、目录和悬空链接均不得覆盖。
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("检查活动运行指针 {} 失败: {err}", path.display())),
        Ok(meta) if !meta.is_file() => {
            return Err(format!("活动运行指针 {} 不是普通文件", path.display()));
        }
        Ok(_) => {}
    }
    let text = fs::read_to_string(path)
        .map_err(|err| format!("读取活动运行指针 {} 失败: {err}", path.display()))?;
    let active: ActiveRun = serde_json::from_str(&text)
        .map_err(|err| format!("解析活动运行指针 {} 失败: {err}", path.display()))?;
    Ok(Some(active))
}

/// 串行化同一工作树的活动指针变更。先取本锁，再取 Run 文件锁。
#[derive(Debug)]
pub struct ActiveRunLock {
    path: PathBuf,
    _lock: SingleWriterLock,
}

impl ActiveRunLock {
    /// 锁按 Git 工作树隔离，与任务、目标数据仓及 Run ID 无关。
    pub fn acquire(cwd: &Path) -> Result<Self, String> {
        let path = active_run_path(cwd)?;
        let lock = SingleWriterLock::acquire(&path.with_extension("json.lock")).map_err(|err| {
            format!("{err}。检查工作树写权限和并发进程，再用 `art run status` 核对归属")
        })?;
        Ok(Self { path, _lock: lock })
    }

    /// 读取加锁时定位的指针，避免再次解析 Git 目录。
    pub fn load(&self) -> Result<Option<ActiveRun>, String> {
        read_active_run(&self.path)
    }

    /// 在生成任何新运行记录之前确认无人占用当前工作树。
    pub fn require_idle(&self) -> Result<(), String> {
        let active = self.load().map_err(|err| {
            format!("{err}。保留原指针，用 `art run status` 和原始运行记录核对归属")
        })?;
        if let Some(active) = active {
            return Err(format!(
                "当前工作树已有活动运行 {id}。先用 `art run status` 核对归属。若记录中已有终态，用 `art run clear-ended {id}` 核验并清理指针。并行运行请用独立工作树",
                id = active.run_id
            ));
        }
        Ok(())
    }

    /// 只在空闲工作树发布完整指针，让并发读取者看不到半份 JSON。
    pub fn activate(&self, active: &ActiveRun) -> Result<PathBuf, String> {
        self.require_idle()?;
        let text = serde_json::to_string_pretty(active)
            .map_err(|err| format!("序列化活动运行失败: {err}"))?;
        write_bytes_atomic(&self.path, format!("{text}\n").as_bytes())?;
        Ok(self.path.clone())
    }

    /// 只清理归属仍与预期一致的活动指针。
    pub fn clear(&self, expected: &ActiveRun) -> Result<(), String> {
        if self.load()?.as_ref() != Some(expected) {
            return Err(format!("{} 的活动指针已变更，拒绝清理", expected.run_id));
        }
        fs::remove_file(&self.path)
            .map_err(|err| format!("清理活动运行指针 {} 失败: {err}", self.path.display()))
    }
}

/// 在空闲工作树保存指针。需要同步写入 Run 文件时，持有 `ActiveRunLock` 完成两步操作。
pub fn save_active_run(cwd: &Path, active: &ActiveRun) -> Result<PathBuf, String> {
    ActiveRunLock::acquire(cwd)?.activate(active)
}

/// 在工作树锁下清理可读的指针。工作树空闲时无需清理。
pub fn clear_active_run(cwd: &Path) -> Result<(), String> {
    let worktree = ActiveRunLock::acquire(cwd)?;
    if let Some(active) = worktree.load()? {
        worktree.clear(&active)?;
    }
    Ok(())
}

/// 按 CLI 参数、非空 `ART_DATA_REPO`、用户默认配置的顺序选择路径，不检查或创建目录。
pub fn configured_data_repo(cli_arg: Option<&Path>, cfg: &UserConfig) -> Option<PathBuf> {
    if let Some(p) = cli_arg {
        return Some(p.to_path_buf());
    }
    if let Some(path) = env::var_os("ART_DATA_REPO")
        && !path.to_string_lossy().trim().is_empty()
    {
        return Some(PathBuf::from(path));
    }
    cfg.default_data_repo.clone()
}

/// 解析必须指定数据仓的命令所用的路径。
pub fn resolve_data_repo(cli_arg: Option<&Path>, cfg: &UserConfig) -> Result<PathBuf, String> {
    configured_data_repo(cli_arg, cfg).ok_or_else(|| {
        "未指定数据仓路径：请传入 --data-repo，或先运行 `art init --data-repo <PATH>`".to_string()
    })
}

/// 解析有效的目标仓库名：CLI 参数 → `ART_REPO` 环境变量 → 用户默认配置 → `"laneflow"`。
pub fn resolve_repo_name(cli_arg: Option<&str>, cfg: &UserConfig) -> String {
    if let Some(name) = cli_arg {
        return name.to_string();
    }
    if let Ok(env_val) = env::var("ART_REPO")
        && !env_val.trim().is_empty()
    {
        return env_val;
    }
    cfg.default_repo
        .clone()
        .unwrap_or_else(|| "laneflow".to_string())
}

/// 本地采集源 → `producer_instance_id` 持久化注册表路径（与用户配置同目录，绝不进入公开数据仓）。
pub fn producer_registry_path() -> Result<PathBuf, String> {
    let cfg_path = user_config_path()?;
    let dir = cfg_path
        .parent()
        .ok_or("无法确定用户配置目录")?
        .to_path_buf();
    Ok(dir.join("producers.json"))
}

fn producer_registry_key(
    run_id: &str,
    adapter: &str,
    source_file: &Path,
) -> Result<String, String> {
    let canonical = canonical_source_file(source_file)?;
    Ok(format!(
        "{run_id}|{adapter}|{}",
        canonical.to_string_lossy()
    ))
}

fn canonical_source_file(source_file: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(source_file).or_else(|_| {
        if source_file.is_absolute() {
            Ok(source_file.to_path_buf())
        } else {
            env::current_dir()
                .map(|cwd| cwd.join(source_file))
                .map_err(|err| format!("无法解析源文件路径 {}: {err}", source_file.display()))
        }
    })
}

fn load_producer_registry(path: &Path) -> Result<BTreeMap<String, String>, String> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let text = fs::read_to_string(path)
        .map_err(|err| format!("读取生产者注册表 {} 失败: {err}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|err| format!("解析生产者注册表 {} 失败: {err}", path.display()))
}

/// 按日志首个完整非空行登记的注册表键。
///
/// 复制同一份日志、或只截掉尾部冻结边界时，首行不变，因此沿用同一个 producer，
/// 由偏移或步号构成的 `ingest_event_id` 也保持不变。首行尚未写完（无换行）或文件
/// 为空时返回 `None`，只按路径登记。
///
/// 指纹只用作本机私有注册表的查找键，不写入公开数据仓，也不承担完整性校验，
/// 因此使用稳定的 128 位 FNV-1a，并带算法与版本前缀。
fn producer_content_key(run_id: &str, adapter: &str, content: &str) -> Option<String> {
    let first_line = content
        .split_inclusive('\n')
        .filter(|line| line.ends_with('\n'))
        .map(|line| line.trim_start_matches('\u{feff}').trim())
        .find(|line| !line.is_empty())?;
    Some(format!(
        "{run_id}|{adapter}|first-line-fnv1a128-v1:{:032x}",
        fnv1a_128(first_line.as_bytes())
    ))
}

fn fnv1a_128(bytes: &[u8]) -> u128 {
    const OFFSET_BASIS: u128 = 0x6c62_272e_07bb_0142_62b8_2175_6295_c58d;
    const PRIME: u128 = 0x0000_0000_0100_0000_0000_0000_0000_013b;
    bytes.iter().fold(OFFSET_BASIS, |hash, byte| {
        (hash ^ u128::from(*byte)).wrapping_mul(PRIME)
    })
}

/// 为 `(run_id, adapter, 源日志)` 解析已持久化的 `producer_instance_id`。
///
/// 先按日志首行指纹查找，使复制到其他路径的同一份日志沿用原 producer；再按源文件
/// 规范路径查找，兼容旧注册表，并让原地覆写的日志仍触发冲突检查。两者都未命中时
/// 生成新的不透明 ID（`prod_<26-char-ulid>`）。返回的布尔值为 `true` 时，调用方应在
/// 落盘前调用 `persist_producer_id` 补齐缺失的键。
pub fn resolve_or_prepare_producer_id(
    run_id: &str,
    adapter: &str,
    source_file: &Path,
    content: &str,
) -> Result<(String, bool), String> {
    let reg_path = producer_registry_path()?;
    let path_key = producer_registry_key(run_id, adapter, source_file)?;
    let content_key = producer_content_key(run_id, adapter, content);
    let reg = load_producer_registry(&reg_path)?;
    let by_content = content_key.as_ref().and_then(|key| reg.get(key));
    let by_path = reg.get(&path_key);
    if let Some(existing) = by_content.or(by_path) {
        let needs_persist =
            by_path != Some(existing) || (content_key.is_some() && by_content != Some(existing));
        return Ok((existing.clone(), needs_persist));
    }
    let ulid_part = generate_run_id()?;
    let suffix = ulid_part.strip_prefix("run_").unwrap_or(&ulid_part);
    Ok((format!("prod_{suffix}"), true))
}

/// Find private Desktop source associations across Runs, including those
/// created by versions that only recorded the default Codex producer.
///
/// # Errors
/// Returns an error if the source path or private registry cannot be read.
pub fn codex_source_producers(source_file: &Path) -> Result<BTreeSet<String>, String> {
    let source_path = canonical_source_file(source_file)?;
    let source_path = source_path.to_string_lossy();
    let registry = load_producer_registry(&producer_registry_path()?)?;
    Ok(registry
        .into_iter()
        .filter_map(|(key, producer)| {
            let mut parts = key.splitn(3, '|');
            let (_, adapter, path) = (parts.next()?, parts.next()?, parts.next()?);
            (path == source_path && (adapter == "codex" || adapter.starts_with("codex-desktop:")))
                .then_some(producer)
        })
        .collect())
}

/// 将 `producer_instance_id` 按路径键和首行指纹键持久化到本地 `producers.json`
/// （单写者锁 + 同目录原子替换），供后续重导沿用。
pub fn persist_producer_id(
    run_id: &str,
    adapter: &str,
    source_file: &Path,
    content: &str,
    producer_id: &str,
) -> Result<(), String> {
    let reg_path = producer_registry_path()?;
    let path_key = producer_registry_key(run_id, adapter, source_file)?;
    let content_key = producer_content_key(run_id, adapter, content);
    let _lock = SingleWriterLock::acquire(&config_lock_path()?)?;
    let mut reg = load_producer_registry(&reg_path)?;
    if reg.get(&path_key).is_some_and(|saved| saved == producer_id)
        && content_key
            .as_ref()
            .is_none_or(|key| reg.get(key).is_some_and(|saved| saved == producer_id))
    {
        return Ok(());
    }
    reg.insert(path_key, producer_id.to_string());
    if let Some(key) = content_key {
        reg.insert(key, producer_id.to_string());
    }
    let text = serde_json::to_string_pretty(&reg)
        .map_err(|err| format!("序列化生产者注册表失败: {err}"))?;
    write_bytes_atomic(&reg_path, format!("{text}\n").as_bytes())
}
