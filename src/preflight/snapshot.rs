use super::*;
use agent_run_tracker::config::{self, ActiveState};
use agent_run_tracker::work_item::DATASETS_FILE;
use std::io::ErrorKind;

type Outcome = (Decision, Code);

/// Private inputs for detecting a change between two observations. None of
/// these paths, receipts or fingerprints is included in the public report.
#[derive(Default, PartialEq)]
struct Observation {
    git: PathBuf,
    root: PathBuf,
    state: Option<ActiveState>,
    files: Vec<(PathBuf, String)>,
    receipts: Vec<deferred::Deferred>,
}

pub(super) fn assess(cwd: &Path, path: &Path, q: &Query, initial: Report) -> (Report, Outcome) {
    let scan = || {
        let mut report = initial.clone();
        let mut inputs = Observation::default();
        let outcome =
            inspect(cwd, path, q, &mut report, &mut inputs).unwrap_or_else(|code| (Stop, code));
        (report, outcome, inputs)
    };
    stable(&initial, scan)
}

fn stable(
    initial: &Report,
    mut scan: impl FnMut() -> (Report, Outcome, Observation),
) -> (Report, Outcome) {
    // Rebind on every attempt. Never follow a new pointer to make an old
    // result look consistent. Even recovery suggestions need a stable view.
    let mut previous = None;
    for _ in 0..3 {
        let current = scan();
        let (_, (decision, _), _) = current;
        if decision == Stop || previous.as_ref() == Some(&current) {
            return (current.0, current.1);
        }
        previous = Some(current);
    }
    (initial.clone(), (Stop, "run_changed_during_check"))
}

#[cfg(test)]
#[test]
fn recovery_requires_two_agreeing_observations_even_when_the_decision_is_unchanged() {
    let initial = Report::new(
        "demo",
        &Query {
            task: "gh:example/demo#203".into(),
            harness: "openai/codex/cli".into(),
            runtime: None,
            expect_run: None,
            year_month: None,
        },
    )
    .unwrap();
    let scan = |version: &str| {
        let observed = Observation {
            files: vec![("record".into(), version.into())],
            ..Observation::default()
        };
        (
            initial.clone(),
            (ReviewCleanup, "ended_pending_cleanup"),
            observed,
        )
    };
    let mut unstable = ["a", "b", "c"].into_iter();
    let (_, result) = stable(&initial, || scan(unstable.next().unwrap()));
    assert!(matches!(result, (Stop, "run_changed_during_check")));
    let mut settles = ["a", "b", "b"].into_iter();
    let (_, result) = stable(&initial, || scan(settles.next().unwrap()));
    assert!(matches!(result, (ReviewCleanup, "ended_pending_cleanup")));
}

fn marker(path: &Path) -> Result<(), Code> {
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Ok(_) => Err("lock_observed"),
        Err(_) => Err("lock_unverified"),
    }
}

fn ordinary_dir(path: &Path) -> bool {
    match path.symlink_metadata() {
        Ok(m) => m.is_dir(),
        Err(e) => e.kind() == ErrorKind::NotFound,
    }
}

