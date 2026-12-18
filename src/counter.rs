//! Attribution of cumulative counter readings to the records that observed them.
//!
//! A cumulative counter only grows. Each reading states the counter's value at
//! one upstream moment, so the growth between two distinct values belongs to
//! the earliest reading of the larger value. The attribution is a pure
//! function of the set of readings: it never depends on the order or the
//! batches in which they arrived.
//!
//! Each usage field is attributed on its own, because upstream records may
//! report a subset of fields. A share is an exact value when the evidence
//! proves it, and otherwise a range: a proven lower bound with an upper bound
//! when one is known.

use std::collections::{BTreeMap, BTreeSet};

use crate::schema::NormalizedUsage;
pub use crate::usage::FIELDS;
use crate::usage::{
    Bounds, CACHE_READ, CACHE_WRITE, FIELD_NAMES, INPUT, OUTPUT, REASONING, UNCACHED, usage_of,
};

/// One cumulative reading of a counter stream.
#[derive(Clone, Copy, Debug)]
pub struct Reading<'a> {
    /// Record identity; breaks ties deterministically inside one Run.
    pub id: &'a str,
    pub run_id: &'a str,
    /// Upstream time of the reading, when known.
    pub order_ms: Option<i64>,
    /// The reading states that the counter started at zero.
    pub fresh: bool,
    pub usage: &'a NormalizedUsage,
}

/// A token amount: exact when `lo == hi`, otherwise at least `lo` and at most
/// `hi` when `hi` is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bound {
    pub lo: u64,
    pub hi: Option<u64>,
}

impl Bound {
    pub const fn exact(value: u64) -> Self {
        Self {
            lo: value,
            hi: Some(value),
        }
    }

    /// Anything from zero up to this amount's upper bound.
    const fn widened(self) -> Self {
        Self { lo: 0, hi: self.hi }
    }

    pub fn exact_value(self) -> Option<u64> {
        (self.hi == Some(self.lo)).then_some(self.lo)
    }
}

/// The part of a counter that one reading accounts for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Share {
    /// Growth per field; `None` when the reading does not disclose the field.
    pub fields: [Option<Bound>; FIELDS],
    /// The stream has no reading that states its starting value.
    pub missing_initial_baseline: bool,
    /// The earliest reading of a value is not unique across Runs.
    pub ambiguous_order: bool,
    /// Upstream time contradicts the growing values.
    pub order_conflict: bool,
    /// Readings may exist that could not be read.
    pub unseen_readings: bool,
    /// A reading of another Run omits a field while the counter may have
    /// been growing in it, so that growth is a range.
    pub undisclosed_growth: bool,
}

impl Share {
    /// The fields whose share is proven exactly.
    pub fn exact(&self) -> NormalizedUsage {
        self.usage_with(|bound| bound.exact_value())
    }

    /// The proven lower bound of every disclosed field.
    pub fn lower(&self) -> NormalizedUsage {
        self.usage_with(|bound| Some(bound.lo))
    }

    /// Whether every disclosed field is exact.
    pub fn is_exact(&self) -> bool {
        self.fields
            .iter()
            .flatten()
            .all(|bound| bound.exact_value().is_some())
    }

    fn usage_with(&self, value: impl Fn(Bound) -> Option<u64>) -> NormalizedUsage {
        usage_of(self.fields.map(|bound| bound.and_then(&value)))
    }

    /// The share as usage bounds, before the constraints of its source.
    pub fn bounds(&self) -> Bounds {
        Bounds {
            exact: self.fields.map(|bound| bound.and_then(Bound::exact_value)),
            lower: self.fields.map(|bound| bound.map(|b| b.lo)),
        }
    }
}

fn get(usage: &NormalizedUsage, field: usize) -> Option<u64> {
    crate::usage::fields(usage)[field]
}

