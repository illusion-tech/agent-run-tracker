//! A second view over the existing request projection. Membership never
//! creates a usage row, changes a native key or feeds the v1 link digest.
pub mod analysis;
use super::{RunFilter, TelemetryDb, breakdown::Amount, outcomes::Accumulator};
use crate::{
    attribution::{Cursor, Graph, Run, Value},
    coverage::{Cost, RunNode, walk_forest},
    pricing::CostEvidence,
    usage::Bounds,
};
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

fn sql(err: rusqlite::Error) -> String {
    err.to_string()
}

impl TelemetryDb {
    pub(super) fn member_agents(
        &self,
        id: &str,
    ) -> Result<std::collections::HashMap<String, Option<String>>, String> {
        let data: Option<String> = self
            .conn
            .query_row(
                "SELECT projection FROM member_scopes WHERE owner=?1 AND changed",
                [id],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        let mut result = std::collections::HashMap::new();
        if let Some(s) = data {
            let run: Run = serde_json::from_str(&s).map_err(|e| e.to_string())?;
            for record in run.seeds.keys() {
                let [_, cursor, _] = run.cursors(id, record);
                if let Value::Agent { agent } = cursor.value {
                    result.insert(format!("{id}:{record}"), agent);
                }
            }
        }
        Ok(result)
    }

    /// Resolve a private work receipt to a registered start and an immutable
    /// member. Later attribution changes cannot move these anchors.
    pub fn work_endpoint(
        &self,
        run_id: &str,
        record_id: &str,
    ) -> Result<Option<crate::work::Endpoint>, String> {
        use crate::work::{Endpoint, Member};
        let run = self.member_scope(run_id)?;
        Ok(run
            .header
            .start
            .zip(run.seeds.get(record_id))
            .map(|(start, seed)| Endpoint {
                run_id: run_id.into(),
                start,
                member: Member {
                    record_id: record_id.into(),
                    origin: seed.origin.clone(),
                },
            }))
    }

    pub(super) fn member_scope(&self, id: &str) -> Result<Run, String> {
        let s: Option<String> = self
            .conn
            .query_row(
                "SELECT projection FROM member_scopes WHERE owner=?1",
                [id],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql)?;
        s.map(|s| serde_json::from_str(&s).map_err(|e| e.to_string()))
            .unwrap_or_else(|| Ok(Run::default()))
    }

    fn timing_json(&self, id: &str, run: &Run) -> Result<String, String> {
        let sample = self.request_sample(id).map_err(sql)?;
        serde_json::to_string(&crate::registration::Timing::from_header(
            &run.header,
            &sample,
        ))
        .map_err(|e| e.to_string())
    }

    pub(super) fn refresh_timing(&self, id: &str) -> Result<(), String> {
        let run = self.member_scope(id)?;
        self.conn
            .execute(
                "UPDATE member_scopes SET timing=?2 WHERE owner=?1",
                params![id, self.timing_json(id, &run)?],
            )
            .map_err(sql)?;
        Ok(())
    }

    pub(super) fn save_scope(&self, id: &str, run: &Run) -> Result<(), String> {
        let encoded = serde_json::to_string(run).map_err(|e| e.to_string())?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO member_scopes VALUES (?1,?2,?3,?4)",
                params![
                    id,
                    // The receipt requires graph validation, but does not
                    // revise member attribution or the selected cost basis.
                    run.changed() || run.header.registration.is_some(),
                    encoded,
                    self.timing_json(id, run)?
                ],
            )
            .map_err(sql)?;
        for task in run.linked.union(&run.affected) {
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO member_tasks VALUES (?1,?2)",
                    params![task, id],
                )
                .map_err(sql)?;
        }
        Ok(())
    }

    pub(super) fn check_member_graph(&self) -> Result<(), String> {
        let changed: bool = self
            .conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM member_scopes WHERE changed)",
                [],
                |r| r.get(0),
            )
            .map_err(sql)?;
        if !changed {
            return Ok(());
        }
        let mut graph = Graph::default();
        let mut stmt = self
            .conn
            .prepare("SELECT owner,projection FROM member_scopes")
            .map_err(sql)?;
        let mut rows = stmt.query([]).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            let run: Run = serde_json::from_str(&row.get::<_, String>(1).map_err(sql)?)
                .map_err(|e| e.to_string())?;
            graph.add(&row.get::<_, String>(0).map_err(sql)?, &run);
        }
        let drafts = self
            .state(super::DRAFT_ENDPOINTS)?
            .map(|raw| serde_json::from_str(&raw))
            .transpose()
            .map_err(|e| e.to_string())?
            .unwrap_or_default();
        graph.check_with_drafts(drafts).map_err(str::to_string)
    }

    /// Fingerprint of the immutable public Run start. A parent link alone
    /// does not establish execution of any member.
    pub fn member_endpoint(
        &self,
        id: &str,
    ) -> Result<Option<crate::identity::PublicAnchor>, String> {
        Ok(self.member_scope(id)?.header.start)
    }
}

