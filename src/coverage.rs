//! Report coverage: how the usage records of a Task add up.
//!
//! Direct records and individually identified subagent request deltas add
//! to the children's requests. A `run_tree` summary may cover some
//! descendants and miss others.
//!
//! Coverage proves an exact value only where it holds whatever the records
//! describe; it never compares the times of records. When several
//! descriptions may describe the same usage, they are **alternatives**: the
//! observed value is, per field, the largest lower bound among them, which
//! every legal interpretation exceeds, and the complete value is known only
//! when one description is complete on its own:
//!
//! - **Runs.** Add the Run's independent usage in either case. When both
//!   a subtree summary and descendant usage are present, take the larger
//!   lower bound of the two and flag `partial_subtree_coverage`.
//! - Every Run is checked against the constraints that hold for every
//!   source ([`Semantics::ANY`]): an exact value below a proven lower bound
//!   is withdrawn, with `coverage_bounds_conflict`.
//!
//! Tokens and cost follow the same rules, each by its own evidence; API
//! durations are added per upstream stream over the whole Task
//! ([`api_duration`]). Every field is decided on its own.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use agent_run_registry::PricelistRegistry;

use crate::pricing::{
    BasisCost, CostBasisKey, CostEvidence, PricelistInfo, PricelistModelRef, ReportedCostBasis,
    ScalarCost,
};
use crate::usage::{Bounds, Semantics};

/// Estimated cost in USD, isolated by `CostBasisKey` so distinct bases
/// (`sdk_estimated`, `pricelist_recomputed`, `billed_actual`) are never
/// silently summed into a single blended dollar amount.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Cost {
    pub bases: BTreeMap<CostBasisKey, ScalarCost>,
    pub has_unpriced: bool,
    pub pricelist_versions: BTreeSet<String>,
    pub pricelist_models: BTreeSet<PricelistModelRef>,
    pub pricing_gaps: BTreeSet<String>,
}

impl Cost {
    /// A stated cost in one basis.
    pub fn stated(basis: CostBasisKey, lo: f64, exact: Option<f64>) -> Self {
        Self {
            bases: BTreeMap::from([(basis, ScalarCost { lo, exact })]),
            has_unpriced: false,
            pricelist_versions: BTreeSet::new(),
            pricelist_models: BTreeSet::new(),
            pricing_gaps: BTreeSet::new(),
        }
    }

    /// A pricelist-recomputed cost with its version and model entry provenance.
    pub fn recomputed(
        pricelist_version: String,
        model_ref: PricelistModelRef,
        lo: f64,
        exact: Option<f64>,
    ) -> Self {
        Self {
            bases: BTreeMap::from([(CostBasisKey::PricelistRecomputed, ScalarCost { lo, exact })]),
            has_unpriced: false,
            pricelist_versions: BTreeSet::from([pricelist_version]),
            pricelist_models: BTreeSet::from([model_ref]),
            pricing_gaps: BTreeSet::new(),
        }
    }

    /// Usage whose cost no record states: at least zero, never complete.
    pub const UNPRICED: Self = Self {
        bases: BTreeMap::new(),
        has_unpriced: true,
        pricelist_versions: BTreeSet::new(),
        pricelist_models: BTreeSet::new(),
        pricing_gaps: BTreeSet::new(),
    };

    pub fn with_gaps<I>(mut self, gaps: I) -> Self
    where
        I: IntoIterator<Item = String>,
    {
        self.pricing_gaps.extend(gaps);
        self
    }

    pub fn is_priced(&self) -> bool {
        !self.bases.is_empty()
    }

    pub fn has_evidence(&self) -> bool {
        self.is_priced() || !self.pricing_gaps.is_empty()
    }

    #[cfg(test)]
    pub fn scalar(&self) -> Option<ScalarCost> {
        (self.bases.len() == 1)
            .then(|| self.bases.values().next().copied())
            .flatten()
    }

    #[cfg(test)]
    pub fn basis(&self) -> Option<ReportedCostBasis> {
        match self.bases.len() {
            0 => None,
            1 => self.bases.keys().next().copied().map(Into::into),
            _ => Some(ReportedCostBasis::Mixed),
        }
    }

    pub fn combine(a: Option<Self>, b: Option<Self>) -> Option<Self> {
        add(a, b)
    }

    pub fn into_unknown(self) -> Self {
        Measure::unknown(self)
    }

    pub fn apply_shares(&mut self, shares: &[CostShare]) {
        let mut by_basis: BTreeMap<Option<CostBasisKey>, Vec<CostShare>> = BTreeMap::new();
        for share in shares {
            by_basis.entry(share.basis).or_default().push(share.clone());
        }
        for (basis_opt, group) in by_basis {
            let target = basis_opt.or_else(|| {
                (self.bases.len() == 1)
                    .then(|| self.bases.keys().next().copied())
                    .flatten()
            });
            if let Some(basis) = target
                && let Some(scalar) = self.bases.get_mut(&basis)
            {
                scalar.lo += chained(&group);
                if let Some(exact) = scalar.exact {
                    scalar.lo = scalar.lo.min(exact);
                }
            }
        }
    }

    pub fn to_evidence(&self, registry: Option<&PricelistRegistry>) -> CostEvidence {
        if self.bases.is_empty() {
            return CostEvidence {
                pricing_gaps: self.pricing_gaps.iter().cloned().collect(),
                ..CostEvidence::default()
            };
        }
        let pricelist_versions: Vec<String> = self.pricelist_versions.iter().cloned().collect();
        let pricing_gaps: Vec<String> = self.pricing_gaps.iter().cloned().collect();
        let pricelist = (!self.pricelist_versions.is_empty() || !self.pricelist_models.is_empty())
            .then(|| PricelistInfo {
                registry_version: agent_run_registry::VERSION.to_owned(),
                version: pricelist_versions
                    .first()
                    .cloned()
                    .or_else(|| registry.map(|r| r.pricelist_version().to_owned()))
                    .unwrap_or_default(),
                currency: registry.map_or_else(|| "USD".to_owned(), |r| r.currency().to_owned()),
                unit: registry.map_or_else(|| "per_1m_tokens".to_owned(), |r| r.unit().to_owned()),
                note: registry.map(|r| r.note().to_owned()).unwrap_or_default(),
                models: self.pricelist_models.iter().cloned().collect(),
            });
        match self.bases.len() {
            1 => {
                let (&basis, &scalar) = self.bases.iter().next().unwrap();
                CostEvidence {
                    estimated_cost_usd: scalar.exact,
                    observed_estimated_cost_usd: Some(scalar.lo),
                    cost_basis: Some(basis.into()),
                    cost_by_basis: BTreeMap::new(),
                    pricelist_versions,
                    pricelist,
                    pricing_gaps,
                }
            }
            _ => CostEvidence {
                estimated_cost_usd: None,
                observed_estimated_cost_usd: None,
                cost_basis: Some(ReportedCostBasis::Mixed),
                cost_by_basis: self
                    .bases
                    .iter()
                    .map(|(&k, &v)| {
                        (
                            k,
                            BasisCost {
                                estimated_cost_usd: v.exact,
                                observed_estimated_cost_usd: Some(v.lo),
                            },
                        )
                    })
                    .collect(),
                pricelist_versions,
                pricelist,
                pricing_gaps,
            },
        }
    }
}

