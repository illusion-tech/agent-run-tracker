//! Match one request to one complete declared assignment. Independent
//! dimension counts cannot make a combination of two strategies match.
use super::{Assignment, ModelLayer, Plan};
use crate::store::{breakdown::Amount, measurements::Measurement, outcomes::Bucket};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Matches,
    Deviates,
    Unknown,
    Conflicting,
    Unspecified,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Dimension {
    pub requests: usize,
    pub known: usize,
    pub deviations: usize,
    pub conflicts: usize,
    pub coverage: Option<f64>,
    groups: BTreeMap<Decision, Bucket>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Assessment {
    pub dimensions: BTreeMap<&'static str, Dimension>,
}

use Decision::*;

fn compare(actual: Option<&str>, expected: Option<&str>) -> Decision {
    match (actual, expected) {
        (_, None) => Unspecified,
        (None | Some("unknown" | "unspecified" | ""), _) => Unknown,
        (Some("conflicting"), _) => Conflicting,
        (Some(a), Some(b)) if a == b => Matches,
        _ => Deviates,
    }
}

fn alternative(candidates: impl Iterator<Item = Decision>) -> Decision {
    let mut best = Deviates;
    for d in candidates {
        match d {
            Matches => return Matches,
            Unspecified => best = Unspecified,
            Conflicting if best != Unspecified => best = Conflicting,
            Unknown if best == Deviates => best = Unknown,
            _ => (),
        }
    }
    best
}

fn joint(parts: [Decision; 5]) -> Decision {
    for decision in [Conflicting, Deviates, Unknown] {
        if parts.contains(&decision) {
            return decision;
        }
    }
    Matches
}

impl Assessment {
    pub(in crate::store) fn observe(
        &mut self,
        plan: &Plan,
        m: &Measurement,
        harness: Option<&str>,
        stage: &str,
    ) {
        let used = Amount::from_bounds(m.row.usage.unwrap_or_default());
        let mut add = |name, decision| {
            if decision == Unspecified {
                return;
            }
            let d = self.dimensions.entry(name).or_default();
            d.requests += 1;
            d.deviations += usize::from(decision == Deviates);
            d.conflicts += usize::from(decision == Conflicting);
            d.known += usize::from(matches!(decision, Matches | Deviates));
            d.coverage = Some(d.known as f64 / d.requests as f64);
            d.groups.entry(decision).or_default().add(used);
        };
        let models = m.hosted_models.as_ref();
        let runtime = m.runtime_id.as_deref();
        let configured = models.map(|s| s.configured.key());
        let requested = models.map(|s| s.requested.key());
        let reported = models.map(|s| s.provider_reported.key());
        let selected = |a: &Assignment| match a.model_layer.unwrap_or(ModelLayer::ProviderReported)
        {
            ModelLayer::Configured => configured,
            ModelLayer::Requested => requested,
            ModelLayer::ProviderReported => reported,
        };
        let effort = Some(m.effort.as_str());
        // An unplanned role is a role deviation. The independently
        // observable axes must still contribute to their own coverage.
        let planned = plan.strategy.iter().any(|a| a.role == stage);
        let candidates = || plan.strategy.iter().filter(|a| !planned || a.role == stage);
        add(
            "role",
            alternative(
                plan.strategy
                    .iter()
                    .map(|a| compare(Some(stage), Some(&a.role))),
            ),
        );
        add(
            "harness",
            alternative(candidates().map(|a| compare(harness, a.harness.as_deref()))),
        );
        add(
            "runtime",
            alternative(candidates().map(|a| compare(runtime, a.runtime_id.as_deref()))),
        );
        add(
            "effort",
            alternative(candidates().map(|a| compare(effort, a.effort.as_deref()))),
        );
        for (name, actual) in [
            ("configured", configured),
            ("requested", requested),
            ("provider_reported", reported),
        ] {
            add(
                name,
                alternative(candidates().map(|a| compare(actual, a.model.as_deref()))),
            );
        }
        add(
            "selected_layer",
            alternative(candidates().map(|a| compare(selected(a), a.model.as_deref()))),
        );
        add(
            "strategy",
            alternative(plan.strategy.iter().map(|a| {
                joint([
                    compare(Some(stage), Some(&a.role)),
                    compare(harness, a.harness.as_deref()),
                    compare(runtime, a.runtime_id.as_deref()),
                    compare(effort, a.effort.as_deref()),
                    compare(selected(a), a.model.as_deref()),
                ])
            })),
        );
    }
}
