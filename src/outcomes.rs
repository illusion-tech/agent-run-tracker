//! Immutable results for verified model requests and tool attempts.
//! A status changes one partition of observed work. It never creates usage.
use crate::execution::{self, ANTIGRAVITY_RUNTIME, CODEX};
use crate::identity::{Claim, DesktopRecord, PublicAnchor, RecordKey};
use crate::observations;
use crate::schema::{EventEnvelope, EventPayload, ExecutionFact, ToolStatus};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    /// A completed Code Mode wait observed a running cell.
    NonterminalPoll,
    Pending,
    Unknown,
    Succeeded,
    Failed,
    Incomplete,
    TimedOut,
    Cancelled,
}

impl From<ToolStatus> for State {
    fn from(status: ToolStatus) -> Self {
        match status {
            ToolStatus::Pending => Self::Pending,
            ToolStatus::Succeeded => Self::Succeeded,
            ToolStatus::Failed => Self::Failed,
            ToolStatus::TimedOut => Self::TimedOut,
            ToolStatus::Cancelled => Self::Cancelled,
            ToolStatus::Unknown => Self::Unknown,
        }
    }
}

/// Conflict is derived, never a terminal statement from one observer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    NonterminalPoll,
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
        !matches!(
            self,
            Self::Pending | Self::Unknown | Self::Conflict | Self::NonterminalPoll
        )
    }
    pub(crate) fn resolved_tool(self) -> bool {
        self.confirmed() || self == Self::NonterminalPoll
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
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
                State::NonterminalPoll => Outcome::NonterminalPoll,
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

/// A native child's first private position and references to evidence,
/// never a second measurement of the parent's work or a T3 root turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CodexChildHistory {
    pub thread: PublicAnchor,
    pub first: u64,
    pub compactions: Vec<PublicAnchor>,
    /// Parent-scoped response and usage commitments, sorted by response digest.
    pub inherited: Vec<(PublicAnchor, PublicAnchor)>,
}

impl CodexChildHistory {
    pub(crate) fn usage(
        response: &PublicAnchor,
        usage: &crate::schema::NormalizedUsage,
    ) -> PublicAnchor {
        PublicAnchor::derive(
            "art-codex-inherited-usage-v1",
            &serde_json::to_string(&(response, crate::usage::fields(usage))).expect("usage fields"),
        )
    }
}

/// No status text, command, output, tool name or native identifier is public.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "observation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Fact {
    /// One T3 launch. Empty membership records an observed gap, never zero usage.
    T3Run(crate::execution::T3Run),
    CodexChildHistory(CodexChildHistory),
    /// A verified prefix or closed root turn. These references never add usage.
    CodexTurn {
        subject: PublicAnchor,
        host_run: PublicAnchor,
        native_turn: PublicAnchor,
        first: u64,
        last: u64,
        closed: bool,
        compactions: Vec<PublicAnchor>,
        /// Bound in increasing native position order, including every
        /// witnessed request, not just the first response in this turn.
        members: Vec<PublicAnchor>,
        /// Position and evidence commitments, never billable observations.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        prefix: Vec<(PublicAnchor, PublicAnchor)>,
    },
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
        /// Omitted by older collectors. Binds the scoped attempt to its
        /// direct Desktop identity without disclosing the native ID.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        desktop_call: Option<PublicAnchor>,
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
    "host_run",
    "root_thread",
    "runtime_id",
    "instance",
    "subjects",
    "native_turn",
    "first",
    "last",
    "closed",
    "compactions",
    "inherited",
    "members",
    "prefix",
    "planner",
    "input",
    "interval",
    "response",
    "tools",
    "basis",
    "state",
    "exit",
    "previous",
    "next",
    "reason",
    "scope",
    "call",
    "attempt",
    "desktop_call",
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

pub(crate) fn position_key(
    thread: &PublicAnchor,
    log: Option<&PublicAnchor>,
    ordinal: u64,
) -> String {
    match log {
        Some(log) => crate::identity::rollout_position(log, ordinal),
        None => RecordKey::CodexDesktop {
            anchor: thread.clone(),
            record: DesktopRecord::Position(ordinal),
        }
        .encode(),
    }
}

fn attempt_claim(attempt: &PublicAnchor) -> Claim {
    Claim::Record(format!("tool-attempt:{attempt}"))
}

