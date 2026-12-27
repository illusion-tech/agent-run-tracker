//! Read only a separately authorized, minimal export. A launch file or a
//! count made from native usage rows is not an independent inventory.
use super::{invalid, read, stale, usable};
use crate::{CliError, GlobalOpts, RunTarget, UserConfig, resolve_run_target};
use agent_run_tracker::{
    execution::{ANTIGRAVITY_RUNTIME, CODEX},
    identity::{ANTIGRAVITY, AntigravityPart, CODEX_DESKTOP, PublicAnchor, RecordKey, T3_DESKTOP},
    observations::{Inventory, Response, codex_response, instance, subject},
    rules::{RunChecker, record_violations},
    schema::{EventEnvelope, EventPayload, ExecutionFact},
    store::TelemetryDb,
};
use serde::Deserialize;
use serde_json::json;
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub(crate) struct Evidence {
    #[arg(long)]
    run: String,
    #[arg(long)]
    year_month: Option<String>,
    #[arg(long)]
    evidence_file: PathBuf,
    #[arg(long)]
    expect_selection: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    schema_version: u32,
    run_id: String,
    observation: Observation,
}

#[derive(Deserialize)]
#[serde(tag = "source", rename_all = "snake_case", deny_unknown_fields)]
enum Observation {
    OpenaiResponses {
        instance_id: String,
        session_id: String,
        thread_id: String,
        response: Receipt,
    },
    UpstreamRunInventory {
        inventory_id: String,
        root_host_thread_id: String,
        started_at_ms: i64,
        ended_at_ms: i64,
        scope: Scope,
        total_requests: usize,
        exhausted: bool,
        entries: Vec<Entry>,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Scope {
    AllAgentsAndCompactionsWithoutAuxiliary,
}

#[derive(Deserialize)]
#[serde(tag = "runtime_id", deny_unknown_fields)]
enum Entry {
    #[serde(rename = "openai/codex")]
    Codex {
        instance_id: String,
        session_id: String,
        thread_id: String,
        response_id: String,
    },
    #[serde(rename = "google/antigravity")]
    Antigravity {
        instance_id: String,
        session_id: String,
        step_index: u64,
    },
}

fn codex_subject(provider: &str, session: &str, thread: &str, id: &str) -> Option<PublicAnchor> {
    if ![provider, session, thread, id].into_iter().all(usable) {
        return None;
    }
    Some(subject(
        &instance(CODEX, provider),
        &PublicAnchor::derive(CODEX_DESKTOP, session),
        codex_response(thread, id).as_str(),
    ))
}

impl Entry {
    fn reference(self) -> Option<PublicAnchor> {
        match self {
            Self::Codex {
                instance_id,
                session_id,
                thread_id,
                response_id,
            } => codex_subject(&instance_id, &session_id, &thread_id, &response_id),
            Self::Antigravity {
                instance_id,
                session_id,
                step_index,
            } => {
                if !usable(&instance_id) || !usable(&session_id) {
                    return None;
                }
                let session = PublicAnchor::derive(ANTIGRAVITY, &session_id);
                let key = RecordKey::Antigravity {
                    anchor: session.clone(),
                    step: step_index,
                    part: AntigravityPart::Request,
                }
                .encode();
                Some(subject(
                    &instance(ANTIGRAVITY_RUNTIME, &instance_id),
                    &session,
                    &key,
                ))
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    object: String,
    id: String,
    model: Option<String>,
    usage: Option<Usage>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Usage {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    total_tokens: Option<u64>,
    input_tokens_details: Option<InputDetails>,
    output_tokens_details: Option<OutputDetails>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InputDetails {
    cached_tokens: Option<u64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputDetails {
    reasoning_tokens: Option<u64>,
}

impl Observation {
    fn fact(self) -> Option<ExecutionFact> {
        match self {
            Self::OpenaiResponses {
                instance_id,
                session_id,
                thread_id,
                response,
            } => {
                let target = codex_subject(&instance_id, &session_id, &thread_id, &response.id)?;
                let u = response.usage.unwrap_or_default();
                if response.object != "response"
                    || u.total_tokens.is_some_and(|total| {
                        u.input_tokens
                            .zip(u.output_tokens)
                            .and_then(|(i, o)| i.checked_add(o))
                            != Some(total)
                    })
                {
                    return None;
                }
                Some(ExecutionFact::OpenaiResponse(Response {
                    subject: target,
                    model: response.model,
                    input_tokens: u.input_tokens,
                    output_tokens: u.output_tokens,
                    cached_tokens: u.input_tokens_details.and_then(|d| d.cached_tokens),
                    reasoning_tokens: u.output_tokens_details.and_then(|d| d.reasoning_tokens),
                }))
            }
            Self::UpstreamRunInventory {
                inventory_id,
                root_host_thread_id,
                started_at_ms,
                ended_at_ms,
                scope: Scope::AllAgentsAndCompactionsWithoutAuxiliary,
                total_requests,
                exhausted,
                entries,
            } => {
                if !exhausted
                    || total_requests != entries.len()
                    || !usable(&inventory_id)
                    || !usable(&root_host_thread_id)
                {
                    return None;
                }
                let mut members = entries
                    .into_iter()
                    .map(Entry::reference)
                    .collect::<Option<Vec<_>>>()?;
                members.sort_unstable();
                Some(ExecutionFact::RunInventory(Box::new(Inventory {
                    inventory: PublicAnchor::derive("art-upstream-inventory-v1", &inventory_id),
                    root_thread: PublicAnchor::derive("art-t3-thread-v1", &root_host_thread_id),
                    started_at_ms,
                    ended_at_ms,
                    members,
                })))
            }
        }
    }
}

struct Checked {
    event: EventEnvelope,
    selection: String,
    summary: serde_json::Value,
    events: Vec<EventEnvelope>,
}

impl Checked {
    /// Use the report projection for this Run only. Never echo arbitrary
    /// model labels from a supplied file or touch a persistent cache.
    fn impact(&self) -> Option<serde_json::Value> {
        let mut db = TelemetryDb::open_in_memory().ok()?;
        db.ingest_events(&self.events).ok()?;
        let report = db.doctor_report().ok()?;
        let models = report.model_evidence;
        Some(json!({
            "request_coverage": report.request_coverage,
            "bound_requests": models.bound_requests,
            "routing_differences": models.routing_differences,
            "provider_conflicts": models.provider_reported.get("conflicting").map_or(0, |v| v.requests),
            "usage_conflicts": models.usage_conflicts,
        }))
    }
}

fn check(target: &RunTarget, held: &str, raw: &str) -> Option<Checked> {
    let input: Input = serde_json::from_str(raw).ok()?;
    if input.schema_version != 1 || input.run_id != target.id {
        return None;
    }
    let fact = input.observation.fact()?;
    let summary = match &fact {
        ExecutionFact::RunInventory(i) => {
            json!({"source":"upstream_run_inventory","expected_requests":i.members.len()})
        }
        ExecutionFact::OpenaiResponse(r) => {
            let model = super::preview_model(r.model.as_deref());
            json!({"source":"openai_responses", "provider_reported":model, "usage":r.usage()})
        }
        _ => return None,
    };
    let mut event = fact.event(&target.id, crate::now_ms());
    if !record_violations(&event).is_empty() {
        return None;
    }
    let mut checker = RunChecker::new(&target.id);
    let mut started = false;
    let mut replay = false;
    let mut state = Vec::new();
    let mut events = Vec::new();
    for (i, line) in held.lines().filter(|s| !s.trim().is_empty()).enumerate() {
        let old: EventEnvelope = serde_json::from_str(line).ok()?;
        if !record_violations(&old).is_empty() {
            return None;
        }
        checker.push(i + 1, &old);
        started |= matches!(&old.payload, EventPayload::RunStarted{harness_id,..} if harness_id == T3_DESKTOP);
        if old.ingest_event_id == event.ingest_event_id {
            event.recorded_at_ms = old.recorded_at_ms;
            if !event.same_record(&old) {
                return None;
            }
            replay = true;
        } else {
            state.push(line);
        }
        events.push(old);
    }
    if !replay {
        checker.push(0, &event);
        events.push(event.clone());
    }
    if !started || !checker.finish().is_empty() {
        return None;
    }
    let bound = serde_json::to_vec(&(
        "art-supplement-v1",
        &target.repo,
        &target.month,
        &target.id,
        crate::content_digest(raw),
        &event.payload,
        state,
    ))
    .ok()?;
    Some(Checked {
        event,
        events,
        selection: format!("sel_{}", crate::bytes_digest(&bound)),
        summary,
    })
}

impl Evidence {
    pub(crate) fn execute(
        self,
        cli: &GlobalOpts,
        cwd: &Path,
        cfg: &UserConfig,
    ) -> Result<(), CliError> {
        if cli.repo.is_none() || cli.data_repo.is_none() {
            return Err(invalid(cli));
        }
        let target = resolve_run_target(cwd, cfg, cli, Some(self.run), self.year_month)?;
        if !target.is_hosted()? {
            return Err(invalid(cli));
        }
        let raw = read(&self.evidence_file, cli)?;
        let checked = check(&target, &target.contents()?, &raw).ok_or_else(|| invalid(cli))?;
        let impact = checked.impact().ok_or_else(|| invalid(cli))?;
        let mut result = json!({"ok":true, "run_id":target.id, "selection":checked.selection,
            "observation":checked.summary, "projected_run":impact, "dry_run":self.expect_selection.is_none()});
        if let Some(expected) = self.expect_selection {
            if checked.selection != expected {
                return Err(stale(cli));
            }
            let stats = target.append_with(
                |txn| {
                    let current = read(&self.evidence_file, cli)?;
                    let locked =
                        check(&target, txn.contents(), &current).ok_or_else(|| invalid(cli))?;
                    if locked.selection != expected {
                        return Err(stale(cli));
                    }
                    Ok(Cow::Owned(vec![locked.event]))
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
            cli.lang.field("host-observation", 18, &checked.summary);
            cli.lang.field("host-impact", 18, &impact);
            cli.lang.field("selection", 18, &checked.selection);
            if let Some(count) = result["events_written"].as_u64() {
                cli.lang.field("host-written", 18, count);
            }
        }
        Ok(())
    }
}
