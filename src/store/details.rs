//! Run-level evidence, independent of the Task's selection of overlapping trees.

use std::collections::BTreeMap;

use rusqlite::params;
use serde::Serialize;

use super::{RecordKind, RunListRow, TelemetryDb, measurements, split_task_ids};
use crate::coverage::{Cost, CostShare};
use crate::pricing::CostEvidence;
use crate::schema::NormalizedUsage;
use crate::usage::{Bounds, Semantics};

/// A set of token counts. Cache tokens are part of input and reasoning is
/// part of output. Unknown fields are null, including uncached input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TokenCounts {
    pub input_tokens: Option<u64>,
    pub uncached_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
}

impl From<NormalizedUsage> for TokenCounts {
    fn from(u: NormalizedUsage) -> Self {
        Self {
            input_tokens: u.input_tokens,
            uncached_input_tokens: u.uncached_input_tokens,
            cache_read_input_tokens: u.cache_read_input_tokens,
            cache_write_input_tokens: u.cache_write_input_tokens,
            output_tokens: u.output_tokens,
            reasoning_output_tokens: u.reasoning_output_tokens,
            total_tokens: u
                .input_tokens
                .zip(u.output_tokens)
                .and_then(|(i, o)| i.checked_add(o)),
        }
    }
}

/// The proven lower bounds are omitted if identical to the exact fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TokenEvidence {
    pub exact: TokenCounts,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed: Option<TokenCounts>,
}

impl TokenEvidence {
    pub(super) fn new(mut bounds: Bounds, missing: bool) -> Self {
        if missing {
            bounds = bounds.unknown();
        }
        bounds.withdraw_contradicted(Semantics::ANY);
        let exact = TokenCounts::from(bounds.exact_usage());
        let mut observed = TokenCounts::from(bounds.lower_usage());
        // Even one side proves a lower bound on total. Neither side proves zero.
        if let (Some(value), None) | (None, Some(value)) =
            (observed.input_tokens, observed.output_tokens)
        {
            observed.total_tokens = Some(value);
        }
        let observed = (exact != observed).then_some(observed);
        Self { exact, observed }
    }
}

/// Model and effective effort as named on the evidence. A counter reading
/// describes a stream, so its label alone cannot price the interval by model.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ModelEvidence {
    pub model_id: Option<String>,
    pub effort: Option<String>,
    pub kind: RecordKind,
    pub records: usize,
    /// Only records of one model support this breakdown: individual requests,
    /// and the usage of a turn by model.
    pub tokens: Option<TokenEvidence>,
    #[serde(flatten)]
    pub cost: CostEvidence,
}

/// One disjoint class of records on this Run, with no descendant rows folded in.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunUsageDetail {
    pub tokens: TokenEvidence,
    #[serde(flatten)]
    pub cost: CostEvidence,
    pub models: Vec<ModelEvidence>,
    pub missing_initial_baseline: bool,
}

/// The original Run fields plus the available measurements for that Run.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunDetail {
    /// Whether usage was recorded at all, within the queried work item.
    pub measurement: super::run_state::Measurement,
    pub metric_coverage: super::metrics::Coverage,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub t3_turns: Vec<super::t3::Turn>,
    pub outcomes: super::outcomes::Report,
    #[serde(skip_serializing_if = "super::evidence::ModelEvidence::is_empty")]
    pub model_evidence: super::evidence::ModelEvidence,
    #[serde(flatten)]
    pub run: RunListRow,
    pub harness_id: String,
    pub request_coverage: crate::request_coverage::RequestCounts,
    pub started_at_ms: Option<i64>,
    pub ended_at_ms: Option<i64>,
    /// Directly projected records only, including shares of cumulative streams.
    pub direct: RunUsageDetail,
    /// Records scoped to the tree. They may overlap other Runs. Never sum
    /// these across rows or assign them as the parent's own consumption.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tree_records: Option<RunUsageDetail>,
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct ModelKey {
    pub model_id: Option<String>,
    pub effort: Option<String>,
    pub kind: RecordKind,
}

impl ModelKey {
    pub fn from_record(record: &measurements::Measurement) -> Self {
        let mut key = Self::from_label(record);
        // Cost-bearing distributions must use the same model as pricing.
        if let Some(layers) = &record.hosted_models {
            key.model_id = layers
                .provider_reported
                .reported()
                .map(|model| model.id.clone());
        }
        key
    }

    /// The legacy cohort's observed and plan_deviation fields use native labels.
    pub fn from_label(record: &measurements::Measurement) -> Self {
        Self {
            model_id: record
                .model
                .as_ref()
                .filter(|model| model.id != crate::model::UNKNOWN)
                .map(|model| model.id.clone()),
            effort: (record.effort != "unspecified").then(|| record.effort.clone()),
            kind: record.kind,
        }
    }

