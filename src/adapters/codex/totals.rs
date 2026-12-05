//! Reconcile private response evidence and cumulative readings before projection.

use std::collections::{BTreeMap, BTreeSet};

use crate::schema::{MetricScope, NormalizedUsage};

use super::DesktopFilter;

const FIELD_COUNT: usize = 5;
const OVERLAP: &str = "ambiguous_usage_overlap";

type Fields = [Option<u64>; FIELD_COUNT];

fn fields(usage: &NormalizedUsage) -> Fields {
    [
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_input_tokens,
        usage.cache_write_input_tokens,
        usage.reasoning_output_tokens,
    ]
}

fn usage(fields: Fields) -> NormalizedUsage {
    let [
        input_tokens,
        output_tokens,
        cache_read_input_tokens,
        cache_write_input_tokens,
        reasoning_output_tokens,
    ] = fields;
    NormalizedUsage {
        input_tokens,
        output_tokens,
        cache_read_input_tokens,
        cache_write_input_tokens,
        reasoning_output_tokens,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    Response,
    Snapshot,
}

struct Evidence {
    ordinal: u64,
    fields: Fields,
    source: Source,
}

/// One field's residual between cumulative readings. The first and last
/// positions describe the interval of possible ownership, not an additional
/// request. Mixed residuals can span multiple readings.
#[derive(Clone, Copy)]
struct Span {
    first: u64,
    last: u64,
    anchor: u64,
    field: usize,
    count: Option<u64>,
    gap: Option<Gap>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Gap {
    MissingBaseline,
    Unattributed,
}

#[derive(Debug)]
pub(super) struct Summary {
    pub ordinal: u64,
    pub usage: NormalizedUsage,
    pub missing_baseline: bool,
    pub unattributed: bool,
    credits: Vec<(usize, u64)>,
}

/// The record at a snapshot ordinal can be superseded by later evidence.
/// Check the existing append-only Run before accepting new usage.
#[derive(Debug)]
pub(super) struct SnapshotAudit {
    canonical: BTreeMap<u64, Summary>,
    by_snapshot: BTreeMap<u64, Fields>,
    selected: BTreeMap<u64, Fields>,
    selected_credits: BTreeSet<(usize, u64)>,
    responses: BTreeSet<u64>,
}

impl SnapshotAudit {
    pub(super) fn conflicts(
        &self,
        ordinal: u64,
        existing: &NormalizedUsage,
        scope: MetricScope,
        replay: bool,
    ) -> bool {
        if scope == MetricScope::Request {
            return !replay && self.responses.contains(&ordinal);
        }
        if scope != MetricScope::RunSelf {
            return false;
        }
        // A slice may have omitted some fields that the whole session can
        // attribute. Only amounts actually credited need to be reproduced.
        for (field, old) in fields(existing)
            .into_iter()
            .enumerate()
            .filter(|&(_, old)| is_positive(old))
        {
            if replay && self.selected.get(&ordinal).is_some_and(|f| f[field] == old) {
                continue;
            }
            let direct = self
                .by_snapshot
                .get(&ordinal)
                .is_some_and(|f| f[field] == old);
            let full = self
                .canonical
                .get(&ordinal)
                .filter(|s| fields(&s.usage)[field] == old);
            if !direct && full.is_none() {
                return true;
            }
            if direct && self.selected_credits.contains(&(field, ordinal))
                || full.is_some_and(|summary| {
                    summary
                        .credits
                        .iter()
                        .any(|credit| credit.0 == field && self.selected_credits.contains(credit))
                })
            {
                return true;
            }
        }
        false
    }
}

fn is_positive(count: Option<u64>) -> bool {
    count.is_some_and(|count| count > 0)
}

pub(super) struct Projection {
    pub summaries: Vec<Summary>,
    pub audit: Option<SnapshotAudit>,
}

#[derive(Default)]
pub(super) struct Totals {
    zero_origin: Option<bool>,
    evidence: Vec<Evidence>,
}

impl Totals {
    pub(super) fn response(&mut self, ordinal: u64, usage: NormalizedUsage) -> Result<(), String> {
        self.record(ordinal, usage, Source::Response)
    }

    pub(super) fn snapshot(
        &mut self,
        ordinal: u64,
        total: NormalizedUsage,
        fresh: bool,
    ) -> Result<(), String> {
        self.zero_origin.get_or_insert(fresh);
        self.record(ordinal, total, Source::Snapshot)
    }

    fn record(
        &mut self,
        ordinal: u64,
        usage: NormalizedUsage,
        source: Source,
    ) -> Result<(), String> {
        usage.validate_subset_invariants()?;
        let fields = fields(&usage);
        if fields
            .into_iter()
            .flatten()
            .any(|count| count > i64::MAX as u64)
        {
            return Err("Codex Desktop token 计数溢出".into());
        }
        self.evidence.push(Evidence {
            ordinal,
            fields,
            source,
        });
        Ok(())
    }

    pub(super) fn project(
        &self,
        first_ordinal: u64,
        filter: &DesktopFilter,
    ) -> Result<Projection, String> {
        let mut spans = Vec::new();
        if self.zero_origin.is_some() {
            for field in 0..FIELD_COUNT {
                self.reconcile_field(field, first_ordinal, filter, &mut spans)?;
            }
        }

        let summaries = summarize(&spans, filter)?;
        let responses: BTreeSet<_> = self
            .evidence
            .iter()
            .filter(|ev| ev.source == Source::Response && filter.includes(ev.ordinal))
            .map(|ev| ev.ordinal)
            .collect();
        let audit = if !responses.is_empty()
            || summaries
                .iter()
                .any(|summary| fields(&summary.usage).into_iter().any(is_positive))
        {
            let canonical = summarize(&spans, &DesktopFilter::default())?
                .into_iter()
                .map(|summary| (summary.ordinal, summary))
                .collect();
            // A selected interval can end before a later field disclosure
            // groups otherwise independent readings in the full projection.
            let mut by_snapshot = BTreeMap::new();
            for span in &spans {
                if let Some(count) = span.count.filter(|&count| count > 0) {
                    by_snapshot
                        .entry(span.anchor)
                        .or_insert([None; FIELD_COUNT])[span.field] = Some(count);
                }
            }
            Some(SnapshotAudit {
                canonical,
                by_snapshot,
                selected: summaries
                    .iter()
                    .map(|s| (s.ordinal, fields(&s.usage)))
                    .collect(),
                selected_credits: summaries
                    .iter()
                    .flat_map(|s| s.credits.iter().copied())
                    .collect(),
                responses,
            })
        } else {
            None
        };
        Ok(Projection { summaries, audit })
    }

    fn reconcile_field(
        &self,
        field: usize,
        first_ordinal: u64,
        filter: &DesktopFilter,
        result: &mut Vec<Span>,
    ) -> Result<(), String> {
        let mut origin = (self.zero_origin == Some(true)).then_some(0);
        let mut last_reading = None;
        let mut detailed = 0;
        let mut omitted_detail = false;
        let mut unresolved_at_baseline = false;
        let mut uncovered = 0;
        let mut first_residual: Option<Span> = None;
        let mut last_late_response = None;
        let mut spans = Vec::new();

        for ev in &self.evidence {
            let amount = ev.fields[field];
            if ev.source == Source::Response {
                if let Some(amount) = amount {
                    detailed = add(detailed, amount)?;
                    if amount > 0 && first_residual.is_some() {
                        last_late_response = Some(ev.ordinal);
                    }
                } else {
                    omitted_detail = true;
                }
                continue;
            }
            let Some(total) = amount else { continue };
            let ordinal = ev.ordinal;
            let Some(baseline) = origin else {
                // A resumed source has no zero to subtract for this field.
                // The first reading may still be catching up to responses
                // we've already counted, even if their full usage is known.
                unresolved_at_baseline = detailed > 0 || omitted_detail;
                if total > detailed || unresolved_at_baseline {
                    spans.push(Span {
                        first: if unresolved_at_baseline {
                            first_ordinal
                        } else {
                            ordinal
                        },
                        last: ordinal,
                        anchor: ordinal,
                        field,
                        count: None,
                        gap: Some(if field < 2 {
                            Gap::MissingBaseline
                        } else {
                            Gap::Unattributed
                        }),
                    });
                }
                origin = Some(total);
                last_reading = Some((ordinal, total));
                detailed = 0;
                omitted_detail = false;
                continue;
            };
            if last_reading.is_some_and(|(_, previous)| total < previous) {
                continue;
            }

            let growth_from_origin = total - baseline;
            // An exact reading exhausts this field's prior anonymous
            // coverage. Later responses cannot consume the same remainder.
            if let (Some(first), Some(_)) = (first_residual, last_late_response)
                && growth_from_origin == detailed
                && !omitted_detail
            {
                spans.retain(|span: &Span| span.last < first.anchor);
                spans.push(Span {
                    last: ordinal,
                    count: Some(0),
                    gap: None,
                    ..first
                });
                origin = Some(total);
                last_reading = Some((ordinal, total));
                detailed = 0;
                uncovered = 0;
                first_residual = None;
                last_late_response = None;
                continue;
            }
            let remaining = growth_from_origin.saturating_sub(detailed);
            let growth = remaining.saturating_sub(uncovered);
            let first = last_reading.map_or(first_ordinal, |(pos, _)| pos + 1);
            let gap = (growth > 0 && (omitted_detail || unresolved_at_baseline))
                .then_some(Gap::Unattributed);
            let span = Span {
                first,
                last: ordinal,
                anchor: ordinal,
                field,
                count: gap.is_none().then_some(growth),
                gap,
            };
            if growth > 0 && !unresolved_at_baseline {
                first_residual.get_or_insert(span);
            }
            spans.push(span);
            uncovered = remaining;
            last_reading = Some((ordinal, total));
        }

        if let (Some(first), Some(late), Some(baseline), Some((last, total))) =
            (first_residual, last_late_response, origin, last_reading)
        {
            // A cumulative reading can account for overlapping detail only
            // once. Intermediate readings never establish that a remembered
            // remainder and a later response are disjoint.
            spans.retain(|span| span.last < first.anchor);
            let reconciled = (last > late)
                .then(|| (total - baseline).checked_sub(detailed))
                .flatten();
            let selected_usage = || {
                self.evidence.iter().any(|ev| {
                    ev.ordinal >= first.first
                        && ev.ordinal <= last.max(late)
                        && filter.includes(ev.ordinal)
                        && ev.fields[field].is_some_and(|v| v > 0)
                })
            };
            if reconciled.is_none() {
                if selected_usage() {
                    return Err(ambiguous(first.anchor, last.max(late)));
                }
            } else if let Some(count) = reconciled {
                if count > 0
                    && !(filter.includes(first.first) && filter.includes(last))
                    && selected_usage()
                {
                    return Err(ambiguous(first.anchor, last));
                }
                let gap = (count > 0 && omitted_detail).then_some(Gap::Unattributed);
                spans.push(Span {
                    first: first.first,
                    last,
                    anchor: first.anchor,
                    field,
                    count: gap.is_none().then_some(count),
                    gap,
                });
            }
        }

        result.extend(spans);
        Ok(())
    }
}

fn ambiguous(first: u64, last: u64) -> String {
    format!("Codex Desktop 序号 {first}..={last} 的累计用量无法唯一归属 ({OVERLAP})")
}

fn add(left: u64, right: u64) -> Result<u64, String> {
    left.checked_add(right)
        .filter(|&count| count <= i64::MAX as u64)
        .ok_or_else(|| "Codex Desktop token 计数溢出".into())
}

/// Merge overlapping per-field intervals before building platform-neutral
/// usage. A late disclosure can cover earlier snapshots. Splitting that
/// interval does not turn its unavailable per-Run amount into zero.
fn summarize(spans: &[Span], filter: &DesktopFilter) -> Result<Vec<Summary>, String> {
    let start = filter.from_ordinal.unwrap_or(0);
    let end = filter.to_ordinal.unwrap_or(u64::MAX);
    let mut selected: Vec<_> = spans
        .iter()
        .copied()
        .filter_map(|mut span| {
            let first = span.first.max(start);
            let last = span.last.min(end);
            if first > last {
                return None;
            }
            if (first != span.first || last != span.last) && span.count != Some(0) {
                span.count = None;
                span.gap.get_or_insert(Gap::Unattributed);
            }
            if span.anchor < start {
                span.anchor = span.last;
            }
            span.first = first;
            span.last = last;
            Some(span)
        })
        .collect();
    selected.sort_unstable_by_key(|span| (span.first, span.last, span.field));
    let mut summaries = Vec::new();
    let mut pending = selected.as_slice();
    while let Some(first) = pending.first() {
        let mut end = first.last;
        let mut len = 1;
        while let Some(next) = pending.get(len).filter(|next| next.first <= end) {
            end = end.max(next.last);
            len += 1;
        }
        let (group, rest) = pending.split_at(len);
        if let Some(summary) = summarize_group(group, first.first, end)? {
            summaries.push(summary);
        }
        pending = rest;
    }
    Ok(summaries)
}

fn summarize_group(group: &[Span], first: u64, last: u64) -> Result<Option<Summary>, String> {
    if !group
        .iter()
        .any(|span| span.gap.is_some() || span.count.is_some_and(|v| v > 0))
    {
        return Ok(None);
    }
    let mut sums = [Some(0); FIELD_COUNT];
    let mut frontier = [None; FIELD_COUNT];
    let mut anchor = group[0].anchor;
    let mut missing_baseline = false;
    let mut unattributed = false;
    let mut credits = Vec::new();
    for span in group {
        let field = span.field;
        let next = frontier[field].map_or(first, |end: u64| end.saturating_add(1));
        if span.first <= next {
            let sum = sums[field];
            sums[field] = match (sum, span.count) {
                (Some(sum), Some(count)) => Some(add(sum, count)?),
                _ => None,
            };
            frontier[field] = Some(span.last);
            if is_positive(span.count) {
                credits.push((field, span.anchor));
            }
        }
        anchor = anchor.min(span.anchor);
        missing_baseline |= span.gap == Some(Gap::MissingBaseline);
        unattributed |= span.gap == Some(Gap::Unattributed);
    }
    for (sum, covered) in sums.iter_mut().zip(frontier) {
        if covered != Some(last) {
            *sum = None;
        }
    }
    // Provider fields do not always have identical counter coverage.
    // A reported subset exceeding its parent cannot be attributed here.
    for (subset, parent) in [(2, 0), (3, 0), (4, 1)] {
        if let (Some(subset_count), Some(parent_count)) = (sums[subset], sums[parent])
            && subset_count > parent_count
        {
            sums[subset] = None;
            unattributed = true;
        }
    }
    credits.retain(|&(field, _)| is_positive(sums[field]));
    Ok(Some(Summary {
        ordinal: anchor,
        usage: usage(sums),
        missing_baseline,
        unattributed,
        credits,
    }))
}
