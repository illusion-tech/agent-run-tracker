//! Report coverage: how the usage records of a Task add up.
//!
//! Each Run states usage of two kinds. Its own usage comes from `run_self`
//! records. Its tree usage comes from `run_tree` records together with the
//! `run_self` records that they do not already summarize. A tree record may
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
//! - **Sessions.** For a source whose tree records summarize the own
//!   records of the same anchor, a session with only own records or only
//!   tree records is what they state; a session with both is unresolved,
//!   with `session_summary_unresolved`. Sessions are disjoint and add up.
//!   Records without an anchor may belong to any session, so beside a
//!   record of the other kind only bounds that hold however they are placed
//!   remain.
//! - **Stream summaries.** The facts of one Claude Code `result` describe
//!   one unit: its turn usage is its own usage, its top-level messages prove
//!   a lower bound of it field by field, and the messages of its subagents,
//!   which the turn does not count, prove only a lower bound of the whole
//!   unit.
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

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use crate::identity::TreeRecords;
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
    /// Evidence that proves nothing: at least zero, never complete.
    fn evidence() -> Self;
    fn plus(&self, other: &Self) -> Self;
    /// Keep the exact value of `self`; raise its lower bound to `other`'s.
    fn at_least(self, other: &Self) -> Self;
    fn unknown(self) -> Self;
    fn has_exact(&self) -> bool;
}

impl Measure for Bounds {
    fn evidence() -> Self {
        Bounds::default()
    }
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
    fn evidence() -> Self {
        Cost::stated(0.0, None)
    }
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

/// What a projected row is to coverage.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// A request, a counter share or a summary of a source without stream
    /// summary facts: own or tree usage by its scope.
    Record,
    /// The facts of a Claude Code stream summary.
    Turn,
    Message,
    /// The times of a unit, or anything else that states no usage.
    Facts,
}

/// One API duration that a summary states: the stream it belongs to (its
/// source and anchor, unknown without an anchor), the unit that states it,
/// and the amount.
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
    pub source: String,
    pub anchor: Option<String>,
    /// The observation unit of a stream summary fact; any other row is a
    /// unit of its own.
    pub unit: String,
    pub part: Part,
    pub tree: bool,
    /// `None` when the row is no evidence about tokens.
    pub usage: Option<Bounds>,
    /// `None` when the row has no cost to state.
    pub cost: Option<Cost>,
    pub api: Option<ApiReading>,
    /// When the record is known to have ended by; `None` when nothing
    /// bounds its end from above.
    pub ended_at_ms: Option<i64>,
    /// The upstream message a message fact of a stream summary describes.
    pub message: Option<String>,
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

/// The facts of one stream summary unit.
#[derive(Clone, Default)]
struct UnitFacts {
    turn: Records,
    top_messages: Records,
    sub_messages: Records,
}

/// One upstream message from all its copies: each copy proves what it
/// discloses, field by field, closed under the semantics of its source.
fn merge(source: &str, rows: Vec<Row>) -> Row {
    let mut rows = rows.into_iter();
    let mut merged = rows.next().expect("a message has a copy");
    for row in rows {
        merged.usage = match (merged.usage, row.usage) {
            (Some(a), Some(b)) => Some(a.at_least(&b).close(Semantics::of(source)).0),
            (a, b) => a.or(b),
        };
        merged.cost = match (merged.cost, row.cost) {
            (Some(a), Some(b)) => Some(Measure::at_least(a, &b)),
            (a, b) => a.or(b),
        };
        merged.tree &= row.tree;
        if merged.cost_share.is_none() {
            merged.cost_share = row.cost_share;
        }
    }
    merged
}

/// The sum of the proven lower bounds of all fields.
fn floor_sum(bounds: Option<Bounds>) -> u64 {
    bounds.map_or(0, |b| b.lower.iter().flatten().sum())
}

impl UnitFacts {
    /// Record a message fact of the unit.
    fn message(&mut self, row: &Row) {
        let records = if row.tree {
            &mut self.sub_messages
        } else {
            &mut self.top_messages
        };
        records.push(row.usage, row.cost);
        records.shares.extend(row.cost_share.clone());
    }

