//! Merge Queue Rebase 后的逐提交 `original_oid -> main_oid` 确定性映射。
//!
//! 实现契约 §3.3 的两步规则并加入 `git patch-id --stable` 内容取证：
//! 1. 基于最终入队并合入的 PR head 有序提交列表与 `main` 对应有序提交列表按序一一配对，
//!    同时核对 `patch_id` 唯一一致性、提交顺序、`Agent-Run:` trailer 与提交消息；
//! 2. 严禁仅凭消息或位置认定同一变更：同消息不同改动（`patch_id_mismatch`）、顺序不一致
//!    （`commit_order_mismatch`）、空 diff/无 patch-id（`missing_patch_id`）、多候选共享同一
//!    patch-id（`ambiguous_patch_id`）或提交数不等（`commit_count_mismatch`）一律失败关闭，
//!    保留 `main_oid = None` 并记录明确 `unresolved_reason`；
//! 3. 变基会丢弃已被新基底吸收的改动块，落地提交的补丁因此少一块，`patch-id` 随之改变。
//!    此时改用复放取证：以原提交的父提交为合并基，把原提交重放到落地提交的父提交上，
//!    结果树与落地提交的树相同即认定两端是同一变更。复放不成立或无法完成同样失败关闭。
//!    公共记录只写稳定的失败分类与必要退出码，Git 原始错误文本只用于本地诊断。

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::schema::CommitOidMapping;

mod rewrite;
pub use rewrite::{verify_rewrites, verify_rewrites_with_diagnostics};

/// 单条 Git 提交的 OID、完整提交消息与稳定 `patch-id`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCommitInfo {
    pub oid: String,
    pub message: String,
    pub patch_id: Option<String>,
}

/// 复放取证的结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReplayVerdict {
    /// 复放成功，结果树与落地提交的树相同：两端是同一变更。
    Matched,
    /// 复放无冲突，但结果树与落地提交的树不同。
    TreeMismatch,
    /// 复放有冲突（`git merge-tree --write-tree` 退出码 1）。
    Conflict,
    /// 复放无法完成：Git 能力不足、父提交或对象取不到，或 git 调用失败。
    Unavailable(ReplayUnavailable),
    /// 未尝试复放，只按 `patch-id` 判定。
    NotAttempted,
}

/// 复放无法完成的稳定分类。
///
/// 只有分类与必要退出码可以进公共记录。Git 的原始错误文本可能含本机绝对路径，
/// 只放进 [`ReplayOutcome::diagnostic`] 供本地诊断，绝不写入任何记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayUnavailable {
    /// 本机 `git merge-tree` 缺 `--write-tree`（Git 2.38）或 `--merge-base`（Git 2.40）。
    MergeTreeUnsupported,
    /// 原提交的父提交解析不到。
    OriginalParentMissing,
    /// 落地提交的父提交解析不到。
    LandedParentMissing,
    /// 落地提交的树解析不到。
    LandedTreeMissing,
    /// `git merge-tree` 进程未能启动。
    MergeTreeNotStarted,
    /// `git merge-tree` 以非 0/1 的退出码结束（对象写入失败等）。
    MergeTreeFailed { exit_code: Option<i32> },
}

impl ReplayUnavailable {
    /// 写进 `unresolved_reason` 的稳定说明：只含分类与必要退出码，不含路径或 Git 原文。
    pub fn reason(&self) -> String {
        match self {
            Self::MergeTreeUnsupported => {
                "git merge-tree lacks --write-tree/--merge-base (Git 2.40 or newer required)"
                    .to_string()
            }
            Self::OriginalParentMissing => {
                "original commit parent could not be resolved".to_string()
            }
            Self::LandedParentMissing => "landed commit parent could not be resolved".to_string(),
            Self::LandedTreeMissing => "landed commit tree could not be resolved".to_string(),
            Self::MergeTreeNotStarted => "git merge-tree could not be started".to_string(),
            Self::MergeTreeFailed {
                exit_code: Some(code),
            } => format!("git merge-tree failed with exit code {code}"),
            Self::MergeTreeFailed { exit_code: None } => {
                "git merge-tree was terminated by a signal".to_string()
            }
        }
    }
}

/// 一次复放取证的判定与本地诊断。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReplayOutcome {
    /// 判定结果，可直接进入记录。
    pub verdict: ReplayVerdict,
    /// Git 的原始错误文本，可能含本机绝对路径；只用于本地诊断。
    pub diagnostic: Option<String>,
}

