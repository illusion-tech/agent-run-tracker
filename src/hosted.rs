//! Explicit, local T3 launch observations. No directory probing, host database
//! access, host-provided usage, automatic trust or inferred delegation.
mod backfill;
mod diagnostic;
pub(super) use diagnostic::Reason;
use diagnostic::{check_record, check_run};
pub(super) mod meter;
mod supplement;
pub(super) mod timeline;
pub(super) mod turn;
mod uri;
use crate::describe::Relations;
use agent_run_tracker::adapters::antigravity::results as planner;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use agent_run_tracker::execution::{self, HistoryBase, HostedMember};
use agent_run_tracker::identity::{
    ANTIGRAVITY, CODEX_CLI, CODEX_DESKTOP, DesktopRecord, PublicAnchor, RecordKey, T3_DESKTOP,
};
use agent_run_tracker::observations::{self, Sampling};
use agent_run_tracker::rules::RunChecker;
use agent_run_tracker::schema::{EventEnvelope, EventPayload, ExecutionFact, RunStatus};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
pub(super) use supplement::Evidence;

use crate::{
    CliAdapterKind, CliError, CodexUsage, CopilotScope, GlobalOpts, RunTarget, SourceLog,
    UserConfig, capabilities, codex, resolve_run_target,
};

/// T3 reserves this prefix for delegated tasks across all providers.
/// An automatic selection needs independent evidence of the parent.
const DELEGATED_THREAD_PREFIX: &str = "thread:delegated-task:";

pub(super) const LAUNCH: u32 = 1;
pub(super) const PLANNER_LAUNCH: u32 = 2;
pub(super) const REVERT_LAUNCH: u32 = 3;

#[derive(clap::Args, Default)]
pub(super) struct Import {
    #[arg(long, needs = &["evidence_file"])]
    receipts_only: bool,
    #[arg(long)]
    runtime: Option<String>,
    #[arg(long)]
    agent_ref: Option<String>,
    #[arg(long)]
    evidence_file: Option<PathBuf>,
    #[arg(long)]
    expect_selection: Option<String>,
}

fn stale(cli: &GlobalOpts) -> CliError {
    Reason::Stale.error(cli)
}

fn read(path: &Path, cli: &GlobalOpts) -> Result<String, CliError> {
    fs::read_to_string(path).map_err(|_| diagnostic::read_error(cli))
}

/// Private operator-supplied observations, never a public record or a
/// completeness certificate. The launch and the native request must agree.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Launch {
    #[serde(skip)]
    turn: Option<turn::Verified>,
    schema_version: u32,
    run_id: String,
    harness_id: String,
    runtime_id: String,
    instance_id: String,
    agent_ref: String,
    host_thread_id: String,
    root_host_thread_id: Option<String>,
    delegation: Option<Delegation>,
    native_delegation: Option<NativeDelegation>,
    session_id: String,
    thread_id: Option<String>,
    from: u64,
    to: u64,
    requests: Vec<Witness>,
    #[serde(default)]
    ordered_tool_results: bool,
    history: Option<Branch>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Branch {
    rollout_id: String,
    base: HistoryBase,
}

