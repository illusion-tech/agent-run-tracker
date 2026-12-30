//! A task interval on one T3 thread. Paths come only from explicit CLI
//! arguments. No thread text, observed amount or log path is evidence.
mod antigravity;
mod claude;
mod pages;

pub(crate) const SCHEMA_VERSION: u32 = 5;

use super::{
    Guard, Launch, Reason, Witness, check_record, check_run, diagnostic, read, stale, turn, uri,
    uri::launch_id, usable,
};
use crate::{
    CliAdapterKind, CliError, CopilotScope, GlobalOpts, RunTarget, Selection, SourceLog,
    UserConfig, checkpoint, describe::Relations, resolve_run_target,
};
use agent_run_tracker::{
    execution::{self, ANTIGRAVITY_RUNTIME, CLAUDE, CODEX, HostedMember, T3Run},
    identity::{PublicAnchor, RecordKey, T3_DESKTOP, TranscriptRecord},
    observations,
    outcomes::Fact,
    rules::RunChecker,
    schema::{EventEnvelope, EventPayload, ExecutionFact},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, HashMap, HashSet},
    io::Read,
    path::{Path, PathBuf},
};

#[derive(clap::Args)]
pub(crate) struct Input {
    #[arg(long, conflicts_with_all = ["plan", "checkpoint"])]
    receipts_only: bool,
    #[command(flatten)]
    progress: checkpoint::Options,
    #[arg(long, unless = "plan")]
    run: Vec<String>,
    #[arg(long)]
    year_month: Vec<String>,
    #[arg(long, unless = "pages", conflicts_with = "pages")]
    evidence_file: Option<PathBuf>,
    #[arg(long)]
    pages: bool,
    #[arg(long, needs = &["pages"], conflicts_with_all = ["run", "year_month", "expect_selection", "checkpoint"])]
    plan: bool,
    #[arg(long, needs = &["pages"], num_args = 2, value_names = ["NAME", "PATH"])]
    source: Vec<PathBuf>,
    #[arg(long, conflicts_with = "pages")]
    file: Vec<PathBuf>,
    #[arg(long)]
    expect_selection: Option<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Plan {
    #[serde(rename = "schema_version")]
    schema_version: u32,
    #[serde(rename = "run_id")]
    run_id: String,
    thread: Thread,
    from_ordinal: u64,
    to_ordinal: u64,
    recent_runs: Vec<Run>,
    items: Vec<Item>,
    delegation: Option<Delegation>,
    #[serde(skip)]
    task_interval: [u64; 2],
}

/// Independent evidence that another T3 thread launched this one.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Delegation {
    delegation_id: String,
    parent_thread_id: String,
    child_thread_id: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Thread {
    thread_id: String,
    active_run_id: Option<String>,
    run_count: u64,
}

impl Thread {
    fn accepts_status(&self, run_id: &str, status: &str) -> bool {
        let active = self.active_run_id.as_deref() == Some(run_id);
        match status {
            "running" => active,
            "completed" | "failed" | "cancelled" | "interrupted" | "rolled_back" => !active,
            "starting" | "preparing" | "waiting" | "queued" | "pending" => true,
            _ => false,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Run {
    run_id: String,
    ordinal: u64,
    provider_instance_id: String,
    status: String,
    driver_kind: Option<String>,
    file_index: Option<usize>,
    acp_log_index: Option<usize>,
    compaction_file_index: Option<usize>,
    #[serde(default)]
    steps: Vec<Step>,
    #[serde(skip)]
    expected_session: Option<String>,
    // Only local activities checked and deduplicated by the page reader.
    #[serde(skip)]
    command_items: HashSet<String>,
    // Evidence about a named instance can group unmeasured launches.
    // It does not establish the runtime of an individual launch.
    #[serde(skip)]
    instance_runtime: Option<&'static str>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Step {
    position: u64,
    created_at_ms: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub(super) struct Item {
    pub run_id: String,
    pub item_id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub visibility: Option<String>,
}

fn runtime(driver: &str) -> Option<&'static str> {
    match driver {
        "codex" => Some(CODEX),
        "claudeAgent" => Some(CLAUDE),
        "antigravity" => Some(ANTIGRAVITY_RUNTIME),
        _ => None,
    }
}

impl Run {
    fn auxiliary_index(&self) -> Option<usize> {
        self.acp_log_index.or(self.compaction_file_index)
    }

    fn engine(&self) -> Option<&'static str> {
        runtime(
            self.driver_kind
                .as_deref()
                .unwrap_or(&self.provider_instance_id),
        )
    }

    fn segment_runtime(&self) -> Option<&'static str> {
        self.engine().or(self.instance_runtime)
    }
}

pub(super) fn launch_event(
    run: &str,
    thread: &str,
    ordinal: u64,
    engine: Option<(&str, &str)>,
    events: &[EventEnvelope],
    planner: Vec<observations::planner::Witness>,
    now: i64,
) -> EventEnvelope {
    let mut subjects: Vec<_> = events
        .iter()
        .filter_map(|e| match &e.payload {
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::HostedMember(m),
            } => Some(m.subject()),
            _ => None,
        })
        .collect();
    subjects.sort();
    let row = T3Run {
        root_thread: PublicAnchor::derive("art-t3-thread-v1", thread),
        host_run: PublicAnchor::derive("art-t3-run-v1", &launch_id(thread, ordinal)),
        ordinal,
        first: ordinal,
        last: ordinal,
        runtime_id: engine.map(|(id, _)| id.to_owned()),
        instance: engine.map(|(id, i)| observations::instance(id, i)),
        subjects,
        planner,
    };
    ExecutionFact::Outcome(Box::new(Fact::T3Run(row))).event(run, now)
}

// Each segment reads an immutable snapshot per file. A launch can lend
// evidence only to a later turn in that same snapshot.
type CodexCommands = HashMap<usize, turn::CommandOwners>;

impl Plan {
    fn validate(
        &self,
        target: Option<&RunTarget>,
        files: usize,
        cli: &GlobalOpts,
    ) -> Result<BTreeMap<u64, &Run>, CliError> {
        if self.schema_version != SCHEMA_VERSION {
            return Err(Reason::Version.error(cli));
        }
        if target.is_some_and(|target| self.run_id != target.id) {
            return Err(Reason::Run.error(cli));
        }
        let host = &self.thread.thread_id;
        if !usable(host)
            || self.from_ordinal == 0
            || self.to_ordinal < self.from_ordinal
            || self.to_ordinal > self.thread.run_count
            || self.to_ordinal > i64::MAX as u64
            || self.to_ordinal - self.from_ordinal >= 10_000
        {
            return Err(Reason::Range.error(cli));
        }
        let mut runs = BTreeMap::new();
        let mut ids = HashSet::new();
        let primary_files: HashSet<_> = self
            .recent_runs
            .iter()
            .filter_map(|r| r.file_index)
            .collect();
        for r in &self.recent_runs {
            let provider = &r.provider_instance_id;
            if !(self.from_ordinal..=self.to_ordinal).contains(&r.ordinal)
                || r.run_id != launch_id(host, r.ordinal)
                || runs.insert(r.ordinal, r).is_some()
                || !ids.insert(&r.run_id)
                || !usable(provider)
                || r.driver_kind
                    .as_deref()
                    .is_some_and(|d| !usable(d) || (runtime(provider).is_some() && d != provider))
                || !self.thread.accepts_status(&r.run_id, &r.status)
                || (r.file_index.is_some()
                    && matches!(
                        r.status.as_str(),
                        "rolled_back" | "queued" | "preparing" | "starting"
                    ))
            {
                return Err(pages::at(cli, r.ordinal, Reason::Activity.error(cli)));
            }
            if r.file_index
                .is_some_and(|i| i >= files || r.engine().is_none())
                || r.acp_log_index.is_some_and(|i| {
                    i >= files
                        || r.file_index.is_none()
                        || r.file_index == Some(i)
                        || r.engine() != Some(ANTIGRAVITY_RUNTIME)
                        || !r.steps.is_empty()
                })
                || r.compaction_file_index.is_some_and(|i| {
                    i >= files
                        || r.engine() != Some(CLAUDE)
                        || r.file_index.is_none()
                        || primary_files.contains(&i)
                })
                || (!r.steps.is_empty()
                    && (r.engine() != Some(ANTIGRAVITY_RUNTIME)
                        || r.file_index.is_none()
                        || r.steps.windows(2).any(|w| w[0].position >= w[1].position)))
            {
                return Err(pages::at(cli, r.ordinal, Reason::Range.error(cli)));
            }
        }
        // A delegate must never pass as an independent root. The thread name
        // shows that a parent exists. Only the evidence can name it.
        let valid_delegation = match &self.delegation {
            Some(d) => {
                usable(&d.delegation_id)
                    && usable(&d.parent_thread_id)
                    && d.child_thread_id == *host
                    && d.parent_thread_id != *host
                    && self
                        .recent_runs
                        .iter()
                        .filter(|r| r.file_index.is_some())
                        .all(|r| r.engine() == Some(CLAUDE))
            }
            None => !host.starts_with(super::DELEGATED_THREAD_PREFIX),
        };
        if !valid_delegation {
            return Err(Reason::Delegation.error(cli));
        }
        let mut seen = HashSet::new();
        for i in &self.items {
            if !ids.contains(&i.run_id)
                || !usable(&i.item_id)
                || !seen.insert(&i.item_id)
                || i.visibility.as_deref().is_some_and(|s| s != "local")
            {
                return Err(Reason::Activity.error(cli));
            }
        }
        Ok(runs)
    }

