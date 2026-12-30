//! Coverage proofs: what one import of a transcript file proves about the
//! range it selected, by file, in counts and digests only. A report reads
//! them to decide whether the transcript holds every Agent work call of a
//! Run (`docs/sources/claude_code_transcript.md`, coverage proof).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::Value;

use super::{
    CompactionLog, Held, Message, Tool, TranscriptFilter, compact, content, engine, timestamp,
};
use crate::identity::{PublicAnchor, RecordKey, TranscriptRecord};
use crate::schema::{
    CoverageProof, EarlierCall, EventEnvelope, EventPayload, NormalizedUsage,
    format_engine_version, public_coverage_digest,
};

/// Which file of a session an import read, judged from its records.
enum Role<'a> {
    Main,
    Subagent(&'a str),
    Compaction,
}

fn role<'a>(records: &[&'a Value], compaction: bool) -> Role<'a> {
    if compaction {
        return Role::Compaction;
    }
    let mut agent = None;
    for record in records {
        if !matches!(
            record.get("type").and_then(Value::as_str),
            Some("user" | "assistant")
        ) {
            continue;
        }
        let id = record
            .get("agentId")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty());
        match (sidechain(record), id, agent) {
            (true, Some(id), None) => agent = Some(id),
            (true, Some(id), Some(known)) if id == known => {}
            _ => return Role::Main,
        }
    }
    agent.map_or(Role::Main, Role::Subagent)
}

/// What the file and the import's selection hold, for the proofs.
pub(super) struct Input<'a, 'r> {
    pub records: &'r [&'a Value],
    pub anchors: &'r HashMap<String, PublicAnchor>,
    pub filter: &'r TranscriptFilter,
    pub messages: &'r BTreeMap<String, Message>,
    pub tools: &'r HashMap<String, Tool>,
    /// The selected messages.
    pub selected: &'r HashSet<&'r str>,
    /// The records the import publishes.
    pub published: &'r [(usize, EventEnvelope)],
    /// The requests the import leaves pending, by session; `None` for those
    /// that name none, which count for every session.
    pub pending: &'r BTreeMap<Option<PublicAnchor>, u64>,
    /// For each session of a compaction log, the segment roots of the
    /// answered calls published, once per call, and the `cal_` digests of
    /// the calls published.
    pub compactions: Option<(&'r compact::BySession, &'r compact::BySession)>,
    /// Whether a request of the file starts after the selection's upper
    /// bound.
    pub requests_after: bool,
    /// What the import knows of a session's compaction log.
    pub compaction_log: &'r dyn Fn(&str) -> CompactionLog,
    /// What the Run's proofs already state.
    pub held: &'r Held,
}

/// The harness's own tool that hands a subagent's result back, which the
/// launch leaves out of `totalToolUseCount`. The reply that calls it is the
/// final reply of a launch.
const HANDBACK_TOOL: &str = "SubagentHandback";

/// The tools that launch a subagent from the main chain.
const LAUNCH_TOOLS: &[&str] = &["Agent", "Task"];

fn sidechain(record: &Value) -> bool {
    record.get("isSidechain").and_then(Value::as_bool) == Some(true)
}

pub(super) fn is_boundary(record: &Value) -> bool {
    record.get("type").and_then(Value::as_str) == Some("system")
        && record.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
        && !sidechain(record)
}

/// A record that starts a segment of the main chain: the first prompt, or
/// a compaction boundary. Both have a null `parentUuid`.
pub(super) fn is_root(record: &Value) -> bool {
    matches!(record.get("parentUuid"), Some(Value::Null))
        && !sidechain(record)
        && (record.get("type").and_then(Value::as_str) == Some("user") || is_boundary(record))
}

/// The `gen_` digest of a launch: the subagent's ID and the launch's place
/// among its launches, from 1.
fn launch_digest(agent: &str, launch: u64) -> String {
    public_coverage_digest("gen_", &format!("{agent}\0{launch}"))
}

