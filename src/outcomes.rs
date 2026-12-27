//! Immutable results for verified model requests and tool attempts.
//! A status changes one partition of observed work. It never creates usage.
use crate::execution::{self, ANTIGRAVITY_RUNTIME, CODEX};
use crate::identity::{Claim, DesktopRecord, PublicAnchor, RecordKey};
use crate::observations;
use crate::schema::{EventEnvelope, EventPayload, ExecutionFact};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Pending,
    Unknown,
    Succeeded,
    Failed,
    Incomplete,
    TimedOut,
    Cancelled,
}

/// Conflict is derived, never a terminal statement from one observer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Pending,
    Unknown,
    Succeeded,
    Failed,
    Incomplete,
    TimedOut,
    Cancelled,
    Conflict,
}

impl Outcome {
    pub fn confirmed(self) -> bool {
        !matches!(self, Self::Pending | Self::Unknown | Self::Conflict)
    }
}

#[derive(Default)]
pub(crate) struct States(BTreeSet<State>);
impl States {
    pub fn observe(&mut self, s: State) {
        self.0.insert(s);
    }
    pub fn observe_tool(&mut self, state: State, exit: Option<Exit>) {
        self.observe(state);
        match (state, exit) {
            // A timeout or cancellation can itself cause a nonzero exit.
            (State::TimedOut | State::Cancelled, Some(Exit::Nonzero)) | (_, None) => (),
            (_, Some(Exit::Zero)) => self.observe(State::Succeeded),
            (_, Some(Exit::Nonzero)) => self.observe(State::Failed),
        }
    }
    pub fn resolve(&self, missing: Outcome) -> Outcome {
        let mut terminals = self.0.iter().filter_map(|s| {
            Some(match s {
                State::Pending | State::Unknown => return None,
                State::Succeeded => Outcome::Succeeded,
                State::Failed => Outcome::Failed,
                State::Incomplete => Outcome::Incomplete,
                State::TimedOut => Outcome::TimedOut,
                State::Cancelled => Outcome::Cancelled,
            })
        });
        if let Some(first) = terminals.next() {
            if terminals.next().is_some() {
                return Outcome::Conflict;
            }
            return first;
        }
        if self.0.contains(&State::Unknown) {
            Outcome::Unknown
        } else if self.0.contains(&State::Pending) {
            Outcome::Pending
        } else {
            missing
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    OpenaiResponse,
    AntigravityPlanner,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    ProviderError,
    Timeout,
    Cancelled,
    Incomplete,
    ExplicitRetry,
}

/// Retain only whether the observed exit code was zero.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exit {
    Zero,
    Nonzero,
}

impl From<i32> for Exit {
    fn from(value: i32) -> Self {
        if value == 0 {
            Self::Zero
        } else {
            Self::Nonzero
        }
    }
}

/// No status text, command, output, tool name or native identifier is public.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "observation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Fact {
    RequestResult {
        subject: PublicAnchor,
        basis: Basis,
        state: State,
    },
    RequestRetry {
        previous: PublicAnchor,
        next: PublicAnchor,
        reason: Reason,
    },
    ToolAttempt {
        scope: PublicAnchor,
        call: PublicAnchor,
        attempt: PublicAnchor,
        request: Option<PublicAnchor>,
    },
    /// A locator for a native initiation. Replaying at a new position cannot
    /// create another attempt. The locator also reserves the legacy key.
    CodexToolPosition {
        attempt: PublicAnchor,
        thread: PublicAnchor,
        log: Option<PublicAnchor>,
        ordinal: u64,
    },
    ToolRetry {
        previous: PublicAnchor,
        next: PublicAnchor,
        reason: Reason,
    },
    ToolResult {
        attempt: PublicAnchor,
        state: State,
        exit: Option<Exit>,
        started_at_ms: Option<i64>,
        ended_at_ms: Option<i64>,
    },
}

pub(crate) const KEYS: &[&str] = &[
    "kind",
    "observation",
    "subject",
    "basis",
    "state",
    "exit",
    "previous",
    "next",
    "reason",
    "scope",
    "call",
    "attempt",
    "thread",
    "log",
    "ordinal",
    "request",
    "started_at_ms",
    "ended_at_ms",
];

pub fn scope(
    instance: &PublicAnchor,
    session: &PublicAnchor,
    thread: &PublicAnchor,
) -> PublicAnchor {
    PublicAnchor::derive(
        "art-tool-scope-v1",
        &format!("{instance}:{session}:{thread}"),
    )
}