/// Attribute the growth of one counter stream to its readings, in input
/// order. With `unseen`, readings of the stream may exist that could not be
/// read, so no growth is proven beyond zero.
pub fn attribute(readings: &[Reading<'_>], unseen: bool) -> Vec<Share> {
    attribute_with(readings, unseen, hidden_growth)
}

/// A resumed output prefix and the representative of its reasoning group.
/// The storage tie-breaker may put the latter on a larger output reading.
/// Align them for reporting only, before applying the subset constraint.
pub(crate) fn initial_output(
    readings: &[Reading<'_>],
    shares: &mut [Share],
) -> Option<(usize, usize)> {
    let upper = readings
        .iter()
        .filter_map(|r| r.usage.output_tokens)
        .min()?;
    let first = || {
        readings
            .iter()
            .enumerate()
            .filter(|(_, r)| r.usage.output_tokens == Some(upper))
    };
    let (output, owner) = first().find(|(i, _)| {
        shares[*i].missing_initial_baseline
            && shares[*i].fields[OUTPUT]
                == Some(Bound {
                    lo: 0,
                    hi: Some(upper),
                })
    })?;
    // The first output group must already contain the reasoning prefix.
    // A delta of the same size at a different cumulative value is unrelated.
    let count = first()
        .filter(|(_, r)| r.run_id == owner.run_id)
        .find_map(|(_, r)| r.usage.reasoning_output_tokens)?;
    if count == 0 || count > upper {
        return None;
    }
    let reasoning = readings.iter().zip(&*shares).position(|(r, share)| {
        r.usage.reasoning_output_tokens == Some(count)
            && share.fields[REASONING] == Some(Bound::exact(count))
    })?;
    // The prefix moves from `reasoning` to `output`, even if the output
    // representative omitted reasoning. Every other reading of this
    // output value in the Run has zero growth. Apply the report's subset
    // rule before deciding whether its reasoning share is still unknown.
    if first().any(|(i, r)| {
        r.usage.reasoning_output_tokens.is_some_and(|n| n != count)
            || (r.run_id == owner.run_id
                && i != output
                && i != reasoning
                && shares[i].bounds().for_report(None).exact[REASONING] != Some(0))
    }) {
        return None;
    }
    if owner.run_id != readings[reasoning].run_id
        || readings.iter().zip(&*shares).any(|(r, share)| {
            (r.usage.output_tokens == Some(upper) || r.usage.reasoning_output_tokens == Some(count))
                && (share.ambiguous_order
                    || share.order_conflict
                    || share.unseen_readings
                    || share.undisclosed_growth)
        })
    {
        return None;
    }
    if output != reasoning {
        shares[reasoning].fields[REASONING] = Some(Bound::exact(0));
        shares[output].fields[REASONING] = Some(Bound::exact(count));
    }
    Some((output, reasoning))
}

/// The growth a Task can prove for one field. Keep the cumulative endpoints
/// even for a field with no ties, since it can constrain a shared increment.
struct FieldGrowth {
    steps: BTreeMap<u64, u64>,
    joint: Option<Bound>,
}

impl FieldGrowth {
    fn between(&self, from: u64, to: u64) -> u64 {
        use std::ops::Bound::{Excluded, Included};

        self.steps
            .range((Excluded(from), Included(to)))
            .map(|(_, n)| n)
            .sum()
    }
}

fn field_growth(
    readings: &[Reading<'_>],
    selected: &[Option<Bounds>],
    field: usize,
    shares: &mut [Share],
) -> FieldGrowth {
    let mut steps = BTreeMap::new();
    // Omission flags belong to one field. Hidden input growth says
    // nothing about the visibility of an output increment.
    shares.fill(Share::default());
    let mut ties = Vec::new();
    attribute_field(readings, field, shares, hidden_growth, |amount, group| {
        if group.candidates.iter().all(|&i| selected[i].is_some()) {
            ties.push((group.value, amount, group.candidates.clone()));
        }
    });

    let mut sum = 0;
    let mut counted = vec![false; readings.len()];
    for (value, amount, ids) in ties {
        // A Run omitting the field inside the growth window could
        // also own part of this increment.
        if ids.iter().any(|&i| shares[i].undisclosed_growth) {
            continue;
        }
        steps.insert(value, amount);
        sum += amount;
        for i in ids {
            counted[i] = true;
        }
    }
    let shared = sum > 0;
    let mut exact = true;
    for (i, bounds) in selected.iter().enumerate() {
        let Some(bounds) = bounds else { continue };
        if counted[i] {
            continue;
        }
        // Keep the original growth of unambiguous groups too. The
        // projected lower bound may already include a different field.
        let Some(raw) = shares[i].fields[field] else {
            continue;
        };
        if raw.lo > 0
            && let Some(value) = get(readings[i].usage, field)
        {
            steps.insert(value, raw.lo);
        }
        if let Some(n) = bounds.exact[field] {
            sum += n;
            continue;
        }
        // An omission outside all growth windows contributes zero
        // even if a subset was attributed to this record. An actual
        // reading whose exact value was withdrawn stays uncertain.
        sum += raw.lo;
        if get(readings[i].usage, field).is_some() || raw != Bound::exact(0) {
            exact = false;
        }
    }
    FieldGrowth {
        steps,
        joint: shared.then_some(Bound {
            lo: sum,
            hi: exact.then_some(sum),
        }),
    }
}

/// A reading that discloses both counters separates earlier growth of
/// *both* fields from later growth. Between two such readings the subset
/// may overlap the whole. Across that boundary the contributions add.
fn subset_bound(
    readings: &[Reading<'_>],
    growth: &[FieldGrowth; FIELDS],
    whole: usize,
    part: usize,
) -> (u64, bool) {
    let boundaries: BTreeSet<_> = readings
        .iter()
        .filter_map(|r| Some((get(r.usage, whole)?, get(r.usage, part)?)))
        .collect();
    let (mut before, mut subset_before) = (0, 0);
    let mut lower = 0;
    let mut conflict = false;
    for (value, subset) in boundaries {
        if subset < subset_before {
            // The two counters cannot both be monotone. Do not split at
            // incompatible boundaries or count an increment twice.
            return (0, true);
        }
        let own = growth[whole].between(before, value);
        let included = growth[part].between(subset_before, subset);
        // Check the stream's actual increments even if the Task cannot
        // claim the whole subset. Only selected growth raises its bound.
        if own > 0 || included > 0 {
            conflict |= subset - subset_before > value - before;
        }
        lower += own.max(included);
        (before, subset_before) = (value, subset);
    }
    // A later reading can omit the whole, leaving no upper bound.
    lower += growth[whole]
        .between(before, u64::MAX)
        .max(growth[part].between(subset_before, u64::MAX));
    (lower, conflict)
}

/// The selected direct records of a single stream, counted together.
/// `None` in the selection excludes an observation from the sum, never
/// from the ordering, growth windows or search for potential owners.
pub(crate) fn joint_usage(
    readings: &[Reading<'_>],
    selected: &[Option<Bounds>],
) -> Option<(Bounds, Vec<&'static str>)> {
    let mut total = selected
        .iter()
        .flatten()
        .copied()
        .reduce(|a, b| a.add(&b))?;
    let mut shares = vec![Share::default(); readings.len()];
    let growth: [_; FIELDS] =
        std::array::from_fn(|field| field_growth(readings, selected, field, &mut shares));
    if growth.iter().all(|g| g.joint.is_none()) {
        return None;
    }
    for (field, g) in growth.iter().enumerate() {
        if let Some(bound) = g.joint {
            total.lower[field] = total.lower[field].max(Some(bound.lo));
            total.exact[field] = bound.exact_value();
        }
    }

    let mut conflicts = Vec::new();
    for (whole, part) in [
        (OUTPUT, REASONING),
        (INPUT, UNCACHED),
        (INPUT, CACHE_READ),
        (INPUT, CACHE_WRITE),
    ] {
        if growth[whole].joint.is_none() && growth[part].joint.is_none() {
            continue;
        }
        let (lower, conflict) = subset_bound(readings, &growth, whole, part);
        total.lower[whole] = total.lower[whole].max(Some(lower));
        if conflict {
            total.exact[whole] = None;
            conflicts.push(FIELD_NAMES[whole]);
        }
    }
    let (bounds, withdrawn) = total.close(crate::usage::Semantics::ANY);
    conflicts.extend(withdrawn);
    Some((bounds, conflicts))
}

/// How readings that omit a field are attributed; see [`hidden_growth`].
type Hidden = fn(&[Reading<'_>], usize, &[Group], &dyn Fn(usize, usize) -> Bound, &mut [Share]);

fn attribute_with(readings: &[Reading<'_>], unseen: bool, hidden: Hidden) -> Vec<Share> {
    let mut shares: Vec<Share> = vec![Share::default(); readings.len()];
    for field in 0..FIELDS {
        attribute_field(readings, field, &mut shares, hidden, |_, _| {});
    }
    if unseen {
        for share in &mut shares {
            share.unseen_readings = true;
            for bound in share.fields.iter_mut().flatten() {
                *bound = bound.widened();
            }
        }
    }
    shares
}

/// Readings of one value.
struct Group {
    value: u64,
    members: Vec<usize>,
    /// Members that may be the earliest reading of the value.
    candidates: Vec<usize>,
    earliest: Option<i64>,
    latest: Option<i64>,
}

fn attribute_field(
    readings: &[Reading<'_>],
    field: usize,
    shares: &mut [Share],
    hidden: Hidden,
    mut joint: impl FnMut(u64, &Group),
) {
    let mut by_value: BTreeMap<u64, Vec<usize>> = BTreeMap::new();
    for (idx, reading) in readings.iter().enumerate() {
        if let Some(value) = get(reading.usage, field) {
            by_value.entry(value).or_default().push(idx);
            shares[idx].fields[field] = Some(Bound::exact(0));
        }
    }
    let groups: Vec<Group> = by_value
        .into_iter()
        .map(|(value, members)| {
            let times = || members.iter().filter_map(|&idx| readings[idx].order_ms);
            let earliest = times().min();
            let latest = times().max();
            // Readings without a time may precede the earliest known one.
            let candidates = members
                .iter()
                .copied()
                .filter(|&idx| match (readings[idx].order_ms, earliest) {
                    (Some(time), Some(min)) => time == min,
                    _ => true,
                })
                .collect();
            Group {
                value,
                members,
                candidates,
                earliest,
                latest,
            }
        })
        .collect();
    let Some(first) = groups.first() else { return };
    // Any reading that states a fresh start is evidence; one that does not
    // only lacks it.
    let fresh_start = first.members.iter().any(|&idx| readings[idx].fresh);

    // Growth of the groups `from..=to` together.
    let growth = |from: usize, to: usize| -> Bound {
        if from > 0 {
            Bound::exact(groups[to].value - groups[from - 1].value)
        } else if fresh_start {
            Bound::exact(groups[to].value)
        } else {
            Bound {
                lo: 0,
                hi: Some(groups[to].value),
            }
        }
    };

    // Conflict spans are disjoint and ordered, so each group is marked once.
    let spans = conflict_spans(&groups);
    let mut in_span = vec![false; groups.len()];
    for &(from, to) in &spans {
        in_span[from..=to].fill(true);
    }
    for &(from, to) in &spans {
        let members: Vec<usize> = groups[from..=to]
            .iter()
            .flat_map(|group| group.members.iter().copied())
            .collect();
        let runs: BTreeSet<&str> = members.iter().map(|&idx| readings[idx].run_id).collect();
        for &idx in &members {
            shares[idx].order_conflict = true;
        }
        if runs.len() == 1 {
            // One Run holds the whole span, so its total stays exact.
            for (offset, group) in groups[from..=to].iter().enumerate() {
                let owner = first_by_id(readings, &group.members);
                assign(shares, owner, field, growth(from + offset, from + offset));
            }
        } else {
            let span = growth(from, to).widened();
            for run in runs {
                let owned: Vec<usize> = members
                    .iter()
                    .copied()
                    .filter(|&idx| readings[idx].run_id == run)
                    .collect();
                assign(shares, first_by_id(readings, &owned), field, span);
            }
        }
    }

    for (g, group) in groups.iter().enumerate() {
        if in_span[g] {
            continue;
        }
        let runs: BTreeSet<&str> = group
            .candidates
            .iter()
            .map(|&idx| readings[idx].run_id)
            .collect();
        if runs.len() == 1 {
            assign(
                shares,
                first_by_id(readings, &group.candidates),
                field,
                growth(g, g),
            );
        } else {
            if let Some(amount) = growth(g, g).exact_value().filter(|&n| n > 0) {
                joint(amount, group);
            }
            for &idx in &group.candidates {
                shares[idx].ambiguous_order = true;
            }
            for run in runs {
                let owned: Vec<usize> = group
                    .candidates
                    .iter()
                    .copied()
                    .filter(|&idx| readings[idx].run_id == run)
                    .collect();
                assign(
                    shares,
                    first_by_id(readings, &owned),
                    field,
                    growth(g, g).widened(),
                );
            }
        }
    }
    if !fresh_start {
        // The first value's growth is unknown: the readings that carry it
        // report the missing baseline.
        for &idx in &first.members {
            if shares[idx].fields[field].is_some_and(|bound| bound.exact_value() != Some(0)) {
                shares[idx].missing_initial_baseline = true;
            }
        }
    }
    hidden(readings, field, &groups, &growth, shares);
}

/// Readings that omit a field the stream discloses.
///
/// The counter grew from one value to the next after the last reading of
/// the smaller value and no later than the earliest reading of the larger
/// one; readings at the same time have no proven order, so both ends of
/// that window are included. The growth goes to a Run that may have been
/// first to read the larger value. An omitting reading of any other Run
/// that may lie in the window may have seen part of the growth without
/// disclosing it: the growth is then only proven from zero, and the
/// omitting reading's share is a range up to it. An omitting reading that
/// may follow the last reading of the largest value may have seen growth
/// that no reading discloses, so its share has no upper bound. Outside
/// every such window an omitting reading saw no growth, so its share is
/// exactly zero.
///
/// Omitting readings are indexed by Run and time, so each window visits
/// only the readings that may lie in it: the work is near linear in the
/// number of readings for a fixed number of Runs.
fn hidden_growth(
    readings: &[Reading<'_>],
    field: usize,
    groups: &[Group],
    growth: &dyn Fn(usize, usize) -> Bound,
    shares: &mut [Share],
) {
    /// The omitting readings of one Run: those with a time, by time, and
    /// those without one.
    #[derive(Default)]
    struct Omitting {
        timed: Vec<(i64, usize)>,
        untimed: Vec<usize>,
        /// Growth that `timed[i..]` may have seen, as differences.
        added: Vec<u128>,
        /// Some window may hold the untimed readings.
        untimed_hidden: bool,
    }
    let mut by_run: BTreeMap<&str, Omitting> = BTreeMap::new();
    for (idx, reading) in readings.iter().enumerate() {
        if get(reading.usage, field).is_some() {
            continue;
        }
        shares[idx].fields[field] = Some(Bound::exact(0));
        let run = by_run.entry(reading.run_id).or_default();
        match reading.order_ms {
            Some(time) => run.timed.push((time, idx)),
            None => run.untimed.push(idx),
        }
    }
    if by_run.is_empty() {
        return;
    }
    for run in by_run.values_mut() {
        run.timed.sort_unstable();
        run.added = vec![0; run.timed.len() + 1];
    }
    for (g, group) in groups.iter().enumerate() {
        let span = growth(g, g);
        let Some(amount) = span.hi.filter(|&hi| hi > 0) else {
            continue;
        };
        let after = g.checked_sub(1).and_then(|prev| groups[prev].latest);
        let owners: BTreeSet<&str> = group
            .candidates
            .iter()
            .map(|&idx| readings[idx].run_id)
            .collect();
        let mut seen = false;
        for (run_id, run) in by_run.iter_mut() {
            if owners.contains(run_id) {
                continue;
            }
            let from = after.map_or(0, |a| run.timed.partition_point(|&(t, _)| t < a));
            let to = group.earliest.map_or(run.timed.len(), |e| {
                run.timed.partition_point(|&(t, _)| t <= e)
            });
            if from < to {
                run.added[from] = run.added[from].wrapping_add(u128::from(amount));
                run.added[to] = run.added[to].wrapping_sub(u128::from(amount));
                seen = true;
            }
            if !run.untimed.is_empty() {
                run.untimed_hidden = true;
                seen = true;
            }
        }
        if seen {
            for &idx in &group.members {
                if let Some(bound) = shares[idx].fields[field].as_mut()
                    && bound.hi != Some(0)
                {
                    *bound = bound.widened();
                    shares[idx].undisclosed_growth = true;
                }
            }
        }
    }
    let last = groups.last().and_then(|group| group.latest);
    for run in by_run.values() {
        let mut added = 0u128;
        for (i, &(time, idx)) in run.timed.iter().enumerate() {
            // Every window adds a positive growth, so a reading inside any
            // window has a positive sum.
            added = added.wrapping_add(run.added[i]);
            let bound = shares[idx].fields[field].as_mut().expect("set above");
            if added > 0 {
                bound.hi = u64::try_from(added).ok();
                shares[idx].undisclosed_growth = true;
            }
            if last.is_none_or(|l| time >= l) {
                bound.hi = None;
            }
        }
        // An untimed reading may also follow the last reading.
        for &idx in &run.untimed {
            let bound = shares[idx].fields[field].as_mut().expect("set above");
            bound.hi = None;
            shares[idx].undisclosed_growth |= run.untimed_hidden;
        }
    }
}

/// Give `owner` the `growth` of `field`.
fn assign(shares: &mut [Share], owner: usize, field: usize, growth: Bound) {
    shares[owner].fields[field] = Some(growth);
}

/// The reading with the smallest identity: a deterministic choice inside one
/// Run, which never changes the Run's total.
fn first_by_id(readings: &[Reading<'_>], members: &[usize]) -> usize {
    members
        .iter()
        .copied()
        .min_by_key(|&idx| readings[idx].id)
        .expect("a group has members")
}

/// Ranges of groups that time and value cannot order: a group whose earliest
/// reading is earlier than a reading of a smaller value conflicts with every
/// group from that one up to itself. Overlapping ranges are merged.
fn conflict_spans(groups: &[Group]) -> Vec<(usize, usize)> {
    let mut spans: Vec<(usize, usize)> = Vec::new();
    // `latest_so_far[i]` is the latest time among groups `0..=i`. It never
    // decreases, so the first group later than a time is found by bisection,
    // and a group in time order is passed over in constant time.
    let mut latest_so_far: Vec<Option<i64>> = Vec::with_capacity(groups.len());
    for (g, group) in groups.iter().enumerate() {
        let before = latest_so_far.last().copied().flatten();
        latest_so_far.push(before.max(group.latest));
        let Some(earliest) = group.earliest else {
            continue;
        };
        if before.is_none_or(|latest| latest <= earliest) {
            continue;
        }
        let from = latest_so_far[..g]
            .partition_point(|latest| latest.is_none_or(|latest| latest <= earliest));
        let mut span = (from, g);
        while let Some(&last) = spans.last() {
            if span.0 > last.1 {
                break;
            }
            span.0 = span.0.min(last.0);
            spans.pop();
        }
        spans.push(span);
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;

    fn usage(input: u64) -> NormalizedUsage {
        NormalizedUsage {
            input_tokens: Some(input),
            ..NormalizedUsage::default()
        }
    }

    fn only(input: Option<u64>, output: Option<u64>) -> NormalizedUsage {
        NormalizedUsage {
            input_tokens: input,
            output_tokens: output,
            ..NormalizedUsage::default()
        }
    }

    #[derive(Debug)]
    struct Case {
        id: &'static str,
        run: &'static str,
        at: Option<i64>,
        fresh: bool,
        usage: NormalizedUsage,
    }

    fn case(id: &'static str, run: &'static str, at: Option<i64>, input: u64) -> Case {
        Case {
            id,
            run,
            at,
            fresh: true,
            usage: usage(input),
        }
    }

    fn run(cases: &[Case]) -> Vec<Share> {
        let readings: Vec<Reading<'_>> = cases
            .iter()
            .map(|c| Reading {
                id: c.id,
                run_id: c.run,
                order_ms: c.at,
                fresh: c.fresh,
                usage: &c.usage,
            })
            .collect();
        attribute(&readings, false)
    }

    fn inputs(shares: &[Share]) -> Vec<Option<u64>> {
        shares.iter().map(|s| s.exact().input_tokens).collect()
    }

    /// Every permutation of the readings yields the same share per reading.
    fn assert_permutation_invariant(cases: Vec<Case>) {
        let expected = run(&cases);
        let n = cases.len();
        let mut order: Vec<usize> = (0..n).collect();
        // Heap's algorithm over indices.
        let mut c = vec![0usize; n];
        let mut i = 0;
        while i < n {
            if c[i] < i {
                if i % 2 == 0 {
                    order.swap(0, i);
                } else {
                    order.swap(c[i], i);
                }
                let permuted: Vec<Case> = order
                    .iter()
                    .map(|&k| Case {
                        id: cases[k].id,
                        run: cases[k].run,
                        at: cases[k].at,
                        fresh: cases[k].fresh,
                        usage: cases[k].usage.clone(),
                    })
                    .collect();
                let shares = run(&permuted);
                for (pos, &k) in order.iter().enumerate() {
                    assert_eq!(shares[pos], expected[k], "permutation {order:?}");
                }
                c[i] += 1;
                i = 0;
            } else {
                c[i] = 0;
                i += 1;
            }
        }
    }

    /// [`hidden_growth`] by its definition: every window visits every
    /// omitting reading.
    fn hidden_by_definition(
        readings: &[Reading<'_>],
        field: usize,
        groups: &[Group],
        growth: &dyn Fn(usize, usize) -> Bound,
        shares: &mut [Share],
    ) {
        let omitting: Vec<usize> = (0..readings.len())
            .filter(|&idx| get(readings[idx].usage, field).is_none())
            .collect();
        for &idx in &omitting {
            shares[idx].fields[field] = Some(Bound::exact(0));
        }
        for (g, group) in groups.iter().enumerate() {
            let Some(amount) = growth(g, g).hi.filter(|&hi| hi > 0) else {
                continue;
            };
            let after = g.checked_sub(1).and_then(|prev| groups[prev].latest);
            let owners: BTreeSet<&str> = group
                .candidates
                .iter()
                .map(|&idx| readings[idx].run_id)
                .collect();
            let inside: Vec<usize> = omitting
                .iter()
                .copied()
                .filter(|&idx| {
                    let time = readings[idx].order_ms;
                    !owners.contains(readings[idx].run_id)
                        && time.zip(after).is_none_or(|(t, a)| t >= a)
                        && time.zip(group.earliest).is_none_or(|(t, e)| t <= e)
                })
                .collect();
            if inside.is_empty() {
                continue;
            }
            for &idx in &group.members {
                if let Some(bound) = shares[idx].fields[field].as_mut()
                    && bound.hi != Some(0)
                {
                    *bound = bound.widened();
                    shares[idx].undisclosed_growth = true;
                }
            }
            for idx in inside {
                let bound = shares[idx].fields[field].as_mut().unwrap();
                bound.hi = bound.hi.map(|hi| hi + amount);
                shares[idx].undisclosed_growth = true;
            }
        }
        let last = groups.last().and_then(|group| group.latest);
        for idx in omitting {
            if readings[idx]
                .order_ms
                .is_none_or(|t| last.is_none_or(|l| t >= l))
            {
                shares[idx].fields[field].as_mut().unwrap().hi = None;
            }
        }
    }

    #[test]
    fn indexed_windows_attribute_as_the_definition_does() {
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = |n: u64| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed % n
        };
        for _ in 0..400 {
            let size = 1 + next(9) as usize;
            let mut cases = Vec::new();
            let mut total = [0u64; 2];
            for i in 0..size {
                for value in &mut total {
                    *value += next(3);
                }
                let shown = |k: usize, coin: u64| (coin != 0).then_some(total[k]);
                let (a, b) = (next(3), next(3));
                cases.push(Case {
                    usage: only(shown(0, a), shown(1, b)),
                    ..case(
                        Box::leak(format!("x{i}").into_boxed_str()),
                        ["a", "b", "c"][next(3) as usize],
                        (next(4) != 0).then(|| next(6) as i64),
                        0,
                    )
                });
            }
            let readings: Vec<Reading<'_>> = cases
                .iter()
                .map(|c| Reading {
                    id: c.id,
                    run_id: c.run,
                    order_ms: c.at,
                    fresh: c.fresh,
                    usage: &c.usage,
                })
                .collect();
            assert_eq!(
                attribute(&readings, false),
                attribute_with(&readings, false, hidden_by_definition),
                "{cases:?}"
            );
        }
    }

    #[test]
    fn a_late_reading_of_a_value_never_proves_who_saw_its_growth() {
        // A reads 0 and then 20; B omits the field between them.
        let base = || {
            vec![
                Case {
                    usage: only(Some(0), Some(0)),
                    ..case("a1", "a", Some(10), 0)
                },
                Case {
                    usage: only(None, Some(0)),
                    ..case("b1", "b", Some(20), 0)
                },
                Case {
                    usage: only(Some(20), Some(0)),
                    ..case("a2", "a", Some(30), 0)
                },
            ]
        };
        let input = |shares: &[Share], i: usize| shares[i].exact().input_tokens;
        let shares = run(&base());
        assert_eq!((input(&shares, 2), input(&shares, 1)), (None, None));
        // B reports the value later: it cannot have been first to read it,
        // so the growth stays unresolved, and B's late reading adds zero.
        let mut late = base();
        late.push(Case {
            usage: only(Some(20), Some(0)),
            ..case("b2", "b", Some(40), 0)
        });
        let shares = run(&late);
        assert_eq!((input(&shares, 2), input(&shares, 1)), (None, None));
        assert_eq!(input(&shares, 3), Some(0));
        // A reading at the same millisecond as the value has no proven order.
        let mut same = base();
        same[1].at = Some(30);
        let shares = run(&same);
        assert_eq!((input(&shares, 2), input(&shares, 1)), (None, None));
    }

    #[test]
    fn growth_goes_to_the_earliest_reading_of_each_value() {
        let shares = run(&[
            case("a", "r1", Some(10), 100),
            case("b", "r2", Some(20), 150),
            case("c", "r2", Some(30), 150),
            case("d", "r1", Some(40), 165),
        ]);
        assert_eq!(inputs(&shares), [Some(100), Some(50), Some(0), Some(15)]);
        assert!(
            shares
                .iter()
                .all(|s| !s.ambiguous_order && !s.order_conflict)
        );
    }

    #[test]
    fn incomparable_readings_are_not_ordered_by_identity() {
        // One reading lacks the field the other has: neither orders the other.
        let mut cases = vec![case("a", "r1", None, 100), case("b", "r2", None, 0)];
        cases[1].usage = NormalizedUsage {
            output_tokens: Some(7),
            ..NormalizedUsage::default()
        };
        let shares = run(&cases);
        // Either reading may come first, and each omits the field the other
        // discloses: the other Run may have seen part of each first growth.
        assert_eq!(shares[0].exact().input_tokens, None);
        assert_eq!(shares[0].lower().input_tokens, Some(0));
        assert_eq!(shares[1].exact().output_tokens, None);
        assert_eq!(shares[1].exact().input_tokens, None);
        assert!(shares.iter().all(|s| s.undisclosed_growth));
    }

    #[test]
    fn equal_readings_of_different_runs_without_time_are_ambiguous() {
        let shares = run(&[
            case("a", "r1", Some(10), 100),
            case("b", "r1", None, 150),
            case("c", "r2", None, 150),
        ]);
        assert_eq!(inputs(&shares), [Some(100), None, None]);
        assert!(shares[1].ambiguous_order && shares[2].ambiguous_order);
        assert!(!shares[0].ambiguous_order);
    }

    #[test]
    fn equal_readings_at_one_time_in_different_runs_are_ambiguous() {
        let shares = run(&[
            case("a", "r1", Some(10), 150),
            case("b", "r2", Some(10), 150),
        ]);
        assert_eq!(inputs(&shares), [None, None]);
        assert!(shares.iter().all(|s| s.ambiguous_order));
    }

    #[test]
    fn equal_readings_in_one_run_share_once() {
        let shares = run(&[case("b", "r1", None, 150), case("a", "r1", None, 150)]);
        assert_eq!(inputs(&shares), [Some(0), Some(150)]);
    }

    #[test]
    fn time_contradicting_value_across_runs_leaves_each_run_a_range() {
        // A reports 10 at 200 ms, B reports 15 at 100 ms.
        let shares = run(&[
            case("a", "r1", Some(200), 10),
            case("b", "r2", Some(100), 15),
        ]);
        assert_eq!(inputs(&shares), [None, None]);
        for share in &shares {
            assert!(share.order_conflict);
            assert_eq!(
                share.fields[0],
                Some(Bound {
                    lo: 0,
                    hi: Some(15)
                })
            );
            assert_eq!(share.lower().input_tokens, Some(0));
        }
    }

    #[test]
    fn time_contradicting_value_in_one_run_keeps_the_run_total() {
        let shares = run(&[
            case("a", "r1", Some(200), 10),
            case("b", "r1", Some(100), 15),
            case("c", "r2", Some(300), 20),
        ]);
        assert_eq!(inputs(&shares), [Some(10), Some(5), Some(5)]);
        assert!(shares[0].order_conflict && shares[1].order_conflict);
        assert!(!shares[2].order_conflict);
    }

    #[test]
    fn a_fresh_start_is_decided_by_every_reading_of_the_first_value() {
        // Two readings of one Run at one time; only one states a fresh start.
        // Swapping their identities must not change the Run's share.
        for (fresh, stale) in [("a", "b"), ("b", "a")] {
            let mut cases = vec![
                case(fresh, "r1", Some(10), 10),
                case(stale, "r1", Some(10), 10),
            ];
            cases[1].fresh = false;
            let shares = run(&cases);
            let total: u64 = shares.iter().filter_map(|s| s.exact().input_tokens).sum();
            assert_eq!(total, 10);
            assert!(
                shares
                    .iter()
                    .all(|s| s.is_exact() && !s.missing_initial_baseline)
            );
        }
    }

    #[test]
    fn unseen_readings_leave_only_a_lower_bound_of_zero() {
        let cases = [case("a", "r1", Some(10), 10), case("b", "r2", Some(20), 15)];
        let readings: Vec<Reading<'_>> = cases
            .iter()
            .map(|c| Reading {
                id: c.id,
                run_id: c.run,
                order_ms: c.at,
                fresh: c.fresh,
                usage: &c.usage,
            })
            .collect();
        let shares = attribute(&readings, true);
        assert_eq!(shares[1].fields[0], Some(Bound { lo: 0, hi: Some(5) }));
        assert!(shares.iter().all(|s| s.unseen_readings && !s.is_exact()));
    }

    #[test]
    fn a_stream_without_known_start_keeps_its_first_value_as_baseline() {
        let mut cases = vec![
            case("a", "r1", Some(10), 150),
            case("b", "r1", Some(20), 165),
        ];
        cases[0].fresh = false;
        let shares = run(&cases);
        assert_eq!(inputs(&shares), [None, Some(15)]);
        assert!(shares[0].missing_initial_baseline);
    }

    #[test]
    fn readings_order_each_field_on_its_own() {
        // Shared fields force input 1 -> (input 2, output 1) -> output 2.
        let cases = || {
            vec![
                Case {
                    usage: only(Some(1), None),
                    ..case("x1", "a", None, 0)
                },
                Case {
                    usage: only(None, Some(2)),
                    ..case("x2", "a", None, 0)
                },
                Case {
                    usage: only(Some(2), Some(1)),
                    ..case("y", "b", None, 0)
                },
            ]
        };
        let shares = run(&cases());
        let per_run = |run: &str| {
            cases()
                .iter()
                .zip(&shares)
                .filter(|(c, _)| c.run == run)
                .fold((0, 0), |(i, o), (_, s)| {
                    (
                        i + s.exact().input_tokens.unwrap_or(0),
                        o + s.exact().output_tokens.unwrap_or(0),
                    )
                })
        };
        // Without times, `x1` of Run a, which omits output, may precede `y`,
        // and `x2`, which omits input, may lie between `x1` and `y`: each
        // growth of Run b may have been seen by Run a without disclosure.
        assert_eq!(per_run("a"), (1, 1));
        assert_eq!(per_run("b"), (0, 0));
        assert!(shares.iter().all(|s| s.undisclosed_growth));
        assert!(shares.iter().all(|s| !s.ambiguous_order));
        assert_permutation_invariant(cases());
    }

    #[test]
    fn attribution_does_not_depend_on_input_order() {
        let mut stale = case("e", "r3", None, 120);
        stale.fresh = false;
        assert_permutation_invariant(vec![
            case("a", "r1", Some(10), 100),
            case("b", "r2", Some(20), 150),
            case("c", "r2", None, 150),
            case("d", "r1", Some(15), 120),
            stale,
            case("f", "r1", Some(40), 165),
        ]);
    }
}
