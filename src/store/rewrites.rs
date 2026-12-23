//! Run-specific rewrites are applied only after *all* PRs and direct links
//! are known. Do not extend prefix matching to old commit names.
use super::{PrSyncRecord, TelemetryDb};
use crate::schema::{CommitRewrite, RewriteFailure as Failure};
use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;

#[derive(Default, Serialize)]
pub struct RewriteSummary {
    pub total: usize,
    pub resolved: usize,
    pub unresolved: Vec<Failure>,
    #[serde(skip)]
    pub(crate) failures: Vec<(CommitRewrite, Failure)>,
}

impl TelemetryDb {
    /// Exercise the same projection as a cold report before replacing a PR.
    /// A missing link cannot authorize an association with a future Run.
    pub(crate) fn preview_rewrite_links(
        dir: &Path,
        record: &PrSyncRecord,
    ) -> Result<Option<RewriteSummary>, String> {
        if record.commit_rewrites.is_empty() {
            return Ok(None);
        }
        for chain in &record.commit_rewrites {
            chain.check_shape()?;
        }
        let mut db = Self::open_in_memory()?;
        let mut summary = RewriteSummary::default();
        db.atomically(|db| db.load_with_pr(dir, |_, _| {}, Some((record, &mut summary))))?;
        Ok(Some(summary))
    }
}

struct Claims {
    direct: HashMap<String, usize>,
}

impl Claims {
    fn collect(prs: &[PrSyncRecord]) -> Self {
        let mut direct = HashMap::new();
        for pr in prs {
            for m in &pr.commit_mappings {
                *direct
                    .entry(m.original_oid.to_ascii_lowercase())
                    .or_default() += 1;
            }
        }
        Self { direct }
    }

    fn resolve(
        &self,
        conn: &Connection,
        pr: &PrSyncRecord,
        chain: &CommitRewrite,
    ) -> rusqlite::Result<Result<String, Failure>> {
        let (target, prior) = chain.oids.split_last().expect("validated commit chain");
        let run = chain.run_id.as_str();
        let Some(primary) = conn.query_row(
            "SELECT link_role='primaryauthor' FROM commit_links WHERE run_id=?1 AND original_oid=?2",
            params![run, prior[0]],
            |row| row.get::<_, bool>(0),
        ).optional()? else {
            return Ok(Err(Failure::RewriteLinkMissing));
        };
        if self.direct.get(target) != Some(&1)
            || prior.iter().any(|oid| self.direct.contains_key(oid))
        {
            return Ok(Err(Failure::RewriteAmbiguous));
        }
        if let Some(reason) = chain.unresolved_reason {
            return Ok(Err(reason));
        }
        let Some(mapping) = pr
            .commit_mappings
            .iter()
            .find(|m| &m.original_oid == target)
        else {
            return Ok(Err(Failure::RewriteTargetUnresolved));
        };
        let Some(main) = mapping
            .main_oid
            .as_deref()
            .filter(|id| crate::commit_oid::is_full_oid(id))
        else {
            return Ok(Err(Failure::RewriteTargetUnresolved));
        };
        if !pr.merged || mapping.unresolved_reason.is_some() {
            return Ok(Err(Failure::RewriteTargetUnresolved));
        }
        if primary
            && mapping
                .primary_run_id
                .as_deref()
                .is_some_and(|owner| owner != run)
        {
            return Ok(Err(Failure::RewriteOwnerConflict));
        }
        // An explicit PR on the original link or a shared task is necessary.
        // A shared task alone never chooses an OID or Run.
        let same_task: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM run_tasks WHERE run_id=?1 AND task_id=?2)",
            params![run, pr.task_id],
            |r| r.get(0),
        )?;
        // A second primary author on a newer name contradicts the claim,
        // even when neither commit carries an Agent-Run trailer.
        for (i, oid) in chain.oids.iter().enumerate() {
            if primary
                && i > 0
                && conn.query_row(
                    "SELECT EXISTS(SELECT 1 FROM commit_links WHERE run_id<>?1
                 AND original_oid=?2 AND link_role='primaryauthor')",
                    params![run, oid],
                    |r| r.get::<_, bool>(0),
                )?
            {
                return Ok(Err(Failure::RewriteOwnerConflict));
            }
            let link = conn.query_row(
                "SELECT pr_number, main_oid FROM commit_links WHERE run_id=?1 AND original_oid=?2",
                params![run, oid],
                |r| Ok((r.get::<_, Option<u64>>(0)?, r.get::<_, Option<String>>(1)?)),
            ).optional()?;
            match link {
                Some((number, landed))
                    if number.is_some_and(|n| n != pr.pr_number)
                        || (i == 0 && !same_task && number.is_none())
                        || landed.as_deref().is_some_and(|id| id != main) =>
                {
                    return Ok(Err(Failure::RewriteOwnerConflict));
                }
                _ => {}
            }
        }
        Ok(Ok(main.to_owned()))
    }
}