pub fn call(scope: &PublicAnchor, id: &str) -> PublicAnchor {
    PublicAnchor::derive("art-tool-call-v1", &format!("{scope}:{id}"))
}

pub fn attempt(call: &PublicAnchor, id: &str) -> PublicAnchor {
    PublicAnchor::derive("art-tool-attempt-v1", &format!("{call}:{id}"))
}

/// The initial native attempt has no independent attempt ID in the rollout.
/// This key is also available to later, independently verified tool results.
pub fn native_attempt(call: &PublicAnchor) -> PublicAnchor {
    attempt(call, "native")
}

fn position_key(thread: &PublicAnchor, log: Option<&PublicAnchor>, ordinal: u64) -> String {
    match log {
        Some(log) => format!("codex-rollout:{log}:{ordinal}"),
        None => RecordKey::CodexDesktop {
            anchor: thread.clone(),
            record: DesktopRecord::Position(ordinal),
        }
        .encode(),
    }
}

impl Fact {
    pub(crate) fn valid(&self) -> bool {
        match self {
            Self::RequestRetry { previous, next, .. } | Self::ToolRetry { previous, next, .. } => {
                previous != next
            }
            Self::ToolResult {
                started_at_ms,
                ended_at_ms,
                ..
            } => {
                started_at_ms.is_none_or(|s| s >= 0)
                    && ended_at_ms.is_none_or(|e| e >= 0)
                    && started_at_ms.zip(*ended_at_ms).is_none_or(|(s, e)| s <= e)
            }
            Self::RequestResult { .. }
            | Self::ToolAttempt { .. }
            | Self::CodexToolPosition { .. } => true,
        }
    }
    pub(crate) fn claims(&self) -> Vec<Claim> {
        if let Self::CodexToolPosition {
            thread,
            log,
            ordinal,
            ..
        } = self
        {
            return vec![Claim::Record(position_key(thread, log.as_ref(), *ordinal))];
        }
        let Self::ToolAttempt { call, attempt, .. } = self else {
            return vec![];
        };
        vec![
            Claim::Record(format!("tool-attempt:{attempt}")),
            Claim::Message {
                source: "art-tool-call".into(),
                message: call.to_string(),
            },
        ]
    }
}

/// Check new completion declarations using the same results as reports.
/// No dependence on an importer cache or on the order of receipt arrival.
#[derive(Default)]
pub struct ToolProgress(HashMap<PublicAnchor, States>);

impl ToolProgress {
    pub fn observe(&mut self, event: &EventEnvelope) {
        match fact(event) {
            Some(Fact::ToolAttempt { attempt, .. }) => {
                self.0.entry(attempt.clone()).or_default();
            }
            Some(Fact::ToolResult {
                attempt,
                state,
                exit,
                ..
            }) => {
                self.0
                    .entry(attempt.clone())
                    .or_default()
                    .observe_tool(*state, *exit);
            }
            _ => {}
        }
    }
    pub fn unresolved(&self) -> bool {
        self.0
            .values()
            .any(|states| !states.resolve(Outcome::Pending).confirmed())
    }
}

pub fn fact(e: &EventEnvelope) -> Option<&Fact> {
    if let EventPayload::ExecutionEvidence {
        fact: ExecutionFact::Outcome(f),
    } = &e.payload
    {
        Some(f)
    } else {
        None
    }
}

