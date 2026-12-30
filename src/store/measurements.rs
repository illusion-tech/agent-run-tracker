//! Shared interpretation of the projected records behind Task and Run reports.

use std::collections::{BTreeSet, HashMap, HashSet};

use rusqlite::params;

use super::{CounterObservation, ExecuteCached, INVALID_CONTEXT, TelemetryDb, UNAVAILABLE_CONTEXT};
use crate::adapters::codex::{DESKTOP_SOURCE, complete_summary_usage};
use crate::counter;
use crate::coverage::{
    ApiReading, Cost, CostShare, Row as CoverageRow, RunNode, RunUsage, Scope, walk_forest,
};
use crate::model::{self, ModelId};
use crate::pricing::{self, CostBasisKey, PricingGap, RecordCostOutcome};
use crate::schema::{NormalizedUsage, has_declared_usage_gap};
use crate::usage::{self, Bounds};

/// Keep the v1 whole-Run link digest stable when report coverage changes.
/// This predates the CLI compaction check. Timing gaps do not affect usage.
pub(super) fn binding_missing_usage(declared: Option<&str>, effective: Option<&str>) -> bool {
    has_declared_usage_gap(declared)
        || effective.is_some_and(|reasons| {
            reasons.split(',').any(|gap| {
                matches!(
                    gap,
                    "transcript_unrecorded_calls" | "otel_delivery_unconfirmed" | "retired_source"
                )
            })
        })
}

/// Reporting can learn about unobserved work without changing historical
/// binding digests. Do not turn a timing-only gap into a usage gap.
pub(super) fn report_missing_usage(
    harness: &str,
    declared: Option<&str>,
    effective: Option<&str>,
) -> bool {
    binding_missing_usage(declared, effective)
        || (harness == crate::identity::T3_DESKTOP
            && super::declares_gap(effective, crate::pending_state::UNCOLLECTED_TAIL))
        || [
            "codex_compaction_unverified",
            "missing_compaction_response",
            "missing_t3_turn",
            "partial_t3_turn",
            "ambiguous_usage_overlap",
        ]
        .iter()
        .any(|reason| super::declares_gap(effective, reason))
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    Request,
    Snapshot,
    Summary,
    /// The usage of one model in one turn, over an unstated number of
    /// requests.
    Turn,
}

/// Classify the canonical row for both usage attribution and timing.
/// A transcript attempt can name an individual request without a message.
fn record_kind(
    request_id: &str,
    source: &str,
    scope: &str,
    metric_mode: &str,
    metered: bool,
    has_message: bool,
) -> (RecordKind, bool) {
    let key = request_id
        .split_once(':')
        .and_then(|(_, id)| crate::identity::RecordKey::decode(id).ok());
    let names_request = key.as_ref().is_some_and(|key| key.names_request());
    let kind = if (metered && source == crate::identity::CODEX_CLI)
        || key.is_some_and(|key| key.names_turn())
    {
        RecordKind::Turn
    } else if (source == DESKTOP_SOURCE && scope == "run_self")
        || (scope == "run_tree" && !has_message && !names_request)
    {
        RecordKind::Summary
    } else if metric_mode == "cumulative_snapshot" {
        RecordKind::Snapshot
    } else {
        RecordKind::Request
    };
    (kind, names_request)
}

impl TelemetryDb {
    /// Read the same entities used by totals, after metadata revisions and
    /// source anchor evidence have merged. Avoid pricing or resolving agents.
    pub(super) fn request_sample(&self, id: &str) -> rusqlite::Result<crate::registration::Sample> {
        let mut sample = crate::registration::Sample::default();
        let mut stmt = self.conn.prepare_cached(
            "SELECT request_id, source, scope, source_anchor,
                    started_at_ms, ended_at_ms, recorded_at_ms,
                    meter.entity IS NOT NULL, native_message_id IS NOT NULL
             FROM projected_requests
             LEFT JOIN codex_meter_rows meter ON meter.entity = request_id
             WHERE run_id = ?1 AND metric_mode = 'delta' AND scope IN ('request', 'run_self')",
        )?;
        let mut rows = stmt.query([id])?;
        while let Some(row) = rows.next()? {
            let source: String = row.get(1)?;
            if record_kind(
                &row.get::<_, String>(0)?,
                &source,
                &row.get::<_, String>(2)?,
                "delta",
                row.get(7)?,
                row.get(8)?,
            ) == (RecordKind::Request, true)
            {
                sample.observe(source, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?);
            }
        }
        Ok(sample)
    }
}

