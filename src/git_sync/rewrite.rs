//! A rebase before the final PR head is a different operation from landing it.
//! Verify explicit, Run-scoped chains offline. Never search for a similar commit.
use super::{GitCommitInfo, ReplaySource, ReplayVerdict, replay};
use crate::commit_oid::{is_full_oid, normalize_full_oid};
use crate::run_id::validate_run_id;
use crate::schema::{CommitRewrite, RewriteFailure as Failure};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Output;

impl CommitRewrite {
    pub(crate) fn from_spec(spec: &str) -> Result<Self, String> {
        let (run, path) = spec.split_once(':').ok_or("invalid_rewrite_chain")?;
        let record = Self {
            run_id: run.into(),
            oids: path.split(':').map(full_oid).collect::<Result<_, _>>()?,
            kept_base: Vec::new(),
            unresolved_reason: None,
        };
        record.check_shape()?;
        Ok(record)
    }

    pub(crate) fn same_path(&self, other: &Self) -> bool {
        self.run_id == other.run_id && self.oids == other.oids
    }

    /// A freshly verified, longer history can fill in missing versions, but
    /// must account for every previously verified name in the same order.
    pub(crate) fn preserves(&self, old: &Self) -> bool {
        if self.unresolved_reason.is_some()
            || self.run_id != old.run_id
            || self.oids.last() != old.oids.last()
        {
            return false;
        }
        if self.oids.len() <= old.oids.len() {
            return self == old;
        }
        let mut names = self.oids.iter();
        old.oids.iter().all(|oid| names.any(|name| name == oid))
    }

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

fn full_oid(value: &str) -> Result<String, &'static str> {
    normalize_full_oid(value).ok_or("rewrite_requires_full_oid")
}

/// The first OID names a Run link. All intermediate names must be supplied in
/// the order in which Git replaced them. Only the last is in the PR range.
pub fn verify_rewrites(
    repo: &Path,
    commits: &[GitCommitInfo],
    chains: &[String],
    keep_base: &[String],
    verified: &[CommitRewrite],
) -> Result<Vec<CommitRewrite>, String> {
    verify_rewrites_with_diagnostics(repo, commits, chains, keep_base, verified, |message| {
        eprintln!("{message}");
    })
}

/// Like [`verify_rewrites`], with a caller-supplied destination for local
/// Git replay diagnostics. These messages never belong in a public record.
pub fn verify_rewrites_with_diagnostics(
    repo: &Path,
    commits: &[GitCommitInfo],
    chains: &[String],
    keep_base: &[String],
    verified: &[CommitRewrite],
    mut diagnostic: impl FnMut(String),
) -> Result<Vec<CommitRewrite>, String> {
    let keep = keep_base
        .iter()
        .map(|s| full_oid(s))
        .collect::<Result<BTreeSet<_>, _>>()?;
    let mut used = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut targets = BTreeSet::new();
    let mut records = Vec::new();
    for spec in chains {
        let mut record = CommitRewrite::from_spec(spec)?;
        if !seen.insert((record.run_id.clone(), record.oids.clone())) {
            continue;
        }
        let target = record.oids.last().unwrap();
        if !targets.insert((record.run_id.clone(), target.clone())) {
            return Err("rewrite_merge_chains: supply one --rewrite per Run and final commit, listing all versions in order".into());
        }
        let prior = verified
            .iter()
            .find(|old| old.unresolved_reason.is_none() && old.same_path(&record));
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
                let retained = prior.is_some_and(|old| old.kept_base.contains(&pair[0]));
                let result = verify_step(
                    repo,
                    &pair[0],
                    &pair[1],
                    retained || keep.contains(&pair[0]),
                    &mut diagnostic,
                );
                let kept = match result {
                    // Only the exact, previously verified path can stand in
                    // for an unavailable replay (including absent blobs).
                    // Still check the other hops and reject contradictions.
                    Err(Failure::RewriteObjectMissing | Failure::RewriteReplayUnavailable)
                        if prior.is_some() =>
                    {
                        retained
                    }
                    Ok(kept) => kept,
                    Err(reason) => {
                        record.unresolved_reason = Some(reason);
                        break;
                    }
                };
                if kept {
                    used.insert(pair[0].clone());
                    record.kept_base.push(pair[0].clone());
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
    ReplaySource::LocalRewrite
        .git(repo)
        .args(args)
        .output()
        .map_err(|_| Failure::RewriteReplayUnavailable)
}

struct Commit {
    parent: String,
    identity: Vec<u8>,
}

// At a shallow boundary %P is empty even if another ref supplied the
// parent object. Only raw headers can distinguish that case from a root.
fn hidden_parent(repo: &Path, oid: &str) -> Result<String, Failure> {
    let raw = git(repo, &["cat-file", "commit", oid])?;
    if !raw.status.success() {
        return Err(Failure::RewriteObjectMissing);
    }
    let mut parents = raw
        .stdout
        .split(|b| *b == b'\n')
        .take_while(|line| !line.is_empty())
        .filter_map(|line| line.strip_prefix(b"parent "));
    let parent = std::str::from_utf8(parents.next().ok_or(Failure::RewriteInvalidCommit)?)
        .map_err(|_| Failure::RewriteInvalidCommit)?;
    if parents.next().is_some() || parent.len() != oid.len() || !is_full_oid(parent) {
        return Err(Failure::RewriteInvalidCommit);
    }
    let object = git(repo, &["cat-file", "-t", parent])?;
    if !object.status.success() {
        return Err(Failure::RewriteObjectMissing);
    }
    if object.stdout.trim_ascii() != b"commit" {
        return Err(Failure::RewriteInvalidCommit);
    }
    Ok(parent.to_owned())
}

fn read(repo: &Path, oid: &str) -> Result<Commit, Failure> {
    let out = git(
        repo,
        &[
            "show",
            "-s",
            "--no-notes",
            "--no-show-signature",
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
    let parent = match parent {
        "" => hidden_parent(repo, oid)?,
        id if is_full_oid(id) => id.to_owned(),
        _ => return Err(Failure::RewriteInvalidCommit),
    };
    let identity = fields.next().ok_or(Failure::RewriteInvalidCommit)?;
    // Identity includes the message and trailer. Only the Run projection
    // knows whether this link is primary or contributing.
    Ok(Commit {
        parent,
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
            "--ignore-submodules=none",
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

fn verify_step(
    repo: &Path,
    old: &str,
    new: &str,
    keep: bool,
    diagnostic: &mut impl FnMut(String),
) -> Result<bool, Failure> {
    let src = read(repo, old)?;
    let dst = read(repo, new)?;
    if src.identity != dst.identity {
        return Err(Failure::RewriteMetadataMismatch);
    }
    if src.parent == dst.parent
        || changed(repo, &src.parent, old)?.is_empty()
        || changed(repo, &dst.parent, new)?.is_empty()
    {
        return Err(Failure::RewriteInvalidCommit);
    }
    // Resolving old^ or new^ again would hide a shallow parent.
    let outcome = replay(
        repo,
        old,
        new,
        &src.parent,
        &dst.parent,
        ReplaySource::LocalRewrite,
    );
    if let Some(detail) = outcome.diagnostic {
        diagnostic(format!(
            "art: replay of {} could not be completed: {detail}",
            &old[..12]
        ));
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
