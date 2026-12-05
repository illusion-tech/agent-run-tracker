//! Reconcile private response evidence and cumulative readings before projection.

use std::collections::{BTreeMap, BTreeSet};

use crate::schema::{MetricScope, NormalizedUsage};

use super::DesktopFilter;

const FIELD_COUNT: usize = 5;
const OVERLAP: &str = "ambiguous_usage_overlap";
pub(super) const INCOMPLETE_FIELDS: [&str; FIELD_COUNT] = [
    "incomplete_input_tokens",
    "incomplete_output_tokens",
    "incomplete_cache_read_input_tokens",
    "incomplete_cache_write_input_tokens",
    "incomplete_reasoning_output_tokens",
];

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

/// Read the exact fields of a Desktop summary separately from its observed
/// lower bounds. Older summary records already use null for unknown fields.
pub(crate) fn complete_summary_usage(
    observed: &NormalizedUsage,
    gaps: Option<&str>,
) -> NormalizedUsage {
    let mut exact = fields(observed);
    for gap in gaps.into_iter().flat_map(|gaps| gaps.split(',')) {
        if let Some(field) = INCOMPLETE_FIELDS.iter().position(|&field| field == gap) {
            exact[field] = None;
        }
    }
    usage(exact)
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
    shares_resume_overlap: bool,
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
    pub incomplete: [bool; FIELD_COUNT],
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
    pub confirmed_coverage: Vec<u64>,
}

#[derive(Default)]
struct Reconciled {
    spans: Vec<Span>,
    overlap_budget: [u64; FIELD_COUNT],
    closed_windows: BTreeMap<u64, (u64, u64)>,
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
        let mut reconciled = Reconciled::default();
        if self.zero_origin.is_some() {
            for field in 0..FIELD_COUNT {
                self.reconcile_field(field, first_ordinal, filter, &mut reconciled)?;
            }
        }

        let summaries = summarize(reconciled.project_spans(filter)?)?;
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
            let full_spans = reconciled.project_spans(&DesktopFilter::default())?;
            // A selected interval can end before a later field disclosure
            // groups otherwise independent readings in the full projection.
            let mut by_snapshot = BTreeMap::new();
            for span in &full_spans {
                if let Some(count) = span.count.filter(|&count| count > 0) {
                    by_snapshot
                        .entry(span.anchor)
                        .or_insert([None; FIELD_COUNT])[span.field] = Some(count);
                }
            }
            let canonical = summarize(full_spans)?
                .into_iter()
                .map(|summary| (summary.ordinal, summary))
                .collect();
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
        let confirmed_coverage = reconciled
            .closed_windows
            .iter()
            .filter_map(|(&anchor, &(first, last))| {
                let has_residual = reconciled.spans.iter().any(|span| {
                    span.first <= last
                        && span.last >= first
                        && (is_positive(span.count) || span.gap.is_some())
                });
                (!has_residual).then_some(anchor)
            })
            .collect();
        Ok(Projection {
            summaries,
            audit,
            confirmed_coverage,
        })
    }

    fn reconcile_field(
        &self,
        field: usize,
        first_ordinal: u64,
        filter: &DesktopFilter,
        result: &mut Reconciled,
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
                if unresolved_at_baseline {
                    // Every observable response could overlap the counter
                    // increase, including responses published after a reading.
                    result.overlap_budget[field] = self
                        .evidence
                        .iter()
                        .filter(|ev| ev.source == Source::Response)
                        .filter_map(|ev| ev.fields[field])
                        .try_fold(0, add)?;
                }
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
                        shares_resume_overlap: false,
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
            if unresolved_at_baseline && let Some((previous_ordinal, previous)) = last_reading {
                let growth = total - previous;
                spans.push(Span {
                    first: previous_ordinal + 1,
                    last: ordinal,
                    anchor: ordinal,
                    field,
                    count: Some(growth),
                    gap: (growth > 0).then_some(Gap::Unattributed),
                    shares_resume_overlap: true,
                });
                last_reading = Some((ordinal, total));
                continue;
            }

            let growth_from_origin = total - baseline;
            // An exact reading exhausts this field's prior anonymous
            // coverage. Later responses cannot consume the same remainder.
            if let (Some(first), Some(_)) = (first_residual, last_late_response)
                && growth_from_origin == detailed
                && !omitted_detail
            {
                for span in spans
                    .iter()
                    .filter(|span| span.last >= first.anchor && is_positive(span.count))
                {
                    result
                        .closed_windows
                        .entry(span.anchor)
                        .and_modify(|window| {
                            window.0 = window.0.min(span.first);
                            window.1 = window.1.max(span.last);
                        })
                        .or_insert((span.first, span.last));
                }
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
            let gap = (growth > 0 && omitted_detail).then_some(Gap::Unattributed);
            let span = Span {
                first,
                last: ordinal,
                anchor: ordinal,
                field,
                count: gap.is_none().then_some(growth),
                gap,
                shares_resume_overlap: false,
            };
            if growth > 0 {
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
                    shares_resume_overlap: false,
                });
            }
        }

        result.spans.extend(spans);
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

