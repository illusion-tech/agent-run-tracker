//! 用户级配置（`~/.config/art/config.json`）与 worktree 级活动运行上下文
//! （`<git-dir>/art/active-run.json`）。
//!
//! 活动运行指针保存在 `.git/` 内部，天然不被 Git 跟踪，且多个 Git worktree 并行运行
//! 多个 Agent 时彼此隔离、互不串号。

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::fs_atomic::{SingleWriterLock, lock_code, write_bytes_atomic};
use crate::run_id::generate_run_id;
use crate::schema::RunRole;
use crate::work_item::{Datasets, dataset_violation};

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
    pub role: RunRole,
    pub harness_id: String,
    pub harness_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_root_runtime: Option<crate::schema::RootRuntime>,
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

/// 解析当前工作目录所属 Git worktree 的 Git 目录。常见布局在进程内解析，其余交给
/// Git（见 [`crate::git_dir`]）。
pub fn current_git_dir(cwd: &Path) -> Result<PathBuf, String> {
    crate::git_dir::worktree_git_dir(cwd)
}

/// 读取当前 Git 仓库的 HEAD 提交哈希（无提交时返回 `None`）。
///
/// HEAD is read in process from the files ref backend when Git discovers
/// repositories by its default rules; anything else asks Git.
pub fn current_head_oid(cwd: &Path) -> Option<String> {
    if crate::git_dir::DiscoveryEnv::current().is_default()
        && let Ok(oid) = current_git_dir(cwd)
            .map_err(drop)
            .and_then(|dir| crate::git_dir::head_oid(&dir).map_err(drop))
    {
        return oid;
    }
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

/// The active pointers of Run `run_id` that worktrees of the repository
/// that contains `cwd` hold, this one or a linked worktree that shares its
/// Git directory. Such worktrees read one object database. A pointer that
/// cannot be read counts as none.
pub fn active_runs_in_repository(cwd: &Path, run_id: &str) -> Vec<ActiveRun> {
    let Ok(git_dir) = current_git_dir(cwd) else {
        return Vec::new();
    };
    let Ok(common) = crate::git_dir::common_git_dir(&git_dir) else {
        return Vec::new();
    };
    let linked = fs::read_dir(common.join("worktrees"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path());
    [git_dir, common.clone()]
        .into_iter()
        .chain(linked)
        .filter_map(|dir| read_active_run(&dir.join("art").join("active-run.json")).ok()?)
        .filter(|active| active.run_id == run_id)
        .collect()
}

/// A prepared transfer retains its original pointer until the successor
/// file is durable. Readers needing a writable owner must use load_active_run.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveState {
    #[serde(flatten)]
    pub active: ActiveRun,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_handoff: Option<serde_json::Value>,
}

pub fn active_state(cwd: &Path) -> Result<Option<ActiveState>, String> {
    read_state(&active_run_path(cwd)?)
}

fn read_active_run(path: &Path) -> Result<Option<ActiveRun>, String> {
    match read_state(path)? {
        Some(state) if state.pending_handoff.is_some() => {
            Err("handoff_pending: art run status".into())
        }
        other => Ok(other.map(|s| s.active)),
    }
}

/// Read a worktree pointer at a previously resolved location without
/// opening its data repository or taking the writer lock.
///
/// # Errors
/// Returns a diagnostic for an unreadable or malformed pointer.
pub fn read_state(path: &Path) -> Result<Option<ActiveState>, String> {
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
    let active: ActiveState = serde_json::from_str(&text)
        .map_err(|err| format!("解析活动运行指针 {} 失败: {err}", path.display()))?;
    Ok(Some(active))
}

/// A Run that a killed `art run start` left without a pointer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InterruptedStart {
    pub run_id: String,
    pub year_month: String,
    pub jsonl_path: PathBuf,
    /// Why the record could not be read. It is then unknown whether the start
    /// wrote it before it was killed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unverified: Option<String>,
}

/// 串行化同一工作树的活动指针变更。先取本锁，再取 Run 文件锁。
#[derive(Debug)]
pub struct ActiveRunLock {
    path: PathBuf,
    lock: SingleWriterLock,
}

