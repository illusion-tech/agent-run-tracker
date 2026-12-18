//! Read-only public reference pricelist computation built on `usage::Bounds`
//! and `agent_run_registry::pricelist()`.

use std::collections::BTreeMap;

use agent_run_registry::{PriceEntry, PricelistRegistry};
use serde::{Deserialize, Serialize};

use crate::model::ModelId;
use crate::schema::CostBasis;
use crate::store::RecordKind;
use crate::usage::{Bounds, CACHE_READ, CACHE_WRITE, INPUT, Input, OUTPUT, Semantics, UNCACHED};

const MILLIS_PER_DAY: i64 = 86_400_000;
const TOKENS_PER_UNIT: f64 = 1_000_000.0;

/// Exact and lower-bound USD cost for one scalar cost bucket.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScalarCost {
    pub lo: f64,
    pub exact: Option<f64>,
}

/// Canonical single cost-basis identifier used for basis isolation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostBasisKey {
    SdkEstimated,
    PricelistRecomputed,
    BilledActual,
}

impl CostBasisKey {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SdkEstimated => "sdk_estimated",
            Self::PricelistRecomputed => "pricelist_recomputed",
            Self::BilledActual => "billed_actual",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sdk_estimated" => Some(Self::SdkEstimated),
            "pricelist_recomputed" => Some(Self::PricelistRecomputed),
            "billed_actual" => Some(Self::BilledActual),
            _ => None,
        }
    }
}

impl From<CostBasis> for CostBasisKey {
    fn from(value: CostBasis) -> Self {
        match value {
            CostBasis::SdkEstimated => Self::SdkEstimated,
            CostBasis::PricelistRecomputed => Self::PricelistRecomputed,
            CostBasis::BilledActual => Self::BilledActual,
        }
    }
}

/// Basis label reported in aggregate outputs (`mixed` when multiple bases exist).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportedCostBasis {
    SdkEstimated,
    PricelistRecomputed,
    BilledActual,
    Mixed,
}

impl ReportedCostBasis {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SdkEstimated => "sdk_estimated",
            Self::PricelistRecomputed => "pricelist_recomputed",
            Self::BilledActual => "billed_actual",
            Self::Mixed => "mixed",
        }
    }
}

impl From<CostBasisKey> for ReportedCostBasis {
    fn from(value: CostBasisKey) -> Self {
        match value {
            CostBasisKey::SdkEstimated => Self::SdkEstimated,
            CostBasisKey::PricelistRecomputed => Self::PricelistRecomputed,
            CostBasisKey::BilledActual => Self::BilledActual,
        }
    }
}

/// Per-basis USD breakdown entry emitted when an aggregate mixes multiple bases.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BasisCost {
    pub estimated_cost_usd: Option<f64>,
    pub observed_estimated_cost_usd: Option<f64>,
}

/// Provenance metadata for one model/date price entry referenced by a report.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PricelistModelRef {
    pub canonical_model: String,
    pub effective_date: String,
    pub tier: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Pricelist metadata exposed in JSON and human reports when `pricelist_recomputed` is used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricelistInfo {
    pub version: String,
    pub currency: String,
    pub unit: String,
    pub note: String,
    pub models: Vec<PricelistModelRef>,
}

/// Standardized cost provenance payload shared across Task, Run, Breakdown, and Compare reports.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CostEvidence {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_estimated_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_basis: Option<ReportedCostBasis>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cost_by_basis: BTreeMap<CostBasisKey, BasisCost>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pricelist_versions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricelist: Option<PricelistInfo>,
}

/// Why a `Request` without native cost was not priced by the bundled pricelist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnpricedReason {
    UnregisteredOrUnknownModel,
    ModelNotInPricelist,
    MissingTimestamp,
    BeforeEarliestEffectiveDate,
    IncompleteUsageOrRate,
}

/// Result of attempting to price one projected record.
#[derive(Clone, Debug, PartialEq)]
pub enum RecordCostOutcome {
    Native {
        basis: CostBasisKey,
        scalar: ScalarCost,
    },
    Recomputed {
        pricelist_version: String,
        model_ref: PricelistModelRef,
        scalar: ScalarCost,
    },
    Unpriced {
        reason: Option<UnpricedReason>,
    },
}