impl Fact {
    pub(crate) fn valid(&self) -> bool {
        match self {
            Self::T3Run(r) => r.valid(),
            Self::CodexChildHistory(h) => {
                h.first >= 2
                    && h.inherited.len() as u64 <= h.first - 2
                    && h.inherited.windows(2).all(|w| w[0].0 < w[1].0)
                    && h.compactions.windows(2).all(|w| w[0] < w[1])
            }
            Self::RequestRetry { previous, next, .. } | Self::ToolRetry { previous, next, .. } => {
                previous != next
            }
            Self::ToolResult {
                started_at_ms,
                ended_at_ms,
                state,
                exit,
                ..
            } => {
                (*state != State::NonterminalPoll || (exit.is_none() && ended_at_ms.is_none()))
                    && started_at_ms.is_none_or(|s| s >= 0)
                    && ended_at_ms.is_none_or(|e| e >= 0)
                    && started_at_ms.zip(*ended_at_ms).is_none_or(|(s, e)| s <= e)
            }
            Self::CodexTurn {
                first,
                last,
                compactions,
                ..
            } => first < last && compactions.windows(2).all(|a| a[0] < a[1]),
            Self::RequestResult {
                state: State::NonterminalPoll,
                ..
            } => false,
            Self::RequestResult { .. }
            | Self::ToolAttempt { .. }
            | Self::CodexToolPosition { .. } => true,
        }
    }
    pub(crate) fn claims(&self) -> Vec<Claim> {
        if let Self::T3Run(r) = self {
            // An expected ordinal is a task coverage obligation only.
            // Native evidence may later reveal a new session and owner.
            if r.subjects.is_empty() {
                return vec![];
            }
            return vec![
                Claim::Message {
                    source: "art-t3-run".into(),
                    message: r.host_run.to_string(),
                },
                Claim::Record(format!("t3-ordinal:{}:{}", r.root_thread, r.ordinal)),
            ];
        }
        if let Self::CodexTurn {
            host_run,
            native_turn,
            ..
        } = self
        {
            return vec![
                Claim::Message {
                    source: "art-t3-run".into(),
                    message: host_run.to_string(),
                },
                Claim::Message {
                    source: "art-codex-turn".into(),
                    message: native_turn.to_string(),
                },
            ];
        }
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
            attempt_claim(attempt),
            Claim::Message {
                source: "art-tool-call".into(),
                message: call.to_string(),
            },
        ]
    }

    pub(crate) fn is_tool(&self) -> bool {
        matches!(
            self,
            Self::ToolAttempt { .. }
                | Self::ToolResult { .. }
                | Self::ToolRetry { .. }
                | Self::CodexToolPosition { .. }
        )
    }

    /// A position or result can arrive in a separate API batch. It
    /// references the same owner without creating another initiation.
    pub(crate) fn tool_owners(&self) -> Vec<Claim> {
        match self {
            Self::ToolAttempt { .. } => self.claims(),
            Self::CodexToolPosition { attempt, .. } | Self::ToolResult { attempt, .. } => {
                vec![attempt_claim(attempt)]
            }
            Self::ToolRetry { previous, next, .. } => {
                vec![attempt_claim(previous), attempt_claim(next)]
            }
            _ => vec![],
        }
    }
}

/// Opaque identity at the Run's append boundary. A later receipt can have
/// the *same* native timestamp as the initiation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ToolGap {
    pub attempt: PublicAnchor,
    pub state: ToolGapState,
}

pub fn tool_gap_counts(gaps: &[ToolGap]) -> BTreeMap<&'static str, usize> {
    let mut counts = BTreeMap::new();
    for gap in gaps {
        *counts.entry(gap.state.code()).or_default() += 1;
    }
    counts
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolGapState {
    Pending,
    Unknown,
    Conflict,
}

impl ToolGapState {
    pub(crate) fn from_outcome(outcome: Outcome) -> Option<Self> {
        match outcome {
            Outcome::Pending => Some(Self::Pending),
            Outcome::Unknown => Some(Self::Unknown),
            Outcome::Conflict => Some(Self::Conflict),
            _ => None,
        }
    }

