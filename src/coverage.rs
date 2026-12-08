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
//!   one unit: the per-model deltas include the turn and the messages of
//!   the unit, so they are complete for it; without them, its turn usage is
//!   its own usage, its top-level messages prove a lower bound of it field
//!   by field, and the messages of its subagents, which the turn does not
//!   count, prove only a lower bound of the whole unit. Running totals are
//!   evidence of another grain (see [`Cumulative`]).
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

use crate::identity::{RecordKey, TreeRecords};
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
    Model,
    ModelTotal,
    CostTotal,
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
    /// The model of a per-model fact of a stream summary.
    pub model: Option<String>,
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

/// The larger of two alternative descriptions of the same usage: each
/// lower bound holds, the exact value of neither does.
fn larger<M: Measure>(a: Option<M>, b: Option<M>) -> Option<M> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.at_least(&b).unknown()),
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
    /// The running totals of a unit state this measure.
    totals: fn(&UnitFacts) -> bool,
    /// What a unit states of the measure when none of its facts does.
    unstated: fn(&UnitFacts) -> Option<M>,
}

const TOKENS: View<Bounds> = View {
    of: Records::tokens,
    totals: |unit| unit.token_totals,
    unstated: |_| None,
};

/// A turn or a message is priced by the models of its unit: a unit with
/// usage and no priced model leaves the estimate incomplete.
const COST: View<Cost> = View {
    of: Records::cost,
    totals: |unit| unit.cost_totals,
    unstated: |unit| {
        let used = [&unit.turn, &unit.top_messages, &unit.sub_messages]
            .iter()
            .any(|records| records.tokens().is_some());
        (used && unit.models.cost().is_none()).then_some(Cost::UNPRICED)
    },
};

/// The facts of one stream summary unit.
#[derive(Clone, Default)]
struct UnitFacts {
    turn: Records,
    top_messages: Records,
    sub_messages: Records,
    /// The session of the unit.
    anchor: Option<String>,
    /// When the unit was written, if a row states it.
    at: Option<i64>,
    /// The unit is located by ordinal: another copy may name the same
    /// summary by its UUID.
    ordinal: bool,
    models: Records,
    /// The per-model facts, per model.
    per_model: BTreeMap<String, Records>,
    /// The unit states running totals of tokens, or of cost.
    token_totals: bool,
    cost_totals: bool,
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

impl UnitFacts {
    /// Note what a row of the unit says of the unit itself.
    fn note(&mut self, row: &Row) {
        if self.anchor.is_none() {
            self.anchor.clone_from(&row.anchor);
        }
        self.at = self.at.max(row.ended_at_ms);
        self.ordinal |= RecordKey::decode(&row.unit).is_ok_and(|key| key.is_ordinal_unit());
    }

    /// Whether this unit and `other`, one located by ordinal and one by
    /// UUID, may be one summary: their times do not tell them apart.
    fn may_be(&self, other: &Self) -> bool {
        self.ordinal != other.ordinal
            && match (self.at, other.at) {
                (Some(a), Some(b)) => a == b,
                _ => true,
            }
    }

    /// Whether `message` may belong to this unit beside the messages it
    /// holds: its turn counts every top-level message, and its per-model
    /// deltas count the turn and every message, so their exact fields bound
    /// them.
    fn admits(&self, message: &Row) -> bool {
        if message.tree {
            self.fits(None, message.usage)
        } else {
            self.fits(message.usage, None)
        }
    }

    /// Whether top-level messages of `top` and subagent messages of `sub`
    /// fit beside those the unit holds, within the exact fields of its turn
    /// and of its per-model deltas.
    fn fits(&self, top: Option<Bounds>, sub: Option<Bounds>) -> bool {
        let within = |cap: Option<Bounds>, need: Option<Bounds>| match (cap, need) {
            (Some(cap), Some(need)) => {
                (0..cap.exact.len()).all(|i| match (cap.exact[i], need.lower[i]) {
                    (Some(exact), Some(lower)) => lower <= exact,
                    _ => true,
                })
            }
            _ => true,
        };
        let turn = (TOKENS.of)(&self.turn);
        let tops = add((TOKENS.of)(&self.top_messages), top);
        let held = add(own_need(turn, tops), (TOKENS.of)(&self.sub_messages));
        within(turn, tops) && within((TOKENS.of)(&self.models), add(held, sub))
    }

    /// Whether subagent messages that need `demand` beside those the unit
    /// holds change nothing of it: its per-model deltas state every field
    /// they do, and state at least as much.
    fn absorbs_sub(&self, demand: Option<Bounds>) -> bool {
        let Some(models) = (TOKENS.of)(&self.models) else {
            return false;
        };
        let own = own_need((TOKENS.of)(&self.turn), (TOKENS.of)(&self.top_messages));
        let Some(need) = add(add(own, (TOKENS.of)(&self.sub_messages)), demand) else {
            return true;
        };
        (0..models.exact.len()).all(|i| match (need.lower[i], models.exact[i]) {
            (Some(lower), Some(exact)) => lower <= exact,
            (Some(lower), None) => lower == 0,
            (None, _) => true,
        })
    }

