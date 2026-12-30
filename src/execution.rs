//! The host relates a launch to an agent. Only native requests establish work.
//! Keep public, replayable facts separate from private launch observations.
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::identity::{
    ANTIGRAVITY, AntigravityPart, CODEX_DESKTOP, DesktopRecord, PublicAnchor, RecordKey,
};
use crate::schema::{EventEnvelope, EventPayload, ExecutionFact, MetricMode, MetricScope};

mod ownership;
mod timeline;
pub(crate) use ownership::Ownership;
pub use timeline::T3Run;

pub const CLAUDE: &str = "anthropic/claude-code";
pub const CODEX: &str = "openai/codex";

/// Keep native Claude message identifiers off the public T3 ledger.
pub fn claude_message(id: &str) -> PublicAnchor {
    PublicAnchor::derive("art-claude-message-v1", id)
}

/// Keep native compaction request identifiers off the public T3 ledger.
pub fn claude_compaction(id: &str) -> PublicAnchor {
    PublicAnchor::derive("art-claude-compaction-v1", id)
}
pub const ANTIGRAVITY_RUNTIME: &str = "google/antigravity";

pub(crate) const MEMBER_KEYS: &[&str] = &[
    "kind",
    "record_id",
    "record_digest",
    "runtime_id",
    "runtime_version",
    "native_parent",
    "agent_ref",
    "instance",
    "session",
    "host_thread",
    "root_thread",
    "delegation",
    "cli_thread",
    "response",
    "history",
];

/// Evidence for exactly one request kept in this Run. All references other
/// than the canonical record key and the bounded local agent label are opaque.
/// A CLI thread reference reserves the alternate meter. It does not assert
/// that a particular CLI execution or its usage was observed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostedMember {
    pub record_id: String,
    pub record_digest: PublicAnchor,
    pub runtime_id: String,
    pub runtime_version: Option<String>,
    /// First-level Codex delegation. T3 delegations use distinct host threads.
    pub native_parent: Option<PublicAnchor>,
    pub agent_ref: String,
    pub instance: PublicAnchor,
    pub session: PublicAnchor,
    pub host_thread: PublicAnchor,
    pub root_thread: PublicAnchor,
    pub delegation: Option<PublicAnchor>,
    pub cli_thread: Option<PublicAnchor>,
    pub response: Option<PublicAnchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<History>,
}

/// A suffix after a verified Codex revert. Neither file names nor native
/// identifiers are part of the exported representation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct History {
    pub log: PublicAnchor,
    pub predecessor: PublicAnchor,
    pub boundary: PublicAnchor,
    pub first: u64,
    pub ordinal: u64,
}

/// Private, input-only Codex revert metadata. The hosted writer and a
/// later Desktop replay must use exactly the same boundary commitment.
#[derive(Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct HistoryBase {
    pub thread_id: String,
    pub end_ordinal_exclusive: u64,
    pub end_byte_offset: u64,
}

impl std::fmt::Debug for HistoryBase {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("HistoryBase(..)")
    }
}

impl HistoryBase {
    fn anchor(instance: &PublicAnchor, log: &str) -> PublicAnchor {
        PublicAnchor::derive(
            "art-codex-rollout-v1",
            &serde_json::to_string(&(instance, log)).expect("scoped rollout"),
        )
    }

    pub fn bind(&self, instance: &PublicAnchor, rollout: &str, ordinal: u64) -> History {
        History {
            log: Self::anchor(instance, rollout),
            predecessor: Self::anchor(instance, &self.thread_id),
            boundary: self.boundary(instance),
            first: self.end_ordinal_exclusive,
            ordinal,
        }
    }

    pub(crate) fn matches(&self, instance: &PublicAnchor, history: &History) -> bool {
        history.first == self.end_ordinal_exclusive
            && history.predecessor == Self::anchor(instance, &self.thread_id)
            && history.boundary == self.boundary(instance)
    }

    fn boundary(&self, instance: &PublicAnchor) -> PublicAnchor {
        PublicAnchor::derive(
            "art-codex-base-v1",
            &serde_json::to_string(&(
                instance,
                &self.thread_id,
                self.end_ordinal_exclusive,
                self.end_byte_offset,
            ))
            .expect("scoped boundary"),
        )
    }
}