    pub fn code(self) -> &'static str {
        match self {
            Self::Pending => "pending_tool_result",
            Self::Unknown => "unknown_tool_status",
            Self::Conflict => "conflicting_tool_results",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
enum Initiation {
    Direct,
    Hosted,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct AttemptProgress {
    // A result may precede its initiation in an unordered projection batch.
    // It cannot witness an end declaration on its own.
    initiation: Option<Initiation>,
    states: States,
}

/// The same reducer is used by the writer, file checker and projection.
/// Direct and hosted identities are scoped by the enclosing Run.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct ToolProgress {
    attempts: BTreeMap<PublicAnchor, AttemptProgress>,
}

impl ToolProgress {
    pub(crate) fn relevant(event: &EventEnvelope) -> bool {
        matches!(&event.payload, EventPayload::ToolCallCompleted {provenance, ..}
            if provenance.source == crate::identity::CODEX_DESKTOP)
            || matches!(
                fact(event),
                Some(Fact::ToolAttempt { .. } | Fact::ToolResult { .. })
            )
    }

    pub fn observe(&mut self, event: &EventEnvelope) {
        // Both formats can coexist. A direct tool and every supplement
        // share the ordinal entity, independently of producer or import order.
        if let EventPayload::ToolCallCompleted {
            tool_call_id,
            status,
            provenance,
            ..
        } = &event.payload
            && provenance.source == crate::identity::CODEX_DESKTOP
        {
            let key = PublicAnchor::derive("art-direct-desktop-attempt-v1", tool_call_id);
            let item = self.attempts.entry(key).or_default();
            if !crate::adapters::codex::tools::is_update(event) {
                item.initiation = Some(Initiation::Direct);
            }
            item.states.observe((*status).into());
        }
        match fact(event) {
            Some(Fact::ToolAttempt { attempt, .. }) => {
                self.attempts.entry(attempt.clone()).or_default().initiation =
                    Some(Initiation::Hosted);
            }
            Some(Fact::ToolResult {
                attempt,
                state,
                exit,
                ..
            }) => {
                self.attempts
                    .entry(attempt.clone())
                    .or_default()
                    .states
                    .observe_tool(*state, *exit);
            }
            _ => {}
        }
    }
    pub fn unresolved(&self) -> bool {
        self.attempts
            .values()
            .any(|item| !item.states.resolve(Outcome::Pending).resolved_tool())
    }

    pub fn gaps(&self) -> Vec<ToolGap> {
        self.attempts
            .iter()
            .filter_map(|(attempt, item)| {
                let state = ToolGapState::from_outcome(item.states.resolve(Outcome::Pending))?;
                Some(ToolGap {
                    attempt: attempt.clone(),
                    state,
                })
            })
            .collect()
    }

    pub(crate) fn settled(&self, gap: &ToolGap) -> bool {
        self.attempts
            .get(&gap.attempt)
            .is_some_and(|item| item.states.resolve(Outcome::Pending).resolved_tool())
    }

    pub(crate) fn hosted_reasons(&self) -> BTreeSet<&'static str> {
        self.attempts
            .values()
            .filter(|item| item.initiation == Some(Initiation::Hosted))
            .filter_map(|item| {
                ToolGapState::from_outcome(item.states.resolve(Outcome::Pending))
                    .map(ToolGapState::code)
            })
            .collect()
    }

    /// Batch input is unordered. Require the named state itself to have
    /// been witnessed, even when a terminal in the batch supersedes it.
    pub(crate) fn witnessed(&self, gap: &ToolGap) -> bool {
        let Some(AttemptProgress {
            initiation: Some(source),
            states,
        }) = self.attempts.get(&gap.attempt)
        else {
            return false;
        };
        match gap.state {
            ToolGapState::Pending => {
                *source == Initiation::Hosted || states.0.contains(&State::Pending)
            }
            ToolGapState::Unknown => states.0.contains(&State::Unknown),
            ToolGapState::Conflict => states.resolve(Outcome::Pending) == Outcome::Conflict,
        }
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
    let history = ChildHistories::read(
        records.values().filter_map(fact),
        records.values().filter_map(observations::host_fact),
    )?;
    if !history.inherited.is_empty() {
        for member in records.values().filter_map(execution::member) {
            if history.copied(member)
                && let Some(EventPayload::RequestCompleted { usage, .. }) =
                    records.get(&member.record_id).map(|e| &e.payload)
            {
                history.check_parent(member, &crate::usage::Bounds::disclosed(usage))?;
            }
        }
    }
    check_bindings(
        records.values().filter_map(execution::member),
        records.values().filter_map(crate::codex_meter::fact),
        records.values().filter_map(fact),
        &history,
    )
}

/// A repeated native import may keep the original request intact and append
/// a separate reading. Check the complete set in either order, on disk and
/// during incremental ingestion. Provider receipts remain independent.
#[derive(Default)]
pub(crate) struct ChildHistories<'a> {
    children: HashMap<&'a PublicAnchor, &'a CodexChildHistory>,
    inherited: HashMap<&'a PublicAnchor, &'a PublicAnchor>,
    readings: HashMap<&'a PublicAnchor, Vec<&'a observations::planner::PlannerUsage>>,
}

impl<'a> ChildHistories<'a> {
    pub(crate) fn read(
        facts: impl Iterator<Item = &'a Fact>,
        observations: impl Iterator<Item = &'a ExecutionFact>,
    ) -> Result<Self, &'static str> {
        let mut index = Self::default();
        for fact in facts {
            let Fact::CodexChildHistory(h) = fact else {
                continue;
            };
            if index
                .children
                .insert(&h.thread, h)
                .is_some_and(|prior| prior.first != h.first || prior.inherited != h.inherited)
            {
                return Err("conflicting_history");
            }
            for (id, digest) in &h.inherited {
                if index
                    .inherited
                    .insert(id, digest)
                    .is_some_and(|old| old != digest)
                {
                    return Err("conflicting_history");
                }
            }
        }
        if !index.children.is_empty() {
            for observation in observations {
                if let ExecutionFact::PlannerUsage(u) = observation {
                    index.readings.entry(&u.subject).or_default().push(u);
                }
            }
        }
        Ok(index)
    }