    /// Whether top-level messages that need `demand` beside those the unit
    /// holds change nothing of it: its turn states every field they do,
    /// and states at least as much.
    fn absorbs(&self, demand: Option<Bounds>) -> bool {
        let Some(turn) = (TOKENS.of)(&self.turn) else {
            return false;
        };
        let Some(need) = add((TOKENS.of)(&self.top_messages), demand) else {
            return true;
        };
        (0..turn.exact.len()).all(|i| match (need.lower[i], turn.exact[i]) {
            (Some(lower), Some(exact)) => lower <= exact,
            (Some(lower), None) => lower == 0,
            (None, _) => true,
        })
    }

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

    /// The value of the unit: its whole usage, or else its own.
    fn value<M: Measure>(&self, view: View<M>) -> Option<M> {
        self.whole(view)
            .or_else(|| self.own(view))
            .or_else(|| (view.unstated)(self))
    }

    /// The usage of the whole unit, when it states more than its own. The
    /// per-model deltas include the turn and every message of the unit, so
    /// they are complete for it; without them, running totals or messages
    /// of subagents prove only that the unit used more than its own usage.
    fn whole<M: Measure>(&self, view: View<M>) -> Option<M> {
        let own = self.own(view);
        let sub = (view.of)(&self.sub_messages);
        let messages = add((view.of)(&self.top_messages), sub);
        let beside = add(own, sub);
        let raise = |value: M| {
            let value = beside.map_or(value, |b| value.at_least(&b));
            messages.map_or(value, |m| value.at_least(&m))
        };
        if let Some(models) = (view.of)(&self.models) {
            Some(raise(models))
        } else if (view.totals)(self) || sub.is_some() {
            Some(raise(beside.unwrap_or_else(M::evidence)).unknown())
        } else {
            None
        }
    }
}

/// What the turn of a unit and its top-level messages need of its per-model
/// deltas: the turn counts every top-level message, held or not, so the
/// larger of the two, field by field.
fn own_need(turn: Option<Bounds>, messages: Option<Bounds>) -> Option<Bounds> {
    match (turn, messages) {
        (Some(turn), Some(messages)) => Some(turn.at_least(&messages)),
        (turn, messages) => turn.or(messages),
    }
}

/// The running totals of the stream summaries of one session, over the
/// whole Task: shares of upstream counters. A share of a running total may
/// span several summaries, so it is never added to the usage of a unit;
/// the shares of one counter are disjoint, so their sum is a lower bound of
/// the session, and the counters of different models add up. The total cost
/// and the per-model costs describe the same cost, so they are
/// alternatives.
#[derive(Default)]
pub(crate) struct Cumulative {
    /// What the counters of each model grew: tokens and cost.
    models: BTreeMap<String, (Bounds, f64)>,
    total_cost: f64,
    priced: bool,
    /// Whether a reading of the total cost states a price, and the models
    /// whose readings state one. A model whose counter proves usage that
    /// nothing prices leaves the estimate incomplete.
    total_priced: bool,
    priced_models: BTreeSet<String>,
    /// The exact cost shares of each model's counter, and of the total
    /// cost, whose chains give up one billionth each.
    model_shares: BTreeMap<String, Vec<CostShare>>,
    total_shares: Vec<CostShare>,
}

impl Cumulative {
    fn merge(&mut self, other: &Self) {
        for (model, (tokens, cost)) in &other.models {
            let mine = self
                .models
                .entry(model.clone())
                .or_insert((Bounds::zero().unknown(), 0.0));
            mine.0 = mine.0.add(tokens);
            mine.1 += cost;
        }
        self.total_cost += other.total_cost;
        self.priced |= other.priced;
        self.total_priced |= other.total_priced;
        self.priced_models
            .extend(other.priced_models.iter().cloned());
        for (model, shares) in &other.model_shares {
            self.model_shares
                .entry(model.clone())
                .or_default()
                .extend(shares.iter().cloned());
        }
        self.total_shares.extend(other.total_shares.iter().cloned());
    }

    /// The cost each model's counter grew, with what its chains of shares
    /// need not give up.
    fn model_cost(&self, model: &str) -> f64 {
        self.models.get(model).map_or(0.0, |m| m.1)
            + self.model_shares.get(model).map_or(0.0, |s| chained(s))
    }