    pub fn attributable(&self) -> bool {
        matches!(self.kind, RecordKind::Request | RecordKind::Turn) && self.model_id.is_some()
    }
}

#[derive(Default)]
struct Accumulator {
    bounds: Option<Bounds>,
    cost: Option<Cost>,
    shares: Vec<CostShare>,
    models: BTreeMap<ModelKey, (usize, Bounds, Option<Cost>, Vec<CostShare>)>,
    missing_baseline: bool,
}

impl Accumulator {
    fn push(&mut self, record: &measurements::Measurement) {
        let Some(bounds) = record.row.usage else {
            return;
        };
        self.bounds = Some(self.bounds.map_or(bounds, |prior| prior.add(&bounds)));
        self.cost = Cost::combine(self.cost.take(), record.row.cost.clone());
        if let Some(share) = record.row.cost_share.clone() {
            self.shares.push(share);
        }
        self.missing_baseline |= record.missing_baseline;
        let key = ModelKey::from_record(record);
        self.models
            .entry(key)
            .and_modify(|(count, total, cost, shares)| {
                *count += 1;
                *total = total.add(&bounds);
                *cost = Cost::combine(cost.take(), record.row.cost.clone());
                if let Some(share) = record.row.cost_share.clone() {
                    shares.push(share);
                }
            })
            .or_insert_with(|| {
                (
                    1,
                    bounds,
                    record.row.cost.clone(),
                    record.row.cost_share.clone().into_iter().collect(),
                )
            });
    }

    fn finish(self, missing: bool) -> RunUsageDetail {
        let registry = agent_run_registry::pricelist().ok();
        let finish_cost = |cost: Option<Cost>, shares: &[CostShare]| -> CostEvidence {
            cost.map(|mut c| {
                c.apply_shares(shares);
                if missing {
                    c = c.into_unknown();
                }
                c.to_evidence(registry)
            })
            .unwrap_or_default()
        };
        let models = self
            .models
            .into_iter()
            .map(|(key, (records, bounds, cost, shares))| {
                let attributable = key.attributable();
                let tokens = attributable.then(|| TokenEvidence::new(bounds, missing));
                let cost = if attributable {
                    finish_cost(cost, &shares)
                } else {
                    CostEvidence::default()
                };
                ModelEvidence {
                    model_id: key.model_id,
                    effort: key.effort,
                    kind: key.kind,
                    records,
                    tokens,
                    cost,
                }
            })
            .collect();
        RunUsageDetail {
            tokens: TokenEvidence::new(self.bounds.unwrap_or_default(), missing),
            cost: finish_cost(self.cost, &self.shares),
            models,
            missing_initial_baseline: self.missing_baseline,
        }
    }
}

/// Predicates on the projected rows of a single work item. All must match.
#[derive(Debug, Default, Clone, Copy)]
pub struct RunFilter<'a> {
    pub run_id: Option<&'a str>,
    pub failed_or_cancelled: bool,
    pub incomplete: bool,
    /// Runs whose usage nothing states, whatever completeness they declare.
    pub unmeasured: bool,
}

/// The denominator belongs to the work item before applying the predicates.
#[derive(Debug, PartialEq, Serialize)]
pub struct RunDetails {
    #[serde(skip_serializing_if = "super::members::Report::no_members")]
    pub member_work: super::members::Report,
    pub task_id: String,
    pub total_runs: usize,
    pub matched_runs: usize,
    pub runs: Vec<RunDetail>,
}

pub(super) struct RunInfo {
    pub proof: crate::request_coverage::RunProof,
    pub row: RunListRow,
    pub parent_run_id: Option<String>,
    pub harness_id: String,
    pub started_at_ms: Option<i64>,
    pub ended_at_ms: Option<i64>,
    pub known_wait_time_ms: Option<u64>,
    pub missing_usage: bool,
    /// Distinct known responses plus one if this Run has any unenumerated sources.
    pub minimum_missing_compactions: usize,
    /// Original Run declaration, including the start while there is no end.
    pub declared_reason: Option<String>,
    /// The v1 link digest predates the CLI compaction coverage check.
    pub binding_missing_usage: bool,
}

impl TelemetryDb {
    /// Return only Runs linked to the requested work item, in ID order.
    /// A Run outside this work item is indistinguishable from an absent one.
    /// The projection has already attributed each counter across all Runs.
    pub fn run_details(
        &self,
        task_id: &str,
        run_id: Option<&str>,
    ) -> Result<Vec<RunDetail>, String> {
        let filter = RunFilter {
            run_id,
            ..RunFilter::default()
        };
        Ok(self.filtered_run_details(task_id, filter)?.runs)
    }

