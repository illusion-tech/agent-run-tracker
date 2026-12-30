//! A target-bound preview and its confirmation use the same native projection.
//! No preview state is persisted. Cross-Run reconciliation and ownership stay
//! in the write transaction, even for a matching selection.
use agent_run_tracker::{
    adapters::preview::Session, execution::record_digest, schema::ExecutionFact,
};
use serde_json::json;

use crate::{
    CliAdapterKind, CliError, CodexUsage, CopilotScope, Datasets, EventEnvelope, EventPayload,
    GlobalOpts, Held, Known, RunTarget, SourceLog, SourceOutput, WriteError, bytes_digest,
    canonical_root, codex, read_source, run_registration::backfill,
};

pub(super) enum Input<'a> {
    /// Contents of the destination Run, locked on confirmation.
    Review(&'a str),
    /// Ordinary one-step import or a snapshot supplied by the watcher.
    Unbound(Option<&'a str>),
}

pub(super) struct Batch<'a> {
    pub checkpoint: Option<crate::checkpoint::Batch<'a>>,
    pub source: SourceOutput,
    pub bound: Option<backfill::Input>,
    pub selection: Option<String>,
}

pub(super) fn stale(cli: &GlobalOpts) -> CliError {
    CliError::Detailed(
        WriteError::Validation(cli.error_text("direct-stale-selection", "stale_selection")),
        json!({"code": "stale_selection"}),
    )
}

pub(super) fn read<'a>(
    target: &RunTarget,
    log: &SourceLog<'_>,
    producer: &str,
    copilot: CopilotScope<'_>,
    input: Input<'_>,
    cli: &'a GlobalOpts,
) -> Result<Batch<'a>, CliError> {
    let (review, snapshot) = match input {
        Input::Review(held) => (Some(held), None),
        Input::Unbound(snapshot) => (None, snapshot),
    };
    let bound = backfill::Input::read(target, log, copilot.session, snapshot, cli)?;
    let checkpoint_input = if let Some(bounds) = log.selection.checkpoint {
        let (Some(first), Some(last)) = (log.selection.from_ordinal, log.selection.to_ordinal)
        else {
            return Err(crate::checkpoint::unsupported(cli));
        };
        if bound.is_some() || review.is_none() {
            return Err(crate::checkpoint::unsupported(cli));
        }
        if !bounds.contains(crate::checkpoint::Bounds { first, last }) {
            return Err(crate::checkpoint::error(cli, "checkpoint_scope_changed"));
        }
        Some(crate::checkpoint::read(log.file, cli)?)
    } else {
        None
    };
    // Read before the file. A closed Claude range must reflect the state
    // that run finalize held when it fixed the cutoff.
    let known = match log.adapter {
        CliAdapterKind::ClaudeCode | CliAdapterKind::CopilotOtel => {
            let current;
            let contents = if let Some(held) = review {
                held
            } else {
                current = target.contents()?;
                &current
            };
            if matches!(log.adapter, CliAdapterKind::ClaudeCode) {
                Known {
                    coverage: Held::read(contents),
                    ..Known::default()
                }
            } else {
                Known {
                    copilot: RunTarget::copilot_records_in(contents),
                    ..Known::default()
                }
            }
        }
        _ => Known::default(),
    };
    let mut source = read_source(
        log,
        &target.id,
        producer,
        CodexUsage::Defer,
        bound
            .as_ref()
            .map(|b| b.text.as_str())
            .or(checkpoint_input.as_deref())
            .or(snapshot),
        Some(&known),
        copilot,
    )?;
    if let Some(input) = &bound {
        input.check_selection(&log.selection, &source, cli)?;
    }
    let mut checkpoint = None;
    let selection = if let Some(held) = review {
        if let Some(diag) = &mut source.codex
            && diag.source == Some(codex::DESKTOP_SOURCE)
        {
            project_desktop(diag, log, &target.id, held, &mut source.events)?;
        }
        let mut selected = selection(target, held, log, copilot.session, &source)?;
        if let Some(raw) = checkpoint_input {
            checkpoint = Some(crate::checkpoint::direct(
                cli,
                target,
                held,
                log,
                &source,
                &raw,
                &mut selected,
            )?);
        }
        Some(selected)
    } else {
        None
    };
    Ok(Batch {
        checkpoint,
        source,
        bound,
        selection,
    })
}

