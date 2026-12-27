//! Native planner measurements are immutable. Results may be filled in
//! in place, appended beyond a bound, or collected after the Run ended.
use super::{ToolHeader, extract_generic_tool_metadata, parse_rfc3339_to_epoch_ms};
use crate::{
    execution::HostedMember,
    outcomes::{self, Basis, Exit, Fact, State},
};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap};

#[derive(Deserialize)]
struct Call {
    #[serde(alias = "call_id")]
    id: Option<String>,
    name: String,
}

#[derive(Deserialize)]
struct Step {
    step_index: u64,
    #[serde(rename = "type")]
    kind: String,
    source: Option<String>,
    status: Option<String>,
    tool_calls: Option<Vec<Call>>,
    #[serde(alias = "call_id")]
    tool_call_id: Option<String>,
    created_at: Option<String>,
    completed_at: Option<String>,
    exit_code: Option<i32>,
    #[serde(default, deserialize_with = "metadata")]
    content: ToolHeader,
}

fn metadata<'de, D: serde::Deserializer<'de>>(d: D) -> Result<ToolHeader, D::Error> {
    Ok(Option::<String>::deserialize(d)?
        .as_deref()
        .map(extract_generic_tool_metadata)
        .unwrap_or_default())
}

pub struct Selection {
    pub measurements: String,
    pub planners: BTreeMap<u64, Planner>,
    pub digest: String,
}

struct Tool {
    id: Option<String>,
    results: BTreeSet<ResultObservation>,
}

