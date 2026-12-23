//! Token amounts as the projection and reports reason about them.
//!
//! Every usage field is a range: an exact value when the evidence proves it,
//! and always a proven lower bound. Fields constrain each other, and how they
//! do depends on the source, which declares it once in [`Semantics::of`]:
//!
//! - **Partition**: input is exactly uncached plus cache reads plus cache
//!   writes, three disjoint categories, whether or not a record discloses
//!   all of them (Claude Code, from its transcript, its OTel logs and its
//!   session events, and MiniMax Code).
//! - **Subsets**: cache reads and cache writes are parts of input that may
//!   overlap (Codex, Antigravity).
//!
//! In every source reasoning output is part of output.
//!
//! [`Bounds::close`] applies the stable projection rules, then the
//! deductions used by reports. The projection is also part of the v1 Task
//! link binding. Deductions made only for reporting must stay out of it.

use serde::{Deserialize, Serialize};

use crate::identity::{CLAUDE_EVENTS, CLAUDE_OTLP, CLAUDE_TRANSCRIPT, MCODE_SESSION};
use crate::schema::NormalizedUsage;

pub const INPUT: usize = 0;
pub const UNCACHED: usize = 1;
pub const CACHE_READ: usize = 2;
pub const CACHE_WRITE: usize = 3;
pub const OUTPUT: usize = 4;
pub const REASONING: usize = 5;
pub const FIELDS: usize = 6;

/// Field names, in field order.
pub const FIELD_NAMES: [&str; FIELDS] = [
    "input_tokens",
    "uncached_input_tokens",
    "cache_read_input_tokens",
    "cache_write_input_tokens",
    "output_tokens",
    "reasoning_output_tokens",
];

pub type Fields = [Option<u64>; FIELDS];

/// The six usage fields of a record, in field order.
pub fn fields(usage: &NormalizedUsage) -> Fields {
    [
        usage.input_tokens,
        usage.uncached_input_tokens,
        usage.cache_read_input_tokens,
        usage.cache_write_input_tokens,
        usage.output_tokens,
        usage.reasoning_output_tokens,
    ]
}

/// A usage of six fields given in field order.
pub fn usage_of(values: Fields) -> NormalizedUsage {
    let [input, uncached, cache_read, cache_write, output, reasoning] = values;
    NormalizedUsage {
        input_tokens: input,
        uncached_input_tokens: uncached,
        cache_read_input_tokens: cache_read,
        cache_write_input_tokens: cache_write,
        output_tokens: output,
        reasoning_output_tokens: reasoning,
    }
}

/// How the input categories of a source relate to its input total.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Partition,
    Subsets,
}

/// The field semantics of a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Semantics {
    pub input: Input,
}

impl Semantics {
    /// Constraints that hold for every source: a sum of usage from several
    /// sources is checked with these.
    pub const ANY: Self = Self {
        input: Input::Subsets,
    };

    pub fn of(source: &str) -> Self {
        match source {
            CLAUDE_TRANSCRIPT | CLAUDE_OTLP | CLAUDE_EVENTS | MCODE_SESSION => Self {
                input: Input::Partition,
            },
            // `opencode_session_store` publishes no input fields at all: its
            // stored input counts may be context-sized rather than metered
            // (`docs/sources/opencode_session_store.md`), so it states no
            // input semantics.
            _ => Self::ANY,
        }
    }
}

fn max(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }
}

fn add_known(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a + b),
        (a, b) => a.or(b),
    }
}

/// Exact values and proven lower bounds of six usage fields.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bounds {
    pub exact: Fields,
    pub lower: Fields,
}

impl Bounds {
    /// What a record discloses: each disclosed field is exact.
    pub fn disclosed(usage: &NormalizedUsage) -> Self {
        let exact = fields(usage);
        Self {
            exact,
            lower: exact,
        }
    }

    /// No usage at all: every field is exactly zero.
    pub const fn zero() -> Self {
        Self {
            exact: [Some(0); FIELDS],
            lower: [None; FIELDS],
        }
    }