/// A measure that Runs add up: token bounds or a cost.
trait Measure: Clone {
    fn plus(&self, other: &Self) -> Self;
    /// Keep the exact value of `self`; raise its lower bound to `other`'s.
    fn at_least(self, other: &Self) -> Self;
    fn unknown(self) -> Self;
    fn has_exact(&self) -> bool;
    fn warns_subtree_overlap(
        &self,
        children: &Self,
        own_and_children: Option<&Self>,
        combined: &Self,
    ) -> bool;
}

impl Measure for Bounds {
    fn plus(&self, other: &Self) -> Self {
        self.add(other)
    }
    fn at_least(self, other: &Self) -> Self {
        Bounds::at_least(self, other)
    }
    fn unknown(self) -> Self {
        Bounds::unknown(self)
    }
    fn has_exact(&self) -> bool {
        self.exact.iter().any(Option::is_some)
    }
    fn warns_subtree_overlap(
        &self,
        _children: &Self,
        own_and_children: Option<&Self>,
        combined: &Self,
    ) -> bool {
        combined.has_exact() || own_and_children.is_some_and(Measure::has_exact)
    }
}

impl Measure for Cost {
    fn plus(&self, other: &Self) -> Self {
        let has_unpriced = self.has_unpriced || other.has_unpriced;
        let mut bases = BTreeMap::new();
        for &basis in self.bases.keys().chain(other.bases.keys()) {
            let scalar = match (self.bases.get(&basis), other.bases.get(&basis)) {
                (Some(a), Some(b)) => ScalarCost {
                    lo: a.lo + b.lo,
                    exact: if has_unpriced {
                        None
                    } else {
                        a.exact.zip(b.exact).map(|(x, y)| x + y)
                    },
                },
                (Some(a), None) | (None, Some(a)) => ScalarCost {
                    lo: a.lo,
                    exact: if has_unpriced { None } else { a.exact },
                },
                (None, None) => unreachable!(),
            };
            bases.insert(basis, scalar);
        }
        let mut pricelist_versions = self.pricelist_versions.clone();
        pricelist_versions.extend(other.pricelist_versions.iter().cloned());
        let mut pricelist_models = self.pricelist_models.clone();
        pricelist_models.extend(other.pricelist_models.iter().cloned());
        let mut pricing_gaps = self.pricing_gaps.clone();
        pricing_gaps.extend(other.pricing_gaps.iter().cloned());
        Self {
            bases,
            has_unpriced,
            pricelist_versions,
            pricelist_models,
            pricing_gaps,
        }
    }
    fn at_least(self, other: &Self) -> Self {
        let has_unpriced = self.has_unpriced || other.has_unpriced;
        let mut bases = BTreeMap::new();
        for &basis in self.bases.keys().chain(other.bases.keys()) {
            let mine = self.bases.get(&basis).copied();
            let theirs = other.bases.get(&basis).copied();
            let lo = mine.map_or(0.0, |s| s.lo).max(theirs.map_or(0.0, |s| s.lo));
            let exact = if has_unpriced {
                None
            } else {
                mine.and_then(|s| s.exact)
            };
            bases.insert(basis, ScalarCost { lo, exact });
        }
        let mut pricelist_versions = self.pricelist_versions;
        pricelist_versions.extend(other.pricelist_versions.iter().cloned());
        let mut pricelist_models = self.pricelist_models;
        pricelist_models.extend(other.pricelist_models.iter().cloned());
        let mut pricing_gaps = self.pricing_gaps;
        pricing_gaps.extend(other.pricing_gaps.iter().cloned());
        Self {
            bases,
            has_unpriced,
            pricelist_versions,
            pricelist_models,
            pricing_gaps,
        }
    }
    fn unknown(mut self) -> Self {
        self.has_unpriced = true;
        for scalar in self.bases.values_mut() {
            scalar.exact = None;
        }
        self
    }
    fn has_exact(&self) -> bool {
        self.bases.values().any(|scalar| scalar.exact.is_some())
    }
    fn warns_subtree_overlap(
        &self,
        children: &Self,
        own_and_children: Option<&Self>,
        combined: &Self,
    ) -> bool {
        combined.has_exact()
            || self.has_exact()
            || own_and_children.is_some_and(Measure::has_exact)
            || (self.is_priced() && children.is_priced())
    }
}

/// Withdraw an exact cost below its proven lower bound. Returns whether it
/// was withdrawn.
fn withdraw_cost(cost: &mut Cost) -> bool {
    let mut withdrew = false;
    for scalar in cost.bases.values_mut() {
        if scalar
            .exact
            .is_some_and(|exact| exact < scalar.lo - 1e-9 * scalar.lo.max(1.0))
        {
            scalar.exact = None;
            withdrew = true;
        }
    }
    withdrew
}

/// One API duration that a record states: the stream it belongs to (its
/// source and anchor, unknown without an anchor), the record that states
/// it, and the amount.
#[derive(Clone, Debug)]
pub(crate) struct ApiReading {
    pub stream: Option<String>,
    pub unit: String,
    pub ms: u64,
}

/// An API duration in milliseconds: at least `lo`, and `exact` when every
/// stream states it once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ApiDuration {
    pub lo: u64,
    pub exact: Option<u64>,
}

/// Scope for attribution and for token/cost coverage. Both tree variants
/// stay out of the Run's direct groups, but only a summary can cover children.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Scope {
    Direct,
    SubagentRequest,
    Subtree,
}