fn inspect(
    cwd: &Path,
    path: &Path,
    q: &Query,
    r: &mut Report,
    seen: &mut Observation,
) -> Result<Outcome, Code> {
    r.checks.worktree = Unavailable;
    seen.git = config::current_git_dir(cwd).map_err(|_| "worktree_unavailable")?;
    r.checks.worktree = Passed;
    r.checks.pointer_binding = Unavailable;
    r.pointer.state = "unverified";
    let local = seen.git.join("art");
    if !ordinary_dir(&local) {
        return Err("pointer_unverified");
    }
    let pointer = local.join("active-run.json");
    seen.state = config::read_state(&pointer).map_err(|_| "pointer_unverified")?;
    let active = seen.state.as_ref().map(|s| &s.active);

    // Only canonicalize the caller's path. In particular a dangling, remote
    // or otherwise inaccessible pointer target must never be probed.
    let requested = run_data_root(cwd, path).map_err(|_| "data_repo_unavailable")?;
    seen.root = fs::canonicalize(requested).map_err(|_| "data_repo_unavailable")?;
    let root = &seen.root;
    if root.to_str().is_none() || !root.is_dir() {
        return Err("data_repo_unavailable");
    }
    if let Some(a) = active {
        if !a.data_repo.is_absolute() || validate_repo_key(&a.repo).is_err() {
            return Err("pointer_unverified");
        }
        if a.data_repo != *root || !a.repo.eq_ignore_ascii_case(&r.dataset) {
            return conflict(r);
        }
    }
    // Never traverse a redirected dataset tree to resolve its key.
    let repos = repos_dir(root);
    for dir in [root.join("data"), root.join("data/v1"), repos.clone()] {
        if !ordinary_dir(&dir) {
            return Err("data_repo_unavailable");
        }
    }
    r.dataset = repo_key(&repos, &r.dataset).map_err(|_| "dataset_unavailable")?;
    if let Some(a) = active {
        if a.repo != r.dataset {
            return conflict(r);
        }
        if validate_year_month(&a.year_month).is_err() || validate_run_id(&a.run_id).is_err() {
            return Err("pointer_unverified");
        }
        r.checks.pointer_binding = Passed;
        r.pointer.run_id = Some(a.run_id.clone());
        r.pointer.year_month = Some(a.year_month.clone());
        r.pointer.expected_match = q
            .expect_run
            .as_ref()
            .map(|id| *id == a.run_id && q.year_month.as_ref().is_none_or(|m| *m == a.year_month));
    } else {
        r.pointer.state = "idle";
        r.checks.pointer_binding = NotApplicable;
        r.checks.record = NotApplicable;
    }
    marker(&pointer.with_extension("json.lock"))?;
    if active.is_none() && q.expect_run.is_some() {
        return Err("no_active_run");
    }
    if r.pointer.expected_match == Some(false) {
        return Err("active_run_mismatch");
    }
    // Only inspect the explicit destination after binding the pointer.
    // A pending resume may already have appended its first task link.
    if let Some(a) = active
        && let Err(reason) = check_draft_pointer(root, &a.run_id)
    {
        if reason == "draft_pending" {
            r.pointer.state = reason;
        }
        return Err(reason);
    }

    // Writers still load the config even with explicit destinations. Ignore
    // every value in it, including the configured cache and default paths.
    if load_user_config().is_ok() {
        r.checks.config = Passed;
    } else {
        r.checks.config = Unavailable;
        r.issues.push("config_unavailable");
    }
    let datasets = declaration(root, q, r, &mut seen.files);
    r.pin(root);
    let datasets = datasets?;
    let bound = Bound {
        root,
        repo: &r.dataset,
        task: &q.task,
        datasets: &datasets,
    };
    let record = if let Some(state) = &seen.state {
        let a = &state.active;
        r.checks.record = Unavailable;
        let record = bound
            .record(&a.run_id, &a.year_month, Some(state), &mut seen.files)
            .inspect_err(|code| {
                if matches!(*code, "record_unverified" | "invalid_handoff_ticket") {
                    r.checks.record = Failed;
                }
            })?;
        r.checks.record = Passed;
        r.pointer.task_linked = Some(record.linked);
        r.pointer.state = if state.pending_handoff.is_some() {
            "handoff_pending"
        } else if record.ended {
            "ended_pending_cleanup"
        } else {
            "active"
        };
        Some(record)
    } else {
        None
    };

    r.checks.deferred = Unavailable;
    let common = common_git_dir(&seen.git).map_err(|_| "deferred_unverified")?;
    let rows = bound.deferred(&common, active, &mut seen.receipts, &mut seen.files)?;
    let earlier = !rows.matches.is_empty();
    let uncertain = rows.unverified > 0;
    r.deferred = Some(rows);
    if uncertain {
        return Err("deferred_unverified");
    }
    r.checks.deferred = Passed;
    if let (Some(a), Some(record)) = (active, record) {
        if !record.has_tasks {
            return Ok((VerifyOwner, "run_without_work_item"));
        }
        if !record.linked {
            return Ok((Occupied, "task_not_linked"));
        }
        if r.pointer.state == "handoff_pending" {
            return Ok((ReviewHandoff, "handoff_pending"));
        }
        if record.ended {
            return Ok((ReviewCleanup, "ended_pending_cleanup"));
        }
        if a.harness_id != q.harness {
            return Ok((Occupied, "executor_mismatch"));
        }
        match (&q.runtime, &a.declared_root_runtime) {
            (Some(id), Some(saved)) if *id != saved.runtime_id => {
                return Ok((Occupied, "executor_mismatch"));
            }
            (Some(_), Some(_)) => {}
            _ => return Ok((VerifyOwner, "identity_unverified")),
        }
    } else if earlier {
        return Ok((ReviewDeferred, "deferred_pending"));
    }
    if let Some(&code) = r.issues.first() {
        return Err(code);
    }
    Ok(match active {
        None => (Start, "worktree_idle"),
        Some(_) if q.expect_run.is_none() => (VerifyOwner, "ownership_unverified"),
        Some(_) => (ResumeCandidate, "session_continuity_required"),
    })
}

fn conflict(r: &mut Report) -> Result<Outcome, Code> {
    r.pointer.state = "target_conflict";
    r.checks.pointer_binding = Failed;
    Err("target_conflict")
}