pub(super) fn project(
    conn: &Connection,
    prs: &[PrSyncRecord],
    mut preview: Option<(&PrSyncRecord, &mut RewriteSummary)>,
) -> Result<(), String> {
    if prs.iter().all(|pr| pr.commit_rewrites.is_empty()) {
        return Ok(());
    }
    let claims = Claims::collect(prs);
    let fail = |e: rusqlite::Error| format!("rewrite_projection_failed: {e}");
    // Decide all claims against the same links, before collapsing any of them.
    let mut decisions = Vec::new();
    let mut eligible = HashMap::new();
    for pr in prs {
        for chain in &pr.commit_rewrites {
            let outcome = claims.resolve(conn, pr, chain).map_err(fail)?;
            // Failed attempts in old records cannot reserve a name.
            if outcome.is_ok() {
                for oid in &chain.oids {
                    *eligible.entry((&chain.run_id, oid)).or_insert(0usize) += 1;
                }
            }
            decisions.push((pr, chain, outcome));
        }
    }
    // For legacy duplicates of a single original, report the eligible path
    // before any failed attempts regardless of their order in the file.
    decisions.sort_by_key(|(_, _, result)| result.is_err());
    let mut counted = HashSet::new();
    for (pr, chain, mut outcome) in decisions {
        let run = &chain.run_id;
        let original = &chain.oids[0];
        if outcome.is_ok() && chain.oids.iter().any(|oid| eligible[&(run, oid)] > 1) {
            outcome = Err(Failure::RewriteAmbiguous);
        }
        if let Some((record, summary)) = &mut preview
            && record.pr_number == pr.pr_number
        {
            if let Err(reason) = &outcome {
                summary.failures.push((chain.clone(), *reason));
            }
            if counted.insert((run, original)) {
                summary.total += 1;
                match &outcome {
                    Ok(_) => summary.resolved += 1,
                    Err(reason) => summary.unresolved.push(*reason),
                }
            }
        }
        match outcome {
            Ok(main) => {
                conn.execute(
                    "UPDATE commit_links SET main_oid=?3, pr_number=?4, unresolved_reason=NULL
                         WHERE run_id=?1 AND original_oid=?2",
                    params![run, original, main, pr.pr_number],
                )
                .map_err(fail)?;
                // Preserve the first link in this cache, even if the Run
                // recorded every rebase. The JSONL keeps all original facts.
                for oid in &chain.oids[1..] {
                    conn.execute(
                        "DELETE FROM commit_links WHERE run_id=?1 AND original_oid=?2",
                        params![run, oid],
                    )
                    .map_err(fail)?;
                }
            }
            Err(reason) => {
                let code = serde_json::to_value(reason).map_err(|e| e.to_string())?;
                conn.execute(
                        "UPDATE commit_links SET unresolved_reason=?3
                         WHERE run_id=?1 AND original_oid=?2 AND main_oid IS NULL AND unresolved_reason IS NULL",
                        params![run,original,code.as_str()]).map_err(fail)?;
            }
        }
    }
    Ok(())
}
