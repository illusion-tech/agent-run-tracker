//! Only direct records can be assigned to groups. Individually identified
//! subagent requests also prove a lower bound on unassigned usage.

use std::collections::{BTreeMap, HashMap};

use super::{Amount, By, Distribution, Evidence, Group, RecordKind, timing::Wall};
use crate::coverage::{Cost, CostShare, Coverage, Scope};
use crate::pricing::{CostBasisKey, CostEvidence, PricelistInfo, ReportedCostBasis};
use crate::store::{
    details::{ModelKey, RunInfo},
    measurements::Measurement,
};
use crate::usage::{Bounds, FIELDS};

#[derive(Clone, Default)]
struct Sum {
    bounds: Option<Bounds>,
    cost: Option<Cost>,
    shares: Vec<CostShare>,
    missing: bool,
}

impl Sum {
    fn add_bounds(&mut self, bounds: Bounds) {
        self.bounds = Some(self.bounds.map_or(bounds, |prev| prev.add(&bounds)));
    }

    fn add_record(
        &mut self,
        bounds: Bounds,
        cost: Option<Cost>,
        share: Option<CostShare>,
        missing: bool,
    ) {
        self.add_bounds(bounds);
        self.cost = Cost::combine(self.cost.take(), cost);
        if let Some(share) = share {
            self.shares.push(share);
        }
        self.missing |= missing;
    }

    fn merge(&mut self, other: &Self) {
        if let Some(bounds) = other.bounds {
            self.add_bounds(bounds);
        }
        self.cost = Cost::combine(self.cost.take(), other.cost.clone());
        self.shares.extend(other.shares.iter().cloned());
        self.missing |= other.missing;
    }

    fn amount(&self) -> Amount {
        self.bounds.map(Amount::from_bounds).unwrap_or_default()
    }

    fn cost_evidence(
        &self,
        registry: Option<&agent_run_registry::PricelistRegistry>,
    ) -> CostEvidence {
        self.cost
            .clone()
            .map(|mut c| {
                c.apply_shares(&self.shares);
                if self.missing {
                    c = c.into_unknown();
                }
                c.to_evidence(registry)
            })
            .unwrap_or_default()
    }
}

#[derive(Default)]
pub(super) struct Observations<'a> {
    direct: HashMap<&'a str, Sum>,
    models: BTreeMap<ModelKey, (usize, Sum)>,
    runtimes: BTreeMap<Option<String>, (usize, Sum)>,
    agents: BTreeMap<Option<String>, (usize, Sum)>,
    reported: BTreeMap<Option<String>, (usize, Sum)>,
    bound: bool,
    tree: bool,
    subagent: Sum,
    limits: [u64; FIELDS],
}

impl<'a> Observations<'a> {
    pub fn observe(
        &mut self,
        by: By,
        run: &'a RunInfo,
        record: &Measurement,
    ) -> Result<(), String> {
        let Some(bounds) = record.row.usage else {
            return Ok(());
        };
        // Every group and every interpretation of the forest is bounded
        // by the sum of all records. Check before feeding either accumulator.
        for (i, limit) in self.limits.iter_mut().enumerate() {
            let high = bounds.exact[i].max(bounds.lower[i]).unwrap_or(0);
            *limit = limit.checked_add(high).ok_or("Token 字段求和溢出")?;
        }
        if record.row.scope.is_tree() {
            self.tree = true;
            if record.row.scope == Scope::SubagentRequest {
                self.subagent.add_record(
                    bounds,
                    record.row.cost.clone(),
                    record.row.cost_share.clone(),
                    run.missing_usage,
                );
            }
            return Ok(());
        }
        let direct = if run.missing_usage {
            bounds.unknown()
        } else {
            bounds
        };
        let cost = if run.missing_usage {
            record.row.cost.clone().map(Cost::into_unknown)
        } else {
            record.row.cost.clone()
        };
        if matches!(by, By::All | By::Role | By::Harness | By::Status) {
            self.direct
                .entry(run.row.run_id.as_str())
                .or_default()
                .add_record(
                    direct,
                    cost.clone(),
                    record.row.cost_share.clone(),
                    run.missing_usage,
                );
        }
        if matches!(by, By::All | By::Runtime | By::Agent) {
            // The storing Run is a namespace, never the executing subject.
            for (groups, key) in [
                (&mut self.runtimes, record.runtime_id.clone()),
                (&mut self.agents, record.agent_ref.clone()),
            ] {
                let (records, sum) = groups.entry(key).or_default();
                *records += 1;
                sum.add_record(
                    direct,
                    cost.clone(),
                    record.row.cost_share.clone(),
                    run.missing_usage,
                );
            }
        }
        if matches!(by, By::All | By::ReportedModel) {
            // Only a unique, joined provider receipt can name a group.
            // A label, including an exact name on a legacy request, cannot.
            self.bound |= record.hosted_models.is_some();
            let key = record
                .hosted_models
                .as_ref()
                .and_then(|m| m.provider_reported.reported())
                .map(|m| m.id.clone());
            let (records, sum) = self.reported.entry(key).or_default();
            *records += 1;
            sum.add_record(direct, record.member_cost(), None, run.missing_usage);
        }
        if matches!(by, By::Model | By::All) {
            let (records, sum) = self
                .models
                .entry(ModelKey::from_record(record))
                .or_default();
            *records += 1;
            sum.add_record(
                direct,
                cost,
                record.row.cost_share.clone(),
                run.missing_usage,
            );
        }
        Ok(())
    }

