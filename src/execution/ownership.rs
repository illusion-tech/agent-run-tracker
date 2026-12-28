//! Claims that cannot be decided by comparing two individual record IDs.
//! Keep only public admission metadata, never source logs or counters.
use crate::{
    identity::{CODEX_DESKTOP, PublicAnchor, RecordKey, desktop_request_position},
    outcomes::{self, Fact},
    schema::{EventEnvelope, EventPayload, MetricScope},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Default, Serialize, Deserialize)]
struct Native {
    // Ordinary Desktop record IDs cannot establish branch identity.
    positions: HashMap<String, String>,
    // For reverted responses, the binding knows the log and ordinal.
    // The response ID on its own does not identify a native position.
    bound: HashSet<String>,
    summary: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Launch {
    provider: Option<PublicAnchor>,
    owners: HashSet<String>,
    measured: HashSet<String>,
    subjects: HashSet<PublicAnchor>,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Ownership {
    native: HashMap<String, Native>,
    tools: crate::adapters::codex::tools::Ledger,
    tool_owners: HashMap<String, String>,
    native_attempts: HashMap<PublicAnchor, (PublicAnchor, Option<PublicAnchor>)>,
    #[serde(default)]
    prefixes: HashMap<PublicAnchor, PublicAnchor>,
    #[serde(default)]
    planners: crate::observations::planner::Ledger,
    sessions: HashMap<PublicAnchor, PublicAnchor>,
    branches: Branches,
    cli: HashMap<String, PublicAnchor>,
    desktop: HashMap<PublicAnchor, String>,
    launches: HashMap<PublicAnchor, BTreeMap<u64, Launch>>,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Branches {
    origins: HashMap<PublicAnchor, (PublicAnchor, PublicAnchor, u64, String, PublicAnchor)>,
}
impl Branches {
    pub(super) fn observe(
        &mut self,
        h: &super::History,
        anchor: &str,
        instance: &PublicAnchor,
    ) -> Result<(), &'static str> {
        let origin = (
            h.predecessor.clone(),
            h.boundary.clone(),
            h.first,
            anchor.to_owned(),
            instance.clone(),
        );
        if self
            .origins
            .insert(h.log.clone(), origin.clone())
            .is_some_and(|previous| previous != origin)
        {
            return Err("conflicting_history");
        }
        Ok(())
    }
    pub(super) fn check(&self) -> Result<(), &'static str> {
        let mut done = HashSet::new();
        for log in self.origins.keys() {
            let mut path = HashSet::new();
            let mut cursor = log;
            while let Some((previous, _, _, thread, instance)) = self.origins.get(cursor) {
                if self
                    .origins
                    .get(previous)
                    .is_some_and(|(_, _, _, parent, source)| thread != parent || instance != source)
                {
                    return Err("conflicting_history");
                }
                if done.contains(cursor) {
                    break;
                }
                if !path.insert(cursor) {
                    return Err("cyclic_history");
                }
                cursor = previous;
            }
            done.extend(path);
        }
        Ok(())
    }
}

impl Ownership {
    fn alias(&mut self, cli: &str, desktop: &PublicAnchor) -> Result<(), &'static str> {
        if self.cli.get(cli).is_some_and(|old| old != desktop)
            || self.desktop.get(desktop).is_some_and(|old| old != cli)
        {
            return Err("anchor_source_conflict");
        }
        self.cli.insert(cli.to_owned(), desktop.clone());
        self.desktop.insert(desktop.clone(), cli.to_owned());
        Ok(())
    }

