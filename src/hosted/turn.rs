//! Join one explicitly selected T3 Run to a root Codex turn via a native
//! activity item. No prompt, output, command, clock or directory matching.
use super::{Launch, Reason, Witness, usable};
use agent_run_tracker::{
    execution::CODEX,
    identity::{PublicAnchor, T3_DESKTOP},
    observations,
    schema::{EventEnvelope, EventPayload, ExecutionFact, NormalizedUsage},
    usage::{self, Bounds, Semantics},
};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::collections::{HashMap, HashSet};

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
    item: Option<NativeItem>,
}

#[derive(Deserialize)]
struct NativeItem {
    #[serde(rename = "type")]
    kind: String,
    id: Option<String>,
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

enum Record {
    Lifecycle(u64, Event),
    Usage(u64, Response),
    Compaction(u64, Compacted),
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

// Newer 0.x builds can supply the same numbered root records. This
// grants no model, process, fork or Code Mode evidence by itself.
fn numbered_version(v: &str) -> bool {
    let mut fields = v.split('.');
    let valid = |s: &str| s.parse::<u32>().ok().filter(|n| n.to_string() == s);
    fields.next() == Some("0")
        && fields.next().and_then(valid).is_some_and(|n| n >= 180)
        && fields.next().and_then(valid).is_some()
        && fields.next().is_none()
}

impl Activity {
    pub(super) fn ordinal(&self) -> u64 {
        self.run.ordinal
    }

    pub(super) fn anchor(&self) -> Result<(&str, &str), Reason> {
        let host = &self.thread.thread_id;
        let run = &self.run;
        if self.schema_version != 4
            || !usable(host)
            || !usable(&run.provider_instance_id)
            || run.ordinal == 0
            || run.run_id != format!("run:thread:{host}:ordinal:{}", run.ordinal)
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
        if !id.strip_prefix(prefix).is_some_and(|s| {
            s.len() >= 16
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        }) {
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
        let (id, kind) = self.anchor()?;
        if !self.complete() && finalize {
            return Err(Reason::Turn);
        }
        let mut header = None;
        let mut found = None;
        let mut records = vec![];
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
                    header = Some(h.id);
                }
                "session_meta" => return Err(Reason::History),
                _ if header.is_none() => return Err(Reason::Session),
                "event_msg" => {
                    let event: Event = decode(&row)?;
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
                    }
                }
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
        let mut other_open: Option<String> = None;
        let mut outside = HashSet::new();
        let mut compactions = Vec::new();
        for record in records {
            match record {
                Record::Lifecycle(n, e) => {
                    let same = e.turn_id.as_ref() == Some(&turn);
                    if active && !same {
                        return Err(Reason::Turn);
                    }
                    if !same {
                        // A neighboring turn must have closed before this one began.
                        if start.is_none() {
                            match e.kind.as_str() {
                                "task_started" if other_open.is_none() => {
                                    other_open = Some(e.turn_id.ok_or(Reason::Turn)?);
                                }
                                "task_complete" | "turn_aborted"
                                    if other_open.is_some() && other_open == e.turn_id =>
                                {
                                    other_open = None
                                }
                                "task_started" | "task_complete" | "turn_aborted" => {
                                    return Err(Reason::Turn);
                                }
                                _ => (),
                            }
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
                                && other_open.is_none()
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
                        "item_completed" if active && e.thread_id.as_ref() == Some(&thread) => {}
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
                    if active != (r.turn_id == turn) {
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
        if gaps.iter().any(|n| *n > from && *n <= to) {
            return Err(Reason::Position);
        }
        compactions.sort();
        compactions.dedup();
        Ok(Launch {
            turn: Some(Verified {
                host_run: PublicAnchor::derive("art-t3-run-v1", &self.run.run_id),
                native_turn: PublicAnchor::derive(
                    "art-codex-turn-v1",
                    &serde_json::to_string(&(&thread, &turn)).expect("native identity"),
                ),
                compactions,
            }),
            schema_version: 4,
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
