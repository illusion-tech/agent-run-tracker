//! Private same-launch witness for a direct Codex exec and its rollout.
//! All measured fields come from the normal native readers, never the witness.
use super::{Guard, Reason, check_record, check_run, read, stale, usable};
use crate::{CliAdapterKind, CliError, CodexUsage, CopilotScope, GlobalOpts, RunTarget, SourceLog};
use agent_run_tracker::{
    codex_meter::{self as meter, Fact, Ledger, Primary, Reading, Request, Scope, Turn},
    execution,
    identity::{CODEX_CLI, CODEX_DESKTOP, DesktopRecord, ExecutionDigest, RecordKey},
    observations::codex_response,
    rules::RunChecker,
    schema::{EventEnvelope, EventPayload, ExecutionFact},
    usage,
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashSet},
    path::Path,
};

pub(crate) const SCHEMA_VERSION: u32 = 1;

pub(crate) fn invalid(cli: &GlobalOpts) -> CliError {
    Reason::Meter.error(cli)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Witness {
    schema_version: u32,
    run_id: String,
    runtime_version: String,
    instance_id: String,
    session_id: String,
    thread_id: String,
    launch_id: String,
    evidence: Evidence,
}

#[derive(Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
enum Evidence {
    Exec {
        execution_id: String,
        complete: bool,
        start: Start,
    },
    Rollout {
        from: u64,
        to: u64,
        exhausted: bool,
        requests: Vec<Member>,
        run_inventory: Option<Inventory>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Inventory {
    started_at_ms: i64,
    ended_at_ms: i64,
    exhausted: bool,
    response_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Start {
    Unknown {},
    Fresh {},
    Resume {
        predecessor_launch_id: String,
        continuous: bool,
        prefix_included: bool,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    position: u64,
    response_id: String,
    coverage: Coverage,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Coverage {
    Included,
    RemoteCompaction,
}

struct Batch {
    events: Vec<EventEnvelope>,
    selection: String,
    summary: Value,
}

fn check_context(
    root: &Path,
    run: &str,
    events: &[EventEnvelope],
    load_context: impl FnOnce() -> Result<(), String>,
) -> Result<(), Reason> {
    // Another Run can commit between the two reads. Check ownership last so
    // a claim already visible in the context gets its specific diagnostic.
    let context = load_context();
    execution::check_other_claims(root, run, events.iter()).map_err(Reason::claim)?;
    context.map_err(|_| Reason::Held)
}

pub(crate) struct Input<'a> {
    pub log: &'a SourceLog<'a>,
    pub proof: &'a Path,
    pub primary: Primary,
    pub target: &'a RunTarget,
}

impl Input<'_> {
    fn readings(&self, w: &Witness, scope: &Scope, raw: &str) -> Result<Vec<Reading>, Reason> {
        let log = self.log;
        let parsed = crate::read_source(
            log,
            &self.target.id,
            crate::INSPECT_PRODUCER,
            CodexUsage::Project,
            Some(raw),
            None,
            CopilotScope::default(),
        )
        .map_err(|_| Reason::Native)?;
        let diag = parsed.codex.as_ref().ok_or(Reason::Native)?;
        if diag.incomplete_tail
            || diag.usage_summaries != 0
            || diag.gap_reasons.contains("missing_compaction_response")
        {
            return Err(Reason::Native);
        }
        let mut records = vec![];
        for event in parsed.events {
            if let EventPayload::RequestCompleted { usage, .. } = &event.payload {
                records.push((
                    RecordKey::decode(&event.ingest_event_id).map_err(|_| Reason::Native)?,
                    usage::fields(usage),
                ));
            }
        }
        let mut out = vec![];
        match &w.evidence {
            Evidence::Exec {
                execution_id,
                complete,
                start,
            } => {
                if diag.source != Some(CODEX_CLI)
                    || !complete
                    || !usable(execution_id)
                    || log.execution_id != Some(execution_id.as_str())
                    || log.selection.from_ordinal.is_some()
                    || log.selection.to_ordinal.is_some()
                {
                    return Err(Reason::MeterExec);
                }
                let execution = ExecutionDigest::derive(CODEX_CLI, execution_id);
                let mut positions = vec![];
                let mut open = false;
                for (n, line) in raw.lines().filter(|s| !s.trim().is_empty()).enumerate() {
                    let obj: Value = serde_json::from_str(line).map_err(|_| Reason::Native)?;
                    if obj
                        .get("missing_initial_baseline")
                        .is_some_and(|v| v != false)
                        || obj.get("thread_id").is_some_and(|id| id != &w.thread_id)
                    {
                        return Err(Reason::MeterExec);
                    }
                    match (
                        n,
                        obj.get("type")
                            .and_then(Value::as_str)
                            .ok_or(Reason::MeterExec)?,
                    ) {
                        (0, "thread.started")
                            if obj.get("thread_id").and_then(Value::as_str)
                                == Some(w.thread_id.as_str()) => {}
                        (0, _) => return Err(Reason::Thread),
                        (_, "turn.started") if !open => open = true,
                        (_, "turn.completed") => {
                            positions.push(u64::try_from(n).map_err(|_| Reason::Position)?);
                            open = false;
                        }
                        (_, "item.started" | "item.updated" | "item.completed") => (),
                        _ => return Err(Reason::MeterExec),
                    }
                }
                if open || records.len() != positions.len() {
                    return Err(Reason::MeterExec);
                }
                let mut turns = vec![];
                for ((key, fields), pos) in records.into_iter().zip(positions) {
                    let RecordKey::CodexCli {
                        anchor,
                        execution: ex,
                        ordinal,
                    } = key
                    else {
                        return Err(Reason::MeterExec);
                    };
                    if anchor != scope.cli_thread || ex != execution || pos != ordinal {
                        return Err(Reason::MeterExec);
                    }
                    turns.push(Turn { ordinal, fields });
                }
                out.push(Reading::Exec {
                    execution: execution.as_str().to_owned(),
                    turns,
                });
                match start {
                    Start::Unknown {} => (),
                    Start::Fresh {} => out.push(Reading::Fresh {}),
                    Start::Resume {
                        predecessor_launch_id,
                        continuous: true,
                        prefix_included,
                    } if usable(predecessor_launch_id) => out.push(Reading::Resume {
                        predecessor: scope.launch(predecessor_launch_id),
                        prefix_included: *prefix_included,
                    }),
                    _ => return Err(Reason::MeterBaseline),
                }
            }
            Evidence::Rollout {
                from,
                to,
                exhausted,
                requests,
                run_inventory,
            } => {
                if diag.source != Some(CODEX_DESKTOP)
                    || !exhausted
                    || log.execution_id.is_some()
                    || log.selection.from_ordinal != Some(*from)
                    || log.selection.to_ordinal != Some(*to)
                    || records.len() != requests.len()
                {
                    return Err(Reason::MeterRollout);
                }
                let native = Guard::window(
                    raw,
                    &w.session_id,
                    Some(&w.thread_id),
                    None,
                    (*from, *to),
                    requests.len(),
                    None,
                )?;
                if native.version.as_deref() != Some(meter::VERSION) {
                    return Err(Reason::MeterVersion);
                }
                let mut details = vec![];
                for ((key, fields), m) in records.into_iter().zip(requests) {
                    let RecordKey::CodexDesktop {
                        anchor,
                        record:
                            DesktopRecord::Position(ordinal) | DesktopRecord::Revision { ordinal, .. },
                    } = key
                    else {
                        return Err(Reason::MeterRollout);
                    };
                    if anchor != scope.native_thread {
                        return Err(Reason::Thread);
                    }
                    if ordinal != m.position {
                        return Err(Reason::Position);
                    }
                    if native.responses.get(&ordinal) != Some(&m.response_id) {
                        return Err(Reason::Response);
                    }
                    details.push(Request {
                        ordinal,
                        fields,
                        response: codex_response(&w.thread_id, &m.response_id),
                        remote_compaction: matches!(m.coverage, Coverage::RemoteCompaction),
                    });
                }
                out.push(Reading::Rollout { requests: details });
                if let Some(list) = run_inventory {
                    // The Run checker binds both times to the immutable lifecycle.
                    if !list.exhausted || !list.response_ids.iter().all(|id| usable(id)) {
                        return Err(Reason::Inventory);
                    }
                    let mut ids: Vec<_> = list
                        .response_ids
                        .iter()
                        .map(|id| codex_response(&w.thread_id, id))
                        .collect();
                    ids.sort();
                    out.push(Reading::Inventory {
                        started_at_ms: list.started_at_ms,
                        ended_at_ms: list.ended_at_ms,
                        members: ids,
                    });
                }
            }
        }
        Ok(out)
    }

    fn check(&self, contents: &str, proof: &str, raw: &str) -> Result<Batch, Reason> {
        let w: Witness = serde_json::from_str(proof).map_err(|_| Reason::Format)?;
        if w.schema_version != SCHEMA_VERSION {
            return Err(Reason::Version);
        }
        if w.run_id != self.target.id {
            return Err(Reason::Run);
        }
        if w.runtime_version != meter::VERSION {
            return Err(Reason::MeterVersion);
        }
        if w.session_id != w.thread_id {
            return Err(Reason::Session);
        }
        if !usable(&w.instance_id) {
            return Err(Reason::Instance);
        }
        if ![&w.thread_id, &w.launch_id].into_iter().all(|s| usable(s)) {
            return Err(Reason::Identity);
        }
        let scope = Scope::root(&w.instance_id, &w.thread_id, self.primary);
        let launch = scope.launch(&w.launch_id);
        let held = contents
            .lines()
            .filter(|s| !s.trim().is_empty())
            .map(serde_json::from_str::<EventEnvelope>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Reason::Held)?;
        let mut checker = RunChecker::new(&self.target.id);
        let mut ledger = Ledger::default();
        let mut known = BTreeMap::new();
        let mut lifecycle = vec![];
        for (i, e) in held.iter().enumerate() {
            checker.push(i + 1, e);
            if let Some(f) = meter::fact(e) {
                ledger.insert(&e.run_id, f).map_err(Reason::Rule)?;
            }
            if matches!(
                &e.payload,
                EventPayload::RunStarted { .. } | EventPayload::RunEnded { .. }
            ) {
                lifecycle.push(&e.payload);
            }
            known.insert(&e.ingest_event_id, e);
        }
        let mut events = vec![];
        for reading in self.readings(&w, &scope, raw)? {
            let f = Fact {
                scope: scope.clone(),
                launch: launch.clone(),
                reading,
            };
            let mut event =
                ExecutionFact::CodexMeter(Box::new(f)).event(&w.run_id, crate::now_ms());
            check_record(&event)?;
            if let Some(old) = known.get(&event.ingest_event_id) {
                event.recorded_at_ms = old.recorded_at_ms;
                if !old.same_record(&event) {
                    return Err(Reason::Changed);
                }
            } else {
                ledger
                    .insert(&w.run_id, meter::fact(&event).ok_or(Reason::Meter)?)
                    .map_err(Reason::Rule)?;
                checker.push(0, &event);
            }
            events.push(event);
        }
        check_run(checker)?;
        let root = &self.target.root;
        check_context(root, &w.run_id, &events, || {
            meter::add_context(
                &mut ledger,
                &agent_run_tracker::layout::repos_dir(root),
                &HashSet::from([w.run_id.clone()]),
            )
        })?;
        let projections = ledger.project().map_err(Reason::Rule)?;
        let row = projections.get(&launch).ok_or(Reason::Meter)?;
        let summary = json!({
            "run_request_coverage": ledger.coverage(&w.run_id),
            "meter":scope.meter, "primary_source":scope.primary, "runtime_version":meter::VERSION,
            "launch":launch, "key_rule":"codex_root_process_v1", "gaps":row.gaps,
            "observed_usage":row.workload.lower_usage(), "endpoint":usage::usage_of(row.endpoint),
            "observed_request_count": row.rows.iter().filter(|(id,_)| id.starts_with(CODEX_DESKTOP)).count(),
            "overlap":if row.rows.iter().any(|(id,_)| id.starts_with(CODEX_DESKTOP)) {"native_interval"} else {"unverified"}
        });
        let bytes = serde_json::to_vec(&(
            "art-codex-meter-v1",
            &self.target.repo,
            &self.target.month,
            &w.run_id,
            lifecycle,
            crate::content_digest(proof),
            crate::content_digest(raw),
            &summary,
            &row.rows,
        ))
        .map_err(|_| Reason::Projection)?;
        Ok(Batch {
            events,
            selection: format!("sel_{}", crate::bytes_digest(&bytes)),
            summary,
        })
    }

    pub(crate) fn execute(&self, expected: Option<&str>, cli: &GlobalOpts) -> Result<(), CliError> {
        let log = self.log;
        if cli.repo.is_none()
            || cli.data_repo.is_none()
            || !matches!(log.adapter, CliAdapterKind::Codex)
            || log.selection.finalize
            || log.source_anchor.is_some()
            || log.counter_start != "0"
            || log.selection.since_ms.is_some()
            || log.selection.until_ms.is_some()
            || log.selection.from_step.is_some()
            || log.selection.to_step.is_some()
            || log.selection.from_seq.is_some()
            || log.selection.to_seq.is_some()
        {
            return Err(invalid(cli));
        }
        let inspect = |contents: &str| {
            self.check(contents, &read(self.proof, cli)?, &read(log.file, cli)?)
                .map_err(|r| r.error(cli))
        };
        let batch = inspect(&self.target.contents()?)?;
        let mut result = json!({"ok":true,"adapter":"codex","run_id":self.target.id,"dry_run":expected.is_none(),
            "selection":batch.selection,"metering":batch.summary});
        if let Some(expected) = expected {
            if batch.selection != expected {
                return Err(stale(cli));
            }
            let stats = self.target.append_with(
                |txn| {
                    let locked = inspect(txn.contents())?;
                    if locked.selection != expected {
                        return Err(stale(cli));
                    }
                    Ok(Cow::Owned(locked.events))
                },
                || Ok(()),
                || {},
            )?;
            result["events_written"] = json!(stats.written);
            result["events_skipped_duplicate"] = json!(stats.skipped_duplicates);
        }
        if cli.json {
            println!("{result}");
        } else if !cli.quiet {
            cli.lang.field("selection", 18, &batch.selection);
            println!("{}", batch.summary);
        }
        Ok(())
    }
}

// Describe the two names without moving a private meter refusal into clap.
pub(crate) const PRIMARY_SOURCES: [(&str, Primary); 2] =
    [(CODEX_CLI, Primary::Cli), (CODEX_DESKTOP, Primary::Native)];

pub(crate) fn primary(source: &str, cli: &GlobalOpts) -> Result<Primary, CliError> {
    PRIMARY_SOURCES
        .into_iter()
        .find_map(|(name, primary)| (name == source).then_some(primary))
        .ok_or_else(|| invalid(cli))
}

#[cfg(test)]
mod tests;
