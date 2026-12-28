//! Coverage belongs to one measure over one selection. The value comes
//! from the existing proof for that measure, never from a Run status or
//! by adding up the sample counts below.
mod collect;
mod project;

pub(super) use collect::{Collector, Evidence};
pub use collect::{ModelQuality, Quality};
pub(super) use project::Selection;
use std::collections::BTreeMap;

use serde::Serialize;

use crate::pricing::{CostBasisKey, ReportedCostBasis};

pub(super) struct Projection<'a> {
    pub proof: crate::coverage::Coverage<'a>,
    pub requests: crate::request_coverage::RequestCounts,
    pub evidence: Evidence,
    pub outcomes: super::outcomes::Accumulator,
}

impl Projection<'_> {
    pub fn metrics(&self) -> Coverage {
        self.evidence
            .project(&self.proof, &self.requests, Selection::default())
    }
}

/// An explicit zero is evidence. A missing value carries no numeric field.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "state", content = "value", rename_all = "snake_case")]
pub enum Estimate<T> {
    Exact(T),
    LowerBound(T),
    Unknown,
    NotApplicable,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Metric<T> {
    #[serde(flatten)]
    pub estimate: Estimate<T>,
    /// Counts describe the observed sample, not the size of a missing tail.
    #[serde(flatten)]
    pub sample: Sample,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize)]
pub struct Sample {
    pub measured: usize,
    pub eligible: usize,
    /// One count per affected object and code. A declaration without
    /// identifiable members counts once for its Run.
    pub reasons: BTreeMap<String, usize>,
}

impl Sample {
    fn reason(&mut self, code: &str, n: usize) {
        if n > 0 {
            *self.reasons.entry(code.to_owned()).or_default() += n;
        }
    }

    fn record(&mut self, known: bool, missing: &str) {
        self.eligible += 1;
        self.measured += usize::from(known);
        self.reason(missing, usize::from(!known));
    }

    fn include(&mut self, other: &Self) {
        self.measured += other.measured;
        self.eligible += other.eligible;
        for (reason, &n) in &other.reasons {
            self.reason(reason, n);
        }
    }

    fn metric<T>(self, exact: Option<T>, lower: Option<T>) -> Metric<T> {
        let estimate = match (exact, lower) {
            (Some(value), _) => Estimate::Exact(value),
            (None, Some(value)) => Estimate::LowerBound(value),
            (None, None) if self.eligible == 0 && self.reasons.is_empty() => {
                Estimate::NotApplicable
            }
            _ => Estimate::Unknown,
        };
        Metric {
            estimate,
            sample: self,
        }
    }

    /// How many observed members have the property? No observation of a
    /// property is not proof that its value is zero.
    fn count(self) -> Metric<usize> {
        let exact = self.measured == self.eligible && self.reasons.is_empty() && self.eligible != 0;
        let n = self.measured;
        self.metric(exact.then_some(n), (n > 0).then_some(n))
    }
}

/// State of a selected population. Counts of covered records (identity,
/// latency and tool results) are independent of the amounts they describe.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Coverage {
    pub requests: Metric<usize>,
    pub input_tokens: Metric<u64>,
    pub uncached_input_tokens: Metric<u64>,
    pub cache_read_input_tokens: Metric<u64>,
    pub cache_write_input_tokens: Metric<u64>,
    pub output_tokens: Metric<u64>,
    pub reasoning_output_tokens: Metric<u64>,
    pub total_tokens: Metric<u64>,
    pub estimated_cost_usd: Metric<f64>,
    pub cost_basis: Metric<ReportedCostBasis>,
    pub cost_by_basis: BTreeMap<CostBasisKey, Metric<f64>>,
    pub tool_results: Metric<usize>,
    pub tool_cumulative_time_ms: Metric<u64>,
    pub tool_active_time_ms: Metric<u64>,
    pub requests_with_latency: Metric<usize>,
    pub request_latency_sum_ms: Metric<u64>,
    pub run_api_duration_ms: Metric<u64>,
    pub reported_wall_ms: Metric<u64>,
    pub reported_wait_ms: Metric<u64>,
    pub harness: Metric<usize>,
    pub runtime: Metric<usize>,
    pub model: Metric<usize>,
    pub provider_model: Metric<usize>,
}

/// Compact the compatibility string only at read time, preserving its
/// original order. Distinct members with the same gap remain in Sample.
pub(super) fn unique_reasons(input: Option<&str>) -> Option<String> {
    let mut seen = std::collections::BTreeSet::new();
    let codes = input?
        .split(',')
        .filter(|s| !s.trim().is_empty() && seen.insert(s.trim()))
        .collect::<Vec<_>>()
        .join(",");
    (!codes.is_empty()).then_some(codes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_zero_and_absence_are_different() {
        let mut sample = Sample::default();
        assert_eq!(sample.clone().count().estimate, Estimate::NotApplicable);
        sample.record(false, "missing");
        let unknown = sample.clone().metric::<u64>(None, None);
        assert_eq!(unknown.estimate, Estimate::Unknown);
        assert!(
            serde_json::to_value(unknown)
                .unwrap()
                .get("value")
                .is_none()
        );
        assert_eq!(
            sample.clone().metric(None, Some(0)).estimate,
            Estimate::LowerBound(0)
        );
        assert_eq!(sample.metric(Some(0), Some(0)).estimate, Estimate::Exact(0));
    }

    #[test]
    fn an_overflow_is_local_to_the_duration_that_exceeds_the_limit() {
        let intervals = [(i64::MIN, i64::MAX), (0, 1)];
        let (cumulative, active) = crate::dedup::tool_time_sums(&intervals);
        assert_eq!(active, u128::from(u64::MAX));
        assert_eq!(cumulative, active + 1);
        assert_eq!(
            crate::dedup::tool_time_stats(&intervals),
            (u64::MAX, u64::MAX)
        );
    }

    #[test]
    fn preserve_members_when_coalescing_display_codes() {
        assert_eq!(unique_reasons(Some("b,a,b, a ,")).as_deref(), Some("b,a"));
        let mut first = Sample::default();
        first.record(false, "a");
        first.record(false, "a");
        let mut union = Sample::default();
        union.record(true, "a");
        union.include(&first);
        assert_eq!(union.reasons["a"], 2);
        assert_eq!(union.count().estimate, Estimate::LowerBound(1));
    }
}