    /// A sum: exact fields add when both are known, lower bounds add what
    /// is known.
    #[must_use]
    pub fn add(&self, other: &Self) -> Self {
        let mut out = *self;
        for i in 0..FIELDS {
            out.exact[i] = self.exact[i].zip(other.exact[i]).map(|(a, b)| a + b);
            out.lower[i] = add_known(self.lower[i], other.lower[i]);
        }
        out
    }

    /// Keep the larger proven lower bound of each field.
    #[must_use]
    pub fn at_least(mut self, other: &Self) -> Self {
        for i in 0..FIELDS {
            self.lower[i] = max(self.lower[i], other.lower[i]);
        }
        self
    }

    /// Every exact value withdrawn; lower bounds stay.
    #[must_use]
    pub fn unknown(mut self) -> Self {
        self.exact = [None; FIELDS];
        self
    }

    /// Keep, per field, only the exact value both agree on. Returns whether
    /// they agree on every field.
    pub fn agree(&mut self, other: &Self) -> bool {
        let mut all = true;
        for i in 0..FIELDS {
            if self.exact[i] != other.exact[i] {
                all = false;
                self.exact[i] = None;
            }
        }
        all
    }

    /// Apply the constraints of `semantics`. Returns the closed range and
    /// the fields whose exact value contradicted a proven lower bound.
    #[must_use]
    pub fn close(self, semantics: Semantics) -> (Self, Vec<&'static str>) {
        let (projected, conflicts) = self.project(semantics);
        (projected.for_report(None), conflicts)
    }

    /// Apply the field constraints used by the SQLite projection and v1
    /// Task link bindings. Preserve an undisclosed reasoning count, even
    /// when the output proves it must be zero.
    #[must_use]
    pub(crate) fn project(mut self, semantics: Semantics) -> (Self, Vec<&'static str>) {
        let mut conflicts = Vec::new();
        for i in 0..FIELDS {
            self.lower[i] = max(self.lower[i], self.exact[i]);
        }
        let parts = [UNCACHED, CACHE_READ, CACHE_WRITE];
        match semantics.input {
            Input::Partition => {
                // Exact categories force the total, and the total with two
                // exact categories forces the third.
                if parts.iter().all(|&p| self.exact[p].is_some()) {
                    let sum: u64 = parts.iter().filter_map(|&p| self.exact[p]).sum();
                    match self.exact[INPUT] {
                        Some(total) if total != sum => {
                            conflicts.push(FIELD_NAMES[INPUT]);
                            self.exact[INPUT] = None;
                        }
                        _ => self.exact[INPUT] = Some(sum),
                    }
                } else if let Some(total) = self.exact[INPUT] {
                    let unknown: Vec<usize> = parts
                        .iter()
                        .copied()
                        .filter(|&p| self.exact[p].is_none())
                        .collect();
                    if let [missing] = unknown[..] {
                        let known: u64 = parts.iter().filter_map(|&p| self.exact[p]).sum();
                        if let Some(rest) = total.checked_sub(known) {
                            self.exact[missing] = Some(rest);
                        }
                    }
                }
                let known = parts
                    .iter()
                    .map(|&p| self.lower[p].or(self.exact[p]))
                    .fold(None, add_known);
                self.lower[INPUT] = max(self.lower[INPUT], known);
            }
            Input::Subsets => {
                let largest = parts.iter().map(|&p| self.lower[p]).fold(None, max);
                self.lower[INPUT] = max(self.lower[INPUT], largest);
            }
        }
        self.lower[OUTPUT] = max(self.lower[OUTPUT], self.lower[REASONING]);
        for i in 0..FIELDS {
            self.lower[i] = max(self.lower[i], self.exact[i]);
        }
        for i in 0..FIELDS {
            if let (Some(exact), Some(lower)) = (self.exact[i], self.lower[i])
                && exact < lower
            {
                if !conflicts.contains(&FIELD_NAMES[i]) {
                    conflicts.push(FIELD_NAMES[i]);
                }
                self.exact[i] = None;
            }
        }
        self.pin_parts(semantics);
        (self, conflicts)
    }