#[derive(Default, Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Gaps {
    pub unallocated_members: usize,
    pub unresolved_agents: usize,
    pub unmeasured_records: usize,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub missing_t3_turn: bool,
    pub results: analysis::ResultsGaps,
}

impl Gaps {
    pub(super) fn observe(&mut self, id: &str, scope: &Run) {
        for key in scope.seeds.keys() {
            let [tasks, agent, _] = scope.cursors(id, key);
            if matches!(&tasks.value,Value::Tasks{tasks,shared:false} if tasks.len()!=1) {
                self.unallocated_members += 1;
            }
            if matches!(agent.value, Value::Agent { agent: None }) {
                self.unresolved_agents += 1;
            }
        }
    }
}

#[derive(Default, Clone, Debug, PartialEq, Serialize)]
pub struct Amounts {
    pub requests: usize,
    pub tool_attempts: usize,
    pub tokens: Option<u64>,
    pub observed_tokens: Option<u64>,
    #[serde(flatten)]
    pub cost: CostEvidence,
}

impl Amounts {
    fn withhold_tokens(&mut self) {
        self.tokens = None;
        self.observed_tokens = None;
    }
}

#[derive(Default)]
struct Sum {
    requests: usize,
    tools: usize,
    bounds: Option<Bounds>,
    cost: Option<Cost>,
}

impl Sum {
    fn add(&mut self, item: Option<&super::measurements::Measurement>) {
        let Some(m) = item else {
            self.tools += 1;
            return;
        };
        self.requests += 1;
        let b = m.row.usage.unwrap_or_default();
        self.bounds = Some(self.bounds.map_or(b, |current| current.add(&b)));
        self.cost = Cost::combine(self.cost.take(), m.member_cost());
    }