    pub(crate) fn copied(&self, member: &execution::HostedMember) -> bool {
        member
            .response
            .as_ref()
            .is_some_and(|id| self.inherited.contains_key(id))
    }

    pub(crate) fn constrains(&self, member: &execution::HostedMember) -> bool {
        self.copied(member)
            || matches!(RecordKey::decode(&member.record_id),
                Ok(RecordKey::CodexDesktop { anchor, .. }) if self.children.contains_key(&anchor))
    }

    pub(crate) fn check_parent(
        &self,
        member: &execution::HostedMember,
        original: &crate::usage::Bounds,
    ) -> Result<(), &'static str> {
        let response = member.response.as_ref().ok_or("conflicting_history")?;
        let digest = CodexChildHistory::usage(response, &original.exact_usage());
        if self.inherited.get(response).copied() != Some(&digest) {
            return Err("conflicting_history");
        }
        if !self.readings.is_empty()
            && let Some(updates) = self.readings.get(&member.subject())
        {
            // Only native Antigravity revisions can supersede the original.
            if updates
                .iter()
                .any(|u| u.revision.is_some() || u.observed.is_some())
            {
                return Err("conflicting_history");
            }
            let (_, conflicts) = observations::planner::reconcile(
                *original,
                updates.iter().copied().cloned().collect(),
                Vec::new(),
                crate::usage::Semantics::of(crate::identity::CODEX_DESKTOP),
            );
            if !conflicts.is_empty() {
                return Err("conflicting_history");
            }
        }
        Ok(())
    }
}