    /// Each change of engine or provider instance starts a separate
    /// execution identity. Preserve the full expected task span on every
    /// segment, including when a later write is interrupted.
    fn partition(
        mut self,
        targets: &[RunTarget],
        files: &[PathBuf],
        cli: &GlobalOpts,
    ) -> Result<Vec<Self>, CliError> {
        self.validate(targets.first(), files.len(), cli)?;
        if self.recent_runs.is_empty() && targets.len() <= 1 {
            self.task_interval = [self.from_ordinal, self.to_ordinal];
            return Ok(vec![self]);
        }
        self.recent_runs.sort_by_key(|r| r.ordinal);
        let mut segments: Vec<Self> = Vec::new();
        let mut items: HashMap<String, Vec<Item>> = HashMap::new();
        for item in std::mem::take(&mut self.items) {
            items.entry(item.run_id.clone()).or_default().push(item);
        }
        // A provider restart requires a distinct target. Every session
        // key is independently checked again on the native read path.
        let mut native = None;
        let mut logs = HashMap::new();
        let mut identities = pages::Identities::default();
        let mut pending = false;
        // Preserve the measured owner of each launch across gap repair.
        // Placeholder rows do not establish an ownership boundary.
        let mut measured = HashMap::new();
        for (index, target) in targets.iter().enumerate() {
            for line in target.contents()?.lines().filter(|l| !l.trim().is_empty()) {
                let event: EventEnvelope =
                    serde_json::from_str(line).map_err(|_| Reason::Projection.error(cli))?;
                if let Some(Fact::T3Run(t)) = agent_run_tracker::outcomes::fact(&event)
                    && !t.subjects.is_empty()
                    && measured
                        .insert(t.host_run.clone(), index)
                        .is_some_and(|old| old != index)
                {
                    return Err(Reason::Claim.error(cli));
                }
            }
        }
        for run in std::mem::take(&mut self.recent_runs) {
            let key = PublicAnchor::derive("art-t3-run-v1", &run.run_id);
            let owner = measured.get(&key).copied();
            let changed = segments
                .last()
                .and_then(|p| p.recent_runs.last())
                .is_none_or(|prev| {
                    prev.ordinal + 1 != run.ordinal
                        || prev.provider_instance_id != run.provider_instance_id
                        || prev.segment_runtime() != run.segment_runtime()
                });
            let changed = changed || owner == Some(segments.len());
            if changed {
                native = None;
                pending = false;
            }
            // A gap between two files can hide a restart even when
            // the provider name does not change. A measured turn already
            // held by this Run remains a witness after a host rollback.
            if run.file_index.is_none() && native.is_some() && !pending {
                pending = owner != Some(segments.len() - 1);
            }
            let mut restarted = false;
            if let Some(i) = run.file_index {
                let refs: Vec<_> = items.get(&run.run_id).into_iter().flatten().collect();
                let key = if !targets.is_empty() && run.engine() == Some(ANTIGRAVITY_RUNTIME) {
                    antigravity::session(&refs, &run.provider_instance_id)
                } else {
                    let (raw, diagnostic) =
                        load_sources(&mut logs, files, i, run.auxiliary_index(), cli)?;
                    if targets.is_empty() {
                        // The import reader starts afresh for each segment.
                        if changed || pending {
                            identities.codex_commands.clear();
                        }
                        identities.check(&self, &run, &refs, &files[i], raw, diagnostic)
                    } else if run.engine() == Some(CLAUDE) {
                        claude::session(raw, &refs)
                    } else {
                        turn::session(raw)
                    }
                }
                .map_err(|r| pages::at(cli, run.ordinal, r.error(cli)))?;
                if run.expected_session.as_ref().is_some_and(|id| id != &key) {
                    return Err(pages::at(cli, run.ordinal, Reason::Session.error(cli)));
                }
                restarted = pending || native.as_ref().is_some_and(|old| old != &key);
                if restarted {
                    identities.codex_commands.retain(|index, _| *index == i);
                }
                pending = false;
                native = Some(key);
            }
            if changed || restarted {
                // A pre-registration plan has no target or stored ownership.
                let run_id = match targets.get(segments.len()) {
                    Some(target) => target.id.clone(),
                    None if targets.is_empty() => String::new(),
                    None => return Err(pages::at(cli, run.ordinal, Reason::Segment.error(cli))),
                };
                let from = if let Some(last) = segments.last_mut() {
                    last.to_ordinal = run.ordinal - 1;
                    run.ordinal
                } else {
                    self.from_ordinal
                };
                segments.push(Self {
                    schema_version: SCHEMA_VERSION,
                    run_id,
                    thread: self.thread.clone(),
                    from_ordinal: from,
                    to_ordinal: self.to_ordinal,
                    recent_runs: vec![],
                    items: vec![],
                    delegation: self.delegation.clone(),
                    task_interval: [self.from_ordinal, self.to_ordinal],
                });
            }
            let segment = segments
                .last_mut()
                .ok_or_else(|| Reason::Segment.error(cli))?;
            if let Some(rows) = items.remove(&run.run_id) {
                segment.items.extend(rows);
            }
            segment.recent_runs.push(run);
        }
        if !targets.is_empty() && segments.len() != targets.len() {
            return Err(Reason::Segment.error(cli));
        }
        Ok(segments)
    }