    fn total_cost(&self) -> f64 {
        self.total_cost + chained(&self.total_shares)
    }
}

/// What the units of one session state, over the whole Task: their sum, the
/// sum of their per-model facts, per model, and the sum of the units that
/// state no model, which may be usage of any model.
#[derive(Default)]
struct Deltas {
    tokens: Option<Bounds>,
    cost: Option<Cost>,
    models: BTreeMap<String, (Option<Bounds>, Option<Cost>)>,
    unattributed: (Option<Bounds>, Option<Cost>),
}

/// The lower bound of a value, without its exact value.
fn floor(bounds: Option<Bounds>) -> Bounds {
    bounds.map_or_else(|| Bounds::zero().unknown(), Bounds::unknown)
}

/// Reconcile the running totals of one session with the deltas of its units,
/// counter by counter: each model used at least what its counter grew and
/// what its deltas state, and the models add up, as do the units. The
/// session used at least both sums. Returns that lower bound for tokens and
/// cost, and the token fields and whether the cost whose exact value is
/// incomplete.
///
/// An exact value holds only when the session's own deltas explain its
/// counters, model by model: units that name no session may belong to it or
/// to another, so they never fill its gap, and the deltas of one model never
/// fill the gap of another; units that state no model may be usage of any.
/// A model whose counter proves usage beyond its deltas, and that no reading
/// prices, leaves the cost incomplete. `floating` says whether such
/// sessionless units exist, which makes even a session without deltas of
/// its own a claim to check.
fn reconcile(
    deltas: &Deltas,
    floating: bool,
    totals: &Cumulative,
) -> (Bounds, f64, BTreeSet<&'static str>, bool) {
    let models: BTreeSet<&String> = deltas.models.keys().chain(totals.models.keys()).collect();
    let checked = deltas.tokens.is_some() || !deltas.models.is_empty() || floating;
    let mut tokens = Bounds::zero().unknown();
    let mut model_cost = 0.0;
    let mut fields = BTreeSet::new();
    let mut cost_conflict = false;
    let (loose_tokens, loose_cost) = deltas.unattributed;
    for model in models {
        let (delta_tokens, delta_cost) = deltas.models.get(model).cloned().unwrap_or_default();
        let grown = totals
            .models
            .get(model)
            .map_or_else(|| Bounds::zero().unknown(), |m| m.0);
        let grown_cost = totals.model_cost(model);
        tokens = tokens.add(&floor(delta_tokens).at_least(&grown));
        model_cost += delta_cost.map_or(0.0, |c| c.lo).max(grown_cost);
        if !checked {
            continue;
        }
        let stated = add(add(Some(Bounds::zero()), delta_tokens), loose_tokens);
        let mut check = stated.unwrap_or_default().at_least(&grown);
        let gap = check.withdraw_contradicted(Semantics::ANY);
        if totals.priced_models.contains(model.as_str()) {
            let stated = add(
                add(Some(Cost::stated(0.0, Some(0.0))), delta_cost),
                loose_cost,
            );
            let mut check = stated.unwrap_or_else(Cost::evidence);
            check.lo = check.lo.max(grown_cost);
            cost_conflict |= withdraw_cost(&mut check);
        } else if !gap.is_empty() && !totals.total_priced {
            cost_conflict = true;
        }
        fields.extend(gap);
    }
    let proven = floor(deltas.tokens).at_least(&tokens);
    let proven_cost = deltas
        .cost
        .map_or(0.0, |c| c.lo)
        .max(model_cost)
        .max(totals.total_cost());
    if checked {
        let stated = deltas.tokens.unwrap_or_else(Bounds::zero);
        fields.extend(
            stated
                .at_least(&proven)
                .withdraw_contradicted(Semantics::ANY),
        );
        if totals.priced {
            let mut check = deltas.cost.unwrap_or(Cost::stated(0.0, Some(0.0)));
            check.lo = check.lo.max(proven_cost);
            cost_conflict |= withdraw_cost(&mut check);
        }
    }
    (proven, proven_cost, fields, cost_conflict)
}

/// The sum of one measure over the units of one session. A unit located by
/// ordinal and one located by UUID may be one summary, so each side of such
/// contested units proves its sum and only the larger one holds; the units
/// that nothing contests add up.
fn sides<M: Measure>(units: &[&UnitFacts], of: impl Fn(&UnitFacts) -> Option<M>) -> Option<M> {
    let mut sums: [Option<M>; 3] = [None, None, None];
    for unit in units {
        let contested = units.iter().any(|other| unit.may_be(other));
        let side = match (contested, unit.ordinal) {
            (false, _) => 0,
            (true, false) => 1,
            (true, true) => 2,
        };
        sums[side] = add(sums[side], of(unit));
    }
    add(sums[0], larger(sums[1], sums[2]))
}

/// What the running totals and deltas of a set of disjoint Runs prove.
#[derive(Default)]
struct Proof {
    tokens: Bounds,
    cost: f64,
    withdrawn: BTreeSet<&'static str>,
    cost_withdrawn: bool,
    counted: bool,
    priced: bool,
}

/// Reconcile the running totals of `runs` with the deltas of their units,
/// session by session and model by model, so the deltas of one session never
/// hide what another session's counters prove; sessions are disjoint and add
/// up.
fn prove(runs: &[&str], usage: &HashMap<&str, RunUsage>) -> Proof {
    let mut sessions: BTreeMap<(String, Option<String>), (Deltas, Cumulative)> = BTreeMap::new();
    let mut units: BTreeMap<(String, Option<String>), Vec<&UnitFacts>> = BTreeMap::new();
    for records in runs.iter().filter_map(|id| usage.get(id)) {
        for (key, totals) in &records.cumulative {
            sessions.entry(key.clone()).or_default().1.merge(totals);
        }
        for ((source, _), unit) in &records.units {
            units
                .entry((source.clone(), unit.anchor.clone()))
                .or_default()
                .push(unit);
        }
    }
    for (key, units) in units {
        let deltas = &mut sessions.entry(key).or_default().0;
        deltas.tokens = sides(&units, |u| u.value(TOKENS));
        deltas.cost = sides(&units, |u| u.value(COST));
        // A unit without per-model facts may have used any model; what only
        // its running totals show is in the counters.
        let loose = |u: &UnitFacts| u.per_model.is_empty();
        deltas.unattributed = (
            sides(&units, |u| loose(u).then(|| u.own(TOKENS)).flatten()),
            sides(&units, |u| loose(u).then(|| u.own(COST)).flatten()),
        );
        let models: BTreeSet<&String> = units.iter().flat_map(|u| u.per_model.keys()).collect();
        for model in models {
            deltas.models.insert(
                model.clone(),
                (
                    sides(&units, |u| u.per_model.get(model).and_then(|f| f.tokens())),
                    sides(&units, |u| u.per_model.get(model).and_then(|f| f.cost())),
                ),
            );
        }
    }
    let mut proof = Proof {
        tokens: Bounds::zero().unknown(),
        ..Proof::default()
    };
    // Units and counters that name no session may belong to any session of
    // their source, or to one no other record names. The named sessions add
    // up without them; every unit is disjoint from every other, so all
    // deltas add up too; the sessionless counters prove at least their own
    // growth. Each holds for every placement, so the largest is proven.
    let mut all_deltas = Bounds::zero().unknown();
    let mut all_delta_cost = 0.0;
    let mut sessionless = Bounds::zero().unknown();
    let mut sessionless_cost = 0.0f64;
    for ((source, anchor), (deltas, totals)) in &sessions {
        proof.counted |= !totals.models.is_empty() || totals.priced;
        proof.priced |= totals.priced;
        all_deltas = all_deltas.add(&floor(deltas.tokens));
        all_delta_cost += deltas.cost.map_or(0.0, |c| c.lo);
        if anchor.is_none() {
            let (tokens, cost, _, _) = reconcile(&Deltas::default(), false, totals);
            sessionless = sessionless.add(&tokens);
            sessionless_cost += cost;
            continue;
        }
        let floating = sessions
            .get(&(source.clone(), None))
            .is_some_and(|(d, _)| d.tokens.is_some());
        let (tokens, cost, fields, cost_conflict) = reconcile(deltas, floating, totals);
        proof.tokens = proof.tokens.add(&tokens);
        proof.cost += cost;
        proof.withdrawn.extend(fields);
        proof.cost_withdrawn |= cost_conflict;
    }
    let (extra, extra_cost) = beside_gaps(&sessions);
    proof.cost = (proof.cost + extra_cost)
        .max(all_delta_cost)
        .max(sessionless_cost);
    proof.tokens = proof
        .tokens
        .add(&extra)
        .at_least(&all_deltas)
        .at_least(&sessionless);
    proof
}

/// What the deltas of units that name no session prove beside the named
/// sessions of their source. A unit of one model fills, wherever it goes,
/// at most the gap between the counter of that model and its deltas in the
/// session it joins, so what it states beyond all such gaps adds up; a gap
/// in the counter of the total cost may take the cost of any model. Units
/// that state no model may fill any gap and add nothing.
fn beside_gaps(
    sessions: &BTreeMap<(String, Option<String>), (Deltas, Cumulative)>,
) -> (Bounds, f64) {
    let lower = |b: &Bounds, i: usize| b.lower[i].unwrap_or(0);
    let mut extra = Bounds::zero().unknown();
    let mut extra_cost = 0.0f64;
    for ((source, anchor), (floating, _)) in sessions {
        if anchor.is_some() {
            continue;
        }
        let named = || {
            sessions
                .iter()
                .filter(move |((s, a), _)| s == source && a.is_some())
                .map(|(_, v)| v)
        };
        let total_gap: f64 = named()
            .filter(|(_, totals)| totals.total_priced)
            .map(|(deltas, totals)| {
                (totals.total_cost() - deltas.cost.map_or(0.0, |c| c.lo)).max(0.0)
            })
            .sum();
        for (model, (tokens, cost)) in &floating.models {
            let mut gaps = [0u64; crate::usage::FIELDS];
            let mut cost_gap = total_gap;
            for (deltas, totals) in named() {
                let Some((grown, _)) = totals.models.get(model) else {
                    continue;
                };
                let (stated, stated_cost) = deltas.models.get(model).cloned().unwrap_or_default();
                let stated = floor(stated);
                for (i, gap) in gaps.iter_mut().enumerate() {
                    *gap += lower(grown, i).saturating_sub(lower(&stated, i));
                }
                cost_gap += (totals.model_cost(model) - stated_cost.map_or(0.0, |c| c.lo)).max(0.0);
            }
            let tokens = floor(*tokens);
            let mut beyond = Bounds::zero().unknown();
            for (i, gap) in gaps.iter().enumerate() {
                beyond.lower[i] = Some(lower(&tokens, i).saturating_sub(*gap));
            }
            extra = extra.add(&beyond);
            extra_cost += (cost.map_or(0.0, |c| c.lo) - cost_gap).max(0.0);
        }
    }
    (extra, extra_cost)
}

/// The choices of which Runs prove a measure, each as the Runs that give
/// way to the Runs below them. A Run whose records state its tree for the
/// measure may count every Run below it, so either it or the Runs below it
/// prove what they state, never both; only a Run below which running totals
/// or deltas lie has a choice to make. The first choice keeps every such
/// Run. Returns whether [`CHOICE_LIMIT`] cut the choices.
fn frontier_choices<'a>(
    order: &[&'a str],
    roots: &[&'a str],
    tree_children: &HashMap<&'a str, Vec<&'a str>>,
    covers: &dyn Fn(&str) -> bool,
    evidence: &dyn Fn(&str) -> bool,
) -> (Vec<Vec<&'a str>>, bool) {
    let mut cut = false;
    // Per Run tree: its choices, and whether it holds any evidence.
    let mut done: HashMap<&str, (Vec<Vec<&'a str>>, bool)> = HashMap::new();
    for &id in order.iter().rev() {
        let mut below: Vec<Vec<&'a str>> = vec![Vec::new()];
        let mut held = false;
        for child in tree_children.get(id).into_iter().flatten() {
            if let Some((choices, child_held)) = done.remove(child) {
                held |= child_held;
                below = cross(&below, &choices, &mut cut);
            }
        }
        let choices = if covers(id) && held {
            let mut choices = vec![Vec::new()];
            for drops in below {
                if choices.len() == CHOICE_LIMIT {
                    cut = true;
                    break;
                }
                let mut drops = drops;
                drops.push(id);
                choices.push(drops);
            }
            choices
        } else {
            below
        };
        done.insert(id, (choices, held || evidence(id)));
    }
    let mut all = vec![Vec::new()];
    for root in roots {
        if let Some((choices, _)) = done.remove(root) {
            all = cross(&all, &choices, &mut cut);
        }
    }
    (all, cut)
}

/// Every combination of one choice of each side, up to [`CHOICE_LIMIT`].
fn cross<'a>(a: &[Vec<&'a str>], b: &[Vec<&'a str>], cut: &mut bool) -> Vec<Vec<&'a str>> {
    let mut out = Vec::new();
    for x in a {
        for y in b {
            if out.len() == CHOICE_LIMIT {
                *cut = true;
                return out;
            }
            out.push(x.iter().chain(y).copied().collect());
        }
    }
    out
}

/// The Runs that prove a measure under one choice: every Run that no
/// ancestor counts, except those in `drops`, which give way to the Runs
/// below them.
fn frontier<'a>(
    order: &[&'a str],
    tree_children: &HashMap<&'a str, Vec<&'a str>>,
    covers: &dyn Fn(&str) -> bool,
    drops: &[&str],
) -> Vec<&'a str> {
    let mut covered: HashSet<&str> = HashSet::new();
    let mut runs = Vec::new();
    for &id in order {
        let children = tree_children.get(id).into_iter().flatten().copied();
        if covered.contains(id) {
            covered.extend(children);
        } else if drops.contains(&id) {
            continue;
        } else {
            runs.push(id);
            if covers(id) {
                covered.extend(children);
            }
        }
    }
    runs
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
    /// Top-level messages that more than one unit may hold, in ways that
    /// change what the units prove; see [`RunUsage::settle`].
    ambiguous: Records,
    /// Subagent messages likewise.
    ambiguous_sub: Records,
    /// Records of stream messages whose turn ended without a summary in
    /// their copy, until [`RunUsage::settle`] weighs them.
    unfinished: Vec<Row>,
    /// Running totals, per `(source, anchor)`.
    cumulative: BTreeMap<(String, Option<String>), Cumulative>,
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
            Part::Record if row.message.is_some() && row.usage.is_some() => {
                self.unfinished.push(row);
            }
            Part::Message if row.message.is_some() => {
                self.units
                    .entry((row.source.clone(), row.unit.clone()))
                    .or_default()
                    .note(&row);
                let message = row.message.clone().unwrap_or_default();
                self.messages
                    .entry((row.source.clone(), message))
                    .or_default()
                    .push(row);
            }
            Part::ModelTotal | Part::CostTotal => {
                let totals = self
                    .cumulative
                    .entry((row.source.clone(), row.anchor.clone()))
                    .or_default();
                let priced = row.cost.filter(|c| c.priced);
                totals.priced |= priced.is_some();
                if row.part == Part::CostTotal {
                    totals.total_priced |= priced.is_some();
                    totals.total_cost += priced.map_or(0.0, |c| c.lo);
                    totals.total_shares.extend(row.cost_share.clone());
                } else {
                    if priced.is_some() {
                        totals
                            .priced_models
                            .insert(row.model.clone().unwrap_or_default());
                    }
                    totals
                        .model_shares
                        .entry(row.model.clone().unwrap_or_default())
                        .or_default()
                        .extend(row.cost_share.clone());
                    let model = totals
                        .models
                        .entry(row.model.clone().unwrap_or_default())
                        .or_insert((Bounds::zero().unknown(), 0.0));
                    if let Some(usage) = row.usage {
                        model.0 = model.0.add(&usage);
                    }
                    model.1 += priced.map_or(0.0, |c| c.lo);
                }
                let unit = self
                    .units
                    .entry((row.source.clone(), row.unit.clone()))
                    .or_default();
                unit.note(&row);
                unit.token_totals |= row.usage.is_some();
                unit.cost_totals |= priced.is_some();
            }
            Part::Turn | Part::Message | Part::Model => {
                let unit = self
                    .units
                    .entry((row.source.clone(), row.unit.clone()))
                    .or_default();
                unit.note(&row);
                if row.part == Part::Model {
                    unit.per_model
                        .entry(row.model.clone().unwrap_or_default())
                        .or_default()
                        .push(row.usage, row.cost);
                }
                let records = match (row.part, row.tree) {
                    (Part::Turn, _) => &mut unit.turn,
                    (Part::Message, false) => &mut unit.top_messages,
                    (Part::Message, true) => &mut unit.sub_messages,
                    _ => &mut unit.models,
                };
                records.push(row.usage, row.cost);
                records.shares.extend(row.cost_share);
            }
            Part::Record => self.record(row),
        }
    }

