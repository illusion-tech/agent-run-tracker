//! A T3 launch names requests already measured by this Run. Repeated
//! observations (including an active prefix followed by a closed turn)
//! expand the set of bindings without contributing tokens themselves.
use super::{TelemetryDb, measurements::Measurement};
use crate::{
    execution::CODEX,
    outcomes::Fact,
    schema::{ExecutionFact, NormalizedUsage},
    usage::Bounds,
};
use serde::Serialize;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Turn {
    pub ordinal: u64,
    pub runtime_id: Option<String>,
    /// "turn" describes a closed native Codex turn, independent of any
    /// remaining gaps in the Run's usage or request inventory.
    pub coverage: &'static str,
    pub requests: usize,
    pub observed_usage: Option<NormalizedUsage>,
}

#[derive(Default)]
struct Totals {
    runtime_id: Option<String>,
    closed: bool,
    requests: usize,
    bounds: Bounds,
}

#[derive(Default)]
pub(super) struct Timeline {
    turns: BTreeMap<u64, Totals>,
    pending: HashMap<String, u64>,
}

impl Timeline {
    pub(super) fn read(db: &TelemetryDb, run: &str) -> Result<Self, String> {
        let facts = db.observations(run, false)?;
        let mut closed = HashSet::new();
        let mut launches = Vec::new();
        for fact in facts {
            let ExecutionFact::Outcome(f) = fact else {
                continue;
            };
            match *f {
                Fact::T3Run(launch) => launches.push(launch),
                Fact::CodexTurn {
                    host_run,
                    closed: true,
                    ..
                } => {
                    closed.insert(host_run);
                }
                _ => (),
            }
        }
        let mut timeline = Self::default();
        let mut subjects = HashMap::new();
        for launch in launches {
            let turn = timeline.turns.entry(launch.ordinal).or_default();
            if launch.runtime_id.is_some() {
                turn.runtime_id = launch.runtime_id;
            }
            turn.closed |= closed.contains(&launch.host_run);
            for id in launch.subjects {
                subjects.insert(id.to_string(), launch.ordinal);
            }
        }
        if !subjects.is_empty() {
            let mut stmt = db
                .conn
                .prepare_cached("SELECT subject, entity FROM hosted_members WHERE owner = ?1")
                .map_err(|e| e.to_string())?;
            let rows = stmt
                .query_map([run], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|e| e.to_string())?;
            for row in rows {
                let (subject, entity) = row.map_err(|e| e.to_string())?;
                if let Some(ordinal) = subjects.remove(&subject) {
                    timeline.pending.insert(entity, ordinal);
                }
            }
        }
        Ok(timeline)
    }

    pub(super) fn observe(&mut self, record: &Measurement) {
        if let Some(ordinal) = self.pending.remove(&record.request_id)
            && let Some(turn) = self.turns.get_mut(&ordinal)
        {
            turn.requests += 1;
            if let Some(usage) = record.row.usage {
                turn.bounds = turn.bounds.add(&usage);
            }
        }
    }

    pub(super) fn finish(self) -> Vec<Turn> {
        self.turns
            .into_iter()
            .map(|(ordinal, turn)| {
                let coverage = if turn.requests == 0 {
                    "missing"
                } else if turn.closed && turn.runtime_id.as_deref() == Some(CODEX) {
                    "turn"
                } else {
                    "partial"
                };
                Turn {
                    ordinal,
                    runtime_id: turn.runtime_id,
                    coverage,
                    requests: turn.requests,
                    observed_usage: turn
                        .bounds
                        .lower
                        .iter()
                        .any(Option::is_some)
                        .then(|| turn.bounds.lower_usage()),
                }
            })
            .collect()
    }
}

// Corrected recipients need their own bounds. Only measured intervening
// launches can explain a jump, even if they belong to another work item.
impl TelemetryDb {
    pub(super) fn missing_member_turn(
        &self,
        contributors: &BTreeMap<String, std::collections::BTreeSet<String>>,
    ) -> Result<bool, String> {
        let mut windows = self.conn.prepare_cached(
            "SELECT thread,MIN(ordinal),MAX(ordinal) FROM t3_runs WHERE owner=?1 AND measured GROUP BY thread"
        ).map_err(|e|e.to_string())?;
        let mut count = self.conn.prepare_cached(
            "SELECT COUNT(DISTINCT ordinal) FROM t3_runs WHERE thread=?1 AND measured AND ordinal BETWEEN ?2 AND ?3"
        ).map_err(|e|e.to_string())?;
        for owners in contributors.values() {
            if owners.len() < 2 {
                continue;
            }
            let mut spans = HashMap::<String, (i64, i64)>::new();
            for id in owners {
                let rows = windows
                    .query_map([id], |r| {
                        Ok((
                            r.get::<_, String>(0)?,
                            r.get::<_, i64>(1)?,
                            r.get::<_, i64>(2)?,
                        ))
                    })
                    .map_err(|e| e.to_string())?;
                for row in rows {
                    let (thread, lo, hi) = row.map_err(|e| e.to_string())?;
                    spans
                        .entry(thread)
                        .and_modify(|s| *s = (lo.min(s.0), hi.max(s.1)))
                        .or_insert((lo, hi));
                }
            }
            for (thread, (lo, hi)) in spans {
                let n: i64 = count
                    .query_row(rusqlite::params![thread, lo, hi], |r| r.get(0))
                    .map_err(|e| e.to_string())?;
                if n != hi - lo + 1 {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}
