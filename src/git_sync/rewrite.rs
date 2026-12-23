//! A rebase before the final PR head is a different operation from landing it.
//! Verify explicit, Run-scoped chains offline. Never search for a similar commit.
use super::{GitCommitInfo, ReplayVerdict, extract_agent_run_trailer, verify_rebased_replay};
use crate::commit_oid::{is_full_oid, normalize_full_oid};
use crate::run_id::validate_run_id;
use crate::schema::{CommitRewrite, RewriteFailure as Failure};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::{Command, Output};

impl CommitRewrite {
    pub(crate) fn check_shape(&self) -> Result<(), String> {
        validate_run_id(&self.run_id)?;
        let mut seen = BTreeSet::new();
        if self.oids.len() < 2
            || self.oids.iter().any(|oid| {
                !is_full_oid(oid) || oid.len() != self.oids[0].len() || !seen.insert(oid)
            })
            || self
                .kept_base
                .iter()
                .any(|oid| Some(oid) == self.oids.last() || !seen.remove(oid))
        {
            return Err("invalid_rewrite_chain".into());
        }
        Ok(())
    }
}

/// The first OID names a Run link. All intermediate names must be supplied in
/// the order in which Git replaced them. Only the last is in the PR range.
pub fn verify_rewrites(
    repo: &Path,
    commits: &[GitCommitInfo],
    chains: &[String],
    keep_base: &[String],
) -> Result<Vec<CommitRewrite>, String> {
    let full = |value: &str| normalize_full_oid(value).ok_or("rewrite_requires_full_oid");
    let keep = keep_base
        .iter()
        .map(|s| full(s))
        .collect::<Result<BTreeSet<_>, _>>()?;
    let mut used = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut records = Vec::new();
    for spec in chains {
        let (run, path) = spec.split_once(':').ok_or("invalid_rewrite_chain")?;
        let mut record = CommitRewrite {
            run_id: run.into(),
            oids: path.split(':').map(full).collect::<Result<_, _>>()?,
            kept_base: Vec::new(),
            unresolved_reason: None,
        };
        record.check_shape()?;
        if !seen.insert((run, record.oids.clone())) {
            continue;
        }
        let target = record.oids.last().unwrap();
        let Some(commit) = commits.iter().find(|c| c.oid == *target) else {
            return Err("rewrite_target_outside_pr".into());
        };
        // Even a matching tree cannot select one of several final candidates
        // with the same patch. The ordinary PR mapping checks the landed side.
        if commit.patch_id.is_none()
            || commits
                .iter()
                .filter(|c| c.patch_id == commit.patch_id)
                .count()
                != 1
        {
            record.unresolved_reason = Some(Failure::RewriteAmbiguous);
        } else {
            for pair in record.oids.windows(2) {
                let result = verify_step(repo, &pair[0], &pair[1], run, keep.contains(&pair[0]));
                match result {
                    Ok(true) => {
                        used.insert(pair[0].clone());
                        record.kept_base.push(pair[0].clone());
                    }
                    Ok(false) => {}
                    Err(reason) => {
                        record.unresolved_reason = Some(reason);
                        break;
                    }
                }
            }
        }
        records.push(record);
    }
    if keep.iter().any(|oid| {
        !used.contains(oid)
            && !records
                .iter()
                .any(|r| r.unresolved_reason.is_some() && r.oids[..r.oids.len() - 1].contains(oid))
    }) {
        return Err("keep_base_requires_conflicted_rewrite_source".into());
    }
    Ok(records)
}

fn git(repo: &Path, args: &[&str]) -> Result<Output, Failure> {
    Command::new("git")
        .current_dir(repo)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(args)
        .output()
        .map_err(|_| Failure::RewriteReplayUnavailable)
}

struct Commit {
    parent: String,
    identity: Vec<u8>,
}

