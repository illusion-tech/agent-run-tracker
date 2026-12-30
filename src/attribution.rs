//! Immutable member edits. A cursor is local to one original record and one
//! axis. A second successor of that cursor is never a later "winner".
use crate::{
    execution::{HostedMember, record_digest},
    identity::{DesktopRecord, PublicAnchor, RecordKey, T3_DESKTOP},
    schema::{EventEnvelope, EventPayload, ExecutionFact, MetricMode, MetricScope},
    work_item::{Datasets, parse_work_item, work_item_violation},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

type Result<T> = std::result::Result<T, &'static str>;
pub(crate) const KEYS: &[&str] = &[
    "kind",
    "dataset",
    "reason",
    "evidence",
    "delegation",
    "edits",
    "snapshot",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    Bind,
    Correct,
    Withdraw,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Delegation {
    pub target_run: String,
    pub target_start: PublicAnchor,
    pub parent_thread: PublicAnchor,
    pub child_thread: PublicAnchor,
    pub delegation: PublicAnchor,
    pub first: u64,
    pub last: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "axis", rename_all = "snake_case", deny_unknown_fields)]
pub enum Value {
    /// A set with more than one candidate needs affirmative sharing evidence.
    Tasks {
        tasks: Vec<String>,
        shared: bool,
    },
    Agent {
        agent: Option<String>,
    },
    Phase {
        phase: Option<crate::work::Phase>,
    },
}

impl Value {
    pub fn tasks(&self) -> &[String] {
        match self {
            Self::Tasks { tasks, .. } => tasks,
            _ => &[],
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Tasks { tasks, shared } => {
                (!shared || tasks.len() >= 2)
                    && tasks.windows(2).all(|w| w[0] < w[1])
                    && tasks.iter().all(|s| parse_work_item(s).is_ok())
            }
            Self::Agent { agent: Some(agent) } => agent.split_once(':').is_some_and(|(id, who)| {
                crate::run_id::validate_run_id(id).is_ok()
                    && (who == "root"
                        || who.strip_prefix("child-").is_some_and(|s| {
                            s.parse::<u32>().is_ok_and(|i| i > 0 && i.to_string() == s)
                        }))
            }),
            _ => true,
        }
    }

    fn empty(&self) -> bool {
        match self {
            Self::Tasks { tasks, .. } => tasks.is_empty(),
            Self::Agent { agent } => agent.is_none(),
            Self::Phase { phase } => phase.is_none(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    pub key: String,
    pub digest: PublicAnchor,
    pub value: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub record_id: String,
    pub before: Cursor,
    pub after: Value,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub dataset: String,
    pub reason: Reason,
    pub evidence: PublicAnchor,
    pub delegation: Option<Delegation>,
    pub edits: Vec<Edit>,
    /// Binds the reviewed local inputs, never a path or an upstream ID.
    pub snapshot: PublicAnchor,
}

impl Change {
    pub fn tasks(&self) -> impl Iterator<Item = &String> {
        self.edits
            .iter()
            .flat_map(|edit| edit.before.value.tasks().iter().chain(edit.after.tasks()))
    }

    pub(crate) fn valid(&self) -> bool {
        crate::layout::validate_repo_key(&self.dataset).is_ok()
            && !self.edits.is_empty()
            && self.delegation.as_ref().is_none_or(|d| {
                crate::run_id::validate_run_id(&d.target_run).is_ok()
                    && d.first <= d.last
                    && d.parent_thread != d.child_thread
            })
            && self.edits.iter().all(|e| {
                RecordKey::decode(&e.record_id).is_ok()
                    && RecordKey::decode(&e.before.key).is_ok()
                    && e.before.value.valid()
                    && e.after.valid()
                    && std::mem::discriminant(&e.before.value) == std::mem::discriminant(&e.after)
                    && (self.reason == Reason::Withdraw) == e.after.empty()
                    && (e.after != e.before.value
                        || self.reason == Reason::Bind && e.before.key == e.record_id)
            })
    }

    pub(crate) fn check_dataset(&self, key: &str, datasets: Option<&Datasets>) -> Result<()> {
        if self.dataset != key
            || self
                .tasks()
                .any(|t| work_item_violation(datasets, key, t).is_some())
        {
            return Err("member_work_item_elsewhere");
        }
        Ok(())
    }
}

pub(crate) fn needs_graph<'a>(
    held: impl Iterator<Item = &'a EventEnvelope>,
    incoming: impl Iterator<Item = &'a EventEnvelope>,
) -> bool {
    let mut member = false;
    let mut position = false;
    for e in incoming {
        position |= matches!(
            crate::outcomes::fact(e),
            Some(crate::outcomes::Fact::CodexToolPosition { .. })
        );
        if cross_run(e) {
            return true;
        }
        member |= crate::execution::member(e).is_some();
    }
    if !member && !position {
        return false;
    }
    let mut measured = false;
    for e in held {
        if (position && change(e).is_some())
            || (member
                && matches!(
                    e.payload,
                    EventPayload::RunStarted {
                        parent_run_id: Some(_),
                        ..
                    }
                ))
        {
            return true;
        }
        measured |= crate::execution::member(e).is_some();
    }
    // A child may have identified this Run's thread before the first
    // measurement of the parent. Later members must keep that same thread.
    member && !measured
}

/// Apply the same delegation preconditions before the first segment
/// is written. The normal transaction repeats them with the lock held.
pub fn preflight_append<'a>(
    root: &std::path::Path,
    dataset: &str,
    owner: &str,
    held: &'a [EventEnvelope],
    incoming: impl Iterator<Item = &'a EventEnvelope>,
) -> Result<()> {
    let next: Vec<_> = incoming.collect();
    if needs_graph(held.iter(), next.iter().copied()) {
        let datasets = Datasets::load(root).map_err(|_| "invalid_member_dataset")?;
        check_append(
            root,
            dataset,
            owner,
            held.iter().chain(next),
            datasets.as_ref(),
        )?;
    }
    Ok(())
}

/// Recheck the other endpoints under the repository writer lock. No other
/// Run file is rewritten, even for a child registered after its parent.
pub(crate) fn check_append<'a>(
    root: &std::path::Path,
    dataset: &str,
    owner: &str,
    events: impl Iterator<Item = &'a EventEnvelope>,
    datasets: Option<&Datasets>,
) -> Result<()> {
    let mut graph = Graph::default();
    let mut run = Run::default();
    for event in events {
        if let Some(c) = change(event) {
            c.check_dataset(dataset, datasets)?;
        }
        if let Some(r) = crate::registration::fact(event) {
            r.check_dataset(dataset, datasets)?;
        }
        if let Some(f) = crate::work::fact(event) {
            f.check_dataset(dataset, datasets)?;
        }
        run.observe(event)?;
    }
    graph.add(owner, &run);
    for file in crate::layout::existing_runs(root, dataset)? {
        let id = file
            .file_stem()
            .and_then(|s| s.to_str())
            .ok_or("invalid_member_run")?;
        if id == owner {
            continue;
        }
        let mut other = Run::default();
        let contents = std::fs::read_to_string(&file).map_err(|_| "unreadable_member_run")?;
        for line in contents.lines().filter(|s| !s.trim().is_empty()) {
            let e: EventEnvelope = serde_json::from_str(line).map_err(|_| "invalid_member_run")?;
            if e.run_id != id {
                return Err("invalid_member_run");
            }
            other.observe(&e)?;
        }
        graph.add(id, &other);
    }
    graph.check()
}

pub(crate) fn cross_run(e: &EventEnvelope) -> bool {
    change(e).is_some()
        || crate::work::fact(e).is_some()
        || crate::registration::fact(e).is_some()
        || matches!(
            &e.payload,
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::GeminiResponse(_)
                    | ExecutionFact::PlannerBinding(_)
                    | ExecutionFact::BackfillImport(_)
                    | ExecutionFact::HostedBackfillImport(_)
            }
        )
}