// An adjustment only replaces the two output fields. Preserve every
// unrelated category exactly as the cache and the v1 binding saw it.
struct ResumedOutput {
    bounds: Bounds,
    original_gap: Option<String>,
}

impl ResumedOutput {
    fn apply(self, mut projected: Bounds) -> Bounds {
        for field in [usage::OUTPUT, usage::REASONING] {
            projected.exact[field] = self.bounds.exact[field];
            projected.lower[field] = self.bounds.lower[field];
        }
        projected
    }
}

pub(super) struct Measurement {
    pub request_id: String,
    pub subset_only: bool,
    pub runtime_id: Option<String>,
    pub agent_ref: Option<String>,
    pub hosted_models: Option<super::evidence::Models>,
    pub splittable: bool,
    pub model: Option<ModelId>,
    pub effort: String,
    pub kind: RecordKind,
    pub request_latency_ms: Option<u64>,
    pub missing_baseline: bool,
    pub pricing_gaps: Vec<PricingGap>,
    pricing_source: String,
    pricing_times: [Option<i64>; 3],
    stated_cost: bool,
    pub row: CoverageRow,
    /// Live amount for a frozen v1 binding. Never serialized into its digest.
    pub reported: Option<Box<Bounds>>,
    pub inferred_initial_output: bool,
}

impl Measurement {
    /// Historical reports can use legacy labels. The member view only
    /// uses stated costs or prices for request-level provider evidence.
    pub(super) fn member_cost(&self) -> Option<Cost> {
        if self.stated_cost || self.hosted_models.is_some() {
            self.row.cost.clone()
        } else {
            Some(Cost::UNPRICED.with_gaps([PricingGap::MissingProviderModel.code()]))
        }
    }

    /// Calculate a separate counterfactual. No amount supplied by the
    /// source and no default model are inputs to these two scenarios.
    pub(super) fn scenario(&self, model: Option<&ModelId>) -> Cost {
        let Some(model) = model else {
            return Cost::UNPRICED;
        };
        let [start, end, at] = self.pricing_times;
        let p = pricing::price_record(
            self.kind,
            &self.pricing_source,
            Some(model),
            &self.row.usage.unwrap_or_default(),
            start,
            end,
            at,
            None,
            None,
            None,
            agent_run_registry::pricelist().ok(),
        );
        let c = match p.outcome {
            RecordCostOutcome::Recomputed {
                pricelist_version,
                model_ref,
                scalar,
            } => Cost::recomputed(pricelist_version, model_ref, scalar.lo, scalar.exact),
            _ => Cost::UNPRICED,
        };
        c.with_gaps(p.gaps.iter().map(PricingGap::code))
    }

    pub(super) fn observe_request(&self, members: &mut crate::request_coverage::RequestCoverage) {
        if self.kind == RecordKind::Request {
            members.observe_entity(&self.request_id);
        }
    }
}

/// A joint proof requires at least two candidate Runs.
pub(super) fn counter_ties(runs: &[super::details::RunInfo]) -> bool {
    runs.iter()
        .filter(|run| super::declares_gap(run.row.gap_reason.as_deref(), "ambiguous_counter_order"))
        .nth(1)
        .is_some()
}

/// Direct counter shares waiting for the Task population. Their original
/// bounds have already been observed by the breakdown and stay in SQLite.
#[derive(Default)]
pub(super) struct TaskCounters<'a> {
    shares: HashMap<String, (&'a str, Bounds)>,
}

/// Only a joint reading can reveal some conflicts. Report them on the
/// Task, without assigning the conflicting increment to a particular Run.
struct JointUsage {
    pub bounds: Bounds,
    pub conflicts: BTreeSet<&'static str>,
}

impl<'a> TaskCounters<'a> {
    pub fn collect(&mut self, run: &'a super::details::RunInfo, record: &mut Measurement) {
        if record.kind == RecordKind::Snapshot
            && record.row.scope == Scope::Direct
            && let Some(bounds) = record.row.usage.take()
        {
            self.shares.insert(
                std::mem::take(&mut record.request_id),
                (&run.row.run_id, bounds),
            );
        }
    }

