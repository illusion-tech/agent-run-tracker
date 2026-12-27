//! A second view over the existing request projection. Membership never
//! creates a usage row, changes a native key or feeds the v1 link digest.
use super::{RunFilter, TelemetryDb, breakdown::Amount};
use crate::{
    attribution::{Cursor, Graph, Run, Value},
    coverage::Cost,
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

    pub(super) fn save_scope(&self, id: &str, run: &Run) -> Result<(), String> {
        let encoded = serde_json::to_string(run).map_err(|e| e.to_string())?;
        self.conn
            .execute(
                "INSERT OR REPLACE INTO member_scopes VALUES (?1,?2,?3)",
                params![id, run.changed(), encoded],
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
        graph.check().map_err(str::to_string)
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
        self.cost = Cost::combine(self.cost.take(), m.row.cost.clone());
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
}

#[derive(Default, Clone, Debug, PartialEq, Serialize)]
pub struct Report {
    pub tasks: Vec<String>,
    /// A closed Run inventory can only prove the same fully allocated population.
    pub observed_request_count: usize,
    pub exact_request_count: Option<usize>,
    pub request_count_known: bool,
    pub total_tokens: Option<u64>,
    pub assigned: Amounts,
    pub boundary: Amounts,
    #[serde(skip)]
    pub(super) revised: bool,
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
    pub fn no_members(&self) -> bool {
        self.members.is_empty()
    }
}

impl TelemetryDb {
    pub fn member_work(
        &self,
        tasks: &[String],
        details: bool,
        filter: RunFilter<'_>,
    ) -> Result<Report, String> {
        self.select_members(tasks, details, filter, false)
    }

    pub(super) fn select_members(
        &self,
        tasks: &[String],
        details: bool,
        filter: RunFilter<'_>,
        comparison: bool,
    ) -> Result<Report, String> {
        let mut selected = BTreeSet::new();
        let mut owners = BTreeSet::new();
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT t.owner FROM member_tasks t JOIN run_coverage r ON t.owner=r.run_id
             WHERE t.task_id=?1 AND (?2 IS NULL OR t.owner=?2)
             AND (NOT ?3 OR r.status IN ('failed','cancelled','aborted'))
             AND (NOT ?4 OR r.coverage IS NULL OR r.coverage!='complete')",
            )
            .map_err(sql)?;
        let mut repo = None;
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
                    |row| row.get::<_, String>(0),
                )
                .map_err(sql)?;
            for id in ids {
                owners.insert(id.map_err(sql)?);
            }
        }
        let mut out = Report::default();
        let mut boundary = Sum::default();
        let mut observed = crate::request_coverage::RequestCoverage::default();
        let mut proofs = Vec::new();
        let mut same_scope = true;
        let mut missing = false;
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
        for id in owners {
            let run = self.member_scope(&id)?;
            out.revised |= run.changed() || run.has_execution_context();
            proofs.push(self.run_proof(&id)?);
            let mut measured: BTreeMap<_, _> = self
                .measurements(&id)?
                .into_iter()
                .map(|r| (r.request_id.clone(), r))
                .collect();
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
                let intersects = recipients.iter().any(|t| selected.contains(t));
                let pending = recipients.len() > 1 && !explicit;
                let subset = recipients.iter().all(|t| selected.contains(t));
                let included = intersects && (subset || (!comparison && !pending));
                if intersects && !subset {
                    boundary.add(item);
                }
                if !seed.tool {
                    same_scope &= included;
                    missing |= recipients.is_empty() || (intersects && !included);
                    if included {
                        observed.observe_record(record_id);
                    }
                }
                if pending && intersects {
                    pooled.add(item);
                    out.gaps.unallocated_members += 1;
                } else if recipients.is_empty() {
                    unassigned.add(item);
                    out.gaps.unallocated_members += 1;
                }
                let runtime = item
                    .and_then(|m| m.runtime_id.clone())
                    .or_else(|| run.runtime_for(record_id));
                if included {
                    assigned.add(item);
                    if *explicit {
                        shared.add(item);
                    }
                    if actor.is_none() {
                        out.gaps.unresolved_agents += 1;
                    }
                    let key = actor.clone().unwrap_or_else(|| "unknown".into());
                    agents.entry(key).or_default().add(item);
                    phases
                        .entry(
                            stage.map_or_else(
                                || "unknown".into(),
                                |s| format!("{s:?}").to_lowercase(),
                            ),
                        )
                        .or_default()
                        .add(item);
                    engines
                        .entry(runtime.clone().unwrap_or_else(|| "unknown".into()))
                        .or_default()
                        .add(item);
                }
                if details
                    && (intersects || recipients.is_empty() || !run.linked.is_disjoint(&selected))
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
                    });
                }
            }
            out.gaps.unmeasured_records += measured.len();
        }
        let finish =
            |m: BTreeMap<String, Sum>| m.into_iter().map(|(k, v)| (k, v.finish())).collect();
        out.tasks = selected.into_iter().collect();
        out.assigned = assigned.finish();
        out.boundary = boundary.finish();
        let coverage = observed.for_runs(&proofs);
        out.observed_request_count = coverage.observed_request_count;
        out.exact_request_count = coverage
            .exact_request_count
            .filter(|_| same_scope && out.gaps.unmeasured_records == 0);
        out.request_count_known = out.exact_request_count.is_some();
        out.total_tokens = out
            .assigned
            .tokens
            .filter(|_| !missing && out.gaps.unmeasured_records == 0 && !proofs.is_empty());
        out.shared = shared.finish();
        out.pooled = pooled.finish();
        out.unassigned = unassigned.finish();
        out.by_agent = finish(agents);
        out.by_phase = finish(phases);
        out.by_runtime = finish(engines);
        Ok(out)
    }
}