impl ActiveRunLock {
    /// 锁按 Git 工作树隔离，与任务、目标数据仓及 Run ID 无关。
    pub fn acquire(cwd: &Path) -> Result<Self, String> {
        let path = active_run_path(cwd)?;
        let lock = SingleWriterLock::acquire(&path.with_extension("json.lock")).map_err(|err| {
            // 锁冲突已说明处理办法，错误码保持在末尾。
            if let Some(code) = lock_code(&err) {
                let text = err.trim_end_matches(&format!(" ({code})"));
                return format!("{text}；归属用 `art run status` 核对 ({code})");
            }
            format!("{err}。检查工作树写权限和并发进程，再用 `art run status` 核对归属")
        })?;
        Ok(Self { path, lock })
    }

    /// Record in the lock file which Run is about to be written. Until the
    /// pointer is published, nothing else in the worktree names that Run.
    ///
    /// # Errors
    /// Returns a lock file that cannot be replaced; nothing is written then.
    pub fn announce(&self, active: &ActiveRun) -> Result<(), String> {
        let note =
            serde_json::to_value(active).map_err(|err| format!("序列化活动运行失败: {err}"))?;
        self.lock.note(note)
    }

    /// The Run that the killed holder of this lock had announced, if no
    /// pointer names a Run. `None` when its record has ended or was never
    /// written. A missing file proves the latter only in a data repository
    /// that still declares the dataset, as the start required: the mount point
    /// of an unmounted disk is an empty directory. Anything else is reported
    /// with the reason, because only this lock file names the Run.
    pub fn interrupted_start(&self) -> Option<InterruptedStart> {
        let run: ActiveRun = serde_json::from_value(self.lock.interrupted()?.clone()).ok()?;
        if !matches!(self.load(), Ok(None)) {
            return None;
        }
        let (root, repo, month, id) = (&run.data_repo, &run.repo, &run.year_month, &run.run_id);
        let mut jsonl_path = crate::write::run_file_path(root, repo, month, id);
        let read = crate::write::resolve_run_file(root, repo, month, id).map(|path| {
            jsonl_path = path;
            fs::read_to_string(&jsonl_path)
        });
        let declared = Datasets::load(root)
            .map(|datasets| dataset_violation(datasets.as_ref(), repo).is_none());
        let unverified = match (read, declared) {
            (Ok(Ok(text)), _) if crate::write::run_has_ended(&text) => return None,
            (Ok(Ok(_)), _) => None,
            (_, Ok(false)) => Some(format!(
                "数据仓 `{}` 中没有数据集 `{repo}` 的声明，请核对磁盘是否已挂载 (data_repo_unavailable)",
                root.display()
            )),
            (_, Err(err)) => Some(err),
            (Ok(Err(err)), Ok(true)) if err.kind() == ErrorKind::NotFound => return None,
            (Ok(Err(err)), Ok(true)) => Some(err.to_string()),
            (Err(err), Ok(true)) => Some(err),
        };
        Some(InterruptedStart {
            run_id: run.run_id,
            year_month: run.year_month,
            jsonl_path,
            unverified,
        })
    }

    /// 读取加锁时定位的指针，避免再次解析 Git 目录。
    pub fn load(&self) -> Result<Option<ActiveRun>, String> {
        read_active_run(&self.path)
    }

    /// Read the locked pointer, including any prepared handoff. A pending
    /// handoff has no writable owner until the transfer completes.
    ///
    /// # Errors
    /// Returns an error if the pointer cannot be read or decoded.
    pub fn state(&self) -> Result<Option<ActiveState>, String> {
        read_state(&self.path)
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

    /// Save the prepared ticket or publish its successor in a single replacement.
    /// Compare the whole pointer and ticket under the same worktree lock.
    pub fn transfer(&self, expected: &ActiveState, next: &ActiveState) -> Result<(), String> {
        if read_state(&self.path)?.as_ref() != Some(expected)
            || expected.active.data_repo != next.active.data_repo
            || expected.active.repo != next.active.repo
            || !matches!((&expected.pending_handoff,&next.pending_handoff),
                (None,Some(_)) if expected.active == next.active)
                && !matches!((&expected.pending_handoff,&next.pending_handoff),
                (Some(_),None) if expected.active.run_id != next.active.run_id)
        {
            return Err("handoff_pointer_changed".into());
        }
        let text = serde_json::to_string_pretty(next).map_err(|e| e.to_string())?;
        write_bytes_atomic(&self.path, format!("{text}\n").as_bytes())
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
    if reg.get(&key).is_some_and(|saved| saved == producer_id) {
        return Ok(());
    }
    reg.insert(key, producer_id.to_string());
    let text = serde_json::to_string_pretty(&reg)
        .map_err(|err| format!("序列化生产者注册表失败: {err}"))?;
    write_bytes_atomic(&reg_path, format!("{text}\n").as_bytes())
}