    /// Add a record to the records of its kind.
    fn record(&mut self, row: Row) {
        let records = match TreeRecords::of(&row.source) {
            TreeRecords::Disjoint if row.tree => &mut self.tree,
            TreeRecords::Disjoint => &mut self.own,
            _ => {
                let (own, tree) = self.summarized.entry((row.source, row.anchor)).or_default();
                if row.tree { tree } else { own }
            }
        };
        records.push(row.usage, row.cost);
        records.shares.extend(row.cost_share);
    }

    /// Give each upstream message to the units that may hold it. Copies of
    /// a stream may tell different units that a message was theirs, as when
    /// a copy misses the summary that ended its turn; the message is still
    /// one usage, so its copies merge first. A subagent message adds beside
    /// every unit without per-model deltas alike, so among such units any
    /// candidate proves the same; a unit with per-model deltas counts it
    /// without holding it, so every such unit of its session written no
    /// later than a unit a copy names is a candidate too.
    ///
    /// A message may belong to a candidate only if the candidate can count
    /// it beside what it holds: its exact turn bounds its top-level
    /// messages, and its exact per-model deltas bound the turn and every
    /// message. The messages that only one unit
    /// may hold go to it together when they fit its turn together; when
    /// they do not, some copy gave the unit a message of another turn, so
    /// none of them is trusted there and the unit takes no more. A message
    /// that no named unit may hold, like a message whose turn ended without
    /// a summary in its copy, may belong to the turn of any summary of its
    /// session that can still count it, or to a summary that no copy holds.
    /// Top-level messages that every candidate's turn absorbs change
    /// nothing wherever they go. For the others no placement is chosen,
    /// and coverage counts only what every placement proves.
    pub fn settle(&mut self) {
        let messages = std::mem::take(&mut self.messages);
        let mut pending: Vec<(String, Row, Vec<String>)> = Vec::new();
        for ((source, _), rows) in messages {
            let units: BTreeSet<String> = rows.iter().map(|row| row.unit.clone()).collect();
            let row = merge(&source, rows);
            pending.push((source, row, units.into_iter().collect()));
        }
        // A copy that drops the summary of a turn names a later summary for
        // its messages. A subagent message may therefore belong to any unit
        // of its session with per-model deltas, which count it without
        // holding it, written no later than a unit a copy names.
        for (source, row, candidates) in pending.iter_mut().filter(|(_, row, _)| row.tree) {
            let named: Vec<Option<i64>> = candidates
                .iter()
                .map(|u| {
                    self.units
                        .get(&(source.clone(), u.clone()))
                        .and_then(|f| f.at)
                })
                .collect();
            let latest = if named.iter().any(Option::is_none) {
                None
            } else {
                named.iter().flatten().max().copied()
            };
            for ((unit_source, unit), facts) in &self.units {
                if unit_source == source
                    && facts.anchor == row.anchor
                    && (TOKENS.of)(&facts.models).is_some()
                    && !candidates.contains(unit)
                    && latest.is_none_or(|latest| facts.at.is_none_or(|at| at <= latest))
                {
                    candidates.push(unit.clone());
                }
            }
        }
        let mut closed: BTreeSet<(String, String)> = BTreeSet::new();
        loop {
            // Rule out units that cannot count a message beside what they
            // hold, or that hold a message of another turn.
            let mut rest = Vec::new();
            for (source, row, candidates) in std::mem::take(&mut pending) {
                let admitted: Vec<String> = candidates
                    .into_iter()
                    .filter(|unit| {
                        let key = (source.clone(), unit.clone());
                        !closed.contains(&key)
                            && self.units.get(&key).is_none_or(|facts| facts.admits(&row))
                    })
                    .collect();
                if admitted.is_empty() {
                    self.unfinished.push(row);
                } else {
                    rest.push((source, row, admitted));
                }
            }
            pending = rest;
            // The messages that only one unit may hold, per unit.
            let mut forced: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
            for (index, (source, _, candidates)) in pending.iter().enumerate() {
                if let [only] = candidates.as_slice() {
                    forced
                        .entry((source.clone(), only.clone()))
                        .or_default()
                        .push(index);
                }
            }
            if forced.is_empty() {
                break;
            }
            let mut taken: BTreeSet<usize> = BTreeSet::new();
            for (key, indices) in forced {
                let demand = |tree: bool| {
                    indices
                        .iter()
                        .map(|&index| &pending[index].1)
                        .filter(|row| row.tree == tree)
                        .fold(None, |acc, row| add(acc, row.usage))
                };
                let fits = self
                    .units
                    .get(&key)
                    .is_none_or(|facts| facts.fits(demand(false), demand(true)));
                for &index in &indices {
                    taken.insert(index);
                    let row = pending[index].1.clone();
                    if fits {
                        let mut row = row;
                        row.unit.clone_from(&key.1);
                        self.place(&key.0, row);
                    } else {
                        self.unfinished.push(row);
                    }
                }
                if !fits {
                    closed.insert(key);
                }
            }
            pending = pending
                .into_iter()
                .enumerate()
                .filter(|(index, _)| !taken.contains(index))
                .map(|(_, item)| item)
                .collect();
        }
        // A message of no trusted unit may be counted by the turn of any
        // summary of its session that can still count it, or by none.
        for row in std::mem::take(&mut self.unfinished) {
            let may_hold = self.units.iter().any(|(key, facts)| {
                key.0 == row.source
                    && facts.anchor == row.anchor
                    && !closed.contains(key)
                    && facts.admits(&row)
            }) || self.units.iter().any(|(key, facts)| {
                key.0 == row.source && facts.anchor == row.anchor && closed.contains(key)
            });
            // A subagent message adds beside every unit without per-model
            // deltas, as it does beside none; one with them may count it.
            let may_count = self.units.iter().any(|(key, facts)| {
                key.0 == row.source
                    && facts.anchor == row.anchor
                    && (TOKENS.of)(&facts.models).is_some()
                    && (closed.contains(key) || facts.admits(&row))
            });
            if row.tree && may_count {
                self.ambiguous_sub.push(row.usage, row.cost);
            } else if row.tree {
                self.record(row);
            } else if may_hold {
                self.ambiguous.push(row.usage, row.cost);
            } else {
                self.record(row);
            }
        }
        // What may still come to each unit, of each kind.
        let mut demand: BTreeMap<(String, String, bool), Option<Bounds>> = BTreeMap::new();
        for (source, row, candidates) in &pending {
            for unit in candidates {
                let entry = demand
                    .entry((source.clone(), unit.clone(), row.tree))
                    .or_default();
                *entry = add(*entry, row.usage);
            }
        }
        for (source, mut row, candidates) in pending {
            let facts = |unit: &String| self.units.get(&(source.clone(), unit.clone()));
            let need = |unit: &String| {
                demand
                    .get(&(source.clone(), unit.clone(), row.tree))
                    .copied()
                    .flatten()
            };
            // A subagent message adds beside every unit without per-model
            // deltas alike; one with them may already count it.
            let harmless = if row.tree {
                candidates
                    .iter()
                    .all(|u| facts(u).is_none_or(|f| (TOKENS.of)(&f.models).is_none()))
                    || candidates
                        .iter()
                        .all(|u| facts(u).is_some_and(|f| f.absorbs_sub(need(u))))
            } else {
                candidates
                    .iter()
                    .all(|u| facts(u).is_some_and(|f| f.absorbs(need(u))))
            };
            if harmless {
                row.unit.clone_from(&candidates[0]);
                self.place(&source, row);
            } else if row.tree {
                self.ambiguous_sub.push(row.usage, row.cost);
            } else {
                self.ambiguous.push(row.usage, row.cost);
            }
        }
    }

