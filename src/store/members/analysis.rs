//! Project outcomes and costs onto the same included members used by the
//! item, Run, breakdown and cohort queries. No joining on timestamps:
//! native times only order a review verdict against its reviewer's repair.
use super::{Amounts, Sum};
use crate::{
    attribution::{Run, Value},
    coverage::Cost,
    identity::PublicAnchor,
    outcomes::Outcome,
    pricing::CostEvidence,
    store::{TelemetryDb, links, measurements::Measurement, metrics::Quality},
    work::{Adoption, Claim, Delivery, Observation, Phase, Verdict},
};
use rusqlite::OptionalExtension;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap};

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
    /// The same effective request members as assigned investment.
    pub model_quality: Quality,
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
    quality: Quality,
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
        self.quality.observe_member(m, row.state);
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
            model_quality: self.quality,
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

/// One agent's repair of one work item, over every storing Run.
#[derive(Default)]
struct Repair {
    records: BTreeSet<(String, String)>,
    /// The earliest native time that any of the records states.
    began: Option<i64>,
    /// A record without a native time can precede all the others.
    untimed: bool,
}

/// When a review verdict was reached, relative to the start of its
/// reviewer's repair of the same work item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Order {
    Before,
    After,
    Unknown,
}

impl Repair {
    fn observe(&mut self, owner: &str, key: &str, times: &[i64]) {
        self.records.insert((owner.to_owned(), key.to_owned()));
        match times.iter().min() {
            Some(&first) => self.began = Some(self.began.map_or(first, |t| t.min(first))),
            None => self.untimed = true,
        }
    }

    /// `at` is the latest of the verdict's occurrence time and the native
    /// times of the cited record. A tie cannot prove the verdict came first.
    fn order(&self, cited: &(String, String), at: i64) -> Order {
        if self.records.contains(cited) || self.began.is_some_and(|start| start <= at) {
            Order::After
        } else if self.untimed {
            Order::Unknown
        } else {
            Order::Before
        }
    }
}

/// Native times of members: the start, end and record time of a request,
/// the start and end of a tool call. Never a registration time.
struct Times<'a> {
    db: &'a TelemetryDb,
    attempts: BTreeMap<String, HashMap<String, Vec<i64>>>,
}

impl Times<'_> {
    fn of(&mut self, owner: &str, key: &str, tool: bool) -> Result<Vec<i64>, String> {
        let stated = self
            .db
            .conn
            .prepare_cached(if tool {
                "SELECT started_at_ms, ended_at_ms, NULL FROM tool_calls WHERE tool_call_id=?1"
            } else {
                "SELECT started_at_ms, ended_at_ms, recorded_at_ms FROM requests
                 WHERE request_id=?1"
            })
            .map_err(super::sql)?
            .query_row([format!("{owner}:{key}")], |row| {
                Ok([row.get::<_, Option<i64>>(0)?, row.get(1)?, row.get(2)?])
            })
            .optional()
            .map_err(super::sql)?;
        if let Some(times) = stated {
            return Ok(times.into_iter().flatten().collect());
        }
        if !tool {
            return Ok(Vec::new());
        }
        if !self.attempts.contains_key(owner) {
            self.attempts
                .insert(owner.to_owned(), self.db.attempt_times(owner)?);
        }
        Ok(self.attempts[owner].get(key).cloned().unwrap_or_default())
    }
}

fn actor(run: &Run, owner: &str, key: &str) -> Option<String> {
    let [_, agent, _] = run.cursors(owner, key);
    match agent.value {
        Value::Agent { agent } => agent,
        _ => unreachable!(),
    }
}