pub(super) fn project_desktop(
    diagnostics: &mut codex::Diagnostics,
    log: &SourceLog<'_>,
    run: &str,
    held: &str,
    events: &mut Vec<EventEnvelope>,
) -> Result<(), CliError> {
    if let Some(usage) = diagnostics
        .prepare_desktop_usage(&log.selection.desktop(), run, held, events)
        .map_err(CliError::Validation)?
    {
        events.push(usage);
    }
    Ok(())
}

fn selection(
    target: &RunTarget,
    held: &str,
    log: &SourceLog<'_>,
    session: Option<&str>,
    source: &SourceOutput,
) -> Result<String, CliError> {
    let root = canonical_root(&target.root)?;
    let file = std::fs::canonicalize(log.file).map_err(|e| CliError::Runtime(e.to_string()))?;
    let datasets = Datasets::load(&root).map_err(CliError::Validation)?;
    let work_items = datasets.as_ref().and_then(|d| d.work_items(&target.repo));
    // A replay adds measurements, never a new destination or task declaration.
    let mut lifecycle = Vec::new();
    for line in held.lines().filter(|line| !line.trim().is_empty()) {
        let event: EventEnvelope = serde_json::from_str(line)
            .map_err(|_| CliError::Validation("invalid_run_record".into()))?;
        if matches!(
            event.payload,
            EventPayload::RunStarted { .. }
                | EventPayload::TaskLinked { .. }
                | EventPayload::RunEnded { .. }
                | EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::RunRegistration(_) | ExecutionFact::RootRuntimeDeclared(_)
                }
        ) {
            lifecycle.push(record_digest(&event));
        }
    }
    let evidence = &source.preview;
    let native = match &evidence.session {
        Session::Missing => None,
        Session::One(id) => Some(id.as_str()),
        Session::Multiple => Some("multiple"),
    };
    // Stable under duplicate filtering, producer changes and reader ordering.
    // Include coverage proofs, tool outcomes and usage revisions, even those
    // inferred from records outside the requested bounds.
    let mut records: Vec<_> = source.events.iter().map(|event| {
        // Desktop records the end of the *whole* log as an anti-truncation
        // watermark. In checkpoint mode the journal also verifies the entire
        // previous prefix. Bind the watermark up to the reviewed range only,
        // retaining all actual ranges, credits, gaps and revisions (including
        // cross-boundary evidence). Never modify the record being written.
        if log.selection.checkpoint.is_some()
            && let Some(to) = log.selection.to_ordinal
            && matches!(event.payload, EventPayload::DesktopUsage {source_last_ordinal, ..} if source_last_ordinal > to)
        {
            let mut selected = event.clone();
            if let EventPayload::DesktopUsage { source_last_ordinal, .. } = &mut selected.payload {
                *source_last_ordinal = to;
            }
            return record_digest(&selected);
        }
        record_digest(event)
    }).collect();
    records.sort_unstable();
    let pending = source.pending.map(|p| (p, p.forced, p.forced_tools));
    let copilot_pending = source
        .copilot_otel
        .as_ref()
        .map(|d| (d.pending_calls, d.pending_tools));
    let codex = source.codex.as_ref().map(|d| {
        (
            d.source,
            &d.source_anchor,
            &d.cli_thread,
            d.pending_tools,
            &d.native_tools,
            d.incomplete_tail,
            d.usage_summaries,
            &d.gap_reasons,
            d.counter_evidence(&log.selection.desktop()),
        )
    });
    let scope = serde_json::to_vec(&(
        "art-direct-selection-v1",
        (
            bytes_digest(root.as_os_str().as_encoded_bytes()),
            &target.repo,
            work_items,
            &target.month,
            &target.id,
            lifecycle,
        ),
        (
            bytes_digest(file.as_os_str().as_encoded_bytes()),
            log.adapter.name(),
            log.execution_id,
            log.counter_start,
            log.source_anchor,
            session,
            native,
        ),
        (
            log.selection,
            evidence.positions,
            evidence.times,
            evidence.missing_times,
            evidence.version(),
            &evidence.counter_evidence,
        ),
        (
            pending,
            copilot_pending,
            codex,
            &source.claude_events,
            &source.mcode,
            &source.zcode,
            &source.opencode,
        ),
        records,
    ))
    .expect("direct import selection");
    Ok(format!("sel_{}", bytes_digest(&scope)))
}