    /// Pool the selected direct readings once per eligible stream.
    /// The sum belongs to the Task and cannot be split between Runs.
    fn join(&mut self, db: &TelemetryDb, excluded: &HashSet<&str>) -> Result<JointUsage, String> {
        let mut joint = JointUsage {
            bounds: Bounds::zero(),
            conflicts: BTreeSet::new(),
        };
        let runs: HashSet<_> = self
            .shares
            .values()
            .map(|&(id, _)| id)
            .filter(|id| !excluded.contains(id))
            .collect();
        if runs.len() < 2
            || db.state(UNAVAILABLE_CONTEXT)?.is_some()
            || db.state(INVALID_CONTEXT)?.is_some()
        {
            return Ok(joint);
        }
        let read_error = |e| format!("读取累计流候选归属失败: {e}");
        let mut stmt = db
            .conn
            .prepare_cached(
                "SELECT DISTINCT c.stream_key_json
             FROM counter_observations c JOIN requests r ON r.request_id = c.request_id
             WHERE c.run_id = ?1 AND instr(r.gap_reason, 'ambiguous_counter_order') > 0
               AND NOT EXISTS (SELECT 1 FROM unpaired_codex u WHERE u.request_id=c.request_id)",
            )
            .map_err(read_error)?;
        let mut streams = HashSet::new();
        for id in &runs {
            for key in stmt
                .query_map([id], |r| r.get::<_, String>(0))
                .map_err(read_error)?
            {
                streams.insert(key.map_err(read_error)?);
            }
        }
        for key in streams {
            let rows = db.counter_observations(&key)?;
            let readings: Vec<_> = rows.iter().map(CounterObservation::reading).collect();
            let selected: Vec<_> = rows
                .iter()
                .map(|row| {
                    let (id, bounds) = self.shares.get(row.request_id.as_ref()?)?;
                    (*id == row.run_id && !excluded.contains(id)).then_some(*bounds)
                })
                .collect();
            if let Some((total, conflicts)) = counter::joint_usage(&readings, &selected) {
                joint.bounds = joint.bounds.add(&total);
                joint.conflicts.extend(conflicts);
                // Keep these Runs present in the forest, with their
                // direct counter tokens counted only by the Task term.
                for (row, part) in rows.iter().zip(selected) {
                    if part.is_some()
                        && let Some((_, bounds)) = row
                            .request_id
                            .as_ref()
                            .and_then(|id| self.shares.get_mut(id))
                    {
                        *bounds = Bounds::zero();
                    }
                }
            }
        }
        Ok(joint)
    }

    /// A comparison can reuse each Run in several populations. Copy only
    /// selected data and only if we held back direct readings for a tie.
    pub fn cover_selection(
        &self,
        db: &TelemetryDb,
        nodes: &[RunNode<'a>],
        usage: &HashMap<&'a str, RunUsage>,
    ) -> Result<crate::coverage::Coverage<'a>, String> {
        if self.shares.is_empty() {
            return Ok(crate::coverage::cover(nodes, usage));
        }
        let selected = nodes.iter().map(|n| n.run_id).collect::<HashSet<_>>();
        let shares = self
            .shares
            .iter()
            .filter(|(_, (id, _))| selected.contains(id))
            .map(|(key, &share)| (key.clone(), share))
            .collect();
        let records = selected
            .into_iter()
            .filter_map(|id| usage.get(id).map(|u| (id, u.clone())))
            .collect();
        Self { shares }.cover(db, nodes, records)
    }

    pub fn cover(
        self,
        db: &TelemetryDb,
        nodes: &[RunNode<'a>],
        mut usage: HashMap<&'a str, RunUsage>,
    ) -> Result<crate::coverage::Coverage<'a>, String> {
        let joint = self.finish(db, nodes, &mut usage)?;
        let mut coverage = crate::coverage::cover(nodes, &usage);
        coverage.totals = coverage.totals.add(&joint.bounds);
        if !joint.conflicts.is_empty() {
            let fields = joint.conflicts.into_iter().collect::<Vec<_>>().join(", ");
            coverage
                .warnings
                .push(format!("usage_field_conflict: {fields}"));
        }
        Ok(coverage)
    }

