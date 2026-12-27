//! Derived Codex rows. Raw process endpoints live in the immutable facts,
//! independently of request rows, including across business repositories.
use super::{RequestFact, TelemetryDb};
use crate::codex_meter::{self, Fact, Ledger};
use crate::identity::{CODEX_CLI, CODEX_DESKTOP, RecordKey};
use crate::request_coverage::RunProof;
use rusqlite::params;
use std::collections::HashSet;
use std::path::Path;

impl TelemetryDb {
    pub(super) fn meter_facts(&self, run: Option<&str>) -> Result<Vec<(String, Fact)>, String> {
        let mut stmt = self
            .conn
            .prepare_cached(if run.is_some() {
                "SELECT owner,fact FROM codex_meter_facts WHERE owner=?1"
            } else {
                "SELECT owner,fact FROM codex_meter_facts"
            })
            .map_err(|e| e.to_string())?;
        let mut rows = stmt
            .query(rusqlite::params_from_iter(run))
            .map_err(|e| e.to_string())?;
        let mut facts = vec![];
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let raw: String = row.get(1).map_err(|e| e.to_string())?;
            facts.push((
                row.get(0).map_err(|e| e.to_string())?,
                serde_json::from_str(&raw).map_err(|_| "invalid_meter")?,
            ));
        }
        Ok(facts)
    }

    pub(super) fn meter_proof(&self, run: &str) -> Result<RunProof, String> {
        let mut ledger = Ledger::default();
        for (owner, f) in self.meter_facts(Some(run))? {
            ledger.insert(&owner, &f)?;
        }
        Ok(ledger.proof(run))
    }

    pub(super) fn recompute_meters(&self, repos: Option<&Path>) -> Result<(), String> {
        let mut ledger = Ledger::default();
        let mut owners = HashSet::new();
        for (owner, f) in self.meter_facts(None)? {
            ledger.insert(&owner, &f)?;
            owners.insert(owner);
        }
        if owners.is_empty() {
            return Ok(());
        }
        if let Some(repos) = repos {
            codex_meter::add_context(&mut ledger, repos, &owners)?;
        }
        self.conn
            .execute_batch(
                "DELETE FROM requests WHERE request_id IN (SELECT entity FROM codex_meter_rows);
            DELETE FROM codex_meter_rows;",
            )
            .map_err(|e| e.to_string())?;
        for projection in ledger.project()?.into_values() {
            if !owners.contains(&projection.owner) {
                continue;
            }
            for (index, (id, bounds)) in projection.rows.into_iter().enumerate() {
                let key = RecordKey::decode(&id).map_err(|_| "invalid_meter_key")?;
                let cli = matches!(key, RecordKey::CodexCli { .. });
                let entity = key.entity(&projection.owner);
                self.conn
                    .execute(
                        "INSERT INTO codex_meter_rows(entity) VALUES(?1)",
                        params![entity],
                    )
                    .map_err(|e| e.to_string())?;
                let mut fact = RequestFact {
                    request_id: entity,
                    run_id: projection.owner.clone(),
                    native_message_id: None,
                    source: if cli { CODEX_CLI } else { CODEX_DESKTOP }.into(),
                    source_anchor: key.anchor().map(ToString::to_string),
                    raw_model_id: "unknown".into(),
                    effort: None,
                    scope: if cli { "session_total" } else { "request" }.into(),
                    metric_mode: "delta".into(),
                    completeness: "complete".into(),
                    gap_reason: None,
                    request_latency_ms: None,
                    run_api_duration_ms: None,
                    run_duration_ms: None,
                    cost_usd: None,
                    lo_cost_usd: None,
                    cost_basis: None,
                    started_at_ms: None,
                    recorded_at_ms: None,
                    ended_at_ms: None,
                    bounds,
                    metadata_revision: 0,
                };
                if index == 0 {
                    for gap in &projection.gaps {
                        fact.mark(gap);
                    }
                }
                if cli && index > 0 {
                    // Component-wise residual after reconciliation with native
                    // detail. Closing its subsets again would double count them.
                    self.store_projected_request(&fact, None)?;
                } else {
                    self.upsert_request(&fact)?;
                }
            }
        }
        Ok(())
    }
}