    /// Read the population and selected evidence from the same snapshot.
    /// Library callers may request all linked Runs, as in `run_details`.
    pub fn filtered_run_details(
        &self,
        task_id: &str,
        filter: RunFilter<'_>,
    ) -> Result<RunDetails, String> {
        crate::work_item::parse_work_item(task_id).map_err(|_| "无效的工作项 ID")?;
        if let Some(id) = filter.run_id {
            crate::run_id::validate_run_id(id).map_err(|_| "无效的 Run ID")?;
        }
        // Hold the same cache snapshot across membership and evidence reads.
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|err| format!("开始 Run 查询失败: {err}"))?;
        // Count real Runs, including when none match. A link with no
        // run_started record contributes no row to either report.
        let total_runs = tx.query_row(
            "SELECT COUNT(*) FROM run_tasks t JOIN runs r ON r.run_id = t.run_id WHERE t.task_id = ?1",
            [task_id], |row| row.get(0),
        ).map_err(|err| format!("统计工作项 Run 数量失败: {err}"))?;
        let rows = self.run_rows(Some(task_id), None, filter)?;
        let population = [task_id.to_owned()];
        let mut selected = Vec::with_capacity(rows.len());
        for info in rows {
            let measurement = self.measurement(&info.row.run_id, &population)?;
            if !filter.unmeasured || measurement == super::run_state::Measurement::Unmeasured {
                selected.push((info, measurement));
            }
        }
        let runs = selected
            .into_iter()
            .map(|(info, measurement)| {
                let mut direct = Accumulator::default();
                let mut tree = Accumulator::default();
                let mut model_evidence = super::evidence::ModelEvidence::default();
                let mut timeline = if info.harness_id == crate::identity::T3_DESKTOP {
                    super::t3::Timeline::read(self, &info.row.run_id)?
                } else {
                    super::t3::Timeline::default()
                };
                let projection = self.task_coverage(std::slice::from_ref(&info), |_, record| {
                    timeline.observe(record);
                    model_evidence.observe(record);
                    if record.row.scope.is_tree() {
                        tree.push(record);
                    } else {
                        direct.push(record);
                    }
                    Ok(())
                })?;
                let metric_coverage = projection.metrics();
                let request_coverage = projection.requests;
                Ok(RunDetail {
                    measurement,
                    t3_turns: timeline.finish(),
                    metric_coverage,
                    outcomes: projection.outcomes.finish(
                        request_coverage.request_count_known,
                        super::links::Redo::default(),
                    ),
                    run: info.row,
                    model_evidence,
                    request_coverage,
                    harness_id: info.harness_id,
                    started_at_ms: info.started_at_ms,
                    ended_at_ms: info.ended_at_ms,
                    direct: direct.finish(info.missing_usage),
                    tree_records: tree
                        .bounds
                        .is_some()
                        .then(|| tree.finish(info.missing_usage)),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let member_work = self.member_work(&[task_id.to_owned()], true, filter)?;
        tx.commit()
            .map_err(|err| format!("结束 Run 查询失败: {err}"))?;
        Ok(RunDetails {
            member_work,
            task_id: task_id.to_owned(),
            total_runs,
            matched_runs: runs.len(),
            runs,
        })
    }

    pub(super) fn run_rows(
        &self,
        task_filter: Option<&str>,
        status_filter: Option<&str>,
        filter: RunFilter<'_>,
    ) -> Result<Vec<RunInfo>, String> {
        self.read_snapshot(|| self.read_run_rows(task_filter, status_filter, filter))
    }

    fn read_run_rows(
        &self,
        task_filter: Option<&str>,
        status_filter: Option<&str>,
        filter: RunFilter<'_>,
    ) -> Result<Vec<RunInfo>, String> {
        let mut stmt = self
            .prepare_coverage(
                "SELECT r.run_id, (SELECT group_concat(t.task_id, ',' ORDER BY t.task_id)
                                   FROM run_tasks t WHERE t.run_id = r.run_id),
                        r.role, r.status, r.coverage, r.coverage_reason,
                        r.run_wall_time_ms,
                        (SELECT COUNT(1) FROM commit_links c WHERE c.run_id = r.run_id) AS commits,
                        r.harness_id, r.started_at_ms, r.ended_at_ms, r.gap_reason, r.parent_run_id,
                        r.root_runtime_id, r.root_runtime_version, r.completeness, r.end_tool_gaps,
                        r.known_wait_time_ms, COALESCE(c.missing, 0) + (
                            -- NULL counts from historical sources contribute one
                            -- affected Run alongside the enumerated responses.
                            SELECT COALESCE(SUM(d.missing_compactions), 0)
                                 + (COUNT(*) > COUNT(d.missing_compactions))
                            FROM desktop_usage d WHERE d.run_id = r.run_id
                        ), m.timing
                 FROM run_coverage r
                 LEFT JOIN member_scopes m ON m.owner=r.run_id
                 LEFT JOIN missing_hosted_compactions c ON c.owner=r.run_id
                 WHERE (?1 IS NULL OR EXISTS (
                           SELECT 1 FROM run_tasks t WHERE t.run_id = r.run_id AND t.task_id = ?1))
                   AND (?2 IS NULL OR r.status = ?2)
                   AND (?3 IS NULL OR r.run_id = ?3)
                   AND (NOT ?4 OR r.status IN ('failed', 'cancelled', 'aborted'))
                   AND (NOT ?5 OR r.coverage IS NULL OR r.coverage != 'complete')
                 ORDER BY r.run_id ASC",
            )
            .map_err(|err| format!("准备 list_runs 查询失败: {err}"))?;
        let rows = stmt
            .query_map(
                params![
                    task_filter,
                    status_filter,
                    filter.run_id,
                    filter.failed_or_cancelled,
                    filter.incomplete
                ],
                |row| {
                    let task_ids = split_task_ids(row.get(1)?);
                    let gap_reason: Option<String> = row.get(5)?;
                    let declared: Option<String> = row.get(11)?;
                    let end_declaration = if let Some(ended_at_ms) = row.get(10)? {
                        let gaps: Option<String> = row.get(16)?;
                        Some(super::EndDeclaration {
                            ended_at_ms,
                            completeness: row.get(15)?,
                            gap_reason: declared.clone(),
                            tool_gaps: gaps
                                .map(|s| serde_json::from_str(&s))
                                .transpose()
                                .map_err(|e| {
                                    rusqlite::Error::FromSqlConversionFailure(
                                        16,
                                        rusqlite::types::Type::Text,
                                        Box::new(e),
                                    )
                                })?
                                .unwrap_or_default(),
                        })
                    } else {
                        None
                    };
                    let binding_missing_usage = measurements::binding_missing_usage(
                        declared.as_deref(),
                        gap_reason.as_deref(),
                    );
                    let timing: Box<crate::registration::Timing> = row
                        .get::<_, Option<String>>(19)?
                        .map(|s| serde_json::from_str(&s))
                        .transpose()
                        .map_err(|e| {
                            rusqlite::Error::FromSqlConversionFailure(
                                19,
                                rusqlite::types::Type::Text,
                                Box::new(e),
                            )
                        })?
                        .unwrap_or_default();
                    Ok(RunInfo {
                        proof: Default::default(),
                        parent_run_id: row.get(12)?,
                        harness_id: row.get(8)?,
                        started_at_ms: row.get(9)?,
                        ended_at_ms: row.get(10)?,
                        known_wait_time_ms: row.get::<_, Option<i64>>(17)?.map(|v| v as u64),
                        minimum_missing_compactions: row.get(18)?,
                        binding_missing_usage,
                        missing_usage: measurements::report_missing_usage(
                            &row.get::<_, String>(8)?,
                            declared.as_deref(),
                            gap_reason.as_deref(),
                        ),
                        declared_reason: declared,
                        row: RunListRow {
                            end_declaration,
                            run_id: row.get(0)?,
                            declared_root_runtime: match row.get(13)? {
                                Some(runtime_id) => Some(crate::schema::RootRuntime {
                                    runtime_id,
                                    runtime_version: row.get(14)?,
                                }),
                                None => None,
                            },
                            shared: task_ids.len() > 1,
                            task_ids,
                            role: row.get(2)?,
                            status: row.get(3)?,
                            completeness: row.get(4)?,
                            gap_reason,
                            // The administrative lifetime of a retrospective receipt
                            // is not a historical work interval.
                            wall_time_ms: if timing.retrospective() {
                                None
                            } else {
                                row.get::<_, Option<i64>>(6)?.map(|v| v as u64)
                            },
                            timing,
                            commit_count: row.get::<_, i64>(7)? as usize,
                        },
                    })
                },
            )
            .map_err(|err| format!("查询 list_runs 失败: {err}"))?;
        let mut runs = rows
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("读取 list_runs 失败: {err}"))?;
        for info in &mut runs {
            // A whole-Run inventory cannot allocate requests among its work items.
            if matches!(
                info.harness_id.as_str(),
                crate::identity::T3_DESKTOP | crate::codex_meter::HARNESS
            ) {
                info.proof = self.run_proof(&info.row.run_id)?;
                info.missing_usage |= info.proof.unmeasured_requests > 0;
                if task_filter.is_some() && info.row.shared {
                    info.proof.manifests.clear();
                }
            }
            self.current_gap_reason(&info.row.run_id, &mut info.row.gap_reason)?;
        }
        Ok(runs)
    }
}
