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

/// Read only the selected physical lines. No adapter gets the surrounding
/// file, including a tail that arrived after the preview.
fn visit_lines(
    file: &Path,
    first: u64,
    last: u64,
    cli: &GlobalOpts,
    mut line: impl FnMut(&[u8]) -> Result<(), CliError>,
) -> Result<(), CliError> {
    let invalid = || error(cli, "invalid_backfill_interval");
    let input = fs::File::open(file).map_err(|_| error(cli, "unreadable_backfill_source"))?;
    if first == 0 || first > last || !input.metadata().is_ok_and(|m| m.is_file()) {
        return Err(invalid());
    }
    let mut reader = std::io::BufReader::new(input);
    for _ in 1..first {
        if reader.skip_until(b'\n').map_err(|_| invalid())? == 0 {
            return Err(invalid());
        }
    }
    let mut buf = Vec::new();
    for _ in first..=last {
        buf.clear();
        if reader.read_until(b'\n', &mut buf).map_err(|_| invalid())? == 0 {
            return Err(invalid());
        }
        line(&buf)?;
    }
    Ok(())
}

pub(crate) struct Input {
    pub registration: Registration,
    pub text: String,
}

impl Input {
    /// Registration checks the task and session on these exact bytes.
    /// A filename, the adapter's ordinal or an external anchor cannot
    /// substitute for their digest. Compare the receipt again under lock.
    pub fn read(
        target: &RunTarget,
        log: &SourceLog<'_>,
        session_selector: Option<&str>,
        snapshot: Option<&str>,
        cli: &GlobalOpts,
    ) -> Result<Option<Self>, CliError> {
        // Backfill never installs an active pointer.
        if target.active.is_some() {
            return Ok(None);
        }
        let Some(registration) = target.contents()?.lines().find_map(|line| {
            if !line.contains("run_registration") {
                return None;
            }
            let e: EventEnvelope = serde_json::from_str(line).ok()?;
            registration::fact(&e)
                .filter(|r| matches!(r.origin, Origin::Backfill { .. }))
                .cloned()
        }) else {
            return Ok(None);
        };
        if snapshot.is_some()
            || matches!(
                log.adapter,
                CliAdapterKind::Zcode | CliAdapterKind::Opencode
            )
        {
            return Err(error(cli, "backfill_requires_jsonl"));
        }
        // Selectors can narrow a registered log, never change its session.
        if log
            .source_anchor
            .into_iter()
            .chain(session_selector)
            .any(|s| session_anchor(s) != registration.session)
        {
            return Err(error(cli, "backfill_session_mismatch"));
        }
        let text = read_interval(&registration, log.file, cli)?;
        // A numbered slice retains its original positions. An unnumbered
        // suffix would cause the Desktop reader to start numbering at zero.
        if matches!(log.adapter, CliAdapterKind::Codex)
            && matches!(&registration.origin, Origin::Backfill { interval, .. } if interval.first > 1)
            && !text
                .lines()
                .next()
                .and_then(|l| serde_json::from_str::<Value>(l).ok())
                .is_some_and(|row| row["ordinal"].is_u64())
        {
            return Err(error(cli, "unverified_backfill_positions"));
        }
        Ok(Some(Self { registration, text }))
    }

    pub fn check_selection(
        &self,
        sel: &Selection,
        source: &SourceOutput,
        cli: &GlobalOpts,
    ) -> Result<(), CliError> {
        use agent_run_tracker::adapters::preview::Session;
        // Only the adapter knows which native session its records belong to.
        // Neither a matching digest nor a supplied selector proves that fact.
        match &source.preview.session {
            Session::One(id) if id == &self.registration.session => {}
            Session::One(_) => return Err(error(cli, "backfill_session_mismatch")),
            Session::Missing | Session::Multiple => {
                return Err(error(cli, "unverified_backfill_session"));
            }
        }
        let Some(diag) = &source.codex else {
            return Ok(());
        };
        if sel.from_ordinal.into_iter().chain(sel.to_ordinal).any(|n| {
            !diag
                .first_ordinal
                .zip(diag.last_ordinal)
                .is_some_and(|(lo, hi)| (lo..=hi).contains(&n))
        }) {
            return Err(error(cli, "backfill_selection_outside_interval"));
        }
        Ok(())
    }
}

pub(crate) fn read_interval(
    registration: &Registration,
    file: &Path,
    cli: &GlobalOpts,
) -> Result<String, CliError> {
    let Origin::Backfill {
        interval,
        source_digest,
        ..
    } = &registration.origin
    else {
        return Err(error(cli, "invalid_backfill_interval"));
    };
    let mut bytes = Vec::new();
    visit_lines(file, interval.first, interval.last, cli, |line| {
        bytes.extend_from_slice(line);
        Ok(())
    })?;
    if &PublicAnchor::derive("art-backfill-content-v1", &bytes_digest(&bytes)) != source_digest {
        return Err(error(cli, "unverified_backfill_source"));
    }
    String::from_utf8(bytes).map_err(|_| error(cli, "invalid_backfill_interval"))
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
        let mut hash = Sha256::new();
        let mut identified = false;
        let mut produced = false;
        let target = self.input.target.session_id.as_str();
        visit_lines(file, h.first, h.last, cli, |line| {
            hash.update(line);
            let row: Value = serde_json::from_slice(line).map_err(|_| invalid())?;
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
            Ok(())
        })?;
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