    pub(crate) fn observe(&mut self, event: &EventEnvelope) -> Result<(), &'static str> {
        self.tools.observe(event)?;
        if let Some(fact) = outcomes::fact(event) {
            for claim in fact.tool_owners() {
                if self
                    .tool_owners
                    .insert(claim.key(), event.run_id.clone())
                    .is_some_and(|owner| owner != event.run_id)
                {
                    return Err("conflicting_desktop_tool");
                }
            }
            // An initiation can move in a new snapshot of the same log.
            // A different branch cannot take over its scoped native ID.
            if let Fact::CodexToolPosition {
                attempt,
                thread,
                log,
                ..
            } = fact
                && self
                    .native_attempts
                    .insert(attempt.clone(), (thread.clone(), log.clone()))
                    .is_some_and(|(t, l)| t != *thread || l != *log)
            {
                return Err("conflicting_tool_call");
            }
        }
        self.planners.observe(event)?;
        if let Some(Fact::CodexTurn { prefix, .. }) = outcomes::fact(event) {
            for (key, digest) in prefix {
                if self
                    .prefixes
                    .insert(key.clone(), digest.clone())
                    .is_some_and(|old| old != *digest)
                {
                    return Err("ambiguous_usage_overlap");
                }
            }
        }
        if let Some(Fact::T3Run(r)) = outcomes::fact(event)
            && let Some(instance) = &r.instance
        {
            let launch = self
                .launches
                .entry(r.root_thread.clone())
                .or_default()
                .entry(r.ordinal)
                .or_default();
            if launch
                .provider
                .replace(instance.clone())
                .is_some_and(|old| old != *instance)
            {
                return Err("invalid_t3_timeline");
            }
            launch.owners.insert(event.run_id.clone());
            if !r.subjects.is_empty() {
                launch.measured.insert(event.run_id.clone());
            }
            launch.subjects.extend(r.subjects.iter().cloned());
        }
        if let Some(m) = super::member(event) {
            self.sessions.insert(m.subject(), m.session.clone());
        }
        if let EventPayload::RequestCompleted {
            counter_stream: Some(stream),
            ..
        } = &event.payload
            && let Some(desktop) = &stream.desktop_thread
        {
            self.alias(&stream.source_anchor, desktop)?;
        }
        if let Some(m) = super::member(event)
            && let Ok(RecordKey::CodexDesktop { anchor, .. }) = RecordKey::decode(&m.record_id)
        {
            let thread = self.native.entry(anchor.to_string()).or_default();
            if let Some(h) = &m.history {
                self.branches.observe(h, anchor.as_str(), &m.instance)?;
                thread
                    .bound
                    .insert(crate::identity::rollout_position(&h.log, h.ordinal));
            } else {
                thread.bound.insert(m.record_id.clone());
            }
        }
        if event.source() == Some(CODEX_DESKTOP)
            && let Some(anchor) = event.source_anchor()
        {
            let thread = self.native.entry(anchor.to_owned()).or_default();
            match &event.payload {
                EventPayload::RequestCompleted { provenance, .. } => {
                    thread.summary |= provenance.scope == MetricScope::RunSelf;
                    // A position may hold a legacy summary as well as a
                    // request. Neither can serve as a tool initiation.
                    if let Some(position) = desktop_request_position(event)
                        && thread
                            .positions
                            .insert(position, event.run_id.clone())
                            .is_some_and(|old| old != event.run_id)
                    {
                        return Err("conflicting_host_claim");
                    }
                }
                EventPayload::DesktopUsage { usage: Some(_), .. } => thread.summary = true,
                _ => (),
            }
        }
        Ok(())
    }

    pub(crate) fn check(&self) -> Result<(), &'static str> {
        self.branches.check()?;
        self.tools.check(
            self.native
                .values()
                .flat_map(|thread| thread.positions.keys().chain(&thread.bound)),
        )?;
        self.planners.check()?;
        for thread in self.native.values() {
            if !thread.bound.is_empty()
                && (thread.summary || thread.positions.keys().any(|k| !thread.bound.contains(k)))
            {
                // A plain Desktop position may come from a reverted suffix.
                // Without a binding it cannot prove a distinct response,
                // even when only the ordinary writer saw the branch.
                return Err("ambiguous_usage_overlap");
            }
        }
        for launches in self.launches.values() {
            let mut seen = HashMap::new();
            let mut previous = None;
            let mut session = None;
            let mut last = None;
            let mut uncertain = false;
            let mut segment = 0;
            let mut measured_owner = None;
            for (&ordinal, row) in launches {
                if previous != row.provider.as_ref() || last.is_some_and(|n| n + 1 != ordinal) {
                    segment += 1;
                    previous = row.provider.as_ref();
                    session = None;
                    uncertain = false;
                }
                last = Some(ordinal);
                let mut actual = None;
                for current in row.subjects.iter().filter_map(|id| self.sessions.get(id)) {
                    if actual.replace(current).is_some_and(|s| s != current) {
                        return Err("invalid_t3_timeline");
                    }
                }
                if let Some(current) = actual {
                    if uncertain || session.is_some_and(|s| s != current) {
                        segment += 1;
                    }
                    session = Some(current);
                    uncertain = false;
                } else {
                    // A file-less turn can later reveal a restart. Do not
                    // irrevocably assign work on both sides to one owner.
                    uncertain |= session.is_some();
                }
                // An established owner boundary survives a later backfill
                // even when the instance and native session never change.
                if let Some(owner) = row.measured.iter().next() {
                    if row.measured.len() != 1 {
                        return Err("invalid_t3_timeline");
                    }
                    if measured_owner
                        .replace(owner)
                        .is_some_and(|old| old != owner)
                    {
                        segment += 1;
                    }
                }
                // A file-less placeholder limits the proposed order only
                // until independent measurement establishes the true owner.
                let owners = if row.measured.is_empty() {
                    &row.owners
                } else {
                    &row.measured
                };
                for run in owners {
                    if seen.insert(run, segment).is_some_and(|s| s != segment) {
                        return Err("invalid_t3_timeline");
                    }
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::History;

    fn key(s: &str) -> PublicAnchor {
        PublicAnchor::derive("test", s)
    }

    #[test]
    fn explicit_cli_aliases_are_one_to_one_across_batches() {
        let mut claims = Ownership::default();
        claims.alias("cli-a", &key("desktop-a")).unwrap();
        let encoded = serde_json::to_string(&claims).unwrap();
        let mut restored: Ownership = serde_json::from_str(&encoded).unwrap();
        restored.alias("cli-a", &key("desktop-a")).unwrap();
        assert_eq!(
            restored.alias("cli-b", &key("desktop-a")),
            Err("anchor_source_conflict")
        );
        assert_eq!(
            restored.alias("cli-a", &key("desktop-b")),
            Err("anchor_source_conflict")
        );
        restored.alias("cli-b", &key("desktop-b")).unwrap();
    }

    #[test]
    fn a_rollout_has_one_origin_and_cannot_inherit_from_its_own_suffix() {
        let h = History {
            log: key("x"),
            predecessor: key("y"),
            boundary: key("120"),
            first: 2,
            ordinal: 3,
        };
        let instance = key("provider");
        let mut claims = Branches::default();
        claims.observe(&h, "a", &instance).unwrap();
        let later = History {
            ordinal: 4,
            ..h.clone()
        };
        claims.observe(&later, "a", &instance).unwrap();
        claims.check().unwrap();
        let wrong = History {
            boundary: key("160"),
            ..later
        };
        assert_eq!(
            claims.observe(&wrong, "a", &instance),
            Err("conflicting_history")
        );
        let parent = History {
            log: key("y"),
            predecessor: key("x"),
            ..h.clone()
        };
        for pair in [[&h, &parent], [&parent, &h]] {
            let mut claims = Branches::default();
            for row in pair {
                claims.observe(row, "a", &instance).unwrap();
            }
            assert_eq!(claims.check(), Err("cyclic_history"));
        }
    }
}