/// Validate graph membership independently of line order, including cold reads.
pub(crate) fn check_run(records: &HashMap<String, EventEnvelope>) -> Result<(), &'static str> {
    if !records.values().any(|e| fact(e).is_some()) {
        return Ok(());
    }
    let mut requests = HashMap::new();
    let mut scopes = HashMap::new();
    let mut launches = HashMap::new();
    let mut positions = HashSet::new();
    let mut attempts = HashMap::new();
    let mut calls = HashMap::new();
    let mut model_edges = HashMap::new();
    let mut tool_edges = HashMap::new();
    for event in records.values() {
        if let Some(m) = execution::member(event) {
            let key = RecordKey::decode(&m.record_id).map_err(|_| "invalid_outcome_member")?;
            let thread = key.anchor().ok_or("invalid_outcome_member")?;
            let owner = scope(&m.instance, &m.session, thread);
            if m.runtime_id == CODEX {
                let log = m.history.as_ref().map(|h| &h.log);
                launches.insert(
                    (thread.clone(), log),
                    (owner.clone(), m.history.as_ref().map(|h| h.first)),
                );
                if let Some(h) = &m.history {
                    positions.insert(position_key(thread, log, h.ordinal));
                } else {
                    positions.insert(m.record_id.clone());
                }
            }
            scopes.insert(owner.clone(), m.runtime_id.as_str());
            requests.insert(m.subject(), (owner, m.runtime_id.as_str()));
        }
        if let Some(f) = crate::codex_meter::fact(event) {
            let s = &f.scope;
            let owner = scope(&s.instance, &s.native_thread, &s.native_thread);
            scopes.insert(owner.clone(), CODEX);
            if let crate::codex_meter::Reading::Rollout { requests: members } = &f.reading {
                for r in members {
                    let id =
                        observations::subject(&s.instance, &s.native_thread, r.response.as_str());
                    requests.insert(id, (owner.clone(), CODEX));
                }
            }
        }
    }
    for f in records.values().filter_map(fact) {
        match f {
            Fact::RequestResult { subject, basis, .. } => {
                let (_, runtime) = requests.get(subject).ok_or("unbound_request_result")?;
                if !matches!(
                    (basis, *runtime),
                    (Basis::OpenaiResponse, CODEX)
                        | (Basis::AntigravityPlanner, ANTIGRAVITY_RUNTIME)
                ) {
                    return Err("invalid_outcome_basis");
                }
            }
            Fact::RequestRetry { previous, next, .. } => {
                if !requests.contains_key(previous)
                    || !requests.contains_key(next)
                    || model_edges.insert(next, previous).is_some()
                {
                    return Err("invalid_request_retry");
                }
            }
            Fact::ToolAttempt {
                scope,
                call,
                attempt,
                request,
            } => {
                let Some(runtime) = scopes.get(scope) else {
                    return Err("invalid_tool_scope");
                };
                if request
                    .as_ref()
                    .is_some_and(|q| requests.get(q).is_none_or(|(s, _)| s != scope))
                    || (*runtime == ANTIGRAVITY_RUNTIME && request.is_none())
                    || attempts.insert(attempt, call).is_some()
                {
                    return Err("invalid_tool_attempt");
                }
                // A planner slot identifies one initiation. New native IDs
                // at the same slot cannot replace an already seen attempt.
                if let Some(owner) = calls.insert(call, (scope, request))
                    && (owner != (scope, request) || *runtime == ANTIGRAVITY_RUNTIME)
                {
                    return Err("conflicting_tool_call");
                }
            }
            Fact::ToolRetry { previous, next, .. } => {
                if tool_edges.insert(next, previous).is_some() {
                    return Err("invalid_tool_retry");
                }
            }
            Fact::ToolResult { .. } | Fact::CodexToolPosition { .. } => (),
        }
    }
    let mut native_calls = HashMap::new();
    for f in records.values().filter_map(fact) {
        if let Fact::CodexToolPosition {
            attempt,
            thread,
            log,
            ordinal,
        } = f
        {
            let (scope, base) = launches
                .get(&(thread.clone(), log.as_ref()))
                .ok_or("invalid_tool_scope")?;
            let call = attempts.get(attempt).ok_or("invalid_tool_attempt")?;
            if native_calls
                .insert(*call, log)
                .is_some_and(|previous| previous != log)
            {
                return Err("conflicting_tool_call");
            }
            if native_attempt(call) != *attempt
                || calls.get(call) != Some(&(scope, &None))
                || base.is_some_and(|start| *ordinal <= start)
                || !positions.insert(position_key(thread, log.as_ref(), *ordinal))
            {
                return Err("invalid_tool_attempt");
            }
        }
        if let Fact::ToolResult { attempt, .. } = f
            && !attempts.contains_key(attempt)
        {
            return Err("unbound_tool_result");
        }
    }
    // A previously supplied, unrelated attempt label cannot silently turn a
    // single native initiation into two attempts. Require an explicit retry.
    for (id, call) in &attempts {
        if native_calls.contains_key(call)
            && **id != native_attempt(call)
            && !tool_edges.contains_key(id)
        {
            return Err("invalid_tool_attempt");
        }
    }
    for (next, prev) in &tool_edges {
        if !attempts.contains_key(next) || attempts.get(next) != attempts.get(prev) {
            return Err("invalid_tool_retry");
        }
    }
    check_edges(model_edges)?;
    check_edges(tool_edges)
}

fn check_edges(edges: HashMap<&PublicAnchor, &PublicAnchor>) -> Result<(), &'static str> {
    let mut visited = HashSet::new();
    for &head in edges.keys() {
        let mut path = HashSet::new();
        let mut id = head;
        while !visited.contains(id) {
            if !path.insert(id) {
                return Err("retry_cycle");
            }
            let Some(&p) = edges.get(id) else { break };
            id = p;
        }
        visited.extend(path);
    }
    Ok(())
}