    fn finish(
        mut self,
        db: &TelemetryDb,
        nodes: &[RunNode<'a>],
        usage: &mut HashMap<&'a str, RunUsage>,
    ) -> Result<JointUsage, String> {
        // A tree summary and its descendants are alternatives. A shared
        // increment below a summary cannot simply be added to that summary.
        let mut covered = HashSet::new();
        if !self.shares.is_empty() && usage.values().any(RunUsage::covers_tree) {
            walk_forest(
                nodes,
                |i| {
                    usage
                        .get(nodes[i].run_id)
                        .is_some_and(RunUsage::covers_tree)
                },
                |i, _, inherited| {
                    if inherited {
                        covered.insert(nodes[i].run_id);
                    }
                },
            );
        }
        let joint = self.join(db, &covered)?;
        for (id, bounds) in self.shares.into_values() {
            usage.entry(id).or_default().push_direct_tokens(bounds);
        }
        Ok(joint)
    }
}

impl TelemetryDb {
    /// Reuse the complete stream, including context readings. Only resumed
    /// streams with an unresolved local output share need a second look.
    fn resumed_outputs(&self, run_id: &str) -> Result<HashMap<String, ResumedOutput>, String> {
        let mut reports = HashMap::new();
        let read_error = |e| format!("读取累计流首段失败: {e}");
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT DISTINCT c.stream_key_json
             FROM counter_observations c JOIN requests r ON r.request_id = c.request_id
             WHERE c.run_id = ?1 AND c.fresh = 0 AND c.output_tokens IS NOT NULL
               AND r.missing_initial_baseline AND r.output_tokens IS NULL
               AND r.gap_reason = c.gap_reason
               AND NOT EXISTS (SELECT 1 FROM projection_state WHERE key IN (?2, ?3))",
            )
            .map_err(read_error)?;
        let streams = stmt
            .query_map(params![run_id, UNAVAILABLE_CONTEXT, INVALID_CONTEXT], |r| {
                r.get::<_, String>(0)
            })
            .map_err(read_error)?;
        for key in streams {
            let key = key.map_err(read_error)?;
            let semantics = Self::stream_semantics(&key)?;
            let rows = self.counter_observations(&key)?;
            let readings: Vec<_> = rows.iter().map(CounterObservation::reading).collect();
            let mut shares = counter::attribute(&readings, false);
            let Some((first, holder)) = counter::initial_output(&readings, &mut shares) else {
                continue;
            };
            let (Some(id), Some(other)) = (&rows[first].request_id, &rows[holder].request_id)
            else {
                continue;
            };
            if rows[first].run_id != run_id {
                continue;
            }
            let project = |i: usize, upper| {
                let (bounds, conflicts) = shares[i].bounds().project(semantics);
                let row = &rows[i];
                conflicts.is_empty().then(|| ResumedOutput {
                    bounds: bounds.for_report(upper),
                    original_gap: row.gap_reason.clone().or_else(|| {
                        (row.completeness != "complete")
                            .then(|| format!("request_{}", row.completeness))
                    }),
                })
            };
            let upper = shares[first].fields[usage::OUTPUT].and_then(|b| b.hi);
            let Some(prefix) = project(first, upper) else {
                continue;
            };
            if first != holder {
                let Some(rest) = project(holder, None) else {
                    continue;
                };
                reports.insert(other.clone(), rest);
            }
            reports.insert(id.clone(), prefix);
        }
        Ok(reports)
    }

    /// Resolve corrections before coalescing codes, for both the Run list
    /// and the diagnosis of that same Run in doctor and summary.
    pub(super) fn current_gap_reason(
        &self,
        run_id: &str,
        reason: &mut Option<String>,
    ) -> Result<(), String> {
        self.resumed_gap_reason(run_id, reason)?;
        *reason = super::metrics::unique_reasons(reason.as_deref());
        Ok(())
    }