    /// The own usage of the unit: its turn, or what its top-level messages
    /// prove of it.
    fn own<M: Measure>(&self, view: View<M>) -> Option<M> {
        let messages = (view.of)(&self.top_messages);
        match ((view.of)(&self.turn), messages) {
            (Some(turn), messages) => Some(messages.map_or(turn, |m| turn.at_least(&m))),
            (None, Some(messages)) => Some(messages.unknown()),
            (None, None) => None,
        }
    }

    /// The usage of the whole unit, when it states more than its own. The
    /// turn leaves out subagents, and the messages they streamed may miss
    /// some of their usage, so they prove only that the unit used more than
    /// its own usage.
    fn whole<M: Measure>(&self, view: View<M>) -> Option<M> {
        let sub = (view.of)(&self.sub_messages)?;
        let beside = self.own(view).map_or(sub, |own| own.plus(&sub));
        let messages = (view.of)(&self.top_messages).map_or(sub, |top| top.plus(&sub));
        Some(beside.at_least(&messages).unknown())
    }
}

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
    /// `run_self` records of sources whose tree records are disjoint.
    own: Records,
    /// `run_tree` records of sources whose tree records are disjoint.
    tree: Records,
    /// Records of sources whose tree records summarize the `run_self`
    /// records of the same anchor: `(own, tree)` per `(source, anchor)`.
    summarized: BTreeMap<(String, Option<String>), (Records, Records)>,
    /// Stream summary units, per `(source, unit)`.
    units: BTreeMap<(String, String), UnitFacts>,
    /// Message facts per upstream message, until [`RunUsage::settle`] gives
    /// each message to one unit.
    messages: BTreeMap<(String, String), Vec<Row>>,
    summary: Option<RunSummary>,
    api: Vec<(ApiReading, bool)>,
    /// Stream summary units, by unit, and whether one of their rows states
    /// the API duration: a unit that states none leaves the API duration
    /// of the Task incomplete, whereas an explicit zero does not.
    api_units: BTreeMap<String, bool>,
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
    warnings: Vec<String>,
}

impl RunUsage {
    /// Record one projected row.
    pub fn push(&mut self, mut row: Row) {
        let states_api = row.api.is_some();
        if row.part != Part::Record {
            *self.api_units.entry(row.unit.clone()).or_default() |= states_api;
        }
        if let Some(api) = row.api.take() {
            self.api.push((api, row.tree));
        }
        if row.usage.is_some() {
            self.all_times.note(row.ended_at_ms);
            if !row.tree {
                self.own_times.note(row.ended_at_ms);
            }
        }
        match row.part {
            Part::Facts => {}
            Part::Message if row.message.is_some() => {
                self.units
                    .entry((row.source.clone(), row.unit.clone()))
                    .or_default();
                let message = row.message.clone().unwrap_or_default();
                self.messages
                    .entry((row.source.clone(), message))
                    .or_default()
                    .push(row);
            }
            Part::Turn | Part::Message => {
                let unit = self.units.entry((row.source, row.unit)).or_default();
                let records = match (row.part, row.tree) {
                    (Part::Turn, _) => &mut unit.turn,
                    (_, false) => &mut unit.top_messages,
                    (_, true) => &mut unit.sub_messages,
                };
                records.push(row.usage, row.cost);
                records.shares.extend(row.cost_share);
            }
            Part::Record => {
                let records = match TreeRecords::of(&row.source) {
                    TreeRecords::Disjoint if row.tree => &mut self.tree,
                    TreeRecords::Disjoint => &mut self.own,
                    TreeRecords::Summary => {
                        let (own, tree) =
                            self.summarized.entry((row.source, row.anchor)).or_default();
                        if row.tree { tree } else { own }
                    }
                };
                records.push(row.usage, row.cost);
                records.shares.extend(row.cost_share);
            }
        }
    }

