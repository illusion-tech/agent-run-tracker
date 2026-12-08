//! Report coverage: how the usage records of a Task add up.
//!
//! Each Run states usage of two kinds. Its own usage comes from `run_self`
//! records. Its tree usage comes from `run_tree` records together with its
//! `run_self` records, which report disjoint usage. A tree record may
//! cover some descendants and miss others, so the two kinds are
//! alternatives, not parts. A usage summary on `run_ended` is one more
//! alternative.
//!
//! Coverage proves an exact value only where it holds whatever the records
//! describe; it never compares the times of records. When several
//! descriptions may describe the same usage, they are **alternatives**: the
//! observed value is, per field, the largest lower bound among them, which
//! every legal interpretation exceeds, and the complete value is known only
//! when one description is complete on its own:
//!
//! - **Runs.** Without tree records, a Run is its own usage plus its
//!   children. With tree records and no usage recorded below it, it is its
//!   tree usage. With usage recorded below, the two are alternatives, with
//!   `partial_subtree_coverage`.
//! - **Run summaries.** A `run_self` summary stands for the own usage of
//!   the Run, a `run_tree` summary for its whole tree when no usage is
//!   recorded below; otherwise it is one more alternative, with
//!   `run_summary_unresolved`.
//! - Every Run is checked against the constraints that hold for every
//!   source ([`Semantics::ANY`]): an exact value below a proven lower bound
//!   is withdrawn, with `coverage_bounds_conflict`.
//!
//! Tokens and cost follow the same rules, each by its own evidence; API
//! durations are added per upstream stream over the whole Task
//! ([`api_duration`]). Every field is decided on its own.

use std::collections::{BTreeMap, HashMap, HashSet};

use crate::usage::{Bounds, Semantics};

/// An estimated cost in USD: at least `lo`, and `exact` when the evidence
/// proves the complete estimate. `priced` says whether any record states a
/// cost at all: usage without a cost makes the estimate incomplete, and a
/// report without any stated cost has no cost.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Cost {
    pub lo: f64,
    pub exact: Option<f64>,
    pub priced: bool,
}

impl Cost {
    /// A stated cost.
    pub fn stated(lo: f64, exact: Option<f64>) -> Self {
        Self {
            lo,
            exact,
            priced: true,
        }
    }

    /// Usage whose cost no record states: at least zero, never complete.
    pub const UNPRICED: Self = Self {
        lo: 0.0,
        exact: None,
        priced: false,
    };
}

/// A measure that Runs add up: token bounds or a cost.
trait Measure: Copy {
    fn plus(&self, other: &Self) -> Self;
    /// Keep the exact value of `self`; raise its lower bound to `other`'s.
    fn at_least(self, other: &Self) -> Self;
    fn unknown(self) -> Self;
    fn has_exact(&self) -> bool;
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
}

impl Measure for Cost {
    fn plus(&self, other: &Self) -> Self {
        Self {
            lo: self.lo + other.lo,
            exact: self.exact.zip(other.exact).map(|(a, b)| a + b),
            priced: self.priced || other.priced,
        }
    }
    fn at_least(self, other: &Self) -> Self {
        Self {
            lo: self.lo.max(other.lo),
            priced: self.priced || other.priced,
            ..self
        }
    }
    fn unknown(self) -> Self {
        Self {
            exact: None,
            ..self
        }
    }
    fn has_exact(&self) -> bool {
        self.exact.is_some()
    }
}