fn declaration(
    root: &Path,
    q: &Query,
    r: &mut Report,
    files: &mut Vec<(PathBuf, String)>,
) -> Result<Datasets, Code> {
    r.checks.dataset = Unavailable;
    let path = root.join(DATASETS_FILE);
    match path.symlink_metadata() {
        Err(e) if e.kind() == ErrorKind::NotFound => {
            r.checks.dataset = Failed;
            r.issues.push("declaration_missing");
            return Err("dataset_undeclared");
        }
        Ok(meta) if meta.is_file() => {}
        _ => return Err("dataset_unavailable"),
    }
    let bytes = fs::read(&path).map_err(|_| "dataset_unavailable")?;
    files.push((path, bytes_digest(&bytes)));
    r.checks.dataset = Failed;
    let text = std::str::from_utf8(&bytes).map_err(|_| "invalid_datasets")?;
    let datasets = Datasets::parse(text).map_err(|_| "invalid_datasets")?;
    if let Some(v) = dataset_violation(Some(&datasets), &r.dataset) {
        r.issues.push("key_missing");
        return Err(v.code);
    }
    r.declared = datasets.work_items(&r.dataset).map(str::to_owned);
    r.checks.dataset = Passed;
    if let Some(v) = work_item_violation(Some(&datasets), &r.dataset, &q.task) {
        r.checks.work_item = Failed;
        return Err(v.code);
    }
    r.checks.work_item = Passed;
    Ok(datasets)
}

/// All record paths originate at the explicit root and key, including when
/// reading common-directory receipts that may belong to other worktrees.
struct Bound<'a> {
    root: &'a Path,
    repo: &'a str,
    task: &'a str,
    datasets: &'a Datasets,
}

struct Record {
    linked: bool,
    has_tasks: bool,
    ended: bool,
}

impl Bound<'_> {
    fn record(
        &self,
        id: &str,
        month: &str,
        state: Option<&ActiveState>,
        files: &mut Vec<(PathBuf, String)>,
    ) -> Result<Record, Code> {
        let path =
            resolve_run_file(self.root, self.repo, month, id).map_err(|_| "record_unavailable")?;
        marker(&path.with_file_name(format!(".{id}.jsonl.lock")))?;
        if !path.symlink_metadata().is_ok_and(|m| m.is_file())
            || !path.canonicalize().is_ok_and(|p| p.starts_with(self.root))
        {
            return Err("record_unavailable");
        }
        let contents = fs::read_to_string(&path).map_err(|_| "record_unavailable")?;
        let mut tasks = BTreeSet::new();
        let mut valid = true;
        let mut root_run = true;
        let (_, end, _) = run_end::read_lifecycle(
            &path,
            &contents,
            id,
            state.map(|s| &s.active),
            true,
            |event| match &event.payload {
                EventPayload::TaskLinked { task_id } => {
                    valid &= work_item_violation(Some(self.datasets), self.repo, task_id).is_none();
                    tasks.insert(task_id.clone());
                }
                EventPayload::RunStarted { parent_run_id, .. } => {
                    root_run = parent_run_id.is_none()
                }
                _ => {}
            },
        )
        .map_err(|_| "record_unverified")?;
        if !valid {
            return Err("record_unverified");
        }
        if let Some(s) = state
            && let Some(ticket) = &s.pending_handoff
            && (!root_run || !run_registration::valid_ticket(ticket, &s.active, &contents))
        {
            return Err("invalid_handoff_ticket");
        }
        files.push((path, bytes_digest(contents.as_bytes())));
        Ok(Record {
            linked: tasks.contains(self.task),
            has_tasks: !tasks.is_empty(),
            ended: end.is_some(),
        })
    }

    fn deferred(
        &self,
        common: &Path,
        active: Option<&ActiveRun>,
        receipts: &mut Vec<deferred::Deferred>,
        files: &mut Vec<(PathBuf, String)>,
    ) -> Result<Deferred, Code> {
        let mut rows = Deferred::default();
        for entry in deferred::list_local(common).map_err(|_| "deferred_unverified")? {
            let deferred::Entry::Deferred(row) = entry else {
                rows.unverified += 1;
                continue;
            };
            if !row.data_repo.is_absolute() || validate_repo_key(&row.repo).is_err() {
                rows.unverified += 1;
                continue;
            }
            if row.repo != self.repo || row.data_repo != self.root {
                continue;
            }
            if active.is_some_and(|a| a.run_id == row.run_id) {
                return Err("deferred_pointer_overlap");
            }
            if row
                .imports
                .iter()
                .any(|i| i.selection.adapter != run_defer::READER)
            {
                rows.unverified += 1;
                continue;
            }
            match self.record(&row.run_id, &row.year_month, None, files) {
                Ok(record) if record.linked => rows.matches.push(json!({
                    "run_id":row.run_id,"year_month":row.year_month,
                    "state":if record.ended{"ended_pending_cleanup"}else{"deferred_pending"}
                })),
                Ok(_) => {}
                Err(_) => rows.unverified += 1,
            }
            receipts.push(row);
        }
        Ok(rows)
    }
}
