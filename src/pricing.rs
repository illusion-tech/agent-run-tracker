//! Read-only public reference pricelist computation built on `usage::Bounds`
//! and `agent_run_registry::pricelist()`.

use std::collections::BTreeMap;

use agent_run_registry::{PriceEntry, PricelistRegistry};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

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
    Unknown,
}

impl CostBasisKey {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SdkEstimated => "sdk_estimated",
            Self::PricelistRecomputed => "pricelist_recomputed",
            Self::BilledActual => "billed_actual",
            Self::Unknown => "unknown",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sdk_estimated" => Some(Self::SdkEstimated),
            "pricelist_recomputed" => Some(Self::PricelistRecomputed),
            "billed_actual" => Some(Self::BilledActual),
            "unknown" => Some(Self::Unknown),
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
    Unknown,
    Mixed,
}

impl ReportedCostBasis {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SdkEstimated => "sdk_estimated",
            Self::PricelistRecomputed => "pricelist_recomputed",
            Self::BilledActual => "billed_actual",
            Self::Unknown => "unknown",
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
            CostBasisKey::Unknown => Self::Unknown,
        }
    }
}

/// Per-basis USD breakdown entry emitted when an aggregate mixes multiple bases.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct BasisCost {
    pub estimated_cost_usd: Option<f64>,
    pub observed_estimated_cost_usd: Option<f64>,
}

/// Token rate category whose unit price may be `null` in a pricelist entry.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PriceCategory {
    Input,
    CacheRead,
    CacheWrite,
    Output,
}

impl PriceCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::CacheRead => "cache_read",
            Self::CacheWrite => "cache_write",
            Self::Output => "output",
        }
    }
}

/// Pricelist category whose `null` unit price left an observed/possible usage
/// category without a complete exact cost.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MissingRateGap {
    pub canonical_model: String,
    pub effective_date: String,
    pub category: PriceCategory,
}

/// Provenance metadata for one model/date price entry referenced by a report.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PricelistModelRef {
    pub canonical_model: String,
    pub effective_date: String,
    pub checked_at: String,
    pub tier: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Pricelist metadata exposed in JSON and human reports when `pricelist_recomputed` is used.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PricelistInfo {
    pub registry_version: String,
    pub version: String,
    pub currency: String,
    pub unit: String,
    pub note: String,
    pub models: Vec<PricelistModelRef>,
}

/// Standardized cost provenance payload shared across Task, Run, Breakdown, and Compare reports.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct CostEvidence {
    #[serde(default)]
    pub estimated_cost_usd: Option<f64>,
    #[serde(default)]
    pub observed_estimated_cost_usd: Option<f64>,
    #[serde(default)]
    pub cost_basis: Option<ReportedCostBasis>,
    #[serde(default)]
    pub cost_by_basis: BTreeMap<CostBasisKey, BasisCost>,
    #[serde(default)]
    pub pricelist_versions: Vec<String>,
    #[serde(default)]
    pub pricelist: Option<PricelistInfo>,
    #[serde(default)]
    pub pricing_gaps: Vec<String>,
}

impl CostEvidence {
    pub(crate) fn withhold_exact(&mut self) {
        self.estimated_cost_usd = None;
        for cost in self.cost_by_basis.values_mut() {
            cost.estimated_cost_usd = None;
        }
    }

    pub fn has_amounts(&self) -> bool {
        self.estimated_cost_usd.is_some()
            || self.observed_estimated_cost_usd.is_some()
            || self.cost_basis.is_some()
            || !self.cost_by_basis.is_empty()
    }

    pub fn is_empty(&self) -> bool {
        !self.has_amounts()
            && self.pricelist_versions.is_empty()
            && self.pricelist.is_none()
            && self.pricing_gaps.is_empty()
    }
}

