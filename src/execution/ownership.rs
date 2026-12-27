//! Claims that cannot be decided by comparing two individual record IDs.
//! Keep only public admission metadata, never source logs or counters.
use crate::{
    identity::{CODEX_DESKTOP, DesktopRecord, PublicAnchor, RecordKey},
    outcomes::{self, Fact},
    schema::{EventEnvelope, EventPayload, MetricScope},
};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Default)]
struct Native {
    // Ordinary Desktop record IDs cannot establish branch identity.
    positions: HashSet<String>,
    bound: HashSet<String>,
    branched: bool,
    summary: bool,
}

#[derive(Default)]
struct Launch {
    provider: Option<PublicAnchor>,
    owners: HashSet<String>,
}

#[derive(Default)]
pub(crate) struct Ownership {
    native: HashMap<String, Native>,
    launches: HashMap<PublicAnchor, BTreeMap<u64, Launch>>,
}

impl Ownership {
    pub(crate) fn observe(&mut self, event: &EventEnvelope) -> Result<(), &'static str> {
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
        }
        if let Some(m) = super::member(event)
            && let Ok(RecordKey::CodexDesktop { anchor, .. }) = RecordKey::decode(&m.record_id)
        {
            let thread = self.native.entry(anchor.to_string()).or_default();
            thread.branched |= m.history.is_some();
            thread.bound.insert(m.record_id.clone());
        }
        if event.source() == Some(CODEX_DESKTOP)
            && let Some(anchor) = event.source_anchor()
        {
            let thread = self.native.entry(anchor.to_owned()).or_default();
            match &event.payload {
                EventPayload::RequestCompleted { provenance, .. }
                    if provenance.scope == MetricScope::Request =>
                {
                    if let Ok(
                        k @ RecordKey::CodexDesktop {
                            record: DesktopRecord::Position(_) | DesktopRecord::Revision { .. },
                            ..
                        },
                    ) = RecordKey::decode(&event.ingest_event_id)
                    {
                        thread.positions.insert(k.described().encode());
                    }
                }
                EventPayload::RequestCompleted { provenance, .. }
                    if provenance.scope == MetricScope::RunSelf =>
                {
                    thread.summary = true
                }
                EventPayload::DesktopUsage { usage: Some(_), .. } => thread.summary = true,
                _ => (),
            }
        }
        Ok(())
    }

    pub(crate) fn check(self) -> Result<(), &'static str> {
        for thread in self.native.into_values() {
            if !thread.bound.is_empty()
                && (thread.summary
                    || (thread.branched && !thread.positions.is_subset(&thread.bound)))
            {
                // With no legacy response ID or branch proof we cannot
                // prove a disjoint contribution to the hosted population.
                return Err("ambiguous_usage_overlap");
            }
        }
        for launches in self.launches.into_values() {
            let mut seen = HashMap::new();
            let mut previous = None;
            let mut segment = 0;
            for row in launches.into_values() {
                if previous != row.provider {
                    segment += 1;
                    previous = row.provider;
                }
                for run in row.owners {
                    if seen.insert(run, segment).is_some_and(|s| s != segment) {
                        return Err("invalid_t3_timeline");
                    }
                }
            }
        }
        Ok(())
    }
}
