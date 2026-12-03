//! Merge Queue Rebase 后的逐提交 `original_oid -> main_oid` 确定性映射。
//!
//! 实现契约 §3.3 的两步规则：
//! 1. 基于最终入队并合入的 PR head 有序提交列表与 `main` 对应有序提交列表按序一一配对，
//!    逐条核对 `Agent-Run:` 与提交消息一致性，建立唯一 `original_oid -> main_oid` 映射；
//! 2. 歧义或非逐提交重放（如 squash / 提交数不等 / 消息不匹配）时失败关闭，
//!    保留 `main_oid = None` 并记录 `unresolved_reason`。

use std::path::Path;
use std::process::Command;

use crate::schema::CommitOidMapping;

/// 单条 Git 提交的 OID 与完整提交消息。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitCommitInfo {
    pub oid: String,
    pub message: String,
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

    final_pr_commits
        .iter()
        .zip(merged_main_commits)
        .map(|(pr_commit, main_commit)| {
            let pr_run = extract_agent_run_trailer(&pr_commit.message);
            let main_run = extract_agent_run_trailer(&main_commit.message);
            let pr_msg = pr_commit.message.trim();
            let main_msg = main_commit.message.trim();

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

/// 从指定本地 Git 仓库读取 `rev_range` 内全部非 merge commit（按时间正序）。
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
        commits.push(GitCommitInfo {
            oid: oid.to_string(),
            message,
        });
    }
    Ok(commits)
}