impl Serialize for CostEvidence {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.is_empty() {
            return serializer.serialize_map(Some(0))?.end();
        }
        let mut map = serializer.serialize_map(None)?;
        // Whenever cost amounts/basis exist (including `mixed` or partial lower bounds),
        // keep both top-level amount keys explicitly present so consumers distinguish
        // unknown/mixed (`null`) from absent cost structure. Unpriced gaps-only slices
        // omit amount keys.
        if self.has_amounts() {
            map.serialize_entry("estimated_cost_usd", &self.estimated_cost_usd)?;
            map.serialize_entry(
                "observed_estimated_cost_usd",
                &self.observed_estimated_cost_usd,
            )?;
        }
        if let Some(basis) = &self.cost_basis {
            map.serialize_entry("cost_basis", basis)?;
        }
        if !self.cost_by_basis.is_empty() {
            map.serialize_entry("cost_by_basis", &self.cost_by_basis)?;
        }
        if !self.pricelist_versions.is_empty() {
            map.serialize_entry("pricelist_versions", &self.pricelist_versions)?;
        }
        if let Some(pricelist) = &self.pricelist {
            map.serialize_entry("pricelist", pricelist)?;
        }
        if !self.pricing_gaps.is_empty() {
            map.serialize_entry("pricing_gaps", &self.pricing_gaps)?;
        }
        map.end()
    }
}

/// Specific reason why exact (or any) pricelist cost could not be determined for a request.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PricingGap {
    MissingProviderModel,
    ConflictingProviderModels,
    UnregisteredOrUnknownModel,
    ModelNotInPricelist(String),
    MissingTimestamp,
    BeforeEarliestEffectiveDate,
    MissingRate(MissingRateGap),
    IncompleteUsage,
    HistoricalPricelistVersionUnknown,
}

impl PricingGap {
    pub fn code(&self) -> String {
        match self {
            Self::UnregisteredOrUnknownModel => "unregistered_or_unknown_model".to_owned(),
            Self::MissingProviderModel => "missing_provider_model".to_owned(),
            Self::ConflictingProviderModels => "conflicting_provider_models".to_owned(),
            Self::ModelNotInPricelist(model) => format!("model_not_in_pricelist:{model}"),
            Self::MissingTimestamp => "missing_timestamp".to_owned(),
            Self::BeforeEarliestEffectiveDate => "before_pricelist_effective_date".to_owned(),
            Self::MissingRate(gap) => format!(
                "missing_rate:{}@{}:{}",
                gap.canonical_model,
                gap.effective_date,
                gap.category.as_str()
            ),
            Self::IncompleteUsage => "incomplete_usage".to_owned(),
            Self::HistoricalPricelistVersionUnknown => {
                "historical_pricelist_version_unknown".to_owned()
            }
        }
    }
}

/// Detailed result of applying a single `PriceEntry` to closed `Bounds`.
#[derive(Clone, Debug, PartialEq)]
pub struct BoundsPricing {
    pub cost: Option<ScalarCost>,
    pub missing_rate_categories: Vec<PriceCategory>,
    pub incomplete_usage: bool,
}

/// Cost outcome and diagnostic gaps for one projected record.
#[derive(Clone, Debug, PartialEq)]
pub struct RecordPricing {
    pub outcome: RecordCostOutcome,
    pub gaps: Vec<PricingGap>,
}

/// Cost portion of `RecordPricing` (preserved native cost, pricelist recomputation, or unpriced).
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
    Unpriced,
}