/// Withdraw an exact cost below its proven lower bound. Returns whether it
/// was withdrawn.
fn withdraw_cost(cost: &mut Cost) -> bool {
    if cost
        .exact
        .is_some_and(|exact| exact < cost.lo - 1e-9 * cost.lo.max(1.0))
    {
        cost.exact = None;
        return true;
    }
    false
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

/// One projected row, as coverage reads it.
#[derive(Clone, Debug)]
pub(crate) struct Row {
    pub tree: bool,
    /// `None` when the row is no evidence about tokens.
    pub usage: Option<Bounds>,
    /// `None` when the row has no cost to state.
    pub cost: Option<Cost>,
    pub api: Option<ApiReading>,
    /// When the record is known to have ended by; `None` when nothing
    /// bounds its end from above.
    pub ended_at_ms: Option<i64>,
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
        self.cost = add(self.cost, cost);
    }

    /// The tokens the records state; `None` without token evidence.
    fn tokens(&self) -> Option<Bounds> {
        self.usage.iter().fold(None, |acc, b| add(acc, Some(*b)))
    }

    fn cost(&self) -> Option<Cost> {
        self.cost.map(|mut cost| {
            cost.lo += chained(&self.shares);
            if let Some(exact) = cost.exact {
                cost.lo = cost.lo.min(exact);
            }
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

/// A usage summary on `run_ended`.
#[derive(Clone, Copy)]
struct RunSummary {
    usage: Bounds,
    tree: bool,
    at: Option<i64>,
}

/// The usage records of one Run.
#[derive(Default)]
pub(crate) struct RunUsage {
    /// `run_self` records.
    own: Records,
    /// `run_tree` records, which report usage disjoint from the `run_self`
    /// records of the same Run.
    tree: Records,
    summary: Option<RunSummary>,
    api: Vec<(ApiReading, bool)>,
    /// When the own records with usage happened.
    own_times: Times,
    /// When any record of the Run with usage happened.
    all_times: Times,
}

/// When some records ended, as far as they say: the latest time by which
/// each one is known to have ended, and whether any leaves its end open.
#[derive(Default)]
struct Times {
    latest: Option<i64>,
    untimed: bool,
}

impl Times {
    fn note(&mut self, at: Option<i64>) {
        match at {
            Some(at) => self.latest = self.latest.max(Some(at)),
            None => self.untimed = true,
        }
    }

    /// Whether some of the records may have happened after `at`: one ended
    /// only by a later time, or one leaves its end open, however early it
    /// started.
    fn may_follow(&self, at: Option<i64>) -> bool {
        self.untimed
            || match (self.latest, at) {
                (Some(latest), Some(at)) => latest > at,
                (Some(_), None) => true,
                (None, _) => false,
            }
    }
}

/// One measure of one Run as its records state it.
struct Described<M> {
    own: Option<M>,
    /// `None` when no record states the tree.
    tree: Option<M>,
}

impl RunUsage {
    /// Record one projected row.
    pub fn push(&mut self, mut row: Row) {
        if let Some(api) = row.api.take() {
            self.api.push((api, row.tree));
        }
        if row.usage.is_some() {
            self.all_times.note(row.ended_at_ms);
            if !row.tree {
                self.own_times.note(row.ended_at_ms);
            }
        }
        let records = if row.tree {
            &mut self.tree
        } else {
            &mut self.own
        };
        records.push(row.usage, row.cost);
        records.shares.extend(row.cost_share);
    }

    /// The usage summary of the Run, as of its end.
    pub fn summarize(&mut self, usage: Bounds, describes_tree: bool, ended_at_ms: Option<i64>) {
        self.summary = Some(RunSummary {
            usage,
            tree: describes_tree,
            at: ended_at_ms,
        });
    }

    /// Whether the Run has evidence about tokens.
    fn has_usage(&self) -> bool {
        let described = self.describe(TOKENS);
        described.own.is_some() || described.tree.is_some() || self.summary.is_some()
    }

    /// Whether the Run states the tokens of its tree.
    fn covers_tree(&self) -> bool {
        self.describe(TOKENS).tree.is_some() || self.summary.is_some_and(|s| s.tree)
    }

    /// One measure of the Run: its own usage, and its tree usage when some
    /// record states it.
    fn describe<M: Measure>(&self, view: View<M>) -> Described<M> {
        let own = (view.of)(&self.own);
        let tree_records = (view.of)(&self.tree);
        Described {
            own,
            tree: tree_records.map(|tree| add(own, Some(tree)).unwrap_or(tree)),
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
    /// The estimated cost; `None` when no record states a cost.
    pub cost: Option<Cost>,
    pub api: Option<ApiDuration>,
    pub warnings: Vec<String>,
}

/// The value of one Run tree; `None` where no record states the measure.
struct Subtree {
    tokens: Option<Bounds>,
    cost: Option<Cost>,
}

fn unresolved_summary(id: &str) -> String {
    format!(
        "run_summary_unresolved: run `{id}` 的结束汇总与其记录可能描述同一用量，不能确定的字段完整值未知，观测值取各种描述中最大的下界"
    )
}

/// Weigh the descriptions of one measure of a Run: its own usage plus its
/// children, and its tree usage. Without tree records the first stands;
/// with tree records and nothing recorded below, the tree usage; with
/// both, they are alternatives.
fn weigh<M: Measure>(
    id: &str,
    own: Option<M>,
    tree: Option<M>,
    children: Option<M>,
    warnings: &mut Vec<String>,
) -> Option<M> {
    let own_and_children = add(own, children);
    let Some(tree) = tree else {
        return own_and_children;
    };
    let value = own_and_children.map_or(tree, |a| tree.at_least(&a));
    if children.is_none() {
        return Some(value);
    }
    if value.has_exact() || own_and_children.is_some_and(|a| a.has_exact()) {
        warnings.push(format!(
            "partial_subtree_coverage: run `{id}` 的 run_tree 记录可能覆盖后代记录的任意部分，完整值未知，观测值取两者中较大的下界"
        ));
    }
    Some(value.unknown())
}

/// Add up the usage of the Runs of a Task.
pub(crate) fn cover<'a>(runs: &[RunNode<'a>], usage: &HashMap<&'a str, RunUsage>) -> Coverage<'a> {
    let ids: HashSet<&str> = runs.iter().map(|r| r.run_id).collect();
    let mut children_of: HashMap<&str, Vec<&str>> = HashMap::new();
    for run in runs {
        if let Some(parent) = run.parent_run_id.filter(|p| ids.contains(p)) {
            children_of.entry(parent).or_default().push(run.run_id);
        }
    }
    // A forest in breadth-first order: parents before children. A Run on a
    // parent cycle starts a tree of its own, so every Run appears once.
    let starts = runs
        .iter()
        .filter(|r| r.parent_run_id.is_none_or(|p| !ids.contains(p)))
        .chain(runs.iter())
        .map(|r| r.run_id);
    let mut visited: HashSet<&str> = HashSet::new();
    let mut roots = Vec::new();
    let mut order = Vec::new();
    let mut tree_children: HashMap<&str, Vec<&str>> = HashMap::new();
    for start in starts {
        if !visited.insert(start) {
            continue;
        }
        roots.push(start);
        let mut queue = std::collections::VecDeque::from([start]);
        while let Some(id) = queue.pop_front() {
            order.push(id);
            for &child in children_of.get(id).into_iter().flatten() {
                if visited.insert(child) {
                    tree_children.entry(id).or_default().push(child);
                    queue.push_back(child);
                }
            }
        }
    }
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
    for &id in order.iter().rev() {
        let records = usage_of(id);
        let children = tree_children.get(id).map_or(&[][..], Vec::as_slice);
        let child_tokens = children
            .iter()
            .fold(None, |acc, c| add(acc, subtree[c].tokens));
        let child_cost = children
            .iter()
            .fold(None, |acc, c| add(acc, subtree[c].cost));

        let tokens = records.describe(TOKENS);
        // A `run_self` summary states the own usage of the Run as of its
        // end: an own record that may have happened later may lie outside
        // it.
        let mut own = tokens.own;
        if let Some(summary) = records.summary.filter(|s| !s.tree) {
            let mut stated = own.map_or(summary.usage, |o| summary.usage.at_least(&o));
            if records.own_times.may_follow(summary.at) {
                stated = stated.unknown();
                warnings.push(unresolved_summary(id));
            }
            own = Some(stated);
        }
        let mut value = weigh(id, own, tokens.tree, child_tokens, &mut warnings);
        // A `run_tree` summary states the whole tree as of the end of the
        // Run: usage recorded below, or a record of the Run that may have
        // happened later, may outlast it.
        if let Some(summary) = records.summary.filter(|s| s.tree) {
            let mut stated = value.map_or(summary.usage, |v| summary.usage.at_least(&v));
            if child_tokens.is_some() || records.all_times.may_follow(summary.at) {
                stated = stated.unknown();
                warnings.push(unresolved_summary(id));
            }
            value = Some(stated);
        }

        let cost = records.describe(COST);
        let mut cost = weigh(id, cost.own, cost.tree, child_cost, &mut Vec::new());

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
    for &id in &order {
        let records = usage_of(id);
        if !covered.contains(id) && records.has_usage() {
            token_runs.push(id);
        }
        if covered.contains(id) || records.covers_tree() {
            covered.extend(tree_children.get(id).into_iter().flatten().copied());
        }
    }

    let tokens = roots
        .iter()
        .fold(None, |acc, r| add(acc, subtree[r].tokens));
    let cost = roots.iter().fold(None, |acc, r| add(acc, subtree[r].cost));

    let (api, truncated) = api_duration(&order, &tree_children, usage, &missing);
    if truncated {
        warnings.push(
            "coverage_choice_truncated: API 耗时的可选计法过多，只比较了其中一部分，观测值可能低于证据能证明的值，完整值未知".to_owned(),
        );
    }
    Coverage {
        totals: tokens.unwrap_or_default(),
        token_runs,
        cost: cost.filter(|c| c.priced),
        api,
        warnings,
    }
}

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
            })
            .collect();
        let started = std::time::Instant::now();
        let kept = chained(&shares);
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        assert!((kept - (n - 1) as f64 / 1e9).abs() < 1e-12, "{kept}");
    }

    fn row(tree: bool, usage: Bounds) -> Row {
        Row {
            tree,
            usage: Some(usage),
            cost: None,
            api: None,
            ended_at_ms: None,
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

    /// A record that ended at `at`.
    fn at(tree: bool, (input, output): (u64, u64), at: Option<i64>) -> Row {
        Row {
            ended_at_ms: at,
            ..row(tree, usage(input, output))
        }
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
    fn a_tree_record_smaller_than_its_children_leaves_the_total_unknown() {
        let coverage = family(
            of(vec![at(true, (10, 2), Some(2000))]),
            of(vec![at(false, (15, 3), Some(1000))]),
        );
        assert_eq!(io(&coverage), ((Some(15), Some(3)), (None, None)));
        assert!(warned(&coverage, "partial_subtree_coverage"));
    }

    #[test]
    fn a_tree_record_and_the_records_below_it_are_alternatives() {
        // The parent's own and tree records state 14/5 for its tree; the
        // child states 4/3 and may be any part of it, whatever the times.
        for child_ended in [1500, 2500] {
            let coverage = family(
                of(vec![
                    at(false, (10, 2), Some(1000)),
                    at(true, (4, 3), Some(2000)),
                ]),
                of(vec![at(false, (4, 3), Some(child_ended))]),
            );
            assert_eq!(io(&coverage), ((Some(14), Some(5)), (None, None)));
            assert!(warned(&coverage, "partial_subtree_coverage"));
        }
        // Without a child, the tree is what the records state.
        let alone = cover(
            &[node("p", None, false)],
            &HashMap::from([(
                "p",
                of(vec![
                    at(false, (10, 2), Some(1000)),
                    at(true, (4, 3), Some(2000)),
                ]),
            )]),
        );
        assert_eq!(io(&alone), ((Some(14), Some(5)), (Some(14), Some(5))));
    }

    #[test]
    fn a_run_summary_states_usage_as_of_the_end_of_its_run() {
        // A tree summary of the parent and a child that may be inside it.
        let mut parent = RunUsage::default();
        parent.summarize(usage(10, 2), true, Some(3000));
        let coverage = family(parent, of(vec![at(false, (10, 2), Some(2000))]));
        assert_eq!(io(&coverage), ((Some(10), Some(2)), (None, None)));
        // A run_self summary stands for the records of its Run that ended
        // before it.
        let mut own = of(vec![at(false, (4, 1), Some(2000))]);
        own.summarize(usage(10, 2), false, Some(3000));
        let coverage = cover(&[node("c", None, false)], &HashMap::from([("c", own)]));
        assert_eq!(io(&coverage), ((Some(10), Some(2)), (Some(10), Some(2))));
        // A record that ended later, or whose end is unknown, may lie
        // outside it.
        for end in [Some(4000), None] {
            let mut late = of(vec![at(false, (4, 1), end)]);
            late.summarize(usage(10, 2), false, Some(3000));
            let coverage = cover(&[node("c", None, false)], &HashMap::from([("c", late)]));
            assert_eq!(
                io(&coverage),
                ((Some(10), Some(2)), (None, None)),
                "{end:?}"
            );
            assert!(warned(&coverage, "run_summary_unresolved"), "{end:?}");
        }
    }

    #[test]
    fn records_that_state_more_than_a_summary_contradict_it() {
        let mut usage_of_run = of(vec![at(false, (10, 2), Some(4000))]);
        usage_of_run.summarize(usage(7, 2), false, Some(5000));
        let coverage = cover(
            &[node("r", None, false)],
            &HashMap::from([("r", usage_of_run)]),
        );
        // Input contradicts; output agrees.
        assert_eq!(io(&coverage), ((Some(10), Some(2)), (None, Some(2))));
        assert!(warned(&coverage, "coverage_bounds_conflict"));
    }

    #[test]
    fn a_run_with_missing_records_leaves_its_tree_unknown() {
        let coverage = cover(
            &[node("r", None, true)],
            &HashMap::from([("r", of(vec![at(false, (10, 2), Some(1))]))]),
        );
        assert_eq!(io(&coverage), ((Some(10), Some(2)), (None, None)));
    }

    /// Random parent and child records and summaries: one more piece of
    /// evidence never lowers what is observed, and no exact value lies
    /// below its observed value.
    #[test]
    fn more_evidence_never_lowers_what_is_observed() {
        let mut seed: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        #[derive(Clone, Debug)]
        enum Piece {
            Record(bool, bool, (u64, u64), Option<i64>),
            Summary(bool, bool, (u64, u64), i64),
        }
        let report = |pieces: &[Piece]| {
            let (mut parent, mut child) = (RunUsage::default(), RunUsage::default());
            for piece in pieces {
                match piece {
                    Piece::Record(in_child, tree, io, end) => {
                        let run = if *in_child { &mut child } else { &mut parent };
                        run.push(at(*tree, *io, *end));
                    }
                    Piece::Summary(in_child, tree, (i, o), end) => {
                        let run = if *in_child { &mut child } else { &mut parent };
                        run.summarize(usage(*i, *o), *tree, Some(*end));
                    }
                }
            }
            family(parent, child)
        };
        let piece = |next: &mut dyn FnMut(u64) -> u64| {
            let end = 1 + 100 * next(6) as i64;
            if next(5) == 0 {
                Piece::Summary(next(2) == 0, next(2) == 0, (next(6), next(4)), end)
            } else {
                let at = (next(4) > 0).then_some(end);
                Piece::Record(next(3) == 0, next(2) == 0, (next(6), next(4)), at)
            }
        };
        for case in 0..2000 {
            let n = 1 + next(5);
            let mut pieces: Vec<Piece> = (0..n).map(|_| piece(&mut next)).collect();
            // A Run holds one summary at most.
            let mut seen = [false; 2];
            pieces.retain(|p| match p {
                Piece::Summary(c, ..) => !std::mem::replace(&mut seen[usize::from(*c)], true),
                Piece::Record(..) => true,
            });
            let before = io(&report(&pieces));
            let extra = piece(&mut next);
            if matches!(extra, Piece::Record(..)) {
                pieces.push(extra.clone());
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
}