fn read(repo: &Path, oid: &str, run: &str) -> Result<Commit, Failure> {
    let out = git(
        repo,
        &[
            "show",
            "-s",
            "--no-notes",
            "--format=%H%x00%P%x00%an%x00%ae%x00%aI%x00%B",
            oid,
        ],
    )?;
    if !out.status.success() {
        return Err(Failure::RewriteObjectMissing);
    }
    let mut fields = out.stdout.splitn(3, |b| *b == 0);
    if fields.next() != Some(oid.as_bytes()) {
        return Err(Failure::RewriteInvalidCommit);
    }
    let parent = std::str::from_utf8(fields.next().ok_or(Failure::RewriteInvalidCommit)?)
        .map_err(|_| Failure::RewriteInvalidCommit)?;
    if !is_full_oid(parent) {
        return Err(Failure::RewriteInvalidCommit);
    }
    let identity = fields.next().ok_or(Failure::RewriteInvalidCommit)?;
    let message = identity
        .splitn(4, |b| *b == 0)
        .nth(3)
        .ok_or(Failure::RewriteInvalidCommit)?;
    if extract_agent_run_trailer(&String::from_utf8_lossy(message)).is_some_and(|id| id != run) {
        return Err(Failure::RewriteOwnerConflict);
    }
    Ok(Commit {
        parent: parent.to_owned(),
        identity: identity.to_vec(),
    })
}

fn paths(bytes: &[u8]) -> BTreeSet<&[u8]> {
    bytes.split(|b| *b == 0).filter(|p| !p.is_empty()).collect()
}

fn changed(repo: &Path, a: &str, b: &str) -> Result<Vec<u8>, Failure> {
    let out = git(
        repo,
        &[
            "diff-tree",
            "--no-renames",
            "--no-commit-id",
            "--name-only",
            "-r",
            "-z",
            a,
            b,
        ],
    )?;
    if !out.status.success() {
        return Err(Failure::RewriteReplayUnavailable);
    }
    Ok(out.stdout)
}

// Only an explicit decision to keep the new parent's versions of *all*
// conflicted files can use this path. Compare Git path bytes, not display names.
// Non-conflicted content (including modes) must replay exactly, and a real
// change must survive. No path or Git diagnostic goes into the public record.
fn retained_parent(
    repo: &Path,
    old: &str,
    src: &Commit,
    new: &str,
    dst: &Commit,
) -> Result<(), Failure> {
    let result = git(
        repo,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            &format!("--merge-base={}", src.parent),
            &dst.parent,
            old,
        ],
    )?;
    if result.status.code() != Some(1) {
        return Err(Failure::RewriteReplayUnavailable);
    }
    let mut parts = result.stdout.splitn(2, |b| *b == 0);
    let tree = std::str::from_utf8(parts.next().unwrap_or_default())
        .map_err(|_| Failure::RewriteConflict)?;
    let conflicts = paths(parts.next().unwrap_or_default());
    if !is_full_oid(tree) || conflicts.is_empty() {
        return Err(Failure::RewriteConflict);
    }
    let surviving = changed(repo, &dst.parent, new)?;
    let replay_delta = changed(repo, tree, new)?;
    if surviving.is_empty()
        || !paths(&surviving).is_disjoint(&conflicts)
        || !paths(&replay_delta).is_subset(&conflicts)
    {
        return Err(Failure::RewriteTreeMismatch);
    }
    Ok(())
}

fn verify_step(repo: &Path, old: &str, new: &str, run: &str, keep: bool) -> Result<bool, Failure> {
    let src = read(repo, old, run)?;
    let dst = read(repo, new, run)?;
    if src.identity != dst.identity {
        return Err(Failure::RewriteMetadataMismatch);
    }
    if src.parent == dst.parent
        || changed(repo, &src.parent, old)?.is_empty()
        || changed(repo, &dst.parent, new)?.is_empty()
    {
        return Err(Failure::RewriteInvalidCommit);
    }
    let outcome = verify_rebased_replay(repo, old, new);
    if let Some(detail) = outcome.diagnostic {
        eprintln!(
            "art: replay of {} could not be completed: {detail}",
            &old[..12]
        );
    }
    match outcome.verdict {
        ReplayVerdict::Matched => Ok(false),
        ReplayVerdict::Conflict if keep => {
            retained_parent(repo, old, &src, new, &dst)?;
            Ok(true)
        }
        ReplayVerdict::Conflict => Err(Failure::RewriteConflict),
        ReplayVerdict::TreeMismatch => Err(Failure::RewriteTreeMismatch),
        ReplayVerdict::Unavailable(_) | ReplayVerdict::NotAttempted => {
            Err(Failure::RewriteReplayUnavailable)
        }
    }
}