const PATCH_ID_MISMATCH: &str = "patch_id_mismatch: same position/message has different diff";
const REPLAY_TREE_MISMATCH: &str = "replay_tree_mismatch: replaying the original commit onto the landed parent yields a different tree";
const REPLAY_CONFLICT: &str =
    "replay_conflict: replaying the original commit onto the landed parent conflicts";

/// 从提交消息末尾提取 `Agent-Run:` trailer 值（若存在）。
pub fn extract_agent_run_trailer(message: &str) -> Option<String> {
    for line in message.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("Agent-Run:") {
            let value = rest.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    None
}

/// 基于最终入队 PR head 的有序提交与合入 `main` 后的有序提交建立逐提交映射。
pub fn map_rebased_commits(
    final_pr_commits: &[GitCommitInfo],
    merged_main_commits: &[GitCommitInfo],
) -> Vec<CommitOidMapping> {
    map_rebased_commits_with_replay(final_pr_commits, merged_main_commits, |_, _| {
        ReplayVerdict::NotAttempted
    })
}

/// 同 [`map_rebased_commits`]，但允许在 `patch-id` 不同时用复放取证决定两端是否为同一变更。
///
/// `replay` 只在两端 `patch-id` 不同、位置相同且不属顺序不一致时被调用。复放通过后，
/// `Agent-Run:` trailer 与提交消息的核对照常执行，不因复放通过而跳过。
pub fn map_rebased_commits_with_replay<F>(
    final_pr_commits: &[GitCommitInfo],
    merged_main_commits: &[GitCommitInfo],
    mut replay: F,
) -> Vec<CommitOidMapping>
where
    F: FnMut(&GitCommitInfo, &GitCommitInfo) -> ReplayVerdict,
{
    if final_pr_commits.len() != merged_main_commits.len() {
        let reason = format!(
            "commit_count_mismatch: pr={}, main={} (possible squash or non-rebase merge)",
            final_pr_commits.len(),
            merged_main_commits.len()
        );
        return final_pr_commits
            .iter()
            .map(|pr_commit| CommitOidMapping {
                original_oid: pr_commit.oid.clone(),
                main_oid: None,
                primary_run_id: extract_agent_run_trailer(&pr_commit.message),
                unresolved_reason: Some(reason.clone()),
            })
            .collect();
    }

    let mut pr_patch_counts: HashMap<&str, usize> = HashMap::new();
    for c in final_pr_commits {
        if let Some(pid) = c.patch_id.as_deref() {
            *pr_patch_counts.entry(pid).or_insert(0) += 1;
        }
    }
    let mut main_patch_counts: HashMap<&str, usize> = HashMap::new();
    let mut main_patch_index: HashMap<&str, usize> = HashMap::new();
    for (idx, c) in merged_main_commits.iter().enumerate() {
        if let Some(pid) = c.patch_id.as_deref() {
            *main_patch_counts.entry(pid).or_insert(0) += 1;
            main_patch_index.entry(pid).or_insert(idx);
        }
    }

    final_pr_commits
        .iter()
        .enumerate()
        .zip(merged_main_commits)
        .map(|((idx, pr_commit), main_commit)| {
            let pr_run = extract_agent_run_trailer(&pr_commit.message);
            let main_run = extract_agent_run_trailer(&main_commit.message);
            let pr_msg = pr_commit.message.trim();
            let main_msg = main_commit.message.trim();
            let run_mismatch = pr_run != main_run;

            let mut mapping = CommitOidMapping {
                original_oid: pr_commit.oid.clone(),
                main_oid: None,
                primary_run_id: pr_run,
                unresolved_reason: None,
            };

            let (Some(pr_pid), Some(main_pid)) = (
                pr_commit.patch_id.as_deref(),
                main_commit.patch_id.as_deref(),
            ) else {
                mapping.unresolved_reason =
                    Some("missing_patch_id: empty diff or unverifiable patch-id".to_string());
                return mapping;
            };

            if pr_patch_counts.get(pr_pid).copied().unwrap_or(0) > 1
                || main_patch_counts.get(main_pid).copied().unwrap_or(0) > 1
            {
                mapping.unresolved_reason = Some(
                    "ambiguous_patch_id: multiple commits share identical patch-id".to_string(),
                );
                return mapping;
            }

            if pr_pid != main_pid {
                if main_patch_index
                    .get(pr_pid)
                    .is_some_and(|&m_idx| m_idx != idx)
                {
                    mapping.unresolved_reason = Some(
                        "commit_order_mismatch: patch-id found at different commit position"
                            .to_string(),
                    );
                    return mapping;
                }
                match replay(pr_commit, main_commit) {
                    ReplayVerdict::Matched => {}
                    ReplayVerdict::TreeMismatch => {
                        mapping.unresolved_reason = Some(REPLAY_TREE_MISMATCH.to_string());
                        return mapping;
                    }
                    ReplayVerdict::Conflict => {
                        mapping.unresolved_reason = Some(REPLAY_CONFLICT.to_string());
                        return mapping;
                    }
                    ReplayVerdict::Unavailable(reason) => {
                        // 只写稳定分类与必要退出码，Git 原始错误文本留在本地诊断里。
                        mapping.unresolved_reason = Some(format!(
                            "{PATCH_ID_MISMATCH} (replay unavailable: {})",
                            reason.reason()
                        ));
                        return mapping;
                    }
                    ReplayVerdict::NotAttempted => {
                        mapping.unresolved_reason = Some(PATCH_ID_MISMATCH.to_string());
                        return mapping;
                    }
                }
            }

            if run_mismatch {
                mapping.unresolved_reason = Some("agent_run_trailer_mismatch".to_string());
            } else if pr_msg != main_msg {
                mapping.unresolved_reason = Some("commit_message_mismatch".to_string());
            } else {
                mapping.main_oid = Some(main_commit.oid.clone());
            }
            mapping
        })
        .collect()
}

fn compute_commit_patch_id(repo_dir: &Path, oid: &str) -> Result<Option<String>, String> {
    let show = Command::new("git")
        .current_dir(repo_dir)
        .args([
            "show",
            "--no-show-signature",
            "--format=",
            "--patch",
            "--no-color",
            oid,
        ])
        .output()
        .map_err(|err| format!("无法执行 git show: {err}"))?;
    if !show.status.success() {
        return Err(format!(
            "git show {oid} 失败: {}",
            String::from_utf8_lossy(&show.stderr).trim()
        ));
    }
    if show.stdout.is_empty() {
        return Ok(None);
    }

    let mut child = Command::new("git")
        .current_dir(repo_dir)
        .args(["patch-id", "--stable"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("无法启动 git patch-id: {err}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin
            .write_all(&show.stdout)
            .map_err(|err| format!("写入 git patch-id stdin 失败: {err}"))?;
    }
    let out = child
        .wait_with_output()
        .map_err(|err| format!("等待 git patch-id 失败: {err}"))?;
    if !out.status.success() {
        return Err(format!(
            "git patch-id 失败: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8(out.stdout)
        .map_err(|err| format!("git patch-id 输出不是 UTF-8: {err}"))?;
    let patch_id = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().next())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    Ok(patch_id)
}

/// 从指定本地 Git 仓库读取 `rev_range` 内全部非 merge commit（按时间正序，含稳定 `patch-id`）。
pub fn read_git_commits(repo_dir: &Path, rev_range: &str) -> Result<Vec<GitCommitInfo>, String> {
    let rev_list = Command::new("git")
        .current_dir(repo_dir)
        .args(["rev-list", "--no-merges", "--reverse", rev_range])
        .output()
        .map_err(|err| format!("无法执行 git rev-list: {err}"))?;
    if !rev_list.status.success() {
        return Err(format!(
            "git rev-list 失败: {}",
            String::from_utf8_lossy(&rev_list.stderr).trim()
        ));
    }
    let stdout = String::from_utf8(rev_list.stdout)
        .map_err(|err| format!("git rev-list 输出不是 UTF-8: {err}"))?;

    let mut commits = Vec::new();
    for oid in stdout.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let log = Command::new("git")
            .current_dir(repo_dir)
            .args(["log", "-1", "--no-show-signature", "--format=%B", oid])
            .output()
            .map_err(|err| format!("无法执行 git log: {err}"))?;
        if !log.status.success() {
            return Err(format!(
                "git log 失败: {}",
                String::from_utf8_lossy(&log.stderr).trim()
            ));
        }
        let message = String::from_utf8(log.stdout)
            .map_err(|err| format!("git log 输出不是 UTF-8: {err}"))?;
        let patch_id = compute_commit_patch_id(repo_dir, oid)?;
        commits.push(GitCommitInfo {
            oid: oid.to_string(),
            message,
            patch_id,
        });
    }
    Ok(commits)
}

#[derive(Clone, Copy)]
enum ReplaySource {
    Landing,
    LocalRewrite,
}

impl ReplaySource {
    fn git(self, repo: &Path) -> Command {
        let mut git = Command::new("git");
        git.current_dir(repo);
        if matches!(self, Self::LocalRewrite) {
            git.env("GIT_NO_LAZY_FETCH", "1")
                .env("GIT_NO_REPLACE_OBJECTS", "1");
        }
        git
    }
}

fn resolve_rev(repo_dir: &Path, rev: &str, source: ReplaySource) -> Option<String> {
    let out = source
        .git(repo_dir)
        .args(["rev-parse", "--verify", "--quiet", rev])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    let oid = text.lines().next()?.trim();
    (!oid.is_empty()).then(|| oid.to_string())
}

/// 本机 `git merge-tree` 是否同时支持 `--write-tree`（Git 2.38）与 `--merge-base`（Git 2.40）。
///
/// 帮助文本写作 `--[no-]merge-base`，因此按 `merge-base` 子串匹配，不按完整选项名。
pub fn git_merge_tree_replay_supported(repo_dir: &Path) -> bool {
    let Ok(out) = Command::new("git")
        .current_dir(repo_dir)
        .args(["merge-tree", "-h"])
        .output()
    else {
        return false;
    };
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    text.contains("write-tree") && text.contains("merge-base")
}

/// 复放取证：以 `original_oid` 的父提交为合并基，把 `original_oid` 重放到 `main_oid` 的
/// 父提交上，结果树与 `main_oid` 的树相同即判定两端是同一变更。
///
/// 合并基必须显式指定：git 自动取的是整个 PR 的分叉点，多提交 PR 会得到不同的树。
/// `git merge-tree --write-tree` 只把结果树写进对象库，不改引用、索引与工作区。冲突时
/// 退出码为 1 且首行仍输出树 OID，因此必须先判退出码再比对树。
///
/// Git 的原始错误文本只放进 [`ReplayOutcome::diagnostic`]，判定与记录只用
/// [`ReplayUnavailable`] 的稳定分类与退出码。
pub fn verify_rebased_replay(repo_dir: &Path, original_oid: &str, main_oid: &str) -> ReplayOutcome {
    let source = ReplaySource::Landing;
    let Some(original_parent) = resolve_rev(repo_dir, &format!("{original_oid}^"), source) else {
        return unavailable(ReplayUnavailable::OriginalParentMissing);
    };
    let Some(main_parent) = resolve_rev(repo_dir, &format!("{main_oid}^"), source) else {
        return unavailable(ReplayUnavailable::LandedParentMissing);
    };
    replay(
        repo_dir,
        original_oid,
        main_oid,
        &original_parent,
        &main_parent,
        source,
    )
}

fn unavailable(reason: ReplayUnavailable) -> ReplayOutcome {
    ReplayOutcome {
        verdict: ReplayVerdict::Unavailable(reason),
        diagnostic: None,
    }
}

fn replay(
    repo_dir: &Path,
    original_oid: &str,
    main_oid: &str,
    original_parent: &str,
    main_parent: &str,
    source: ReplaySource,
) -> ReplayOutcome {
    let Some(landed_tree) = resolve_rev(repo_dir, &format!("{main_oid}^{{tree}}"), source) else {
        return unavailable(ReplayUnavailable::LandedTreeMissing);
    };

    let out = source
        .git(repo_dir)
        .arg("merge-tree")
        .arg("--write-tree")
        .arg(format!("--merge-base={original_parent}"))
        .arg(main_parent)
        .arg(original_oid)
        .output();
    let out = match out {
        Ok(out) => out,
        Err(err) => {
            return ReplayOutcome {
                verdict: ReplayVerdict::Unavailable(ReplayUnavailable::MergeTreeNotStarted),
                diagnostic: Some(err.to_string()),
            };
        }
    };

    match out.status.code() {
        Some(0) => {
            let tree = String::from_utf8_lossy(&out.stdout);
            let tree = tree.lines().next().unwrap_or_default().trim();
            ReplayOutcome {
                verdict: if tree.eq_ignore_ascii_case(landed_tree.as_str()) {
                    ReplayVerdict::Matched
                } else {
                    ReplayVerdict::TreeMismatch
                },
                diagnostic: None,
            }
        }
        Some(1) => ReplayOutcome {
            verdict: ReplayVerdict::Conflict,
            diagnostic: None,
        },
        exit_code => ReplayOutcome {
            verdict: ReplayVerdict::Unavailable(ReplayUnavailable::MergeTreeFailed { exit_code }),
            diagnostic: Some(String::from_utf8_lossy(&out.stderr).trim().to_string()),
        },
    }
}
