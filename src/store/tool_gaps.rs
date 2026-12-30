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
    pub(super) fn check_native_bindings(
        &self,
        owner: &str,
        scope: &crate::attribution::Run,
    ) -> Result<(), String> {
        let facts = self.observations(owner, false)?;
        let meters = self.meter_facts(Some(owner))?;
        let outcomes = facts.iter().filter_map(|fact| match fact {
            crate::schema::ExecutionFact::Outcome(outcome) => Some(outcome.as_ref()),
            _ => None,
        });
        let inherited = crate::outcomes::inherited_usage(outcomes.clone())?;
        let runtime = scope.header.runtime.as_deref();
        if !meters.is_empty() {
            use rusqlite::OptionalExtension;
            let entry = self
                .conn
                .query_row(
                    "SELECT harness_id, root_runtime_version FROM runs WHERE run_id=?1",
                    [owner],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
                )
                .optional()
                .map_err(|e| e.to_string())?;
            crate::codex_meter::check_entry(
                entry.as_ref().map(|e| e.0.as_str()),
                runtime,
                entry.as_ref().and_then(|e| e.1.as_deref()),
            )?;
        }

        // The immutable seed authenticates the record. Use the stored native
        // source and anchor for the same host checks as a full file replay.
        let mut native = self
            .conn
            .prepare_cached(
                "SELECT source_anchor, source, scope, native_bounds FROM requests
             WHERE request_id=?1 AND run_id=?2 AND metric_mode='delta'",
            )
            .map_err(|e| e.to_string())?;
        let mut hosts = Vec::new();
        for host in scope.bound_hosts()? {
            let expected = host
                .response
                .as_ref()
                .and_then(|id| inherited.get_key_value(id));
            let (anchor, source, kind, bounds) = native
                .query_row(params![format!("{owner}:{}", host.record_id), owner], |r| {
                    Ok((
                        r.get::<_, Option<String>>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        if expected.is_some() {
                            r.get::<_, Option<String>>(3)?
                        } else {
                            None
                        },
                    ))
                })
                .map_err(|e| e.to_string())?;
            let anchor = anchor.ok_or("missing_hosted_anchor")?;
            if let Some((response, digest)) = expected {
                let usage: crate::usage::Bounds =
                    serde_json::from_str(bounds.as_deref().ok_or("conflicting_history")?)
                        .map_err(|_| "conflicting_history")?;
                if **digest
                    != crate::outcomes::CodexChildHistory::usage(response, &usage.exact_usage())
                {
                    return Err("conflicting_history".into());
                }
            }
            if host
                .native_source(Some(&anchor))
                .is_none_or(|(s, k)| s != source || super::scope_str(k) != kind)
            {
                return Err("invalid_hosted_member".into());
            }
            hosts.push((host, anchor));
        }
        if !hosts.is_empty() {
            crate::execution::check_host_sources(
                runtime,
                hosts.iter().map(|(m, anchor)| (*m, anchor.as_str())),
                outcomes.clone(),
            )?;
        }
        crate::outcomes::check_bindings(
            hosts.iter().map(|(m, _)| *m),
            meters.iter().map(|(_, meter)| meter),
            outcomes,
        )
        .map_err(str::to_owned)
    }
}