/// Both file validation and incremental projection must be able to prove
/// the source of an attempt before a result can close it.
pub(crate) fn check_bindings<'a>(
    hosts: impl Iterator<Item = &'a execution::HostedMember>,
    meters: impl Iterator<Item = &'a crate::codex_meter::Fact>,
    facts: impl Iterator<Item = &'a Fact> + Clone,
    history: &ChildHistories<'a>,
) -> Result<(), &'static str> {
    if facts.clone().next().is_none() {
        return Ok(());
    }
    let mut requests = HashMap::new();
    let mut scopes = HashMap::new();
    let mut launches = HashMap::new();
    let mut roots = HashMap::new();
    // A Run has a single root binding. Guarded imports without a T3
    // launch receipt still constrain every witnessed native prefix.
    let mut root_positions = std::collections::BTreeMap::new();
    let mut turns = HashMap::new();
    let mut host_runs = HashMap::new();
    let mut windows = std::collections::BTreeMap::new();
    let mut positions = HashMap::new();
    let mut attempts = HashMap::new();
    let mut calls = HashMap::new();
    let mut model_edges = HashMap::new();
    let mut tool_edges = HashMap::new();
    let children = &history.children;
    let mut unbound: HashSet<_> = children.keys().copied().collect();
    for m in hosts {
        let key = RecordKey::decode(&m.record_id).map_err(|_| "invalid_outcome_member")?;
        let thread = key.anchor().unwrap_or(&m.session);
        let subject = m.subject();
        let owner = scope(&m.instance, &m.session, thread);
        if let Some(child) = children.get(thread) {
            // An inherited child's native requests are immutable, including
            // when a later import presents a single-header view.
            if m.native_parent.is_none()
                || history.readings.contains_key(&subject)
                || !matches!(&key, RecordKey::CodexDesktop {
                    record: DesktopRecord::Position(n), ..
                } if *n >= child.first)
            {
                return Err("conflicting_history");
            }
            unbound.remove(thread);
        }
        if m.runtime_id == CODEX {
            if m.agent_ref == "root"
                && m.history.is_none()
                && let RecordKey::CodexDesktop {
                    record: DesktopRecord::Position(n),
                    ..
                } = &key
            {
                roots.insert(subject.clone(), *n);
                if root_positions.insert(*n, subject.clone()).is_some() {
                    return Err("invalid_codex_turn");
                }
            }
            let log = m.history.as_ref().map(|h| &h.log);
            launches.insert(
                (thread.clone(), log),
                (owner.clone(), m.history.as_ref().map(|h| h.first)),
            );
            if let Some(h) = &m.history {
                positions.insert(position_key(thread, log, h.ordinal), None);
            } else {
                positions.insert(m.record_id.clone(), None);
            }
        }
        scopes.insert(owner.clone(), m.runtime_id.as_str());
        requests.insert(subject, (owner, m.runtime_id.as_str()));
    }
    if !unbound.is_empty() {
        return Err("invalid_native_history");
    }
    for f in meters {
        let s = &f.scope;
        let owner = scope(&s.instance, &s.native_thread, &s.native_thread);
        scopes.insert(owner.clone(), CODEX);
        if let crate::codex_meter::Reading::Rollout { requests: members } = &f.reading {
            for r in members {
                let id = observations::subject(&s.instance, &s.native_thread, r.response.as_str());
                requests.insert(id, (owner.clone(), CODEX));
            }
        }
    }
    for f in facts.clone() {
        match f {
            Fact::CodexTurn {
                subject,
                host_run,
                native_turn,
                first,
                last,
                closed,
                compactions,
                members,
                ..
            } => {
                let mut cursor = *first;
                if first >= last
                    || members.first() != Some(subject)
                    || root_positions
                        .range((*first + 1)..=*last)
                        .map(|(_, id)| id)
                        .ne(members.iter())
                    || !members.iter().all(|id| {
                        let Some(&n) = roots.get(id) else {
                            return false;
                        };
                        let valid = cursor < n && n <= *last;
                        cursor = n;
                        valid
                    })
                {
                    return Err("invalid_codex_turn");
                }
                let binding = (subject, host_run, first);
                if !roots.get(subject).is_some_and(|n| first < n && n <= last)
                    || turns
                        .insert(native_turn, binding)
                        .is_some_and(|old| old != binding)
                    || host_runs
                        .insert(host_run, native_turn)
                        .is_some_and(|old| old != native_turn)
                    || windows
                        .insert(
                            (*first, *last),
                            (native_turn, *closed, compactions, members),
                        )
                        .is_some()
                {
                    return Err("invalid_codex_turn");
                }
            }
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
            Fact::T3Run(_)
            | Fact::CodexChildHistory(_)
            | Fact::ToolResult { .. }
            | Fact::CodexToolPosition { .. } => (),
        }
    }
    let mut previous: Option<(_, _, _, &[PublicAnchor], &[PublicAnchor])> = None;
    for ((first, last), (turn, closed, ids, members)) in windows {
        if let Some((old, end, done, markers, prefix)) = previous
            && ((turn != old && first <= end)
                || (turn == old
                    && (done
                        || !members.starts_with(prefix)
                        || members.get(prefix.len()).is_some_and(|s| roots[s] <= end)
                        || markers.iter().any(|id| ids.binary_search(id).is_err()))))
        {
            return Err("invalid_codex_turn");
        }
        previous = Some((turn, last, closed, ids.as_slice(), members.as_slice()));
    }
    let mut native_calls = HashMap::new();
    for f in facts.clone() {
        if let Fact::CodexToolPosition {
            attempt,
            thread,
            log,
            ordinal,
            ..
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
                || children.get(thread).is_some_and(|h| *ordinal < h.first)
                || base.is_some_and(|start| *ordinal <= start)
                // Re-import can add the digest to a legacy locator. Only
                // a second observation of the same attempt may coexist.
                || positions.insert(position_key(thread, log.as_ref(), *ordinal), Some(attempt))
                    .is_some_and(|old| old != Some(attempt))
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
    for f in facts {
        if let Fact::ToolResult {
            attempt,
            state: State::NonterminalPoll,
            ..
        } = f
            && !attempts.get(attempt).is_some_and(|call| {
                native_calls.contains_key(call) && native_attempt(call) == *attempt
            })
        {
            return Err("invalid_tool_attempt");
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
