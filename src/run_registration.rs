//! Preview never takes a writer lock. Confirmation checks the complete
//! selection again under the same worktree -> data repository lock order as start.
#[path = "run_backfill.rs"]
pub(super) mod backfill;
use super::*;
use agent_run_tracker::{
    config::{ActiveState, active_state, current_git_dir},
    execution::record_digest,
    registration::{self, Disposition, Interval, Origin, Registration, session_anchor},
    schema::{ExecutionFact, RootRuntime},
};
use serde::{Deserialize, Serialize};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Target {
    session_id: String,
    harness_id: String,
    harness_version: String,
    role: RunRole,
    runtime: Option<RootRuntime>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Evidence<D> {
    schema_version: u32,
    evidence_id: String,
    dataset: String,
    task_id: String,
    target: Target,
    source: D,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Bounds {
    first: u64,
    last: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Previous {
    run_id: String,
    year_month: String,
    session_id: String,
    released: bool,
    range: Option<Bounds>,
}

struct Request<D> {
    root: PathBuf,
    input: Evidence<D>,
    proof: PublicAnchor,
    session: PublicAnchor,
    evidence: PublicAnchor,
}

fn error(cli: &GlobalOpts, code: &'static str) -> CliError {
    let reason = cli.error_message(code.to_owned(), |lang| {
        let key = match code {
            "unverified_backfill_source" => "backfill-source-mismatch",
            "backfill_session_mismatch" => "backfill-session-mismatch",
            "unverified_backfill_session" => "backfill-session-unverified",
            "backfill_selection_outside_interval" | "unverified_backfill_positions" => {
                "backfill-position-mismatch"
            }
            "backfill_requires_jsonl" => "backfill-jsonl-required",
            _ => "registration-rejected",
        };
        format!("{} ({code})", lang.text(key))
    });
    CliError::Detailed(WriteError::Validation(reason), json!({"code":code}))
}

fn digest(domain: &str, v: &impl Serialize) -> PublicAnchor {
    PublicAnchor::derive(
        domain,
        &serde_json::to_string(v).expect("typed registration input"),
    )
}

fn named(s: &str) -> bool {
    !s.is_empty() && s.len() <= 512 && s.trim() == s && !s.chars().any(char::is_control)
}

impl<D: serde::de::DeserializeOwned> Request<D> {
    fn read(cwd: &Path, cli: &GlobalOpts, path: &Path) -> Result<Self, CliError> {
        let (Some(data), Some(repo)) = (&cli.data_repo, &cli.repo) else {
            return Err(error(cli, "explicit_target_required"));
        };
        let root = canonical_root(&run_data_root(cwd, data)?)?;
        let bytes = fs::read(path).map_err(|_| error(cli, "unreadable_registration_evidence"))?;
        let input: Evidence<D> = serde_json::from_slice(&bytes)
            .map_err(|_| error(cli, "invalid_registration_evidence"))?;
        let t = &input.target;
        if input.schema_version != 1
            || !named(&input.evidence_id)
            || !named(&t.session_id)
            || !named(&t.harness_version)
            || harness_violation(&t.harness_id).is_some()
            || input.dataset != repo_key(&repos_dir(&root), repo)?
            || parse_work_item(&input.task_id).is_err()
        {
            return Err(error(cli, "invalid_registration_scope"));
        }
        if let Some(runtime) = &t.runtime {
            capabilities::check_runtime(&runtime.runtime_id, cli)?;
            if runtime
                .runtime_version
                .as_deref()
                .is_some_and(|s| !agent_run_tracker::adapters::preview::valid_version(s))
            {
                return Err(error(cli, "invalid_runtime_version"));
            }
        }
        check_dataset(&root, &input.dataset, std::slice::from_ref(&input.task_id))?;
        let proof = digest("art-registration-v1", &bytes_digest(&bytes));
        Ok(Self {
            root,
            session: session_anchor(&t.session_id),
            evidence: PublicAnchor::derive("art-receipt-v1", &input.evidence_id),
            proof,
            input,
        })
    }

    fn active(&self, id: String, ts: i64) -> ActiveRun {
        let t = &self.input.target;
        ActiveRun {
            run_id: id,
            role: t.role,
            harness_id: t.harness_id.clone(),
            harness_version: t.harness_version.clone(),
            declared_root_runtime: t.runtime.clone(),
            started_at_ms: ts,
            year_month: utc_year_month(ts),
            repo: self.input.dataset.clone(),
            data_repo: self.root.clone(),
        }
    }

    fn records(&self, a: &ActiveRun, base: Option<String>, origin: Origin) -> Vec<EventEnvelope> {
        let mut events = opening(a, std::slice::from_ref(&self.input.task_id), base, None);
        let reg = Registration {
            dataset: a.repo.clone(),
            task_id: self.input.task_id.clone(),
            year_month: a.year_month.clone(),
            registered_at_ms: a.started_at_ms,
            start: record_digest(&events[0]),
            evidence: self.evidence.clone(),
            session: self.session.clone(),
            proof: self.proof.clone(),
            origin,
        };
        events
            .push(ExecutionFact::RunRegistration(Box::new(reg)).event(&a.run_id, a.started_at_ms));
        events
    }

    fn preview(
        &self,
        cli: &GlobalOpts,
        events: &[EventEnvelope],
        selection: &str,
    ) -> Result<(), CliError> {
        agent_run_tracker::attribution::preflight_append(
            &self.root,
            &self.input.dataset,
            &events[0].run_id,
            &[],
            events.iter(),
        )
        .map_err(|e| error(cli, e))?;
        let mut checker = agent_run_tracker::rules::RunChecker::new(&events[0].run_id);
        for (index, e) in events.iter().enumerate() {
            if !agent_run_tracker::rules::record_violations(e).is_empty()
                || check_public_redaction(e).is_err()
                || agent_run_tracker::redaction::check_raw_public_event_json(&json!(e)).is_err()
            {
                return Err(error(cli, "invalid_registration_record"));
            }
            checker.push(index + 1, e);
        }
        if !checker.finish().is_empty() {
            return Err(error(cli, "invalid_registration_record"));
        }
        let r = events.iter().find_map(registration::fact).unwrap();
        let base = match &events[0].payload {
            EventPayload::RunStarted { base_oid, .. } => base_oid,
            _ => unreachable!(),
        };
        let t = &self.input.target;
        let scope = json!({"dataset":r.dataset,"task_id":r.task_id,"year_month":r.year_month,"role":t.role,
            "harness_id":t.harness_id,"runtime":t.runtime,"base_oid":base,"origin":r.origin});
        if cli.json {
            println!(
                "{}",
                json!({"ok":true,"preview":true,"selection":selection,"scope":scope,"written":0})
            );
        } else {
            println!(
                "{scope}\n{} {selection}",
                cli.lang.text("registration-preview")
            );
        }
        Ok(())
    }
}

fn target(a: &ActiveRun) -> RunRef<'_> {
    RunRef {
        repo: &a.repo,
        month: &a.year_month,
        run_id: &a.run_id,
    }
}

fn done(cli: &GlobalOpts, id: &str, r: &Registration, written: usize) {
    if cli.json {
        println!(
            "{}",
            json!({"ok":true,"preview":false,"run_id":id,"registered_at_ms":r.registered_at_ms,
            "year_month":r.year_month,"task_ids":[r.task_id],"origin":r.origin,"written":written})
        );
    } else if !cli.quiet {
        println!("{}  {}  {}", id, r.year_month, json!(r.origin));
    }
}

// The ticket contains no input path or private session ID. Preserve the
// original time, base, ID and reviewed prefix even if the tail grows later.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    selection: String,
    next: ActiveRun,
    base: Option<String>,
    length: usize,
}

/// Only check the prepared ticket's shape and binding. Confirming the
/// selection itself requires the original private evidence in `transfer`.
pub(super) fn valid_ticket(pending: &serde_json::Value, old: &ActiveRun, contents: &str) -> bool {
    let Ok(ticket) = serde_json::from_value::<Ticket>(pending.clone()) else {
        return false;
    };
    let next = ticket.next;
    ticket.selection.strip_prefix("sel_").is_some_and(|s| {
        s.len() == 64
            && s.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    }) && next.data_repo == old.data_repo
        && next.repo == old.repo
        && next.run_id != old.run_id
        && validate_run_id(&next.run_id).is_ok()
        && validate_year_month(&next.year_month).is_ok()
        && next.year_month == utc_year_month(next.started_at_ms)
        && ticket
            .base
            .as_deref()
            .is_none_or(agent_run_tracker::commit_oid::is_full_oid)
        && named(&next.harness_version)
        && harness_violation(&next.harness_id).is_none()
        && next.declared_root_runtime.as_ref().is_none_or(|r| {
            agent_run_registry::runtimes().is_ok_and(|ids| ids.check(&r.runtime_id).is_ok())
                && r.runtime_version
                    .as_deref()
                    .is_none_or(agent_run_tracker::adapters::preview::valid_version)
        })
        && ticket.length > 0
        && contents
            .get(..ticket.length)
            .is_some_and(|s| ticket.length == contents.len() || s.ends_with('\n'))
}

fn selection(scope: &impl Serialize) -> String {
    format!(
        "sel_{}",
        bytes_digest(&serde_json::to_vec(scope).expect("typed registration scope"))
    )
}

impl Request<Previous> {
    fn predecessor(
        &self,
        cli: &GlobalOpts,
        old: &ActiveRun,
        contents: &str,
        key: &str,
    ) -> Result<Origin, CliError> {
        let p = &self.input.source;
        let previous_session = session_anchor(&p.session_id);
        if !p.released {
            return Err(error(cli, "executor_still_active"));
        }
        if !named(&p.session_id) || previous_session == self.session {
            return Err(error(cli, "continuation_or_unknown_session"));
        }
        if p.run_id != old.run_id
            || p.year_month != old.year_month
            || self.input.dataset != old.repo
            || self.root != old.data_repo
        {
            return Err(error(cli, "handoff_pointer_changed"));
        }
        let invalid = || error(cli, "invalid_handoff_predecessor");
        let events: Vec<EventEnvelope> = contents
            .lines()
            .filter(|s| !s.trim().is_empty())
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()
            .map_err(|_| invalid())?;
        let first = events.first().ok_or_else(invalid)?;
        let mut root = None;
        let mut linked = false;
        let mut ended = false;
        for (index, e) in events.iter().enumerate() {
            if e.run_id != old.run_id || e.schema_version != EVENT_SCHEMA_VERSION {
                return Err(invalid());
            }
            match &e.payload {
                EventPayload::RunStarted {
                    role,
                    harness_id,
                    harness_version,
                    started_at_ms,
                    parent_run_id,
                    ..
                } if index == 0
                    && parent_run_id.is_none()
                    && old.role == *role
                    && *harness_id == old.harness_id
                    && *harness_version == old.harness_version
                    && *started_at_ms == old.started_at_ms => {}
                EventPayload::RunStarted { .. } => return Err(invalid()),
                _ if index == 0 => return Err(invalid()),
                EventPayload::TaskLinked { task_id } => linked |= *task_id == self.input.task_id,
                EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::RootRuntimeDeclared(r),
                } => {
                    if root.replace(r).is_some() {
                        return Err(invalid());
                    }
                }
                EventPayload::RunEnded { .. } if ended => return Err(invalid()),
                EventPayload::RunEnded { .. } => ended = true,
                _ => {}
            }
        }
        if root != old.declared_root_runtime.as_ref() || !linked {
            return Err(invalid());
        }
        let interval = p.range.as_ref().map(|r| Interval {
            source: previous_session.clone(),
            first: r.first,
            last: r.last,
        });
        let disposition = if ended {
            Disposition::Ended
        } else if interval.is_some() {
            Disposition::Sealed
        } else {
            Disposition::RangePending
        };
        Ok(Origin::Handoff {
            previous: old.run_id.clone(),
            previous_start: record_digest(first),
            confirmation: digest("art-confirm-v1", &key),
            previous_month: old.year_month.clone(),
            previous_session,
            interval,
            disposition,
        })
    }
}
pub(super) fn handoff(
    cwd: &Path,
    cli: &GlobalOpts,
    path: &Path,
    expect: Option<&str>,
) -> Result<(), CliError> {
    transfer(cwd, cli, path, expect, |_| Ok(()))
}

