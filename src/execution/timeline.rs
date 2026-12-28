//! An ART Run owns one T3 root engine. Neighboring Runs on the same
//! task share a coverage interval, never an execution identity.
use super::{ANTIGRAVITY_RUNTIME, CLAUDE, CODEX, EventEnvelope, PublicAnchor, member};
use crate::outcomes::{Fact, fact};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct T3Run {
    pub root_thread: PublicAnchor,
    pub host_run: PublicAnchor,
    pub ordinal: u64,
    pub first: u64,
    pub last: u64,
    pub runtime_id: Option<String>,
    pub instance: Option<PublicAnchor>,
    pub subjects: Vec<PublicAnchor>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub planner: Vec<crate::observations::planner::Witness>,
}

impl T3Run {
    pub(crate) fn valid(&self) -> bool {
        self.first > 0
            && (self.first..=self.last).contains(&self.ordinal)
            && self.last <= i64::MAX as u64
            && self.last - self.first < 10_000
            && self.subjects.windows(2).all(|w| w[0] < w[1])
            && (self.planner.is_empty()
                || (self.runtime_id.as_deref() == Some(ANTIGRAVITY_RUNTIME)
                    && !self.subjects.is_empty()
                    && self.planner.windows(2).all(|w| w[0].subject < w[1].subject)
                    && self.planner.iter().all(|s| {
                        s.input.is_some() == s.interval.is_some()
                            && s.tools.windows(2).all(|w| w[0] < w[1])
                    })))
            && match self.runtime_id.as_deref() {
                Some(CODEX | CLAUDE | ANTIGRAVITY_RUNTIME) => self.instance.is_some(),
                None => self.instance.is_none() && self.subjects.is_empty(),
                _ => false,
            }
    }
}

#[derive(Default)]
pub(super) struct Timeline<'a> {
    pub thread: Option<&'a PublicAnchor>,
    pub provider: Option<(&'a str, &'a PublicAnchor)>,
    pub assigned: HashSet<&'a PublicAnchor>,
}

const INVALID: &str = "invalid_t3_timeline";

/// Validate the union, including earlier prefixes and subsequently filled
/// gaps. Never let an observation move a request to another T3 launch.
pub(super) fn validate(
    records: &HashMap<String, EventEnvelope>,
) -> Result<Timeline<'_>, &'static str> {
    let mut timeline = Timeline::default();
    let mut runs = BTreeMap::new();
    let mut ordinals = HashMap::new();
    let mut owners = HashMap::new();

    let mut snapshots = HashSet::new();
    let mut launches = HashSet::new();
    let mut requests = HashMap::new();
    for event in records.values() {
        if let Some(m) = member(event) {
            requests.insert(m.subject(), m);
        }
        if let Some(Fact::CodexTurn {
            host_run, members, ..
        }) = fact(event)
        {
            let mut ids = members.clone();
            ids.sort();
            snapshots.insert((host_run, ids));
        }
    }
    for row in records.values().filter_map(fact) {
        let Fact::T3Run(r) = row else { continue };
        if !r.valid()
            || timeline
                .thread
                .replace(&r.root_thread)
                .is_some_and(|id| id != &r.root_thread)
            || ordinals
                .insert(&r.host_run, r.ordinal)
                .is_some_and(|n| n != r.ordinal)
        {
            return Err(INVALID);
        }
        let entry = runs.entry(r.ordinal).or_insert(r);
        if entry.host_run != r.host_run
            || (entry.instance.is_some()
                && r.instance.is_some()
                && (entry.instance != r.instance || entry.runtime_id != r.runtime_id))
        {
            return Err(INVALID);
        }
        if let (Some(instance), Some(runtime)) = (&r.instance, r.runtime_id.as_deref()) {
            if timeline
                .provider
                .replace((runtime, instance))
                .is_some_and(|old| old != (runtime, instance))
            {
                return Err(INVALID);
            }
            *entry = r;
        }
        if r.runtime_id.as_deref() == Some(CODEX) && !r.subjects.is_empty() {
            launches.insert((&r.host_run, r.subjects.clone()));
        }
        for id in &r.subjects {
            let m = requests.get(id).ok_or(INVALID)?;
            if m.agent_ref != "root"
                || m.root_thread != r.root_thread
                || Some(&m.runtime_id) != r.runtime_id.as_ref()
                || Some(&m.instance) != r.instance.as_ref()
                || owners.insert(id, r.ordinal).is_some_and(|n| n != r.ordinal)
            {
                return Err(INVALID);
            }
            timeline.assigned.insert(id);
        }
    }
    // The ordered turn and its interval receipt must describe the
    // same snapshots, even when ledger files were combined offline.
    if snapshots != launches {
        return Err(INVALID);
    }
    Ok(timeline)
}