    pub fn finish(
        self,
        by: By,
        runs: &[RunInfo],
        total: Option<u64>,
        coverage: &Coverage<'_>,
        overlap: bool,
        registry: Option<&agent_run_registry::PricelistRegistry>,
    ) -> BTreeMap<&'static str, Distribution> {
        let total_cost = coverage.cost.as_ref();
        let tree_reason = self.tree.then_some(if overlap {
            "tree_overlap"
        } else {
            "tree_scope"
        });
        let mut result = BTreeMap::new();
        let split_with_subagents = || Split {
            unassigned: self.subagent.clone(),
            ..Split::default()
        };
        for (dim, name) in [
            (By::Role, "role"),
            (By::Harness, "harness"),
            (By::Status, "status"),
        ] {
            if by != By::All && by != dim {
                continue;
            }
            let mut keys = BTreeMap::<Option<&str>, (usize, Wall, Sum)>::new();
            for info in runs {
                let run = &info.row;
                let key = match dim {
                    By::Role => Some(run.role.as_str()),
                    By::Harness => Some(info.harness_id.as_str()),
                    By::Status => run.status.as_deref(),
                    _ => unreachable!(),
                };
                let (count, wall, sum) = keys.entry(key).or_default();
                *count += 1;
                wall.record(run.wall_time_ms);
                if let Some(direct) = self.direct.get(run.run_id.as_str()) {
                    sum.merge(direct);
                }
                // Only an uncovered Run limits its own role, harness and status.
                // An empty child inside a tree summary has no such gap.
                if info.missing_usage || coverage.unmeasured_runs.contains(run.run_id.as_str()) {
                    sum.add_record(Bounds::default(), Some(Cost::UNPRICED), None, true);
                }
            }
            let mut split = split_with_subagents();
            for (key, (count, wall, sum)) in keys {
                let evidence = Evidence::Runs {
                    runs: count,
                    wall_records: wall.records,
                    reported_wall_ms: wall.total(),
                };
                split.push(key.map(str::to_owned), evidence, sum, key.is_some());
            }
            result.insert(
                name,
                split.finish(
                    total,
                    total_cost,
                    runs.is_empty(),
                    overlap,
                    tree_reason,
                    registry,
                ),
            );
        }
        for (dim, name, groups) in [
            (By::Runtime, "runtime", self.runtimes),
            (By::Agent, "agent", self.agents),
            (By::ReportedModel, "reported_model", self.reported),
        ] {
            let available = if dim == By::ReportedModel {
                self.bound
            } else {
                groups.keys().any(Option::is_some)
            };
            if by != dim && !(by == By::All && available) {
                continue;
            }
            let mut split = split_with_subagents();
            for (key, (records, sum)) in groups {
                let assigned = key.is_some();
                split.push(key, Evidence::Members { records }, sum, assigned);
            }
            // The linked-Run total may be priced from historical labels.
            // Never take a difference from it to fill a missing receipt.
            let basis = if dim == By::ReportedModel {
                None
            } else {
                total_cost
            };
            result.insert(
                name,
                split.finish(
                    total,
                    basis,
                    runs.is_empty(),
                    overlap,
                    tree_reason,
                    registry,
                ),
            );
        }
        if matches!(by, By::Model | By::All) {
            let mut split = split_with_subagents();
            for (key, (records, sum)) in self.models {
                let named_request = key.attributable();
                let evidence = Evidence::Model {
                    effort: key.effort,
                    kind: key.kind,
                    records,
                };
                split.push(key.model_id, evidence, sum, named_request);
            }
            result.insert(
                "model",
                split.finish(
                    total,
                    total_cost,
                    runs.is_empty(),
                    overlap,
                    tree_reason,
                    registry,
                ),
            );
        }
        result
    }
}

