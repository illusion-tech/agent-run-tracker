//! Join one explicitly selected T3 Run to a root Codex turn via a native
//! activity item. No prompt, output, command, clock or directory matching.
use super::{Launch, Reason, Witness, uri::launch_id, usable};
use agent_run_tracker::{
    execution::CODEX,
    identity::{PublicAnchor, T3_DESKTOP},
    observations,
    schema::{EventEnvelope, EventPayload, ExecutionFact, NormalizedUsage, ToolStatus},
    usage::{self, Bounds, Semantics},
};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::{HashMap, HashSet};

mod commands;

/// Only the observed lower bounds of the requests in this selection.
/// No extra charge for cache hits, reasoning or a compaction marker.
pub(super) fn observed<'a>(
    records: &'a [EventEnvelope],
    facts: &'a [EventEnvelope],
    held: impl Iterator<Item = &'a EventEnvelope>,
) -> Result<(NormalizedUsage, bool), Reason> {
    let mut receipts = HashMap::<_, Vec<_>>::new();
    let mut complete = true;
    let mut subjects = HashMap::new();
    let mut updates = HashMap::<_, Vec<_>>::new();
    for event in records.iter().chain(facts) {
        if let EventPayload::ExecutionEvidence {
            fact: ExecutionFact::HostedMember(m),
        } = &event.payload
        {
            subjects.insert(&m.record_id, m.subject());
        }
    }
    for event in held.chain(records).chain(facts) {
        if let EventPayload::ExecutionEvidence {
            fact: ExecutionFact::OpenaiResponse(r),
        } = &event.payload
        {
            receipts
                .entry(r.subject.clone())
                .or_default()
                .push(usage::fields(&r.usage()));
        }
        if let EventPayload::ExecutionEvidence {
            fact: ExecutionFact::PlannerUsage(u),
        } = &event.payload
        {
            updates
                .entry(u.subject.clone())
                .or_default()
                .push((**u).clone());
        }
    }
    let mut sum: usage::Fields = [None; usage::FIELDS];
    for e in records {
        if matches!(e.payload, EventPayload::ExecutionEvidence { .. }) {
            continue;
        }
        let EventPayload::RequestCompleted {
            usage,
            observed_usage,
            provenance,
            ..
        } = &e.payload
        else {
            return Err(Reason::Native);
        };
        let semantics = Semantics::of(&provenance.source);
        let mut amount = Bounds::disclosed(usage);
        if let Some(lower) = observed_usage {
            amount = amount.at_least(&Bounds::disclosed(lower));
        }
        let rows = subjects
            .get(&e.ingest_event_id)
            .and_then(|s| updates.remove(s))
            .unwrap_or_default();
        let provider = subjects
            .get(&e.ingest_event_id)
            .and_then(|s| receipts.remove(s))
            .unwrap_or_default();
        let (amount, _) = observations::planner::reconcile(amount, rows, provider, semantics);
        complete &= amount.exact[usage::INPUT].is_some() && amount.exact[usage::OUTPUT].is_some();
        for (field, n) in sum.iter_mut().zip(amount.lower) {
            if let Some(v) = n {
                *field = Some(
                    field
                        .unwrap_or_default()
                        .checked_add(v)
                        .ok_or(Reason::Native)?,
                );
            }
        }
    }
    Ok((usage::usage_of(sum), complete))
}

#[derive(PartialEq)]
pub(super) struct Verified {
    pub host_run: PublicAnchor,
    pub native_turn: PublicAnchor,
    pub compactions: Vec<PublicAnchor>,
    pub commands: Vec<(u64, ToolStatus)>,
    pub unlinked_commands: Vec<String>,
}

/// Local command activities of already verified launches, indexed by the
/// native thread and root proved by each launch's own T3 anchor.
pub(super) type CommandOwners = HashMap<PublicAnchor, HashSet<String>>;

fn native_turn(thread: &str, turn: &str) -> PublicAnchor {
    PublicAnchor::derive(
        "art-codex-turn-v1",
        &serde_json::to_string(&(thread, turn)).expect("native identity"),
    )
}