/// Do not let a different importing machine alter the observed fact.
pub fn record_digest(record: &EventEnvelope) -> PublicAnchor {
    let mut record = record.clone();
    if let Some(p) = record.payload.provenance_mut() {
        p.producer_instance_id.clear();
    }
    PublicAnchor::derive(
        "art-hosted-record-v1",
        &serde_json::to_string(&record).expect("JSON record"),
    )
}

impl HostedMember {
    pub fn valid_shape(&self) -> bool {
        let Ok(key) = RecordKey::decode(&self.record_id) else {
            return false;
        };
        if self.runtime_version.as_deref().is_some_and(|v| {
            self.runtime_id != CODEX || !crate::adapters::preview::valid_version(v)
        }) {
            return false;
        }
        let actor = if self.agent_ref == "unassigned" {
            self.delegation.is_none()
                && self.native_parent.is_none()
                && self.host_thread != self.root_thread
        } else if self.agent_ref == "root" {
            // The root of an ART Run can itself be a T3 delegate. Only a
            // Claude Code timeline records that relation on its own Run.
            self.native_parent.is_none()
                && (self.host_thread == self.root_thread) == self.delegation.is_none()
                && (self.delegation.is_none() || self.runtime_id == CLAUDE)
        } else {
            self.delegation.is_some()
                && (self.host_thread == self.root_thread) == self.native_parent.is_some()
                && self
                    .agent_ref
                    .strip_prefix("child-")
                    .is_some_and(|n| n.parse::<u32>().is_ok_and(|k| k > 0 && k.to_string() == n))
        };
        actor
            && match key {
                RecordKey::CodexDesktop { record, anchor } => {
                    let identified = match (record, &self.history) {
                        (DesktopRecord::Position(_), None) => true,
                        (DesktopRecord::Response(key), Some(h)) => {
                            key == self.subject()
                                && self.runtime_version.as_deref().is_some_and(|v| {
                                    crate::observations::CODEX_HISTORY_VERSIONS.contains(&v)
                                })
                                && h.log != h.predecessor
                                && h.first < h.ordinal
                        }
                        _ => false,
                    };
                    let valid_parent = match &self.native_parent {
                        Some(parent) => parent == &self.session && &anchor != parent,
                        None => self.session == anchor,
                    };
                    self.runtime_id == CODEX
                        && identified
                        && valid_parent
                        && self.cli_thread.is_some()
                        && self.response.is_some()
                }
                RecordKey::ClaudeTranscript(
                    crate::identity::TranscriptRecord::Message(id)
                    | crate::identity::TranscriptRecord::CompactRequest(id),
                ) => {
                    self.runtime_id == CLAUDE
                        && PublicAnchor::parse(&id).is_ok()
                        && self.agent_ref == "root"
                        && self.history.is_none()
                        && self.cli_thread.is_none()
                        && self.response.is_none()
                }
                RecordKey::Antigravity {
                    part: AntigravityPart::Request,
                    anchor,
                    ..
                } => {
                    self.runtime_id == ANTIGRAVITY_RUNTIME
                        && self.history.is_none()
                        && self.native_parent.is_none()
                        && self.session == anchor
                        && self.cli_thread.is_none()
                        && self.response.is_none()
                }
                _ => false,
            }
    }

    /// The T3 thread that anchors this Run. A delegate that has its own Run
    /// keeps its own thread. `root_thread` then names the delegating thread.
    pub(crate) fn run_thread(&self) -> &PublicAnchor {
        if self.agent_ref == "root" {
            &self.host_thread
        } else {
            &self.root_thread
        }
    }

    /// The delegating thread, when this Run records only the delegate.
    pub(crate) fn delegated_root(&self) -> Option<&PublicAnchor> {
        (self.agent_ref == "root" && self.delegation.is_some()).then_some(&self.root_thread)
    }

