//! Independent constraints on a token total. Like VerifiedManifest,
//! these inputs belong to a source reader, not to a deserializable file.
//! No T3 notification, context occupancy or account balance is a summary.
use super::{RequestCounts, RequestCoverage, RequestScope, VerifiedManifest};
use std::collections::BTreeMap;

/// One disjoint part of the selected tree. Descendants include every depth.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Part {
    Main,
    Descendants,
}

/// A reader has proved the unit, boundary, generation and exhaustive
/// inclusion of compactions and exclusion of auxiliary work.
#[derive(Clone, Copy, Debug)]
pub struct VerifiedSummary<'a> {
    pub scope: RequestScope<'a>,
    /// Some for a disjoint part, None for the entire tree.
    pub part: Option<Part>,
    pub tokens: u64,
}

/// Constraints for the *same* quantity. Contributions to disjoint
/// quantities must be added before comparing them with a summary.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(crate) struct Constraint {
    pub lower: Option<u64>,
    pub exact: Option<u64>,
    pub conflict: bool,
}

impl Constraint {
    pub(crate) fn include(&mut self, lower: Option<u64>, exact: Option<u64>) {
        self.lower = self.lower.max(lower).max(exact);
        self.conflict |= self.exact.zip(exact).is_some_and(|(a, b)| a != b);
        self.exact = self.exact.or(exact);
        self.conflict |= self.lower.zip(self.exact).is_some_and(|(lo, n)| lo > n);
        if self.conflict {
            self.exact = None;
        }
    }

    fn sum(mut self, other: Self) -> Result<Self, &'static str> {
        let add = |a: u64, b| a.checked_add(b).ok_or("token_total_overflow");
        self.lower = match (self.lower, other.lower) {
            (Some(a), Some(b)) => Some(add(a, b)?),
            (a, b) => a.or(b),
        };
        self.exact = self
            .exact
            .zip(other.exact)
            .map(|(a, b)| add(a, b))
            .transpose()?;
        self.conflict |= other.conflict;
        Ok(self)
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct TokenCoverage {
    pub requests: RequestCounts,
    pub lower: Option<u64>,
    pub exact: Option<u64>,
    /// Only the amount not assigned to exact request details. Never
    /// distribute a residual among models, agents or clocks.
    pub unassigned: Option<u64>,
    pub conflict: bool,
}

/// Reconcile active, independently verified evidence for one population.
/// Member IDs are scoped and aliases have already been resolved. Missing
/// measurements are not zero. Known duplicates are not another request.
pub fn reconcile<'a>(
    scope: RequestScope<'a>,
    details: impl IntoIterator<Item = (&'a str, Part, Option<u64>)>,
    manifests: &[VerifiedManifest<'_>],
    summaries: &[VerifiedSummary<'_>],
) -> Result<TokenCoverage, &'static str> {
    if scope.population.trim().is_empty() || scope.cutoff.trim().is_empty() {
        return Err("invalid_token_scope");
    }
    let mut members = BTreeMap::new();
    let mut requests = RequestCoverage::default();
    for (key, part, n) in details {
        if key.trim().is_empty() {
            return Err("unresolved_token_member");
        }
        requests.observe(key);
        let (owner, amount) = members.entry(key).or_insert((part, Constraint::default()));
        if part != *owner {
            return Err("ambiguous_token_member");
        }
        amount.include(n, n);
    }
    let requests = requests.reconcile(scope, manifests);
    let part = |kind: Part| -> Result<Constraint, &'static str> {
        let zero = requests.request_count_known.then_some(0);
        let mut amount = Constraint {
            lower: None,
            exact: zero,
            conflict: false,
        };
        for (_, detail) in members.values().filter(|(p, _)| *p == kind) {
            amount = amount.sum(*detail)?;
        }
        Ok(amount)
    };
    let mut main = part(Part::Main)?;
    let mut children = part(Part::Descendants)?;
    // A later disagreement within a part cannot erase an already
    // complete, independent total derived from the request list.
    let mut tree = main.sum(children)?;
    let mut main_closed = main.exact.is_some();
    let mut children_closed = children.exact.is_some();
    for s in summaries.iter().filter(|s| s.scope == scope) {
        let target = match s.part {
            Some(Part::Main) => {
                main_closed = true;
                &mut main
            }
            Some(Part::Descendants) => {
                children_closed = true;
                &mut children
            }
            None => &mut tree,
        };
        target.include(Some(s.tokens), Some(s.tokens));
    }
    let work = main.sum(children)?;
    tree.include(work.lower.or(work.exact), work.exact);
    // If both parts have complete claims, a disputed part yields
    // incompatible tree totals even after its own exact value was lost.
    if main_closed && children_closed && work.conflict {
        tree.conflict = true;
        tree.exact = None;
    }
    let mut assigned = 0_u64;
    for (_, amount) in members.values() {
        assigned = assigned
            .checked_add(amount.exact.unwrap_or(0))
            .ok_or("token_total_overflow")?;
    }
    Ok(TokenCoverage {
        requests,
        lower: tree.lower,
        exact: tree.exact,
        unassigned: tree.exact.and_then(|n| n.checked_sub(assigned)),
        conflict: tree.conflict || work.conflict,
    })
}