    // A prefix stored against a smaller later increment can cause a
    // spurious usage_field_conflict. Reassemble the gaps by request so
    // real conflicts on other records of the same Run are never erased.
    fn resumed_gap_reason(&self, run_id: &str, reason: &mut Option<String>) -> Result<(), String> {
        if !reason.as_deref().is_some_and(|s| {
            s.contains("usage_field_conflict") && s.contains("missing_initial_baseline")
        }) {
            return Ok(());
        }
        let corrections = self.resumed_outputs(run_id)?;
        if corrections.is_empty() {
            return Ok(());
        }
        let read_error = |e| format!("读取累计流覆盖诊断失败: {e}");
        let mut stmt = self
            .prepare_coverage("SELECT request_id, reason FROM run_gaps WHERE run_id = ?1")
            .map_err(read_error)?;
        let gaps = stmt
            .query_map([run_id], |r| {
                let id: Option<String> = r.get(0)?;
                match id.as_ref().and_then(|id| corrections.get(id)) {
                    Some(c) => Ok(c.original_gap.clone()),
                    None => r.get(1),
                }
            })
            .map_err(read_error)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(read_error)?;
        let declared: Option<String> = self
            .conn
            .query_row(
                "SELECT current_reason FROM runs WHERE run_id = ?1",
                [run_id],
                |r| r.get(0),
            )
            .map_err(read_error)?;
        let distinct = gaps
            .into_iter()
            .flatten()
            .collect::<std::collections::BTreeSet<_>>();
        *reason = Some(
            declared
                .into_iter()
                .chain(distinct)
                .collect::<Vec<_>>()
                .join(","),
        );
        Ok(())
    }