    pub(crate) fn native_source(
        &self,
        anchor: Option<&str>,
    ) -> Option<(&'static str, MetricScope)> {
        match self.runtime_id.as_str() {
            CODEX => Some((CODEX_DESKTOP, MetricScope::Request)),
            CLAUDE if anchor == Some(self.session.as_str()) => {
                Some((crate::identity::CLAUDE_TRANSCRIPT, MetricScope::RunSelf))
            }
            ANTIGRAVITY_RUNTIME => Some((ANTIGRAVITY, MetricScope::RunSelf)),
            _ => None,
        }
    }

    pub(crate) fn matches(&self, record: &EventEnvelope) -> bool {
        let EventPayload::RequestCompleted { provenance, .. } = &record.payload else {
            return false;
        };
        self.native_source(record.source_anchor())
            == Some((provenance.source.as_str(), provenance.scope))
            && provenance.metric_mode == MetricMode::Delta
            && self.record_digest == record_digest(record)
    }
}

pub(crate) fn member(event: &EventEnvelope) -> Option<&HostedMember> {
    if let EventPayload::ExecutionEvidence {
        fact: ExecutionFact::HostedMember(member),
    } = &event.payload
    {
        Some(member)
    } else {
        None
    }
}

/// The same restriction is enforced by the lock, the catalog and offline
/// validation. A possible CLI overlap blocks the second source in either order.
pub(crate) fn meter_anchors(
    event: &EventEnvelope,
) -> impl Iterator<Item = (&str, std::borrow::Cow<'_, str>)> {
    use std::borrow::Cow;
    let anchors = if let Some(f) = crate::codex_meter::fact(event) {
        let s = &f.scope;
        // Reserve unscoped aliases against earlier and hosted readers.
        // Verified provider instances can still own distinct meters.
        let source = match s.primary {
            crate::codex_meter::Primary::Cli => crate::identity::CODEX_CLI,
            crate::codex_meter::Primary::Native => CODEX_DESKTOP,
        };
        [
            Some(("codex_meter", s.cli_thread.as_str())),
            Some(("codex_meter", s.native_thread.as_str())),
            Some((source, s.meter.as_str())),
        ]
    } else if let Some(thread) = member(event).and_then(|m| m.cli_thread.as_ref()) {
        [Some((CODEX_DESKTOP, thread.as_str())), None, None]
    } else {
        [event.source().zip(event.source_anchor()), None, None]
    };
    // Keep this namespace separate from source ownership. A header,
    // empty range or pending tool establishes no usage overlap.
    let measurement = match (&event.payload, event.source()) {
        (
            EventPayload::RequestCompleted {
                counter_stream: Some(key),
                ..
            },
            Some(crate::identity::CODEX_CLI),
        ) => key
            .desktop_thread
            .as_ref()
            .map(|s| (crate::identity::CODEX_CLI, s.as_str())),
        (_, Some(CODEX_DESKTOP)) if event.is_codex_measurement() => {
            event.source_anchor().map(|s| (CODEX_DESKTOP, s))
        }
        _ => None,
    };
    anchors
        .into_iter()
        .flatten()
        .map(|(s, a)| (s, Cow::Borrowed(a)))
        .chain(measurement.map(|(s, a)| (s, Cow::Owned(format!("codex-usage:{a}")))))
}

/// Read-only preview of the incoming claims. Use the published layout,
/// without creating a catalog, active pointer, producer or write lock.
/// The writer repeats the ownership checks in its normal transaction.
pub fn check_other_claims<'a>(
    root: &Path,
    run: &str,
    incoming: impl Iterator<Item = &'a EventEnvelope>,
) -> Result<(), String> {
    check_other_claims_with_desktop(root, run, incoming, &[])
}

/// Include the same per-anchor Codex Desktop overlap checks used inside
/// the writer lock. Scan each published file once, without a catalog.
///
/// # Errors
/// Rejects unreadable records, conflicting claims and ambiguous usage.
pub fn check_other_claims_with_desktop<'a>(
    root: &Path,
    run: &str,
    incoming: impl Iterator<Item = &'a EventEnvelope>,
    desktop: &[(
        crate::adapters::codex::DesktopFilter,
        &crate::adapters::codex::Diagnostics,
    )],
) -> Result<(), String> {
    check_timeline_claims(root, run, incoming, desktop, std::iter::empty())
}