    fn codex(
        &self,
        r: &Run,
        items: &[&Item],
        raw: &str,
        commands: &mut CodexCommands,
    ) -> Result<Guard, Reason> {
        let thread = &self.thread;
        // One explicit anchor selects the whole native turn, including tool
        // activity. No inference from neighboring items or their timestamps.
        let [item] = items else {
            return Err(Reason::Activity);
        };
        let mut activity:turn::Activity=serde_json::from_value(json!({
            "schema_version":turn::SCHEMA_VERSION,"run_id":self.run_id,
            "thread":{"threadId":thread.thread_id,"activeRunId":thread.active_run_id},
            "run":{"runId":r.run_id,"ordinal":r.ordinal,"providerInstanceId":r.provider_instance_id,"status":r.status},
            "item":item
        })).map_err(|_|Reason::Format)?;
        activity.command_items.clone_from(&r.command_items);
        let owners = commands
            .entry(r.file_index.ok_or(Reason::Range)?)
            .or_default();
        let launch = activity.resolve_with_owners(raw, false, owners)?;
        if let Some(turn) = &launch.turn
            && !turn.unlinked_commands.is_empty()
        {
            owners.insert(turn.native_turn.clone(), r.command_items.clone());
        }
        Ok(Guard {
            launch,
            activity: Some(activity),
            proof_digest: String::new(),
            snapshot: raw.to_owned(),
            planner_original: None,
            planners: BTreeMap::new(),
            origins: BTreeMap::new(),
            planner_digest: None,
            acp_send: None,
        })
    }

    fn claude(
        &self,
        r: &Run,
        items: &[&Item],
        raw: &str,
        producer: &str,
        log: Option<&str>,
        held: &HashMap<String, EventEnvelope>,
    ) -> Result<claude::Selected, Reason> {
        let ended = matches!(
            r.status.as_str(),
            "completed" | "interrupted" | "failed" | "cancelled"
        );
        let mut selected = claude::select(&self.run_id, producer, raw, items, ended, log)?;
        let host = |id: &str| PublicAnchor::derive("art-t3-thread-v1", id);
        let thread = host(&self.thread.thread_id);
        let delegation = self.delegation.as_ref();
        let mut facts = Vec::new();
        for event in &mut selected.events {
            let EventPayload::RequestCompleted {
                native_message_id,
                request_id,
                raw_usage,
                ..
            } = &mut event.payload
            else {
                return Err(Reason::Native);
            };
            let record = if let Some(id) = native_message_id {
                *id = execution::claude_message(id).to_string();
                TranscriptRecord::Message(id.clone())
            } else {
                let id = event.native_event_id.as_mut().ok_or(Reason::Native)?;
                *id = execution::claude_compaction(id).to_string();
                TranscriptRecord::CompactRequest(id.clone())
            };
            let key = RecordKey::ClaudeTranscript(record);
            *request_id = key.entity(&self.run_id);
            *raw_usage = None;
            event.ingest_event_id = key.encode();
            let mut member = HostedMember {
                record_id: event.ingest_event_id.clone(),
                record_digest: execution::record_digest(event),
                session: PublicAnchor::parse(event.source_anchor().ok_or(Reason::Session)?)
                    .map_err(|_| Reason::Session)?,
                runtime_id: CLAUDE.into(),
                runtime_version: None,
                instance: observations::instance(CLAUDE, &r.provider_instance_id),
                host_thread: thread.clone(),
                root_thread: delegation
                    .map_or_else(|| thread.clone(), |d| host(&d.parent_thread_id)),
                agent_ref: "root".into(),
                delegation: delegation
                    .map(|d| PublicAnchor::derive("art-t3-delegation-v1", &d.delegation_id)),
                native_parent: None,
                cli_thread: None,
                response: None,
                history: None,
            };
            let prior = held.get(&event.ingest_event_id);
            let update = super::native_update(event, prior, &mut member, None)?;
            facts.push(
                ExecutionFact::HostedMember(Box::new(member)).event(&self.run_id, crate::now_ms()),
            );
            if let Some(usage) = update {
                facts.push(usage.event(&self.run_id, crate::now_ms()));
            }
        }
        selected.events.extend(facts);
        Ok(selected)
    }

