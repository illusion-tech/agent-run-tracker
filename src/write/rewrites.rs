//! The PR file owns Git evidence. A cache rebuilt from a partial or
//! temporarily conflicting dataset cannot decide which evidence to discard.
use crate::schema::{CommitRewrite, PrSyncRecord, RewriteFailure};
use crate::store::RewriteSummary;

fn conflict(chain: &CommitRewrite, reason: &str) -> String {
    format!(
        "rewrite_evidence_conflict: {reason} (Run {}, original {}). Check the ranges and --task. For a chain recorded on the wrong PR, use --drop-rewrite RUN:OLD:...:FINAL",
        chain.run_id, chain.oids[0]
    )
}

fn check_landing(
    prior: &PrSyncRecord,
    record: &PrSyncRecord,
    chain: &CommitRewrite,
) -> Result<(), String> {
    let target = chain.oids.last().expect("validated chain");
    let old = prior
        .commit_mappings
        .iter()
        .find(|m| &m.original_oid == target)
        .and_then(|m| m.main_oid.as_deref());
    let Some(new) = record
        .commit_mappings
        .iter()
        .find(|m| &m.original_oid == target)
    else {
        return Err(conflict(
            chain,
            &format!("rewrite_target_outside_pr: {target}"),
        ));
    };
    // A previously unresolved landing may acquire its first mapping.
    if let Some(old) = old
        && new.main_oid.as_deref() != Some(old)
    {
        let reason = match &new.main_oid {
            Some(next) => format!("rewrite_landing_changed: {old} -> {next}"),
            None => format!(
                "rewrite_target_unresolved: {old} -> unresolved ({})",
                new.unresolved_reason.as_deref().unwrap_or("no mapping")
            ),
        };
        return Err(conflict(chain, &reason));
    }
    Ok(())
}

pub(super) fn prepare(
    prior: Option<&PrSyncRecord>,
    record: &mut PrSyncRecord,
    drops: &[String],
    verify: impl FnOnce(&[CommitRewrite]) -> Result<Vec<CommitRewrite>, String>,
) -> Result<Vec<CommitRewrite>, String> {
    let mut stored: Vec<_> = prior
        .into_iter()
        .flat_map(|pr| &pr.commit_rewrites)
        .filter(|chain| chain.unresolved_reason.is_none())
        .cloned()
        .collect();
    let mut removed = Vec::new();
    for spec in drops {
        let path = CommitRewrite::from_spec(spec)?;
        let count = stored.len();
        stored.retain(|chain| !chain.same_path(&path));
        if stored.len() == count {
            return Err(
                "rewrite_drop_not_found: supply the exact verified chain on this PR".into(),
            );
        }
        removed.push(path);
    }
    if let Some(prior) = prior {
        for old in &stored {
            check_landing(prior, record, old)?;
        }
    }
    let supplied = verify(&stored)?;
    for chain in &supplied {
        chain.check_shape()?;
        if removed.iter().any(|path| path.same_path(chain)) {
            return Err("rewrite_drop_conflict: cannot submit and drop the same chain".into());
        }
    }
    let mut merged = Vec::new();
    for old in &stored {
        // Only compare against supplied paths. Older files may have multiple
        // verified paths to a target. Keep all until one covers them all.
        let Some(new) = supplied
            .iter()
            .find(|new| new.run_id == old.run_id && new.oids.last() == old.oids.last())
        else {
            merged.push(old.clone());
            continue;
        };
        if let Some(reason) = new.unresolved_reason {
            let code = serde_json::to_value(reason).map_err(|e| e.to_string())?;
            return Err(conflict(old, code.as_str().unwrap_or("rewrite_failed")));
        }
        if !new.preserves(old) {
            return Err(conflict(
                old,
                "rewrite_chain_changed: include all verified versions in order",
            ));
        }
        // One longer chain can replace several historical paths. Keep
        // the order stable when only a subset is explicitly reverified.
        if !merged.contains(new) {
            merged.push(new.clone());
        }
    }
    for new in supplied {
        if !merged.contains(&new) {
            merged.push(new);
        }
    }
    record.commit_rewrites = merged;
    Ok(stored)
}

pub(super) fn check_projection(
    prior: Option<&PrSyncRecord>,
    record: &PrSyncRecord,
    stored: &[CommitRewrite],
    summary: &RewriteSummary,
) -> Result<(), String> {
    for (chain, reason) in &summary.failures {
        // A temporarily missing Run cannot authorize a new association.
        // An existing chain stays in the file with its Git verdict intact.
        if *reason == RewriteFailure::RewriteLinkMissing && !stored.contains(chain) {
            return Err("rewrite_link_missing: supply the Run's full original commit".into());
        }
        if stored.iter().any(|old| chain.preserves(old)) {
            // Missing local inputs must not mask loss of the task that
            // authorizes this link once those inputs are restored.
            if prior.is_some_and(|p| p.task_id != record.task_id) {
                return Err(conflict(
                    chain,
                    "rewrite_owner_conflict: cannot verify changed --task",
                ));
            }
            if *reason == RewriteFailure::RewriteOwnerConflict && !stored.contains(chain) {
                return Err(conflict(chain, "rewrite_owner_conflict"));
            }
        }
    }
    Ok(())
}
