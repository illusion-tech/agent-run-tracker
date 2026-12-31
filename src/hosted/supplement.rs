//! Read only a separately authorized, minimal export. A launch file or a
//! count made from native usage rows is not an independent inventory.
mod work_result;
use super::{Reason, check_record, check_run, read, stale, usable};
use crate::{CliError, GlobalOpts, RunTarget, UserConfig, resolve_run_target};
use agent_run_tracker::{
    attribution,
    execution::{ANTIGRAVITY_RUNTIME, CODEX},
    identity::{ANTIGRAVITY, AntigravityPart, CODEX_DESKTOP, PublicAnchor, RecordKey, T3_DESKTOP},
    observations::{Inventory, Response, codex_response, instance, subject},
    outcomes::{self, Basis, Fact, Reason as RetryReason, State},
    rules::RunChecker,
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
    WorkResult(work_result::Evidence),
    GeminiGenerateContent {
        binding: StepJoin,
        response: Gemini,
    },
    MemberChange {
        dataset: String,
        reason: attribution::Reason,
        evidence_id: String,
        edits: Vec<attribution::Edit>,
        delegation: Option<Transfer>,
    },
    RequestRetry {
        previous: Entry,
        next: Entry,
        reason: RetryReason,
    },
    CodexTool {
        instance_id: String,
        session_id: String,
        thread_id: String,
        tool: NativeTool,
    },
    OpenaiResponses {
        instance_id: String,
        session_id: String,
        thread_id: String,
        response: Receipt,
    },
    UpstreamRunInventory {
        inventory_id: String,
        supersedes: Option<String>,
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
struct StepJoin {
    instance_id: String,
    session_id: String,
    step_index: u64,
    response_id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Gemini {
    response_id: String,
    model_version: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    object: String,
    id: String,
    status: Option<String>,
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeTool {
    call_id: String,
    attempt_id: String,
    // A locator can change on replay or be reused after a rollback.
    // Only the scoped call and attempt identify what happened.
    #[serde(rename = "ordinal")]
    _ordinal: Option<u64>,
    previous_attempt_id: Option<String>,
    retry_reason: Option<RetryReason>,
    response_id: Option<String>,
    result: Option<NativeResult>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeResult {
    status: Option<String>,
    exit_code: Option<i32>,
    started_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
}

fn outcome(f: Fact) -> ExecutionFact {
    ExecutionFact::Outcome(Box::new(f))
}

fn response_state(s: &str) -> State {
    match s {
        "completed" => State::Succeeded,
        "failed" => State::Failed,
        "incomplete" => State::Incomplete,
        "cancelled" | "canceled" => State::Cancelled,
        "queued" | "in_progress" => State::Pending,
        _ => State::Unknown,
    }
}

impl NativeTool {
    fn facts(self, provider: &str, session: &str, thread: &str) -> Option<Vec<ExecutionFact>> {
        if ![provider, session, thread, &self.call_id, &self.attempt_id]
            .into_iter()
            .all(usable)
            || self
                .previous_attempt_id
                .as_deref()
                .is_some_and(|id| !usable(id))
        {
            return None;
        }
        let scope = outcomes::scope(
            &instance(CODEX, provider),
            &PublicAnchor::derive(CODEX_DESKTOP, session),
            &PublicAnchor::derive(CODEX_DESKTOP, thread),
        );
        let call = outcomes::call(&scope, &self.call_id);
        let attempt = outcomes::attempt(&call, &self.attempt_id);
        let previous = self
            .previous_attempt_id
            .as_ref()
            .map(|id| outcomes::attempt(&call, id));
        let request = match self.response_id {
            Some(id) => Some(codex_subject(provider, session, thread, &id)?),
            None => None,
        };
        let mut facts = vec![outcome(Fact::ToolAttempt {
            scope,
            call,
            attempt: attempt.clone(),
            request,
        })];
        if let Some(previous) = previous {
            facts.push(outcome(Fact::ToolRetry {
                previous,
                next: attempt.clone(),
                reason: self.retry_reason.unwrap_or(RetryReason::ExplicitRetry),
            }));
        } else if self.retry_reason.is_some() {
            return None;
        }
        if let Some(r) = self.result {
            let explicit = match r.status.as_deref() {
                Some("succeeded" | "success" | "completed") => State::Succeeded,
                Some("failed" | "error") => State::Failed,
                Some("incomplete") => State::Incomplete,
                Some("timed_out" | "timeout") => State::TimedOut,
                Some("cancelled" | "canceled") => State::Cancelled,
                Some("pending" | "running" | "in_progress") => State::Pending,
                _ => State::Unknown,
            };
            facts.push(outcome(Fact::ToolResult {
                attempt,
                state: explicit,
                exit: r.exit_code.map(Into::into),
                started_at_ms: r.started_at_ms,
                ended_at_ms: r.ended_at_ms,
            }));
        }
        Some(facts)
    }
}

impl Observation {
    fn facts(self) -> Result<Vec<ExecutionFact>, Reason> {
        match self {
            Self::MemberChange { .. } | Self::WorkResult(_) => Err(Reason::Format),
            Self::GeminiGenerateContent { binding, response } => {
                let StepJoin {
                    instance_id,
                    session_id,
                    step_index,
                    response_id,
                } = binding;
                if !usable(&response_id) || response_id != response.response_id {
                    return Err(Reason::Response);
                }
                let key =
                    agent_run_tracker::observations::planner::response(&instance_id, &response_id);
                let subject = Entry::Antigravity {
                    instance_id,
                    session_id,
                    step_index,
                }
                .reference()
                .ok_or(Reason::Receipt)?;
                Ok(vec![ExecutionFact::GeminiResponse(Box::new(
                    agent_run_tracker::observations::GeminiResponse {
                        subject,
                        response: key,
                        model: response.model_version,
                    },
                ))])
            }
            Self::RequestRetry {
                previous,
                next,
                reason,
            } => Ok(vec![outcome(Fact::RequestRetry {
                previous: previous.reference().ok_or(Reason::Retry)?,
                next: next.reference().ok_or(Reason::Retry)?,
                reason,
            })]),
            Self::CodexTool {
                instance_id,
                session_id,
                thread_id,
                tool,
            } => tool
                .facts(&instance_id, &session_id, &thread_id)
                .ok_or(Reason::Tool),
            Self::OpenaiResponses {
                instance_id,
                session_id,
                thread_id,
                response,
            } => {
                let target = codex_subject(&instance_id, &session_id, &thread_id, &response.id)
                    .ok_or(Reason::Receipt)?;
                let u = response.usage.unwrap_or_default();
                if response.object != "response"
                    || u.total_tokens.is_some_and(|total| {
                        u.input_tokens
                            .zip(u.output_tokens)
                            .and_then(|(i, o)| i.checked_add(o))
                            != Some(total)
                    })
                {
                    return Err(Reason::Receipt);
                }
                let mut facts = vec![];
                if let Some(status) = response.status {
                    facts.push(outcome(Fact::RequestResult {
                        subject: target.clone(),
                        basis: Basis::OpenaiResponse,
                        state: response_state(&status),
                    }));
                }
                if response.model.is_some()
                    || u.input_tokens.is_some()
                    || u.output_tokens.is_some()
                    || u.input_tokens_details.is_some()
                    || u.output_tokens_details.is_some()
                {
                    facts.push(ExecutionFact::OpenaiResponse(Response {
                        subject: target,
                        model: response.model,
                        input_tokens: u.input_tokens,
                        output_tokens: u.output_tokens,
                        cached_tokens: u.input_tokens_details.and_then(|d| d.cached_tokens),
                        reasoning_tokens: u.output_tokens_details.and_then(|d| d.reasoning_tokens),
                    }));
                }
                (!facts.is_empty()).then_some(facts).ok_or(Reason::Receipt)
            }
            Self::UpstreamRunInventory {
                inventory_id,
                supersedes,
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
                    || supersedes.as_ref().is_some_and(|s| !usable(s))
                    || !usable(&root_host_thread_id)
                {
                    return Err(Reason::Inventory);
                }
                let mut members = entries
                    .into_iter()
                    .map(Entry::reference)
                    .collect::<Option<Vec<_>>>()
                    .ok_or(Reason::Inventory)?;
                members.sort_unstable();
                Ok(vec![ExecutionFact::RunInventory(Box::new(Inventory {
                    inventory: PublicAnchor::derive("art-upstream-inventory-v1", &inventory_id),
                    supersedes: supersedes
                        .as_deref()
                        .map(|id| PublicAnchor::derive("art-upstream-inventory-v1", id)),
                    root_thread: PublicAnchor::derive("art-t3-thread-v1", &root_host_thread_id),
                    started_at_ms,
                    ended_at_ms,
                    members,
                }))])
            }
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Transfer {
    target_run: String,
    parent_thread_id: String,
    child_thread_id: String,
    delegation_id: String,
    first: u64,
    last: u64,
    #[serde(default)]
    native_codex: bool,
}

impl Transfer {
    fn verify(self, db: &TelemetryDb) -> Option<attribution::Delegation> {
        if !usable(&self.parent_thread_id)
            || !usable(&self.child_thread_id)
            || !usable(&self.delegation_id)
        {
            return None;
        }
        let (thread, proof) = if self.native_codex {
            (CODEX_DESKTOP, "art-codex-delegation-v1")
        } else {
            ("art-t3-thread-v1", "art-t3-delegation-v1")
        };
        Some(attribution::Delegation {
            target_start: db.member_endpoint(&self.target_run).ok()??,
            target_run: self.target_run,
            parent_thread: PublicAnchor::derive(thread, &self.parent_thread_id),
            child_thread: PublicAnchor::derive(thread, &self.child_thread_id),
            delegation: PublicAnchor::derive(proof, &self.delegation_id),
            first: self.first,
            last: self.last,
        })
    }
}

fn check_members(
    target: &RunTarget,
    held: &str,
    raw: &str,
    input: Observation,
) -> Result<Checked, Reason> {
    use agent_run_tracker::{
        layout::repos_dir,
        store::RunFilter,
        work_item::{Datasets, work_item_violation},
    };
    use std::collections::BTreeSet;
    let Observation::MemberChange {
        dataset,
        reason,
        evidence_id,
        edits,
        delegation,
    } = input
    else {
        return Err(Reason::Format);
    };
    if dataset != target.repo {
        return Err(Reason::Dataset);
    }
    if !usable(&evidence_id) {
        return Err(Reason::Identity);
    }
    let mut db = TelemetryDb::open_in_memory().map_err(|_| Reason::Projection)?;
    db.load_repo_dir(&repos_dir(&target.root).join(&dataset))
        .map_err(|_| Reason::Held)?;
    let datasets = Datasets::load(&target.root).map_err(|_| Reason::Held)?;
    let evidence = PublicAnchor::derive("art-member-proof-v1", &evidence_id);
    let mut tasks = BTreeSet::new();
    let mut prior = None;
    let mut events = vec![];
    for line in held.lines().filter(|s| !s.trim().is_empty()) {
        let e: EventEnvelope = serde_json::from_str(line).map_err(|_| Reason::Held)?;
        if e.run_id != target.id {
            return Err(Reason::Run);
        }
        if let EventPayload::TaskLinked { task_id } = &e.payload {
            tasks.insert(task_id.clone());
        }
        if let Some(c) = attribution::change(&e) {
            tasks.extend(c.tasks().cloned());
            if c.evidence == evidence {
                prior = Some((e.clone(), c.snapshot.clone()));
            }
        }
        events.push(e);
    }
    let transfer = match delegation {
        Some(d) => Some(d.verify(&db).ok_or(Reason::Delegation)?),
        None => None,
    };
    let mut change = attribution::Change {
        dataset,
        reason,
        evidence,
        edits,
        delegation: transfer,
        snapshot: PublicAnchor::derive("art-member-review-v1", held),
    };
    let original_links: BTreeSet<_> = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::TaskLinked { task_id } => Some(task_id.as_str()),
            _ => None,
        })
        .collect();
    tasks.extend(change.tasks().cloned());
    if tasks.is_empty()
        || tasks
            .iter()
            .any(|t| work_item_violation(datasets.as_ref(), &target.repo, t).is_some())
    {
        return Err(Reason::Task);
    }
    let filter = RunFilter {
        run_id: Some(&target.id),
        ..RunFilter::default()
    };
    let items: Vec<_> = tasks.into_iter().collect();
    let project = |db: &TelemetryDb| {
        let mut out = vec![];
        for t in &items {
            let row = db
                .member_work(std::slice::from_ref(t), false, filter)
                .map_err(|_| Reason::Projection)?;
            out.push(
                json!({"task":t,"assigned":row.assigned,"shared":row.shared,"pooled":row.pooled,
                "unassigned":row.unassigned,"by_agent":row.by_agent,"by_phase":row.by_phase}),
            );
        }
        Ok::<_, Reason>(out)
    };
    let mut bindings = vec![];
    for task in &original_links {
        let links = db
            .report_links(task, Some(&target.id), false)
            .map_err(|_| Reason::Projection)?;
        for link in links.links {
            bindings.push(
                json!({"task":task,"id":link.id,"binding":link.binding,"status":link.status}),
            );
        }
    }
    let before = project(&db)?;
    let replay = prior.is_some();
    let at = if let Some((old, snapshot)) = prior {
        change.snapshot = snapshot;
        if attribution::change(&old) != Some(&change) {
            return Err(Reason::Changed);
        }
        old.recorded_at_ms.ok_or(Reason::Held)?
    } else {
        let reviewed =
            serde_json::to_string(&(&change.snapshot, &before, &bindings, &change.delegation))
                .map_err(|_| Reason::Projection)?;
        change.snapshot = PublicAnchor::derive("art-member-review-v1", &reviewed);
        crate::now_ms()
    };
    let event = ExecutionFact::MemberChange(Box::new(change)).event(&target.id, at);
    check_record(&event)?;
    db.ingest_events(std::slice::from_ref(&event))
        .map_err(Reason::projection)?;
    let after = project(&db)?;
    let selection = serde_json::to_vec(&(
        "art-member-selection-v1",
        &target.month,
        &target.id,
        crate::content_digest(raw),
        &event.ingest_event_id,
    ))
    .map_err(|_| Reason::Projection)?;
    let impact = json!({
        "replayed":replay, "before":before, "after":after,
        "unchanged_run_links":original_links, "unchanged_link_bindings":bindings, "unchanged_measurements":true,
        "publication":{"whole_run":target.id,"year_month":target.month,"affected_tasks":items,
            "requires_run":attribution::change(&event).ok_or(Reason::Projection)?.delegation.as_ref().map(|d| &d.target_run)}
    });
    Ok(Checked {
        summary: json!(attribution::change(&event).ok_or(Reason::Projection)?),
        selection: format!("sel_{}", crate::bytes_digest(&selection)),
        batch: vec![event],
        events: vec![],
        member_impact: Some(impact),
    })
}

struct Checked {
    member_impact: Option<serde_json::Value>,
    batch: Vec<EventEnvelope>,
    selection: String,
    summary: serde_json::Value,
    events: Vec<EventEnvelope>,
}

impl Checked {
    /// Use the report projection for this Run only. Never echo arbitrary
    /// model labels from a supplied file or touch a persistent cache.
    fn impact(&self, target: &RunTarget) -> Option<serde_json::Value> {
        if let Some(projection) = &self.member_impact {
            return Some(projection.clone());
        }
        let repos = agent_run_tracker::layout::repos_dir(&target.root);
        let mut db = TelemetryDb::preview_in(&repos).ok()?;
        if self
            .events
            .iter()
            .any(|e| matches!(outcomes::fact(e), Some(Fact::T3Run(_))))
        {
            // Other files can add or settle an ordinal gap. Reuse the
            // repository projection but keep the receipt scoped to this Run.
            db.load_repo_dir(&repos.join(&target.repo)).ok()?;
            db.ingest_events(&self.batch).ok()?;
        } else {
            // The checked events all belong to the target Run. The meter
            // still gets its predecessor context from preview_in.
            db.ingest_events(&self.events).ok()?;
        }
        let (coverage, models) = db.run_evidence(&target.id).ok()?;
        Some(json!({
            "outcomes": db.run_outcomes(&target.id,coverage.request_count_known).ok()?,
            "request_coverage": coverage,
            "bound_requests": models.bound_requests,
            "routing_differences": models.routing_differences,
            "provider_conflicts": models.provider_reported.get("conflicting").map_or(0, |v| v.requests),
            "usage_conflicts": models.usage_conflicts,
        }))
    }
}

fn check(target: &RunTarget, held: &str, raw: &str) -> Result<Checked, Reason> {
    let input: Input = serde_json::from_str(raw).map_err(|_| Reason::Format)?;
    if input.schema_version != 1 {
        return Err(Reason::Version);
    }
    if input.run_id != target.id {
        return Err(Reason::Run);
    }
    if let Observation::WorkResult(proof) = input.observation {
        return work_result::check(target, held, raw, proof);
    }
    if matches!(input.observation, Observation::MemberChange { .. }) {
        return check_members(target, held, raw, input.observation);
    }
    let facts = input.observation.facts()?;
    let mut batch = vec![];
    let mut summaries = vec![];
    let now = crate::now_ms();
    for fact in facts {
        let summary = match &fact {
            ExecutionFact::RunInventory(i) => {
                json!({"source":"upstream_run_inventory","expected_requests":i.members.len(),"supersedes":i.supersedes})
            }
            ExecutionFact::OpenaiResponse(r) => {
                let model = super::preview_model(r.model.as_deref());
                json!({"source":"openai_responses","provider_reported":model,"usage":r.usage()})
            }
            ExecutionFact::GeminiResponse(r) => {
                json!({"source":"gemini_generate_content","provider_reported":super::preview_model(Some(&r.model))})
            }
            ExecutionFact::Outcome(f) => json!(f),
            _ => return Err(Reason::Format),
        };
        summaries.push(summary);
        let event = fact.event(&target.id, now);
        check_record(&event)?;
        batch.push(event);
    }
    let summary = if summaries.len() == 1 {
        summaries.pop().ok_or(Reason::Format)?
    } else {
        json!(summaries)
    };
    let mut checker = RunChecker::new(&target.id);
    let mut started = false;
    let mut state = Vec::new();
    let mut events = Vec::new();
    let mut replay = std::collections::HashSet::new();
    for (i, line) in held.lines().filter(|s| !s.trim().is_empty()).enumerate() {
        let old: EventEnvelope = serde_json::from_str(line).map_err(|_| Reason::Held)?;
        check_record(&old)?;
        checker.push(i + 1, &old);
        started |= matches!(&old.payload, EventPayload::RunStarted{harness_id,..} if matches!(harness_id.as_str(),T3_DESKTOP|agent_run_tracker::codex_meter::HARNESS));
        if let Some(event) = batch
            .iter_mut()
            .find(|e| e.ingest_event_id == old.ingest_event_id)
        {
            event.recorded_at_ms = old.recorded_at_ms;
            if !event.same_record(&old) {
                return Err(Reason::Changed);
            }
            replay.insert(event.ingest_event_id.clone());
        } else {
            state.push(line);
        }
        // Standalone previews need only the storing Run. Timelines reload
        // the dataset when computing coverage and the selection token.
        if attribution::change(&old).is_none() && agent_run_tracker::work::fact(&old).is_none() {
            events.push(old);
        }
    }
    for event in &batch {
        if !replay.contains(&event.ingest_event_id) {
            checker.push(0, event);
            events.push(event.clone());
        }
    }
    if !started {
        return Err(Reason::Harness);
    }
    check_run(checker)?;
    if batch
        .iter()
        .any(|e| matches!(outcomes::fact(e), Some(Fact::ToolAttempt { .. })))
    {
        agent_run_tracker::execution::check_other_claims(&target.root, &target.id, batch.iter())
            .map_err(Reason::claim)?;
    }
    if batch.iter().any(|e| {
        matches!(
            &e.payload,
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::GeminiResponse(_)
            }
        )
    }) {
        let mut db = TelemetryDb::open_in_memory().map_err(|_| Reason::Projection)?;
        db.load_repo_dir(&agent_run_tracker::layout::repos_dir(&target.root).join(&target.repo))
            .map_err(|_| Reason::Held)?;
        db.ingest_events(&batch).map_err(Reason::projection)?;
    }
    let payloads: Vec<_> = batch.iter().map(|e| &e.payload).collect();
    let bound = serde_json::to_vec(&(
        "art-supplement-v2",
        &target.repo,
        &target.month,
        &target.id,
        crate::content_digest(raw),
        payloads,
        state,
    ))
    .map_err(|_| Reason::Projection)?;
    let mut checked = Checked {
        member_impact: None,
        batch,
        events,
        selection: String::new(),
        summary,
    };
    let impact = checked.impact(target).ok_or(Reason::Projection)?;
    let keyed = serde_json::to_vec(&(bound, &impact)).map_err(|_| Reason::Projection)?;
    checked.selection = format!("sel_{}", crate::bytes_digest(&keyed));
    checked.member_impact = Some(impact);
    Ok(checked)
}

impl Evidence {
    pub(crate) fn execute(
        self,
        cli: &GlobalOpts,
        cwd: &Path,
        cfg: &UserConfig,
    ) -> Result<(), CliError> {
        if cli.repo.is_none() || cli.data_repo.is_none() {
            return Err(Reason::Context.error(cli));
        }
        let target = resolve_run_target(cwd, cfg, cli, self.run, self.year_month)?;
        let raw = read(&self.evidence_file, cli)?;
        let checked = check(&target, &target.contents()?, &raw).map_err(|r| r.error(cli))?;
        let impact = checked
            .impact(&target)
            .ok_or_else(|| Reason::Projection.error(cli))?;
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
                        check(&target, txn.contents(), &current).map_err(|r| r.error(cli))?;
                    if locked.selection != expected {
                        return Err(stale(cli));
                    }
                    Ok(Cow::Owned(locked.batch))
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
