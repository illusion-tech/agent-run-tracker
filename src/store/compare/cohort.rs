//! A closed, versioned query input. Nothing in it can replace projection facts.
use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::work_item::parse_work_item;

/// A validated, dataset-bound, versioned comparison request.
#[derive(Debug)]
pub struct Cohort(pub(super) Manifest);

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Manifest {
    schema_version: u32,
    pub(super) scope: Scope,
    pub(super) groups: Vec<Plan>,
    pub(super) members: Vec<Member>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub dataset: String,
    pub study: String,
    pub snapshot: String,
    pub task_family: String,
    pub difficulty: String,
    pub clock: Option<String>,
    pub start_ms: i64,
    pub end_exclusive_ms: i64,
    pub cutoff_ms: i64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub id: String,
    pub token_basis: String,
    pub acceptance_rule: String,
    pub strategy: Vec<Assignment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permissions: Option<String>,
}

#[derive(Debug, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub role: String,
    pub harness: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_layer: Option<ModelLayer>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelLayer {
    Configured,
    Requested,
    ProviderReported,
}

#[derive(Debug, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    Accepted,
    Abandoned,
    Open,
    Unknown,
}

#[derive(Debug, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub(super) enum First {
    Pass,
    Changes,
    NotSubmitted,
    Unknown,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Member {
    pub task_id: String,
    pub group: String,
    pub entry_ms: i64,
    pub start_ms: Option<i64>,
    pub outcome: Outcome,
    pub outcome_ms: Option<i64>,
    decision_ref: Option<String>,
    pub first: First,
    first_at_ms: Option<i64>,
    first_ref: Option<String>,
}

// Evidence references are opaque IDs. They cannot be paths or URLs.
fn label(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 96
        && !s.contains("..")
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}

impl Member {
    fn valid(&self, s: &Scope) -> bool {
        let during = |t| (self.entry_ms..s.cutoff_ms).contains(&t);
        let decision = self.decision_ref.as_deref();
        let first = self.first_ref.as_deref();
        let before_decision = |t| during(t) && self.outcome_ms.is_none_or(|end| t <= end);
        (s.start_ms..s.end_exclusive_ms).contains(&self.entry_ms)
            && self.start_ms.is_none_or(before_decision)
            && self.outcome_ms.is_none_or(during)
            && self
                .first_at_ms
                .is_none_or(|t| before_decision(t) && self.start_ms.is_none_or(|start| start <= t))
            && decision.is_none_or(label)
            && first.is_none_or(label)
            && (self.outcome != Outcome::Unknown) == decision.is_some()
            && matches!(self.outcome, Outcome::Accepted | Outcome::Abandoned)
                == self.outcome_ms.is_some()
            && (self.first != First::Unknown) == first.is_some()
            && matches!(self.first, First::Pass | First::Changes) == self.first_at_ms.is_some()
            && !(self.outcome == Outcome::Accepted && self.first == First::NotSubmitted)
            && !(self.first == First::Pass
                && matches!(self.outcome, Outcome::Abandoned | Outcome::Open))
    }
}

impl Cohort {
    /// Decode the manifest and bind it to the selected dataset declaration.
    /// No input values are returned in diagnostics.
    ///
    /// # Errors
    /// Reject malformed documents, duplicate IDs and inconsistent evidence.
    pub fn parse(bytes: &[u8], dataset: &str, repository: &str) -> Result<Self, &'static str> {
        let invalid = "invalid_cohort";
        let cohort: Manifest = serde_json::from_slice(bytes).map_err(|_| invalid)?;
        let s = &cohort.scope;
        if cohort.schema_version != 1
            || s.dataset != dataset
            || !(0 <= s.start_ms
                && s.start_ms < s.end_exclusive_ms
                && s.end_exclusive_ms <= s.cutoff_ms)
            || ![&s.study, &s.snapshot, &s.task_family, &s.difficulty]
                .iter()
                .all(|x| label(x))
            || !s.clock.as_deref().is_none_or(label)
        {
            return Err(invalid);
        }
        let mut ids = BTreeSet::new();
        for g in &cohort.groups {
            if !label(&g.id)
                || g.id == "all"
                || !ids.insert(&g.id)
                || !label(&g.token_basis)
                || !label(&g.acceptance_rule)
                || !g.permissions.as_deref().is_none_or(label)
                || g.strategy.is_empty()
                || g.strategy.iter().any(|a| {
                    !label(&a.role)
                        || !a.effort.as_deref().is_none_or(label)
                        || (a.model_layer.is_some() && a.model.is_none())
                        || a.runtime_id.as_deref().is_some_and(|id| {
                            !agent_run_registry::runtimes().is_ok_and(|r| r.check(id).is_ok())
                        })
                        || [&a.harness, &a.model]
                            .into_iter()
                            .flatten()
                            .any(|id| id.len() > 160 || !id.split('/').all(label))
                })
            {
                return Err(invalid);
            }
        }
        let mut tasks = BTreeSet::new();
        for m in &cohort.members {
            if !ids.contains(&m.group)
                || !tasks.insert(&m.task_id)
                || parse_work_item(&m.task_id).map_err(|_| invalid)?.repository != repository
                || !m.valid(s)
            {
                return Err(invalid);
            }
        }
        Ok(Self(cohort))
    }
}