    /// Give each upstream message to one unit. Copies of a stream may tell
    /// different units that a message was theirs, as when a copy misses the
    /// summary that ended its turn; the message is still one usage. It goes
    /// to the unit where it raises the proven usage least: one whose turn
    /// already counts it, if any.
    pub fn settle(&mut self) {
        let messages = std::mem::take(&mut self.messages);
        for ((source, _), rows) in messages {
            let units: BTreeSet<String> = rows.iter().map(|row| row.unit.clone()).collect();
            let mut row = merge(&source, rows);
            if units.len() > 1 {
                let raise = |unit: &UnitFacts| {
                    let value =
                        |u: &UnitFacts| floor_sum(u.whole(TOKENS).or_else(|| u.own(TOKENS)));
                    let mut with = unit.clone();
                    with.message(&row);
                    value(&with).saturating_sub(value(unit))
                };
                if let Some(chosen) = units.iter().min_by_key(|unit| {
                    self.units
                        .get(&(source.clone(), (*unit).clone()))
                        .map_or(0, raise)
                }) {
                    row.unit.clone_from(chosen);
                }
            }
            self.place(&source, row);
        }
    }

    fn place(&mut self, source: &str, row: Row) {
        self.units
            .entry((source.to_owned(), row.unit.clone()))
            .or_default()
            .message(&row);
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
        let described = self.describe(TOKENS, "");
        described.own.is_some() || described.tree.is_some() || self.summary.is_some()
    }

    /// Whether the Run states the tokens of its tree.
    fn covers_tree(&self) -> bool {
        self.describe(TOKENS, "").tree.is_some() || self.summary.is_some_and(|s| s.tree)
    }

    /// One measure of the Run: its own usage, and its tree usage when some
    /// record states it.
    fn describe<M: Measure>(&self, view: View<M>, id: &str) -> Described<M> {
        let mut warnings = Vec::new();
        let own_disjoint = (view.of)(&self.own);
        let tree_disjoint = (view.of)(&self.tree);
        let mut own = own_disjoint;
        let mut tree_described = tree_disjoint.is_some();
        let mut tree = add(own_disjoint, tree_disjoint);
        let sources: BTreeSet<&str> = self.summarized.keys().map(|(s, _)| s.as_str()).collect();
        for source in sources {
            let (sessions_own, value, any_tree, unresolved) = self.source_usage(view, source);
            if unresolved {
                warnings.push(format!(
                    "session_summary_unresolved: run `{id}` 中来源 `{source}` 的会话汇总与自身记录可能描述同一用量，完整值未知，观测值取各种描述中最大的下界"
                ));
            }
            own = add(own, sessions_own);
            tree = add(tree, value);
            tree_described |= any_tree;
        }
        for unit in self.units.values() {
            let unit_own = unit.own(view);
            own = add(own, unit_own);
            match unit.whole(view) {
                Some(whole) => {
                    tree_described = true;
                    tree = add(tree, Some(whole));
                }
                None => tree = add(tree, unit_own),
            }
        }
        Described {
            own,
            tree: tree_described.then_some(tree).flatten(),
            warnings,
        }
    }

    /// One measure of one source whose tree records summarize the
    /// `run_self` records of the same anchor: the own records, the value of
    /// the sessions, whether any tree record states the measure, and
    /// whether some session is unresolved.
    fn source_usage<M: Measure>(
        &self,
        view: View<M>,
        source: &str,
    ) -> (Option<M>, Option<M>, bool, bool) {
        let groups: Vec<(&Option<String>, Option<M>, Option<M>)> = self
            .summarized
            .iter()
            .filter(|((s, _), _)| s == source)
            .map(|((_, anchor), (own, tree))| (anchor, (view.of)(own), (view.of)(tree)))
            .collect();
        let mut unresolved = false;
        let mut sum = None;
        let mut anchored = None;
        let mut own_all = None;
        let mut tree_all = None;
        for &(anchor, own, tree) in &groups {
            own_all = add(own_all, own);
            tree_all = add(tree_all, tree);
            let value = match (own, tree) {
                (own, None) => own,
                (None, tree) => tree,
                // A summary of a session may include any of its own
                // records, or none.
                (Some(own), Some(tree)) => {
                    unresolved = true;
                    Some(tree.at_least(&own).unknown())
                }
            };
            if anchor.is_some() {
                anchored = add(anchored, value);
            }
            sum = add(sum, value);
        }
        let unplaced_own = groups
            .iter()
            .any(|(a, own, _)| a.is_none() && own.is_some());
        let unplaced_tree = groups
            .iter()
            .any(|(a, _, tree)| a.is_none() && tree.is_some());
        if (unplaced_own && tree_all.is_some()) || (unplaced_tree && own_all.is_some()) {
            // However the records are placed, every own record is a distinct
            // request, every tree record a distinct summary, and anchored
            // sessions are disjoint.
            let mut bound = own_all.unwrap_or_else(M::evidence);
            for other in [tree_all, anchored].into_iter().flatten() {
                bound = bound.at_least(&other);
            }
            sum = Some(bound.unknown());
            unresolved = true;
        }
        (own_all, sum, tree_all.is_some(), unresolved)
    }
}