impl Scope {
    pub fn is_tree(self) -> bool {
        self != Self::Direct
    }
}

/// One projected row, as coverage reads it.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub scope: Scope,
    /// `None` when the row is no evidence about tokens.
    pub usage: Option<Bounds>,
    /// `None` when the row has no cost to state.
    pub cost: Option<Cost>,
    pub api: Option<ApiReading>,
    /// The exact cost share of a counter that the row holds.
    pub cost_share: Option<CostShare>,
}

/// An exact cost share of a counter, in whole billionths of a dollar: the
/// request that holds it, and the request whose share ends where this one
/// starts. On its own, a share gives up one billionth of its lower bound for
/// the rounding of its two readings; in a chain of shares that end where
/// the next starts, the readings inside cancel, so the chain gives up one
/// billionth in all.
#[derive(Clone, Debug)]
pub(crate) struct CostShare {
    pub id: String,
    pub after: Option<String>,
    pub nanos: u64,
    pub basis: Option<CostBasisKey>,
}

/// What the chains among `shares` need not give up of the sum of their own
/// lower bounds, in USD: each chain gives up one billionth in all, instead
/// of one per share.
fn chained(shares: &[CostShare]) -> f64 {
    let index: HashMap<&str, usize> = shares
        .iter()
        .enumerate()
        .map(|(k, s)| (s.id.as_str(), k))
        .collect();
    // Each share has at most one predecessor and one successor, so the
    // chains are paths. The head of each share is found once: a walk stops
    // at the first share whose head is known and fills in the path.
    let mut head: Vec<Option<usize>> = vec![None; shares.len()];
    let mut on_path = vec![false; shares.len()];
    let mut path = Vec::new();
    for start in 0..shares.len() {
        let mut at = start;
        let found = loop {
            if let Some(known) = head[at] {
                break known;
            }
            path.push(at);
            on_path[at] = true;
            match shares[at].after.as_deref().and_then(|id| index.get(id)) {
                // A cycle cannot arise from distinct values; stop at a
                // repeat all the same.
                Some(&prev) if !on_path[prev] => at = prev,
                _ => break at,
            }
        };
        for step in path.drain(..) {
            head[step] = Some(found);
            on_path[step] = false;
        }
    }
    let mut chains: HashMap<usize, (u64, u64)> = HashMap::new();
    for (k, share) in shares.iter().enumerate() {
        let chain = chains.entry(head[k].unwrap_or(k)).or_default();
        chain.0 += share.nanos;
        chain.1 += share.nanos.saturating_sub(1);
    }
    let nanos: u64 = chains
        .values()
        .map(|&(sum, given)| sum.saturating_sub(1).saturating_sub(given))
        .sum();
    nanos as f64 / 1e9
}

/// Sum two optional measures: `None` is no evidence.
fn add<M: Measure>(a: Option<M>, b: Option<M>) -> Option<M> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.plus(&b)),
        (a, b) => a.or(b),
    }
}

/// Records of one kind.
#[derive(Clone, Default)]
struct Records {
    usage: Vec<Bounds>,
    cost: Option<Cost>,
    shares: Vec<CostShare>,
}

impl Records {
    fn push(&mut self, usage: Option<Bounds>, cost: Option<Cost>) {
        self.usage.extend(usage);
        self.cost = add(self.cost.take(), cost);
    }

    /// The tokens the records state; `None` without token evidence.
    fn tokens(&self) -> Option<Bounds> {
        self.usage.iter().fold(None, |acc, b| add(acc, Some(*b)))
    }

    fn cost(&self) -> Option<Cost> {
        self.cost.clone().map(|mut cost| {
            cost.apply_shares(&self.shares);
            cost
        })
    }
}

/// How a measure is read from records.
#[derive(Clone, Copy)]
struct View<M> {
    of: fn(&Records) -> Option<M>,
}

const TOKENS: View<Bounds> = View {
    of: Records::tokens,
};

const COST: View<Cost> = View { of: Records::cost };

/// The usage records of one Run.
#[derive(Clone, Default)]
pub(crate) struct RunUsage {
    /// Disjoint evidence. Sum each scope separately to preserve the order
    /// of floating-point cost additions within a Run.
    direct: Records,
    subagent: Records,
    /// Records which may also describe descendants.
    tree: Records,
    api: Vec<(ApiReading, bool)>,
}

/// One measure of one Run as its records state it.
struct Described<M> {
    /// Direct usage and independent subagent requests.
    own: Option<M>,
    /// `None` when no record states the tree.
    tree: Option<M>,
}

impl RunUsage {
    /// Record one projected row.
    pub fn push(&mut self, mut row: Row) {
        if let Some(api) = row.api.take() {
            self.api.push((api, row.scope.is_tree()));
        }
        let records = match row.scope {
            Scope::Direct => &mut self.direct,
            Scope::SubagentRequest => &mut self.subagent,
            Scope::Subtree => &mut self.tree,
        };
        records.push(row.usage, row.cost);
        records.shares.extend(row.cost_share);
    }

    pub fn push_direct_tokens(&mut self, bounds: Bounds) {
        self.direct.usage.push(bounds);
    }

    /// Whether the Run has evidence about tokens.
    fn has_usage(&self) -> bool {
        !self.direct.usage.is_empty() || !self.subagent.usage.is_empty() || self.covers_tree()
    }

    /// Whether the Run states the tokens of its tree.
    pub(crate) fn covers_tree(&self) -> bool {
        !self.tree.usage.is_empty()
    }

    /// Independent records contribute in both interpretations of a summary.
    fn describe<M: Measure>(&self, view: View<M>) -> Described<M> {
        let own = add((view.of)(&self.direct), (view.of)(&self.subagent));
        let tree_records = (view.of)(&self.tree);
        Described {
            own: own.clone(),
            tree: tree_records.map(|tree| add(own.clone(), Some(tree.clone())).unwrap_or(tree)),
        }
    }
}

/// The most outcomes one Run tree keeps while choosing which durations
/// count; beyond it the search keeps the largest and says so.
const CHOICE_LIMIT: usize = 256;

/// What one way of choosing proves of the anchored API durations of a Run
/// tree: streams whose readings all lie inside it, closed into their sum,
/// and the largest reading of each stream that readings outside it share.
#[derive(Clone, Default)]
struct Outcome<'a> {
    closed: u64,
    open: BTreeMap<&'a str, u64>,
}