    fn planner(&self, r: &Run, session: &str, position: u64, created_at_ms: i64) -> Guard {
        Guard {
            launch: Launch {
                schema_version: super::PLANNER_LAUNCH,
                run_id: self.run_id.clone(),
                harness_id: T3_DESKTOP.into(),
                runtime_id: ANTIGRAVITY_RUNTIME.into(),
                agent_ref: "root".into(),
                instance_id: r.provider_instance_id.clone(),
                host_thread_id: self.thread.thread_id.clone(),
                session_id: session.to_owned(),
                thread_id: None,
                from: position,
                to: position,
                requests: vec![Witness {
                    position,
                    created_at_ms: Some(created_at_ms),
                    response_id: None,
                    usage_revision: None,
                }],
                turn: None,
                history: None,
                root_host_thread_id: None,
                native_delegation: None,
                delegation: None,
                ordered_tool_results: false,
            },
            activity: None,
            proof_digest: String::new(),
            snapshot: String::new(),
            planner_original: None,
            planners: BTreeMap::new(),
            origins: BTreeMap::new(),
            planner_digest: None,
            acp_send: None,
        }
    }
}

#[derive(Default)]
struct Checked {
    codex_commands: CodexCommands,
    backfill: super::backfill::Review,
    sources: checkpoint::Sources,
    primary: BTreeSet<String>,
    auxiliary: BTreeMap<u64, String>,
    held: HashMap<String, EventEnvelope>,
    tasks: BTreeSet<String>,
    events: Vec<EventEnvelope>,
    turns: Vec<Value>,
    selection: String,
    codex: Vec<(Selection, crate::codex::Diagnostics)>,
    bindings: Vec<String>,
    witnesses: super::Witnesses,
    planner: Vec<observations::planner::Witness>,
}

struct Reader<'a> {
    receipts_only: bool,
    checkpoint: bool,
    cli: &'a GlobalOpts,
    held: &'a str,
    target: &'a RunTarget,
    plan: &'a Plan,
}

fn load_sources<'a>(
    logs: &'a mut HashMap<usize, String>,
    files: &[PathBuf],
    index: usize,
    auxiliary: Option<usize>,
    cli: &GlobalOpts,
) -> Result<(&'a str, Option<&'a str>), CliError> {
    for i in [Some(index), auxiliary].into_iter().flatten() {
        if let std::collections::hash_map::Entry::Vacant(entry) = logs.entry(i) {
            entry.insert(read(&files[i], cli)?);
        }
    }
    Ok((&logs[&index], auxiliary.map(|i| logs[&i].as_str())))
}