    fn place(&mut self, source: &str, row: Row) {
        // The unit's own rows say when it was written; a message placed
        // in it may come from a copy that gave it to another unit.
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

    /// Whether the records state the cost of the whole tree.
    fn covers_cost(&self) -> bool {
        self.describe(COST, "").tree.is_some()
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
        let (units_own, units_tree, units_whole) = self.units_usage(view);
        own = add(own, units_own);
        tree = add(tree, units_tree);
        tree_described |= units_whole;
        Described {
            own,
            tree: tree_described.then_some(tree).flatten(),
            warnings,
        }
    }

    /// One measure of the stream summary units: their own usage, their
    /// usage with what they state of subagents, and whether any states
    /// more than its own.
    ///
    /// A unit located by ordinal and one located by UUID in the same
    /// session may be one summary when their times do not tell them apart.
    /// Units of either kind are distinct summaries among themselves, so
    /// each side of such contested units proves its sum, and the larger
    /// one holds; the units that nothing contests add up.
    ///
    /// Ambiguous messages prove, wherever they go, that all messages
    /// together were used: each unit holds at least its messages.
    fn units_usage<M: Measure>(&self, view: View<M>) -> (Option<M>, Option<M>, bool) {
        let mut sessions: BTreeMap<(&str, Option<&str>), Vec<&UnitFacts>> = BTreeMap::new();
        for ((source, _), unit) in &self.units {
            sessions
                .entry((source.as_str(), unit.anchor.as_deref()))
                .or_default()
                .push(unit);
        }
        let mut own = None;
        let mut tree = None;
        let mut whole_stated = false;
        for units in sessions.values() {
            // (own, tree) of the certain units, and of each contested side.
            let mut sums: [(Option<M>, Option<M>); 3] = [(None, None), (None, None), (None, None)];
            for unit in units {
                let unit_own = unit.own(view).or_else(|| (view.unstated)(unit));
                let unit_tree = match unit.whole(view) {
                    Some(whole) => {
                        whole_stated = true;
                        Some(whole)
                    }
                    None => unit_own,
                };
                let contested = units.iter().any(|other| unit.may_be(other));
                let side = match (contested, unit.ordinal) {
                    (false, _) => 0,
                    (true, false) => 1,
                    (true, true) => 2,
                };
                sums[side].0 = add(sums[side].0, unit_own);
                sums[side].1 = add(sums[side].1, unit_tree);
            }
            own = add(own, add(sums[0].0, larger(sums[1].0, sums[2].0)));
            tree = add(tree, add(sums[0].1, larger(sums[1].1, sums[2].1)));
        }
        let ambiguous = (view.of)(&self.ambiguous);
        let ambiguous_sub = (view.of)(&self.ambiguous_sub);
        if ambiguous.is_some() || ambiguous_sub.is_some() {
            let held = self
                .units
                .values()
                .fold(None, |acc, unit| add(acc, (view.of)(&unit.top_messages)));
            let messages = add(ambiguous, held);
            let subs = self.units.values().fold(ambiguous_sub, |acc, unit| {
                add(acc, (view.of)(&unit.sub_messages))
            });
            if ambiguous.is_some() {
                own = larger(own, messages).map(M::unknown);
            }
            tree = larger(tree, add(messages, subs)).map(M::unknown);
        }
        (own, tree, whole_stated)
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
/// Upstream does not say whether two summaries of one stream (one source
/// and anchor) state disjoint durations or one running total, so a stream
/// proves the largest it states, wherever its summaries are, and is
/// complete only with one unit. Distinct streams add up. A duration without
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
    let silent = order.iter().any(|id| {
        usage
            .get(id)
            .is_some_and(|u| u.api_units.values().any(|states| !states))
    });
    let exact = !choices.covering
        && !choices.truncated
        && !unplaced
        && !silent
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

    let mut tokens = roots
        .iter()
        .fold(None, |acc, r| add(acc, subtree[r].tokens));
    let mut cost = roots.iter().fold(None, |acc, r| add(acc, subtree[r].cost));

    // Running totals of stream summaries prove a lower bound of the Task.
    // A Run whose records state its tree may count every Run below it, so
    // for each measure either it or the Runs below it prove what they
    // state; each choice holds, so the largest bound is proven, and an
    // exact value contradicted under any choice is withdrawn.
    let evidence = |id: &str| {
        let records = usage_of(id);
        !records.cumulative.is_empty() || !records.units.is_empty()
    };
    let token_covers = |id: &str| usage_of(id).covers_tree();
    let cost_covers = |id: &str| usage_of(id).covers_cost();
    let (token_choices, token_cut) =
        frontier_choices(&order, &roots, &tree_children, &token_covers, &evidence);
    let (cost_choices, cost_cut) =
        frontier_choices(&order, &roots, &tree_children, &cost_covers, &evidence);
    let mut proven = Bounds::zero().unknown();
    let mut proven_cost = 0.0f64;
    let mut withdrawn: BTreeSet<&'static str> = BTreeSet::new();
    let mut cost_withdrawn = false;
    let mut priced = false;
    let mut counted = false;
    for drops in &token_choices {
        let runs = frontier(&order, &tree_children, &token_covers, drops);
        let proof = prove(&runs, usage);
        proven = proven.at_least(&proof.tokens);
        withdrawn.extend(proof.withdrawn);
        counted |= proof.counted;
    }
    for drops in &cost_choices {
        let runs = frontier(&order, &tree_children, &cost_covers, drops);
        let proof = prove(&runs, usage);
        proven_cost = proven_cost.max(proof.cost);
        cost_withdrawn |= proof.cost_withdrawn;
        priced |= proof.priced;
        counted |= proof.counted;
    }
    if token_cut || cost_cut {
        warnings.push(
            "coverage_choice_truncated: 累计读数的可选计法过多，只比较了其中一部分，观测值可能低于证据能证明的值，完整值未知".to_owned(),
        );
        if let Some(t) = tokens.as_mut() {
            *t = t.unknown();
        }
        cost_withdrawn = true;
    }
    if counted {
        let mut raised = tokens.map_or(proven.unknown(), |t| t.at_least(&proven));
        for name in &withdrawn {
            if let Some(i) = crate::usage::FIELD_NAMES.iter().position(|n| n == name) {
                raised.exact[i] = None;
            }
        }
        let mut conflicts: Vec<&str> = withdrawn.iter().copied().collect();
        for name in raised.withdraw_contradicted(Semantics::ANY) {
            if !conflicts.contains(&name) {
                conflicts.push(name);
            }
        }
        tokens = Some(raised);
        if priced {
            let mut raised = cost.unwrap_or_else(Cost::evidence);
            raised.lo = raised.lo.max(proven_cost);
            raised.priced = true;
            if cost_withdrawn {
                raised.exact = None;
            }
            if withdraw_cost(&mut raised) || cost_withdrawn {
                conflicts.push("estimated_cost_usd");
            }
            cost = Some(raised);
        } else if let Some(stated) = cost.as_mut().filter(|_| cost_withdrawn) {
            // A model whose counter proves usage that nothing prices.
            if stated.exact.take().is_some() {
                conflicts.push("estimated_cost_usd");
            }
        }
        if !conflicts.is_empty() {
            warnings.push(format!(
                "coverage_bounds_conflict: 任务的完整值低于累计读数已证明的下界（{}），这些字段的完整值未知",
                conflicts.join(", ")
            ));
        }
    }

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
            model: None,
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