pub struct Planner {
    state: State,
    tools: Vec<Tool>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct ResultObservation {
    state: State,
    exit: Option<Exit>,
    start: Option<i64>,
    end: Option<i64>,
}

fn state(value: Option<&str>, finalize: bool) -> State {
    match value.map(str::to_ascii_uppercase).as_deref() {
        Some("DONE" | "COMPLETED" | "SUCCEEDED" | "SUCCESS") => State::Succeeded,
        Some("FAILED" | "ERROR") => State::Failed,
        Some("ABORTED" | "CANCELED" | "CANCELLED") => State::Cancelled,
        Some("TIMEOUT" | "TIMED_OUT") => State::TimedOut,
        Some("INCOMPLETE") => State::Incomplete,
        Some("PENDING" | "RUNNING" | "IN_PROGRESS") if !finalize => State::Pending,
        _ => State::Unknown,
    }
}

fn result(step: &Step, command: bool, finalize: bool) -> ResultObservation {
    let ToolHeader {
        created_at_ms: header_start,
        completed_at_ms: header_end,
        exit: header_exit,
    } = step.content;
    let start = header_start.or_else(|| {
        step.created_at
            .as_deref()
            .and_then(parse_rfc3339_to_epoch_ms)
    });
    let end = header_end.or_else(|| {
        step.completed_at
            .as_deref()
            .and_then(parse_rfc3339_to_epoch_ms)
    });
    // Only a command tool can supply an exit via a command header.
    // A file read can contain the same sentence as ordinary content.
    let exit = step
        .exit_code
        .or(if command { header_exit } else { None })
        .map(Exit::from);
    let status = step.status.as_deref();
    let mut state = state(status, finalize);
    // DONE marks completion of the wrapper even if the command failed.
    if exit.is_some() && status.is_some_and(|s| s.eq_ignore_ascii_case("DONE")) {
        state = State::Unknown;
    }
    ResultObservation {
        state,
        exit,
        start,
        end: end.filter(|&e| start.is_none_or(|s| s <= e)),
    }
}

/// A version-two witness authorizes a range of planner initiations.
/// Preserve the ordinary adapter's model, effort and usage parsing, but
/// detach mutable terminal states and tool-dependent request timing.
pub fn guarded(raw: &str, from: u64, to: u64, ordered: bool, finalize: bool) -> Option<Selection> {
    let mut snapshot = String::new();
    let mut digest = Sha256::new();
    let mut in_group = false;
    let mut steps = Vec::new();
    for line in raw.lines() {
        let text = line.trim_start_matches('\u{feff}').trim();
        if text.is_empty() {
            continue;
        }
        let step: Step = serde_json::from_str(text).ok()?;
        // Bind the original selected input, including tool IDs and
        // arguments erased from the immutable measurement. Only the
        // private selection token depends on this digest.
        if step.kind != "GENERIC" {
            in_group = step.kind == "PLANNER_RESPONSE"
                && (from..=to).contains(&step.step_index)
                && step
                    .tool_calls
                    .as_ref()
                    .is_some_and(|calls| !calls.is_empty());
        }
        if step.step_index <= to || in_group {
            digest.update(line.as_bytes());
            digest.update(b"\n");
        }
        if step.kind == "PLANNER_RESPONSE" {
            if (from..=to).contains(&step.step_index)
                && step.source.as_deref().is_some_and(|s| s != "MODEL")
            {
                return None;
            }
            let mut measurement: super::RawTranscriptLine = serde_json::from_str(text).ok()?;
            measurement.status = Some("INCOMPLETE".into());
            snapshot.push_str(&serde_json::to_string(&measurement).ok()?);
        } else {
            snapshot.push_str(text);
        }
        snapshot.push('\n');
        steps.push(step);
    }
    let mut planners = BTreeMap::new();
    for (idx, step) in steps.iter().enumerate() {
        if step.kind != "PLANNER_RESPONSE" || !(from..=to).contains(&step.step_index) {
            continue;
        }
        let calls = step.tool_calls.as_deref().unwrap_or_default();
        let generics: Vec<_> = steps[idx + 1..]
            .iter()
            .take_while(|s| s.kind == "GENERIC")
            .collect();
        // A result ID can have several revisions. Pair all of them only
        // when that ID identifies one native slot. Repeated copies of
        // the same evidence produce a single immutable result.
        let mut ids = HashMap::new();
        for id in calls.iter().filter_map(|c| c.id.as_deref()) {
            *ids.entry(id).or_insert(0usize) += 1;
        }
        let mut keyed: HashMap<&str, Vec<&Step>> = HashMap::new();
        for g in &generics {
            if let Some(id) = g.tool_call_id.as_deref() {
                keyed.entry(id).or_default().push(g);
            }
        }
        let mut tools = Vec::with_capacity(calls.len());
        for (index, call) in calls.iter().enumerate() {
            if call.name.trim().is_empty() {
                return None;
            }
            let command = matches!(call.name.as_str(), "run_command" | "command_status");
            let mut results = BTreeSet::new();
            let unique = call
                .id
                .as_deref()
                .is_none_or(|id| !id.trim().is_empty() && ids[id] == 1);
            if unique && !keyed.is_empty() {
                if let Some(records) = call.id.as_deref().and_then(|id| keyed.get(id)) {
                    results.extend(records.iter().map(|g| result(g, command, finalize)));
                }
            } else if unique
                && (ordered || calls.len() == 1)
                && generics.len() <= calls.len()
                && let Some(g) = generics.get(index)
            {
                results.insert(result(g, command, finalize));
            }
            tools.push(Tool {
                id: call.id.clone(),
                results,
            });
        }
        planners.insert(
            step.step_index,
            Planner {
                state: state(step.status.as_deref(), finalize),
                tools,
            },
        );
    }
    Some(Selection {
        measurements: snapshot,
        planners,
        digest: format!("{:x}", digest.finalize()),
    })
}

impl Planner {
    pub fn facts(&self, member: &HostedMember, step: u64, finalize: bool) -> Vec<Fact> {
        let subject = member.subject();
        let scope = outcomes::scope(&member.instance, &member.session, &member.session);
        let mut facts = vec![Fact::RequestResult {
            subject: subject.clone(),
            basis: Basis::AntigravityPlanner,
            state: self.state,
        }];
        for (index, tool) in self.tools.iter().enumerate() {
            let call = outcomes::call(&scope, &format!("planner:{step}:tool:{index}"));
            let attempt = match &tool.id {
                Some(id) => outcomes::attempt(&call, &format!("native:{id}")),
                None => outcomes::attempt(&call, "initial"),
            };
            facts.push(Fact::ToolAttempt {
                scope: scope.clone(),
                call,
                attempt: attempt.clone(),
                request: Some(subject.clone()),
            });
            for r in &tool.results {
                facts.push(Fact::ToolResult {
                    attempt: attempt.clone(),
                    state: r.state,
                    exit: r.exit,
                    started_at_ms: r.start,
                    ended_at_ms: r.end,
                });
            }
            if tool.results.is_empty() && finalize {
                facts.push(Fact::ToolResult {
                    attempt,
                    state: State::Unknown,
                    exit: None,
                    started_at_ms: None,
                    ended_at_ms: None,
                });
            }
        }
        facts
    }
}