    /// Apply per share, before summing. A resumed counter's first output
    /// growth cannot exceed its reading. Only reasoning attributed to that
    /// same growth can fill the range. Neither a larger lower bound nor an
    /// absent ceiling proves an exact value.
    #[must_use]
    pub(crate) fn for_report(mut self, initial_output_upper: Option<u64>) -> Self {
        if let Some(upper) = initial_output_upper
            && self.exact[OUTPUT].is_none()
            && self.lower[OUTPUT] == Some(upper)
            && self.lower[REASONING] == Some(upper)
        {
            self.exact[OUTPUT] = Some(upper);
        }
        // A zero share with undisclosed reasoning must not hide another
        // share's known count.
        if self.exact[OUTPUT] == Some(0)
            && self.exact[REASONING].is_none()
            && self.lower[REASONING].unwrap_or(0) == 0
        {
            self.exact[REASONING] = Some(0);
            self.lower[REASONING] = Some(0);
        }
        self
    }

    /// A disclosed lower bound can fill the exact whole. For input
    /// categories, account for the space taken by disjoint parts too.
    fn pin_parts(&mut self, semantics: Semantics) {
        if let (Some(output), Some(reasoning)) = (self.exact[OUTPUT], self.lower[REASONING])
            && reasoning == output
        {
            self.exact[REASONING] = Some(output);
        }
        let Some(total) = self.exact[INPUT] else {
            return;
        };
        let parts = [UNCACHED, CACHE_READ, CACHE_WRITE];
        for &p in &parts {
            if self.exact[p].is_some() {
                continue;
            }
            let room = match semantics.input {
                Input::Partition => parts
                    .iter()
                    .filter(|&&o| o != p)
                    .try_fold(total, |left, &o| {
                        left.checked_sub(self.lower[o].unwrap_or(0))
                    }),
                Input::Subsets => Some(total),
            };
            if room.is_some() && room == Some(self.lower[p].unwrap_or(0)) {
                self.exact[p] = room;
                self.lower[p] = room;
            }
        }
    }

