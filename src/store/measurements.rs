//! Shared interpretation of the projected records behind Task and Run reports.

use rusqlite::params;

use super::TelemetryDb;
use crate::adapters::codex::{DESKTOP_SOURCE, complete_summary_usage};
use crate::coverage::{ApiReading, Cost, CostShare, Row as CoverageRow, Scope};
use crate::model::{self, ModelId};
use crate::schema::{NormalizedUsage, has_declared_usage_gap};
use crate::usage::{self, Bounds};

/// An incomplete latency measurement alone need not invalidate token counts.
pub(super) fn missing_usage(declared: Option<&str>, effective: Option<&str>) -> bool {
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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    Request,
    Snapshot,
    Summary,
}

pub(super) struct Measurement {
    pub request_id: String,
    pub splittable: bool,
    pub model: Option<ModelId>,
    pub effort: String,
    pub kind: RecordKind,
    pub has_latency: bool,
    pub missing_baseline: bool,
    pub row: CoverageRow,
    pub initial_output_upper: Option<u64>,
}

impl TelemetryDb {
    pub(super) fn measurements(&self, run_id: &str) -> Result<Vec<Measurement>, String> {
        self.read_measurements(run_id, Bounds::for_report)
    }

    /// The v1 binding hashes the projected fields, including whether the
    /// source disclosed zero reasoning. Report deductions are not evidence.
    pub(super) fn binding_measurements(&self, run_id: &str) -> Result<Vec<Measurement>, String> {
        self.read_measurements(run_id, |bounds, _| bounds)
    }

    fn read_measurements(
        &self,
        run_id: &str,
        view: fn(Bounds, Option<u64>) -> Bounds,
    ) -> Result<Vec<Measurement>, String> {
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
                        lo_uncached_input_tokens,
                        CASE WHEN metric_mode = 'cumulative_snapshot'
                                   AND missing_initial_baseline AND output_tokens IS NULL
                        THEN (SELECT c.output_tokens FROM counter_observations c
                              WHERE c.fresh = 0 AND c.request_id = r.request_id
                                AND c.run_id = r.run_id
                                AND c.reasoning_output_tokens = r.reasoning_output_tokens)
                        END
                 FROM projected_requests r WHERE run_id = ?1",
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
                let cost_exact: Option<f64> = row.get(9)?;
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
                // The first group's upper bound is its cumulative reading.
                // Use it only when the same record owns the entire reasoning
                // prefix. A gap in ordering or coverage can widen a share for
                // reasons other than the missing baseline.
                let initial_output_upper = match row.get::<_, Option<i64>>(28)? {
                    Some(upper) => {
                        let gaps: Option<String> = row.get(15)?;
                        gaps.as_deref()
                            .filter(|g| {
                                g.split(',').all(|code| {
                                    matches!(code, "missing_initial_baseline" | "missing_timestamp")
                                })
                            })
                            .map(|_| upper as u64)
                    }
                    None => None,
                };
                let usage = view(
                    Bounds {
                        exact: usage::fields(&exact),
                        lower: usage::fields(&lower),
                    },
                    initial_output_upper,
                );
                let request_id: String = row.get(22)?;
                let lo_cost_usd: Option<f64> = row.get(23)?;
                let share = row
                    .get::<_, Option<i64>>(24)?
                    .map(|nanos| -> rusqlite::Result<CostShare> {
                        Ok(CostShare {
                            id: request_id.clone(),
                            after: row.get(25)?,
                            nanos: nanos as u64,
                        })
                    })
                    .transpose()?;
                let desktop = source == DESKTOP_SOURCE && scope == "run_self";
                let tree = scope == "run_tree";
                // A request need not name a message. Preserve transcript attempts
                // and OTel subagent requests that have their own record identity.
                let names_request = request_id
                    .split_once(':')
                    .and_then(|(_, id)| crate::identity::RecordKey::decode(id).ok())
                    .is_some_and(|key| key.names_request());
                let kind = if desktop || (tree && native_message_id.is_none() && !names_request) {
                    RecordKind::Summary
                } else if metric_mode == "cumulative_snapshot" {
                    RecordKind::Snapshot
                } else {
                    RecordKind::Request
                };
                let model = (!desktop).then(|| model::canonical(&source, &raw_model_id));
                let effort = match model.as_ref().and_then(|m| m.effort) {
                    Some(requested) => requested.to_owned(),
                    None => effort,
                };
                let cost = match (cost_exact, lo_cost_usd) {
                    (None, None) => Cost::UNPRICED,
                    (exact, lo) => Cost::stated(lo.or(exact).unwrap_or(0.0), exact),
                };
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
                Ok(Measurement {
                    request_id,
                    splittable: request_delta && scope == "run_self",
                    model,
                    effort,
                    kind,
                    has_latency: request_latency_ms.is_some(),
                    missing_baseline,
                    initial_output_upper,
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