pub fn change(e: &EventEnvelope) -> Option<&Change> {
    match &e.payload {
        EventPayload::ExecutionEvidence {
            fact: ExecutionFact::MemberChange(c),
        } => Some(c),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Seed {
    pub origin: PublicAnchor,
    pub tool: bool,
    request: Option<PublicAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attempt: Option<PublicAnchor>,
    // A verified transfer outlives its mutable agent label. Retain it
    // only for the exact member covered by that proof.
    #[serde(default)]
    pub delegated: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub withdrawn_from: Vec<String>,
    tasks: Option<Cursor>,
    actor: Option<Cursor>,
    phase: Option<Cursor>,
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Header {
    #[serde(default)]
    pub(crate) registration: Option<Box<crate::registration::Registration>>,
    #[serde(default)]
    pub(crate) imports: crate::registration::Imports,
    #[serde(default)]
    pub(crate) registered: Option<i64>,
    #[serde(default)]
    pub(crate) closed_at_ms: Option<i64>,
    #[serde(default)]
    pub(crate) ended: bool,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) linked_commits: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) base_oid: Option<String>,
    pub start: Option<PublicAnchor>,
    pub(crate) parent: Option<String>,
    t3: bool,
    pub(crate) runtime: Option<String>,
    root: Option<PublicAnchor>,
    /// The T3 thread that delegated this whole Run.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delegator: Option<PublicAnchor>,
}

impl Header {
    /// The only evidence a local draft can supply to a delegation check.
    /// Never copy task, commit, usage or registration data into this view.
    pub(crate) fn observe_endpoint(&mut self, e: &EventEnvelope) {
        match &e.payload {
            EventPayload::RunStarted {
                parent_run_id,
                harness_id,
                ..
            } => {
                self.parent.clone_from(parent_run_id);
                self.start = Some(record_digest(e));
                self.t3 = harness_id == T3_DESKTOP;
            }
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::RootRuntimeDeclared(r),
            } => self.runtime = Some(r.runtime_id.clone()),
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::HostedMember(m),
            } => {
                self.root = Some(m.run_thread().clone());
                if let Some(thread) = m.delegated_root() {
                    self.delegator = Some(thread.clone());
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Edge {
    proof: Delegation,
    runtime: String,
    native: bool,
}

#[derive(Default, Debug, Serialize, Deserialize)]
pub(crate) struct Run {
    pub header: Header,
    pub linked: BTreeSet<String>,
    pub affected: BTreeSet<String>,
    pub seeds: BTreeMap<String, Seed>,
    hosts: BTreeMap<String, HostedMember>,
    // The verified thread fixes the actor independently of any request link.
    #[serde(default)]
    thread_hosts: BTreeMap<PublicAnchor, String>,
    #[serde(default)]
    tool_positions: BTreeMap<PublicAnchor, (PublicAnchor, BTreeSet<u64>)>,
    #[serde(default)]
    native_attempts: BTreeMap<PublicAnchor, PublicAnchor>,
    #[serde(default)]
    child_history: bool,
    #[serde(default)]
    tool_transfers: BTreeMap<PublicAnchor, (u64, u64)>,
    subjects: BTreeMap<PublicAnchor, String>,
    evidence: BTreeSet<PublicAnchor>,
    edges: Vec<Edge>,
    pub results: Vec<crate::work::Observation>,
    pub responses: Vec<(PublicAnchor, PublicAnchor)>,
    former: BTreeSet<[u8; 32]>,
}

impl Run {
    pub(crate) fn register_witnesses(&self, owner: &str, out: &mut BTreeSet<[u8; 32]>) {
        out.extend(&self.former);
        for (key, seed) in &self.seeds {
            if let Some(cursor) = &seed.tasks {
                if let Value::Tasks { tasks, shared } = &cursor.value
                    && (*shared || tasks.len() == 1)
                {
                    out.extend(
                        tasks
                            .iter()
                            .map(|t| crate::work::witness(owner, key, &seed.origin, t)),
                    );
                }
            } else if self.linked.len() == 1 {
                out.insert(crate::work::witness(
                    owner,
                    key,
                    &seed.origin,
                    self.linked.first().unwrap(),
                ));
            }
        }
    }

    pub fn has_execution_context(&self) -> bool {
        self.header.t3 || !self.hosts.is_empty()
    }

    pub fn changed(&self) -> bool {
        self.header.delegator.is_some()
            || !self.evidence.is_empty()
            || !self.results.is_empty()
            || !self.responses.is_empty()
    }

    pub(crate) fn delegating_parent(&self) -> Option<&str> {
        self.header.delegator.as_ref()?;
        self.header.parent.as_deref()
    }

    pub fn runtime_for(&self, id: &str) -> Option<String> {
        self.host(id).map(|m| m.runtime_id.clone())
    }

    /// A host declaration alone cannot supply the source of a tool.
    /// The original request's digest is retained in its immutable seed.
    pub(crate) fn bound_hosts(&self) -> Result<impl Iterator<Item = &HostedMember>> {
        for host in self.hosts.values() {
            if !self.header.t3 {
                return Err("host_mismatch");
            }
            let seed = self
                .seeds
                .get(&host.record_id)
                .ok_or("missing_hosted_member")?;
            if seed.tool || seed.origin != host.record_digest || !host.valid_shape() {
                return Err("invalid_hosted_member");
            }
        }
        Ok(self.hosts.values())
    }

    pub(crate) fn needs_native_checks(&self) -> bool {
        self.child_history || !self.native_attempts.is_empty()
    }

    /// Compare against the first request, even if the host declaration
    /// arrived after both versions. Only child history makes a mismatch
    /// relevant, and its bindings determine which requests it covers.
    pub(crate) fn changed_requests(&self, replays: &[&EventEnvelope]) -> Vec<&HostedMember> {
        if !self.child_history {
            return Vec::new();
        }
        replays
            .iter()
            .filter_map(|event| {
                let id = &event.ingest_event_id;
                let host = self.hosts.get(id)?;
                let seed = self.seeds.get(id)?;
                (seed.origin != record_digest(event)).then_some(host)
            })
            .collect()
    }

    pub(crate) fn host(&self, id: &str) -> Option<&HostedMember> {
        let seed = self.seeds.get(id)?;
        if let Some((thread, _)) = seed.attempt.as_ref().and_then(|a| {
            self.tool_positions
                .get(a)
                .or_else(|| self.tool_positions.get(self.native_attempts.get(a)?))
        }) {
            return self.hosts.get(self.thread_hosts.get(thread)?);
        }
        let request = seed
            .request
            .as_ref()
            .and_then(|s| self.subjects.get(s))
            .map_or(id, String::as_str);
        self.hosts.get(request)
    }

    pub fn cursors(&self, owner: &str, id: &str) -> [Cursor; 3] {
        let seed = &self.seeds[id];
        let host = self.host(id);
        let initial = |value: Value| {
            // A native tool's origin already binds its scope. Its agent
            // cursor must not depend on which request arrived first.
            let unlinked_tool = seed.tool && seed.request.is_none();
            let launch = (matches!(value, Value::Agent { .. }) && !unlinked_tool)
                .then_some(host)
                .flatten();
            let scope = serde_json::to_string(&(owner, id, &seed.origin, &value, launch))
                .expect("member scope");
            Cursor {
                key: id.into(),
                digest: PublicAnchor::derive("art-member-v1", &scope),
                value,
            }
        };
        [
            seed.tasks.clone().unwrap_or_else(|| {
                initial(Value::Tasks {
                    tasks: self.linked.iter().cloned().collect(),
                    shared: false,
                })
            }),
            seed.actor.clone().unwrap_or_else(|| {
                initial(Value::Agent {
                    agent: host
                        .filter(|h| h.agent_ref != "unassigned")
                        .map(|m| format!("{owner}:{}", m.agent_ref)),
                })
            }),
            seed.phase
                .clone()
                .unwrap_or_else(|| initial(Value::Phase { phase: None })),
        ]
    }

    fn verify_transfer(&self, id: &str, target: &str, proof: &Delegation) -> Result<Edge> {
        let host = self.host(id).ok_or("missing_delegation")?;
        let positions = self
            .seeds
            .get(id)
            .and_then(|s| s.attempt.as_ref())
            .and_then(|a| self.tool_positions.get(a));
        let within = |n: &u64| (proof.first..=proof.last).contains(n);
        let covered = if let Some((_, ordinals)) = positions {
            ordinals.iter().all(within)
        } else {
            // A response can identify an executor but cannot locate a
            // separately reported Codex tool invocation.
            if self.seeds[id].tool && host.runtime_id == crate::execution::CODEX {
                return Err("invalid_delegation");
            }
            let position = match RecordKey::decode(&host.record_id) {
                Ok(RecordKey::CodexDesktop {
                    record: DesktopRecord::Position(n),
                    ..
                }) => n,
                Ok(RecordKey::CodexDesktop {
                    record: DesktopRecord::Response(_),
                    ..
                }) => host.history.as_ref().ok_or("missing_history")?.ordinal,
                Ok(RecordKey::Antigravity { step, .. }) => step,
                _ => return Err("missing_delegation"),
            };
            within(&position)
        };
        let native = host.native_parent.is_some();
        let (parent, child) = if let Some(parent) = &host.native_parent {
            let key = RecordKey::decode(&host.record_id).map_err(|_| "missing_delegation")?;
            (
                parent.clone(),
                key.anchor().ok_or("missing_delegation")?.clone(),
            )
        } else {
            (host.root_thread.clone(), host.host_thread.clone())
        };
        if target != format!("{}:root", proof.target_run)
            || host.agent_ref == "root"
            || parent != proof.parent_thread
            || child != proof.child_thread
            || host
                .delegation
                .as_ref()
                .is_some_and(|d| *d != proof.delegation)
            || !covered
        {
            return Err("invalid_delegation");
        }
        Ok(Edge {
            proof: proof.clone(),
            runtime: host.runtime_id.clone(),
            native,
        })
    }

    fn apply(&mut self, event: &EventEnvelope, c: &Change) -> Result<()> {
        if !c.valid() || self.header.start.is_none() || !self.evidence.insert(c.evidence.clone()) {
            return Err("invalid_member_change");
        }
        let receipt = record_digest(event);
        let mut touched = BTreeSet::new();
        let mut edge = None;
        for edit in &c.edits {
            let id = &edit.record_id;
            if !self.seeds.contains_key(id) {
                return Err("unknown_member");
            }
            let index = match &edit.after {
                Value::Tasks { tasks, .. } => {
                    if c.reason == Reason::Bind && tasks.iter().any(|t| !self.linked.contains(t)) {
                        return Err("unlinked_member_task");
                    }
                    0
                }
                Value::Agent { agent } => {
                    if let Some(actor) = agent {
                        if actor == &format!("{}:root", event.run_id) {
                            // A missing or delegated hosted subject must never fall back to the storing root.
                            if self.header.t3 && self.host(id).is_none_or(|m| m.agent_ref != "root")
                            {
                                return Err("invalid_delegation");
                            }
                        } else {
                            let d = c.delegation.as_ref().ok_or("missing_delegation")?;
                            edge = Some(self.verify_transfer(id, actor, d)?);
                        }
                    }
                    1
                }
                Value::Phase { .. } => 2,
            };
            if !touched.insert((id, index)) || self.cursors(&event.run_id, id)[index] != edit.before
            {
                return Err("stale_member_binding");
            }
            if c.reason == Reason::Bind && edit.before.key != *id {
                return Err("member_already_bound");
            }
            let cursor = Cursor {
                key: event.ingest_event_id.clone(),
                digest: receipt.clone(),
                value: edit.after.clone(),
            };
            let seed = self.seeds.get_mut(id).expect("checked member");
            match index {
                0 => {
                    if let Value::Tasks { tasks, shared } = &edit.before.value
                        && (*shared || tasks.len() == 1)
                    {
                        self.former.extend(
                            tasks
                                .iter()
                                .map(|t| crate::work::witness(&event.run_id, id, &seed.origin, t)),
                        );
                    }
                    seed.withdrawn_from.clear();
                    if edit.after.tasks().is_empty() {
                        seed.withdrawn_from
                            .extend_from_slice(edit.before.value.tasks());
                    }
                    seed.tasks = Some(cursor);
                }
                1 => {
                    if let Some(attempt) = &seed.attempt {
                        if let Some(d) = &c.delegation {
                            self.tool_transfers
                                .insert(attempt.clone(), (d.first, d.last));
                        } else {
                            self.tool_transfers.remove(attempt);
                        }
                    }
                    if matches!(&edit.after, Value::Agent{agent:Some(actor)} if actor!=&format!("{}:root",event.run_id))
                    {
                        seed.delegated = true;
                    }
                    seed.actor = Some(cursor);
                }
                _ => seed.phase = Some(cursor),
            }
        }
        if edge.is_some() != c.delegation.is_some() {
            return Err("unused_delegation");
        }
        self.edges.extend(edge);
        self.affected.extend(c.tasks().cloned());
        Ok(())
    }

    pub fn observe(&mut self, e: &EventEnvelope) -> Result<()> {
        self.header
            .imports
            .observe(e, self.header.registration.as_deref(), &self.hosts)?;
        self.header.observe_endpoint(e);
        let mut request = None;
        let mut attempt = None;
        let tool = match &e.payload {
            EventPayload::RunStarted {
                base_oid,
                started_at_ms,
                provenance,
                ..
            } => {
                self.header.base_oid.clone_from(base_oid);
                self.header.registered = e
                    .recorded_at_ms
                    .filter(|ms| ms == started_at_ms && provenance.source == "art_cli");
                return Ok(());
            }
            EventPayload::CommitLinked { original_oid, .. } => {
                self.header.linked_commits.insert(original_oid.clone());
                return Ok(());
            }
            EventPayload::RunEnded { ended_at_ms, .. } => {
                self.header.closed_at_ms = Some(*ended_at_ms);
                self.header.ended = true;
                return Ok(());
            }
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::RunRegistration(r),
            } => {
                if e.recorded_at_ms != Some(r.registered_at_ms)
                    || self.header.registration.is_some()
                {
                    return Err("invalid_run_registration");
                }
                self.header.registration = Some(r.clone());
                return Ok(());
            }
            EventPayload::TaskLinked { task_id } => {
                if self.linked.len() == 1 && !self.linked.contains(task_id) {
                    let previous = self.linked.first().unwrap();
                    for (key, seed) in &self.seeds {
                        if seed.tasks.is_none() {
                            self.former.insert(crate::work::witness(
                                &e.run_id,
                                key,
                                &seed.origin,
                                previous,
                            ));
                        }
                    }
                }
                self.linked.insert(task_id.clone());
                return Ok(());
            }
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::HostedMember(m),
            } => {
                self.subjects.insert(m.subject(), m.record_id.clone());
                if let Ok(RecordKey::CodexDesktop { anchor, .. }) = RecordKey::decode(&m.record_id)
                {
                    self.thread_hosts
                        .entry(anchor)
                        .or_insert_with(|| m.record_id.clone());
                }
                self.hosts.insert(m.record_id.clone(), *m.clone());
                return Ok(());
            }
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::CodexMeter(f),
            } => {
                // Only the independently identified native rows can be selected.
                // A process counter or an unassigned residual is not a request.
                if let crate::codex_meter::Reading::Rollout { requests } = &f.reading {
                    for request in requests {
                        let id = request.key(&f.scope).encode();
                        let origin = PublicAnchor::derive(
                            "art-native-member-v1",
                            &serde_json::to_string(&(&f.scope, &f.launch, request))
                                .expect("meter request"),
                        );
                        self.seeds.entry(id).or_insert(Seed {
                            origin,
                            tool: false,
                            request: None,
                            attempt: None,
                            delegated: false,
                            withdrawn_from: vec![],
                            tasks: None,
                            actor: None,
                            phase: None,
                        });
                    }
                }
                return Ok(());
            }
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::MemberChange(c),
            } => return self.apply(e, c),
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::WorkResult(f),
            } => return self.observe_work(e, f),
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::PlannerBinding(r),
            } => {
                self.responses.push((r.response.clone(), r.subject.clone()));
                return Ok(());
            }
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::GeminiResponse(r),
            } => {
                self.responses.push((r.response.clone(), r.subject.clone()));
                return Ok(());
            }
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::Outcome(f),
            } => match f.as_ref() {
                crate::outcomes::Fact::CodexChildHistory(_) => {
                    self.child_history = true;
                    return Ok(());
                }
                crate::outcomes::Fact::ToolAttempt {
                    request: link,
                    attempt: key,
                    call,
                    ..
                } => {
                    // The outcome graph checks scope, call and retry lineage.
                    // Share the verified thread, never the initiation position.
                    self.native_attempts
                        .insert(key.clone(), crate::outcomes::native_attempt(call));
                    request.clone_from(link);
                    attempt = Some(key.clone());
                    true
                }
                crate::outcomes::Fact::CodexToolPosition {
                    attempt,
                    thread,
                    ordinal,
                    ..
                } => {
                    // A later observation of the same call must satisfy the
                    // active delegation just as an earlier one must.
                    if self
                        .tool_transfers
                        .get(attempt)
                        .is_some_and(|&(first, last)| !(first..=last).contains(ordinal))
                    {
                        return Err("invalid_delegation");
                    }
                    self.tool_positions
                        .entry(attempt.clone())
                        .or_insert_with(|| (thread.clone(), BTreeSet::new()))
                        .1
                        .insert(*ordinal);
                    return Ok(());
                }
                _ => return Ok(()),
            },
            // A later Desktop result refines the original member. It cannot
            // acquire another agent, phase or work item of its own.
            EventPayload::ToolCallCompleted { .. }
                if crate::adapters::codex::tools::is_update(e) =>
            {
                return Ok(());
            }
            EventPayload::ToolCallCompleted { .. } => true,
            EventPayload::RequestCompleted { provenance, .. }
                if provenance.metric_mode == MetricMode::Delta
                    && provenance.scope != MetricScope::RunTree
                    && RecordKey::decode(&e.ingest_event_id).is_ok_and(|k| {
                        k.names_request()
                            && k.entity(&e.run_id) == format!("{}:{}", e.run_id, e.ingest_event_id)
                            && !(provenance.scope == MetricScope::RunSelf
                                && provenance.source == crate::identity::CODEX_DESKTOP)
                    }) =>
            {
                false
            }
            _ => return Ok(()),
        };
        self.seeds
            .entry(e.ingest_event_id.clone())
            .or_insert_with(|| Seed {
                origin: record_digest(e),
                tool,
                request,
                attempt,
                delegated: false,
                withdrawn_from: vec![],
                tasks: None,
                actor: None,
                phase: None,
            });
        Ok(())
    }
}