impl<'a> Outcome<'a> {
    fn add(&mut self, stream: &'a str, ms: u64) {
        let largest = self.open.entry(stream).or_default();
        *largest = (*largest).max(ms);
    }

    fn merge(&self, other: &Self) -> Self {
        let mut merged = self.clone();
        merged.closed += other.closed;
        for (&stream, &ms) in &other.open {
            merged.add(stream, ms);
        }
        merged
    }

    /// Whether this outcome proves at least what `other` does, whatever the
    /// readings outside add.
    fn covers(&self, other: &Self) -> bool {
        self.closed >= other.closed
            && other
                .open
                .iter()
                .all(|(stream, &ms)| self.open.get(stream).is_some_and(|&mine| mine >= ms))
    }

    fn value(&self) -> u64 {
        self.closed + self.open.values().sum::<u64>()
    }
}

/// The outcomes that no other one covers, at most [`CHOICE_LIMIT`] of
/// them. Returns whether any had to be dropped.
fn prune(mut outcomes: Vec<Outcome<'_>>) -> (Vec<Outcome<'_>>, bool) {
    outcomes.sort_by_key(|o| std::cmp::Reverse((o.value(), o.closed)));
    let mut kept: Vec<Outcome<'_>> = Vec::new();
    for outcome in outcomes {
        if !kept.iter().any(|k| k.covers(&outcome)) {
            kept.push(outcome);
        }
    }
    let truncated = kept.len() > CHOICE_LIMIT;
    kept.truncate(CHOICE_LIMIT);
    (kept, truncated)
}

/// Every combination of one outcome of each side.
fn product<'a>(a: &[Outcome<'a>], b: &[Outcome<'a>]) -> (Vec<Outcome<'a>>, bool) {
    prune(
        a.iter()
            .flat_map(|x| b.iter().map(|y| x.merge(y)))
            .collect(),
    )
}

/// What the choices of a Task prove of its API durations.
struct ApiChoices {
    /// The largest anchored sum that any choice proves.
    anchored: u64,
    /// The largest duration without an anchor: some choice counts it.
    unplaced: u64,
    any: bool,
    /// Some Run had a choice to make.
    covering: bool,
    /// The search dropped outcomes, so the bound may be lower than some
    /// choice proves.
    truncated: bool,
}

/// Search the choices of every Run whose `run_tree` duration may include
/// the durations below it, children before parents. Each Run tree keeps
/// the outcomes that no other covers, so the result is the largest that
/// any combination of choices proves, unless [`CHOICE_LIMIT`] cuts it.
fn api_choices(
    order: &[&str],
    tree_children: &HashMap<&str, Vec<&str>>,
    usage: &HashMap<&str, RunUsage>,
) -> ApiChoices {
    let readings_of = |id: &str| usage.get(id).map_or(&[][..], |u| u.api.as_slice());
    let mut total: HashMap<&str, usize> = HashMap::new();
    let mut unplaced = 0;
    let mut any = false;
    for &id in order {
        for (reading, _) in readings_of(id) {
            any = true;
            match &reading.stream {
                Some(stream) => *total.entry(stream.as_str()).or_default() += 1,
                None => unplaced = unplaced.max(reading.ms),
            }
        }
    }
    let mut covering = false;
    let mut truncated = false;
    // Per Run tree: its outcomes, how many readings of each open stream
    // it holds, and whether it holds any reading.
    type Tree<'a> = (Vec<Outcome<'a>>, HashMap<&'a str, usize>, bool);
    let mut done: HashMap<&str, Tree<'_>> = HashMap::new();
    for &id in order.iter().rev() {
        let mut below = vec![Outcome::default()];
        let mut counts: HashMap<&str, usize> = HashMap::new();
        let mut held = false;
        for child in tree_children.get(id).into_iter().flatten() {
            if let Some((outcomes, child_counts, child_held)) = done.remove(child) {
                held |= child_held;
                let (merged, cut) = product(&below, &outcomes);
                below = merged;
                truncated |= cut;
                let (big, small) = if counts.len() >= child_counts.len() {
                    (counts, child_counts)
                } else {
                    (child_counts, counts)
                };
                counts = big;
                for (stream, n) in small {
                    *counts.entry(stream).or_default() += n;
                }
            }
        }
        let readings = readings_of(id);
        let covers = held && readings.iter().any(|(_, is_tree)| *is_tree);
        let mut own = Outcome::default();
        for (reading, is_tree) in readings {
            let Some(stream) = reading.stream.as_deref() else {
                continue;
            };
            *counts.entry(stream).or_default() += 1;
            own.add(stream, reading.ms);
            if !(covers && *is_tree) {
                for outcome in &mut below {
                    outcome.add(stream, reading.ms);
                }
            }
        }
        let mut outcomes = below;
        if covers {
            covering = true;
            // Its own durations, whatever lies below.
            outcomes.push(own);
        }
        // A stream with no reading outside this tree adds only its sum.
        let closed: Vec<&str> = counts
            .iter()
            .filter(|(stream, n)| total.get(*stream) == Some(n))
            .map(|(stream, _)| *stream)
            .collect();
        for stream in closed {
            counts.remove(stream);
            for outcome in &mut outcomes {
                if let Some(ms) = outcome.open.remove(stream) {
                    outcome.closed += ms;
                }
            }
        }
        let (outcomes, cut) = prune(outcomes);
        truncated |= cut;
        done.insert(id, (outcomes, counts, held || !readings.is_empty()));
    }
    let mut task = vec![Outcome::default()];
    for (outcomes, _, _) in done.into_values() {
        let (merged, cut) = product(&task, &outcomes);
        task = merged;
        truncated |= cut;
    }
    ApiChoices {
        anchored: task.iter().map(Outcome::value).max().unwrap_or(0),
        unplaced,
        any,
        covering,
        truncated,
    }
}