impl Reconciled {
    fn project_spans(&self, filter: &DesktopFilter) -> Result<Vec<Span>, String> {
        let start = filter.from_ordinal.unwrap_or(0);
        let end = filter.to_ordinal.unwrap_or(u64::MAX);
        let mut selected = Vec::new();
        let mut resumed: [Option<Span>; FIELD_COUNT] = [None; FIELD_COUNT];
        for mut span in self.spans.iter().copied() {
            let first = span.first.max(start);
            let last = span.last.min(end);
            if first > last {
                continue;
            }
            let clipped = first != span.first || last != span.last;
            if span.shares_resume_overlap && !clipped {
                let field = span.field;
                if let Some(combined) = &mut resumed[field] {
                    combined.last = span.last;
                    combined.count =
                        Some(add(combined.count.unwrap_or(0), span.count.unwrap_or(0))?);
                    combined.gap = combined.gap.or(span.gap);
                } else {
                    resumed[field] = Some(span);
                }
                continue;
            }
            if clipped && span.count != Some(0) {
                span.count = None;
                span.gap.get_or_insert(Gap::Unattributed);
            }
            if span.anchor < start {
                span.anchor = span.last;
            }
            span.first = first;
            span.last = last;
            selected.push(span);
        }
        for mut span in resumed.into_iter().flatten() {
            // Subtract the shared budget once from the selected counter
            // growth. No particular part of that budget belongs to a reading.
            let growth = span.count.unwrap_or(0);
            let independent = growth.saturating_sub(self.overlap_budget[span.field]);
            span.count = (growth == 0 || independent > 0).then_some(independent);
            selected.push(span);
        }
        Ok(selected)
    }
}

/// Merge overlapping intervals across the fields of the public summary.
/// Track coverage separately, so adjoining gaps cannot erase known usage.
fn summarize(mut selected: Vec<Span>) -> Result<Vec<Summary>, String> {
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
    let mut sums = [None; FIELD_COUNT];
    let mut incomplete = [false; FIELD_COUNT];
    let mut frontier = [None; FIELD_COUNT];
    let mut anchor = group[0].anchor;
    let mut missing_baseline = false;
    let mut unattributed = false;
    let mut credits = Vec::new();
    for span in group {
        let field = span.field;
        let next = frontier[field].map_or(first, |end: u64| end.saturating_add(1));
        incomplete[field] |= span.first != next || span.count.is_none() || span.gap.is_some();
        frontier[field] = Some(span.last);
        if let Some(count) = span.count {
            sums[field] = Some(add(sums[field].unwrap_or(0), count)?);
            if count > 0 {
                credits.push((field, span.anchor));
            }
        }
        anchor = anchor.min(span.anchor);
        missing_baseline |= span.gap == Some(Gap::MissingBaseline);
        unattributed |= span.gap == Some(Gap::Unattributed);
    }
    for field in 0..FIELD_COUNT {
        incomplete[field] |= frontier[field] != Some(last);
        if incomplete[field] && sums[field] == Some(0) {
            sums[field] = None;
        }
    }
    // Provider fields do not always have identical counter coverage.
    // A reported subset exceeding its parent cannot be attributed here.
    for (subset, parent) in [(2, 0), (3, 0), (4, 1)] {
        if let (Some(subset_count), Some(parent_count)) = (sums[subset], sums[parent])
            && subset_count > parent_count
        {
            sums[subset] = None;
            incomplete[subset] = true;
            unattributed = true;
        }
    }
    credits.retain(|&(field, _)| is_positive(sums[field]));
    for (partial, observed) in incomplete.iter_mut().zip(sums) {
        *partial &= observed.is_some();
    }
    Ok(Some(Summary {
        ordinal: anchor,
        usage: usage(sums),
        missing_baseline,
        unattributed,
        incomplete,
        credits,
    }))
}
