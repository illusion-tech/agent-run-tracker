//! Serialize PR updates and link batches in one dataset. Dry runs write nothing.
use super::{Evidence, Record, Result, Source, TelemetryDb, Totals, check_link_task, path_for};
use crate::fs_atomic::replace_verified;
use crate::layout::{self, ReadLayout, Section, check_record_destination};
use crate::schema::PrSyncRecord;
use serde::Serialize;
use std::fs;
use std::path::Path;

#[derive(Debug, Serialize)]
pub struct SyncResult {
    pub dry_run: bool,
    pub added: usize,
    pub duplicates: usize,
    pub preview: String,
    pub linked: Totals,
}

fn previous(file: &Path) -> Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(file) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Ok(m) if m.is_file() => fs::read(file).map(Some).map_err(|_| "read_failed"),
        _ => Err("invalid_links_path"),
    }
}

pub(crate) fn check_pr(
    root: &Path,
    dir: &Path,
    pr: &PrSyncRecord,
    old: Option<&str>,
) -> Result<()> {
    let Some(old) = old else { return Ok(()) };
    let prior: PrSyncRecord = serde_json::from_str(old).map_err(|_| "invalid_pr")?;
    let Some(task) = prior.task_id else {
        return Ok(());
    };
    if pr.task_id.as_ref() == Some(&task)
        && pr
            .review_rework_rounds
            .is_none_or(|n| prior.review_rework_rounds.is_some_and(|x| x <= n))
    {
        return Ok(());
    }
    let tasks = Section::Tasks
        .dir(root, dir)
        .map_err(|_| "invalid_links_path")?;
    if !tasks.try_exists().map_err(|_| "read_failed")? {
        return Ok(());
    }
    let file = path_for(&tasks, &task)?;
    check_record_destination(root, &file).map_err(|_| "invalid_links_path")?;
    let Some(bytes) = previous(&file)? else {
        return Ok(());
    };
    let record = Record::stored(&bytes)?;
    let revoked = record.revoked();
    if record
        .links
        .iter()
        .filter(|l| !l.revoked(&revoked))
        .any(|link| {
            matches!(link.source,Source::GithubReview{pr:p,round,..} if p==pr.pr_number &&
            (pr.task_id.as_ref()!=Some(&task) || pr.review_rework_rounds.is_some_and(|n|n<round)))
        })
    {
        return Err("linked_review_conflict");
    }
    Ok(())
}

/// Merge a strict batch against a fresh projection. Repeating a confirmed
/// preview checks the exact resulting set of bound claims, including decisions.
pub fn sync_links(
    root: &Path,
    repo: &str,
    bytes: &[u8],
    dry_run: bool,
    expect: Option<&str>,
) -> Result<SyncResult> {
    let batch = Record::parse(bytes)?;
    if batch.repo != repo {
        return Err("wrong_dataset");
    }
    check_link_task(root, repo, &batch.task_id)?;
    let repos = layout::repos_dir(root);
    let key = layout::repo_key(&repos, repo).map_err(|_| "invalid_dataset")?;
    if key != repo {
        return Err("wrong_dataset");
    }
    let dir = repos.join(&key);
    if !dir.is_dir() {
        return Err("missing_run");
    }
    let _guard = if dry_run {
        None
    } else {
        Some(crate::write::metadata_lock(root, &dir).map_err(|err| {
            if err.ends_with(" (lock_unverified)") {
                "lock_unverified"
            } else {
                "write_conflict"
            }
        })?)
    };
    let tasks = Section::Tasks
        .dir(root, &dir)
        .map_err(|_| "invalid_links_path")?;
    let path = path_for(&tasks, &batch.task_id)?;
    check_record_destination(root, &path).map_err(|_| "invalid_links_path")?;
    if path.parent().is_none_or(|p| p.is_symlink()) {
        return Err("invalid_links_path");
    }
    let original = previous(&path)?;
    let mut record = match original.as_deref() {
        Some(old) => super::read_record(&mut ReadLayout::new(&repos), root, &path, old)?,
        None => Record::empty(repo.to_owned(), batch.task_id.clone()),
    };
    if record.task_id != batch.task_id || record.repo != batch.repo {
        return Err("wrong_task");
    }
    let incoming = batch.links.len() + batch.decisions.len() + batch.revocations.len();
    let revocations_only = batch.links.is_empty() && batch.decisions.is_empty();
    let duplicates = record.merge(batch)?;
    let mut db = TelemetryDb::open_in_memory().map_err(|_| "read_failed")?;
    db.load_repo_dir(&dir).map_err(|_| "invalid_data")?;
    // A Git merge can leave more than two tasks in conflict. A batch can
    // retire claims on only one task, so validate its revocation bindings
    // without requiring every other conflict to be fixed in the same step.
    if revocations_only {
        record.check_graph(&mut super::record::Reviews::new())?;
    } else {
        db.check_link_records(Some(&record))?;
    }
    let evidence = Evidence::read(&db, &record, None)?;
    let revoked = record
        .revocations
        .iter()
        .map(|v| v.link_id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    for link in &mut record.links {
        if revoked.contains(&link.id) {
            continue;
        }
        let computed = evidence.binding(link)?;
        if link
            .binding
            .as_ref()
            .is_some_and(|value| *value != computed)
        {
            return Err("stale_selection");
        }
        link.binding = Some(computed);
    }
    let preview = record.fingerprint()?;
    if expect.is_some_and(|hash| hash != preview) {
        return Err("preview_changed");
    }
    let linked = evidence.summarize(&record, false);
    let added = incoming - duplicates;
    if !dry_run && added != 0 {
        let mut bytes = serde_json::to_vec_pretty(&record).map_err(|_| "invalid_links")?;
        bytes.push(b'\n');
        replace_verified(&path, &bytes, original.as_deref()).map_err(|_| "write_conflict")?;
    }
    Ok(SyncResult {
        dry_run,
        added,
        duplicates,
        preview,
        linked,
    })
}