/// The `fin_` digest of a launch's end: the subagent, the launch's place,
/// the usage of its final reply and the number of tool calls up to it. The
/// launch reports them in the parent's file; the subagent's own file states
/// them at its handbacks.
fn final_digest(agent: &str, launch: u64, usage: [u64; 4], tools: u64) -> String {
    let [input, cache_write, cache_read, output] = usage;
    public_coverage_digest(
        "fin_",
        &format!("{agent}\0{launch}\0{input}\0{cache_write}\0{cache_read}\0{output}\0{tools}"),
    )
}

/// The four counts of a launch's `usage`, as the API reports them.
fn launch_usage(usage: &Value) -> Option<[u64; 4]> {
    let count = |key: &str| usage.get(key).and_then(Value::as_u64);
    Some([
        count("input_tokens")?,
        count("cache_creation_input_tokens")?,
        count("cache_read_input_tokens")?,
        count("output_tokens")?,
    ])
}

/// The same four counts of a message's last terminal record.
fn message_usage(usage: &NormalizedUsage) -> Option<[u64; 4]> {
    Some([
        usage.uncached_input_tokens?,
        usage.cache_write_input_tokens?,
        usage.cache_read_input_tokens?,
        usage.output_tokens?,
    ])
}

/// What the import publishes for one session.
#[derive(Default)]
struct Published {
    /// The `req_` digests of the request records' identities.
    requests: BTreeSet<String>,
    attempts: u64,
    messages: HashSet<String>,
}

fn published_by_session(input: &Input<'_, '_>) -> HashMap<String, Published> {
    let mut out: HashMap<String, Published> = HashMap::new();
    for (_, event) in input.published {
        let EventPayload::RequestCompleted { provenance, .. } = &event.payload else {
            continue;
        };
        let Some(anchor) = &provenance.source_anchor else {
            continue;
        };
        let entry = out.entry(anchor.clone()).or_default();
        entry
            .requests
            .insert(public_coverage_digest("req_", &event.ingest_event_id));
        match RecordKey::decode(&event.ingest_event_id) {
            Ok(RecordKey::ClaudeTranscript(TranscriptRecord::Attempt(_))) => entry.attempts += 1,
            Ok(RecordKey::ClaudeTranscript(TranscriptRecord::Message(id))) => {
                entry.messages.insert(id);
            }
            _ => {}
        }
    }
    out
}