/// Include pending targets when validating the final shape of a timeline.
/// Claims against held files remain specific to the current destination.
///
/// # Errors
/// Rejects conflicts in the combined plan before the first target is written.
pub fn check_timeline_claims<'a>(
    root: &Path,
    run: &str,
    incoming: impl Iterator<Item = &'a EventEnvelope>,
    desktop: &[(
        crate::adapters::codex::DesktopFilter,
        &crate::adapters::codex::Diagnostics,
    )],
    planned: impl Iterator<Item = &'a [EventEnvelope]>,
) -> Result<(), String> {
    use crate::layout::{ReadLayout, repo_sources, repos_dir};
    let repos = repos_dir(root);
    let mut layout = ReadLayout::new(&repos);
    let files = repo_sources(&mut layout, None).map_err(|err| err.into_message())?;
    let mut claims = HashSet::new();
    let mut meters = HashMap::new();
    let mut ownership = Ownership::default();
    for batch in planned {
        for event in batch {
            ownership.observe(event)?;
        }
        for (range, diag) in desktop {
            if let Some(anchor) = diag.source_anchor.as_deref()
                && batch
                    .iter()
                    .any(|e| e.source() == Some(CODEX_DESKTOP) && e.source_anchor() == Some(anchor))
            {
                diag.check_other_desktop_records(range, batch)
                    .map_err(|_| "ambiguous_usage_overlap")?;
            }
        }
    }
    for event in incoming {
        ownership.observe(event)?;
        claims.extend(
            crate::identity::claims(event)
                .iter()
                .map(crate::identity::Claim::key),
        );
        for (source, anchor) in meter_anchors(event) {
            meters.insert(anchor, source);
        }
    }
    for file in files.runs {
        let same = file.file_stem().and_then(|s| s.to_str()) == Some(run);
        let contents = std::fs::read_to_string(&file).map_err(|_| "unreadable_run")?;
        let mut anchors = HashSet::new();
        for line in contents.lines().filter(|s| !s.trim().is_empty()) {
            let held: EventEnvelope = serde_json::from_str(line).map_err(|_| "invalid_run")?;
            ownership.observe(&held)?;
            if same {
                continue;
            }
            if !desktop.is_empty()
                && held.source() == Some(CODEX_DESKTOP)
                && let Some(anchor) = held.source_anchor()
            {
                anchors.insert(anchor.to_owned());
            }
            if meter_anchors(&held)
                .any(|(s, a)| meters.get(&a).is_some_and(|claimed| *claimed != s))
                || crate::identity::claims(&held)
                    .iter()
                    .any(|c| claims.contains(&c.key()))
            {
                return Err("conflicting_host_claim".into());
            }
        }
        for (range, diag) in desktop {
            if diag
                .source_anchor
                .as_ref()
                .is_some_and(|a| anchors.contains(a))
            {
                diag.check_other_desktop_usage(range, &contents)
                    .map_err(|_| "ambiguous_usage_overlap")?;
            }
        }
    }
    ownership.check().map_err(str::to_owned)
}

/// Resolve a complete Run independent of file order. No implicit inheritance,
/// changes of thread, aliases or alternate owners in this generation.
pub(crate) fn check_run(
    t3: bool,
    records: &HashMap<String, EventEnvelope>,
) -> Result<(), &'static str> {
    if !t3 {
        return Err("host_mismatch");
    }
    let mut declaration = None;
    let mut parent = false;
    let mut targets = HashSet::new();
    let mut hosts = Vec::new();
    let mut subjects = HashMap::new();
    for event in records.values() {
        if let EventPayload::ExecutionEvidence {
            fact: ExecutionFact::RootRuntimeDeclared(r),
        } = &event.payload
        {
            declaration = Some(r.runtime_id.as_str());
        }
        if let EventPayload::RunStarted { parent_run_id, .. } = &event.payload {
            parent = parent_run_id.is_some();
        }
        let Some(m) = member(event) else { continue };
        if subjects.insert(m.subject(), m).is_some() {
            return Err("duplicate_hosted_subject");
        }
        let Some(target) = records.get(&m.record_id) else {
            return Err("missing_hosted_member");
        };
        if !m.valid_shape() || !m.matches(target) || !targets.insert(&m.record_id) {
            return Err("invalid_hosted_member");
        }
        hosts.push((m, target.source_anchor().ok_or("missing_hosted_anchor")?));
    }
    if !parent && hosts.iter().any(|(m, _)| m.delegated_root().is_some()) {
        return Err("invalid_delegation");
    }
    let root = check_host_sources(
        declaration,
        hosts.into_iter(),
        records.values().filter_map(crate::outcomes::fact),
    )?;
    crate::observations::check_targets(records, &subjects, root)?;
    if records.values().any(|e| {
        e.source()
            .is_some_and(|src| src != crate::identity::ART_CLI)
            && !targets.contains(&e.ingest_event_id)
    }) {
        return Err("unverified_host_selection");
    }
    Ok(())
}