#[derive(Default)]
struct Split {
    groups: Vec<Group>,
    assigned: Sum,
    unassigned: Sum,
}

impl Split {
    fn push(&mut self, key: Option<String>, evidence: Evidence, sum: Sum, assign: bool) {
        let cost = if assign {
            sum.cost_evidence(agent_run_registry::pricelist().ok())
        } else {
            CostEvidence::default()
        };
        if sum.bounds.is_some() || sum.cost.is_some() {
            if assign {
                self.assigned.merge(&sum);
            } else {
                self.unassigned.merge(&sum);
            }
        }
        self.groups.push(Group {
            key,
            evidence,
            amount: if assign {
                sum.amount()
            } else {
                Amount::default()
            },
            cost,
        });
    }

    fn finish(
        self,
        total: Option<u64>,
        total_cost: Option<&Cost>,
        empty: bool,
        overlap: bool,
        tree_reason: Option<&'static str>,
        registry: Option<&agent_run_registry::PricelistRegistry>,
    ) -> Distribution {
        let assigned = self.assigned.amount();
        let unassigned = self.unassigned.amount();
        let (attributed_cost, unattributed_cost) = split_cost_distribution(
            total_cost,
            &self.assigned,
            &self.unassigned,
            empty,
            overlap,
            registry,
        );
        // Subtract only exact values. With partial evidence, count disjoint
        // unassignable records without taking a difference of lower bounds.
        let exact = total.and_then(|total| {
            let known = if self.assigned.bounds.is_some() {
                assigned.tokens?
            } else {
                0
            };
            Some((known, total.checked_sub(known)?))
        });
        let (attributed_tokens, unattributed_tokens) = exact.unzip();
        let reason = if empty {
            Some("no_runs")
        } else if tree_reason.is_some() {
            tree_reason
        } else if exact.is_none() {
            Some("incomplete_evidence")
        } else if self.unassigned.bounds.is_none() {
            None
        } else if self.groups.iter().all(|g| {
            matches!(
                g.evidence,
                Evidence::Model {
                    kind: RecordKind::Snapshot,
                    ..
                }
            )
        }) {
            Some("snapshot_only")
        } else {
            Some("unattributed_records")
        };
        Distribution {
            attributed_tokens,
            unattributed_tokens,
            observed_attributed_tokens: if exact.is_none() {
                assigned.tokens.or(assigned.observed_tokens)
            } else {
                None
            },
            observed_unattributed_tokens: if exact.is_none() {
                unassigned.tokens.or(unassigned.observed_tokens)
            } else {
                None
            },
            attributed_cost,
            unattributed_cost,
            reason,
            groups: self.groups,
        }
    }
}

fn single_basis_key(basis: ReportedCostBasis) -> Option<CostBasisKey> {
    match basis {
        ReportedCostBasis::SdkEstimated => Some(CostBasisKey::SdkEstimated),
        ReportedCostBasis::PricelistRecomputed => Some(CostBasisKey::PricelistRecomputed),
        ReportedCostBasis::BilledActual => Some(CostBasisKey::BilledActual),
        ReportedCostBasis::Unknown => Some(CostBasisKey::Unknown),
        ReportedCostBasis::Mixed => None,
    }
}

fn single_exact_evidence(
    _key: CostBasisKey,
    basis: ReportedCostBasis,
    amount_usd: f64,
    pricelist_versions: &[String],
    pricelist: Option<&PricelistInfo>,
) -> CostEvidence {
    CostEvidence {
        estimated_cost_usd: Some(amount_usd),
        observed_estimated_cost_usd: Some(amount_usd),
        cost_basis: Some(basis),
        cost_by_basis: BTreeMap::new(),
        pricelist_versions: pricelist_versions.to_vec(),
        pricelist: pricelist.cloned(),
        pricing_gaps: Vec::new(),
    }
}