/// Chooses the request event timestamp used for pricelist effective-date matching.
pub fn request_event_ms(recorded_at_ms: Option<i64>, started_at_ms: Option<i64>) -> Option<i64> {
    recorded_at_ms.or(started_at_ms)
}

/// Converts UTC Unix epoch milliseconds to `"YYYY-MM-DD"`.
pub fn utc_date_from_epoch_ms(ms: i64) -> Option<String> {
    let days = ms.div_euclid(MILLIS_PER_DAY);
    let z = days.checked_add(719_468)?;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    if !(1..=9999).contains(&year) {
        return None;
    }
    Some(format!("{year:04}-{m:02}-{d:02}"))
}

fn mul_tokens(tokens: u64, rate_per_1m: f64) -> f64 {
    (tokens as f64 * rate_per_1m) / TOKENS_PER_UNIT
}

fn mul_term(tokens: Option<u64>, rate: Option<f64>) -> Option<f64> {
    match (tokens, rate) {
        (Some(0), _) | (_, Some(0.0)) => Some(0.0),
        (Some(t), Some(r)) => Some(mul_tokens(t, r)),
        _ => None,
    }
}

fn observed_non_null_category(bounds: &Bounds, entry: &PriceEntry) -> bool {
    [
        (UNCACHED, entry.input),
        (CACHE_READ, entry.cache_read),
        (CACHE_WRITE, entry.cache_write),
        (OUTPUT, entry.output),
        (INPUT, entry.input),
    ]
    .into_iter()
    .any(|(idx, rate)| rate.is_some() && bounds.lower[idx].is_some())
}

/// Computes `(exact, lo)` USD cost from closed `Bounds` under source `Semantics` and `PriceEntry`.
pub fn price_bounds(
    bounds: &Bounds,
    semantics: Semantics,
    entry: &PriceEntry,
) -> Option<ScalarCost> {
    let out_exact = mul_term(bounds.exact[OUTPUT], entry.output);
    let out_lo = mul_term(bounds.lower[OUTPUT], entry.output).unwrap_or(0.0);

    let unc_exact = mul_term(bounds.exact[UNCACHED], entry.input);
    let cr_exact = mul_term(bounds.exact[CACHE_READ], entry.cache_read);
    let cw_exact = mul_term(bounds.exact[CACHE_WRITE], entry.cache_write);

    let exact = match semantics.input {
        Input::Partition => unc_exact
            .zip(cr_exact)
            .zip(cw_exact)
            .zip(out_exact)
            .map(|(((u, r), w), o)| u + r + w + o),
        Input::Subsets => {
            if let (Some(u), Some(r), Some(w), Some(o)) = (unc_exact, cr_exact, cw_exact, out_exact)
            {
                Some(u + r + w + o)
            } else if bounds.exact[INPUT] == Some(0) {
                out_exact
            } else if let (Some(inp), Some(o), Some(r_in), Some(r_cr), Some(r_cw)) = (
                bounds.exact[INPUT],
                out_exact,
                entry.input,
                entry.cache_read,
                entry.cache_write,
            ) && (r_in - r_cr).abs() <= f64::EPSILON
                && (r_in - r_cw).abs() <= f64::EPSILON
            {
                Some(mul_tokens(inp, r_in) + o)
            } else {
                None
            }
        }
    };

    let lo_input = match semantics.input {
        Input::Partition => {
            let u_lo = mul_term(bounds.lower[UNCACHED], entry.input).unwrap_or(0.0);
            let r_lo = mul_term(bounds.lower[CACHE_READ], entry.cache_read).unwrap_or(0.0);
            let w_lo = mul_term(bounds.lower[CACHE_WRITE], entry.cache_write).unwrap_or(0.0);
            let known_parts = bounds.lower[UNCACHED].unwrap_or(0)
                + bounds.lower[CACHE_READ].unwrap_or(0)
                + bounds.lower[CACHE_WRITE].unwrap_or(0);
            let residual_lo = match (
                bounds.lower[INPUT].map(|tot| tot.saturating_sub(known_parts)),
                entry.input,
                entry.cache_read,
                entry.cache_write,
            ) {
                (Some(rem), Some(r_in), Some(r_cr), Some(r_cw)) if rem > 0 => {
                    mul_tokens(rem, r_in.min(r_cr).min(r_cw))
                }
                _ => 0.0,
            };
            u_lo + r_lo + w_lo + residual_lo
        }
        Input::Subsets => {
            let single_bucket_max = [
                mul_term(bounds.lower[UNCACHED], entry.input),
                mul_term(bounds.lower[CACHE_READ], entry.cache_read),
                mul_term(bounds.lower[CACHE_WRITE], entry.cache_write),
            ]
            .into_iter()
            .flatten()
            .fold(0.0_f64, f64::max);

            let input_lo = bounds.lower[INPUT].unwrap_or(0);
            let non_cr_min_rate = match (entry.input, entry.cache_write, bounds.exact[CACHE_WRITE])
            {
                (Some(r_in), Some(r_cw), _) => Some(r_in.min(r_cw)),
                (Some(r_in), None, Some(0)) => Some(r_in),
                _ => None,
            };

            let all_input_bound =
                match (non_cr_min_rate, entry.cache_read, bounds.exact[CACHE_READ]) {
                    (Some(r_other), Some(r_cr), Some(cr_exact_val)) if r_cr <= r_other => {
                        let cr_portion = cr_exact_val.min(input_lo);
                        let rest = input_lo.saturating_sub(cr_portion);
                        mul_tokens(cr_portion, r_cr) + mul_tokens(rest, r_other)
                    }
                    (Some(r_other), Some(r_cr), _) => mul_tokens(input_lo, r_other.min(r_cr)),
                    (Some(r_other), None, Some(0)) => mul_tokens(input_lo, r_other),
                    _ => 0.0,
                };

            single_bucket_max.max(all_input_bound)
        }
    };

    let lo = lo_input + out_lo;
    if exact.is_none() && lo == 0.0 && !observed_non_null_category(bounds, entry) {
        return None;
    }

    let lo = exact.map_or(lo, |e| lo.min(e));
    Some(ScalarCost { exact, lo })
}