    /// Raise the lower bounds along the constraints of `semantics` and
    /// withdraw every exact value below them, without deriving new exact
    /// values. Returns the withdrawn fields. Two alternatives compared field
    /// by field therefore differ only where the evidence differs.
    pub fn withdraw_contradicted(&mut self, semantics: Semantics) -> Vec<&'static str> {
        let (closed, conflicts) = self.close(semantics);
        self.lower = closed.lower;
        for name in &conflicts {
            if let Some(i) = FIELD_NAMES.iter().position(|n| n == name) {
                self.exact[i] = None;
            }
        }
        conflicts
    }

    pub fn exact_usage(&self) -> NormalizedUsage {
        usage_of(self.exact)
    }

    pub fn lower_usage(&self) -> NormalizedUsage {
        usage_of(self.lower)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CLAUDE: Semantics = Semantics {
        input: Input::Partition,
    };

    fn bounds(values: Fields) -> Bounds {
        Bounds::disclosed(&usage_of(values))
    }

    #[test]
    fn partition_categories_add_up_even_when_one_is_missing() {
        let (b, conflicts) = bounds([None, None, Some(2), Some(3), None, None]).close(CLAUDE);
        assert!(conflicts.is_empty());
        assert_eq!(b.lower[INPUT], Some(5));
        assert_eq!(b.exact[INPUT], None);
        let (b, _) = bounds([None, None, Some(2), Some(3), None, None]).close(Semantics::ANY);
        assert_eq!(b.lower[INPUT], Some(3));
    }

    #[test]
    fn the_total_and_two_categories_force_the_third() {
        let (b, _) = bounds([Some(13), Some(11), None, Some(0), None, None]).close(CLAUDE);
        assert_eq!(b.exact[CACHE_READ], Some(2));
        let (b, conflicts) =
            bounds([Some(13), Some(11), Some(1), Some(0), None, None]).close(CLAUDE);
        assert_eq!(conflicts, ["input_tokens"]);
        assert_eq!(b.exact[INPUT], None);
        assert_eq!(b.lower[INPUT], Some(13));
    }

    /// A part whose lower bound fills its exact whole is exact; one below
    /// it stays a lower bound.
    #[test]
    fn a_part_that_fills_its_exact_whole_is_exact() {
        let with = |exact: Fields, lower: Fields| Bounds { exact, lower }.close(CLAUDE).0;
        let some = |o: u64, r: u64| {
            with(
                [None, None, None, None, Some(o), None],
                [None, None, None, None, None, Some(r)],
            )
        };
        assert_eq!(
            (some(7, 7).exact[REASONING], some(7, 7).lower[REASONING]),
            (Some(7), Some(7))
        );
        assert_eq!(
            (some(7, 6).exact[REASONING], some(7, 6).lower[REASONING]),
            (None, Some(6))
        );
        // A partition: the total less the others' lower bounds.
        let b = with(
            [Some(14), None, None, None, None, None],
            [None, Some(11), Some(2), Some(1), None, None],
        );
        assert_eq!(b.exact[1..4], [Some(11), Some(2), Some(1)]);
        let b = with(
            [Some(14), None, None, None, None, None],
            [None, Some(11), Some(2), None, None, None],
        );
        assert_eq!(b.exact[CACHE_WRITE], None);
        assert_eq!(b.exact[UNCACHED], None);
        // One category filling the total leaves the others exactly zero.
        let b = with(
            [Some(14), None, None, None, None, None],
            [None, Some(14), None, None, None, None],
        );
        assert_eq!(b.exact[1..4], [Some(14), Some(0), Some(0)]);
        // Overlapping subsets: only a part that reaches the total.
        let b = Bounds {
            exact: [Some(9), None, None, None, None, None],
            lower: [None, None, Some(9), Some(4), None, None],
        }
        .close(Semantics::ANY)
        .0;
        assert_eq!((b.exact[CACHE_READ], b.exact[CACHE_WRITE]), (Some(9), None));
    }

    #[test]
    fn first_output_requires_matching_bounds_on_the_same_share() {
        let (projected, conflicts) =
            bounds([None, None, None, None, None, Some(2)]).project(Semantics::ANY);
        assert!(conflicts.is_empty());
        for upper in [None, Some(1), Some(3)] {
            assert_eq!(projected.for_report(upper), projected);
        }
        let pinned = projected.for_report(Some(2));
        assert_eq!(pinned.exact[OUTPUT], Some(2));
        assert_eq!(pinned.lower, projected.lower);
        assert_eq!(projected.exact[OUTPUT], None);
    }

    #[test]
    fn only_an_exact_zero_output_forces_undisclosed_reasoning_to_zero() {
        let zero = bounds([None, None, None, None, Some(0), None]);
        let positive = bounds([None, None, None, None, Some(7), None]);
        let stated = bounds([None, None, None, None, Some(7), Some(3)]);
        for semantics in [CLAUDE, Semantics::ANY] {
            let (closed, conflicts) = zero.close(semantics);
            assert!(conflicts.is_empty());
            assert_eq!(closed.exact[REASONING], Some(0));
            assert_eq!(closed.lower[REASONING], Some(0));
            assert_eq!(closed.close(semantics).0, closed);
            for other in [Bounds::default(), zero.unknown(), positive, stated] {
                assert_eq!(other.close(semantics), (other, vec![]));
            }
        }
    }

    #[test]
    fn a_contradicted_zero_output_cannot_pin_reasoning() {
        let mut zero = bounds([None, None, None, None, Some(0), None]);
        zero.lower[REASONING] = Some(2);
        let (b, conflicts) = zero.close(Semantics::ANY);
        assert_eq!(conflicts, ["output_tokens"]);
        assert_eq!((b.exact[OUTPUT], b.lower[OUTPUT]), (None, Some(2)));
        assert_eq!((b.exact[REASONING], b.lower[REASONING]), (None, Some(2)));
    }

    #[test]
    fn reasoning_proves_output_and_contradicts_a_smaller_output() {
        let (b, _) = bounds([None, None, None, None, None, Some(5)]).close(Semantics::ANY);
        assert_eq!(b.lower[OUTPUT], Some(5));
        let (b, conflicts) =
            bounds([None, None, None, None, Some(2), Some(5)]).close(Semantics::ANY);
        assert_eq!(conflicts, ["output_tokens"]);
        assert_eq!((b.exact[OUTPUT], b.lower[OUTPUT]), (None, Some(5)));
    }
}