/// Chooses the request event timestamp used for pricelist effective-date matching:
/// `started_at_ms` -> `ended_at_ms` -> `recorded_at_ms`.
pub fn request_event_ms(
    started_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
    recorded_at_ms: Option<i64>,
) -> Option<i64> {
    started_at_ms.or(ended_at_ms).or(recorded_at_ms)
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

/// Computes `(exact, lo)` USD cost plus missing-rate/incomplete-usage diagnostics
/// from closed `Bounds` under source `Semantics` and a `PriceEntry`.
pub fn price_bounds(bounds: &Bounds, semantics: Semantics, entry: &PriceEntry) -> BoundsPricing {
    let out_exact = mul_term(bounds.exact[OUTPUT], entry.output);
    let out_lo = mul_term(bounds.lower[OUTPUT], entry.output).unwrap_or(0.0);

    let unc_exact = mul_term(bounds.exact[UNCACHED], entry.input);
    let cr_exact = mul_term(bounds.exact[CACHE_READ], entry.cache_read);
    let cw_exact = mul_term(bounds.exact[CACHE_WRITE], entry.cache_write);

    let equal_input_rates = match (entry.input, entry.cache_read, entry.cache_write) {
        (Some(r_in), Some(r_cr), Some(r_cw)) => {
            (r_in - r_cr).abs() <= f64::EPSILON && (r_in - r_cw).abs() <= f64::EPSILON
        }
        _ => false,
    };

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
            } else if let (Some(inp), Some(o), Some(r_in)) =
                (bounds.exact[INPUT], out_exact, entry.input)
                && equal_input_rates
            {
                Some(mul_tokens(inp, r_in) + o)
            } else {
                None
            }
        }
    };

    let mut missing_rate_categories = Vec::new();
    let mut incomplete_usage = false;
    if exact.is_none() {
        match semantics.input {
            Input::Partition => {
                for (idx, category, rate) in [
                    (UNCACHED, PriceCategory::Input, entry.input),
                    (CACHE_READ, PriceCategory::CacheRead, entry.cache_read),
                    (CACHE_WRITE, PriceCategory::CacheWrite, entry.cache_write),
                    (OUTPUT, PriceCategory::Output, entry.output),
                ] {
                    if bounds.exact[idx] == Some(0) || rate == Some(0.0) {
                        continue;
                    }
                    if rate.is_none() {
                        missing_rate_categories.push(category);
                    } else if bounds.exact[idx].is_none() {
                        incomplete_usage = true;
                    }
                }
            }
            Input::Subsets => {
                if bounds.exact[INPUT] != Some(0) {
                    if equal_input_rates {
                        if bounds.exact[INPUT].is_none() && entry.input != Some(0.0) {
                            incomplete_usage = true;
                        }
                    } else {
                        for (idx, category, rate) in [
                            (UNCACHED, PriceCategory::Input, entry.input),
                            (CACHE_READ, PriceCategory::CacheRead, entry.cache_read),
                            (CACHE_WRITE, PriceCategory::CacheWrite, entry.cache_write),
                        ] {
                            if bounds.exact[idx] == Some(0) || rate == Some(0.0) {
                                continue;
                            }
                            if rate.is_none() {
                                missing_rate_categories.push(category);
                            } else if bounds.exact[idx].is_none() {
                                incomplete_usage = true;
                            }
                        }
                    }
                }
                if bounds.exact[OUTPUT] != Some(0) && entry.output != Some(0.0) {
                    if entry.output.is_none() {
                        missing_rate_categories.push(PriceCategory::Output);
                    } else if bounds.exact[OUTPUT].is_none() {
                        incomplete_usage = true;
                    }
                }
            }
        }
    }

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
    // Only three valid cost states exist: exact (including exact $0.0), positive
    // proven lower bound (`lo > 0.0`), or unpriced (`cost: None`).
    let cost = if exact.is_some() || lo > 0.0 {
        let lo = exact.map_or(lo, |e| lo.min(e));
        Some(ScalarCost { exact, lo })
    } else {
        None
    };

    BoundsPricing {
        cost,
        missing_rate_categories,
        incomplete_usage,
    }
}