/// The API durations that a set of readings proves: the largest reading of
/// each stream, the streams added up, and a reading without an anchor, which
/// may belong to any stream, at most the largest of them all.
#[derive(Default)]
struct Spans<'a> {
    streams: HashMap<&'a str, u64>,
    anchored: u64,
    unplaced: u64,
}

impl<'a> Spans<'a> {
    fn add(&mut self, reading: &'a ApiReading) {
        match &reading.stream {
            Some(stream) => {
                let largest = self.streams.entry(stream).or_default();
                if reading.ms > *largest {
                    self.anchored += reading.ms - *largest;
                    *largest = reading.ms;
                }
            }
            None => self.unplaced = self.unplaced.max(reading.ms),
        }
    }

    fn lo(&self) -> u64 {
        self.anchored.max(self.unplaced)
    }

    /// Both sets, merging the smaller into the larger.
    fn merge(self, other: Self) -> Self {
        let (mut big, small) = if self.streams.len() >= other.streams.len() {
            (self, other)
        } else {
            (other, self)
        };
        for (stream, ms) in small.streams {
            let largest = big.streams.entry(stream).or_default();
            if ms > *largest {
                big.anchored += ms - *largest;
                *largest = ms;
            }
        }
        big.unplaced = big.unplaced.max(small.unplaced);
        big
    }
}

/// Add up the API durations of a Task.
///
/// Upstream does not say whether two summaries of one stream (one source
/// and anchor) state disjoint durations or one running total, so a stream
/// proves the largest it states, wherever its summaries are, and is
/// complete only with one unit. Distinct streams add up. A duration without
/// an anchor may belong to any stream.
///
/// A `run_tree` duration of a Run with durations below it may include
/// them: either it or what lies below counts. Any such choice proves a
/// lower bound; the report takes the largest of three: each Run choosing
/// what proves more within its own tree, children before parents, every
/// Run counting what lies below, and every Run counting its own duration.
/// The first misses a stream that another tree states too, which the
/// second keeps. A Run that declares missing usage records leaves the total
/// unknown.
fn api_duration(
    order: &[&str],
    tree_children: &HashMap<&str, Vec<&str>>,
    usage: &HashMap<&str, RunUsage>,
    missing: &HashSet<&str>,
) -> Option<ApiDuration> {
    let mut any = false;
    let mut covering = false;
    let mut lo = 0;
    for choose in [Choice::Larger, Choice::Below, Choice::Tree] {
        let (proven, seen, covers) = api_choice(order, tree_children, usage, choose);
        lo = lo.max(proven);
        any |= seen;
        covering |= covers;
    }
    if !any {
        return None;
    }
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
    let silent = order.iter().any(|id| {
        usage
            .get(id)
            .is_some_and(|u| u.api_units.values().any(|states| !states))
    });
    let exact = !covering
        && !unplaced
        && !silent
        && missing.is_empty()
        && units.values().all(|units| units.len() == 1);
    Some(ApiDuration {
        lo,
        exact: exact.then_some(lo),
    })
}

/// Which side a Run whose `run_tree` duration may include the durations
/// below it counts.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Larger,
    Below,
    Tree,
}