impl Branch {
    fn history(&self, instance: &PublicAnchor, ordinal: u64) -> execution::History {
        self.base.bind(instance, &self.rollout_id, ordinal)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Delegation {
    delegation_id: String,
    parent_host_thread_id: String,
    child_host_thread_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeDelegation {
    delegation_id: String,
    parent_thread_id: String,
    child_thread_id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Witness {
    position: u64,
    response_id: Option<String>,
    created_at_ms: Option<i64>,
    usage_revision: Option<observations::planner::Revision>,
}

/// A second native view can change only usage and its completeness gap.
/// Compare all other fields, then replay the first envelope and bind an
/// independent observation to it. The input supplies no amount override.
fn native_update(
    record: &mut EventEnvelope,
    original: Option<&EventEnvelope>,
    member: &mut HostedMember,
    revision: Option<&observations::planner::Revision>,
) -> Result<Option<ExecutionFact>, Reason> {
    let Some(old) = original else {
        return if revision.is_none() {
            Ok(None)
        } else {
            Err(Reason::Revision)
        };
    };
    if old.same_record(record) && revision.is_none() {
        return Ok(None);
    }
    let EventPayload::RequestCompleted {
        usage: base,
        observed_usage: base_observed,
        raw_usage: raw,
        provenance: source,
        ..
    } = &old.payload
    else {
        return Err(Reason::Changed);
    };
    let EventPayload::RequestCompleted {
        usage,
        observed_usage,
        raw_usage,
        provenance,
        ..
    } = &mut record.payload
    else {
        return Err(Reason::Changed);
    };
    let fields = agent_run_tracker::usage::fields(usage);
    let observed = observed_usage
        .as_deref()
        .map(agent_run_tracker::usage::fields);
    let unchanged = usage == base && observed_usage == base_observed;
    *usage = base.clone();
    observed_usage.clone_from(base_observed);
    raw_usage.clone_from(raw);
    provenance.completeness = source.completeness;
    provenance.gap_reason.clone_from(&source.gap_reason);
    if !old.same_record(record) {
        return Err(if member.runtime_id == execution::ANTIGRAVITY_RUNTIME {
            Reason::Revision
        } else {
            Reason::Changed
        });
    }
    member.record_digest = execution::record_digest(record);
    // A terminal-only snapshot supplies an outcome, never an empty
    // measurement or an implicit retraction of the earlier counters.
    if revision.is_none()
        && (unchanged || (fields.iter().all(Option::is_none) && observed.is_none()))
    {
        return Ok(None);
    }
    Ok(Some(ExecutionFact::PlannerUsage(Box::new(
        observations::planner::PlannerUsage {
            subject: member.subject(),
            fields,
            observed,
            revision: revision.cloned(),
        },
    ))))
}

// Keep unregistered labels out of previews of private inputs.
fn preview_model(label: Option<&str>) -> Option<String> {
    let model = agent_run_tracker::model::canonical(CODEX_DESKTOP, label?);
    model.registered.then_some(model.id)
}

fn usable(id: &str) -> bool {
    !id.is_empty() && id.len() <= 512 && id.trim() == id && !id.chars().any(char::is_control)
}

// File-local deduplication of evidence in growing snapshots. Assign a
// complete witness (including its value) to its first launch. Replaying
// that launch keeps its receipt stable. A contradiction always survives
// to the cross-file check, even if its position is already known.
#[derive(Default)]
struct Witnesses {
    codex: HashMap<(PublicAnchor, PublicAnchor), PublicAnchor>,
    planner: HashMap<observations::planner::Witness, PublicAnchor>,
}

impl Witnesses {
    fn observe(&mut self, event: &EventEnvelope) {
        use agent_run_tracker::outcomes::{Fact, fact};
        match fact(event) {
            Some(Fact::CodexTurn {
                host_run, prefix, ..
            }) => {
                for pair in prefix {
                    self.codex
                        .entry(pair.clone())
                        .or_insert_with(|| host_run.clone());
                }
            }
            Some(Fact::T3Run(r)) => {
                for row in &r.planner {
                    self.planner
                        .entry(row.clone())
                        .or_insert_with(|| r.host_run.clone());
                }
            }
            _ => (),
        }
    }

    fn retain<T: Clone + Eq + std::hash::Hash>(
        seen: &mut HashMap<T, PublicAnchor>,
        host: &PublicAnchor,
        mut rows: Vec<T>,
    ) -> Vec<T> {
        rows.retain(|item| seen.entry(item.clone()).or_insert_with(|| host.clone()) == host);
        rows
    }
}

pub(super) struct Guard {
    launch: Launch,
    activity: Option<turn::Activity>,
    proof_digest: String,
    pub snapshot: String,
    // Planner v2 normalizes mutable result fields before parsing usage.
    planner_original: Option<String>,
    planners: BTreeMap<u64, planner::Planner>,
    origins: BTreeMap<u64, observations::planner::Witness>,
    planner_digest: Option<String>,
    acp_send: Option<PublicAnchor>,
}

// Two unrelated steps may be outside the requested work. A response
// shared with a selected step is ambiguous in either transcript order.
#[derive(Default)]
struct PlannerResponses(HashMap<String, bool>);

impl PlannerResponses {
    fn check(&mut self, id: Option<&str>, relevant: bool) -> Result<(), Reason> {
        if let Some(id) = id.filter(|id| !id.is_empty())
            && self
                .0
                .insert(id.to_owned(), relevant)
                .is_some_and(|prior| prior || relevant)
        {
            return Err(Reason::Rule("conflicting_response_binding"));
        }
        Ok(())
    }
}

// Read only the native identity fields before the guarded adapter
// removes mutable tool payloads. Both ledger entry points use this join.
fn planner_origins(
    raw: &str,
    launch: &Launch,
    timeline_steps: Option<&HashSet<u64>>,
) -> Result<BTreeMap<u64, observations::planner::Witness>, Reason> {
    #[derive(Deserialize)]
    struct Call {
        #[serde(alias = "call_id")]
        id: Option<String>,
    }
    #[derive(Deserialize)]
    struct Step {
        step_index: u64,
        #[serde(rename = "type")]
        kind: String,
        response_id: Option<String>,
        tool_calls: Option<Vec<Call>>,
    }
    let scoped = |kind, key: &str| {
        PublicAnchor::derive(
            kind,
            &serde_json::to_string(&(&launch.instance_id, &launch.session_id, key))
                .expect("three strings"),
        )
    };
    let session = PublicAnchor::derive(ANTIGRAVITY, &launch.session_id);
    let instance = observations::instance(&launch.runtime_id, &launch.instance_id);
    let mut input = None;
    let mut interval = None;
    let mut witnessed = None;
    let mut responses = PlannerResponses::default();
    let mut origins = BTreeMap::new();
    for line in raw
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|l| !l.trim().is_empty())
    {
        let step: Step = serde_json::from_str(line).map_err(|_| Reason::Native)?;
        if step.kind == "USER_INPUT" {
            input = Some(step.step_index);
            interval = Some(scoped("art-ag-interval-v1", &step.step_index.to_string()));
        } else if step.kind == "PLANNER_RESPONSE" {
            let selected = (launch.from..=launch.to).contains(&step.step_index);
            let same_launch = timeline_steps.is_some_and(|steps| steps.contains(&step.step_index));
            // A later transcript may reveal the identity or user input
            // of a step imported earlier from a prefix or a fragment.
            if same_launch
                && witnessed
                    .replace(interval.clone())
                    .is_some_and(|old| old != interval)
            {
                return Err(Reason::Rule("invalid_t3_timeline"));
            }
            let relevant = selected || same_launch;
            let response = step.response_id.filter(|s| !s.is_empty());
            responses.check(response.as_deref(), relevant)?;
            if !selected && timeline_steps.is_none() {
                continue;
            }
            let mut tools: Vec<_> = step
                .tool_calls
                .into_iter()
                .flatten()
                .filter_map(|c| c.id)
                .filter(|id| !id.trim().is_empty())
                .map(|id| scoped("art-ag-tool-v1", &id))
                .collect();
            tools.sort_unstable();
            tools.dedup();
            let key = RecordKey::Antigravity {
                anchor: session.clone(),
                step: step.step_index,
                part: agent_run_tracker::identity::AntigravityPart::Request,
            };
            let row = observations::planner::Witness {
                subject: observations::subject(&instance, &session, &key.encode()),
                input,
                interval: interval.clone(),
                response: response
                    .map(|id| observations::planner::response(&launch.instance_id, &id)),
                tools,
            };
            if origins.insert(step.step_index, row).is_some() {
                return Err(Reason::Rule("conflicting_response_binding"));
            }
        }
    }
    Ok(origins)
}

impl Guard {
    pub fn read(
        log: &mut SourceLog<'_>,
        path: &Path,
        runtime: Option<&str>,
        agent: Option<&str>,
        target: &RunTarget,
        cli: &GlobalOpts,
    ) -> Result<Self, CliError> {
        let Some(runtime) = runtime else {
            return Err(Reason::Context.error(cli));
        };
        capabilities::check_source(T3_DESKTOP, Some(runtime), log.adapter, None, cli)?;
        if cli.repo.is_none() || cli.data_repo.is_none() {
            return Err(Reason::Context.error(cli));
        }
        if !target.is_hosted()? {
            return Err(Reason::Harness.error(cli));
        }
        if log.execution_id.is_some()
            || log.counter_start != "0"
            || log.selection.since_ms.is_some()
            || log.selection.until_ms.is_some()
        {
            return Err(Reason::Range.error(cli));
        }
        #[derive(Deserialize)]
        struct Version {
            schema_version: u32,
        }
        let stdin = path == Path::new("-");
        let proof = if stdin {
            use std::io::Read;
            let mut s = String::new();
            std::io::stdin()
                .take(8193)
                .read_to_string(&mut s)
                .map_err(|_| Reason::Format.error(cli))?;
            if s.len() > 8192 {
                return Err(Reason::Format.error(cli));
            }
            s
        } else {
            read(path, cli)?
        };
        let version: Version =
            serde_json::from_str(&proof).map_err(|_| Reason::Format.error(cli))?;
        let mut activity = None;
        let mut snapshot = None;
        let launch: Launch = if version.schema_version == turn::SCHEMA_VERSION {
            if !matches!(log.adapter, CliAdapterKind::Codex) || log.source_anchor.is_some() {
                return Err(Reason::Context.error(cli));
            }
            let obs: turn::Activity =
                serde_json::from_str(&proof).map_err(|_| Reason::Format.error(cli))?;
            let raw = read(log.file, cli)?;
            let launch = obs
                .resolve(&raw, log.selection.finalize)
                .map_err(|r| r.error(cli))?;
            if log.selection.from_ordinal.is_none() && log.selection.to_ordinal.is_none() {
                log.selection.from_ordinal = Some(launch.from);
                log.selection.to_ordinal = Some(launch.to);
            }
            snapshot = Some(raw);
            activity = Some(obs);
            launch
        } else if stdin {
            return Err(Reason::Format.error(cli));
        } else {
            serde_json::from_str(&proof).map_err(|_| Reason::Format.error(cli))?
        };
        let s = &log.selection;
        let bounds = match log.adapter {
            CliAdapterKind::Codex => s.from_ordinal.zip(s.to_ordinal),
            CliAdapterKind::Antigravity => s.from_step.zip(s.to_step),
            _ => None,
        };
        let outcomes = launch.schema_version == PLANNER_LAUNCH
            && matches!(log.adapter, CliAdapterKind::Antigravity);
        let branch =
            launch.schema_version == REVERT_LAUNCH && matches!(log.adapter, CliAdapterKind::Codex);
        if !(launch.schema_version == LAUNCH || outcomes || branch || activity.is_some())
            || (!outcomes && launch.ordered_tool_results)
            || (!outcomes && launch.requests.iter().any(|w| w.usage_revision.is_some()))
        {
            return Err(Reason::Version.error(cli));
        }
        if branch != launch.history.is_some()
            || launch.history.as_ref().is_some_and(|h| {
                !usable(&h.rollout_id)
                    || !usable(&h.base.thread_id)
                    || h.rollout_id == h.base.thread_id
                    || launch.thread_id.as_ref() == Some(&h.rollout_id)
                    || h.base.end_ordinal_exclusive >= launch.from
                    || h.base.end_byte_offset == 0
            })
        {
            return Err(Reason::History.error(cli));
        }
        if launch.run_id != target.id {
            return Err(Reason::Run.error(cli));
        }
        if launch.harness_id != T3_DESKTOP {
            return Err(Reason::Harness.error(cli));
        }
        if launch.runtime_id != runtime {
            return Err(Reason::Runtime.error(cli));
        }
        if launch.agent_ref != agent.unwrap_or("root")
            || (launch.agent_ref == "unassigned") != launch.root_host_thread_id.is_some()
        {
            return Err(Reason::Agent.error(cli));
        }
        if launch.from > launch.to || bounds != Some((launch.from, launch.to)) {
            return Err(Reason::Range.error(cli));
        }
        if launch.requests.is_empty() {
            return Err(Reason::Count.error(cli));
        }
        if !usable(&launch.instance_id) {
            return Err(Reason::Instance.error(cli));
        }
        if !usable(&launch.session_id) {
            return Err(Reason::Session.error(cli));
        }
        if !usable(&launch.host_thread_id)
            || match log.adapter {
                CliAdapterKind::Codex => !launch.thread_id.as_deref().is_some_and(usable),
                CliAdapterKind::Antigravity => launch.thread_id.is_some(),
                _ => true,
            }
        {
            return Err(Reason::Thread.error(cli));
        }
        match (&launch.delegation, &launch.native_delegation) {
            (None, None) if launch.agent_ref == "root" => (),
            (None, None)
                if launch.agent_ref == "unassigned"
                    && launch
                        .root_host_thread_id
                        .as_deref()
                        .is_some_and(|root| usable(root) && root != launch.host_thread_id) => {}
            (None, Some(d))
                if launch.agent_ref != "root"
                    && launch.runtime_id == execution::CODEX
                    && usable(&d.delegation_id)
                    && d.parent_thread_id == launch.session_id
                    && launch.thread_id.as_ref() == Some(&d.child_thread_id)
                    && d.parent_thread_id != d.child_thread_id => {}
            (Some(d), None)
                if launch.agent_ref != "root"
                    && usable(&d.delegation_id)
                    && usable(&d.parent_host_thread_id)
                    && d.child_host_thread_id == launch.host_thread_id
                    && d.parent_host_thread_id != launch.host_thread_id => {}
            _ => return Err(Reason::Delegation.error(cli)),
        }
        let mut guard = Self {
            launch,
            activity,
            proof_digest: crate::content_digest(&proof),
            snapshot: String::new(),
            planner_original: None,
            planners: BTreeMap::new(),
            origins: BTreeMap::new(),
            planner_digest: None,
            acp_send: None,
        };
        if let Some(raw) = snapshot {
            guard.snapshot = raw;
        } else {
            guard.refresh(read(log.file, cli)?, log.selection.finalize, None, cli)?;
        }
        Ok(guard)
    }

    pub fn codex_usage(&self) -> CodexUsage<'_> {
        let l = &self.launch;
        let Some(thread) = &l.thread_id else {
            return CodexUsage::Project;
        };
        let instance = observations::instance(&l.runtime_id, &l.instance_id);
        let scope = codex::HostedScope {
            scope: agent_run_tracker::outcomes::scope(
                &instance,
                &PublicAnchor::derive(CODEX_DESKTOP, &l.session_id),
                &PublicAnchor::derive(CODEX_DESKTOP, thread),
            ),
            log: l.history.as_ref().map(|b| b.history(&instance, l.from).log),
        };
        CodexUsage::Hosted(scope, l.turn.as_ref().map_or(&[], |turn| &turn.commands))
    }

    fn refresh(
        &mut self,
        raw: String,
        finalize: bool,
        timeline_steps: Option<&HashSet<u64>>,
        cli: &GlobalOpts,
    ) -> Result<(), CliError> {
        let l = &self.launch;
        if l.runtime_id == execution::ANTIGRAVITY_RUNTIME {
            self.origins = planner_origins(&raw, l, timeline_steps).map_err(|r| r.error(cli))?;
        }
        if let Some(activity) = &self.activity {
            // A second occurrence of the chosen item, even in the tail,
            // invalidates the join. Resolve again under the Run lock.
            let checked = activity.resolve(&raw, finalize).map_err(|_| stale(cli))?;
            if checked.turn != l.turn
                || (checked.from, checked.to, &checked.session_id) != (l.from, l.to, &l.session_id)
            {
                return Err(stale(cli));
            }
            self.snapshot = raw;
        } else if l.schema_version == PLANNER_LAUNCH {
            let selection = planner::guarded(&raw, l.from, l.to, l.ordered_tool_results, finalize)
                .ok_or_else(|| Reason::Planner.error(cli))?;
            self.snapshot = selection.measurements;
            self.planner_original = Some(raw);
            self.planners = selection.planners;
            self.planner_digest = Some(selection.digest);
        } else {
            self.snapshot = raw;
        }
        Ok(())
    }

    /// Hash the authorized prefix locally. No log digest, private ID or path
    /// goes into the public evidence. The reader still sees the whole file to
    /// join late results and reject contradictions beyond the selected end.
    fn native(&self, diagnostics: Option<&codex::Diagnostics>) -> Result<NativeSelection, Reason> {
        let launch = &self.launch;
        let inherited = diagnostics.is_some_and(|d| d.child_history.is_some());
        if inherited && (launch.schema_version != LAUNCH || launch.native_delegation.is_none()) {
            return Err(Reason::Delegation);
        }
        // Only the native reader can certify an unfinished last line. The
        // requested upper bound must still be present among complete records.
        let snapshot = if diagnostics.is_some_and(|d| d.incomplete_tail) {
            self.snapshot.rsplit_once('\n').ok_or(Reason::Native)?.0
        } else {
            &self.snapshot
        };
        Self::window(
            snapshot,
            &launch.session_id,
            launch.thread_id.as_ref(),
            launch
                .native_delegation
                .as_ref()
                .map(|d| (&d.parent_thread_id, inherited)),
            (launch.from, launch.to),
            launch.requests.len(),
            launch.history.as_ref(),
        )
    }

    fn window(
        snapshot: &str,
        session_id: &String,
        thread_id: Option<&String>,
        delegation: Option<(&String, bool)>,
        (from, to): (u64, u64),
        count: usize,
        branch: Option<&Branch>,
    ) -> Result<NativeSelection, Reason> {
        #[derive(Deserialize)]
        struct Line<'a> {
            #[serde(rename = "type")]
            kind: String,
            ordinal: Option<u64>,
            step_index: Option<u64>,
            response_id: Option<String>,
            #[serde(default)]
            missing_initial_baseline: bool,
            source: Option<String>,
            status: Option<serde::de::IgnoredAny>,
            #[serde(borrow)]
            payload: Option<&'a serde_json::value::RawValue>,
        }
        #[derive(Deserialize)]
        struct Message {
            #[serde(rename = "type")]
            kind: String,
        }
        #[derive(Deserialize)]
        struct Response {
            session_id: String,
            thread_id: String,
            parent_thread_id: Option<String>,
            response_id: String,
        }
        let parent = delegation.map(|(id, _)| id);
        let inherited = matches!(delegation, Some((_, true)));
        let mut digest = Sha256::new();
        let mut responses = BTreeMap::new();
        let mut seen = std::collections::HashSet::new();
        let mut meta = false;
        let mut version = None;
        let mut last = None;
        let mut selected = 0;
        for raw in snapshot.lines() {
            let text = raw.trim_start_matches('\u{feff}').trim();
            if text.is_empty() {
                continue;
            }
            let line: Line = serde_json::from_str(text).map_err(|_| Reason::Native)?;
            let position = if thread_id.is_some() {
                // Even beyond the selected end, a rollback changes the
                // meaning of positions in this previously observed history.
                let message;
                let kind = if line.kind == "event_msg" && !line.missing_initial_baseline {
                    message =
                        serde_json::from_str::<Message>(line.payload.ok_or(Reason::Native)?.get())
                            .map_err(|_| Reason::Native)?;
                    &message.kind
                } else {
                    &line.kind
                };
                if codex::breaks_history(kind, line.missing_initial_baseline) {
                    return Err(Reason::History);
                }
                line.ordinal.ok_or(Reason::Position)?
            } else {
                line.step_index.ok_or(Reason::Position)?
            };
            if (last.is_none() && branch.is_some() && line.kind != "session_meta")
                || last.is_some_and(|n| n >= position)
            {
                return Err(Reason::Position);
            }
            last = Some(position);
            if position > to {
                // A second launch or history change is not an unrelated tail.
                if thread_id.is_some() && line.kind == "session_meta" {
                    return Err(Reason::History);
                }
                continue;
            }
            digest.update(raw.as_bytes());
            digest.update(b"\n");
            if let Some(thread) = thread_id {
                match line.kind.as_str() {
                    // The Desktop projection verified the copied root header
                    // against the child at 0. Keep both in the selection digest.
                    "session_meta" if inherited && position == 1 => continue,
                    "session_meta" => {
                        let m: codex::HistoryHeader =
                            serde_json::from_str(line.payload.ok_or(Reason::Native)?.get())
                                .map_err(|_| Reason::Native)?;
                        if meta || m.id != *thread {
                            return Err(Reason::Thread);
                        }
                        if m.session_id.as_ref().unwrap_or(&m.id) != session_id {
                            return Err(Reason::Session);
                        }
                        if m.parent_thread_id.as_ref() != parent
                            || (thread != session_id && parent.is_none())
                        {
                            return Err(Reason::Delegation);
                        }
                        if (!inherited && !m.valid_at(position))
                            || m.history_base.as_ref() != branch.map(|b| &b.base)
                        {
                            return Err(Reason::History);
                        }
                        version = m
                            .cli_version
                            .as_ref()
                            .and_then(Value::as_str)
                            .filter(|v| agent_run_tracker::adapters::preview::valid_version(v))
                            .map(str::to_owned);
                        meta = true;
                    }
                    "response_item" if position >= from && !meta => return Err(Reason::Session),
                    "token_usage_record" if position >= from => {
                        let r: Response =
                            serde_json::from_str(line.payload.ok_or(Reason::Native)?.get())
                                .map_err(|_| Reason::Native)?;
                        if !meta || &r.session_id != session_id {
                            return Err(Reason::Session);
                        }
                        if r.thread_id != *thread {
                            return Err(Reason::Thread);
                        }
                        if r.parent_thread_id
                            .as_ref()
                            .is_some_and(|id| Some(id) != parent)
                        {
                            return Err(Reason::Delegation);
                        }
                        if !usable(&r.response_id) {
                            return Err(Reason::Response);
                        }
                        // The Desktop reader checks all repeated rows for
                        // conflicting usage and metadata. Only the original
                        // ordinal identifies the logical response.
                        if seen.insert(r.response_id.clone()) {
                            responses.insert(position, r.response_id);
                            selected += 1;
                        }
                    }
                    _ => (),
                }
            } else if position >= from && line.kind == "PLANNER_RESPONSE" {
                // The direct adapter historically defaults a missing status
                // to success. Do not admit that fallback as a hosted result.
                if line.status.is_none() || line.source.as_deref().is_some_and(|s| s != "MODEL") {
                    return Err(Reason::Planner);
                }
                if let Some(id) = line.response_id {
                    if !usable(&id) || !seen.insert(id.clone()) {
                        return Err(Reason::Response);
                    }
                    responses.insert(position, id);
                }
                selected += 1;
            }
        }
        if last.is_none_or(|end| end < to) {
            return Err(Reason::Range);
        }
        if selected != count {
            return Err(Reason::Count);
        }
        Ok(NativeSelection {
            prefix: format!("{:x}", digest.finalize()),
            responses,
            version,
        })
    }

    fn join(
        &self,
        record: &mut EventEnvelope,
        witness: &Witness,
        selection: &NativeSelection,
    ) -> Result<HostedMember, Reason> {
        let l = &self.launch;
        let EventPayload::RequestCompleted {
            started_at_ms,
            status,
            ..
        } = &record.payload
        else {
            return Err(Reason::Native);
        };
        let native = RecordKey::decode(&record.ingest_event_id).map_err(|_| Reason::Native)?;
        let (session, cli_thread, response) = match native {
            RecordKey::CodexDesktop {
                anchor,
                record: DesktopRecord::Position(ordinal) | DesktopRecord::Revision { ordinal, .. },
            } => {
                let thread = l.thread_id.as_deref().ok_or(Reason::Thread)?;
                let id = selection.responses.get(&ordinal).ok_or(Reason::Position)?;
                if ordinal != witness.position {
                    return Err(Reason::Position);
                }
                if witness.response_id.as_ref() != Some(id) || witness.created_at_ms.is_some() {
                    return Err(Reason::Response);
                }
                if anchor != PublicAnchor::derive(CODEX_DESKTOP, thread) {
                    return Err(Reason::Thread);
                }
                // Collapse a reconnect revision to the first observation's
                // identity before checking the immutable hosted binding.
                record.ingest_event_id = RecordKey::CodexDesktop {
                    anchor,
                    record: DesktopRecord::Position(ordinal),
                }
                .encode();
                (
                    PublicAnchor::derive(CODEX_DESKTOP, &l.session_id),
                    Some(PublicAnchor::derive(CODEX_CLI, thread)),
                    Some(observations::codex_response(thread, id)),
                )
            }
            RecordKey::Antigravity { anchor, step, .. } => {
                if step != witness.position {
                    return Err(Reason::Position);
                }
                if anchor != PublicAnchor::derive(ANTIGRAVITY, &l.session_id) {
                    return Err(Reason::Session);
                }
                if (l.schema_version == LAUNCH && *status == RunStatus::Incomplete)
                    || witness.response_id.is_some()
                    || started_at_ms.is_none()
                    || *started_at_ms != witness.created_at_ms
                {
                    return Err(Reason::Planner);
                }
                (anchor, None, None)
            }
            _ => return Err(Reason::Native),
        };
        let host = |id: &str| PublicAnchor::derive("art-t3-thread-v1", id);
        let d = l.delegation.as_ref();
        let native = l.native_delegation.as_ref();
        let instance = observations::instance(&l.runtime_id, &l.instance_id);
        let history = l
            .history
            .as_ref()
            .map(|b| b.history(&instance, witness.position));
        if history.is_some() {
            let key = RecordKey::CodexDesktop {
                anchor: PublicAnchor::derive(
                    CODEX_DESKTOP,
                    l.thread_id.as_deref().ok_or(Reason::Thread)?,
                ),
                record: DesktopRecord::Response(observations::subject(
                    &instance,
                    &session,
                    response.as_ref().ok_or(Reason::Response)?.as_str(),
                )),
            };
            let EventPayload::RequestCompleted { request_id, .. } = &mut record.payload else {
                return Err(Reason::Native);
            };
            *request_id = key.entity(&record.run_id);
            record.ingest_event_id = key.encode();
        }
        let fact = HostedMember {
            record_id: record.ingest_event_id.clone(),
            record_digest: execution::record_digest(record),
            runtime_id: l.runtime_id.clone(),
            runtime_version: selection.version.clone(),
            native_parent: native.map(|n| PublicAnchor::derive(CODEX_DESKTOP, &n.parent_thread_id)),
            agent_ref: l.agent_ref.clone(),
            instance,
            history,
            session,
            host_thread: host(&l.host_thread_id),
            root_thread: host(
                l.root_host_thread_id
                    .as_deref()
                    .unwrap_or_else(|| d.map_or(&l.host_thread_id, |d| &d.parent_host_thread_id)),
            ),
            delegation: d
                .map(|d| PublicAnchor::derive("art-t3-delegation-v1", &d.delegation_id))
                .or_else(|| {
                    native
                        .map(|n| PublicAnchor::derive("art-codex-delegation-v1", &n.delegation_id))
                }),
            cli_thread,
            response,
        };
        fact.valid_shape().then_some(fact).ok_or(Reason::Agent)
    }

    pub fn bind(
        &self,
        target: &RunTarget,
        held: &str,
        log: &SourceLog<'_>,
        native: (&mut Vec<EventEnvelope>, Option<&codex::Diagnostics>),
        receipts_only: bool,
        cli: &GlobalOpts,
    ) -> Result<Batch, CliError> {
        let (records, diagnostics) = native;
        let (mut batch, checker) = self.collect(
            target,
            held,
            log,
            (records, diagnostics, receipts_only),
            &mut Witnesses::default(),
            cli,
        )?;
        check_run(checker).map_err(|r| r.error(cli))?;
        // A first thread binding may have to agree with an earlier child.
        // Late tool positions may also affect an existing transfer. A
        // timeline runs this check once on the entire segment instead.
        let history = held
            .lines()
            .filter(|s| !s.trim().is_empty())
            .map(serde_json::from_str::<EventEnvelope>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| Reason::Held.error(cli))?;
        let known: HashSet<_> = history.iter().map(|e| &e.ingest_event_id).collect();
        batch
            .backfill
            .finish(
                &history,
                records.iter().chain(&batch.facts),
                &mut batch.selection,
                receipts_only,
            )
            .map_err(|r| r.error(cli))?;
        if batch.missing_compaction
            && let Some(summary) = &mut batch.backfill.summary
        {
            summary["independent_gaps"] = json!(["missing_compaction_response"]);
        }
        agent_run_tracker::attribution::preflight_append(
            &target.root,
            &target.repo,
            &target.id,
            &history,
            records
                .iter()
                .chain(&batch.facts)
                .filter(|_| !receipts_only)
                .chain(&batch.backfill.receipts)
                .filter(|e| !known.contains(&e.ingest_event_id)),
        )
        .map_err(|e| Reason::Rule(e).error(cli))?;
        Ok(batch)
    }

    // A timeline validates all engines together once their launches are known.
    fn collect(
        &self,
        target: &RunTarget,
        held: &str,
        log: &SourceLog<'_>,
        native: (&mut Vec<EventEnvelope>, Option<&codex::Diagnostics>, bool),
        witnesses: &mut Witnesses,
        cli: &GlobalOpts,
    ) -> Result<(Batch, RunChecker), CliError> {
        let (records, diagnostics, receipts_only) = native;
        let l = &self.launch;
        if diagnostics.is_some_and(|d| d.source != Some(CODEX_DESKTOP)) {
            return Err(Reason::Native.error(cli));
        }
        // A hosted reader replaces legacy tool rows with complete sets of
        // scoped facts. Never silently discard a call without a stable key.
        let tools = diagnostics.and_then(|d| d.hosted_tools.as_ref());
        if (l.thread_id.is_some() && tools.is_none())
            || records
                .iter()
                .any(|e| matches!(e.payload, EventPayload::ToolCallCompleted { .. }))
        {
            return Err(Reason::Tools.error(cli));
        }
        if diagnostics.is_some_and(|d| d.usage_summaries != 0) {
            return Err(Reason::Summary.error(cli));
        }
        // The direct reader emits a coverage-only revision when a compaction
        // has no usage row. A bound turn retains it separately. An evidence-
        // only review can also separate this marker without writing usage.
        let missing_compaction = matches!(records.last().map(|e| &e.payload),
            Some(EventPayload::DesktopUsage { usage: None, provenance, .. })
            if provenance.gap_reason.as_deref() == Some("missing_compaction_response"));
        if missing_compaction
            && (receipts_only || l.turn.as_ref().is_some_and(|t| !t.compactions.is_empty()))
        {
            records.pop();
        }
        if records.len() != l.requests.len() {
            return Err(Reason::Count.error(cli));
        }
        let selection = self.native(diagnostics).map_err(|r| r.error(cli))?;
        let child = diagnostics.and_then(|d| d.child_history.as_ref());
        let mut known = HashMap::new();
        let mut lifecycle = Vec::new();
        let mut checker = RunChecker::new(&target.id);
        let mut started = false;
        for (idx, text) in held.lines().filter(|s| !s.trim().is_empty()).enumerate() {
            let event: EventEnvelope =
                serde_json::from_str(text).map_err(|_| Reason::Held.error(cli))?;
            checker.push(idx + 1, &event);
            witnesses.observe(&event);
            match &event.payload {
                EventPayload::RunStarted { harness_id, .. } if harness_id == T3_DESKTOP => {
                    started = true;
                    lifecycle.push(event.clone());
                }
                EventPayload::TaskLinked { .. }
                | EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::RootRuntimeDeclared(_),
                } => lifecycle.push(event.clone()),
                _ => (),
            }
            known.insert(event.ingest_event_id.clone(), event);
        }
        if !started {
            return Err(Reason::Harness.error(cli));
        }
        let mut facts = Vec::new();
        let mut choices = Vec::new();
        let mut changed = HashSet::new();
        let now = crate::now_ms();
        for (record, witness) in records.iter_mut().zip(&l.requests) {
            let mut member = self
                .join(record, witness, &selection)
                .map_err(|r| r.error(cli))?;
            if known
                .get(&record.ingest_event_id)
                .is_some_and(|old| !old.same_record(record))
            {
                if child.is_some() {
                    return Err(Reason::Changed.error(cli));
                }
                // native_update may restore the original measurement while
                // emitting a revision. That is not a replay of the original.
                changed.insert(record.ingest_event_id.clone());
            }
            let usage = native_update(
                record,
                known.get(&record.ingest_event_id),
                &mut member,
                witness.usage_revision.as_ref(),
            )
            .map_err(|r| r.error(cli))?;
            let origin = self
                .origins
                .get(&witness.position)
                .filter(|o| o.interval.is_some() || !o.tools.is_empty())
                .map(|o| {
                    ExecutionFact::PlannerOrigin(Box::new(observations::planner::Origin {
                        subject: member.subject(),
                        interval: o.interval.clone(),
                        tools: o.tools.clone(),
                    }))
                });
            let binding = if member.runtime_id == execution::ANTIGRAVITY_RUNTIME {
                selection.responses.get(&witness.position).map(|id| {
                    ExecutionFact::PlannerBinding(Box::new(observations::planner::Binding {
                        subject: member.subject(),
                        response: observations::planner::response(&l.instance_id, id),
                        send: self.acp_send.clone(),
                    }))
                })
            } else {
                None
            };
            let sampling = diagnostics
                .and_then(|d| d.sampling.get(&witness.position))
                .filter(|_| {
                    member
                        .runtime_version
                        .as_deref()
                        .is_some_and(|v| observations::CODEX_SAMPLING_VERSIONS.contains(&v))
                })
                .map(|s| {
                    choices.push(json!({
                        "position": witness.position,
                        "configured": preview_model(s.configured.as_deref()),
                        "requested": preview_model(s.requested.as_deref()),
                        "provider_reported": null,
                    }));
                    ExecutionFact::CodexSampling(Sampling {
                        subject: member.subject(),
                        configured: s.configured.clone(),
                        requested: s.requested.clone(),
                    })
                });
            let outcomes = if l.schema_version == PLANNER_LAUNCH {
                self.planners
                    .get(&witness.position)
                    .ok_or_else(|| Reason::Position.error(cli))?
                    .facts(&member, witness.position, log.selection.finalize)
            } else {
                vec![]
            };
            for observation in std::iter::once(ExecutionFact::HostedMember(Box::new(member)))
                .chain(sampling)
                .chain(binding)
                .chain(origin)
                .chain(usage)
                .chain(
                    outcomes
                        .into_iter()
                        .map(|outcome| ExecutionFact::Outcome(Box::new(outcome))),
                )
            {
                facts.push(observation.event(&target.id, now));
            }
        }
        if let Some(history) = child {
            let fact = agent_run_tracker::outcomes::Fact::CodexChildHistory(history.clone());
            facts.push(ExecutionFact::Outcome(Box::new(fact)).event(&target.id, now));
        }
        if let (Some(t), Some(activity)) = (&l.turn, &self.activity) {
            let EventPayload::ExecutionEvidence {
                fact: ExecutionFact::HostedMember(root),
            } = &facts[0].payload
            else {
                return Err(Reason::Turn.error(cli));
            };
            let fact = agent_run_tracker::outcomes::Fact::CodexTurn {
                subject: root.subject(),
                host_run: t.host_run.clone(),
                native_turn: t.native_turn.clone(),
                first: l.from,
                last: l.to,
                closed: activity.complete(),
                compactions: t.compactions.clone(),
                prefix: Witnesses::retain(
                    &mut witnesses.codex,
                    &t.host_run,
                    diagnostics
                        .ok_or_else(|| Reason::Native.error(cli))?
                        .hosted_prefix(l.to, records),
                ),
                members: facts
                    .iter()
                    .filter_map(|e| match &e.payload {
                        EventPayload::ExecutionEvidence {
                            fact: ExecutionFact::HostedMember(m),
                        } => Some(m.subject()),
                        _ => None,
                    })
                    .collect(),
            };
            facts.push(ExecutionFact::Outcome(Box::new(fact)).event(&target.id, now));
            facts.push(timeline::launch_event(
                &target.id,
                &l.host_thread_id,
                activity.ordinal(),
                Some((execution::CODEX, &l.instance_id)),
                &facts,
                vec![],
                now,
            ));
        }
        if let Some(tools) = tools {
            facts.extend(
                tools
                    .facts
                    .iter()
                    .map(|f| ExecutionFact::Outcome(Box::new(f.clone())).event(&target.id, now)),
            );
        }
        // Keep first registration times on replay. All facts, including late
        // tool results, participate in the same checks and selection digest.
        for fact in &mut facts {
            if let Some(old) = known.get(&fact.ingest_event_id) {
                fact.recorded_at_ms = old.recorded_at_ms;
            }
        }
        for event in records.iter().chain(&facts) {
            check_record(event).map_err(|r| r.error(cli))?;
            if let Some(old) = known.get(&event.ingest_event_id) {
                if !old.same_record(event) {
                    return Err(Reason::Changed.error(cli));
                }
            } else {
                checker.push(0, event);
            }
        }
        let (observed_usage, complete_usage) =
            turn::observed(records, &facts, known.values()).map_err(|r| r.error(cli))?;
        let payloads: Vec<_> = facts.iter().map(|f| &f.payload).collect();
        let bytes = serde_json::to_vec(&(
            "art-t3-selection-v1",
            &target.repo,
            &target.month,
            &target.id,
            lifecycle,
            log.selection,
            &self.proof_digest,
            &observed_usage,
            complete_usage,
            self.planner_digest.as_ref().unwrap_or(&selection.prefix),
            &payloads,
        ))
        .expect("serializable selection");
        Ok((Batch {
            missing_compaction,
            backfill: backfill::Review::select(self, &known, &facts, &changed, diagnostics).map_err(|r| r.error(cli))?,
            selection: format!("sel_{}", crate::bytes_digest(&bytes)),
            members: records.len(),
            observed_usage,
            complete_usage,
            turn: self.activity.as_ref().map(|a| {
                let mut summary=json!({
                    "from": l.from, "to": l.to, "active_prefix": a.running()
                });
                if !a.running() && !a.complete() {
                    summary["interrupted"]=json!(true);
                }
                summary
            }),
            native_tools: diagnostics.zip(tools).map(|(d, t)| {
                let mut counts = json!({
                    "attempts": t.attempts, "pending": d.pending_tools,
                    "unknown": t.unknown, "conflicts": t.conflicts,
                    "confirmed": t.attempts - d.pending_tools - t.unknown - t.conflicts - t.nonterminal_polls,
                });
                if t.nonterminal_polls > 0 {
                    counts["nonterminal_polls"] = json!(t.nonterminal_polls);
                }
                counts
            }),
            choices,
            facts,
        }, checker))
    }
}