/// One proof for each session the file names, by the file's role.
///
/// # Errors
/// As the range selection: a selected unit without a start time.
pub(super) fn proofs(input: &Input<'_, '_>) -> Result<Vec<(PublicAnchor, CoverageProof)>, String> {
    let (since_ms, until_ms, finalize, cutoff, replaces_until_ms) = (
        input.filter.since_ms,
        input.filter.until_ms,
        input.filter.finalize,
        input.filter.cutoff.is_some(),
        input
            .filter
            .cutoff
            .and_then(|cutoff| cutoff.replaces_until_ms),
    );
    // An import of a range that the Run already holds closed at its cutoff.
    let after = |anchor: &PublicAnchor, file: &str, agent: Option<&str>| {
        !cutoff
            && input
                .held
                .closed(anchor, file, agent, input.filter)
                .is_some()
    };
    let published = published_by_session(input);
    let unnamed = input.pending.get(&None).copied().unwrap_or(0);
    let sessions: BTreeMap<&str, &PublicAnchor> = input
        .anchors
        .iter()
        .map(|(session, anchor)| (session.as_str(), anchor))
        .collect();
    let count = |anchor: &PublicAnchor| published.get(anchor.as_str());
    let role = role(input.records, input.compactions.is_some());
    let mut main = match role {
        Role::Main => Some(main_counts(input)?),
        _ => None,
    };
    let mut out = Vec::new();
    for (session, anchor) in sessions {
        let done = count(anchor);
        let requests: Vec<String> = done
            .map(|p| p.requests.iter().cloned().collect())
            .unwrap_or_default();
        let pending_requests = input
            .pending
            .get(&Some((*anchor).clone()))
            .copied()
            .unwrap_or(0)
            .saturating_add(unnamed);
        let proof = match role {
            Role::Compaction => CoverageProof::Compaction {
                since_ms,
                until_ms,
                finalize,
                cutoff,
                replaces_until_ms,
                after_cutoff: after(anchor, "compaction", None),
                requests,
                pending_requests,
                compaction_segments: {
                    let mut calls = input
                        .compactions
                        .and_then(|(all, _)| all.get(session))
                        .cloned()
                        .unwrap_or_default();
                    calls.sort();
                    calls
                },
                calls: {
                    let mut calls = input
                        .compactions
                        .and_then(|(_, all)| all.get(session))
                        .cloned()
                        .unwrap_or_default();
                    calls.sort();
                    calls.dedup();
                    calls
                },
            },
            Role::Subagent(id) => {
                let agent = public_coverage_digest("agt_", id);
                CoverageProof::Subagent {
                    since_ms,
                    until_ms,
                    finalize,
                    cutoff,
                    replaces_until_ms,
                    after_cutoff: after(anchor, "subagent", Some(&agent)),
                    agent,
                    requests,
                    pending_requests,
                    final_replies: final_replies(input, id, done),
                    broken_links: broken_links(input.records),
                    continues_after_selection: input.requests_after && until_ms.is_some(),
                }
            }
            Role::Main => {
                let counts = main
                    .as_mut()
                    .and_then(|all| all.remove(session))
                    .unwrap_or_default();
                let calls = match input.held.still(
                    (input.compaction_log)(session),
                    (session, anchor),
                    input.filter,
                ) {
                    CompactionLog::Unknown => None,
                    CompactionLog::Absent => Some(Vec::new()),
                    CompactionLog::Read(records) => compact::session_calls(&records, session),
                };
                CoverageProof::Main {
                    since_ms,
                    until_ms,
                    finalize,
                    cutoff,
                    replaces_until_ms,
                    after_cutoff: after(anchor, "main", None),
                    requests,
                    pending_requests,
                    unanswered_attempts: done.map_or(0, |p| p.attempts),
                    launched_agents: counts.launched.into_iter().collect(),
                    launches: counts.launches.into_iter().collect(),
                    finished_launches: counts.finished.into_iter().collect(),
                    open_launches: counts.open,
                    boundary_segments: counts.segments.into_iter().collect(),
                    unrooted_boundaries: counts.unrooted,
                    session_compacted: counts.compacted,
                    compaction_calls: calls
                        .as_deref()
                        .map(|calls| compact::selected_calls(calls, input.filter))
                        .transpose()?,
                    earlier_compaction_calls: earlier_calls(
                        &counts.closings,
                        calls.as_deref().unwrap_or_default(),
                        input.filter,
                    )?,
                    engines: counts.engines.into_iter().collect(),
                }
            }
        };
        out.push(((*anchor).clone(), proof));
    }
    Ok(out)
}

/// The calls that the log shows before the selection for each segment whose
/// selected boundary waited for one of them: the harness computed the
/// summary ahead (`precomputed`), and a call for the segment was sent before
/// the lower bound and answered by the time of the boundary. A segment that
/// an answered call of the selection summarized is left out, since that call
/// pairs the boundary once it is imported. Whether a call is work of a Run
/// after all, because another range covers it, is for the report to judge,
/// from the time stated here and whether the call was answered.
///
/// # Errors
/// As the selection.
fn earlier_calls(
    closings: &BTreeMap<String, Vec<Option<i64>>>,
    calls: &[compact::LogCall],
    filter: &TranscriptFilter,
) -> Result<Vec<EarlierCall>, String> {
    let Some(since) = filter.since_ms else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (root, closings) in closings {
        let mut before = Vec::new();
        let mut selected = false;
        for call in calls.iter().filter(|call| call.root.as_ref() == Some(root)) {
            selected |= call.answered.is_some() && filter.selects(Some(call.start))?;
            if call.start < since {
                before.push(call);
            }
        }
        let waited = |at: i64| {
            before
                .iter()
                .any(|call| call.answered.is_some_and(|answered| answered <= at))
        };
        if selected || !closings.iter().all(|closing| closing.is_some_and(waited)) {
            continue;
        }
        let segment = public_coverage_digest("seg_", root);
        out.extend(before.into_iter().map(|call| EarlierCall {
            call: call.digest.clone(),
            segment: segment.clone(),
            sent_at_ms: call.start,
            answered: call.answered.is_some(),
        }));
    }
    out.sort();
    Ok(out)
}

