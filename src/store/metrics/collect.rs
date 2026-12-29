//! Count evidence while iterating the same projected rows as the report.
//! Tree arithmetic stays in coverage::cover, and ordered tool intervals
//! are unioned inside each Run before combining disjoint Run samples.
use super::{
    super::{
        RecordKind, TelemetryDb,
        details::{ModelKey, RunInfo, TokenEvidence},
        measurements::Measurement,
        outcomes,
    },
    Sample,
};
use crate::{
    outcomes::{Outcome, ToolGapState},
    pricing::CostBasisKey,
    request_coverage::RequestCoverage,
};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct ModelQuality {
    pub requests: usize,
    pub confirmed: usize,
    pub succeeded: usize,
}

/// Each request has at most one exclusion. A confirmed failure stays in
/// the denominator. Rollups and snapshots do not stand for requests.
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Quality {
    pub observed_requests: usize,
    pub eligible_requests: usize,
    pub unattributed_requests: usize,
    pub excluded: BTreeMap<&'static str, usize>,
    pub by_model: BTreeMap<String, ModelQuality>,
}

/// Both whole-Run and corrected member samples use the same model layer.
fn model_evidence(record: &Measurement) -> (ModelKey, &'static str) {
    let reason = match &record.hosted_models {
        Some(models) if models.provider_reported.conflicting() => "conflicting_provider_models",
        Some(_) => "missing_provider_model",
        None if matches!(record.kind, RecordKind::Snapshot | RecordKind::Summary) => {
            "aggregate_without_model_share"
        }
        None => "missing_model",
    };
    (ModelKey::from_record(record), reason)
}

impl Quality {
    pub(in crate::store) fn observe_member(&mut self, record: &Measurement, state: Outcome) {
        let (key, missing) = model_evidence(record);
        self.observe(key.model_id.as_deref(), missing, state);
    }

    fn observe(&mut self, model: Option<&str>, reason: &'static str, state: Outcome) {
        self.observed_requests += 1;
        let Some(model) = model else {
            self.unattributed_requests += 1;
            *self.excluded.entry(reason).or_default() += 1;
            return;
        };
        let bucket = self.by_model.entry(model.to_owned()).or_default();
        bucket.requests += 1;
        if state.confirmed() {
            self.eligible_requests += 1;
            bucket.confirmed += 1;
            bucket.succeeded += usize::from(state == Outcome::Succeeded);
        } else {
            let code = match state {
                Outcome::Conflict => "conflicting_request_results",
                Outcome::Pending => "pending_request_result",
                _ => "unknown_request_status",
            };
            *self.excluded.entry(code).or_default() += 1;
        }
    }

