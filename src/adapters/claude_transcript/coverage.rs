//! Coverage proofs: what one import of a transcript file proves about the
//! range it selected, by file, in counts and digests only. A report reads
//! them to decide whether the transcript holds every Agent work call of a
//! Run (`docs/sources/claude_code_transcript.md`, coverage proof).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::Value;

use super::{Attempt, Message, Tool, TranscriptFilter, content, engine, timestamp};
use crate::identity::PublicAnchor;
use crate::schema::{CoverageProof, format_engine_version, public_coverage_digest};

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
        let sidechain = record.get("isSidechain").and_then(Value::as_bool) == Some(true);
        let id = record
            .get("agentId")
            .and_then(Value::as_str)
            .filter(|id| !id.trim().is_empty());
        match (sidechain, id, agent) {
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
    pub attempts: &'r HashMap<String, Attempt>,
    pub tools: &'r HashMap<String, Tool>,
    /// The selected messages.
    pub selected: &'r HashSet<&'r str>,
    /// The attempts that a message answers.
    pub answered: &'r HashSet<&'r str>,
    /// The attempts the harness has moved on from.
    pub passed: &'r HashSet<&'r str>,
    /// For each session of a compaction log, the segment roots of the
    /// answered calls in the range.
    pub compactions: Option<&'r BTreeMap<String, BTreeSet<String>>>,
}

fn session(record: &Value) -> Option<&str> {
    record.get("sessionId").and_then(Value::as_str)
}

fn sidechain(record: &Value) -> bool {
    record.get("isSidechain").and_then(Value::as_bool) == Some(true)
}

fn is_boundary(record: &Value) -> bool {
    record.get("type").and_then(Value::as_str) == Some("system")
        && record.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
        && !sidechain(record)
}

/// A record that starts a segment of the main chain: the first prompt, or
/// a compaction boundary. Both have a null `parentUuid`.
fn is_root(record: &Value) -> bool {
    matches!(record.get("parentUuid"), Some(Value::Null))
        && !sidechain(record)
        && (record.get("type").and_then(Value::as_str) == Some("user") || is_boundary(record))
}

#[derive(Default)]
struct MainCounts {
    sdk_requests: u64,
    answered_requests: u64,
    unanswered_attempts: u64,
    launched: BTreeSet<String>,
    segments: BTreeSet<String>,
    unrooted: u64,
    engines: BTreeSet<(u64, u64, u64)>,
}

impl MainCounts {
    fn engine(&mut self, record: &Value) {
        self.engines.extend(engine(record));
    }

    fn proof(self) -> CoverageProof {
        CoverageProof::Main {
            sdk_requests: self.sdk_requests,
            answered_requests: self.answered_requests,
            unanswered_attempts: self.unanswered_attempts,
            launched_agents: self.launched.into_iter().collect(),
            boundary_segments: self.segments.into_iter().collect(),
            unrooted_boundaries: self.unrooted,
            engine_min: self.engines.first().copied().map(format_engine_version),
            engine_max: self.engines.last().copied().map(format_engine_version),
        }
    }
}

/// One proof for each session the file names, by the file's role.
///
/// # Errors
/// As the range selection: a selected unit without a start time.
pub(super) fn proofs(input: &Input<'_, '_>) -> Result<Vec<(PublicAnchor, CoverageProof)>, String> {
    let sessions: BTreeSet<&str> = input.anchors.keys().map(String::as_str).collect();
    let out = match role(input.records, input.compactions.is_some()) {
        Role::Compaction => {
            let empty = BTreeMap::new();
            let compactions = input.compactions.unwrap_or(&empty);
            sessions
                .iter()
                .map(|s| CoverageProof::Compaction {
                    compaction_segments: compactions
                        .get(*s)
                        .map(|set| set.iter().cloned().collect())
                        .unwrap_or_default(),
                })
                .collect::<Vec<_>>()
        }
        Role::Subagent(agent) => sessions
            .iter()
            .map(|_| CoverageProof::Subagent {
                agent: public_coverage_digest("agt_", agent),
            })
            .collect(),
        Role::Main => {
            let mut counts = main_counts(input)?;
            sessions
                .iter()
                .map(|s| counts.remove(*s).unwrap_or_default().proof())
                .collect()
        }
    };
    Ok(sessions
        .iter()
        .map(|s| input.anchors[*s].clone())
        .zip(out)
        .collect())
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
    // Requests and attempts that the range selects, by the start points the
    // range import uses: an answered request goes with its message.
    let answered_in_range: HashSet<&str> = input
        .messages
        .iter()
        .filter(|(id, _)| input.selected.contains(id.as_str()))
        .filter_map(|(_, message)| message.request_ref.as_deref())
        .collect();
    for (id, attempt) in input.attempts {
        let Some(session) = session_of(attempt.anchor.as_ref()) else {
            continue;
        };
        let answered = input.answered.contains(id.as_str());
        let selected = if answered {
            answered_in_range.contains(id.as_str())
        } else {
            input.filter.selects(attempt.at_ms)?
        };
        if !selected {
            continue;
        }
        let entry = counts.entry(session).or_default();
        entry.engine(input.records[attempt.position]);
        if attempt.query_source.as_deref() == Some("sdk") {
            entry.sdk_requests += 1;
            entry.answered_requests += u64::from(answered);
        }
        if !answered && (input.filter.finalize || input.passed.contains(id.as_str())) {
            entry.unanswered_attempts += 1;
        }
    }
    for (id, message) in input.messages {
        if !input.selected.contains(id.as_str()) {
            continue;
        }
        let Some(session) = session_of(message.anchor.as_ref()) else {
            continue;
        };
        let entry = counts.entry(session).or_default();
        for &position in &message.positions {
            entry.engine(input.records[position]);
        }
    }
    // Launches, roots and boundaries, in file order.
    let mut roots: HashMap<&str, &str> = HashMap::new();
    for record in input.records {
        let Some(session) = session(record) else {
            continue;
        };
        if record.get("type").and_then(Value::as_str) == Some("user")
            && let Some(agent) = record
                .get("toolUseResult")
                .and_then(|result| result.get("agentId"))
                .and_then(Value::as_str)
                .filter(|agent| !agent.trim().is_empty())
        {
            let launched_in_range = content(record).iter().any(|block| {
                block
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .and_then(|tool| input.tools.get(tool))
                    .is_some_and(|tool| input.selected.contains(tool.message.as_str()))
            });
            if launched_in_range {
                counts
                    .entry(session.to_owned())
                    .or_default()
                    .launched
                    .insert(public_coverage_digest("agt_", agent));
            }
        }
        if is_boundary(record) {
            // A boundary without a time cannot be placed outside a range,
            // so it is held to the check.
            let at = timestamp(record);
            let selected = at.is_none() || input.filter.selects(at)?;
            if selected {
                let entry = counts.entry(session.to_owned()).or_default();
                entry.engine(record);
                match roots.get(session) {
                    Some(root) => {
                        entry.segments.insert(public_coverage_digest("seg_", root));
                    }
                    None => entry.unrooted += 1,
                }
            }
        }
        if is_root(record)
            && let Some(uuid) = record.get("uuid").and_then(Value::as_str)
        {
            roots.insert(session, uuid);
        }
    }
    Ok(counts)
}