struct NativeSelection {
    prefix: String,
    responses: BTreeMap<u64, String>,
    version: Option<String>,
}

pub(super) struct Batch {
    missing_compaction: bool,
    backfill: backfill::Review,
    pub selection: String,
    members: usize,
    pub complete_usage: bool,
    observed_usage: agent_run_tracker::schema::NormalizedUsage,
    turn: Option<Value>,
    native_tools: Option<Value>,
    choices: Vec<Value>,
    facts: Vec<EventEnvelope>,
}

impl Batch {
    pub fn backfill_summary(&self) -> Option<&Value> {
        self.backfill.summary.as_ref()
    }

    pub fn summary(&self) -> Value {
        let EventPayload::ExecutionEvidence {
            fact: ExecutionFact::HostedMember(m),
        } = &self.facts[0].payload
        else {
            unreachable!()
        };
        let delegation = match (&m.native_parent, &m.delegation) {
            (Some(_), _) => Some("native"),
            (_, Some(_)) => Some("host"),
            _ => None,
        };
        let results: Vec<_> = self
            .facts
            .iter()
            .filter_map(agent_run_tracker::outcomes::fact)
            .collect();
        let updates: Vec<_> = self
            .facts
            .iter()
            .filter_map(|event| match &event.payload {
                EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::PlannerUsage(u),
                } => Some(json!({
                    "id": u.identity(),
                    "subject": u.subject,
                    "usage": agent_run_tracker::usage::usage_of(u.fields),
                    "revision": u.revision,
                })),
                _ => None,
            })
            .collect();
        let mut summary = json!({
            "usage_observations":updates,
            "observed_usage":self.observed_usage,
            "history":m.history,
            "outcome_observations":results,
            "agent_ref": m.agent_ref,
            "runtime_id": m.runtime_id,
            "runtime_version": m.runtime_version,
            "delegated": delegation.is_some(),
            "delegation_kind": delegation,
            "primary_source": if m.cli_thread.is_some() {CODEX_DESKTOP} else {ANTIGRAVITY},
            "members": self.members,
            "sampling": self.choices,
            "basis": "local_launch_and_native_request"
        });
        if let Some(turn) = &self.turn {
            summary["basis"] = json!("t3_native_item_and_turn");
            summary["codex_turn"] = turn.clone();
        }
        if let Some(tools) = &self.native_tools {
            summary["native_tools"] = tools.clone();
        }
        if let Some(review) = self.backfill_summary() {
            summary["backfill"] = review.clone();
        }
        summary
    }

    pub fn preview(
        &self,
        target: &RunTarget,
        events: &[EventEnvelope],
        desktop: Option<(codex::DesktopFilter, &codex::Diagnostics)>,
        cli: &GlobalOpts,
    ) -> Result<(), CliError> {
        execution::check_other_claims_with_desktop(
            &target.root,
            &target.id,
            events.iter().chain(&self.facts),
            desktop.as_slice(),
        )
        .map_err(|e| Reason::claim(e).error(cli))
    }
}