/// Add up the API durations of a Task.
///
/// Upstream does not say whether two records of one stream (one source and
/// anchor) state disjoint durations or one running total, so a stream
/// proves the largest it states, wherever its records are, and is complete
/// only with one record. Distinct streams add up. A duration without
/// an anchor may belong to any stream.
///
/// A `run_tree` duration of a Run with durations below it may include
/// them: either it or what lies below counts. Every combination of such
/// choices proves a lower bound, and the report takes the largest
/// ([`api_choices`]), so a duration added anywhere never lowers it. A Run
/// that declares missing usage records leaves the total unknown. Returns
/// also whether the search was cut short.
fn api_duration(
    order: &[&str],
    tree_children: &HashMap<&str, Vec<&str>>,
    usage: &HashMap<&str, RunUsage>,
    missing: &HashSet<&str>,
) -> (Option<ApiDuration>, bool) {
    let choices = api_choices(order, tree_children, usage);
    if !choices.any {
        return (None, false);
    }
    let lo = choices.anchored.max(choices.unplaced);
    // Exact only when nothing may overlap and nothing may be missing.
    let mut units: HashMap<&str, HashSet<&str>> = HashMap::new();
    let mut unplaced = false;
    for &id in order {
        for (reading, _) in usage.get(id).map_or(&[][..], |u| u.api.as_slice()) {
            match &reading.stream {
                Some(stream) => {
                    units.entry(stream).or_default().insert(&reading.unit);
                }
                None => unplaced = true,
            }
        }
    }
    let exact = !choices.covering
        && !choices.truncated
        && !unplaced
        && missing.is_empty()
        && units.values().all(|units| units.len() == 1);
    let duration = ApiDuration {
        lo,
        exact: exact.then_some(lo),
    };
    (Some(duration), choices.truncated)
}

/// One Run of a Task as coverage sees it.
pub(crate) struct RunNode<'a> {
    pub run_id: &'a str,
    pub parent_run_id: Option<&'a str>,
    /// The Run declares that usage records are missing.
    pub missing_usage: bool,
}

/// The coverage of a Task.
pub(crate) struct Coverage<'a> {
    pub totals: Bounds,
    /// Runs whose tokens the report counts on their own: no ancestor states
    /// the tokens of its tree.
    pub token_runs: Vec<&'a str>,
    /// Runs with neither token evidence nor a covering ancestor in this
    /// population. Distinct from explicitly declared gaps.
    pub unmeasured_runs: HashSet<&'a str>,
    /// The estimated cost; `None` when no record states a cost.
    pub cost: Option<Cost>,
    pub api: Option<ApiDuration>,
    pub warnings: Vec<String>,
    pub cost_warnings: Vec<String>,
}

/// The value of one Run tree; `None` where no record states the measure.
struct Subtree {
    tokens: Option<Bounds>,
    cost: Option<Cost>,
}

/// Compare independent usage plus children with independent usage plus
/// a possible subtree summary. Only the last two terms can overlap.
fn weigh<M: Measure>(
    id: &str,
    own: Option<M>,
    tree: Option<M>,
    children: Option<M>,
    warnings: &mut Vec<String>,
) -> Option<M> {
    let own_and_children = add(own, children.clone());
    let Some(tree) = tree else {
        return own_and_children;
    };
    let value = match own_and_children.as_ref() {
        Some(a) => tree.clone().at_least(a),
        None => tree.clone(),
    };
    let Some(children) = children else {
        return Some(value);
    };
    if tree.warns_subtree_overlap(&children, own_and_children.as_ref(), &value) {
        warnings.push(format!(
            "partial_subtree_coverage: run `{id}` 的 run_tree 记录可能覆盖后代记录的任意部分，完整值未知，观测值取两者中较大的下界"
        ));
    }
    Some(value.unknown())
}