#[derive(PartialEq, Eq, Copy, Clone, Debug)]
enum Step {
    Prepared,
    Recorded,
    Published,
}

fn transfer(
    cwd: &Path,
    cli: &GlobalOpts,
    path: &Path,
    expect: Option<&str>,
    checkpoint: impl Fn(Step) -> Result<(), CliError>,
) -> Result<(), CliError> {
    let tree = expect.map(|_| ActiveRunLock::acquire(cwd)).transpose()?;
    let state = active_state(cwd)?.ok_or_else(|| error(cli, "no_active_run"))?;
    let old = &state.active;
    let req = Request::<Previous>::read(cwd, cli, path)?;
    if old.repo != req.input.dataset || old.data_repo != req.root {
        return Err(error(cli, "handoff_target_mismatch"));
    }
    let read = || -> Result<String, CliError> {
        let file = resolve_run_file(&req.root, &old.repo, &old.year_month, &old.run_id)?;
        fs::read_to_string(file).map_err(|_| error(cli, "unreadable_handoff_predecessor"))
    };
    let contents = read()?;
    // The pointer replacement may have succeeded just before output was lost.
    if old.run_id != req.input.source.run_id {
        if state.pending_handoff.is_none()
            && let Some(key) = expect
        {
            for line in contents.lines() {
                let Ok(event) = serde_json::from_str::<EventEnvelope>(line) else {
                    continue;
                };
                if let Some(r) = registration::fact(&event)
                    && event.run_id == old.run_id
                    && r.proof == req.proof
                    && r.previous() == Some(&req.input.source.run_id)
                    && matches!(&r.origin,Origin::Handoff{confirmation,..} if *confirmation==digest("art-confirm-v1",&key))
                {
                    done(cli, &old.run_id, r, 0);
                    return Ok(());
                }
            }
        }
        return Err(error(cli, "handoff_pointer_changed"));
    }
    agent_run_tracker::write::drafts::ensure_writable(&req.root, &old.run_id)?;
    if deferred::exists(&common_git_dir(&current_git_dir(cwd)?)?, &old.run_id)? {
        return Err(error(cli, "deferred_handoff_predecessor"));
    }

    let resume = state.pending_handoff.is_some();
    let mut ticket = if let Some(pending) = &state.pending_handoff {
        serde_json::from_value::<Ticket>(pending.clone())
            .map_err(|_| error(cli, "invalid_handoff_ticket"))?
    } else {
        Ticket {
            selection: String::new(),
            next: req.active(generate_run_id()?, now_ms()),
            base: current_head_oid(cwd),
            length: contents.len(),
        }
    };
    let next = &ticket.next;
    let prefix = contents
        .get(..ticket.length)
        .ok_or_else(|| error(cli, "handoff_prefix_changed"))?;
    let key = selection(&(
        "handoff-v1",
        &req.proof,
        old,
        &next.year_month,
        &ticket.base,
        content_digest(prefix),
    ));
    if resume
        && (ticket.selection != key || req.active(next.run_id.clone(), next.started_at_ms) != *next)
    {
        return Err(error(cli, "handoff_pending"));
    }
    let origin = req.predecessor(cli, old, prefix, &key)?;
    ticket.selection = key.clone();
    let events = req.records(next, ticket.base.clone(), origin);
    let Some(tree) = tree else {
        return req.preview(cli, &events, &key);
    };
    if expect != Some(&key) {
        return Err(error(cli, "registration_selection_changed"));
    }
    let repo = DataRepo::new(&req.root);
    let mut txn = repo.begin(
        target(next),
        if resume {
            RunOpen::CreateOrAppend
        } else {
            RunOpen::Create
        },
    )?;
    // Serialize against explicit imports, which do not need the active pointer.
    // Only a prepared transfer tolerates later append-only evidence.
    let latest = read()?;
    if !latest.starts_with(prefix)
        || (!resume && (latest != contents || current_head_oid(cwd) != ticket.base))
        || Request::<Previous>::read(cwd, cli, path)?.proof != req.proof
    {
        return Err(error(cli, "registration_selection_changed"));
    }
    if !txn.contents().is_empty()
        && events.iter().any(|e| {
            txn.record(&e.ingest_event_id)
                .is_none_or(|saved| record_digest(saved) != record_digest(e))
        })
    {
        return Err(error(cli, "handoff_successor_changed"));
    }
    txn.stage(&events)?;
    let prepared = ActiveState {
        active: old.clone(),
        pending_handoff: Some(json!(ticket)),
    };
    if !resume {
        tree.transfer(&state, &prepared)?;
        checkpoint(Step::Prepared)?;
    }
    let saved = txn.commit().map_err(|e| {
        CliError::from(e).partial(
            "handoff_incomplete",
            json!({
                "ticket":if resume {"already_done"} else {"completed"},
                "successor":"failed", "activate":"not_started"
            }),
        )
    })?;
    checkpoint(Step::Recorded)?;
    tree.transfer(
        &prepared,
        &ActiveState {
            active: next.clone(),
            pending_handoff: None,
        },
    )
    .map_err(|err| {
        CliError::Runtime(err).partial(
            "handoff_incomplete",
            json!({
                "ticket":if resume {"already_done"} else {"completed"},
                "successor":"completed","activate":"failed"
            }),
        )
    })?;
    checkpoint(Step::Published)?;
    done(
        cli,
        &next.run_id,
        events.iter().find_map(registration::fact).unwrap(),
        saved.report().written,
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_after_each_durable_step_reuses_the_same_receipt() {
        for stop in [Step::Prepared, Step::Recorded, Step::Published] {
            let temp = env::temp_dir().join(generate_run_id().unwrap());
            let data = temp.join("data");
            let tree = temp.join("tree");
            fs::create_dir_all(&tree).unwrap();
            assert!(
                std::process::Command::new("git")
                    .current_dir(&tree)
                    .args(["init", "--template=", "-b", "main", "-q"])
                    .status()
                    .unwrap()
                    .success()
            );
            let declaration = data.join(agent_run_tracker::work_item::DATASETS_FILE);
            fs::create_dir_all(declaration.parent().unwrap()).unwrap();
            fs::write(
                declaration,
                r#"{"schema_version":1,"datasets":{"demo":{"work_items":"gh:example/demo"}}}"#,
            )
            .unwrap();
            let task = "gh:example/demo#187";
            let root = fs::canonicalize(&data).unwrap();
            let cli = GlobalOpts {
                lang: Lang::En,
                data_repo: Some(data),
                repo: Some("demo".into()),
                json: false,
                quiet: true,
            };
            let old = ActiveRun {
                run_id: generate_run_id().unwrap(),
                role: RunRole::Implementation,
                harness_id: "openai/codex/cli".into(),
                harness_version: "unknown".into(),
                declared_root_runtime: None,
                started_at_ms: 1,
                year_month: "2000-01".into(),
                repo: "demo".into(),
                data_repo: root.clone(),
            };
            let repo = DataRepo::new(&root);
            let mut txn = repo.begin(target(&old), RunOpen::Create).unwrap();
            txn.stage(&opening(&old, &[task.into()], None, None))
                .unwrap();
            let file = txn.commit().unwrap().into_report().path;
            agent_run_tracker::config::save_active_run(&tree, &old).unwrap();
            let before = fs::read_to_string(&file).unwrap();
            let path = temp.join("handoff.json");
            let proof = json!({"schema_version":1,"evidence_id":"a-b","dataset":"demo","task_id":task,
              "target":{"session_id":"b","harness_id":"openai/codex/cli","harness_version":"unknown","role":"review"},
              "source":{"session_id":"a","run_id":old.run_id,"year_month":old.year_month,"released":true}});
            fs::write(&path, proof.to_string()).unwrap();
            let req = Request::<Previous>::read(&tree, &cli, &path).unwrap();
            let key = selection(&(
                "handoff-v1",
                &req.proof,
                &old,
                utc_year_month(now_ms()),
                None::<String>,
                content_digest(&before),
            ));
            let err = transfer(&tree, &cli, &path, Some(&key), |step| {
                if step == stop {
                    Err(CliError::Runtime("cut".into()))
                } else {
                    Ok(())
                }
            })
            .unwrap_err();
            assert!(
                matches!(&err,CliError::Runtime(reason) if reason=="cut"),
                "{stop:?} {err:?}"
            );
            let state = active_state(&tree).unwrap().unwrap();
            let next = if stop == Step::Published {
                state.active
            } else {
                assert_eq!(state.active, old);
                assert!(load_active_run(&tree).is_err());
                assert!(agent_run_tracker::config::clear_active_run(&tree).is_err());
                assert!(valid_ticket(
                    state.pending_handoff.as_ref().unwrap(),
                    &old,
                    &before
                ));
                let ticket: Ticket =
                    serde_json::from_value(state.pending_handoff.unwrap()).unwrap();
                assert_eq!(ticket.selection, key);
                assert!(handoff(&tree, &cli, &path, Some("different")).is_err());
                ticket.next
            };
            let new_file =
                resolve_run_file(&root, &next.repo, &next.year_month, &next.run_id).unwrap();
            assert_eq!(new_file.exists(), stop != Step::Prepared);
            for _ in 0..2 {
                handoff(&tree, &cli, &path, Some(&key)).unwrap();
                assert_eq!(load_active_run(&tree).unwrap().unwrap(), next);
                assert_eq!(fs::read_to_string(&file).unwrap(), before);
                assert_eq!(fs::read_to_string(&new_file).unwrap().lines().count(), 3);
                assert_eq!(fs::read_dir(new_file.parent().unwrap()).unwrap().count(), 1);
            }
            fs::remove_dir_all(temp).unwrap();
        }
    }
}