/// A label may change or be withdrawn. The verified executor can still
/// disprove independence, even across registrations in different Runs.
fn identities(run: &Run, owner: &str, key: &str) -> BTreeSet<String> {
    let mut names = BTreeSet::from_iter(actor(run, owner, key));
    let Some(host) = run.host(key) else {
        return names;
    };
    if host.native_parent.is_some() {
        // A native child shares its parent's host thread and session.
        if let Ok(crate::identity::RecordKey::CodexDesktop { anchor, .. }) =
            crate::identity::RecordKey::decode(&host.record_id)
        {
            names.insert(format!("native:{}:{anchor}", host.instance));
        }
    } else if host.agent_ref == "root" || host.delegation.is_some() || run.seeds[key].delegated {
        names.insert(format!(
            "host:{}:{}:{}",
            host.instance, host.host_thread, host.session
        ));
    }
    names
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
        let mut times = Times {
            db,
            attempts: BTreeMap::new(),
        };
        let mut repairs = BTreeMap::<&String, BTreeMap<String, Repair>>::new();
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
                for (key, seed) in &run.seeds {
                    // A verified request link proves participation even
                    // while its amount is still in the shared pool.
                    let linked = !seed.tool
                        && links[task]
                            .repair_requests
                            .contains(&links::request_ref(&owner, &format!("{owner}:{key}")))
                        && run.cursors(&owner, key)[0].value.tasks().contains(task);
                    if linked
                        || ((phase(&run, &owner, key) == Some(Phase::Repair)
                            || links[task].repair_runs.contains(&owner))
                            && run.assigned(&owner, key, task))
                    {
                        let at = times.of(&owner, key, seed.tool)?;
                        for subject in identities(&run, &owner, key) {
                            agents.entry(subject).or_default().observe(&owner, key, &at);
                        }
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
                    let label = actor(review, r, k);
                    // The role on RunStarted cannot prove a review. A verdict
                    // reached once its reviewer had begun a repair of the
                    // work item is that reviewer's own recheck, even when
                    // the verification attempt has another record key. An
                    // earlier verdict keeps its standing. A repair record
                    // without a native time leaves the order unknown, which
                    // supports neither a self-check nor independence.
                    let reviewers = identities(review, r, k);
                    let own = f
                        .records
                        .iter()
                        .any(|m| !identities(scope, owner, &m.record_id).is_disjoint(&reviewers));
                    let at = times
                        .of(r, k, review.seeds[k].tool)?
                        .into_iter()
                        .fold(f.occurred_at_ms, i64::max);
                    let mut order = Order::Before;
                    for repair in reviewers.iter().filter_map(|id| repairs[task].get(id)) {
                        match repair.order(&(r.clone(), k.clone()), at) {
                            Order::After => {
                                order = Order::After;
                                break;
                            }
                            Order::Unknown => order = Order::Unknown,
                            Order::Before => (),
                        }
                    }
                    // A native match can prove a self-check even after a
                    // withdrawal. Independence still needs known participants.
                    if own || order == Order::After {
                        result.self_checks += 1;
                    } else if order == Order::Before && label.is_some() {
                        result
                            .attestations
                            .entry((r.clone(), k.clone()))
                            .or_default()
                            .extend(*independent);
                        if *independent == Some(true)
                            && !result.agents.contains("unknown")
                            && matches!(
                                phase(review, r, k),
                                Some(Phase::Review | Phase::Verification)
                            )
                        {
                            result.independent.insert(decision);
                        }
                    }
                    result.reviewers.extend(label);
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

#[cfg(test)]
mod tests {
    use super::{Order, Repair, Times};
    use crate::store::TelemetryDb;

    #[test]
    fn member_times_come_from_the_native_record_of_the_same_kind() {
        let db = TelemetryDb::open_in_memory().unwrap();
        db.conn
            .execute_batch(
                "INSERT INTO requests (request_id, run_id, raw_model_id, scope, metric_mode,
                     completeness, started_at_ms, ended_at_ms, recorded_at_ms)
                 VALUES ('run:timed', 'run', 'm', 'request', 'delta', 'complete', 10, 30, 20),
                        ('run:silent', 'run', 'm', 'request', 'delta', 'complete', NULL, NULL, NULL);
                 INSERT INTO tool_calls (tool_call_id, run_id, tool_name, tool_category, status,
                     attempt_count, started_at_ms, ended_at_ms, completeness)
                 VALUES ('run:tool', 'run', 't', 'c', 'succeeded', 1, 40, NULL, 'complete');",
            )
            .unwrap();
        let mut times = Times {
            db: &db,
            attempts: Default::default(),
        };
        let mut of = |key: &str, tool: bool| {
            let mut stated = times.of("run", key, tool).unwrap();
            stated.sort_unstable();
            stated
        };
        assert_eq!(of("timed", false), [10, 20, 30]);
        assert!(of("silent", false).is_empty());
        assert!(of("absent", false).is_empty());
        assert_eq!(of("tool", true), [40]);
        assert!(of("absent", true).is_empty());
        assert!(of("tool", false).is_empty());
        assert!(of("timed", true).is_empty());
    }

    fn repair(records: &[(&str, &[i64])]) -> Repair {
        let mut repair = Repair::default();
        for (key, times) in records {
            repair.observe("run", key, times);
        }
        repair
    }

    fn cited(key: &str) -> (String, String) {
        ("run".to_owned(), key.to_owned())
    }

    #[test]
    fn a_verdict_is_a_recheck_only_once_its_reviewer_had_begun_the_repair() {
        let timed = repair(&[("fix-1", &[30, 20]), ("fix-2", &[40])]);
        assert_eq!(timed.order(&cited("review"), 19), Order::Before);
        assert_eq!(timed.order(&cited("review"), 20), Order::After);
        assert_eq!(timed.order(&cited("review"), 50), Order::After);
        // The cited record is part of the repair itself.
        assert_eq!(timed.order(&cited("fix-2"), 1), Order::After);
    }

    #[test]
    fn a_repair_record_without_a_native_time_cannot_prove_an_earlier_verdict() {
        let partial = repair(&[("fix-1", &[20]), ("fix-2", &[])]);
        assert_eq!(partial.order(&cited("review"), 19), Order::Unknown);
        assert_eq!(partial.order(&cited("review"), 20), Order::After);
        let untimed = repair(&[("fix", &[])]);
        assert_eq!(untimed.order(&cited("review"), i64::MAX), Order::Unknown);
        assert_eq!(untimed.order(&cited("fix"), 1), Order::After);
    }
}