    // Keep source gaps immutable. Project only the missing-usage component
    // for which the effective measurements now prove both totals.
    pub(super) fn refresh_usage_gaps(&self, run: &str) -> Result<(), String> {
        let mut rows = self
            .conn
            .prepare_cached(
                "SELECT request_id FROM requests WHERE run_id=?1
              AND (instr(',' || gap_reason || ',', ',missing_usage,') > 0
                OR instr(',' || gap_reason || ',', ',missing_terminal_usage,') > 0)",
            )
            .map_err(|e| e.to_string())?;
        let pending = rows
            .query_map([run], |r| r.get::<_, String>(0))
            .and_then(|r| r.collect::<rusqlite::Result<HashSet<_>>>())
            .map_err(|e| e.to_string())?;
        if pending.is_empty() {
            return Ok(());
        }
        for row in self.measurements(run)? {
            if pending.contains(&row.request_id) {
                let known = row.row.usage.is_some_and(|b| {
                    b.exact[usage::INPUT].is_some() && b.exact[usage::OUTPUT].is_some()
                });
                self.conn
                    .execute_cached(
                        if known {
                            "INSERT OR IGNORE INTO settled_usage VALUES (?1)"
                        } else {
                            "DELETE FROM settled_usage WHERE entity=?1"
                        },
                        [row.request_id],
                    )
                    .map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    pub(super) fn measurements(&self, run_id: &str) -> Result<Vec<Measurement>, String> {
        self.read_measurements(run_id, true)
    }

    /// Keep the v1 projection separate from deductions used in reports.
    pub(super) fn binding_measurements(&self, run_id: &str) -> Result<Vec<Measurement>, String> {
        let mut measurements = self.read_measurements(run_id, false)?;
        // #103 hashes the original counter shares, including the old implicit
        // zero. Recover those only for the digest. Link subtotals and every
        // other reader use the same conservative shares as the task report.
        let mut cli = measurements
            .iter_mut()
            .filter(|m| {
                m.pricing_source == crate::identity::CODEX_CLI && m.kind == RecordKind::Snapshot
            })
            .map(|m| (m.request_id.clone(), m))
            .collect::<HashMap<_, _>>();
        if cli.is_empty() {
            return Ok(measurements);
        }
        let unseen =
            self.state(UNAVAILABLE_CONTEXT)?.is_some() || self.state(INVALID_CONTEXT)?.is_some();
        let read_error = |e| format!("读取历史计数绑定失败: {e}");
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT DISTINCT c.stream_key_json
             FROM counter_observations c JOIN requests r ON r.request_id = c.request_id
             WHERE c.run_id = ?1 AND r.source = ?2",
            )
            .map_err(read_error)?;
        let streams = stmt
            .query_map(params![run_id, crate::identity::CODEX_CLI], |r| {
                r.get::<_, String>(0)
            })
            .map_err(read_error)?;
        for key in streams {
            let key = key.map_err(read_error)?;
            let semantics = Self::stream_semantics(&key)?;
            let rows = self.counter_observations(&key)?;
            let readings = rows
                .iter()
                .map(|row| counter::Reading {
                    fresh: !row.gap_reason.as_deref().is_some_and(super::lacks_baseline),
                    ..row.reading()
                })
                .collect::<Vec<_>>();
            for (row, share) in rows.iter().zip(counter::attribute(&readings, unseen)) {
                let Some(item) = row.request_id.as_ref().and_then(|id| cli.remove(id)) else {
                    continue;
                };
                let mut frozen = share.bounds().project(semantics).0;
                // The v1 projector wrote five fields. An inferred zero in the
                // sixth (uncached input) was never materialized in that row.
                if let Some(current) = item.row.usage {
                    frozen.exact[usage::UNCACHED] = current.exact[usage::UNCACHED];
                    frozen.lower[usage::UNCACHED] = current.lower[usage::UNCACHED];
                }
                item.row.usage = Some(frozen);
            }
        }
        Ok(measurements)
    }

    fn read_measurements(
        &self,
        run_id: &str,
        report_mode: bool,
    ) -> Result<Vec<Measurement>, String> {
        let mut reports = self.resumed_outputs(run_id)?;
        let agents = if report_mode {
            self.member_agents(run_id)?
        } else {
            HashMap::new()
        };
        // Both readers reconcile the same live bounds. Only binding
        // material retains the original projection alongside them.
        let mut observations = self.observations_by_request(run_id)?;
        let registry = if report_mode {
            Some(agent_run_registry::pricelist().map_err(|err| err.to_string())?)
        } else {
            None
        };
        let mut rstmt = self
            .conn
            .prepare_cached(
                "SELECT source, native_message_id, scope, metric_mode, missing_initial_baseline,
                        raw_model_id, COALESCE(effective_effort, 'unspecified'),
                        request_latency_ms, run_api_duration_ms, cost_usd,
                        input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                        output_tokens, reasoning_output_tokens, gap_reason,
                        lo_input_tokens, lo_cache_read_input_tokens,
                        lo_cache_write_input_tokens, lo_output_tokens,
                        lo_reasoning_output_tokens, source_anchor,
                        request_id, lo_cost_usd, cost_share_nanos,
                        cost_share_after, uncached_input_tokens,
                        lo_uncached_input_tokens, cost_basis, started_at_ms,
                        recorded_at_ms, ended_at_ms, hosted.runtime_id, hosted.agent_ref,
                        hosted.subject, native_bounds, meter.entity IS NOT NULL,
                        EXISTS (SELECT 1 FROM unpaired_codex u WHERE u.request_id=projected_requests.request_id),
                        COALESCE(meter.subset_only,0)
                 FROM projected_requests
                 LEFT JOIN hosted_members hosted ON hosted.entity = request_id
                 LEFT JOIN codex_meter_rows meter ON meter.entity = request_id
                 WHERE run_id = ?1",
            )
            .map_err(|err| format!("准备 requests 查询失败: {err}"))?;
        let rows = rstmt
            .query_map(params![run_id], |row| {
                let source: String = row.get(0)?;
                let native_message_id: Option<String> = row.get(1)?;
                let scope: String = row.get(2)?;
                let metric_mode: String = row.get(3)?;
                let missing_baseline: bool = row.get::<_, i64>(4)? != 0;
                let raw_model_id: String = row.get(5)?;
                let effort: String = row.get(6)?;
                let request_latency_ms: Option<u64> =
                    row.get::<_, Option<i64>>(7)?.map(|v| v as u64);
                let run_api_duration_ms: Option<u64> =
                    row.get::<_, Option<i64>>(8)?.map(|v| v as u64);
                let unpaired = row.get::<_, bool>(37)?;
                let cost_exact: Option<f64> = if unpaired { None } else { row.get(9)? };
                let observed = NormalizedUsage {
                    uncached_input_tokens: row.get::<_, Option<i64>>(26)?.map(|v| v as u64),
                    input_tokens: row.get::<_, Option<i64>>(10)?.map(|v| v as u64),
                    cache_read_input_tokens: row.get::<_, Option<i64>>(11)?.map(|v| v as u64),
                    cache_write_input_tokens: row.get::<_, Option<i64>>(12)?.map(|v| v as u64),
                    output_tokens: row.get::<_, Option<i64>>(13)?.map(|v| v as u64),
                    reasoning_output_tokens: row.get::<_, Option<i64>>(14)?.map(|v| v as u64),
                };
                let lower = NormalizedUsage {
                    uncached_input_tokens: row.get::<_, Option<i64>>(27)?.map(|v| v as u64),
                    input_tokens: row.get::<_, Option<i64>>(16)?.map(|v| v as u64),
                    cache_read_input_tokens: row.get::<_, Option<i64>>(17)?.map(|v| v as u64),
                    cache_write_input_tokens: row.get::<_, Option<i64>>(18)?.map(|v| v as u64),
                    output_tokens: row.get::<_, Option<i64>>(19)?.map(|v| v as u64),
                    reasoning_output_tokens: row.get::<_, Option<i64>>(20)?.map(|v| v as u64),
                };
                let anchor: Option<String> = row.get(21)?;
                // The exact columns hold proven values only; the lower
                // columns hold every proven lower bound.
                let exact = match (source.as_str(), scope.as_str()) {
                    (DESKTOP_SOURCE, "run_self") => {
                        let gap_reason: Option<String> = row.get(15)?;
                        complete_summary_usage(&observed, gap_reason.as_deref())
                    }
                    _ => observed,
                };
                let usage = Bounds {
                    exact: usage::fields(&exact),
                    lower: usage::fields(&lower),
                };
                let request_id: String = row.get(22)?;
                let original = usage;
                let resumed = reports
                    .remove(&request_id)
                    .filter(|_| !unpaired)
                    .map(|r| r.apply(original));
                let inferred_initial_output = exact.output_tokens.is_none()
                    && resumed
                        .as_ref()
                        .is_some_and(|b| b.exact[usage::OUTPUT].is_some());
                let usage = if unpaired {
                    Bounds::default()
                } else {
                    resumed.unwrap_or_else(|| original.for_report(None))
                };
                let lo_cost_usd: Option<f64> = if unpaired { None } else { row.get(23)? };
                let metered = row.get::<_, bool>(36)?;
                let (hosted_models, usage) = match row.get::<_, Option<String>>(34)? {
                    Some(subject) if !unpaired => {
                        let native = row
                            .get::<_, Option<String>>(35)?
                            .map(|s| {
                                serde_json::from_str::<Bounds>(&s).map_err(|e| {
                                    rusqlite::Error::FromSqlConversionFailure(
                                        35,
                                        rusqlite::types::Type::Text,
                                        Box::new(e),
                                    )
                                })
                            })
                            .transpose()?
                            .unwrap_or(usage);
                        let (models, bounds) = observations
                            .remove(&subject)
                            .unwrap_or_default()
                            .reconcile(native, usage::Semantics::of(&source));
                        (Some(models), bounds)
                    }
                    _ if metered && report_mode && source == DESKTOP_SOURCE => {
                        (Some(Default::default()), usage)
                    }
                    _ => (None, usage),
                };
                // Even an entirely unknown live amount must override a
                // previously exact v1 amount. Counter restoration below
                // may change the digest input once more.
                let reported = (!report_mode).then(|| Box::new(usage));
                let usage = if report_mode { usage } else { original };
                let native_cost_basis: Option<String> = row.get(28)?;
                let started_at_ms: Option<i64> = row.get(29)?;
                let recorded_at_ms: Option<i64> = row.get(30)?;
                let ended_at_ms: Option<i64> = row.get(31)?;
                let share_nanos: Option<i64> = if unpaired { None } else { row.get(24)? };
                let share_after: Option<String> = row.get(25)?;
                let desktop = source == DESKTOP_SOURCE && scope == "run_self";
                let tree = scope == "run_tree";
                let (kind, names_request) = record_kind(
                    &request_id,
                    &source,
                    &scope,
                    &metric_mode,
                    metered,
                    native_message_id.is_some(),
                );
                let model = (!desktop).then(|| model::canonical(&source, &raw_model_id));
                let effort = match model.as_ref().and_then(|m| m.effort) {
                    Some(requested) => requested.to_owned(),
                    None => effort,
                };
                let (cost, pricing_gaps, share_basis) = if report_mode {
                    let pricing_model = match &hosted_models {
                        Some(m) => m.provider_reported.reported(),
                        None => model.as_ref(),
                    };
                    let mut priced = pricing::price_record(
                        kind,
                        &source,
                        pricing_model,
                        &usage,
                        started_at_ms,
                        ended_at_ms,
                        recorded_at_ms,
                        cost_exact,
                        lo_cost_usd,
                        native_cost_basis.as_deref(),
                        registry,
                    );
                    if let Some(m) = &hosted_models
                        && pricing_model.is_none()
                        && matches!(priced.outcome, RecordCostOutcome::Unpriced)
                    {
                        priced.gaps = vec![if m.provider_reported.conflicting() {
                            PricingGap::ConflictingProviderModels
                        } else {
                            PricingGap::MissingProviderModel
                        }];
                    }
                    let gap_codes: Vec<String> = priced.gaps.iter().map(PricingGap::code).collect();
                    match priced.outcome {
                        RecordCostOutcome::Native { basis, scalar } => (
                            Cost::stated(basis, scalar.lo, scalar.exact).with_gaps(gap_codes),
                            priced.gaps,
                            Some(basis),
                        ),
                        RecordCostOutcome::Recomputed {
                            pricelist_version,
                            model_ref,
                            scalar,
                        } => (
                            Cost::recomputed(pricelist_version, model_ref, scalar.lo, scalar.exact)
                                .with_gaps(gap_codes),
                            priced.gaps,
                            Some(CostBasisKey::PricelistRecomputed),
                        ),
                        RecordCostOutcome::Unpriced => {
                            (Cost::UNPRICED.with_gaps(gap_codes), priced.gaps, None)
                        }
                    }
                } else {
                    let basis = native_cost_basis
                        .as_deref()
                        .and_then(CostBasisKey::parse)
                        .unwrap_or(CostBasisKey::Unknown);
                    let cost = match (cost_exact, lo_cost_usd) {
                        (None, None) => Cost::UNPRICED,
                        (exact, lo) => Cost::stated(basis, lo.or(exact).unwrap_or(0.0), exact),
                    };
                    (cost, Vec::new(), Some(basis))
                };
                let share = share_nanos.map(|nanos| CostShare {
                    id: request_id.clone(),
                    after: share_after,
                    nanos: nanos as u64,
                    basis: share_basis,
                });
                let api = run_api_duration_ms.map(|ms| ApiReading {
                    stream: anchor.map(|a| format!("{source}\u{1f}{a}")),
                    unit: request_id.clone(),
                    ms,
                });
                // Ingestion already enforces native record ownership and replay
                // deduplication. Only a named, individual delta can be separated
                // from descendant usage even when its scope is run_tree.
                let request_delta = names_request
                    && kind == RecordKind::Request
                    && metric_mode == "delta"
                    && !missing_baseline;
                let actor = match agents.get(&request_id) {
                    Some(resolved) => resolved.clone(),
                    None => row
                        .get::<_, Option<String>>(33)?
                        .filter(|s| s != "unassigned")
                        .map(|s| format!("{run_id}:{s}")),
                };
                Ok(Measurement {
                    subset_only: row.get(38)?,
                    request_id,
                    runtime_id: if metered {
                        Some(crate::execution::CODEX.to_owned())
                    } else {
                        row.get(32)?
                    },
                    agent_ref: actor,
                    hosted_models,
                    splittable: request_delta && scope == "run_self",
                    model,
                    effort,
                    kind,
                    request_latency_ms,
                    missing_baseline,
                    reported,
                    inferred_initial_output,
                    pricing_gaps,
                    pricing_source: source,
                    pricing_times: [started_at_ms, ended_at_ms, recorded_at_ms],
                    stated_cost: cost_exact.is_some() || lo_cost_usd.is_some(),
                    row: CoverageRow {
                        scope: if !tree {
                            Scope::Direct
                        } else if request_delta {
                            Scope::SubagentRequest
                        } else {
                            Scope::Subtree
                        },
                        usage: Some(usage),
                        cost: Some(cost),
                        api,
                        cost_share: share,
                    },
                })
            })
            .map_err(|err| format!("查询 requests 失败: {err}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("读取 requests 失败: {err}"))
    }
}
