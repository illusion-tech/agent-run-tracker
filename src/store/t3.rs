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

// The Run view keeps the original links. In the member view, each
// measured ordinal follows its current recipients. An explicit interval
// still needs all of its own turns, even if some are held by another Run.
impl TelemetryDb {
    pub(super) fn refresh_member_turns(
        &self,
        id: &str,
        run: &crate::attribution::Run,
    ) -> Result<(), String> {
        use crate::attribution::Value;
        let map = Timeline::read(self, id)?;
        self.conn
            .execute("DELETE FROM member_turns WHERE owner=?1", [id])
            .map_err(|e| e.to_string())?;
        let mut write = self
            .conn
            .prepare_cached(
                "INSERT OR IGNORE INTO member_turns(owner,ordinal,task_id) VALUES(?1,?2,?3)",
            )
            .map_err(|e| e.to_string())?;
        for (entity, n) in map.pending {
            let Some((_, key)) = entity.split_once(':') else {
                continue;
            };
            if !run.seeds.contains_key(key) {
                continue;
            }
            let [tasks, _, _] = run.cursors(id, key);
            if let Value::Tasks { tasks, .. } = tasks.value {
                for task in tasks {
                    write
                        .execute(rusqlite::params![id, n, task])
                        .map_err(|e| e.to_string())?;
                }
            }
        }
        Ok(())
    }
    pub(super) fn missing_member_turn(&self, task: Option<&str>) -> Result<bool, String> {
        self.conn
            .query_row(
                "SELECT EXISTS (SELECT 1 FROM member_turn_gaps WHERE ?1 IS NULL OR task_id=?1)",
                [task],
                |r| r.get(0),
            )
            .map_err(|e| e.to_string())
    }
}