/// The API duration that one way of choosing proves, whether any Run states
/// one, and whether any Run had a choice to make.
fn api_choice(
    order: &[&str],
    tree_children: &HashMap<&str, Vec<&str>>,
    usage: &HashMap<&str, RunUsage>,
    choose: Choice,
) -> (u64, bool, bool) {
    let mut any = false;
    let mut covering = false;
    let mut below: HashMap<&str, (bool, Spans<'_>)> = HashMap::new();
    // Children before parents: what each Run tree proves, and whether it
    // holds any reading.
    for &id in order.iter().rev() {
        let mut spans = Spans::default();
        let mut held = false;
        for child in tree_children.get(id).into_iter().flatten() {
            if let Some((child_held, child_spans)) = below.remove(child) {
                held |= child_held;
                spans = spans.merge(child_spans);
            }
        }
        let readings = usage.get(id).map_or(&[][..], |u| u.api.as_slice());
        let mut tree = Spans::default();
        let mut tree_held = false;
        for (reading, is_tree) in readings {
            if *is_tree && held {
                tree.add(reading);
                tree_held = true;
            } else {
                spans.add(reading);
            }
        }
        if tree_held {
            covering = true;
            // The Run's own durations stand beside either choice.
            for (reading, is_tree) in readings {
                if !*is_tree {
                    tree.add(reading);
                }
            }
            let tree_wins = match choose {
                Choice::Larger => tree.lo() > spans.lo(),
                Choice::Below => false,
                Choice::Tree => true,
            };
            if tree_wins {
                spans = tree;
            }
        }
        any |= !readings.is_empty();
        below.insert(id, (held || !readings.is_empty(), spans));
    }
    let total = below
        .into_values()
        .fold(Spans::default(), |acc, (_, spans)| acc.merge(spans));
    (total.lo(), any, covering)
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

        let tokens = records.describe(TOKENS, id);
        warnings.extend(tokens.warnings);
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

        let cost = records.describe(COST, id);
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

    Coverage {
        totals: tokens.unwrap_or_default(),
        token_runs,
        cost: cost.filter(|c| c.priced),
        api: api_duration(&order, &tree_children, usage, &missing),
        warnings,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::CLAUDE_OTEL;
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
            source: CLAUDE_OTEL.to_owned(),
            anchor: Some("s".to_owned()),
            unit: if tree { "t" } else { "o" }.to_owned(),
            part: Part::Record,
            tree,
            usage: Some(usage),
            cost: None,
            api: None,
            ended_at_ms: None,
            message: None,
            cost_share: None,
        }
    }

    #[test]
    fn a_session_summary_below_its_own_records_is_not_exact() {
        // The tree record of session `s` states output 2; an own record of
        // the same session proves 5 reasoning output, so at least 5 output.
        let mut tree = Bounds::default();
        tree.exact[OUTPUT] = Some(2);
        tree.lower[OUTPUT] = Some(2);
        let mut own = Bounds::default();
        own.lower[REASONING] = Some(5);
        own.lower[OUTPUT] = Some(5);
        let mut usage = RunUsage::default();
        usage.push(row(true, tree));
        usage.push(row(false, own));
        let runs = [RunNode {
            run_id: "r",
            parent_run_id: None,
            missing_usage: false,
        }];
        let coverage = cover(&runs, &HashMap::from([("r", usage)]));
        assert_eq!(coverage.totals.exact[OUTPUT], None);
        assert_eq!(coverage.totals.lower[OUTPUT], Some(5));
        assert!(
            coverage
                .warnings
                .iter()
                .any(|w| w.starts_with("session_summary_unresolved")),
            "{:?}",
            coverage.warnings
        );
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
        let found = api_duration(&order, &chain, &usage, &none).unwrap();
        assert_eq!((found.lo, found.exact), (17, Some(17)));
        assert_eq!(api_duration(&order, &chain, &HashMap::new(), &none), None);
        // A reading over the leaf covers it.
        let usage = api_runs(&ids, &[(0, 5), (n - 1, 17)]);
        let found = api_duration(&order, &chain, &usage, &none).unwrap();
        assert_eq!((found.lo, found.exact), (17, None));
        // A wide tree: a root over every other Run, each with a reading.
        let wide: HashMap<&str, Vec<&str>> = HashMap::from([(order[0], order[1..].to_vec())]);
        let readings: Vec<(usize, u64)> = (1..n).map(|i| (i, 1)).collect();
        let usage = api_runs(&ids, &readings);
        let found = api_duration(&order, &wide, &usage, &none).unwrap();
        assert_eq!((found.lo, found.exact), (n as u64 - 1, Some(n as u64 - 1)));
    }
}