impl Reader<'_> {
    fn native(
        &self,
        file: &Path,
        producer: &str,
        guard: &Guard,
        checked: &mut Checked,
    ) -> Result<Value, CliError> {
        let l = &guard.launch;
        let (adapter, selection) = if l.runtime_id == CODEX {
            (
                CliAdapterKind::Codex,
                Selection {
                    from_ordinal: Some(l.from),
                    to_ordinal: Some(l.to),
                    ..Default::default()
                },
            )
        } else {
            (
                CliAdapterKind::Antigravity,
                Selection {
                    from_step: Some(l.from),
                    to_step: Some(l.to),
                    ..Default::default()
                },
            )
        };
        let log = SourceLog {
            adapter,
            selection,
            file,
            counter_start: "0",
            execution_id: None,
            source_anchor: None,
        };
        let mut output = crate::read_source(
            &log,
            &self.target.id,
            producer,
            guard.codex_usage(),
            Some(&guard.snapshot),
            None,
            CopilotScope::default(),
        )
        .map_err(|_| Reason::Native.error(self.cli))?;
        let (batch, _) = guard.collect(
            self.target,
            self.held,
            &log,
            (
                &mut output.events,
                output.codex.as_ref(),
                self.receipts_only,
            ),
            &mut checked.witnesses,
            self.cli,
        )?;
        let mut details = json!({});
        if let Some(mut d) = output.codex {
            if batch.complete_usage {
                d.gap_reasons.remove("missing_usage");
            }
            details["codex_turn"] = json!(batch.turn);
            details["native_tools"] = json!(batch.native_tools);
            if let Some(turn) = &l.turn
                && !turn.unlinked_commands.is_empty()
            {
                details["unlinked_command_completions"] = json!(turn.unlinked_commands.len());
                checked.bindings.extend_from_slice(&turn.unlinked_commands);
            }
            details["gap_reasons"] = json!(d.gap_reasons);
            details["sampling"] = json!(batch.choices);
            checked.codex.push((selection, d));
        }
        checked.bindings.push(batch.selection);
        checked.backfill.extend(batch.backfill);
        checked.events.extend(output.events);
        checked.events.extend(batch.facts);
        Ok(details)
    }

    fn measure(
        &self,
        r: &Run,
        file: &Path,
        raw: &str,
        items: &[&Item],
        // The ACP server log or the Claude Code compaction log.
        diagnostic: Option<&str>,
        checked: &mut Checked,
    ) -> Result<Value, CliError> {
        let cli = self.cli;
        let mut details = json!({});
        let err = |reason: Reason| reason.error(cli);
        // The provider instance identifies the producer independently of a
        // path's spelling and of the order of --file options.
        let instance = observations::instance(
            r.engine().ok_or_else(|| err(Reason::Runtime))?,
            &r.provider_instance_id,
        );
        let producer = instance.as_str();
        match r.engine() {
            Some(CODEX) => {
                let guard = self
                    .plan
                    .codex(r, items, raw, &mut checked.codex_commands)
                    .map_err(err)?;
                details = self.native(file, producer, &guard, checked)?;
            }
            Some(CLAUDE) => {
                let selected = self
                    .plan
                    .claude(r, items, raw, producer, diagnostic, &checked.held)
                    .map_err(err)?;
                if let Some(log) = diagnostic {
                    checked.bindings.push(crate::content_digest(log));
                }
                // Compare the exact request set with report task --members
                // without exposing any native identifier or transcript text.
                let mut keys: Vec<_> = selected
                    .events
                    .iter()
                    .filter(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }))
                    .map(|e| e.ingest_event_id.as_str())
                    .collect();
                keys.sort_unstable();
                details["request_set_sha256"] = json!(crate::content_digest(&keys.join("\n")));
                details["pending_requests"] = json!(selected.pending);
                details["compactions"] = json!(selected.compactions);
                details["missing_compactions"] = json!(selected.missing_compactions);
                details["delegated"] = json!(self.plan.delegation.is_some());
                checked.events.extend(selected.events);
            }
            Some(ANTIGRAVITY_RUNTIME) => {
                let antigravity::Selection {
                    session,
                    steps,
                    send,
                } = antigravity::resolve(r, file, raw, items, diagnostic).map_err(err)?;
                if let Some(log) = diagnostic {
                    checked.bindings.push(crate::content_digest(log));
                }
                let mut witnessed = checked.planner_steps(r, &session);
                witnessed.extend(steps.iter().map(|&(position, _)| position));
                for (position, created) in steps {
                    let mut g = self.plan.planner(r, &session, position, created);
                    g.acp_send.clone_from(&send);
                    g.refresh(raw.to_owned(), false, Some(&witnessed), cli)?;
                    self.native(file, producer, &g, checked)?;
                    // One transcript per launch, even with multiple selected steps.
                    if checked.planner.is_empty() {
                        checked.planner = g.origins.into_values().collect();
                        checked
                            .planner
                            .sort_unstable_by(|a, b| a.subject.cmp(&b.subject));
                    }
                }
            }
            _ => return Err(err(Reason::Runtime)),
        }
        Ok(details)
    }

    fn collect(&self, files: &[PathBuf], proof: &str) -> Result<Checked, CliError> {
        let p = self.plan;
        let runs = p.validate(Some(self.target), files.len(), self.cli)?;
        let mut by_run: HashMap<&str, Vec<&Item>> = HashMap::new();
        for item in &p.items {
            by_run.entry(&item.run_id).or_default().push(item);
        }
        let mut logs = HashMap::new();
        let mut checked = Checked::default();
        for line in self.held.lines().filter(|line| !line.trim().is_empty()) {
            let event: EventEnvelope =
                serde_json::from_str(line).map_err(|_| Reason::Held.error(self.cli))?;
            if matches!(
                event.payload,
                EventPayload::RequestCompleted { .. }
                    | EventPayload::ExecutionEvidence {
                        fact: ExecutionFact::PlannerUsage(_)
                            | ExecutionFact::OpenaiResponse(_)
                            | ExecutionFact::HostedMember(_)
                            | ExecutionFact::Outcome(_)
                    }
            ) {
                checked.witnesses.observe(&event);
                checked.held.insert(event.ingest_event_id.clone(), event);
            }
        }
        for ordinal in p.from_ordinal..=p.to_ordinal {
            let start = checked.events.len();
            let r = runs.get(&ordinal).copied();
            let engine = r.and_then(|r| Some((r.engine()?, r.provider_instance_id.as_str())));
            let mut details = if let Some(r) = r
                && let Some(index) = r.file_index
            {
                let path = &files[index];
                let (raw, diagnostic) =
                    load_sources(&mut logs, files, index, r.auxiliary_index(), self.cli)?;
                let items = by_run.get(r.run_id.as_str()).map_or(&[][..], Vec::as_slice);
                self.measure(r, path, raw, items, diagnostic, &mut checked)
                    .map_err(|e| pages::at(self.cli, ordinal, e))?
            } else {
                json!({})
            };
            let rows = &checked.events[start..];
            let requests = rows
                .iter()
                .filter(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }))
                .count();
            let coverage = if requests == 0 {
                "missing"
            } else if r.is_some_and(|s| s.engine() == Some(CODEX) && s.status == "completed") {
                "turn"
            } else {
                "partial"
            };
            let observed = (requests > 0)
                .then(|| turn::observed(rows, &[], checked.held.values()))
                .transpose()
                .map_err(|r| r.error(self.cli))?;
            details["ordinal"] = json!(ordinal);
            details["runtime_id"] = json!(engine.map(|(id, _)| id));
            details["requests"] = json!(requests);
            details["coverage"] = json!(coverage);
            details["observed_usage"] = json!(observed.map(|(usage, _)| usage));
            details["run_id"] = json!(r.map(|_| &self.target.id));
            checked.turns.push(details);
            // Codex v4 and the timeline share the exact same launch receipt.
            if (r.is_some() && (requests == 0 || engine.map(|e| e.0) != Some(CODEX)))
                || (runs.is_empty() && ordinal == p.from_ordinal)
            {
                let row = launch_event(
                    &self.target.id,
                    &p.thread.thread_id,
                    ordinal,
                    engine,
                    rows,
                    super::Witnesses::retain(
                        &mut checked.witnesses.planner,
                        &PublicAnchor::derive(
                            "art-t3-run-v1",
                            &launch_id(&p.thread.thread_id, ordinal),
                        ),
                        std::mem::take(&mut checked.planner),
                    ),
                    crate::now_ms(),
                );
                checked.events.push(row);
            }
        }
        for e in &mut checked.events {
            if let Some(Fact::T3Run(row)) = agent_run_tracker::outcomes::fact(e) {
                let mut scoped = row.clone();
                [scoped.first, scoped.last] = p.task_interval;
                *e = ExecutionFact::Outcome(Box::new(Fact::T3Run(scoped)))
                    .event(&self.target.id, crate::now_ms());
            }
        }
        checked
            .verify(
                self.target,
                self.held,
                proof,
                runs.is_empty(),
                self.receipts_only,
            )
            .map_err(|r| r.error(self.cli))?;
        if self.checkpoint {
            if crate::run_has_ended(self.held) {
                checkpoint::require_replay(
                    self.target,
                    checkpoint::Bounds {
                        first: p.from_ordinal,
                        last: p.to_ordinal,
                    },
                    self.cli,
                )?;
            }
            let mut keys = HashMap::new();
            for (i, raw) in logs {
                let key = checkpoint::observe(&mut checked.sources, &files[i], &raw, self.cli)?;
                keys.insert(i, key);
            }
            for run in runs.values() {
                if let Some(i) = run.file_index {
                    checked.primary.insert(keys[&i].clone());
                }
                if let Some(i) = run.auxiliary_index() {
                    checked.auxiliary.insert(run.ordinal, keys[&i].clone());
                }
            }
        }
        Ok(checked)
    }
}

