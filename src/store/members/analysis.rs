//! Project outcomes and costs onto the same included members used by the
//! item, Run, breakdown and cohort queries. No joining on timestamps.
use super::{Amounts, Sum};
use crate::{
    attribution::{Run, Value},
    coverage::Cost,
    identity::PublicAnchor,
    outcomes::Outcome,
    pricing::CostEvidence,
    store::{TelemetryDb, links, measurements::Measurement},
    work::{Adoption, Claim, Delivery, Observation, Phase, Verdict},
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Activity {
    pub by_phase: BTreeMap<String, Amounts>,
    pub requests: BTreeMap<Outcome, Amounts>,
    pub tools: BTreeMap<Outcome, usize>,
    /// A missing edge cannot establish a zero retry count.
    pub request_retries: Option<Amounts>,
    pub tool_retries: Option<usize>,
    pub run_redos: Option<Amounts>,
    pub repairs: Option<Amounts>,
    pub retry_intersection: Option<Amounts>,
    pub retry_union: Option<Amounts>,
    pub repair_retry_overlap: Option<Amounts>,
}

#[derive(Default)]
struct ActivityBuilder {
    phases: BTreeMap<String, Sum>,
    requests: BTreeMap<Outcome, Sum>,
    tools: BTreeMap<Outcome, usize>,
    retries: Sum,
    tool_retries: usize,
    redos: Sum,
    repairs: Sum,
    intersection: Sum,
    union: Sum,
    overlap: Sum,
}
fn finish<K: Ord>(map: BTreeMap<K, Sum>) -> BTreeMap<K, Amounts> {
    map.into_iter().map(|(k, v)| (k, v.finish())).collect()
}
impl ActivityBuilder {
    fn finish(self, complete: bool) -> Activity {
        let both = complete && self.retries.requests > 0 && self.redos.requests > 0;
        let overlap = complete && self.repairs.requests > 0 && self.redos.requests > 0;
        let known = |s: Sum| (s.requests > 0).then(|| s.finish());
        Activity {
            by_phase: finish(self.phases),
            requests: finish(self.requests),
            tools: self.tools,
            request_retries: known(self.retries),
            tool_retries: (self.tool_retries > 0).then_some(self.tool_retries),
            run_redos: known(self.redos),
            repairs: known(self.repairs),
            retry_intersection: both.then(|| self.intersection.finish()),
            retry_union: both.then(|| self.union.finish()),
            repair_retry_overlap: overlap.then(|| self.overlap.finish()),
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize)]
pub struct Analysis {
    pub by_agent: BTreeMap<String, Activity>,
    pub by_reported_model: BTreeMap<String, Amounts>,
    pub by_verified_harness: BTreeMap<String, Amounts>,
    pub by_declared_harness: BTreeMap<String, Amounts>,
    pub mixed_runtime: bool,
    pub hypothetical_configured: CostEvidence,
    pub hypothetical_requested: CostEvidence,
    pub unallocated_links: usize,
    pub outputs: Vec<Output>,
    pub handoffs: Vec<Handoff>,
    pub gaps: ResultsGaps,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub evidence: Vec<Observation>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct ResultsGaps {
    pub missing_delivery: usize,
    pub missing_adoption: usize,
    pub missing_independent_review: usize,
    pub conflicting_outputs: usize,
    pub detached_evidence: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Output {
    pub task_id: String,
    pub output: PublicAnchor,
    pub storing_run: String,
    pub agents: BTreeSet<String>,
    pub delivery: &'static str,
    pub adoption: &'static str,
    pub acceptance: &'static str,
    pub independent_acceptance: &'static str,
    pub reviewers: BTreeSet<String>,
    pub self_checks: usize,
    pub evidence: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Handoff {
    pub task_id: String,
    pub from_run: String,
    pub to_run: String,
    pub from_agents: BTreeSet<String>,
    pub to_agent: Option<String>,
    pub occurred_at_ms: i64,
    pub recorded_at_ms: i64,
    pub evidence: String,
}

#[derive(Default)]
pub(super) struct Builder {
    actors: BTreeMap<String, ActivityBuilder>,
    actual: BTreeMap<String, Sum>,
    declared: BTreeMap<String, Sum>,
    verified: BTreeMap<String, Sum>,
    configured: Option<Cost>,
    requested: Option<Cost>,
    links: BTreeMap<String, links::MemberLinks>,
    seen: BTreeSet<(String, String)>,
    engines: BTreeSet<String>,
    observations: Vec<(String, Observation)>,
}

pub(super) struct Included<'a> {
    pub actor: &'a str,
    pub stage: &'a str,
    pub tasks: &'a [String],
    pub declared: &'a str,
    pub verified: Option<&'a str>,
    pub measurement: Option<&'a Measurement>,
    pub state: Outcome,
    pub retry: bool,
}

impl Builder {
    pub fn new(db: &TelemetryDb, tasks: &BTreeSet<String>) -> Result<Self, String> {
        let mut out = Self::default();
        for t in tasks {
            out.links.insert(t.clone(), db.link_members(t)?);
        }
        Ok(out)
    }

    pub fn owner(&mut self, id: &str, run: &Run) {
        self.observations.extend(
            run.results
                .iter()
                .filter(|o| self.links.contains_key(&o.fact.task_id))
                .map(|o| (id.into(), o.clone())),
        );
    }

    pub fn observe(&mut self, id: &str, row: &Included<'_>) {
        let item = row.measurement;
        self.declared
            .entry(row.declared.into())
            .or_default()
            .add(item);
        self.verified
            .entry(row.verified.unwrap_or("unknown").into())
            .or_default()
            .add(item);
        let actor = self.actors.entry(row.actor.into()).or_default();
        actor.phases.entry(row.stage.into()).or_default().add(item);
        let Some(m) = item else {
            *actor.tools.entry(row.state).or_default() += 1;
            actor.tool_retries += usize::from(row.retry);
            return;
        };
        actor.requests.entry(row.state).or_default().add(item);
        if let Some(engine) = &m.runtime_id {
            self.engines.insert(engine.clone());
        }
        let models = m.hosted_models.as_ref();
        self.actual
            .entry(
                models
                    .map_or("unknown", |v| v.provider_reported.key())
                    .into(),
            )
            .or_default()
            .add(item);
        for (total, model) in [
            (
                &mut self.configured,
                models.and_then(|v| v.configured.reported()),
            ),
            (
                &mut self.requested,
                models.and_then(|v| v.requested.reported()),
            ),
        ] {
            *total = Cost::combine(total.take(), Some(m.scenario(model)));
        }

        let key = links::request_ref(id, &m.request_id);
        let (mut redo, mut repair) = (false, false);
        for task in row.tasks {
            let Some(index) = self.links.get(task) else {
                continue;
            };
            let r = index.redos.contains_key(&key);
            let p = index.repairs.contains_key(&key);
            if r || p {
                self.seen.insert((task.clone(), key.clone()));
            }
            redo |= r;
            repair |= p;
        }
        if row.retry {
            actor.retries.add(item);
        }
        if redo {
            actor.redos.add(item);
        }
        if repair {
            actor.repairs.add(item);
        }
        if redo && row.retry {
            actor.intersection.add(item);
        }
        if redo || row.retry {
            actor.union.add(item);
        }
        if redo && repair {
            actor.overlap.add(item);
        }
    }

    pub fn finish(self, db: &TelemetryDb, details: bool) -> Result<Analysis, String> {
        let mut unresolved = 0;
        for (task, index) in &self.links {
            unresolved += index.unresolved;
            let missing = index
                .repairs
                .iter()
                .chain(&index.redos)
                .filter(|(k, _)| !self.seen.contains(&(task.clone(), (*k).clone())))
                .flat_map(|(_, v)| v)
                .collect::<BTreeSet<_>>();
            unresolved += missing.len();
        }
        let price = |cost: Option<Cost>| {
            cost.map(|c| c.to_evidence(agent_run_registry::pricelist().ok()))
                .unwrap_or_default()
        };
        let mut out = Analysis {
            by_agent: self
                .actors
                .into_iter()
                .map(|(k, v)| (k, v.finish(unresolved == 0)))
                .collect(),
            by_reported_model: finish(self.actual),
            by_declared_harness: finish(self.declared),
            by_verified_harness: finish(self.verified),
            mixed_runtime: self.engines.len() > 1,
            hypothetical_configured: price(self.configured),
            hypothetical_requested: price(self.requested),
            unallocated_links: unresolved,
            ..Default::default()
        };
        out.resolve(db, self.observations, details, &self.links)?;
        Ok(out)
    }
}

pub(in crate::store) fn result_gaps(
    db: &TelemetryDb,
    observations: Vec<(String, Observation)>,
) -> Result<ResultsGaps, String> {
    let mut selected = BTreeMap::new();
    for (_, o) in &observations {
        let t = &o.fact.task_id;
        if !selected.contains_key(t) {
            selected.insert(t.clone(), db.link_members(t)?);
        }
    }
    let mut analysis = Analysis::default();
    analysis.resolve(db, observations, false, &selected)?;
    Ok(analysis.gaps)
}

#[derive(Default)]
struct Findings {
    delivery: BTreeSet<&'static str>,
    adoption: BTreeSet<&'static str>,
    acceptance: BTreeSet<&'static str>,
    independent: BTreeSet<&'static str>,
    agents: BTreeSet<String>,
    reviewers: BTreeSet<String>,
    self_checks: usize,
    keys: BTreeSet<String>,
    attestations: BTreeMap<(String, String), BTreeSet<bool>>,
}

fn status(set: BTreeSet<&'static str>) -> &'static str {
    match set.len() {
        0 => "unknown",
        1 => set.first().unwrap(),
        _ => "conflicting",
    }
}

fn actor(run: &Run, owner: &str, key: &str) -> Option<String> {
    let [_, agent, _] = run.cursors(owner, key);
    match agent.value {
        Value::Agent { agent } => agent,
        _ => unreachable!(),
    }
}

fn phase(run: &Run, owner: &str, key: &str) -> Option<Phase> {
    let [_, _, stage] = run.cursors(owner, key);
    match stage.value {
        Value::Phase { phase } => phase,
        _ => unreachable!(),
    }
}

impl Analysis {
    fn resolve(
        &mut self,
        db: &TelemetryDb,
        observations: Vec<(String, Observation)>,
        details: bool,
        links: &BTreeMap<String, links::MemberLinks>,
    ) -> Result<(), String> {
        // Inspect all storing Runs for a reviewer, even for a filtered
        // report. A child may have repairs held by its parent as well as
        // verification requests in its own Run.
        let mut repairs = BTreeMap::<&String, BTreeSet<String>>::new();
        let review_tasks = observations
            .iter()
            .filter_map(|(_, o)| {
                matches!(o.fact.claim, Claim::Acceptance { .. }).then_some(&o.fact.task_id)
            })
            .collect::<BTreeSet<_>>();
        for task in review_tasks {
            let mut query = db
                .conn
                .prepare_cached("SELECT owner FROM member_tasks WHERE task_id=?1")
                .map_err(super::sql)?;
            let agents = repairs.entry(task).or_default();
            for owner in query
                .query_map([task], |row| row.get::<_, String>(0))
                .map_err(super::sql)?
            {
                let owner = owner.map_err(super::sql)?;
                let run = db.member_scope(&owner)?;
                for key in run.seeds.keys() {
                    if (phase(&run, &owner, key) == Some(Phase::Repair)
                        || links[task]
                            .repairs
                            .contains_key(&links::request_ref(&owner, &format!("{owner}:{key}"))))
                        && run.assigned(&owner, key, task)
                        && let Some(subject) = actor(&run, &owner, key)
                    {
                        agents.insert(subject);
                    }
                }
            }
        }
        let mut scopes = BTreeMap::new();
        let mut outputs = BTreeMap::new();
        for (owner, obs) in &observations {
            let f = &obs.fact;
            let task = &f.task_id;
            if details {
                self.evidence.push(obs.clone());
            }
            for run in std::iter::once(owner).chain(f.claim.endpoint().map(|e| &e.run_id)) {
                if !scopes.contains_key(run) {
                    scopes.insert(run, db.member_scope(run)?);
                }
            }
            let scope = &scopes[owner];
            if f.records
                .iter()
                .any(|m| !scope.assigned(owner, &m.record_id, task))
                || f.claim.endpoint().is_some_and(|e| {
                    !scopes[&e.run_id].assigned(&e.run_id, &e.member.record_id, task)
                })
            {
                self.gaps.detached_evidence += 1;
                continue;
            }
            let agents = f
                .records
                .iter()
                .map(|m| actor(scope, owner, &m.record_id).unwrap_or_else(|| "unknown".into()))
                .collect::<BTreeSet<_>>();
            if let Claim::Handoff { next } = &f.claim {
                self.handoffs.push(Handoff {
                    task_id: task.clone(),
                    from_run: owner.clone(),
                    to_run: next.run_id.clone(),
                    from_agents: agents,
                    to_agent: actor(&scopes[&next.run_id], &next.run_id, &next.member.record_id),
                    occurred_at_ms: f.occurred_at_ms,
                    recorded_at_ms: obs.recorded_at_ms,
                    evidence: obs.key.clone(),
                });
                continue;
            }
            let result = outputs
                .entry((task.clone(), f.output.clone(), owner.clone()))
                .or_insert_with(Findings::default);
            result.keys.insert(obs.key.clone());
            result.agents = agents;
            match &f.claim {
                Claim::Delivery { status } => {
                    result.delivery.insert(match status {
                        Delivery::Delivered => "delivered",
                        Delivery::Partial => "partial",
                        Delivery::NotDelivered => "not_delivered",
                    });
                }
                Claim::Adoption { status } => {
                    result.adoption.insert(match status {
                        Adoption::Adopted => "adopted",
                        Adoption::Partial => "partial",
                        Adoption::NotAdopted => "not_adopted",
                    });
                }
                Claim::Acceptance {
                    verdict,
                    reviewer,
                    independent,
                } => {
                    let decision = match verdict {
                        Verdict::Pass => "pass",
                        Verdict::Changes => "changes",
                    };
                    result.acceptance.insert(decision);
                    let r = &reviewer.run_id;
                    let review = &scopes[r];
                    let k = &reviewer.member.record_id;
                    let Some(subject) = actor(review, r, k) else {
                        continue;
                    };
                    result.reviewers.insert(subject.clone());
                    result
                        .attestations
                        .entry((r.clone(), k.clone()))
                        .or_default()
                        .extend(*independent);
                    // The role on RunStarted cannot prove a review. A repair
                    // on the same work item disqualifies a self-check even
                    // when the verification attempt has another record key.
                    if result.agents.contains(&subject) || repairs[task].contains(&subject) {
                        result.self_checks += 1;
                    } else if *independent == Some(true)
                        && !result.agents.contains("unknown")
                        && matches!(
                            phase(review, r, k),
                            Some(Phase::Review | Phase::Verification)
                        )
                    {
                        result.independent.insert(decision);
                    }
                }
                Claim::Handoff { .. } => unreachable!(),
            }
        }
        for ((task_id, output, storing_run), v) in outputs {
            let delivery = status(v.delivery);
            let adoption = status(v.adoption);
            let acceptance = status(v.acceptance);
            let independent_acceptance = if v.attestations.values().any(|values| values.len() > 1) {
                "conflicting"
            } else {
                status(v.independent)
            };
            self.gaps.missing_delivery += usize::from(delivery == "unknown");
            self.gaps.missing_adoption += usize::from(adoption == "unknown");
            self.gaps.missing_independent_review +=
                usize::from(independent_acceptance == "unknown");
            self.gaps.conflicting_outputs += usize::from(
                [delivery, adoption, acceptance, independent_acceptance].contains(&"conflicting"),
            );
            self.outputs.push(Output {
                task_id,
                output,
                storing_run,
                agents: v.agents,
                delivery,
                adoption,
                acceptance,
                independent_acceptance,
                reviewers: v.reviewers,
                self_checks: v.self_checks,
                evidence: v.keys,
            });
        }
        self.handoffs
            .sort_by(|a, b| (a.occurred_at_ms, &a.evidence).cmp(&(b.occurred_at_ms, &b.evidence)));
        self.evidence.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(())
    }
}
