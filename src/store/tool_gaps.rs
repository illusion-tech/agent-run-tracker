//! A snapshot is certified against the prefix, before any later observations
//! of the same (Run, attempt). Receipt timestamps need not be append times.
use super::TelemetryDb;
use crate::outcomes::{ToolGap, ToolProgress};
use crate::schema::{EventEnvelope, EventPayload};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EndDeclaration {
    pub ended_at_ms: i64,
    pub completeness: String,
    pub gap_reason: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub tool_gaps: BTreeMap<String, usize>,
}

#[derive(Default, Serialize, Deserialize)]
struct History {
    progress: ToolProgress,
    snapshot: Vec<ToolGap>,
    declared: Option<String>,
}

#[derive(Default)]
pub(super) struct Batch<'a>(BTreeMap<&'a str, History>);

impl<'a> Batch<'a> {
    pub(super) fn observe(
        &mut self,
        db: &TelemetryDb,
        event: &'a EventEnvelope,
    ) -> Result<(), String> {
        if !ToolProgress::relevant(event)
            && !matches!(&event.payload, EventPayload::RunEnded { tool_gaps, .. } if !tool_gaps.is_empty())
        {
            return Ok(());
        }
        let id = event.run_id.as_str();
        let state = match self.0.entry(id) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let saved = db.state(&format!("tool_progress:{id}"))?;
                let history = saved
                    .map(|s| serde_json::from_str(&s))
                    .transpose()
                    .map_err(|e| e.to_string())?
                    .unwrap_or_default();
                entry.insert(history)
            }
        };
        if let EventPayload::RunEnded {
            tool_gaps,
            provenance,
            ..
        } = &event.payload
        {
            state.snapshot.clone_from(tool_gaps);
            state.declared.clone_from(&provenance.gap_reason);
        } else {
            state.progress.observe(event);
        }
        Ok(())
    }

    pub(super) fn save(self, db: &TelemetryDb) -> Result<(), String> {
        for (id, history) in self.0 {
            // The file checker additionally verifies the exact prefix. The
            // Rust batch API accepts all permutations of the same evidence.
            if !history
                .snapshot
                .iter()
                .all(|gap| history.progress.witnessed(gap))
            {
                return Err("invalid_tool_gap_snapshot".into());
            }
            db.set_state(
                &format!("tool_progress:{id}"),
                &serde_json::to_string(&history).map_err(|e| e.to_string())?,
            )?;
            let hosted = history
                .progress
                .hosted_reasons()
                .into_iter()
                .collect::<Vec<_>>()
                .join(",");
            let counts = crate::outcomes::tool_gap_counts(&history.snapshot);
            let scoped = !counts.is_empty();
            let settled = scoped
                && history
                    .snapshot
                    .iter()
                    .all(|gap| history.progress.settled(gap));
            let reason = history
                .declared
                .as_deref()
                .unwrap_or_default()
                .split(',')
                .filter(|s| {
                    !s.trim().is_empty()
                        && !(settled && s.trim() == crate::pending_state::UNRESOLVED_TOOL_RESULTS)
                })
                .collect::<Vec<_>>()
                .join(",");
            db.conn
                .execute(
                    "UPDATE runs SET hosted_tool_gaps=NULLIF(?2,''),
                    end_tool_gaps=?3,
                    current_reason=CASE WHEN ?4 THEN NULLIF(?5,'') ELSE gap_reason END
                 WHERE run_id=?1",
                    params![
                        id,
                        hosted,
                        scoped
                            .then(|| serde_json::to_string(&counts))
                            .transpose()
                            .map_err(|e| e.to_string())?,
                        scoped,
                        reason
                    ],
                )
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

impl TelemetryDb {
    /// Read the complete graph for this affected Run inside the write
    /// transaction, after all rows of the unordered batch have arrived.
    pub(super) fn check_tool_bindings(
        &self,
        owner: &str,
        scope: &crate::attribution::Run,
    ) -> Result<(), String> {
        let facts = self.observations(owner, false)?;
        let meters = self.meter_facts(Some(owner))?;
        crate::outcomes::check_bindings(
            scope.bound_hosts()?,
            meters.iter().map(|(_, meter)| meter),
            facts.iter().filter_map(|fact| match fact {
                crate::schema::ExecutionFact::Outcome(outcome) => Some(outcome.as_ref()),
                _ => None,
            }),
        )
        .map_err(str::to_owned)
    }
}