fn split_cost_distribution(
    total_cost: Option<&Cost>,
    assigned: &Sum,
    unassigned: &Sum,
    empty: bool,
    overlap: bool,
    registry: Option<&agent_run_registry::PricelistRegistry>,
) -> (Option<CostEvidence>, Option<CostEvidence>) {
    if empty {
        return (None, None);
    }
    let assigned_ev = assigned.cost_evidence(registry);
    let unassigned_ev = unassigned.cost_evidence(registry);
    let total_ev = total_cost.map(|c| {
        let mut c = c.clone();
        if overlap || assigned.missing || unassigned.missing {
            c = c.into_unknown();
        }
        c.to_evidence(registry)
    });

    if !overlap
        && !assigned.missing
        && !unassigned.missing
        && let Some(total_ev) = total_ev.as_ref()
        && let Some(total_usd) = total_ev.estimated_cost_usd
        && let Some(total_basis) = total_ev.cost_basis
        && let Some(basis_key) = single_basis_key(total_basis)
    {
        let assigned_exact = if assigned.cost.is_none() {
            Some(0.0)
        } else if assigned_ev.cost_basis == Some(total_basis) {
            assigned_ev.estimated_cost_usd
        } else {
            None
        };
        if let Some(assigned_usd) = assigned_exact
            && assigned_usd <= total_usd + 1e-12
        {
            let diff = (total_usd - assigned_usd).max(0.0);
            let attributed = if assigned_ev.has_amounts() {
                assigned_ev
            } else {
                single_exact_evidence(
                    basis_key,
                    total_basis,
                    0.0,
                    &total_ev.pricelist_versions,
                    total_ev.pricelist.as_ref(),
                )
            };
            let unattributed = if unassigned_ev.has_amounts()
                && unassigned_ev.cost_basis == Some(total_basis)
                && unassigned_ev
                    .estimated_cost_usd
                    .is_some_and(|u| (u - diff).abs() <= 1e-12)
            {
                unassigned_ev
            } else {
                single_exact_evidence(
                    basis_key,
                    total_basis,
                    diff,
                    &total_ev.pricelist_versions,
                    total_ev.pricelist.as_ref(),
                )
            };
            return (Some(attributed), Some(unattributed));
        }
    }

    (
        assigned_ev.has_amounts().then_some(assigned_ev),
        unassigned_ev.has_amounts().then_some(unassigned_ev),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{INPUT, OUTPUT};

    fn sample(input: Option<u64>, output: Option<u64>) -> Sum {
        let mut b = Bounds::default();
        b.exact[INPUT] = input;
        b.exact[OUTPUT] = output;
        b.lower = b.exact;
        Sum {
            bounds: Some(b),
            ..Sum::default()
        }
    }

    fn request() -> Evidence {
        Evidence::Model {
            effort: None,
            kind: RecordKind::Request,
            records: 1,
        }
    }

    #[test]
    fn one_known_side_proves_a_bound_and_an_unlabelled_request_keeps_its_own_bound() {
        let mut split = Split::default();
        split.push(Some("a".into()), request(), sample(Some(17), None), true);
        split.push(None, request(), sample(None, Some(5)), false);
        let d = split.finish(None, None, false, false, None, None);
        assert_eq!(d.attributed_tokens, None);
        assert_eq!(d.unattributed_tokens, None);
        assert_eq!(d.observed_attributed_tokens, Some(17));
        assert_eq!(d.observed_unattributed_tokens, Some(5));
        assert_eq!(d.groups[0].amount.observed_tokens, Some(17));
        assert_eq!(d.groups[1].amount.observed_tokens, None);
    }

    #[test]
    fn exact_remainder_keeps_snapshot_and_tree_cost_out_of_the_named_request() {
        let mut split = Split::default();
        split.push(
            Some("known".into()),
            request(),
            sample(Some(10), Some(2)),
            true,
        );
        let summary = Evidence::Model {
            effort: None,
            kind: RecordKind::Summary,
            records: 1,
        };
        split.push(
            Some("known".into()),
            summary,
            sample(Some(6), Some(2)),
            false,
        );
        let d = split.finish(Some(25), None, false, false, Some("tree_scope"), None);
        assert_eq!(d.attributed_tokens, Some(12));
        assert_eq!(d.unattributed_tokens, Some(13));
        assert_eq!(d.groups[1].amount.tokens, None);
        assert_eq!(d.reason, Some("tree_scope"));
    }
}