/// Visit each Run after its parent. Allocation and coverage must cut the
/// same edge if malformed parent links form a cycle.
pub(crate) fn walk_forest(
    runs: &[RunNode<'_>],
    usage: &HashMap<&str, RunUsage>,
    mut visit: impl FnMut(usize, Option<usize>),
) {
    let ids: HashMap<_, _> = runs
        .iter()
        .enumerate()
        .map(|(i, r)| (r.run_id, i))
        .collect();
    let parent = |i: usize| runs[i].parent_run_id.and_then(|id| ids.get(id).copied());
    let mut children = vec![Vec::new(); runs.len()];
    let mut roots = Vec::new();
    for i in 0..runs.len() {
        if let Some(p) = parent(i) {
            children[p].push(i);
        } else {
            roots.push(i);
        }
    }

    // Once real roots are exhausted, a remaining Run may be *below* a
    // cycle. Follow its parents to the cycle before choosing a root there.
    // Prefer a tree reading so its possible descendants stay together.
    let cycle_root = |mut i: usize| {
        let mut path = Vec::<usize>::new();
        let mut positions = HashMap::new();
        while let Some(p) = parent(i) {
            if let Some(start) = positions.insert(i, path.len()) {
                return path[start..]
                    .iter()
                    .copied()
                    .min_by_key(|&j| {
                        let id = runs[j].run_id;
                        (!usage.get(id).is_some_and(RunUsage::covers_tree), id)
                    })
                    .unwrap_or(i);
            }
            path.push(i);
            i = p;
        }
        i
    };
    let mut visited = vec![false; runs.len()];
    let mut queue = std::collections::VecDeque::new();
    for i in roots.into_iter().chain(0..runs.len()) {
        if visited[i] {
            continue;
        }
        let root = if parent(i).is_some() {
            cycle_root(i)
        } else {
            i
        };
        queue.push_back((root, None));
        while let Some((node, from)) = queue.pop_front() {
            if std::mem::replace(&mut visited[node], true) {
                continue;
            }
            visit(node, from);
            queue.extend(children[node].iter().map(|&child| (child, Some(node))));
        }
    }
}

/// Add up the usage of the Runs of a Task.
pub(crate) fn cover<'a>(runs: &[RunNode<'a>], usage: &HashMap<&'a str, RunUsage>) -> Coverage<'a> {
    let mut roots = Vec::new();
    let mut order = Vec::with_capacity(runs.len());
    let mut tree_children: HashMap<&str, Vec<&str>> = HashMap::new();
    walk_forest(runs, usage, |i, parent| {
        let id = runs[i].run_id;
        order.push(id);
        if let Some(p) = parent {
            tree_children.entry(runs[p].run_id).or_default().push(id);
        } else {
            roots.push(id);
        }
    });
    let missing: HashSet<&str> = runs
        .iter()
        .filter(|r| r.missing_usage)
        .map(|r| r.run_id)
        .collect();
    let empty = RunUsage::default();
    let usage_of = |id: &str| usage.get(id).unwrap_or(&empty);

    // Children before parents: the value of each Run tree.
    let mut subtree: HashMap<&str, Subtree> = HashMap::new();
    let mut warnings = Vec::new();
    let mut cost_warnings = Vec::new();
    for &id in order.iter().rev() {
        let records = usage_of(id);
        let children = tree_children.get(id).map_or(&[][..], Vec::as_slice);
        let child_tokens = children
            .iter()
            .fold(None, |acc, c| add(acc, subtree[c].tokens));
        let child_cost = children
            .iter()
            .fold(None, |acc, c| add(acc, subtree[c].cost.clone()));

        let tokens = records.describe(TOKENS);
        let mut value = weigh(id, tokens.own, tokens.tree, child_tokens, &mut warnings);

        let cost = records.describe(COST);
        let mut cost = weigh(id, cost.own, cost.tree, child_cost, &mut cost_warnings);

        // A Run that declares missing usage records leaves every measure
        // of its tree unknown, whatever its records state.
        if missing.contains(id) {
            value = Some(value.unwrap_or_default().unknown());
            cost = Some(cost.unwrap_or(Cost::UNPRICED).unknown());
        }
        // An exact value below a proven bound is withdrawn.
        let mut conflicts = value
            .as_mut()
            .map(|v| v.withdraw_contradicted(Semantics::ANY))
            .unwrap_or_default();
        if cost.as_mut().is_some_and(withdraw_cost) {
            conflicts.push("estimated_cost_usd");
            cost_warnings.push(format!(
                "coverage_bounds_conflict: run `{id}` 的完整值低于已证明的下界（estimated_cost_usd），这些字段的完整值未知"
            ));
        }
        if !conflicts.is_empty() {
            warnings.push(format!(
                "coverage_bounds_conflict: run `{id}` 的完整值低于已证明的下界（{}），这些字段的完整值未知",
                conflicts.join(", ")
            ));
        }
        subtree.insert(
            id,
            Subtree {
                tokens: value,
                cost,
            },
        );
    }

    // Parents before children: Runs whose tokens no ancestor states.
    let mut covered: HashSet<&str> = HashSet::new();
    let mut token_runs = Vec::new();
    let mut unmeasured_runs = HashSet::new();
    for &id in &order {
        let records = usage_of(id);
        if !covered.contains(id) {
            if records.has_usage() {
                token_runs.push(id);
            } else {
                unmeasured_runs.insert(id);
            }
        }
        if covered.contains(id) || records.covers_tree() {
            covered.extend(tree_children.get(id).into_iter().flatten().copied());
        }
    }

    let tokens = roots
        .iter()
        .fold(None, |acc, r| add(acc, subtree[r].tokens));
    let cost = roots
        .iter()
        .fold(None, |acc, r| add(acc, subtree[r].cost.clone()));

    // Absence outside a covering tree weakens the population total, not
    // the readings themselves. Apply this once for every report and slice.
    let mut totals = tokens.unwrap_or_default();
    let mut cost = cost.filter(Cost::has_evidence);
    if !unmeasured_runs.is_empty() {
        totals = totals.unknown();
        cost = cost.map(Cost::into_unknown);
    }
    let (api, truncated) = api_duration(&order, &tree_children, usage, &missing);
    if truncated {
        warnings.push(
            "coverage_choice_truncated: API 耗时的可选计法过多，只比较了其中一部分，观测值可能低于证据能证明的值，完整值未知".to_owned(),
        );
    }
    Coverage {
        totals,
        token_runs,
        unmeasured_runs,
        cost,
        api,
        warnings,
        cost_warnings,
    }
}

