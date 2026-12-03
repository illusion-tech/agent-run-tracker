//! 用户级配置（`~/.config/art/config.json`）与 worktree 级活动运行上下文
//! （`<git-dir>/art/active-run.json`）。
//!
//! 活动运行指针保存在 `.git/` 内部，天然不被 Git 跟踪，且多个 Git worktree 并行运行
//! 多个 Agent 时彼此隔离、互不串号。

use std::collections::BTreeMap;
use std::env;
use std::fs;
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
#[derive(Clone, Debug, Serialize, Deserialize)]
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
        .args(["rev-parse", "--git-dir"])
        .output()
        .map_err(|err| format!("无法执行 git rev-parse --git-dir: {err}"))?;
    if !out.status.success() {
        return Err("当前目录不是 Git 仓库（无法定位 worktree 活动运行指针）".to_string());
    }
    let raw =
        String::from_utf8(out.stdout).map_err(|err| format!("git-dir 输出不是 UTF-8: {err}"))?;
    let trimmed = raw.trim();
    let path = PathBuf::from(trimmed);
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
    let path = active_run_path(cwd)?;
    if !path.exists() {
        return Ok(None);
    }
    let text = fs::read_to_string(&path)
        .map_err(|err| format!("读取活动运行指针 {} 失败: {err}", path.display()))?;
    let active: ActiveRun = serde_json::from_str(&text)
        .map_err(|err| format!("解析活动运行指针 {} 失败: {err}", path.display()))?;
    Ok(Some(active))
}

pub fn save_active_run(cwd: &Path, active: &ActiveRun) -> Result<PathBuf, String> {
    let path = active_run_path(cwd)?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|err| format!("创建活动运行目录 {} 失败: {err}", parent.display()))?;
    }
    let text =
        serde_json::to_string_pretty(active).map_err(|err| format!("序列化活动运行失败: {err}"))?;
    fs::write(&path, format!("{text}\n"))
        .map_err(|err| format!("写入活动运行 {} 失败: {err}", path.display()))?;
    Ok(path)
}

pub fn clear_active_run(cwd: &Path) -> Result<(), String> {
    let path = active_run_path(cwd)?;
    if path.exists() {
        fs::remove_file(&path)
            .map_err(|err| format!("清理活动运行指针 {} 失败: {err}", path.display()))?;
    }
    Ok(())
}

/// 解析有效的数据仓路径：CLI 参数 → `ART_DATA_REPO` 环境变量 → 用户默认配置。
pub fn resolve_data_repo(cli_arg: Option<&Path>, cfg: &UserConfig) -> Result<PathBuf, String> {
    if let Some(p) = cli_arg {
        return Ok(p.to_path_buf());
    }
    if let Ok(env_val) = env::var("ART_DATA_REPO")
        && !env_val.trim().is_empty()
    {
        return Ok(PathBuf::from(env_val));
    }
    cfg.default_data_repo.clone().ok_or_else(|| {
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
    let canonical = fs::canonicalize(source_file).or_else(|_| {
        if source_file.is_absolute() {
            Ok(source_file.to_path_buf())
        } else {
            env::current_dir()
                .map(|cwd| cwd.join(source_file))
                .map_err(|err| format!("无法解析源文件路径 {}: {err}", source_file.display()))
        }
    })?;
    Ok(format!(
        "{run_id}|{adapter}|{}",
        canonical.to_string_lossy()
    ))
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

/// 为 `(run_id, adapter, source_file)` 解析已持久化的 `producer_instance_id`；
/// 若首次采集该源文件，则生成新的不透明 ID（`prod_<26-char-ulid>`）供本次采集使用，
/// 调用方在落盘成功后应调用 `persist_producer_id` 固化。
pub fn resolve_or_prepare_producer_id(
    run_id: &str,
    adapter: &str,
    source_file: &Path,
) -> Result<(String, bool), String> {
    let reg_path = producer_registry_path()?;
    let key = producer_registry_key(run_id, adapter, source_file)?;
    let reg = load_producer_registry(&reg_path)?;
    if let Some(existing) = reg.get(&key) {
        return Ok((existing.clone(), false));
    }
    let ulid_part = generate_run_id()?;
    let suffix = ulid_part.strip_prefix("run_").unwrap_or(&ulid_part);
    Ok((format!("prod_{suffix}"), true))
}

/// 将新分配的 `producer_instance_id` 持久化到本地 `producers.json`（单写者锁 + 同目录原子替换），供后续重导沿用。
pub fn persist_producer_id(
    run_id: &str,
    adapter: &str,
    source_file: &Path,
    producer_id: &str,
) -> Result<(), String> {
    let reg_path = producer_registry_path()?;
    let key = producer_registry_key(run_id, adapter, source_file)?;
    let _lock = SingleWriterLock::acquire(&config_lock_path()?)?;
    let mut reg = load_producer_registry(&reg_path)?;
    reg.insert(key, producer_id.to_string());
    let text = serde_json::to_string_pretty(&reg)
        .map_err(|err| format!("序列化生产者注册表失败: {err}"))?;
    write_bytes_atomic(&reg_path, format!("{text}\n").as_bytes())
}