/// The `fin_` digests of the replies that hand the subagent's result back,
/// those the import published with all four usage counts: each is the final
/// reply of a launch, numbered by its place among the file's handbacks, with
/// the number of tool calls up to it apart from the handbacks.
fn final_replies(input: &Input<'_, '_>, agent: &str, done: Option<&Published>) -> Vec<String> {
    let Some(done) = done else {
        return Vec::new();
    };
    let mut handbacks: Vec<(usize, &str)> = input
        .tools
        .values()
        .filter(|tool| tool.name == HANDBACK_TOOL)
        .filter_map(|tool| {
            let message = input.messages.get(&tool.message)?;
            Some((*message.positions.iter().max()?, tool.message.as_str()))
        })
        .collect();
    handbacks.sort_unstable();
    handbacks.dedup();
    let mut out = Vec::new();
    for (launch, (last, id)) in (1u64..).zip(handbacks) {
        if !done.messages.contains(id) {
            continue;
        }
        let Some(usage) = input.messages[id]
            .terminal
            .as_ref()
            .and_then(|(usage, _)| message_usage(usage))
        else {
            continue;
        };
        let tools = input
            .tools
            .values()
            .filter(|tool| tool.name != HANDBACK_TOOL && tool.position <= last)
            .count();
        out.push(final_digest(
            agent,
            launch,
            usage,
            u64::try_from(tools).unwrap_or(u64::MAX),
        ));
    }
    out.sort();
    out.dedup();
    out
}

/// Records whose `parentUuid` names no record of the file.
fn broken_links(records: &[&Value]) -> u64 {
    let ids: HashSet<&str> = records
        .iter()
        .filter_map(|record| record.get("uuid").and_then(Value::as_str))
        .collect();
    let broken = records
        .iter()
        .filter(|record| {
            record
                .get("parentUuid")
                .and_then(Value::as_str)
                .is_some_and(|parent| !ids.contains(parent))
        })
        .count();
    u64::try_from(broken).unwrap_or(u64::MAX)
}

#[derive(Default)]
struct MainCounts {
    launched: BTreeSet<String>,
    /// Each launch of a selected request (`gen_`).
    launches: BTreeSet<String>,
    /// The end of each of those launches that finished (`fin_`).
    finished: BTreeSet<String>,
    /// Launches of selected requests without a result in the file.
    open: u64,
    segments: BTreeSet<String>,
    /// By segment root, for each selected boundary that closes the segment,
    /// when the harness wrote it; `None` for one without a time or whose
    /// summary was not computed ahead.
    closings: BTreeMap<String, Vec<Option<i64>>>,
    unrooted: u64,
    compacted: bool,
    engines: BTreeSet<String>,
}