impl Checked {
    // Use only steps already measured for this exact launch and native
    // session. Their newly visible metadata constrains the import without
    // adding their amounts or reassigning the previous requests.
    fn planner_steps(&self, run: &Run, session: &str) -> HashSet<u64> {
        let host = PublicAnchor::derive("art-t3-run-v1", &run.run_id);
        let instance = observations::instance(ANTIGRAVITY_RUNTIME, &run.provider_instance_id);
        let session = PublicAnchor::derive(super::ANTIGRAVITY, session);
        let subjects: HashSet<_> = self
            .held
            .values()
            .filter_map(agent_run_tracker::outcomes::fact)
            .filter_map(|f| match f {
                Fact::T3Run(t) if t.host_run == host => Some(&t.subjects),
                _ => None,
            })
            .flatten()
            .collect();
        self.held
            .values()
            .filter_map(|e| {
                let EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::HostedMember(m),
                } = &e.payload
                else {
                    return None;
                };
                if m.instance != instance
                    || m.session != session
                    || !subjects.contains(&m.subject())
                {
                    return None;
                }
                match RecordKey::decode(&m.record_id).ok()? {
                    RecordKey::Antigravity { step, .. } => Some(step),
                    _ => None,
                }
            })
            .collect()
    }

    fn verify(
        &mut self,
        target: &RunTarget,
        held: &str,
        proof: &str,
        no_metadata: bool,
        receipts_only: bool,
    ) -> Result<(), Reason> {
        let mut checker = RunChecker::new(&target.id);
        let mut known = HashMap::new();
        let mut started = false;
        let mut lifecycle = Vec::new();
        let mut history = Vec::new();
        for (i, line) in held.lines().filter(|s| !s.trim().is_empty()).enumerate() {
            let e: EventEnvelope = serde_json::from_str(line).map_err(|_| Reason::Held)?;
            checker.push(i + 1, &e);
            if let EventPayload::TaskLinked { task_id } = &e.payload {
                self.tasks.insert(task_id.clone());
            }
            match &e.payload {
                EventPayload::RunStarted { harness_id, .. } if harness_id == T3_DESKTOP => {
                    started = true;
                    lifecycle.push(line);
                }
                EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::RootRuntimeDeclared(_),
                }
                | EventPayload::TaskLinked { .. }
                | EventPayload::RunEnded { .. } => lifecycle.push(line),
                _ => (),
            }
            history.push(e.clone());
            known.insert(e.ingest_event_id.clone(), e);
        }
        if !started {
            return Err(Reason::Harness);
        }
        // A range with no launch metadata can extend a known thread only.
        if no_metadata {
            let Some(Fact::T3Run(gap)) = self
                .events
                .first()
                .and_then(agent_run_tracker::outcomes::fact)
            else {
                return Err(Reason::Segment);
            };
            let prior = known
                .values()
                .filter_map(agent_run_tracker::outcomes::fact)
                .any(|f| {
                    matches!(f, Fact::T3Run(r)
                    if r.root_thread == gap.root_thread && r.instance.is_some())
                });
            if !prior {
                return Err(Reason::Segment);
            }
        }
        let mut proposed = HashMap::new();
        for e in &mut self.events {
            if let Some(old) = known.get(&e.ingest_event_id) {
                e.recorded_at_ms = old.recorded_at_ms;
                if !e.same_record(old) {
                    return Err(Reason::Changed);
                }
            } else if let Some(old) = proposed.insert(&e.ingest_event_id, &*e) {
                if !matches!(e.payload, EventPayload::ExecutionEvidence { .. })
                    || e.payload != old.payload
                {
                    return Err(Reason::Changed);
                }
            } else {
                checker.push(0, e);
            }
            check_record(e)?;
            crate::check_public_redaction(e).map_err(|_| Reason::Redaction)?;
        }
        check_run(checker)?;
        let payloads: Vec<_> = self.events.iter().map(|e| &e.payload).collect();
        let key = serde_json::to_vec(&(
            "art-t3-timeline-v1",
            &target.repo,
            &target.month,
            &target.id,
            lifecycle,
            &self.turns,
            crate::content_digest(proof),
            &self.bindings,
            payloads,
        ))
        .map_err(|_| Reason::Projection)?;
        self.selection = format!("sel_{}", crate::bytes_digest(&key));
        self.backfill.finish(
            &history,
            self.events.iter(),
            &mut self.selection,
            receipts_only,
        )?;
        let new = self
            .events
            .iter()
            .filter(|e| !receipts_only && !known.contains_key(&e.ingest_event_id))
            .chain(&self.backfill.receipts);
        agent_run_tracker::attribution::preflight_append(
            &target.root,
            &target.repo,
            &target.id,
            &history,
            new,
        )
        .map_err(Reason::Rule)
    }
}

impl Input {
    pub(crate) fn execute(
        self,
        cli: &GlobalOpts,
        cwd: &Path,
        cfg: &UserConfig,
    ) -> Result<(), CliError> {
        // Configuration, Run lookup and storage errors may include private
        // paths or invalid IDs. Keep the structured evidence diagnostics.
        let pages = self.pages;
        self.execute_inner(cli, cwd, cfg).map_err(|e| match e {
            CliError::Validation(_) if pages => Reason::Held.error(cli),
            CliError::Runtime(_) if pages => diagnostic::read_error(cli),
            other => other,
        })
    }

