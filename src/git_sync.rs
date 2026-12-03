//! Merge Queue Rebase 后的逐提交 `original_oid -> main_oid` 确定性映射。
//!
//! 实现契约 §3.3 的两步规则并加入 `git patch-id --stable` 内容取证：
//! 1. 基于最终入队并合入的 PR head 有序提交列表与 `main` 对应有序提交列表按序一一配对，
//!    同时核对 `patch_id` 唯一一致性、提交顺序、`Agent-Run:` trailer 与提交消息；
//! 2. 严禁仅凭消息或位置认定同一变更：同消息不同改动（`patch_id_mismatch`）、顺序不一致
//!    （`commit_order_mismatch`）、空 diff/无 patch-id（`missing_patch_id`）、多候选共享同一
//!    patch-id（`ambiguous_patch_id`）或提交数不等（`commit_count_mismatch`）一律失败关闭，
//!    保留 `main_oid = None` 并记录明确 `unresolved_reason`。

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::schema::CommitOidMapping;

/// 单条 Git 提交的 OID、完整提交消息与稳定 `patch-id`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCommitInfo {
    pub oid: String,
    pub message: String,
    pub patch_id: Option<String>,
}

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

            let (Some(pr_pid), Some(main_pid)) = (
                pr_commit.patch_id.as_deref(),
                main_commit.patch_id.as_deref(),
            ) else {
                return CommitOidMapping {
                    original_oid: pr_commit.oid.clone(),
                    main_oid: None,
                    primary_run_id: pr_run,
                    unresolved_reason: Some(
                        "missing_patch_id: empty diff or unverifiable patch-id".to_string(),
                    ),
                };
            };

            if pr_patch_counts.get(pr_pid).copied().unwrap_or(0) > 1
                || main_patch_counts.get(main_pid).copied().unwrap_or(0) > 1
            {
                return CommitOidMapping {
                    original_oid: pr_commit.oid.clone(),
                    main_oid: None,
                    primary_run_id: pr_run,
                    unresolved_reason: Some(
                        "ambiguous_patch_id: multiple commits share identical patch-id".to_string(),
                    ),
                };
            }

            if pr_pid != main_pid {
                let reason = if main_patch_index
                    .get(pr_pid)
                    .is_some_and(|&m_idx| m_idx != idx)
                {
                    "commit_order_mismatch: patch-id found at different commit position".to_string()
                } else {
                    "patch_id_mismatch: same position/message has different diff".to_string()
                };
                return CommitOidMapping {
                    original_oid: pr_commit.oid.clone(),
                    main_oid: None,
                    primary_run_id: pr_run,
                    unresolved_reason: Some(reason),
                };
            }

            if pr_run != main_run {
                CommitOidMapping {
                    original_oid: pr_commit.oid.clone(),
                    main_oid: None,
                    primary_run_id: pr_run,
                    unresolved_reason: Some("agent_run_trailer_mismatch".to_string()),
                }
            } else if pr_msg != main_msg {
                CommitOidMapping {
                    original_oid: pr_commit.oid.clone(),
                    main_oid: None,
                    primary_run_id: pr_run,
                    unresolved_reason: Some("commit_message_mismatch".to_string()),
                }
            } else {
                CommitOidMapping {
                    original_oid: pr_commit.oid.clone(),
                    main_oid: Some(main_commit.oid.clone()),
                    primary_run_id: pr_run,
                    unresolved_reason: None,
                }
            }
        })
        .collect()
}

fn compute_commit_patch_id(repo_dir: &Path, oid: &str) -> Result<Option<String>, String> {
    let show = Command::new("git")
        .current_dir(repo_dir)
        .args(["show", "--format=", "--patch", "--no-color", oid])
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
            .args(["log", "-1", "--format=%B", oid])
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