    fn include(&mut self, other: &Self) {
        self.observed_requests += other.observed_requests;
        self.eligible_requests += other.eligible_requests;
        self.unattributed_requests += other.unattributed_requests;
        for (code, count) in &other.excluded {
            *self.excluded.entry(code).or_default() += count;
        }
        for (key, item) in &other.by_model {
            let row = self.by_model.entry(key.clone()).or_default();
            row.requests += item.requests;
            row.confirmed += item.confirmed;
            row.succeeded += item.succeeded;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Field {
    Usage,
    Requests,
    Wall,
    Wait,
    Api,
    Input,
    UncachedInput,
    CacheRead,
    CacheWrite,
    Output,
    Reasoning,
    Total,
    CostBasis,
    Cost,
    ToolTime,
    ToolResult,
    Latency,
    Harness,
    Runtime,
    Model,
    ProviderModel,
}

#[derive(Default)]
pub(in crate::store) struct Evidence {
    fields: BTreeMap<Field, Sample>,
    pub bases: BTreeMap<CostBasisKey, Sample>,
    pub quality: Quality,
    pub wall: u128,
    pub wait: u128,
    pub latency: u128,
    pub cumulative: u128,
    pub active: u128,
    pub legacy_attempts: u64,
    pub legacy_calls: usize,
}

impl Evidence {
    pub fn include(&mut self, other: &Self) {
        for (&key, sample) in &other.fields {
            self.field(key).include(sample);
        }
        for (&key, sample) in &other.bases {
            self.bases.entry(key).or_default().include(sample);
        }
        self.quality.include(&other.quality);
        self.wall += other.wall;
        self.wait += other.wait;
        self.latency += other.latency;
        self.cumulative += other.cumulative;
        self.active += other.active;
        self.legacy_attempts += other.legacy_attempts;
        self.legacy_calls += other.legacy_calls;
    }

    fn field(&mut self, key: Field) -> &mut Sample {
        self.fields.entry(key).or_default()
    }

    pub(super) fn sample(&self, key: Field) -> Sample {
        self.fields.get(&key).cloned().unwrap_or_default()
    }

    fn observed_run(&mut self, run: &RunInfo, records: &[Measurement]) {
        let row = &run.row;
        self.wait += u128::from(run.known_wait_time_ms.unwrap_or(0));
        self.field(Field::Wait)
            .record(run.known_wait_time_ms.is_some(), "missing_wait_time");
        self.wall += u128::from(row.wall_time_ms.unwrap_or(0));
        self.field(Field::Wall)
            .record(row.wall_time_ms.is_some(), "missing_wall_time");
        self.field(Field::Harness).record(
            !matches!(run.harness_id.as_str(), "" | "unknown" | "unspecified"),
            "missing_harness",
        );
        let proof = &run.proof;
        // A missing or conflicting inventory in a sibling must not hide
        // differences that another Run can already establish on its own.
        let requests = self.field(Field::Requests);
        match proof.manifests.split_first() {
            None => requests.reason("missing_manifest", 1),
            Some((first, rest)) if rest.iter().any(|other| other != first) => {
                requests.reason("conflicting_manifests", 1);
            }
            Some((expected, _)) => {
                let mut local = RequestCoverage::default();
                for record in records {
                    record.observe_request(&mut local);
                }
                let (missing, unexpected) = local.differences(expected);
                requests.reason("missing_members", missing);
                requests.reason("unexpected_members", unexpected);
            }
        }
        self.field(Field::Api).eligible += 1;
        for code in row
            .gap_reason
            .iter()
            .flat_map(|s| s.split(','))
            .map(str::trim)
        {
            if run.missing_usage
                && super::super::measurements::report_missing_usage(
                    &run.harness_id,
                    Some(code),
                    Some(code),
                )
            {
                // A standalone declaration can name a gap without a source record.
                let affected = match code {
                    "missing_compaction_response" => run.minimum_missing_compactions.max(1),
                    _ => 1,
                };
                self.field(Field::Usage).reason(code, affected);
                self.field(Field::Requests).reason(code, affected);
            }
            // Only declarations can add a Run-wide gap. Reasons inferred from
            // individual attempts are already counted on their own evidence.
            if !crate::pending_state::names(run.declared_reason.as_deref(), code) {
                continue;
            }
            let reason = match code {
                crate::pending_state::UNRESOLVED_TOOL_RESULTS
                    if row
                        .end_declaration
                        .as_ref()
                        .is_none_or(|d| d.tool_gaps.is_empty()) =>
                {
                    "unscoped_tool_gap"
                }
                crate::pending_state::PENDING_TOOL_RESULT => code,
                _ => continue,
            };
            self.field(Field::ToolResult).reason(reason, 1);
            self.field(Field::ToolTime).reason(reason, 1);
        }
        self.field(Field::Usage)
            .reason("unmeasured_requests", proof.unmeasured_requests);
    }

    fn observe(&mut self, record: &Measurement, state: Outcome, latency: Option<u64>) {
        let (key, missing) = model_evidence(record);
        if let Some(models) = &record.hosted_models {
            self.field(Field::ProviderModel)
                .record(models.provider_reported.reported().is_some(), missing);
        }
        let attributed = key.attributable();
        self.field(Field::Model).record(attributed, missing);
        self.field(Field::Runtime).record(
            record
                .runtime_id
                .as_deref()
                .is_some_and(|r| !matches!(r, "" | "unknown" | "unspecified")),
            "missing_runtime",
        );
        if record.kind == RecordKind::Request {
            self.latency += u128::from(latency.unwrap_or(0));
            self.field(Field::Latency)
                .record(latency.is_some(), "missing_request_latency");
            self.quality
                .observe(key.model_id.as_deref(), missing, state);
        }
        let tokens = TokenEvidence::new(record.row.usage.unwrap_or_default(), false).exact;
        for (name, exact, missing) in [
            (Field::Input, tokens.input_tokens, "missing_input_tokens"),
            (
                Field::UncachedInput,
                tokens.uncached_input_tokens,
                "missing_uncached_input_tokens",
            ),
            (
                Field::CacheRead,
                tokens.cache_read_input_tokens,
                "missing_cache_read_input_tokens",
            ),
            (
                Field::CacheWrite,
                tokens.cache_write_input_tokens,
                "missing_cache_write_input_tokens",
            ),
            (Field::Output, tokens.output_tokens, "missing_output_tokens"),
            (
                Field::Reasoning,
                tokens.reasoning_output_tokens,
                "missing_reasoning_output_tokens",
            ),
            (Field::Total, tokens.total_tokens, "incomplete_usage"),
        ] {
            self.field(name).record(
                exact.is_some(),
                if record.missing_baseline {
                    "missing_initial_baseline"
                } else {
                    missing
                },
            );
        }
        let cost = record.row.cost.as_ref();
        let priced = cost.is_some_and(|c| {
            !c.bases.is_empty() && !c.has_unpriced && c.bases.values().all(|s| s.exact.is_some())
        });
        let known_basis = cost
            .is_some_and(|c| !c.bases.is_empty() && !c.bases.contains_key(&CostBasisKey::Unknown));
        self.field(Field::CostBasis)
            .record(known_basis, "missing_cost_basis");
        let price = self.field(Field::Cost);
        price.eligible += 1;
        price.measured += usize::from(priced);
        if !priced {
            let gaps = record
                .pricing_gaps
                .iter()
                .map(|g| g.code())
                .collect::<BTreeSet<_>>();
            if gaps.is_empty() {
                price.reason("incomplete_cost", 1);
            }
            for gap in gaps {
                price.reason(&gap, 1);
            }
        }
        if let Some(cost) = cost {
            for (&basis, scalar) in &cost.bases {
                self.bases
                    .entry(basis)
                    .or_default()
                    .record(scalar.exact.is_some(), "incomplete_cost");
            }
        }
    }
}

/// One pass per selection. Compare materializes disjoint Run samples once
/// and includes them only after its shared-Run and cutoff decisions.
#[derive(Default)]
pub(in crate::store) struct Collector {
    data: Evidence,
    outcomes: outcomes::Accumulator,
}

impl Collector {
    pub fn read(
        &mut self,
        db: &TelemetryDb,
        run: &RunInfo,
        records: &[Measurement],
    ) -> Result<(), String> {
        let id = &run.row.run_id;
        self.data.observed_run(run, records);
        self.outcomes.load(db, id)?;
        if records.iter().any(|m| m.row.api.is_some()) {
            self.data.field(Field::Api).measured += 1;
        } else {
            self.data
                .field(Field::Api)
                .reason("missing_run_api_duration", 1);
        }
        for record in records {
            let (state, _) = self.outcomes.member_state(&record.request_id, Some(record));
            let latency = self.outcomes.observe(id, record);
            self.data.observe(record, state, latency);
        }
        let mut intervals = self.outcomes.intervals(id);
        self.legacy_tools(db, id, &mut intervals)
            .map_err(|e| e.to_string())?;
        let (cumulative, active) = crate::dedup::tool_time_sums(&intervals);
        self.data.cumulative += cumulative;
        self.data.active += active;
        Ok(())
    }

    fn legacy_tools(
        &mut self,
        db: &TelemetryDb,
        id: &str,
        intervals: &mut Vec<(i64, i64)>,
    ) -> rusqlite::Result<()> {
        let mut stmt = db.conn.prepare_cached(
            "SELECT attempt_count, started_at_ms, ended_at_ms, status, gap_reason
             FROM tool_calls WHERE run_id=?1 AND parent_tool_call_id IS NULL AND desktop_stage IS NULL"
        )?;
        let mut rows = stmt.query([id])?;
        while let Some(row) = rows.next()? {
            let n: usize = row.get(0)?;
            let start: Option<i64> = row.get(1)?;
            let end: Option<i64> = row.get(2)?;
            let status: String = row.get(3)?;
            let reason: Option<String> = row.get(4)?;
            let results = self.data.field(Field::ToolResult);
            // A logical call can state one terminal without stating the
            // status of every prior retry in its attempt_count.
            results.eligible += n;
            results.reason("unobserved_tool_retries", n.saturating_sub(1));
            match status.as_str() {
                // Older Antigravity writers use cancelled for a dangling
                // finalized call. Only a cancellation with a result is known.
                _ if super::super::declares_gap(reason.as_deref(), "missing_tool_result") => {
                    results.reason("missing_tool_result", 1)
                }
                "succeeded" | "failed" | "timedout" | "cancelled" => results.measured += 1,
                "pending" => results.reason("pending_tool_result", 1),
                _ => results.reason("unknown_tool_status", 1),
            }
            self.data.legacy_calls += 1;
            self.data.legacy_attempts += n as u64;
            let valid = start.zip(end).filter(|(s, e)| s <= e);
            self.data.field(Field::ToolTime).record(
                valid.is_some(),
                if start.is_some() && end.is_some() {
                    "conflicting_tool_time"
                } else {
                    "missing_tool_time"
                },
            );
            intervals.extend(valid);
        }
        Ok(())
    }

    pub fn finish(mut self) -> (Evidence, outcomes::Accumulator) {
        let tools = self.outcomes.tools();
        let results = self.data.field(Field::ToolResult);
        results.reason("missing_tool_result", self.outcomes.missing_desktop_results);
        results.eligible += tools.attempts;
        results.measured += tools.attempts - tools.unresolved_results;
        for (&state, &n) in &tools.results {
            if let Some(gap) = ToolGapState::from_outcome(state) {
                results.reason(gap.code(), n);
            }
        }
        let timing = self.data.field(Field::ToolTime);
        timing.eligible += tools.attempts;
        timing.measured += tools.timed_attempts;
        timing.reason("conflicting_tool_time", tools.timing_conflicts);
        timing.reason(
            "missing_tool_time",
            tools
                .attempts
                .saturating_sub(tools.timed_attempts + tools.timing_conflicts),
        );
        (self.data, self.outcomes)
    }
}