    fn execute_inner(self, cli: &GlobalOpts, cwd: &Path, cfg: &UserConfig) -> Result<(), CliError> {
        let bounds = self.progress.bounds(cli)?;
        if !self.plan && (cli.repo.is_none() || cli.data_repo.is_none()) {
            return Err(Reason::Context.error(cli));
        }
        let mut seen = HashSet::new();
        if (!self.plan && self.run.is_empty())
            || (self.year_month.len() > 1 && self.year_month.len() != self.run.len())
            || self.run.iter().any(|r| !seen.insert(r))
        {
            return Err(Reason::Segment.error(cli));
        }
        let targets: Vec<_> = self
            .run
            .iter()
            .enumerate()
            .map(|(i, id)| {
                let month = self
                    .year_month
                    .get(i)
                    .or_else(|| self.year_month.first())
                    .cloned();
                let target = resolve_run_target(cwd, cfg, cli, id.clone(), month);
                if self.pages {
                    // Even typed target errors can quote private IDs and paths.
                    target.map_err(|error| diagnostic::page_target_error(error, cli))
                } else {
                    target
                }
            })
            .collect::<Result<_, _>>()?;
        let evidence_file = self
            .evidence_file
            .as_deref()
            .filter(|p| *p != Path::new("-"));
        let input = if let Some(path) = evidence_file {
            read(path, cli)?
        } else {
            let mut s = String::new();
            std::io::stdin()
                .take(8_388_609)
                .read_to_string(&mut s)
                .map_err(|_| Reason::Format.error(cli))?;
            if s.len() > 8_388_608 {
                return Err(Reason::Format.error(cli));
            }
            s
        };
        let (plan, files, proof) = if self.pages {
            let (plan, files) = pages::project(&input, self.source, targets.first(), cli)?;
            // Bind the selection to the normalized evidence. Overlap, page
            // ordering and ignored model labels cannot change the receipt.
            let proof = serde_json::to_string(&plan).map_err(|_| Reason::Projection.error(cli))?;
            (plan, files, proof)
        } else {
            let plan = serde_json::from_str(&input).map_err(|_| Reason::Format.error(cli))?;
            (plan, self.file, input)
        };
        if let Some(bounds) = bounds
            && (bounds.first == 0
                || bounds.last > i64::MAX as u64
                || !bounds.contains(checkpoint::Bounds {
                    first: plan.from_ordinal,
                    last: plan.to_ordinal,
                }))
        {
            return Err(checkpoint::error(cli, "checkpoint_scope_changed"));
        }
        let segments = plan.partition(&targets, &files, cli)?;
        if self.plan {
            pages::show_plan(&segments, cli);
            return Ok(());
        }
        let collect = |i: usize, held: &str| {
            Reader {
                receipts_only: self.receipts_only,
                checkpoint: bounds.is_some(),
                cli,
                held,
                target: &targets[i],
                plan: &segments[i],
            }
            .collect(&files, &proof)
        };
        let mut choices = vec![];
        let mut turns = vec![];
        let mut tasks = None;
        let mut claims = HashMap::new();
        // Each native snapshot must agree with the other segments in
        // both directions, including segments that have not been written.
        let planned = targets
            .iter()
            .enumerate()
            .map(|(i, target)| collect(i, &target.contents()?))
            .collect::<Result<Vec<_>, CliError>>()?;
        for (i, (target, checked)) in targets.iter().zip(&planned).enumerate() {
            if checked.tasks.is_empty()
                || tasks.get_or_insert_with(|| checked.tasks.clone()) != &checked.tasks
            {
                return Err(Reason::Task.error(cli));
            }
            let desktop: Vec<_> = checked
                .codex
                .iter()
                .map(|(range, diag)| (range.desktop(), diag))
                .collect();
            execution::check_timeline_claims(
                &target.root,
                &target.id,
                checked.events.iter(),
                &desktop,
                planned
                    .iter()
                    .enumerate()
                    .filter_map(|(j, other)| (i != j).then_some(other.events.as_slice())),
            )
            .map_err(|e| Reason::claim(e).error(cli))?;
            for claim in checked
                .events
                .iter()
                .flat_map(agent_run_tracker::identity::claims)
            {
                if claims.insert(claim.key(), i).is_some_and(|prev| prev != i) {
                    return Err(Reason::Claim.error(cli));
                }
            }
        }
        for checked in &planned {
            choices.push(&checked.selection);
            turns.extend(&checked.turns);
        }
        let mut selection = format!(
            "sel_{}",
            crate::bytes_digest(
                &serde_json::to_vec(&choices).map_err(|_| Reason::Projection.error(cli))?
            )
        );
        let checkpoint = if let Some(bounds) = bounds {
            let scope = checkpoint::Scope {
                adapter: checkpoint::Adapter::T3,
                source_id: crate::content_digest(&segments[0].thread.thread_id),
                task_ids: tasks.unwrap_or_default(),
                bounds,
            };
            let mut window = checkpoint::Window {
                segments: Vec::new(),
                sources: checkpoint::Sources::new(),
            };
            for ((p, checked), target) in segments.iter().zip(&planned).zip(&targets) {
                let range = checkpoint::Bounds {
                    first: p.from_ordinal,
                    last: p.to_ordinal,
                };
                window.sources.extend(checked.sources.clone());
                let gaps = checked.turns.iter().filter_map(checkpoint_gap).collect();
                let mut segment =
                    checkpoint::Segment::new(target, range, checked.primary.clone(), gaps);
                segment.auxiliary_sources.clone_from(&checked.auxiliary);
                window.segments.push(segment);
            }
            Some(checkpoint::Batch::review(
                cli,
                &targets[0],
                scope,
                window,
                files.clone(),
                &mut selection,
            )?)
        } else {
            None
        };
        let mut result = json!({"ok":true,"run_id":targets[0].id,"turns":turns,
            "dry_run":self.expect_selection.is_none(),"selection":selection});
        let reviews: Vec<_> = planned
            .iter()
            .zip(&targets)
            .filter_map(|(checked, target)| {
                checked
                    .backfill
                    .summary
                    .as_ref()
                    .map(|summary| json!({"run_id":target.id, "review":summary}))
            })
            .collect();
        if !reviews.is_empty() {
            result["backfill"] = json!(reviews);
        }
        if let Some(recovery) = checkpoint
            .as_ref()
            .and_then(checkpoint::Batch::recovery_summary)
        {
            result["checkpoint_recovery"] = recovery;
        }
        if self.pages {
            pages::describe(&segments, &mut result);
        }
        if let Some(expected) = self.expect_selection {
            if selection != expected {
                return Err(stale(cli));
            }
            let common = agent_run_tracker::config::current_git_dir(cwd)
                .ok()
                .and_then(|d| crate::common_git_dir(&d).ok());
            let mut written = 0;
            let mut duplicates = 0;
            // Every segment has passed read-only validation. Each file now
            // gets its own normal transaction, rechecked against its preview.
            for (i, target) in targets.iter().enumerate() {
                let data = crate::DataRepo::new(&target.root);
                let stats = target
                    .begin(&data)
                    .and_then(|txn| {
                        RunTarget::commit_with(
                            txn,
                            checkpoint.as_ref().map(|batch| (batch, i)),
                            |txn| {
                                if checkpoint.is_none() {
                                    checkpoint::guard(target, txn.contents(), cli)?;
                                }
                                if !crate::run_has_ended(txn.contents())
                                    && let Some(dir) = &common
                                    && crate::deferred::exists(dir, &target.id)
                                        .map_err(CliError::Validation)?
                                {
                                    return Err(Reason::Deferred.error(cli));
                                }
                                if let Some(path) = evidence_file
                                    && read(path, cli)? != proof
                                {
                                    return Err(stale(cli));
                                }
                                let mut locked = collect(i, txn.contents())?;
                                execution::check_other_claims(
                                    &target.root,
                                    &target.id,
                                    locked.events.iter(),
                                )
                                .map_err(|e| Reason::claim(e).error(cli))?;
                                if &locked.selection != choices[i]
                                    || locked.sources != planned[i].sources
                                    || locked.primary != planned[i].primary
                                    || locked.auxiliary != planned[i].auxiliary
                                {
                                    return Err(stale(cli));
                                }
                                for (range, diag) in &locked.codex {
                                    if let Some(anchor) = &diag.source_anchor {
                                        let others = txn.records_with_anchor(
                                            agent_run_tracker::identity::CODEX_DESKTOP,
                                            anchor,
                                        )?;
                                        for other in others {
                                            diag.check_other_desktop_usage(
                                                &range.desktop(),
                                                &other,
                                            )
                                            .map_err(|_| Reason::Overlap.error(cli))?;
                                        }
                                    }
                                }
                                // Preserve all native claims for the timeline and
                                // cross-Run checks above, even in receipts-only mode.
                                if self.receipts_only {
                                    return Ok(Cow::Owned(locked.backfill.receipts));
                                }
                                locked.events.extend(locked.backfill.receipts);
                                Ok(Cow::Owned(locked.events))
                            },
                            || Ok(()),
                            || {},
                        )
                    })
                    .map_err(|e| {
                        let err = diagnostic::write_error(e, cli);
                        let err = if self.pages {
                            diagnostic::page_write_error(err, cli)
                        } else {
                            err
                        };
                        // A failed checkpoint confirmation can follow a
                        // durable append on this target too.
                        err.target_failure(i, targets.len(), written, duplicates)
                    })?;
                written += stats.written;
                duplicates += stats.skipped_duplicates;
            }
            result["events_written"] = json!(written);
            result["events_skipped_duplicate"] = json!(duplicates);
        }
        if cli.json {
            println!("{result}");
        } else if !cli.quiet {
            if self.pages {
                pages::print_summary(&result, cli);
            }
            cli.lang.field("host-observation", 18, &result["turns"]);
            if let Some(review) = result.get("backfill") {
                cli.lang.field("host-backfill", 18, review);
            }
            if let Some(recovery) = result.get("checkpoint_recovery") {
                cli.lang.field("checkpoint-recovery", 18, recovery);
            }
            cli.lang.field("selection", 18, &result["selection"]);
            if let Some(written) = result["events_written"].as_u64() {
                cli.lang.field("host-written", 18, written);
            }
        }
        Ok(())
    }
}