/// Both readers bind native records first. Validate the resulting graph as
/// a unit so an unrelated delegated child never determines the root runtime.
pub(crate) fn check_host_sources<'a>(
    declaration: Option<&str>,
    hosts: impl Iterator<Item = (&'a HostedMember, &'a str)> + Clone,
    facts: impl Iterator<Item = &'a crate::outcomes::Fact> + Clone,
) -> Result<Option<&'a PublicAnchor>, &'static str> {
    let timeline = timeline::validate(hosts.clone().map(|(m, _)| m), facts)?;
    let mut root = timeline.thread;
    let mut agents = HashMap::new();
    let mut host_threads = HashMap::new();
    let mut anchors = HashMap::new();
    let mut delegations = HashMap::new();
    let mut responses = HashSet::new();
    let mut native_root = None;
    let mut branches = ownership::Branches::default();
    let mut positions = HashSet::new();
    for (m, anchor) in hosts {
        let observed = timeline.assigned.contains(&m.subject());
        if m.runtime_id == CLAUDE && !observed {
            return Err("invalid_t3_timeline");
        }
        if let Some(h) = &m.history {
            branches.observe(h, anchor, &m.instance)?;
            if !positions.insert((&h.log, h.ordinal)) {
                return Err("conflicting_history");
            }
        }
        // Unknown actors have no shared identity. Keep each disjoint
        // thread separate until a verified delegation resolves it.
        let agent = if m.agent_ref == "unassigned" {
            m.host_thread.as_str()
        } else {
            m.agent_ref.as_str()
        };
        if m.native_parent.is_some() {
            let expected = (&m.instance, &m.session);
            if native_root.replace(expected).is_some_and(|r| r != expected) {
                return Err("conflicting_native_parent");
            }
        }
        let context = (
            &m.runtime_id,
            &m.instance,
            &m.host_thread,
            &m.session,
            &m.cli_thread,
            anchor,
            &m.delegation,
            &m.root_thread,
        );
        if root
            .replace(m.run_thread())
            .is_some_and(|r| r != m.run_thread())
            || agents
                .insert(agent, context)
                .is_some_and(|old| old != context)
            || anchors
                .insert(anchor, agent)
                .is_some_and(|old| old != agent)
            || (m.native_parent.is_none()
                && host_threads
                    .insert(&m.host_thread, agent)
                    .is_some_and(|old| old != agent))
            || m.delegation
                .as_ref()
                .is_some_and(|d| delegations.insert(d, agent).is_some_and(|old| old != agent))
        {
            return Err("conflicting_host_binding");
        }
        if let Some(id) = &m.response
            && !responses.insert(id)
        {
            return Err("duplicate_hosted_response");
        }
    }
    if let Some((runtime, instance)) = timeline.provider
        && (declaration.is_some_and(|expected| expected != runtime)
            || agents
                .get("root")
                .is_some_and(|m| m.0 != runtime || m.1 != instance))
    {
        return Err("root_runtime_mismatch");
    }
    if let (Some(expected), Some(actual)) = (declaration, agents.get("root"))
        && expected != actual.0
    {
        return Err("root_runtime_mismatch");
    }
    if let Some((instance, session)) = native_root
        && (declaration.is_some_and(|id| id != CODEX)
            || agents
                .get("root")
                .is_some_and(|root| root.0 != CODEX || root.1 != instance || root.3 != session))
    {
        return Err("conflicting_native_parent");
    }
    branches.check()?;
    Ok(root)
}