#[derive(Deserialize)]
struct Compacted {
    compaction_response_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Activity {
    schema_version: u32,
    run_id: String,
    thread: Thread,
    run: Run,
    item: super::timeline::Item,
    #[serde(skip)]
    pub(super) command_items: HashSet<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Thread {
    thread_id: String,
    active_run_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Run {
    run_id: String,
    ordinal: u64,
    provider_instance_id: String,
    status: String,
}

#[derive(Deserialize)]
struct Line<'a> {
    ordinal: u64,
    #[serde(rename = "type")]
    kind: String,
    #[serde(borrow)]
    payload: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Header {
    id: String,
    session_id: String,
    cli_version: String,
    source: String,
    thread_source: String,
}

#[derive(Deserialize)]
struct Event {
    #[serde(rename = "type")]
    kind: String,
    turn_id: Option<String>,
    root_turn_id: Option<String>,
    thread_id: Option<String>,
    session_id: Option<String>,
    item: Option<commands::NativeItem>,
}

#[derive(Deserialize)]
struct Response {
    turn_id: String,
    root_turn_id: String,
    thread_id: String,
    session_id: String,
    response_id: String,
}

fn decode<T: serde::de::DeserializeOwned>(row: &Line<'_>) -> Result<T, Reason> {
    serde_json::from_str(row.payload.ok_or(Reason::Native)?.get()).map_err(|_| Reason::Native)
}

#[derive(Deserialize)]
struct TurnRef {
    turn_id: Option<String>,
    root_turn_id: Option<String>,
}

enum Record {
    Reference(TurnRef),
    Lifecycle(u64, Event),
    Usage(u64, Response),
    Compaction(u64, Compacted),
}

/// Only a distinct root that closes before the selected turn can isolate
/// an earlier missing terminal. The selected start cannot do this itself.
#[derive(Default)]
struct PriorTurns {
    open: Option<PriorRoot>,
    interrupted: HashSet<String>,
    closed: HashMap<String, (u64, u64)>,
}

struct PriorRoot {
    id: String,
    start: u64,
    verified: bool,
    // Set only when this start followed another start without a terminal.
    restart_at: Option<u64>,
}

impl PriorTurns {
    fn observe(&mut self, n: u64, event: Event, thread: &str, gaps: &[u64]) -> Result<(), Reason> {
        let verified = event.turn_id.as_deref().is_some_and(usable)
            && event.root_turn_id == event.turn_id
            && event.thread_id.as_deref().is_none_or(|id| id == thread);
        match event.kind.as_str() {
            "task_started" => {
                let id = event.turn_id.ok_or(Reason::Turn)?;
                let restart_at = if let Some(old) = self.open.take() {
                    if old.id == id || !old.verified || !verified {
                        return Err(Reason::Turn);
                    }
                    self.interrupted.insert(old.id);
                    Some(n)
                } else {
                    None
                };
                self.open = Some(PriorRoot {
                    id,
                    start: n,
                    verified,
                    restart_at,
                });
            }
            "task_complete" | "turn_aborted" => {
                let open = self.open.take().ok_or(Reason::Turn)?;
                if event.turn_id.as_ref() != Some(&open.id)
                    || open
                        .restart_at
                        .is_some_and(|from| !open.verified || !verified || has_gap(gaps, from, n))
                {
                    return Err(Reason::Turn);
                }
                if event.kind == "task_complete"
                    && open.verified
                    && verified
                    && !has_gap(gaps, open.start, n)
                {
                    self.closed.insert(open.id, (open.start, n));
                }
            }
            _ => {}
        }
        Ok(())
    }

    // Keep checking the interrupted IDs through the end of the snapshot.
    fn check_interrupted(&self, record: &Record) -> Result<(), Reason> {
        let (turn, root) = match record {
            Record::Reference(r) => (r.turn_id.as_ref(), r.root_turn_id.as_ref()),
            Record::Lifecycle(_, e) => (e.turn_id.as_ref(), e.root_turn_id.as_ref()),
            Record::Usage(_, r) => (Some(&r.turn_id), Some(&r.root_turn_id)),
            Record::Compaction(..) => return Ok(()),
        };
        if turn.is_some_and(|id| self.interrupted.contains(id))
            || root.is_some_and(|id| self.interrupted.contains(id))
        {
            return Err(Reason::Turn);
        }
        Ok(())
    }

    fn check_open(&mut self, record: &Record, thread: &str) {
        // Ordinary closed history still needs only paired boundaries. Require
        // consistent items and usage on both sides of a missing terminal.
        if let Some(open) = &mut self.open {
            open.verified &= match record {
                Record::Lifecycle(_, e) if e.kind == "item_completed" => {
                    e.turn_id.as_ref() == Some(&open.id)
                        && e.root_turn_id.as_ref().is_none_or(|id| id == &open.id)
                        && e.thread_id.as_deref() == Some(thread)
                }
                Record::Usage(_, r) => {
                    r.turn_id == open.id
                        && r.root_turn_id == open.id
                        && r.thread_id == thread
                        && r.session_id == thread
                }
                _ => true,
            };
        }
    }

    fn closed_window(&self, owner: &str, active: bool) -> Option<(u64, u64)> {
        if !active && self.open.as_ref().is_none_or(|open| open.id == owner) {
            return None;
        }
        self.closed.get(owner).copied()
    }
}

fn has_gap(gaps: &[u64], from: u64, to: u64) -> bool {
    gaps.get(gaps.partition_point(|&n| n <= from))
        .is_some_and(|&n| n <= to)
}

/// Group launches by session. Resolution still checks the full header,
/// selected item and each response.
pub(super) fn session(raw: &str) -> Result<String, Reason> {
    let text = raw
        .trim_start_matches('\u{feff}')
        .trim_start()
        .lines()
        .next()
        .ok_or(Reason::Native)?;
    let row: Line<'_> = serde_json::from_str(text).map_err(|_| Reason::Native)?;
    if row.kind != "session_meta" || row.ordinal != 0 {
        return Err(Reason::Session);
    }
    let h: Header = decode(&row)?;
    if h.id != h.session_id || !usable(&h.id) {
        return Err(Reason::Session);
    }
    Ok(h.id)
}

pub(crate) const SCHEMA_VERSION: u32 = 4;
pub(crate) const NUMBERED_VERSIONS: &str = ">=0.180.0,<1.0.0";

// Newer 0.x builds can supply the same numbered root records. This
// grants no model, process, fork or Code Mode evidence by itself.
pub(crate) fn numbered_version(v: &str) -> bool {
    let mut fields = v.split('.');
    let valid = |s: &str| s.parse::<u32>().ok().filter(|n| n.to_string() == s);
    fields.next() == Some("0")
        && fields.next().and_then(valid).is_some_and(|n| n >= 180)
        && fields.next().and_then(valid).is_some()
        && fields.next().is_none()
}

fn native_id(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|s| {
        s.len() >= 16
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    })
}

impl Activity {
    pub(super) fn ordinal(&self) -> u64 {
        self.run.ordinal
    }

    pub(super) fn anchor(&self) -> Result<(&str, &str), Reason> {
        let host = &self.thread.thread_id;
        let run = &self.run;
        if self.schema_version != SCHEMA_VERSION
            || !usable(host)
            || !usable(&run.provider_instance_id)
            || run.ordinal == 0
            || run.run_id != launch_id(host, run.ordinal)
            || self.item.run_id != run.run_id
            || self
                .item
                .visibility
                .as_deref()
                .is_some_and(|v| v != "local")
            || !matches!(
                run.status.as_str(),
                "completed" | "running" | "cancelled" | "failed" | "interrupted"
            )
            || (run.status == "running")
                != (self.thread.active_run_id.as_ref() == Some(&run.run_id))
        {
            return Err(Reason::Activity);
        }
        // The single-turn format has no delegation evidence.
        if host.starts_with(super::DELEGATED_THREAD_PREFIX) {
            return Err(Reason::Delegation);
        }
        let id = self
            .item
            .item_id
            .strip_prefix("turn-item:provider:codex:native-item:")
            .filter(|id| usable(id))
            .ok_or(Reason::Activity)?;
        let (prefix, kind) = match self.item.kind.as_str() {
            "assistant_message" => ("msg_", "AgentMessage"),
            "command_execution" => ("exec-", "CommandExecution"),
            "dynamic_tool" => ("exec-", "McpToolCall"),
            _ => return Err(Reason::Activity),
        };
        if !native_id(id, prefix) {
            return Err(Reason::Activity);
        }
        Ok((id, kind))
    }

    pub(super) fn complete(&self) -> bool {
        self.run.status == "completed"
    }

    pub(super) fn running(&self) -> bool {
        self.run.status == "running"
    }

    pub(super) fn resolve(&self, raw: &str, finalize: bool) -> Result<Launch, Reason> {
        self.resolve_with_owners(raw, finalize, &CommandOwners::new())
    }

    pub(super) fn resolve_with_owners(
        &self,
        raw: &str,
        finalize: bool,
        owners: &CommandOwners,
    ) -> Result<Launch, Reason> {
        let (id, kind) = self.anchor()?;
        if !self.complete() && finalize {
            return Err(Reason::Turn);
        }
        let mut header = None;
        let mut found = None;
        let mut records = vec![];
        let mut commands = commands::Index::default();
        let mut last = None;
        let mut gaps = vec![];
        for line in raw.split_inclusive('\n') {
            let text = line.trim_start_matches('\u{feff}').trim();
            if text.is_empty() {
                continue;
            }
            let row: Line<'_> = match serde_json::from_str(text) {
                Ok(row) => row,
                // The ordinary reader independently checks the incomplete tail.
                Err(e) if !finalize && e.is_eof() && !line.ends_with('\n') => break,
                Err(_) => return Err(Reason::Native),
            };
            let n = row.ordinal;
            if last.is_some_and(|prev| n <= prev) {
                return Err(Reason::Position);
            }
            if last.is_some_and(|prev| n != prev + 1) {
                gaps.push(n);
            }
            last = Some(n);
            match row.kind.as_str() {
                "session_meta" if header.is_none() && n == 0 => {
                    let h: Header = decode(&row)?;
                    if !numbered_version(&h.cli_version)
                        || h.source != "vscode"
                        || h.thread_source != "user"
                    {
                        return Err(Reason::Version);
                    }
                    if h.session_id != h.id || !usable(&h.id) {
                        return Err(Reason::Session);
                    }
                    commands.code_mode = h.cli_version == "0.180.0";
                    header = Some(h.id);
                }
                "session_meta" => return Err(Reason::History),
                _ if header.is_none() => return Err(Reason::Session),
                "event_msg" => {
                    let event: Event = decode(&row)?;
                    commands.observe(&event);
                    if let Some(item) = &event.item
                        && item.id.as_deref() == Some(id)
                    {
                        if event.kind != "item_completed"
                            || item.kind != kind
                            || event.thread_id != header
                            || found.is_some()
                        {
                            return Err(Reason::Activity);
                        }
                        let turn = event
                            .turn_id
                            .as_ref()
                            .filter(|s| usable(s))
                            .ok_or(Reason::Turn)?;
                        found = Some((n, turn.clone()));
                    }
                    if matches!(
                        event.kind.as_str(),
                        "task_started" | "task_complete" | "turn_aborted" | "item_completed"
                    ) {
                        records.push(Record::Lifecycle(n, event));
                    } else if event.turn_id.is_some() || event.root_turn_id.is_some() {
                        records.push(Record::Reference(TurnRef {
                            turn_id: event.turn_id,
                            root_turn_id: event.root_turn_id,
                        }));
                    }
                }
                "response_item" => commands.response(n, decode(&row)?),
                "turn_context" => records.push(Record::Reference(decode(&row)?)),
                "token_usage_record" => records.push(Record::Usage(n, decode(&row)?)),
                "compacted" => records.push(Record::Compaction(n, decode(&row)?)),
                _ => {}
            }
        }
        let thread = header.ok_or(Reason::Session)?;
        let (point, turn) = found.ok_or(Reason::Activity)?;
        let mut start = None;
        let mut end = None;
        let mut requests = Vec::new();
        let mut responses = HashSet::new();
        let mut active = false;
        let mut prior = PriorTurns::default();
        let mut outside = HashSet::new();
        let mut compactions = Vec::new();
        let mut results = Vec::new();
        let mut unlinked_commands = Vec::new();
        for record in records {
            prior.check_interrupted(&record)?;
            // Attribute a delayed result before checking the integrity of the
            // root that happened to be open when it was written. This applies
            // equally to the selected turn and to intervening history.
            if let Record::Lifecycle(n, e) = &record
                && e.kind == "item_completed"
                && e.turn_id.as_ref() != Some(&turn)
            {
                if e.root_turn_id.as_ref() == Some(&turn)
                    || commands.claims(e, start, end)
                    || e.item
                        .as_ref()
                        .and_then(|i| i.id.as_ref())
                        .is_some_and(|id| self.command_items.contains(id))
                {
                    return Err(Reason::Turn);
                }
                if let Some(owner) = e.turn_id.as_deref()
                    && let Some((from, to)) = prior.closed_window(owner, active)
                {
                    if has_gap(&gaps, to, *n) {
                        return Err(Reason::Turn);
                    }
                    if commands
                        .verify(
                            e,
                            &thread,
                            owner,
                            from,
                            to,
                            owners.get(&native_turn(&thread, owner)),
                        )?
                        .is_some()
                    {
                        continue;
                    }
                    // An out-of-range launch may have no local activity here.
                    // Let check_open disqualify the receiving root as proof.
                    // An active selection still rejects the foreign item below.
                }
            }
            prior.check_open(&record, &thread);
            match record {
                Record::Reference(_) => {}
                Record::Lifecycle(n, e) => {
                    let same = e.turn_id.as_ref() == Some(&turn);
                    if !same {
                        if active {
                            return Err(Reason::Turn);
                        }
                        if start.is_none() {
                            prior.observe(n, e, &thread, &gaps)?;
                        }
                        continue;
                    }
                    if e.thread_id.as_ref().is_some_and(|t| t != &thread)
                        || e.root_turn_id.as_ref().is_some_and(|t| t != &turn)
                    {
                        return Err(Reason::Turn);
                    }
                    match e.kind.as_str() {
                        "task_started"
                            if start.is_none()
                                && prior.open.is_none()
                                && e.root_turn_id.as_ref() == Some(&turn) =>
                        {
                            start = Some(n);
                            active = true;
                        }
                        "task_complete" if active && e.root_turn_id.as_ref() == Some(&turn) => {
                            end = Some(n);
                            active = false;
                        }
                        "turn_aborted"
                            if active
                                && !self.complete()
                                && !self.running()
                                && e.root_turn_id.as_ref() == Some(&turn) =>
                        {
                            end = Some(n);
                            active = false;
                        }
                        "item_completed" if e.thread_id.as_ref() == Some(&thread) => {
                            // A local item can anchor an active turn without a tool record.
                            // Beyond task_complete only a verified result is admissible.
                            let from = start.ok_or(Reason::Turn)?;
                            let bound = match end {
                                None if !commands.claims(&e, start, None) => continue,
                                None => n,
                                // A hole could conceal a competing call or result.
                                Some(to) if self.complete() && !has_gap(&gaps, to, n) => to,
                                Some(_) => return Err(Reason::Turn),
                            };
                            match commands
                                .verify(
                                    &e,
                                    &thread,
                                    &turn,
                                    from,
                                    bound,
                                    end.map(|_| &self.command_items),
                                )?
                                .ok_or(Reason::Turn)?
                            {
                                commands::Join::Call(ordinal, status) => {
                                    if !self.running() || ordinal <= point {
                                        results.push((ordinal, status));
                                    }
                                }
                                commands::Join::Activity(digest) => unlinked_commands.push(digest),
                            }
                        }
                        _ => return Err(Reason::Turn),
                    }
                }
                Record::Compaction(n, c) => {
                    if active
                        && (!self.running() || n <= point)
                        && let Some(id) =
                            c.compaction_response_id.filter(|id| !id.trim().is_empty())
                    {
                        compactions.push(observations::codex_response(&thread, &id));
                    }
                }
                Record::Usage(n, r) => {
                    if active != (r.turn_id == turn) || active != (r.root_turn_id == turn) {
                        return Err(Reason::Turn);
                    }
                    if !active {
                        outside.insert(r.response_id);
                        continue;
                    }
                    if r.root_turn_id != turn || r.session_id != thread || r.thread_id != thread {
                        return Err(Reason::Turn);
                    }
                    if !usable(&r.response_id) {
                        return Err(Reason::Response);
                    }
                    if responses.insert(r.response_id.clone()) && (!self.running() || n <= point) {
                        requests.push(Witness {
                            position: n,
                            response_id: Some(r.response_id),
                            created_at_ms: None,
                            usage_revision: None,
                        });
                    }
                }
            }
        }
        if !responses.is_disjoint(&outside) {
            return Err(Reason::Response);
        }
        let from = start.ok_or(Reason::Turn)?;
        let to = match (self.running(), end) {
            (true, None) => point,
            // A disconnected host may leave no native terminal record.
            // Keep only the contiguous observed prefix of this root turn.
            (false, None) if !self.complete() && active => last.ok_or(Reason::Turn)?,
            (false, Some(n)) => n,
            _ => return Err(Reason::Turn),
        };
        if point < from || point > to || requests.is_empty() {
            return Err(Reason::Count);
        }
        if has_gap(&gaps, from, to) {
            return Err(Reason::Position);
        }
        compactions.sort();
        compactions.dedup();
        Ok(Launch {
            turn: Some(Verified {
                host_run: PublicAnchor::derive("art-t3-run-v1", &self.run.run_id),
                native_turn: native_turn(&thread, &turn),
                compactions,
                commands: results,
                unlinked_commands,
            }),
            schema_version: SCHEMA_VERSION,
            run_id: self.run_id.clone(),
            harness_id: T3_DESKTOP.into(),
            runtime_id: CODEX.into(),
            instance_id: self.run.provider_instance_id.clone(),
            agent_ref: "root".into(),
            host_thread_id: self.thread.thread_id.clone(),
            session_id: thread.clone(),
            thread_id: Some(thread),
            from,
            to,
            requests,
            root_host_thread_id: None,
            delegation: None,
            native_delegation: None,
            history: None,
            ordered_tool_results: false,
        })
    }
}
