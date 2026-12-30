//! Review the exact files and the baseline that would be visible together.
//! An approval for a task must not silently authorize a second task's work.
use super::{FileKind, Repo, Request, Selected, WriteError, blob, tracked_path, unit_name};
use crate::{
    attribution::{Graph, Run, change},
    layout::{ReadLayout, repo_sources, repos_dir},
    rules::{RunChecker, record_violations},
    schema::{EventEnvelope, EventPayload},
    work_item::{DATASETS_FILE, Datasets, work_item_violation},
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug, Serialize)]
pub struct MemberScope {
    pub affected_tasks: BTreeSet<String>,
    pub required_runs: BTreeSet<String>,
    pub selection: String,
}

fn invalid(code: &str) -> WriteError {
    WriteError::Validation(code.to_owned())
}

fn inspect(
    req: &Request<'_>,
    file: &std::path::Path,
    bytes: &[u8],
    datasets: &Datasets,
    graph: &mut Graph,
    tasks: &mut BTreeSet<String>,
    required: &mut BTreeSet<String>,
) -> Result<(), WriteError> {
    let file_id = file
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("invalid_member_run"))?;
    let mut run = Run::default();
    let mut check = RunChecker::new(file_id);
    for (i, line) in bytes.split(|b| *b == b'\n').enumerate() {
        if line.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let raw: serde_json::Value =
            serde_json::from_slice(line).map_err(|_| invalid("invalid_member_run"))?;
        crate::redaction::check_raw_public_event_json(&raw)
            .map_err(|_| invalid("invalid_member_run"))?;
        let e: EventEnvelope =
            serde_json::from_value(raw).map_err(|_| invalid("invalid_member_run"))?;
        if let Some(v) = record_violations(&e).first() {
            return Err(invalid(v.code));
        }
        if let EventPayload::TaskLinked { task_id } = &e.payload {
            if let Some(v) = work_item_violation(Some(datasets), req.dataset, task_id) {
                return Err(invalid(v.code));
            }
            tasks.insert(task_id.clone());
        }
        if let Some(c) = change(&e) {
            c.check_dataset(req.dataset, Some(datasets))
                .map_err(invalid)?;
            tasks.extend(c.tasks().cloned());
            if let Some(edge) = &c.delegation {
                required.insert(edge.target_run.clone());
            }
        }
        if let Some(r) = crate::registration::fact(&e) {
            r.check_location(&req.root.join(file)).map_err(invalid)?;
            r.check_dataset(req.dataset, Some(datasets))
                .map_err(invalid)?;
            tasks.insert(r.task_id.clone());
            if let Some(previous) = r.previous() {
                required.insert(previous.to_owned());
            }
        }
        if let Some(f) = crate::work::fact(&e) {
            f.check_dataset(req.dataset, Some(datasets))
                .map_err(invalid)?;
            tasks.insert(f.task_id.clone());
            if let Some(end) = f.claim.endpoint() {
                required.insert(end.run_id.clone());
            }
        }
        check.push(i + 1, &e);
        run.observe(&e).map_err(invalid)?;
    }
    if let Some((_, v)) = check.finish().first() {
        return Err(invalid(v.code));
    }
    if let Some(parent) = run.delegating_parent() {
        required.insert(parent.to_owned());
    }
    graph.add(file_id, &run);
    Ok(())
}

pub(super) fn review(
    req: &Request<'_>,
    repo: &Repo,
    base: &str,
    destination: (&str, &str),
    files: &[Selected],
) -> Result<Option<MemberScope>, WriteError> {
    let changed = files
        .iter()
        .filter(|f| f.kind == FileKind::Run)
        .any(|f| super::run_state(&f.bytes).2);
    if !changed {
        return Ok(None);
    }
    // A Git remote can point at extra push destinations, even when its
    // fetch URL and branch still match the reviewed baseline.
    if req.via == super::Via::Push {
        let pushes = super::git_text(
            &repo.top,
            &["remote", "get-url", "--push", "--all", req.remote],
        )
        .map_err(|_| invalid("missing_member_destination"))?;
        if pushes.trim().is_empty()
            || pushes
                .lines()
                .any(|url| !super::same_repository(url.trim(), destination.0))
        {
            return Err(invalid("member_destination_mismatch"));
        }
    }
    let declaration = blob(&repo.top, base, &format!("{}{DATASETS_FILE}", repo.prefix))?
        .ok_or_else(|| invalid("missing_member_dataset"))?;
    let datasets = Datasets::parse(
        std::str::from_utf8(&declaration).map_err(|_| invalid("invalid_member_dataset"))?,
    )
    .map_err(|_| invalid("invalid_member_dataset"))?;
    let local = Datasets::load(req.root).map_err(WriteError::Validation)?;
    if local.as_ref().and_then(|d| d.work_items(req.dataset)) != datasets.work_items(req.dataset) {
        return Err(invalid("member_dataset_changed"));
    }
    let mut required = BTreeSet::new();
    let mut tasks = BTreeSet::new();
    let mut checked = BTreeSet::new();
    let mut graph = Graph::default();
    let mut hash = Sha256::new();
    hash.update(
        serde_json::to_vec(&(
            "art-member-publication-v1",
            req.dataset,
            unit_name(&req.unit),
            req.via,
            req.remote,
            destination,
            base,
            req.auto_merge,
            req.merge_method,
        ))
        .expect("publication identifiers"),
    );
    for f in files {
        hash.update(Sha256::digest(f.git_path.as_bytes()));
        hash.update(Sha256::digest(&f.bytes));
        if f.kind != FileKind::Run {
            continue;
        }
        let id = std::path::Path::new(&f.rel)
            .file_stem()
            .and_then(|x| x.to_str())
            .ok_or_else(|| invalid("invalid_member_run"))?;
        if !checked.insert(id.to_owned()) {
            return Err(invalid("run_recorded_elsewhere"));
        }
        inspect(
            req,
            std::path::Path::new(&f.rel),
            &f.bytes,
            &datasets,
            &mut graph,
            &mut tasks,
            &mut required,
        )?;
    }
    if !required.is_subset(&checked) {
        // Resolve layout and spelling locally, but read unselected files only
        // at the pinned base. A local-only child is not a published endpoint.
        let repos = repos_dir(req.root);
        let sources = repo_sources(&mut ReadLayout::new(&repos), Some(&repos.join(req.dataset)))
            .map_err(|e| WriteError::Runtime(e.into_message()))?;
        let mut paths = BTreeMap::new();
        for path in sources.runs {
            if let Some(id) = path.file_stem().and_then(|s| s.to_str()) {
                paths.insert(id.to_owned(), path);
            }
        }
        while let Some(id) = required.difference(&checked).next().cloned() {
            let missing = || invalid(&format!("missing_member_endpoint: {id}"));
            let path = tracked_path(
                &super::real_path(&repo.top)?,
                paths.get(&id).ok_or_else(missing)?,
            )?;
            let bytes = blob(&repo.top, base, &path)?.ok_or_else(missing)?;
            inspect(
                req,
                paths.get(&id).ok_or_else(missing)?,
                &bytes,
                &datasets,
                &mut graph,
                &mut tasks,
                &mut required,
            )?;
            checked.insert(id);
        }
    }
    graph.check().map_err(invalid)?;
    Ok(Some(MemberScope {
        affected_tasks: tasks,
        required_runs: required,
        selection: format!("sel_{:x}", hash.finalize()),
    }))
}