fn checkpoint_gap(turn: &Value) -> Option<checkpoint::Gap> {
    // A poll which returned "running" is resolved. Only the still-open
    // execution or a genuinely unresolved result keeps the launch pending.
    let tools = &turn["native_tools"];
    let pending_tools = tools["pending"].as_u64().unwrap_or_default();
    let reason = if turn["coverage"] == "missing" {
        "missing_t3_turn"
    } else if turn["runtime_id"] != CODEX {
        "checkpoint_unsupported"
    } else if turn["coverage"] != "turn" {
        "partial_t3_turn"
    } else if pending_tools != 0
        || tools["unknown"].as_u64().unwrap_or_default() != 0
        || tools["conflicts"].as_u64().unwrap_or_default() != 0
    {
        "pending_tool_result"
    } else if turn["gap_reasons"]
        .as_array()
        .is_some_and(|gaps| gaps.iter().any(|g| g != "missing_request_latency"))
    {
        "incomplete_usage"
    } else {
        return None;
    };
    Some(checkpoint::Gap {
        ordinal: turn["ordinal"].as_u64().expect("turn ordinal"),
        reason: reason.to_owned(),
        pending_tools,
    })
}

#[test]
fn checkpoint_returned_polls_do_not_mask_missing_or_uncertain_results() {
    for reason in ["pending", "unknown", "conflicts"] {
        let mut turn = json!({"ordinal":1, "runtime_id":CODEX, "coverage":"turn",
            "native_tools":{"attempts":3, "confirmed":1, "nonterminal_polls":1,
                "pending":0, "unknown":0, "conflicts":0}});
        turn["native_tools"][reason] = json!(1);
        let gap = checkpoint_gap(&turn).unwrap();
        assert_eq!(gap.reason, "pending_tool_result");
        assert_eq!(gap.pending_tools, u64::from(reason == "pending"));
    }
}
