//! Join supplemental observations only when reading a report. The original
//! counters, request key and v1 link projection remain untouched.
use super::{TelemetryDb, measurements::Measurement};
use crate::{
    identity::CODEX_DESKTOP,
    model::{self, ModelId},
    request_coverage::RunProof,
    schema::ExecutionFact,
    usage::{self, Bounds, FIELD_NAMES, FIELDS, INPUT, OUTPUT, Semantics},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

impl TelemetryDb {
    pub(super) fn observations(
        &self,
        run: &str,
        inventory: bool,
    ) -> Result<Vec<ExecutionFact>, String> {
        let read = || -> rusqlite::Result<_> {
            let mut stmt = self.conn.prepare_cached(
                "SELECT fact FROM execution_observations WHERE owner=?1 AND inventory=?2",
            )?;
            stmt.query_map(rusqlite::params![run, inventory], |row| {
                row.get::<_, String>(0)
            })?
            .collect::<Result<Vec<_>, _>>()
        };
        read()
            .map_err(|e| e.to_string())?
            .into_iter()
            .map(|s| serde_json::from_str(&s).map_err(|e| e.to_string()))
            .collect()
    }

    pub(super) fn run_proof(&self, run: &str) -> Result<RunProof, String> {
        let inventories = self.observations(run, true)?;
        let mut proof = RunProof::default();
        if inventories.is_empty() {
            return self.meter_proof(run);
        }
        let bindings = || -> rusqlite::Result<_> {
            let mut stmt = self
                .conn
                .prepare_cached("SELECT subject,record_id FROM hosted_members WHERE owner=?1")?;
            stmt.query_map([run], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<Result<HashMap<_, _>, _>>()
        };
        let bindings = bindings().map_err(|e| e.to_string())?;
        let retired: BTreeSet<_> = inventories
            .iter()
            .filter_map(|f| match f {
                ExecutionFact::RunInventory(i) => i.supersedes.as_ref(),
                _ => None,
            })
            .collect();
        for fact in &inventories {
            let ExecutionFact::RunInventory(inventory) = fact else {
                return Err("invalid_inventory_scope".into());
            };
            if retired.contains(&inventory.inventory) {
                continue;
            }
            proof.manifests.push(
                inventory
                    .members
                    .iter()
                    .map(|id| {
                        bindings
                            .get(id.as_str())
                            .cloned()
                            .unwrap_or_else(|| id.to_string())
                    })
                    .collect(),
            );
        }
        Ok(proof)
    }

    pub(super) fn observations_by_request(
        &self,
        run: &str,
    ) -> Result<HashMap<String, RequestFacts>, String> {
        let mut facts = HashMap::<String, RequestFacts>::new();
        for fact in self.observations(run, false)? {
            match fact {
                ExecutionFact::CodexSampling(s) => {
                    let observation = facts.entry(s.subject.to_string()).or_default();
                    observation.models.configured.observe(s.configured);
                    observation.models.requested.observe(s.requested);
                }
                ExecutionFact::PlannerUsage(u) => {
                    facts
                        .entry(u.subject.to_string())
                        .or_default()
                        .planner
                        .push(*u);
                }
                ExecutionFact::GeminiResponse(r) => {
                    facts
                        .entry(r.subject.to_string())
                        .or_default()
                        .models
                        .provider_reported
                        .observe(Some(r.model));
                }
                ExecutionFact::OpenaiResponse(r) => {
                    let observation = facts.entry(r.subject.to_string()).or_default();
                    observation.receipts.push(usage::fields(&r.usage()));
                    observation.models.provider_reported.observe(r.model);
                }
                ExecutionFact::Outcome(_) => (),
                _ => return Err("invalid_execution_evidence".into()),
            }
        }
        Ok(facts)
    }
}

/// Distinct raw labels that canonicalize to the same model do not conflict.
#[derive(Default)]
pub(super) struct Layer(BTreeMap<String, ModelId>);

impl Layer {
    fn observe(&mut self, raw: Option<String>) {
        let Some(raw) = raw else { return };
        let model = model::canonical(CODEX_DESKTOP, &raw);
        if model.id != model::UNKNOWN {
            self.0.insert(model.id.clone(), model);
        }
    }

    pub(super) fn reported(&self) -> Option<&ModelId> {
        if self.0.len() == 1 {
            self.0.values().next()
        } else {
            None
        }
    }

    pub(super) fn key(&self) -> &str {
        if let Some(m) = self.reported() {
            &m.id
        } else if self.0.is_empty() {
            "unknown"
        } else {
            "conflicting"
        }
    }

    pub(super) fn conflicting(&self) -> bool {
        self.0.len() > 1
    }
}

#[derive(Default)]
pub(super) struct Models {
    pub(super) configured: Layer,
    pub(super) requested: Layer,
    pub provider_reported: Layer,
    conflicts: BTreeSet<&'static str>,
}

#[derive(Default)]
pub(super) struct RequestFacts {
    models: Models,
    receipts: Vec<usage::Fields>,
    planner: Vec<crate::observations::planner::PlannerUsage>,
}

impl RequestFacts {
    /// Collect all values before closing the ranges. A third witness
    /// repeating either side cannot turn a conflict back into agreement.
    pub(super) fn reconcile(mut self, mut bounds: Bounds) -> (Models, Bounds) {
        if !self.planner.is_empty() {
            let (native, rows) = crate::observations::planner::active(self.planner);
            if !native {
                bounds = Bounds::default();
            }
            self.receipts.extend(rows);
        }
        let mut conflict = [false; FIELDS];
        for receipt in self.receipts {
            for (i, value) in receipt.into_iter().enumerate() {
                let Some(n) = value else { continue };
                bounds.lower[i] = bounds.lower[i].max(Some(n));
                match bounds.exact[i] {
                    Some(v) if v != n => conflict[i] = true,
                    None => bounds.exact[i] = Some(n),
                    _ => {}
                }
            }
        }
        for (i, disputed) in conflict.iter().enumerate() {
            if *disputed {
                bounds.exact[i] = None;
            }
        }
        let (mut closed, withdrawn) = bounds.close(Semantics::ANY);
        self.models.conflicts.extend(withdrawn);
        for (i, disputed) in conflict.iter().enumerate() {
            if *disputed {
                closed.exact[i] = None;
                self.models.conflicts.insert(FIELD_NAMES[i]);
            }
        }
        (self.models, closed)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ModelAmount {
    pub requests: usize,
    pub tokens: Option<u64>,
    pub observed_tokens: Option<u64>,
}

impl ModelAmount {
    fn include(&mut self, other: &Self) {
        if self.requests == 0 {
            *self = other.clone();
            return;
        }
        self.requests += other.requests;
        self.tokens = self
            .tokens
            .zip(other.tokens)
            .and_then(|(a, b)| a.checked_add(b));
        self.observed_tokens = match (self.observed_tokens, other.observed_tokens) {
            (Some(a), Some(b)) => a.checked_add(b),
            (a, b) => a.or(b),
        };
    }
}

/// Separate views of the bound requests only. A model label on a native
/// request can never fill an absent provider observation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ModelEvidence {
    pub bound_requests: usize,
    pub configured: BTreeMap<String, ModelAmount>,
    pub requested: BTreeMap<String, ModelAmount>,
    pub provider_reported: BTreeMap<String, ModelAmount>,
    pub routing_differences: usize,
    pub usage_conflicts: BTreeMap<&'static str, usize>,
}

impl ModelEvidence {
    pub fn is_empty(&self) -> bool {
        self.bound_requests == 0
    }

    pub(super) fn observe(&mut self, record: &Measurement) {
        let Some(m) = &record.hosted_models else {
            return;
        };
        self.bound_requests += 1;
        if let (Some(a), Some(b)) = (m.requested.reported(), m.provider_reported.reported())
            && a.id != b.id
        {
            self.routing_differences += 1;
        }
        for field in &m.conflicts {
            *self.usage_conflicts.entry(field).or_default() += 1;
        }
        let bounds = record.row.usage.unwrap_or_default();
        let amount = ModelAmount {
            requests: 1,
            tokens: bounds.exact[INPUT]
                .zip(bounds.exact[OUTPUT])
                .and_then(|(a, b)| a.checked_add(b)),
            observed_tokens: match (bounds.lower[INPUT], bounds.lower[OUTPUT]) {
                (Some(a), Some(b)) => a.checked_add(b),
                (a, b) => a.or(b),
            },
        };
        for (groups, layer) in [
            (&mut self.configured, &m.configured),
            (&mut self.requested, &m.requested),
            (&mut self.provider_reported, &m.provider_reported),
        ] {
            groups
                .entry(layer.key().to_owned())
                .or_default()
                .include(&amount);
        }
    }

    pub(super) fn include(&mut self, other: &Self) {
        self.bound_requests += other.bound_requests;
        self.routing_differences += other.routing_differences;
        for (field, count) in &other.usage_conflicts {
            *self.usage_conflicts.entry(field).or_default() += count;
        }
        for (dest, src) in [
            (&mut self.configured, &other.configured),
            (&mut self.requested, &other.requested),
            (&mut self.provider_reported, &other.provider_reported),
        ] {
            for (key, value) in src {
                dest.entry(key.clone()).or_default().include(value);
            }
        }
    }
}