/// Resolves a record's cost: preserves native cost if present, otherwise recomputes
/// read-only for `RecordKind::Request` when timestamp and pricelist match.
#[allow(clippy::too_many_arguments)]
pub fn price_record(
    kind: RecordKind,
    source: &str,
    model: Option<&ModelId>,
    bounds: &Bounds,
    started_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
    recorded_at_ms: Option<i64>,
    native_cost_usd: Option<f64>,
    native_lo_cost_usd: Option<f64>,
    native_cost_basis: Option<&str>,
    pricelist: Option<&PricelistRegistry>,
) -> RecordPricing {
    if native_cost_usd.is_some() || native_lo_cost_usd.is_some() {
        let parsed_basis = native_cost_basis.and_then(CostBasisKey::parse);
        let (basis, gaps) = match parsed_basis {
            Some(CostBasisKey::PricelistRecomputed) => (
                CostBasisKey::Unknown,
                vec![PricingGap::HistoricalPricelistVersionUnknown],
            ),
            Some(other) => (other, Vec::new()),
            None => (CostBasisKey::Unknown, Vec::new()),
        };
        let lo = native_lo_cost_usd.or(native_cost_usd).unwrap_or(0.0);
        return RecordPricing {
            outcome: RecordCostOutcome::Native {
                basis,
                scalar: ScalarCost {
                    lo,
                    exact: native_cost_usd,
                },
            },
            gaps,
        };
    }

    if kind != RecordKind::Request {
        return RecordPricing {
            outcome: RecordCostOutcome::Unpriced,
            gaps: Vec::new(),
        };
    }

    let Some(pricelist) = pricelist else {
        let gap = model
            .filter(|m| m.registered && m.id != crate::model::UNKNOWN)
            .map(|m| PricingGap::ModelNotInPricelist(m.id.clone()))
            .unwrap_or(PricingGap::UnregisteredOrUnknownModel);
        return RecordPricing {
            outcome: RecordCostOutcome::Unpriced,
            gaps: vec![gap],
        };
    };

    let Some(model) = model.filter(|m| m.registered && m.id != crate::model::UNKNOWN) else {
        return RecordPricing {
            outcome: RecordCostOutcome::Unpriced,
            gaps: vec![PricingGap::UnregisteredOrUnknownModel],
        };
    };

    if pricelist.timeline(&model.id).is_none() {
        return RecordPricing {
            outcome: RecordCostOutcome::Unpriced,
            gaps: vec![PricingGap::ModelNotInPricelist(model.id.clone())],
        };
    }

    let Some(ts_ms) = request_event_ms(started_at_ms, ended_at_ms, recorded_at_ms) else {
        return RecordPricing {
            outcome: RecordCostOutcome::Unpriced,
            gaps: vec![PricingGap::MissingTimestamp],
        };
    };
    let Some(date) = utc_date_from_epoch_ms(ts_ms) else {
        return RecordPricing {
            outcome: RecordCostOutcome::Unpriced,
            gaps: vec![PricingGap::MissingTimestamp],
        };
    };

    let Some(lookup) = pricelist.lookup(&model.id, &date) else {
        return RecordPricing {
            outcome: RecordCostOutcome::Unpriced,
            gaps: vec![PricingGap::BeforeEarliestEffectiveDate],
        };
    };

    let priced = price_bounds(bounds, Semantics::of(source), lookup.entry);
    let mut gaps = Vec::with_capacity(priced.missing_rate_categories.len() + 1);
    for category in priced.missing_rate_categories {
        gaps.push(PricingGap::MissingRate(MissingRateGap {
            canonical_model: lookup.canonical_model.to_owned(),
            effective_date: lookup.entry.effective_date.clone(),
            category,
        }));
    }
    if priced.incomplete_usage {
        gaps.push(PricingGap::IncompleteUsage);
    }

    let outcome = match priced.cost {
        Some(scalar) => RecordCostOutcome::Recomputed {
            pricelist_version: lookup.pricelist_version.to_owned(),
            model_ref: PricelistModelRef {
                canonical_model: lookup.canonical_model.to_owned(),
                effective_date: lookup.entry.effective_date.clone(),
                checked_at: lookup.entry.checked_at.clone(),
                tier: lookup.entry.tier.clone(),
                source: lookup.entry.source.clone(),
                notes: lookup.entry.notes.clone(),
            },
            scalar,
        },
        None => RecordCostOutcome::Unpriced,
    };

    RecordPricing { outcome, gaps }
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
    fn utc_date_and_timestamp_priority_follow_started_ended_recorded() {
        let dec_02_end = 1_796_255_999_000_i64; // 2026-12-02T23:59:59Z
        let dec_03_start = 1_796_256_000_000_i64; // 2026-12-03T00:00:00Z
        let jan_12_2027 = 1_799_712_000_000_i64; // 2027-01-12T00:00:00Z
        assert_eq!(
            utc_date_from_epoch_ms(dec_02_end).as_deref(),
            Some("2026-12-02")
        );
        assert_eq!(
            utc_date_from_epoch_ms(dec_03_start).as_deref(),
            Some("2026-12-03")
        );
        assert_eq!(
            utc_date_from_epoch_ms(jan_12_2027).as_deref(),
            Some("2027-01-12")
        );
        assert_eq!(
            utc_date_from_epoch_ms(jan_12_2027 - 1).as_deref(),
            Some("2027-01-11")
        );
        assert_eq!(
            request_event_ms(Some(dec_02_end), Some(dec_03_start), Some(jan_12_2027)),
            Some(dec_02_end)
        );
        assert_eq!(
            request_event_ms(None, Some(dec_03_start), Some(jan_12_2027)),
            Some(dec_03_start)
        );
        assert_eq!(
            request_event_ms(None, None, Some(jan_12_2027)),
            Some(jan_12_2027)
        );
        assert_eq!(request_event_ms(None, None, None), None);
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
        let priced = price_bounds(&bounds, Semantics::of(CLAUDE_TRANSCRIPT), entry);
        let cost = priced.cost.unwrap();
        let expected = (1_000.0 * 4.0 + 10_000.0 * 0.2 + 2_000.0 * 5.0 + 500.0 * 20.0) / 1e6;
        assert!((cost.exact.unwrap() - expected).abs() < 1e-12);
        assert!((cost.lo - expected).abs() < 1e-12);
        assert!(priced.missing_rate_categories.is_empty());
        assert!(!priced.incomplete_usage);
    }

    #[test]
    fn partition_minimax_unknown_cache_write_does_not_fabricate_zero_cost() {
        let pl = agent_run_registry::pricelist().unwrap();
        let entry = pl.lookup("minimax/MiniMax-M4", "2026-12-18").unwrap().entry;
        // Only cache_write disclosed (`cache_write = null`) -> unpriced, not $0.0!
        let cw_only = close(
            MCODE_SESSION,
            NormalizedUsage {
                cache_write_input_tokens: Some(80),
                ..NormalizedUsage::default()
            },
        );
        let cw_only_priced = price_bounds(&cw_only, Semantics::of(MCODE_SESSION), entry);
        assert_eq!(cw_only_priced.cost, None);
        assert_eq!(
            cw_only_priced.missing_rate_categories,
            vec![PriceCategory::CacheWrite]
        );
        assert!(cw_only_priced.incomplete_usage);

        // Positive other fields + null cache_write -> partial lower bound AND missing-rate gap.
        let bounds = close(
            MCODE_SESSION,
            NormalizedUsage {
                input_tokens: None,
                uncached_input_tokens: Some(1_000),
                cache_read_input_tokens: Some(4_000),
                cache_write_input_tokens: Some(80),
                output_tokens: Some(500),
                reasoning_output_tokens: None,
            },
        );
        let partial = price_bounds(&bounds, Semantics::of(MCODE_SESSION), entry);
        let cost = partial.cost.unwrap();
        assert_eq!(cost.exact, None);
        let expected_lo = (1_000.0 * 0.8 + 4_000.0 * 0.05 + 500.0 * 3.1) / 1e6;
        assert!((cost.lo - expected_lo).abs() < 1e-12);
        assert_eq!(
            partial.missing_rate_categories,
            vec![PriceCategory::CacheWrite]
        );
    }

    #[test]
    fn zero_times_null_and_free_rates_preserve_exact_zero_without_gap() {
        let entry = PriceEntry {
            effective_date: "2026-12-03".to_owned(),
            checked_at: "2026-12-18".to_owned(),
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
                uncached_input_tokens: Some(0),
                cache_read_input_tokens: None,
                cache_write_input_tokens: Some(0),
                output_tokens: Some(0),
                reasoning_output_tokens: None,
            },
        );
        let priced = price_bounds(&bounds, Semantics::of(MCODE_SESSION), &entry);
        assert_eq!(
            priced.cost,
            Some(ScalarCost {
                exact: Some(0.0),
                lo: 0.0
            })
        );
        assert!(priced.missing_rate_categories.is_empty());
        assert!(!priced.incomplete_usage);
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
        let cost_before = price_bounds(&bounds, Semantics::of(ANTIGRAVITY_TRANSCRIPT), before)
            .cost
            .unwrap();
        let cost_on = price_bounds(&bounds, Semantics::of(ANTIGRAVITY_TRANSCRIPT), on_date)
            .cost
            .unwrap();
        assert_eq!(cost_before.exact, None);
        assert_eq!(cost_on.exact, None);
        let expected = (200.0 * 0.15 + 800.0 * 3.0 + 50.0 * 15.0) / 1e6;
        assert!((cost_before.lo - expected).abs() < 1e-12);
        assert!((cost_on.lo - expected).abs() < 1e-12);
    }

    #[test]
    fn native_without_basis_keeps_unknown_and_missing_ts_unpriced() {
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
        let native_unknown = price_record(
            RecordKind::Request,
            ANTIGRAVITY_TRANSCRIPT,
            Some(&model),
            &bounds,
            None,
            None,
            None,
            Some(0.25),
            Some(0.25),
            None,
            Some(pl),
        );
        assert_eq!(
            native_unknown.outcome,
            RecordCostOutcome::Native {
                basis: CostBasisKey::Unknown,
                scalar: ScalarCost {
                    lo: 0.25,
                    exact: Some(0.25),
                },
            }
        );

        let missing_ts = price_record(
            RecordKind::Request,
            ANTIGRAVITY_TRANSCRIPT,
            Some(&model),
            &bounds,
            None,
            None,
            None,
            None,
            None,
            None,
            Some(pl),
        );
        assert_eq!(missing_ts.outcome, RecordCostOutcome::Unpriced);
        assert_eq!(missing_ts.gaps, vec![PricingGap::MissingTimestamp]);
    }
}