impl Import {
    pub(super) fn direct_confirmation(&self) -> bool {
        self.runtime.is_none()
            && self.agent_ref.is_none()
            && self.evidence_file.is_none()
            && self.expect_selection.is_some()
    }

    pub(super) fn meter(
        &self,
        log: &SourceLog<'_>,
        target: &RunTarget,
        source: &str,
        cli: &GlobalOpts,
    ) -> Result<(), CliError> {
        if self.receipts_only
            || self.runtime.as_deref() != Some(execution::CODEX)
            || self.agent_ref.is_some()
        {
            return Err(Reason::Meter.error(cli));
        }
        let (Some(proof), Some(expected)) = (&self.evidence_file, &self.expect_selection) else {
            return Err(Reason::Meter.error(cli));
        };
        meter::Input {
            log,
            target,
            proof,
            primary: meter::primary(source, cli)?,
        }
        .execute(Some(expected), cli)
    }

    pub(super) fn ingest(
        self,
        mut log: SourceLog<'_>,
        args: (crate::RunSelection, Option<String>),
        cwd: &Path,
        cfg: &UserConfig,
        cli: &GlobalOpts,
    ) -> Result<(), CliError> {
        if self.runtime.is_none() && self.agent_ref.is_none() && self.evidence_file.is_none() {
            return crate::ingest_log(
                log,
                args,
                None,
                self.expect_selection.as_deref(),
                cwd,
                cfg,
                cli,
            );
        }
        let (selection, producer) = args;
        let Some(id) = selection.run else {
            return Err(Reason::Context.error(cli));
        };
        let (Some(proof), Some(expected)) = (&self.evidence_file, &self.expect_selection) else {
            return Err(Reason::Selection.error(cli));
        };
        let target = resolve_run_target(cwd, cfg, cli, id, selection.year_month)?;
        let mut guard = Guard::read(
            &mut log,
            proof,
            self.runtime.as_deref(),
            self.agent_ref.as_deref(),
            &target,
            cli,
        )?;
        let name = log.adapter.name();
        let (producer, persist) = match producer {
            Some(p) => (p, false),
            None => crate::resolve_or_prepare_producer_id(&target.id, name, log.file)?,
        };
        let project = |guard: &Guard| {
            crate::read_source(
                &log,
                &target.id,
                &producer,
                guard.codex_usage(),
                Some(&guard.snapshot),
                None,
                CopilotScope::default(),
            )
            .map_err(|_| Reason::Native.error(cli))
        };
        let initial = project(&guard)?;
        let common = agent_run_tracker::config::current_git_dir(cwd)
            .ok()
            .and_then(|d| crate::common_git_dir(&d).ok());
        let coverage = agent_run_tracker::request_coverage::selected(&initial.events).resolve();
        let mut binding = Value::Null;
        let stats = target
            .append_with(
                |txn| {
                    if !crate::run_has_ended(txn.contents())
                        && let Some(dir) = &common
                        && crate::deferred::exists(dir, &target.id).map_err(CliError::Validation)?
                    {
                        return Err(Reason::Deferred.error(cli));
                    }
                    // Recheck both inputs under the transaction lock before staging.
                    // A piped observation is the immutable input for this process.
                    if proof != Path::new("-")
                        && crate::content_digest(&read(proof, cli)?) != guard.proof_digest
                    {
                        return Err(stale(cli));
                    }
                    // A file may grow while waiting for the catalog. Reread the
                    // projection on change, including late joins beyond the end.
                    let current = read(log.file, cli)?;
                    let mut output =
                        if matches!(guard.launch.schema_version, LAUNCH | turn::SCHEMA_VERSION)
                            && current == guard.snapshot
                        {
                            initial
                        } else {
                            guard.refresh(current, log.selection.finalize, None, cli)?;
                            project(&guard)?
                        };
                    let batch = guard.bind(
                        &target,
                        txn.contents(),
                        &log,
                        (&mut output.events, output.codex.as_ref()),
                        self.receipts_only,
                        cli,
                    )?;
                    if &batch.selection != expected {
                        return Err(stale(cli));
                    }
                    // The binding checks the delegation, Run, member and
                    // selection. Never grant an exception from --agent-ref alone.
                    let launch = &guard.launch;
                    let child_root = if launch.agent_ref.starts_with("child-") {
                        launch
                            .delegation
                            .as_ref()
                            .map(|d| d.parent_host_thread_id.as_str())
                            .or_else(|| {
                                launch
                                    .native_delegation
                                    .as_ref()
                                    .map(|_| launch.host_thread_id.as_str())
                            })
                    } else {
                        None
                    };
                    crate::checkpoint::guard_hosted(&target, txn.contents(), cli, child_root)?;
                    if let Some(diag) = &output.codex
                        && let Some(anchor) = &diag.source_anchor
                        && let others = txn.records_with_anchor(CODEX_DESKTOP, anchor)?
                        && !others.is_empty()
                    {
                        for other in others {
                            diag.check_other_desktop_usage(&log.selection.desktop(), &other)
                                .map_err(|_| Reason::Overlap.error(cli))?;
                        }
                    }
                    binding = batch.summary();
                    let mut events = Vec::new();
                    if !self.receipts_only {
                        events = output.events;
                        events.extend(batch.facts);
                    }
                    events.extend(batch.backfill.receipts);
                    Ok(Cow::Owned(events))
                },
                || {
                    if persist && !self.receipts_only {
                        crate::persist_producer_id(&target.id, name, log.file, &producer)?;
                    }
                    Ok(())
                },
                || {},
            )
            .map_err(|err| diagnostic::write_error(err, cli))?;
        if cli.json {
            println!(
                "{}",
                json!({
                    "ok": true, "adapter": name, "run_id": target.id, "producer_id": producer,
                    "events_written": stats.written, "events_skipped_duplicate": stats.skipped_duplicates,
                    "selection": expected, "binding": binding, "request_coverage": coverage
                })
            );
        } else if !cli.quiet {
            if let Some(review) = binding.get("backfill") {
                cli.lang.field("host-backfill", 18, review);
            }
            cli.lang.field("selection", 18, expected);
            cli.lang.field("host-written", 18, stats.written);
        }
        Ok(())
    }
}