    fn finish(self) -> Amounts {
        let amount = Amount::from_bounds(self.bounds.unwrap_or_else(Bounds::zero));
        Amounts {
            requests: self.requests,
            tool_attempts: self.tools,
            tokens: amount.tokens,
            observed_tokens: amount.observed_tokens,
            cost: self
                .cost
                .map(|c| c.to_evidence(agent_run_registry::pricelist().ok()))
                .unwrap_or_default(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Row {
    pub storing_run: String,
    pub record_id: String,
    pub is_tool: bool,
    pub included: bool,
    pub tasks: Cursor,
    pub agent: Cursor,
    pub phase: Cursor,
    pub runtime: Option<String>,
    pub declared_role: Option<String>,
    pub usage: Amounts,
    pub state: crate::outcomes::Outcome,
    pub retry: Option<bool>,
    pub verified_harness: Option<String>,
    pub provider_reported: Option<String>,
}

#[derive(Default, Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub analysis: analysis::Analysis,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_assessment: Option<super::compare::assessment::Assessment>,
    pub tasks: Vec<String>,
    /// A closed Run inventory can only prove the same fully allocated population.
    pub observed_request_count: usize,
    pub exact_request_count: Option<usize>,
    pub request_count_known: bool,
    pub total_tokens: Option<u64>,
    pub assigned: Amounts,
    /// A partial comparison cannot promote its assigned subtotal to a total.
    #[serde(skip)]
    pub(super) cost_lower_bound: Option<CostEvidence>,
    pub boundary: Amounts,
    #[serde(skip)]
    pub(super) revised: bool,
    #[serde(skip)]
    pub(super) unfinished: bool,
    /// Included once even if the selection contains several recipients.
    pub shared: Amounts,
    /// No per-item lower bound. Counted in the union only if all candidates are selected.
    pub pooled: Amounts,
    pub unassigned: Amounts,
    pub gaps: Gaps,
    pub by_agent: BTreeMap<String, Amounts>,
    pub by_phase: BTreeMap<String, Amounts>,
    pub by_runtime: BTreeMap<String, Amounts>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<Row>,
}

impl Report {
    /// Different token bases cannot form one count, even a lower bound.
    /// Keep counts of records and amounts in USD on their own bases.
    pub(super) fn withhold_mixed_tokens(&mut self) {
        self.total_tokens = None;
        let analysis = &mut self.analysis;
        for value in [
            &mut self.assigned,
            &mut self.boundary,
            &mut self.shared,
            &mut self.pooled,
            &mut self.unassigned,
        ]
        .into_iter()
        .chain(self.by_agent.values_mut())
        .chain(self.by_phase.values_mut())
        .chain(self.by_runtime.values_mut())
        .chain(analysis.by_reported_model.values_mut())
        .chain(analysis.by_declared_harness.values_mut())
        .chain(analysis.by_verified_harness.values_mut())
        {
            value.withhold_tokens();
        }
        for actor in analysis.by_agent.values_mut() {
            for value in actor
                .by_phase
                .values_mut()
                .chain(actor.requests.values_mut())
                .chain(actor.request_retries.iter_mut())
                .chain(actor.run_redos.iter_mut())
                .chain(actor.repairs.iter_mut())
                .chain(actor.retry_intersection.iter_mut())
                .chain(actor.retry_union.iter_mut())
                .chain(actor.repair_retry_overlap.iter_mut())
            {
                value.withhold_tokens();
            }
        }
    }

    pub fn no_members(&self) -> bool {
        self.members.is_empty()
    }
}

struct OwnerReading {
    id: String,
    parent: Option<String>,
    empty: bool,
    tree: bool,
}

impl OwnerReading {
    fn any_uncovered(readings: &[Self]) -> bool {
        if !readings.iter().any(|r| r.empty) {
            return false;
        }
        let nodes: Vec<_> = readings
            .iter()
            .map(|r| RunNode {
                run_id: &r.id,
                parent_run_id: r.parent.as_deref(),
                missing_usage: r.empty,
            })
            .collect();
        let mut uncovered = false;
        walk_forest(
            &nodes,
            |i| readings[i].tree,
            |i, _, covered| uncovered |= !covered && nodes[i].missing_usage,
        );
        uncovered
    }
}

pub(super) struct CohortScope<'a> {
    pub plan: Option<&'a super::compare::Plan>,
    pub entries: &'a BTreeMap<&'a str, i64>,
    pub earliest: &'a std::collections::HashMap<String, i64>,
}

impl TelemetryDb {
    pub fn member_work(
        &self,
        tasks: &[String],
        details: bool,
        filter: RunFilter<'_>,
    ) -> Result<Report, String> {
        self.read_snapshot(|| self.select_members(tasks, details, filter, None))
    }

    pub(super) fn select_members(
        &self,
        tasks: &[String],
        details: bool,
        filter: RunFilter<'_>,
        cohort: Option<CohortScope<'_>>,
    ) -> Result<Report, String> {
        let mut selected = BTreeSet::new();
        let mut owners = BTreeMap::new();
        let mut stmt = self
            .prepare_coverage(
                "SELECT t.owner, r.harness_id, r.gap_reason, r.coverage_reason FROM member_tasks t JOIN run_coverage r ON t.owner=r.run_id
             WHERE t.task_id=?1 AND (?2 IS NULL OR t.owner=?2)
             AND (NOT ?3 OR r.status IN ('failed','cancelled','aborted'))
             AND (NOT ?4 OR r.coverage IS NULL OR r.coverage!='complete')",
            )
            .map_err(sql)?;
        let mut repo = None;
        let mut missing = false;
        let mut usage_gap = false;
        for task in tasks {
            let item = crate::work_item::parse_work_item(task)?;
            if repo
                .replace(item.repository)
                .is_some_and(|prev| prev != item.repository)
            {
                return Err("member_work_item_elsewhere".into());
            }
            selected.insert(task.clone());
            let ids = stmt
                .query_map(
                    params![
                        task,
                        filter.run_id,
                        filter.failed_or_cancelled,
                        filter.incomplete
                    ],
                    |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            super::measurements::report_missing_usage(
                                &row.get::<_, String>(1)?,
                                row.get::<_, Option<String>>(2)?.as_deref(),
                                row.get::<_, Option<String>>(3)?
                                    .map(|s| {
                                        s.split(',')
                                            .filter(|r| *r != "missing_t3_turn")
                                            .collect::<Vec<_>>()
                                            .join(",")
                                    })
                                    .as_deref(),
                            ),
                        ))
                    },
                )
                .map_err(sql)?;
            let mut found = false;
            for id in ids {
                let (owner, gap) = id.map_err(sql)?;
                if filter.unmeasured
                    && self.measurement(&owner, std::slice::from_ref(task))?
                        != super::run_state::Measurement::Unmeasured
                {
                    continue;
                }
                owners.insert(owner, gap);
                found = true;
            }
            missing |= !found;
        }
        let mut activity = analysis::Builder::new(self, &selected)?;
        let mut out = Report::default();
        let comparison = cohort.is_some();
        let plan = cohort.as_ref().and_then(|c| c.plan);
        if let Some(plan) = plan {
            out.plan_assessment = Some(Default::default());
            out.revised = plan
                .strategy
                .iter()
                .any(|a| a.model_layer.is_some() || a.runtime_id.is_some());
        }
        let mut boundary = Sum::default();
        let mut observed = crate::request_coverage::RequestCoverage::default();
        let mut limits = [0_u64; crate::usage::FIELDS];
        let mut proofs = Vec::new();
        let mut readings = Vec::new();
        let mut same_scope = !missing;
        let mut current_tasks = BTreeSet::new();
        let (mut assigned, mut shared, mut pooled, mut unassigned) = (
            Sum::default(),
            Sum::default(),
            Sum::default(),
            Sum::default(),
        );
        let mut agents = BTreeMap::<String, Sum>::new();
        let mut phases = BTreeMap::<String, Sum>::new();
        let mut engines = BTreeMap::<String, Sum>::new();
        let mut role = self
            .conn
            .prepare_cached("SELECT role FROM runs WHERE run_id=?1")
            .map_err(sql)?;
        for (id, gap) in owners {
            let run = self.member_scope(&id)?;
            // The index also retains previous recipients for audit. Use
            // current assignments for both completeness and measurement.
            let mut relevant = false;
            let mut has_requests = false;
            let mut unresolved = false;
            for (record, seed) in &run.seeds {
                has_requests |= !seed.tool;
                let [tasks, _, _] = run.cursors(&id, record);
                if let Value::Tasks { tasks, .. } = tasks.value {
                    unresolved |= tasks.is_empty();
                    // An unresolved correction also concerns the last
                    // recipients, which need never have linked this Run.
                    for task in tasks
                        .into_iter()
                        .chain(seed.withdrawn_from.iter().cloned())
                        .filter(|t| selected.contains(t))
                    {
                        relevant = true;
                        current_tasks.insert(task);
                    }
                }
            }
            if !has_requests || unresolved {
                for task in run.linked.intersection(&selected) {
                    relevant = true;
                    current_tasks.insert(task.clone());
                }
            }
            // Moving the final member away is still a revision. Falling
            // back to the historical Run totals would undo the correction.
            out.revised |= run.changed() || run.has_execution_context();
            // Receipts are scoped to their original task. They can become
            // detached precisely when no member of this Run remains.
            activity.owner(&id, &run);
            if !relevant && !details {
                continue;
            }
            let (harness, unfinished): (String, bool) = self
                .conn
                .query_row(
                    "SELECT harness_id, ended_at_ms IS NULL FROM runs WHERE run_id=?1",
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .map_err(sql)?;
            let mut states = Accumulator::default();
            states.load(self, &id)?;
            let mut measured: BTreeMap<_, _> = self
                .measurements(&id)?
                .into_iter()
                .map(|r| (r.request_id.clone(), r))
                .collect();
            if relevant {
                let mut proof = self.run_proof(&id)?;
                proof.missing_turn = false;
                usage_gap |= gap || proof.unmeasured_requests > 0;
                // A closed, empty inventory can prove an empty member set.
                // A Run with no readings and no such proof cannot.
                let empty_inventory = !has_requests
                    && !proof.manifests.is_empty()
                    && proof.manifests.iter().all(BTreeSet::is_empty);
                let empty = !empty_inventory && !measured.values().any(|m| m.row.usage.is_some());
                let tree = measured
                    .values()
                    .any(|m| m.row.scope.is_tree() && m.row.usage.is_some());
                readings.push(OwnerReading {
                    id: id.clone(),
                    parent: run.header.parent.clone(),
                    empty,
                    tree,
                });
                proofs.push(proof);
            }
            for (record_id, seed) in &run.seeds {
                let item = if seed.tool {
                    None
                } else {
                    let Some(m) = measured.remove(&format!("{id}:{record_id}")) else {
                        continue;
                    };
                    if m.row.scope.is_tree() || m.kind != super::RecordKind::Request {
                        out.gaps.unmeasured_records += 1;
                        continue;
                    }
                    // Bound the complete population before adding overlapping
                    // subsets, including corrected, previously unlinked items.
                    if let Some(b) = m.row.usage {
                        for (i, sum) in limits.iter_mut().enumerate() {
                            *sum = sum
                                .checked_add(b.lower[i].max(b.exact[i]).unwrap_or_default())
                                .ok_or("token overflow")?;
                        }
                        limits[crate::usage::INPUT]
                            .checked_add(limits[crate::usage::OUTPUT])
                            .ok_or("token overflow")?;
                    }
                    Some(m)
                };
                let item = item.as_ref();
                let [tasks, agent, phase] = run.cursors(&id, record_id);
                let Value::Tasks {
                    tasks: recipients,
                    shared: explicit,
                } = &tasks.value
                else {
                    unreachable!()
                };
                let Value::Agent { agent: actor } = &agent.value else {
                    unreachable!()
                };
                let Value::Phase { phase: stage } = &phase.value else {
                    unreachable!()
                };
                let unassigned_here = recipients.is_empty()
                    && (!run.linked.is_disjoint(&selected)
                        || seed.withdrawn_from.iter().any(|t| selected.contains(t)));
                let intersects = recipients.iter().any(|t| selected.contains(t));
                let pending = recipients.len() > 1 && !explicit;
                let subset = recipients.iter().all(|t| selected.contains(t));
                let early = cohort.as_ref().is_some_and(|c| {
                    recipients.iter().any(|t| {
                        c.entries.get(t.as_str()).is_some_and(|start| {
                            c.earliest.get(&id).is_none_or(|time| time < start)
                        })
                    })
                });
                let included = intersects && !early && (subset || (!comparison && !pending));
                if intersects && (!subset || early) {
                    boundary.add(item);
                }
                if !seed.tool {
                    same_scope &= !relevant || included;
                    missing |= relevant && (unassigned_here || (intersects && !included));
                    if included {
                        observed.observe_record(record_id);
                    }
                }
                if pending && intersects {
                    pooled.add(item);
                    out.gaps.unallocated_members += 1;
                } else if unassigned_here {
                    unassigned.add(item);
                    out.gaps.unallocated_members += 1;
                }
                let runtime = item
                    .and_then(|m| m.runtime_id.clone())
                    .or_else(|| run.runtime_for(record_id));
                let verified = run.host(record_id).map(|_| harness.as_str());
                let (state, retry) = states.member_state(record_id, item);
                if included {
                    out.unfinished |= unfinished;
                    assigned.add(item);
                    if *explicit {
                        shared.add(item);
                    }
                    if actor.is_none() {
                        out.gaps.unresolved_agents += 1;
                    }
                    let key = actor.clone().unwrap_or_else(|| "unknown".into());
                    agents.entry(key).or_default().add(item);
                    let stage = stage
                        .map_or_else(|| "unknown".to_owned(), |s| format!("{s:?}").to_lowercase());
                    activity.observe(
                        &id,
                        &analysis::Included {
                            actor: actor.as_deref().unwrap_or("unknown"),
                            stage: &stage,
                            tasks: recipients,
                            declared: &harness,
                            verified,
                            measurement: item,
                            state,
                            retry,
                        },
                    );
                    if let (Some(check), Some(plan), Some(m)) =
                        (&mut out.plan_assessment, plan, item)
                    {
                        check.observe(plan, m, verified, &stage);
                    }
                    phases.entry(stage).or_default().add(item);
                    engines
                        .entry(runtime.clone().unwrap_or_else(|| "unknown".into()))
                        .or_default()
                        .add(item);
                }
                if details && (intersects || unassigned_here || !run.linked.is_disjoint(&selected))
                {
                    let mut single = Sum::default();
                    single.add(item);
                    let declared_role = if let Some((executor, "root")) =
                        actor.as_deref().and_then(|s| s.split_once(':'))
                    {
                        role.query_row([executor], |r| r.get(0))
                            .optional()
                            .map_err(sql)?
                    } else {
                        None
                    };
                    out.members.push(Row {
                        storing_run: id.clone(),
                        record_id: record_id.clone(),
                        is_tool: seed.tool,
                        included,
                        tasks,
                        agent,
                        phase,
                        runtime,
                        declared_role,
                        usage: single.finish(),
                        state,
                        retry: retry.then_some(true),
                        verified_harness: verified.map(str::to_owned),
                        provider_reported: item
                            .and_then(|m| m.hosted_models.as_ref())
                            .map(|m| m.provider_reported.key().to_owned()),
                    });
                }
            }
            if relevant {
                out.gaps.unmeasured_records += measured.values().filter(|m| !m.subset_only).count();
            }
        }
        let finish =
            |m: BTreeMap<String, Sum>| m.into_iter().map(|(k, v)| (k, v.finish())).collect();
        out.analysis = activity.finish(self, details)?;
        out.gaps.results = out.analysis.gaps.clone();
        missing |= !selected.is_subset(&current_tasks);
        same_scope &= !missing;
        out.tasks = selected.into_iter().collect();
        for task in &out.tasks {
            out.gaps.missing_t3_turn |= self.missing_member_turn(Some(task))?;
        }
        usage_gap |= out.gaps.missing_t3_turn;
        same_scope &= !out.gaps.missing_t3_turn;
        // Traverse only the current owners. A historical Run that no longer
        // contributes any members must not reopen this group's bounds.
        // No request was assigned for an empty Run. Keep the independently
        // attributable subtotal, and withhold the whole population's total.
        missing |= OwnerReading::any_uncovered(&readings);
        out.assigned = assigned.finish();
        if usage_gap {
            let exact = out.assigned.tokens.take();
            if out.assigned.requests > 0 && exact.is_some() {
                out.assigned.observed_tokens = exact;
            }
        }
        out.boundary = boundary.finish();
        let coverage = observed.for_runs(&proofs);
        out.observed_request_count = coverage.observed_request_count;
        out.exact_request_count = coverage
            .exact_request_count
            .filter(|_| same_scope && out.gaps.unmeasured_records == 0);
        out.request_count_known = out.exact_request_count.is_some();
        out.total_tokens = out.assigned.tokens.filter(|_| {
            !missing
                && out.gaps.unmeasured_records == 0
                && !proofs.is_empty()
                && (out.assigned.requests > 0 || out.exact_request_count == Some(0))
        });
        out.shared = shared.finish();
        out.pooled = pooled.finish();
        out.unassigned = unassigned.finish();
        out.by_agent = finish(agents);
        out.by_phase = finish(phases);
        out.by_runtime = finish(engines);
        Ok(out)
    }
}
