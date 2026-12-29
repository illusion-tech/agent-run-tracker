//! Retrospective registration reads one explicit closed interval. The
//! caller attests work boundaries independently of the observed requests.
use super::*;
use agent_run_tracker::commit_oid::normalize_full_oid;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    first: u64,
    last: u64,
    sha256: String,
    work_started_at_ms: Option<i64>,
    work_ended_at_ms: Option<i64>,
    base_oid: Option<String>,
    output_oid: Option<String>,
}

fn verify_commit(cli: &GlobalOpts, cwd: &Path, oid: &str) -> Result<(), CliError> {
    // A full OID is necessary even if Git could expand it in this checkout.
    // Permit neither an annotated tag nor a replacement object.
    let invalid = || error(cli, "unverified_backfill_commit");
    if object_store_redirected() || normalize_full_oid(oid).as_deref() != Some(oid) {
        return Err(invalid());
    }
    let out = std::process::Command::new("git")
        .current_dir(cwd)
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .args(["rev-parse", "--verify", &format!("{oid}^{{commit}}")])
        .output()
        .map_err(|_| invalid())?;
    if !out.status.success() || String::from_utf8_lossy(&out.stdout).trim() != oid {
        return Err(invalid());
    }
    Ok(())
}

impl Request<History> {
    fn verify(&self, cwd: &Path, cli: &GlobalOpts, file: &Path) -> Result<Origin, CliError> {
        use sha2::{Digest, Sha256};
        let h = &self.input.source;
        let invalid = || error(cli, "invalid_backfill_interval");
        if h.first == 0 || h.first > h.last {
            return Err(invalid());
        }
        for oid in h.base_oid.iter().chain(&h.output_oid) {
            verify_commit(cli, cwd, oid)?
        }
        let input = fs::File::open(file).map_err(|_| error(cli, "unreadable_backfill_source"))?;
        if !input.metadata().is_ok_and(|m| m.is_file()) {
            return Err(invalid());
        }
        let mut reader = std::io::BufReader::new(input);
        let mut hash = Sha256::new();
        let mut line = Vec::new();
        let mut identified = false;
        let mut produced = false;
        let target = self.input.target.session_id.as_str();
        for index in 1..=h.last {
            if index < h.first {
                if reader.skip_until(b'\n').map_err(|_| invalid())? == 0 {
                    return Err(invalid());
                }
                continue;
            }
            line.clear();
            if reader.read_until(b'\n', &mut line).map_err(|_| invalid())? == 0 {
                return Err(invalid());
            }
            hash.update(&line);
            let row: Value = serde_json::from_slice(&line).map_err(|_| invalid())?;
            if !row.is_object() {
                return Err(invalid());
            }
            for id in [
                row.get("session_id"),
                row.get("sessionId"),
                row.pointer("/payload/session_id"),
                if row["type"] == "session_meta" {
                    row.pointer("/payload/id")
                } else {
                    None
                },
            ]
            .into_iter()
            .flatten()
            {
                if id.as_str() != Some(target) {
                    return Err(error(cli, "backfill_session_mismatch"));
                }
                identified = true;
            }
            if let Some(task) = row.get("task_id")
                && task != &self.input.task_id
            {
                return Err(error(cli, "backfill_task_mismatch"));
            }
            if let Some(oid) = &h.output_oid
                && row["type"] == "commit_created"
                && row["oid"] == *oid
                && row["session_id"] == target
                && row["task_id"] == self.input.task_id
            {
                produced = true;
            }
        }
        if !identified || format!("{:x}", hash.finalize()) != h.sha256 {
            return Err(error(cli, "unverified_backfill_source"));
        }
        if h.output_oid.is_some() && !produced {
            return Err(error(cli, "missing_commit_receipt"));
        }
        Ok(Origin::Backfill {
            interval: Interval {
                source: self.session.clone(),
                first: h.first,
                last: h.last,
            },
            source_digest: PublicAnchor::derive("art-backfill-content-v1", &h.sha256),
            work_started_at_ms: h.work_started_at_ms,
            work_ended_at_ms: h.work_ended_at_ms,
            output_oid: h.output_oid.clone(),
        })
    }

    fn events(&self, active: &ActiveRun, origin: Origin) -> Vec<EventEnvelope> {
        let h = &self.input.source;
        let mut events = self.records(active, h.base_oid.clone(), origin);
        if let Some(oid) = &h.output_oid {
            events.push(EventEnvelope {
                schema_version: EVENT_SCHEMA_VERSION,
                ingest_event_id: RecordKey::ArtCli {
                    run: active.run_id.clone(),
                    event: ArtCliEvent::CommitLinked {
                        original_oid: oid.clone(),
                    },
                }
                .encode(),
                native_event_id: None,
                run_id: active.run_id.clone(),
                recorded_at_ms: Some(active.started_at_ms),
                payload: EventPayload::CommitLinked {
                    original_oid: oid.clone(),
                    main_oid: None,
                    pr_number: None,
                    link_role: agent_run_tracker::schema::CommitLinkRole::Contributing,
                    unresolved_reason: None,
                },
            });
        }
        events
    }
}

pub(crate) fn register(
    cwd: &Path,
    cli: &GlobalOpts,
    path: &Path,
    file: &Path,
    expect: Option<&str>,
) -> Result<(), CliError> {
    let req = Request::<History>::read(cwd, cli, path)?;
    let origin = req.verify(cwd, cli, file)?;
    let repo = DataRepo::new(&req.root);
    let new = req.active(generate_run_id()?, now_ms());
    // Recheck duplicates after acquiring the data-repository writer lock.
    // The candidate ID is never published on an idempotent retry.
    let txn = expect
        .map(|_| repo.begin(target(&new), RunOpen::Create))
        .transpose()?;
    let prior =
        registration::lookup(&req.root, &new.repo, &req.evidence).map_err(|e| error(cli, e))?;
    let active = match &prior {
        Some((id, r))
            if r.proof == req.proof
                && r.origin == origin
                && r.task_id == req.input.task_id
                && r.session == req.session =>
        {
            req.active(id.clone(), r.registered_at_ms)
        }
        Some(_) => return Err(error(cli, "registration_evidence_conflict")),
        None => new,
    };
    let key = selection(&(
        "backfill-v1",
        &req.root,
        &req.proof,
        &active.year_month,
        &origin,
    ));
    let events = req.events(&active, origin.clone());
    let Some(mut txn) = txn else {
        return req.preview(cli, &events, &key);
    };
    if expect != Some(&key)
        || Request::<History>::read(cwd, cli, path)?.proof != req.proof
        || req.verify(cwd, cli, file)? != origin
    {
        return Err(error(cli, "registration_selection_changed"));
    }
    if let Some((id, r)) = prior {
        done(cli, &id, &r, 0);
        return Ok(());
    }
    txn.stage(&events)?;
    let saved = txn.commit()?;
    done(
        cli,
        &active.run_id,
        events.iter().find_map(registration::fact).unwrap(),
        saved.report().written,
    );
    Ok(())
}
