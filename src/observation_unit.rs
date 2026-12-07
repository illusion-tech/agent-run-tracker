//! Observation units: the facts of one Claude Code stream summary.
//!
//! A stream summary (`result`) states several facts: the usage of its turn,
//! the usage of the messages that the turn does not count, and its times.
//! Copies of the summary may disclose more or fewer fields of each fact, so
//! each record names the fact and the fields it discloses. The rule set and
//! the projection merge every disclosure of one fact field by field with
//! [`merge`]: a field stated by one record is taken from it, equal values
//! agree, and different values conflict.

use std::collections::BTreeMap;

use crate::identity::SummaryField;
use crate::schema::{EventEnvelope, EventPayload};

/// The value of one disclosed field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum FactValue {
    Count(u64),
    Cost(f64),
    Time(i64),
}

impl FactValue {
    fn agrees(self, other: Self) -> bool {
        match (self, other) {
            (Self::Cost(a), Self::Cost(b)) => costs_agree(a, b),
            (a, b) => a == b,
        }
    }
}

/// The fields a request record states, as stream summary fields.
pub fn disclosed(event: &EventEnvelope) -> Vec<(SummaryField, FactValue)> {
    let EventPayload::RequestCompleted {
        usage,
        cost_usd,
        ended_at_ms,
        run_duration_ms,
        run_api_duration_ms,
        ..
    } = &event.payload
    else {
        return Vec::new();
    };
    use SummaryField as F;
    let count = |v: Option<u64>| v.map(FactValue::Count);
    [
        (F::Uncached, count(usage.uncached_input_tokens)),
        (F::CacheRead, count(usage.cache_read_input_tokens)),
        (F::CacheWrite, count(usage.cache_write_input_tokens)),
        (F::Output, count(usage.output_tokens)),
        (F::Reasoning, count(usage.reasoning_output_tokens)),
        (F::Cost, cost_usd.map(FactValue::Cost)),
        (F::Timestamp, ended_at_ms.map(FactValue::Time)),
        (F::Duration, count(*run_duration_ms)),
        (F::ApiDuration, count(*run_api_duration_ms)),
    ]
    .into_iter()
    .filter_map(|(field, value)| value.map(|v| (field, v)))
    .collect()
}

/// Every disclosure of one fact, merged field by field.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Merged {
    /// The value of each field on which the disclosures agree.
    pub values: BTreeMap<SummaryField, FactValue>,
    /// Fields that two disclosures state differently. They have no value.
    pub conflicts: Vec<SummaryField>,
}

impl Merged {
    pub fn count(&self, field: SummaryField) -> Option<u64> {
        match self.values.get(&field) {
            Some(FactValue::Count(v)) => Some(*v),
            _ => None,
        }
    }

    pub fn cost(&self) -> Option<f64> {
        match self.values.get(&SummaryField::Cost) {
            Some(FactValue::Cost(v)) => Some(*v),
            _ => None,
        }
    }

    pub fn time(&self) -> Option<i64> {
        match self.values.get(&SummaryField::Timestamp) {
            Some(FactValue::Time(v)) => Some(*v),
            _ => None,
        }
    }
}

/// Merge the disclosures of one fact. The result does not depend on their
/// order.
pub fn merge<'a>(disclosures: impl IntoIterator<Item = &'a [(SummaryField, FactValue)]>) -> Merged {
    let mut seen: BTreeMap<SummaryField, Vec<FactValue>> = BTreeMap::new();
    for disclosure in disclosures {
        for &(field, value) in disclosure {
            seen.entry(field).or_default().push(value);
        }
    }
    let mut out = Merged::default();
    for (field, values) in seen {
        if values.iter().all(|v| v.agrees(values[0])) {
            out.values.insert(field, values[0]);
        } else {
            out.conflicts.push(field);
        }
    }
    out
}

/// Whether two costs in USD are equal up to rounding: upstream reports
/// costs as binary floating-point sums of per-model estimates, so they
/// agree within one millionth of a dollar, or one billionth of the amount
/// when that is larger.
pub fn costs_agree(a: f64, b: f64) -> bool {
    (a - b).abs() <= f64::max(1e-6, 1e-9 * a.abs().max(b.abs()))
}