/// Cross-file checks are deferred until the complete dataset is available.
/// Keep revoked endpoints too. They remain dependencies of the history.
#[derive(Default)]
pub(crate) struct Graph {
    work: crate::work::Graph,
    tasks: BTreeMap<String, BTreeSet<String>>,
    headers: BTreeMap<String, Header>,
    edges: Vec<(String, Edge)>,
}

impl Graph {
    pub fn add(&mut self, id: &str, run: &Run) {
        self.work.add(id, run);
        self.tasks.insert(id.to_owned(), run.linked.clone());
        self.headers.insert(id.to_owned(), run.header.clone());
        self.edges
            .extend(run.edges.iter().cloned().map(|e| (id.to_owned(), e)));
    }

    pub fn check(self) -> Result<()> {
        self.check_with_drafts(BTreeMap::new())
    }

    pub(crate) fn check_with_drafts(mut self, drafts: BTreeMap<String, Header>) -> Result<()> {
        self.work.check(&self.headers)?;
        crate::registration::check(&self.headers, &self.tasks)?;
        // Only delegation and ancestry may use local structural evidence.
        for (id, header) in drafts {
            if self.headers.insert(id, header).is_some() {
                return Err("run_is_draft");
            }
        }
        // Siblings must agree even before the parent's first measurement.
        let mut parents = BTreeMap::new();
        for (id, child) in &self.headers {
            let Some(thread) = &child.delegator else {
                continue;
            };
            let owner = child.parent.as_ref().ok_or("invalid_delegation")?;
            let parent = self.headers.get(owner).ok_or("missing_member_endpoint")?;
            if !parent.t3
                || parent.start.is_none()
                || parent.root.as_ref().is_some_and(|t| t != thread)
                || parents
                    .insert(owner, thread)
                    .is_some_and(|old| old != thread)
            {
                return Err("invalid_member_endpoint");
            }
            self.check_ancestry(id)?;
        }
        let mut threads = BTreeMap::new();
        for (owner, edge) in &self.edges {
            let d = &edge.proof;
            let child = self
                .headers
                .get(&d.target_run)
                .ok_or("missing_member_endpoint")?;
            if !child.t3
                || child.parent.as_ref() != Some(owner)
                || child.start.as_ref() != Some(&d.target_start)
                || child.runtime.as_ref() != Some(&edge.runtime)
                || (!edge.native && child.root.as_ref().is_some_and(|t| t != &d.child_thread))
                || threads
                    .insert(&d.target_run, &d.child_thread)
                    .is_some_and(|prev| prev != &d.child_thread)
            {
                return Err("invalid_member_endpoint");
            }
            self.check_ancestry(&d.target_run)?;
        }
        Ok(())
    }

    fn check_ancestry(&self, child: &str) -> Result<()> {
        let mut seen = BTreeSet::new();
        let mut current = Some(child);
        while let Some(id) = current {
            if !seen.insert(id) {
                return Err("member_delegation_cycle");
            }
            current = self.headers.get(id).and_then(|h| h.parent.as_deref());
        }
        Ok(())
    }
}