#[cfg(test)]
mod precision;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::usage::{OUTPUT, REASONING};

    #[test]
    fn a_long_chain_is_joined_in_one_pass() {
        let n = 200_000usize;
        // Listed from the tail, so that every share walks to the head unless
        // the heads found are kept.
        let shares: Vec<CostShare> = (0..n)
            .rev()
            .map(|k| CostShare {
                id: k.to_string(),
                after: k.checked_sub(1).map(|p| p.to_string()),
                nanos: 2,
                basis: None,
            })
            .collect();
        let started = std::time::Instant::now();
        let kept = chained(&shares);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!((kept - (n - 1) as f64 / 1e9).abs() < 1e-12, "{kept}");
    }

    fn row(tree: bool, usage: Bounds) -> Row {
        Row {
            scope: if tree { Scope::Subtree } else { Scope::Direct },
            usage: Some(usage),
            cost: None,
            api: None,
            cost_share: None,
        }
    }

    /// Exact usage of input and output.
    fn usage(input: u64, output: u64) -> Bounds {
        let mut bounds = Bounds::default();
        for (i, v) in [(crate::usage::INPUT, input), (OUTPUT, output)] {
            bounds.exact[i] = Some(v);
            bounds.lower[i] = Some(v);
        }
        bounds
    }

    /// A record of `input` and `output` tokens.
    fn at(tree: bool, (input, output): (u64, u64)) -> Row {
        row(tree, usage(input, output))
    }

    fn node<'a>(run_id: &'a str, parent: Option<&'a str>, missing: bool) -> RunNode<'a> {
        RunNode {
            run_id,
            parent_run_id: parent,
            missing_usage: missing,
        }
    }

    /// Input and output.
    type Pair = (Option<u64>, Option<u64>);

    /// (observed, exact) of input and output.
    fn io(coverage: &Coverage<'_>) -> (Pair, Pair) {
        let t = coverage.totals;
        let i = crate::usage::INPUT;
        ((t.lower[i], t.lower[OUTPUT]), (t.exact[i], t.exact[OUTPUT]))
    }

    fn warned(coverage: &Coverage<'_>, code: &str) -> bool {
        coverage.warnings.iter().any(|w| w.starts_with(code))
    }

    /// Parent `p` and child `c`, with the rows and summaries of each.
    fn family(parent: RunUsage, child: RunUsage) -> Coverage<'static> {
        let runs = [node("p", None, false), node("c", Some("p"), false)];
        cover(&runs, &HashMap::from([("p", parent), ("c", child)]))
    }

    fn of(rows: Vec<Row>) -> RunUsage {
        let mut usage = RunUsage::default();
        for row in rows {
            usage.push(row);
        }
        usage
    }

    #[test]
    fn a_descendant_listed_before_a_parent_cycle_stays_under_its_tree() {
        // a hangs off b. Only c on the b <-> c cycle states tree usage.
        let runs = [
            node("a", Some("b"), false),
            node("b", Some("c"), false),
            node("c", Some("b"), false),
        ];
        let records = HashMap::from([
            ("a", of(vec![at(true, (4, 2))])),
            ("c", of(vec![at(true, (10, 3))])),
        ]);
        let coverage = cover(&runs, &records);
        assert_eq!(coverage.token_runs, ["c"]);
        assert!(coverage.unmeasured_runs.is_empty());
        assert_eq!(io(&coverage), ((Some(10), Some(3)), (None, None)));
        assert!(warned(&coverage, "partial_subtree_coverage"));
    }

    #[test]
    fn a_tree_record_smaller_than_its_children_leaves_the_total_unknown() {
        let coverage = family(of(vec![at(true, (10, 2))]), of(vec![at(false, (15, 3))]));
        assert_eq!(io(&coverage), ((Some(15), Some(3)), (None, None)));
        assert!(warned(&coverage, "partial_subtree_coverage"));
    }

    #[test]
    fn a_tree_record_and_the_records_below_it_are_alternatives() {
        // The parent's own and tree records state 14/5 for its tree; the
        // child states 4/3 and may be any part of it.
        let coverage = family(
            of(vec![at(false, (10, 2)), at(true, (4, 3))]),
            of(vec![at(false, (4, 3))]),
        );
        assert_eq!(io(&coverage), ((Some(14), Some(5)), (None, None)));
        assert!(warned(&coverage, "partial_subtree_coverage"));
        // Without a child, the tree is what the records state.
        let alone = cover(
            &[node("p", None, false)],
            &HashMap::from([("p", of(vec![at(false, (10, 2)), at(true, (4, 3))]))]),
        );
        assert_eq!(io(&alone), ((Some(14), Some(5)), (Some(14), Some(5))));
    }

    #[test]
    fn a_subagent_delta_counts_with_either_side_of_a_subtree_overlap() {
        let mut request = at(true, (2, 1));
        request.scope = Scope::SubagentRequest;
        request.cost = Some(Cost::stated(CostBasisKey::SdkEstimated, 0.25, Some(0.25)));
        let mut summary = at(true, (5, 1));
        summary.cost = Some(Cost::stated(CostBasisKey::SdkEstimated, 0.5, Some(0.5)));
        let mut child = at(false, (1, 2));
        child.cost = Some(Cost::stated(CostBasisKey::SdkEstimated, 0.75, Some(0.75)));

        let empty_child = family(of(vec![request.clone()]), RunUsage::default());
        assert_eq!(empty_child.unmeasured_runs, HashSet::from(["c"]));

        let independent = family(of(vec![request.clone()]), of(vec![child.clone()]));
        assert_eq!(independent.token_runs, ["p", "c"]);
        assert_eq!(io(&independent), ((Some(3), Some(3)), (Some(3), Some(3))));
        assert_eq!(
            independent.cost,
            Some(Cost::stated(CostBasisKey::SdkEstimated, 1.0, Some(1.0)))
        );
        assert!(independent.warnings.is_empty());

        let mixed = family(of(vec![request, summary]), of(vec![child]));
        assert_eq!(mixed.token_runs, ["p"]);
        assert_eq!(io(&mixed), ((Some(7), Some(3)), (None, None)));
        assert_eq!(
            mixed.cost,
            Some(Cost {
                has_unpriced: true,
                ..Cost::stated(CostBasisKey::SdkEstimated, 1.0, None)
            })
        );
        assert!(warned(&mixed, "partial_subtree_coverage"));
    }

    #[test]
    fn a_run_with_missing_records_leaves_its_tree_unknown() {
        let coverage = cover(
            &[node("r", None, true)],
            &HashMap::from([("r", of(vec![at(false, (10, 2))]))]),
        );
        assert_eq!(io(&coverage), ((Some(10), Some(2)), (None, None)));
    }

    /// Random parent and child records: one more record never lowers what
    /// is observed, and no exact value lies below its observed value.
    #[test]
    fn more_evidence_never_lowers_what_is_observed() {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        // (in the child, a tree record, input and output)
        type Piece = (bool, bool, (u64, u64));
        let report = |pieces: &[Piece]| {
            let (mut parent, mut child) = (RunUsage::default(), RunUsage::default());
            for &(in_child, tree, io) in pieces {
                let run = if in_child { &mut child } else { &mut parent };
                run.push(at(tree, io));
            }
            family(parent, child)
        };
        let piece = |next: &mut dyn FnMut(u64) -> u64| -> Piece {
            (next(3) == 0, next(2) == 0, (next(6), next(4)))
        };
        for case in 0..2000 {
            let n = 1 + next(5);
            let mut pieces: Vec<Piece> = (0..n).map(|_| piece(&mut next)).collect();
            let before = io(&report(&pieces));
            pieces.push(piece(&mut next));
            let after = io(&report(&pieces));
            for (b, a) in [(before.0.0, after.0.0), (before.0.1, after.0.1)] {
                assert!(
                    b.unwrap_or(0) <= a.unwrap_or(0),
                    "case {case}: {pieces:?} {before:?} -> {after:?}"
                );
            }
            for (exact, observed) in [(after.1.0, after.0.0), (after.1.1, after.0.1)] {
                assert!(
                    exact.is_none_or(|e| Some(e) >= observed),
                    "case {case}: {pieces:?} {after:?}"
                );
            }
        }
    }

    #[test]
    fn tree_records_add_to_own_records() {
        // A subagent record states output 2 beside an own record that
        // states 3 output with 1 reasoning: they report disjoint usage.
        let mut tree = Bounds::default();
        tree.exact[OUTPUT] = Some(2);
        tree.lower[OUTPUT] = Some(2);
        let mut own = Bounds::default();
        own.exact[OUTPUT] = Some(3);
        own.lower[OUTPUT] = Some(3);
        own.exact[REASONING] = Some(1);
        own.lower[REASONING] = Some(1);
        let mut usage = RunUsage::default();
        usage.push(row(true, tree));
        usage.push(row(false, own));
        let runs = [RunNode {
            run_id: "r",
            parent_run_id: None,
            missing_usage: false,
        }];
        let coverage = cover(&runs, &HashMap::from([("r", usage)]));
        assert_eq!(coverage.totals.exact[OUTPUT], Some(5));
        assert!(coverage.warnings.is_empty(), "{:?}", coverage.warnings);
    }

    /// Readings never lower what the API durations prove: random Run
    /// forests, streams and amounts, each reading added to all the others.
    #[test]
    fn an_api_reading_never_lowers_what_the_others_prove() {
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        let none = HashSet::new();
        for _ in 0..2000 {
            let runs = 2 + next(5) as usize;
            let ids: Vec<String> = (0..runs).map(|i| format!("r{i}")).collect();
            let order: Vec<&str> = ids.iter().map(String::as_str).collect();
            let mut children: HashMap<&str, Vec<&str>> = HashMap::new();
            for i in 1..runs {
                if next(3) > 0 {
                    let parent = next(i as u64) as usize;
                    children.entry(order[parent]).or_default().push(order[i]);
                }
            }
            let count = 1 + next(6) as usize;
            let readings: Vec<(usize, String, u64, bool)> = (0..count)
                .map(|_| {
                    let run = next(runs as u64) as usize;
                    let stream = format!("s{}", next(3));
                    (run, stream, next(20), next(4) > 0)
                })
                .collect();
            let usage_of = |n: usize| {
                let mut usage: HashMap<&str, RunUsage> = HashMap::new();
                for (k, (run, stream, ms, tree)) in readings[..n].iter().enumerate() {
                    usage.entry(order[*run]).or_default().api.push((
                        ApiReading {
                            stream: Some(stream.clone()),
                            unit: format!("u{k}"),
                            ms: *ms,
                        },
                        *tree,
                    ));
                }
                usage
            };
            let lo = |n: usize| {
                api_duration(&order, &children, &usage_of(n), &none)
                    .0
                    .map_or(0, |d| d.lo)
            };
            for n in 1..count {
                assert!(lo(n + 1) >= lo(n), "{readings:?} {children:?}");
            }
        }
    }

    /// A Run tree holding API readings in some Runs: each `(index, ms)`.
    fn api_runs<'a>(ids: &'a [String], readings: &[(usize, u64)]) -> HashMap<&'a str, RunUsage> {
        let mut usage: HashMap<&str, RunUsage> = HashMap::new();
        for &(index, ms) in readings {
            usage.entry(ids[index].as_str()).or_default().api.push((
                ApiReading {
                    stream: Some(format!("s{index}")),
                    unit: format!("u{index}"),
                    ms,
                },
                true,
            ));
        }
        usage
    }

    #[test]
    fn api_durations_of_deep_and_wide_trees_take_linear_time() {
        let n = 50_000;
        let ids: Vec<String> = (0..n).map(|i| format!("r{i}")).collect();
        let none = HashSet::new();
        // A chain, with one reading at its leaf and none at all.
        let order: Vec<&str> = ids.iter().map(String::as_str).collect();
        let chain: HashMap<&str, Vec<&str>> =
            order.windows(2).map(|w| (w[0], vec![w[1]])).collect();
        let usage = api_runs(&ids, &[(n - 1, 17)]);
        let found = api_duration(&order, &chain, &usage, &none).0.unwrap();
        assert_eq!((found.lo, found.exact), (17, Some(17)));
        assert_eq!(api_duration(&order, &chain, &HashMap::new(), &none).0, None);
        // A reading over the leaf covers it.
        let usage = api_runs(&ids, &[(0, 5), (n - 1, 17)]);
        let found = api_duration(&order, &chain, &usage, &none).0.unwrap();
        assert_eq!((found.lo, found.exact), (17, None));
        // A wide tree: a root over every other Run, each with a reading.
        let wide: HashMap<&str, Vec<&str>> = HashMap::from([(order[0], order[1..].to_vec())]);
        let readings: Vec<(usize, u64)> = (1..n).map(|i| (i, 1)).collect();
        let usage = api_runs(&ids, &readings);
        let found = api_duration(&order, &wide, &usage, &none).0.unwrap();
        assert_eq!((found.lo, found.exact), (n as u64 - 1, Some(n as u64 - 1)));
    }

    #[test]
    fn mixed_cost_bases_stay_strictly_isolated_across_runs() {
        let mut sdk_row = at(false, (100, 20));
        sdk_row.cost = Some(Cost::stated(CostBasisKey::SdkEstimated, 0.12, Some(0.12)));

        let mut recomputed_row = at(false, (200, 40));
        recomputed_row.cost = Some(Cost::recomputed(
            "2026-12-18".to_owned(),
            PricelistModelRef {
                canonical_model: "anthropic/claude-opus-5-5".to_owned(),
                effective_date: "2026-12-03".to_owned(),
                checked_at: "2026-12-18".to_owned(),
                tier: "standard_5m_cache".to_owned(),
                source: "https://platform.claude.com/docs/en/about-claude/pricing".to_owned(),
                notes: None,
            },
            0.05,
            Some(0.05),
        ));

        let coverage = family(of(vec![sdk_row]), of(vec![recomputed_row]));
        let cost = coverage.cost.expect("mixed cost");
        assert_eq!(cost.basis(), Some(ReportedCostBasis::Mixed));
        assert_eq!(cost.scalar(), None);

        let evidence = cost.to_evidence(agent_run_registry::pricelist().ok());
        assert_eq!(evidence.cost_basis, Some(ReportedCostBasis::Mixed));
        assert_eq!(evidence.estimated_cost_usd, None);
        assert_eq!(evidence.observed_estimated_cost_usd, None);
        assert_eq!(
            evidence.cost_by_basis.get(&CostBasisKey::SdkEstimated),
            Some(&BasisCost {
                estimated_cost_usd: Some(0.12),
                observed_estimated_cost_usd: Some(0.12),
            })
        );
        assert_eq!(
            evidence
                .cost_by_basis
                .get(&CostBasisKey::PricelistRecomputed),
            Some(&BasisCost {
                estimated_cost_usd: Some(0.05),
                observed_estimated_cost_usd: Some(0.05),
            })
        );
    }

    #[test]
    fn unpriced_row_withdraws_exactness_for_other_rows() {
        let mut sdk_row = at(false, (100, 20));
        sdk_row.cost = Some(Cost::stated(CostBasisKey::SdkEstimated, 0.12, Some(0.12)));
        let mut unpriced_row = at(false, (50, 10));
        unpriced_row.cost = Some(Cost::UNPRICED);

        let coverage = family(of(vec![sdk_row]), of(vec![unpriced_row]));
        let evidence = coverage.cost.unwrap().to_evidence(None);
        assert_eq!(evidence.cost_basis, Some(ReportedCostBasis::SdkEstimated));
        assert_eq!(evidence.estimated_cost_usd, None);
        assert_eq!(evidence.observed_estimated_cost_usd, Some(0.12));
    }
}