/// Resolves a record's cost: preserves native cost if present, otherwise recomputes
/// read-only for `RecordKind::Request` when timestamp and pricelist match.
#[allow(clippy::too_many_arguments)]
pub fn price_record(
    kind: RecordKind,
    source: &str,
    model: Option<&ModelId>,
    bounds: &Bounds,
    recorded_at_ms: Option<i64>,
    started_at_ms: Option<i64>,
    native_cost_usd: Option<f64>,
    native_lo_cost_usd: Option<f64>,
    native_cost_basis: Option<&str>,
    pricelist: Option<&PricelistRegistry>,
) -> RecordCostOutcome {
    if native_cost_usd.is_some() || native_lo_cost_usd.is_some() {
        let basis = native_cost_basis
            .and_then(CostBasisKey::parse)
            .unwrap_or(CostBasisKey::SdkEstimated);
        let lo = native_lo_cost_usd.or(native_cost_usd).unwrap_or(0.0);
        return RecordCostOutcome::Native {
            basis,
            scalar: ScalarCost {
                lo,
                exact: native_cost_usd,
            },
        };
    }

    if kind != RecordKind::Request {
        return RecordCostOutcome::Unpriced { reason: None };
    }

    let Some(pricelist) = pricelist else {
        return RecordCostOutcome::Unpriced {
            reason: Some(UnpricedReason::ModelNotInPricelist),
        };
    };

    let Some(model) = model.filter(|m| m.registered && m.id != crate::model::UNKNOWN) else {
        return RecordCostOutcome::Unpriced {
            reason: Some(UnpricedReason::UnregisteredOrUnknownModel),
        };
    };

    if pricelist.timeline(&model.id).is_none() {
        return RecordCostOutcome::Unpriced {
            reason: Some(UnpricedReason::ModelNotInPricelist),
        };
    }

    let Some(ts_ms) = request_event_ms(recorded_at_ms, started_at_ms) else {
        return RecordCostOutcome::Unpriced {
            reason: Some(UnpricedReason::MissingTimestamp),
        };
    };
    let Some(date) = utc_date_from_epoch_ms(ts_ms) else {
        return RecordCostOutcome::Unpriced {
            reason: Some(UnpricedReason::MissingTimestamp),
        };
    };

    let Some(lookup) = pricelist.lookup(&model.id, &date) else {
        return RecordCostOutcome::Unpriced {
            reason: Some(UnpricedReason::BeforeEarliestEffectiveDate),
        };
    };

    let Some(scalar) = price_bounds(bounds, Semantics::of(source), lookup.entry) else {
        return RecordCostOutcome::Unpriced {
            reason: Some(UnpricedReason::IncompleteUsageOrRate),
        };
    };

    RecordCostOutcome::Recomputed {
        pricelist_version: lookup.pricelist_version.to_owned(),
        model_ref: PricelistModelRef {
            canonical_model: lookup.canonical_model.to_owned(),
            effective_date: lookup.entry.effective_date.clone(),
            tier: lookup.entry.tier.clone(),
            source: lookup.entry.source.clone(),
            notes: lookup.entry.notes.clone(),
        },
        scalar,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::{CLAUDE_TRANSCRIPT, MCODE_SESSION};
    use crate::schema::NormalizedUsage;
    const ANTIGRAVITY_TRANSCRIPT: &str = "antigravity_transcript";

    fn close(source: &str, usage: NormalizedUsage) -> Bounds {
        let (closed, _) = Bounds::disclosed(&usage).project(Semantics::of(source));
        closed.for_report(None)
    }

    #[test]
    fn utc_date_conversion_matches_calendar_boundaries() {
        // 2026-12-03T00:00:00Z = 1796169600000? Wait, verify known timestamp:
        // 2027-01-12T00:00:00Z minus 1ms -> 2027-01-11
        let jan_12_2027 = 1_799_712_000_000_i64;
        assert_eq!(
            utc_date_from_epoch_ms(jan_12_2027).as_deref(),
            Some("2027-01-12")
        );
        assert_eq!(
            utc_date_from_epoch_ms(jan_12_2027 - 1).as_deref(),
            Some("2027-01-11")
        );
    }

    #[test]
    fn partition_claude_prices_exact_without_disclosed_input_total() {
        let pl = agent_run_registry::pricelist().unwrap();
        let entry = pl
            .lookup("anthropic/claude-opus-5-5", "2026-12-18")
            .unwrap()
            .entry;
        let bounds = close(
            CLAUDE_TRANSCRIPT,
            NormalizedUsage {
                input_tokens: None,
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(10_000),
                cache_write_input_tokens: Some(2_000),
                output_tokens: Some(500),
                reasoning_output_tokens: Some(100),
            },
        );
        let cost = price_bounds(&bounds, Semantics::of(CLAUDE_TRANSCRIPT), entry).unwrap();
        let expected = (1_000.0 * 4.0 + 10_000.0 * 0.2 + 2_000.0 * 5.0 + 500.0 * 20.0) / 1e6;
        assert!((cost.exact.unwrap() - expected).abs() < 1e-12);
        assert!((cost.lo - expected).abs() < 1e-12);
    }

    #[test]
    fn partition_minimax_keeps_exact_unknown_and_computes_lower_bound() {
        let pl = agent_run_registry::pricelist().unwrap();
        let entry = pl.lookup("minimax/MiniMax-M4", "2026-12-18").unwrap().entry;
        let bounds = close(
            MCODE_SESSION,
            NormalizedUsage {
                input_tokens: None,
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(4_000),
                cache_write_input_tokens: None,
                output_tokens: Some(500),
                reasoning_output_tokens: None,
            },
        );
        let cost = price_bounds(&bounds, Semantics::of(MCODE_SESSION), entry).unwrap();
        assert_eq!(cost.exact, None);
        let expected_lo = (1_000.0 * 0.8 + 4_000.0 * 0.05 + 500.0 * 3.1) / 1e6;
        assert!((cost.lo - expected_lo).abs() < 1e-12);
    }

    #[test]
    fn zero_times_null_and_null_times_zero_rules() {
        let entry = PriceEntry {
            effective_date: "2026-12-03".to_owned(),
            input: Some(2.0),
            cache_read: Some(0.0),
            cache_write: None,
            output: Some(8.0),
            tier: "test".to_owned(),
            source: "https://example.com/pricing".to_owned(),
            notes: None,
        };
        let bounds = close(
            MCODE_SESSION,
            NormalizedUsage {
                input_tokens: None,
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: None,
                cache_write_input_tokens: Some(0),
                output_tokens: Some(500),
                reasoning_output_tokens: None,
            },
        );
        let cost = price_bounds(&bounds, Semantics::of(MCODE_SESSION), &entry).unwrap();
        let expected = (1_000.0 * 2.0 + 500.0 * 8.0) / 1e6;
        assert!((cost.exact.unwrap() - expected).abs() < 1e-12);
        assert!((cost.lo - expected).abs() < 1e-12);
    }

    #[test]
    fn subsets_gemini_never_double_counts_or_treats_uncached_as_zero() {
        let pl = agent_run_registry::pricelist().unwrap();
        let before = pl
            .lookup("google/gemini-4-neon", "2027-01-11")
            .unwrap()
            .entry;
        let on_date = pl
            .lookup("google/gemini-4-neon", "2027-01-12")
            .unwrap()
            .entry;
        let bounds = close(
            ANTIGRAVITY_TRANSCRIPT,
            NormalizedUsage {
                input_tokens: Some(1_000),
                uncached_input_tokens: None,
                cache_read_input_tokens: Some(200),
                cache_write_input_tokens: None,
                output_tokens: Some(50),
                reasoning_output_tokens: Some(20),
            },
        );
        let cost_before =
            price_bounds(&bounds, Semantics::of(ANTIGRAVITY_TRANSCRIPT), before).unwrap();
        let cost_on =
            price_bounds(&bounds, Semantics::of(ANTIGRAVITY_TRANSCRIPT), on_date).unwrap();
        assert_eq!(cost_before.exact, None);
        assert_eq!(cost_on.exact, None);
        let expected = (200.0 * 0.15 + 800.0 * 3.0 + 50.0 * 15.0) / 1e6;
        assert!((cost_before.lo - expected).abs() < 1e-12);
        assert!((cost_on.lo - expected).abs() < 1e-12);
    }

    #[test]
    fn missing_timestamp_and_before_effective_date_remain_unpriced() {
        let pl = agent_run_registry::pricelist().unwrap();
        let model = ModelId {
            id: "google/gemini-4-neon".to_owned(),
            registered: true,
            effort: None,
        };
        let bounds = close(
            ANTIGRAVITY_TRANSCRIPT,
            NormalizedUsage {
                input_tokens: Some(100),
                output_tokens: Some(20),
                ..NormalizedUsage::default()
            },
        );
        assert_eq!(
            price_record(
                RecordKind::Request,
                ANTIGRAVITY_TRANSCRIPT,
                Some(&model),
                &bounds,
                None,
                None,
                None,
                None,
                None,
                Some(pl),
            ),
            RecordCostOutcome::Unpriced {
                reason: Some(UnpricedReason::MissingTimestamp)
            }
        );
        let before_ms = 1_796_256_000_000_i64; // 2026-12-02 or earlier
        assert_eq!(
            utc_date_from_epoch_ms(1_796_169_600_000).as_deref(),
            Some("2026-12-02")
        );
        assert_eq!(
            price_record(
                RecordKind::Request,
                ANTIGRAVITY_TRANSCRIPT,
                Some(&model),
                &bounds,
                Some(before_ms - 2_000_000_000),
                None,
                None,
                None,
                None,
                Some(pl),
            ),
            RecordCostOutcome::Unpriced {
                reason: Some(UnpricedReason::BeforeEarliestEffectiveDate)
            }
        );
    }
}