/// The entry point and engine a record names, as `<entrypoint>@<x.y.z>`;
/// `unknown` for a part it does not name validly.
fn engine_label(record: &Value) -> String {
    let entry = record
        .get("entrypoint")
        .and_then(Value::as_str)
        .filter(|entry| {
            (1..=32).contains(&entry.len())
                && entry
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
        .unwrap_or("unknown");
    let version = engine(record).map_or_else(|| "unknown".to_owned(), format_engine_version);
    format!("{entry}@{version}")
}

impl MainCounts {
    /// The engines of a message: those its records name with a version, or
    /// an unknown one when none does.
    fn message(&mut self, records: &[&Value]) {
        let named: Vec<String> = records
            .iter()
            .filter(|record| engine(record).is_some())
            .map(|record| engine_label(record))
            .collect();
        match (named.is_empty(), records.first()) {
            (false, _) => self.engines.extend(named),
            (true, Some(first)) => {
                self.engines.insert(engine_label(first));
            }
            (true, None) => {}
        }
    }
}

fn main_counts(input: &Input<'_, '_>) -> Result<HashMap<String, MainCounts>, String> {
    let mut counts: HashMap<String, MainCounts> = HashMap::new();
    let session_of = |anchor: Option<&PublicAnchor>| -> Option<String> {
        let anchor = anchor?;
        input
            .anchors
            .iter()
            .find(|(_, known)| *known == anchor)
            .map(|(session, _)| session.clone())
    };
    for (id, message) in input.messages {
        if !input.selected.contains(id.as_str()) {
            continue;
        }
        let Some(session) = session_of(message.anchor.as_ref()) else {
            continue;
        };
        let records: Vec<&Value> = message
            .positions
            .iter()
            .map(|&position| input.records[position])
            .collect();
        counts.entry(session).or_default().message(&records);
    }
    // Agent tool calls of selected requests that the file holds no result
    // for: the subagent is still running, and the file cannot name it.
    for tool in input.tools.values() {
        if tool.result.is_none()
            && !tool.sidechain
            && LAUNCH_TOOLS.contains(&tool.name.as_str())
            && input.selected.contains(tool.message.as_str())
            && let Some(session) = session_of(tool.anchor.as_ref())
        {
            counts.entry(session).or_default().open += 1;
        }
    }
    // Launches, roots and boundaries, in file order. A subagent can be
    // resumed: each launch is numbered by its place among the subagent's
    // launches in the file, and the result of each states whether it
    // finished.
    let mut roots: HashMap<&str, &str> = HashMap::new();
    let mut numbered: HashMap<&str, (HashSet<&str>, u64)> = HashMap::new();
    for record in input.records {
        let Some(session) = record.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        if record.get("type").and_then(Value::as_str) == Some("user")
            && let Some(result) = record.get("toolUseResult")
            && let Some(agent) = result
                .get("agentId")
                .and_then(Value::as_str)
                .filter(|agent| !agent.trim().is_empty())
        {
            let calls: Vec<&str> = content(record)
                .iter()
                .filter_map(|block| block.get("tool_use_id").and_then(Value::as_str))
                .collect();
            // The same result carried over twice is one launch.
            let (seen, count) = numbered.entry(agent).or_default();
            if calls.iter().any(|call| seen.contains(call)) {
                continue;
            }
            seen.extend(calls.iter().copied());
            *count += 1;
            let launch = *count;
            let launched_in_range = calls.iter().any(|call| {
                input
                    .tools
                    .get(*call)
                    .is_some_and(|tool| input.selected.contains(tool.message.as_str()))
            });
            if launched_in_range {
                let entry = counts.entry(session.to_owned()).or_default();
                entry.launched.insert(public_coverage_digest("agt_", agent));
                entry.launches.insert(launch_digest(agent, launch));
                // Only a finished launch reports the usage of its final
                // reply and the number of its tool calls.
                let finished = result
                    .get("usage")
                    .filter(|_| result.get("status").and_then(Value::as_str) == Some("completed"))
                    .and_then(launch_usage)
                    .zip(result.get("totalToolUseCount").and_then(Value::as_u64));
                if let Some((usage, tools)) = finished {
                    entry
                        .finished
                        .insert(final_digest(agent, launch, usage, tools));
                }
            }
        }
        if is_boundary(record) {
            let entry = counts.entry(session.to_owned()).or_default();
            entry.compacted = true;
            // A boundary without a time cannot be placed outside a range,
            // so it is held to the check.
            let at = timestamp(record);
            if at.is_none() || input.filter.selects(at)? {
                entry.engines.insert(engine_label(record));
                match roots.get(session) {
                    Some(root) => {
                        entry.segments.insert(public_coverage_digest("seg_", root));
                        let ahead = record["compactMetadata"]["precomputed"] == true;
                        entry
                            .closings
                            .entry((*root).to_owned())
                            .or_default()
                            .push(at.filter(|_| ahead));
                    }
                    None => entry.unrooted += 1,
                }
            }
        }
        if is_root(record) {
            // A root without an ID starts a segment that nothing can name.
            match record
                .get("uuid")
                .and_then(Value::as_str)
                .filter(|uuid| !uuid.trim().is_empty())
            {
                Some(uuid) => roots.insert(session, uuid),
                None => roots.remove(session),
            };
        }
    }
    Ok(counts)
}
