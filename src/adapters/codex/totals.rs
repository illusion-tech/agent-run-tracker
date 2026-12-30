//! Reconcile private response evidence and cumulative readings before projection.

use std::collections::{BTreeMap, BTreeSet};

use crate::schema::{
    DesktopCreditKind, DesktopUsageCredit, MetricScope, NormalizedUsage, OrdinalRange, TokenField,
};

use super::DesktopFilter;

const FIELD_COUNT: usize = 5;
const OVERLAP: &str = "ambiguous_usage_overlap";
const TOKEN_FIELDS: [TokenField; FIELD_COUNT] = [
    TokenField::Input,
    TokenField::Output,
    TokenField::CacheRead,
    TokenField::CacheWrite,
    TokenField::Reasoning,
];
const SUBSET_PARENTS: [(usize, usize); 3] = [(2, 0), (3, 0), (4, 1)];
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
        uncached_input_tokens: None,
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
    usage(exact_fields(
        observed,
        gaps.into_iter().flat_map(|gaps| gaps.split(',')),
    ))
}

fn exact_fields<'a>(observed: &NormalizedUsage, gaps: impl IntoIterator<Item = &'a str>) -> Fields {
    let mut exact = fields(observed);
    for gap in gaps {
        if gap == "missing_initial_baseline" {
            return [None; FIELD_COUNT];
        }
        if let Some(field) = INCOMPLETE_FIELDS.iter().position(|&field| field == gap) {
            exact[field] = None;
        }
    }
    exact
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
enum Source {
    Response,
    Snapshot,
}

#[derive(Debug, serde::Serialize)]
struct Evidence {
    ordinal: u64,
    observed: Fields,
    exact: [bool; FIELD_COUNT],
    source: Source,
    outside_counter: bool,
}

impl Evidence {
    fn response_overlap(&self, field: usize, parent: Option<usize>) -> u64 {
        self.observed[field]
            .or_else(|| parent.and_then(|index| self.observed[index]))
            .unwrap_or(0)
    }
}

/// One field's residual between cumulative readings. A separate response
/// interval can constrain which selections can claim that residual.
#[derive(Clone, Copy)]
struct Span {
    first: u64,
    last: u64,
    anchor: u64,
    field: usize,
    count: Option<u64>,
    flat: bool,
    gap: Option<Gap>,
    shares_resume_overlap: bool,
    bounded: Option<BoundedGrowth>,
    unresolved: Option<OrdinalRange>,
}

#[derive(Clone, Copy)]
struct BoundedGrowth {
    responses: OrdinalRange,
    independent: u64,
    measured: u64,
    budget: u64,
}

impl Span {
    fn possible_ownership(&self) -> OrdinalRange {
        let mut interval = OrdinalRange {
            first: self.first,
            last: self.last,
        };
        let bounded_overlap = self
            .bounded
            .filter(|growth| self.count.is_some_and(|count| growth.independent < count))
            .map(|growth| growth.responses);
        for responses in [bounded_overlap, self.unresolved].into_iter().flatten() {
            interval.first = interval.first.min(responses.first);
            interval.last = interval.last.max(responses.last);
        }
        interval
    }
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
    credits: Vec<DesktopUsageCredit>,
}

/// The record at a snapshot ordinal can be superseded by later evidence.
/// Check the existing append-only Run before accepting new usage.
#[derive(Debug)]
pub(super) struct SnapshotAudit {
    canonical: BTreeMap<u64, Summary>,
    by_snapshot: BTreeMap<u64, Fields>,
    selected: BTreeMap<u64, Fields>,
    selected_credits: BTreeSet<(TokenField, u64)>,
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
            if direct
                && self
                    .selected_credits
                    .contains(&(TOKEN_FIELDS[field], ordinal))
                || full.is_some_and(|summary| {
                    summary.credits.iter().any(|credit| {
                        credit.field == TOKEN_FIELDS[field]
                            && self
                                .selected_credits
                                .contains(&(credit.field, credit.snapshot))
                    })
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
    shared_growth: [GrowthTotal; FIELD_COUNT],
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct UsageBounds {
    pub usage: Option<NormalizedUsage>,
    pub gaps: BTreeSet<&'static str>,
}

impl UsageBounds {
    pub(super) fn supports_published(
        &self,
        previous: Option<&NormalizedUsage>,
        gap_reason: Option<&str>,
        had_requests: bool,
    ) -> bool {
        let Some(previous) = previous else {
            // A new summary shows that the admitted response rows alone do
            // not cover the Run. Even an all-null summary adds a coverage gap.
            return !had_requests || self.usage.is_none();
        };
        if decreases(previous, self.usage.as_ref()) {
            return false;
        }
        let exact = self.usage.as_ref().map_or([None; FIELD_COUNT], |usage| {
            exact_fields(usage, self.gaps.iter().copied())
        });
        fields(&complete_summary_usage(previous, gap_reason))
            .into_iter()
            .zip(exact)
            .all(|(old, new)| old.is_none() || old == new)
    }
}

pub(super) fn has_usage_claim(usage: &NormalizedUsage, gap_reason: Option<&str>) -> bool {
    fields(usage).into_iter().any(is_positive)
        || fields(&complete_summary_usage(usage, gap_reason))
            .into_iter()
            .any(|amount| amount.is_some())
}

impl Projection {
    pub(super) fn bounds(&self) -> Result<UsageBounds, String> {
        let mut gaps = BTreeSet::new();
        let mut observed = [None; FIELD_COUNT];
        let mut incomplete = [false; FIELD_COUNT];
        for summary in &self.summaries {
            gaps.insert("missing_response_records");
            if summary.missing_baseline {
                gaps.insert("missing_initial_baseline");
            }
            if summary.unattributed {
                gaps.insert("unattributed_snapshot_usage");
            }
            for (field, amount) in fields(&summary.usage).into_iter().enumerate() {
                incomplete[field] |= amount.is_none() || summary.incomplete[field];
                if let Some(amount) = amount {
                    observed[field] = Some(add(observed[field].unwrap_or(0), amount)?);
                }
            }
        }
        // Both estimates may include the same readings. The union of the
        // measured intervals can prove a stronger bound with one shared budget.
        for (field, growth) in self.shared_growth.iter().enumerate() {
            let lower = growth.measured.saturating_sub(growth.budget);
            if lower > observed[field].unwrap_or(0) {
                observed[field] = Some(lower);
                incomplete[field] = true;
            }
        }
        reconcile_subsets(&mut observed, &mut incomplete, || {
            gaps.insert("unattributed_snapshot_usage");
        });
        for ((reason, incomplete), value) in
            INCOMPLETE_FIELDS.into_iter().zip(incomplete).zip(observed)
        {
            if incomplete && value.is_some() {
                gaps.insert(reason);
            }
        }
        Ok(UsageBounds {
            usage: (!self.summaries.is_empty()).then(|| usage(observed)),
            gaps,
        })
    }
}

fn decreases(previous: &NormalizedUsage, current: Option<&NormalizedUsage>) -> bool {
    let current = current.map(fields).unwrap_or([None; FIELD_COUNT]);
    fields(previous)
        .into_iter()
        .zip(current)
        .any(|(old, new)| old.unwrap_or(0) > new.unwrap_or(0))
}

pub(super) fn sum_decreases<'a>(
    previous: impl IntoIterator<Item = &'a NormalizedUsage>,
    current: Option<&NormalizedUsage>,
) -> Result<bool, String> {
    let mut totals = [None; FIELD_COUNT];
    for usage in previous {
        for (field, count) in fields(usage).into_iter().enumerate() {
            if let Some(count) = count {
                totals[field] = Some(add(totals[field].unwrap_or(0), count)?);
            }
        }
    }
    Ok(decreases(&usage(totals), current))
}

#[derive(Default)]
struct Reconciled {
    spans: Vec<Span>,
    overlap_budget: [u64; FIELD_COUNT],
}

#[derive(Default)]
struct GrowthTotal {
    measured: u64,
    budget: u64,
}

#[derive(Default)]
struct SharedGrowth {
    readings: Vec<(TokenField, u64)>,
    totals: [GrowthTotal; FIELD_COUNT],
}

impl SharedGrowth {
    fn record(&mut self, span: &Span, measured: u64, budget: u64) -> Result<(), String> {
        if measured > 0 {
            let total = &mut self.totals[span.field];
            total.measured = add(total.measured, measured)?;
            // Within this counter epoch the budget accumulates each possible
            // response overlap once. Later readings include earlier allowances.
            total.budget = total.budget.max(budget);
            self.readings.push((TOKEN_FIELDS[span.field], span.anchor));
        }
        Ok(())
    }
}

#[derive(Debug, Default)]
pub(super) struct Totals {
    zero_origin: Option<bool>,
    evidence: Vec<Evidence>,
}

impl Totals {
    pub(super) fn prefix(&self, last: u64) -> crate::identity::PublicAnchor {
        let end = self.evidence.partition_point(|ev| ev.ordinal <= last);
        crate::identity::PublicAnchor::derive(
            "art-desktop-counter-evidence-v1",
            &serde_json::to_string(&(self.zero_origin, &self.evidence[..end]))
                .expect("counter evidence"),
        )
    }

    /// Remote compaction has a response but leaves the context counter
    /// unchanged. Local summarization can advance it like a normal response.
    /// Require matching response identity (checked by the caller) and flat
    /// readings immediately around that response in the usage stream.
    pub(super) fn compaction(&mut self, ordinal: u64) {
        let Ok(index) = self
            .evidence
            .binary_search_by_key(&ordinal, |ev| ev.ordinal)
        else {
            return;
        };
        if index == 0 || index + 1 == self.evidence.len() {
            return;
        }
        let before = &self.evidence[index - 1];
        let after = &self.evidence[index + 1];
        if before.source == Source::Snapshot
            && after.source == Source::Snapshot
            && before.observed[..2].iter().all(Option::is_some)
            && before.observed == after.observed
        {
            self.evidence[index].outside_counter = true;
        }
    }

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
        let exact = fields(&usage);
        if exact
            .into_iter()
            .flatten()
            .any(|count| count > i64::MAX as u64)
        {
            return Err("Codex Desktop token 计数溢出".into());
        }
        self.evidence.push(Evidence {
            ordinal,
            observed: if source == Source::Response {
                fields(&usage.observed_lower_bound())
            } else {
                exact
            },
            exact: exact.map(|count| count.is_some()),
            source,
            outside_counter: false,
        });
        Ok(())
    }

    pub(super) fn project(
        &self,
        first_ordinal: u64,
        filter: &DesktopFilter,
    ) -> Result<Projection, String> {
        self.project_ranges(
            first_ordinal,
            &[OrdinalRange {
                first: filter.from_ordinal.unwrap_or(0),
                last: filter.to_ordinal.unwrap_or(u64::MAX),
            }],
        )
    }

    pub(super) fn overlaps_admission(
        &self,
        current: OrdinalRange,
        previous: &[OrdinalRange],
    ) -> bool {
        self.evidence.iter().any(|ev| {
            current.includes(ev.ordinal)
                && previous.iter().any(|range| range.includes(ev.ordinal))
                && (ev.source == Source::Response || ev.observed.into_iter().any(is_positive))
        })
    }

    /// Record native counter increases in their original measurement intervals.
    /// Reconciliation can combine spans or retire a residual as detail arrives.
    pub(super) fn measurements(
        &self,
        first_ordinal: u64,
        ranges: &[OrdinalRange],
    ) -> Vec<DesktopUsageCredit> {
        let mut previous = [None; FIELD_COUNT];
        let mut measurements = Vec::new();
        for ev in self
            .evidence
            .iter()
            .filter(|ev| ev.source == Source::Snapshot)
        {
            for (field, total) in ev.observed.into_iter().enumerate() {
                let Some(total) = total else { continue };
                let baseline = match previous[field] {
                    Some((ordinal, value)) if total >= value => Some((ordinal + 1, value)),
                    None if self.zero_origin == Some(true) => Some((first_ordinal, 0)),
                    _ => None,
                };
                if previous[field].is_none_or(|(_, value)| total >= value) {
                    previous[field] = Some((ev.ordinal, total));
                }
                let Some(range) = ranges.iter().find(|range| range.includes(ev.ordinal)) else {
                    continue;
                };
                let (kind, first, tokens) = match baseline {
                    Some((first, value)) if range.includes(first) => {
                        (DesktopCreditKind::ResumedGrowth, first, total - value)
                    }
                    _ => (DesktopCreditKind::CounterReading, ev.ordinal, total),
                };
                measurements.push(DesktopUsageCredit {
                    kind,
                    field: TOKEN_FIELDS[field],
                    snapshot: ev.ordinal,
                    interval: OrdinalRange {
                        first,
                        last: ev.ordinal,
                    },
                    tokens,
                });
            }
        }
        measurements
    }

    pub(super) fn counter_reading(&self, snapshot: u64, field: TokenField) -> Option<u64> {
        let index = self
            .evidence
            .binary_search_by_key(&snapshot, |ev| ev.ordinal)
            .ok()?;
        let evidence = &self.evidence[index];
        if evidence.source == Source::Snapshot {
            evidence.observed[field as usize]
        } else {
            None
        }
    }

    pub(super) fn supports_response(&self, ordinal: u64, published: &NormalizedUsage) -> bool {
        self.evidence
            .binary_search_by_key(&ordinal, |ev| ev.ordinal)
            .ok()
            .map(|index| &self.evidence[index])
            .is_some_and(|ev| {
                ev.source == Source::Response
                    && fields(published)
                        .into_iter()
                        .zip(ev.observed.into_iter().zip(ev.exact))
                        .all(|(expected, (count, exact))| expected == count.filter(|_| exact))
            })
    }

    fn admitted_responses<'a>(
        &'a self,
        ranges: &'a [OrdinalRange],
    ) -> impl Iterator<Item = &'a Evidence> {
        self.evidence.iter().filter(move |ev| {
            ev.source == Source::Response && ranges.iter().any(|range| range.includes(ev.ordinal))
        })
    }

    pub(super) fn observed_usage(
        &self,
        ranges: &[OrdinalRange],
        summary: Option<&NormalizedUsage>,
    ) -> Result<NormalizedUsage, String> {
        let mut observed = summary.map(fields).unwrap_or_default();
        for ev in self.admitted_responses(ranges) {
            for (total, response) in observed.iter_mut().zip(ev.observed) {
                if let Some(count) = response {
                    *total = Some(add(total.unwrap_or(0), count)?);
                }
            }
        }
        Ok(usage(observed))
    }

    pub(super) fn project_ranges(
        &self,
        first_ordinal: u64,
        ranges: &[OrdinalRange],
    ) -> Result<Projection, String> {
        let mut reconciled = Reconciled::default();
        if self.zero_origin.is_some() {
            for field in 0..FIELD_COUNT {
                self.reconcile_field(field, first_ordinal, ranges, &mut reconciled)?;
            }
        }

        let responses: BTreeSet<_> = self
            .admitted_responses(ranges)
            .map(|ev| ev.ordinal)
            .collect();
        let mut summaries = Vec::new();
        let mut shared_growth = SharedGrowth::default();
        for &range in ranges {
            summaries.extend(summarize(
                reconciled.project_spans(range, &mut shared_growth)?,
                responses.is_empty(),
            )?);
        }
        let audit = if !responses.is_empty()
            || !shared_growth.readings.is_empty()
            || summaries
                .iter()
                .any(|summary| fields(&summary.usage).into_iter().any(is_positive))
        {
            let full_spans = reconciled.project_spans(
                OrdinalRange {
                    first: 0,
                    last: u64::MAX,
                },
                &mut SharedGrowth::default(),
            )?;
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
            let canonical = summarize(full_spans, false)?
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
                    .flat_map(|s| s.credits.iter())
                    .map(|credit| (credit.field, credit.snapshot))
                    .chain(shared_growth.readings.iter().copied())
                    .collect(),
                responses,
            })
        } else {
            None
        };
        Ok(Projection {
            summaries,
            audit,
            shared_growth: shared_growth.totals,
        })
    }

    fn reconcile_field(
        &self,
        field: usize,
        first_ordinal: u64,
        ranges: &[OrdinalRange],
        result: &mut Reconciled,
    ) -> Result<(), String> {
        let parent = SUBSET_PARENTS
            .into_iter()
            .find_map(|(subset, parent)| (subset == field).then_some(parent));
        let mut origin = (self.zero_origin == Some(true)).then_some(0);
        let mut last_reading = None;
        let mut detailed = 0;
        let mut subset_overlap = 0;
        let mut omitted_detail = false;
        let mut unresolved_at_baseline = false;
        let mut previous_remaining = 0_u64;
        let mut first_residual: Option<Span> = None;
        let mut last_late_response = None;
        let mut spans = Vec::new();
        let mut settled_through = None;
        let mut bounded_responses: Option<OrdinalRange> = None;
        let mut unbounded_responses: Option<OrdinalRange> = None;

        // Independent responses still belong to their first ordinal for
        // ownership, replay and reporting. Only overlap excludes them.
        let counter_evidence = || self.evidence.iter().filter(|ev| !ev.outside_counter);
        for ev in counter_evidence() {
            let amount = ev.observed[field];
            if ev.source == Source::Response {
                if !ev.exact[field] {
                    omitted_detail = true;
                    let upper = parent
                        .filter(|&index| ev.exact[index])
                        .and_then(|index| ev.observed[index]);
                    if upper != Some(0) {
                        let responses = if upper.is_some() {
                            &mut bounded_responses
                        } else {
                            &mut unbounded_responses
                        };
                        responses
                            .get_or_insert(OrdinalRange {
                                first: ev.ordinal,
                                last: ev.ordinal,
                            })
                            .last = ev.ordinal;
                    }
                }
                let overlap = ev.response_overlap(field, parent);
                if let Some(amount) = amount {
                    detailed = add(detailed, amount)?;
                } else {
                    // An omitted subset may be part of the response's counted parent.
                    subset_overlap = add(subset_overlap, overlap)?;
                }
                if overlap > 0 && first_residual.is_some() {
                    last_late_response = Some(ev.ordinal);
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
                    result.overlap_budget[field] = counter_evidence()
                        .filter(|ev| ev.source == Source::Response)
                        .map(|ev| ev.response_overlap(field, parent))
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
                        flat: false,
                        gap: Some(if field < 2 {
                            Gap::MissingBaseline
                        } else {
                            Gap::Unattributed
                        }),
                        shares_resume_overlap: false,
                        bounded: None,
                        unresolved: None,
                    });
                }
                origin = Some(total);
                last_reading = Some((ordinal, total));
                detailed = 0;
                subset_overlap = 0;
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
                    flat: growth == 0,
                    gap: (growth > 0).then_some(Gap::Unattributed),
                    shares_resume_overlap: true,
                    bounded: None,
                    unresolved: None,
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
                previous_remaining = 0;
                first_residual = None;
                last_late_response = None;
                settled_through = Some(ordinal);
                continue;
            }
            let remaining = growth_from_origin.saturating_sub(detailed);
            let independent = remaining.saturating_sub(subset_overlap);
            let previous_independent = previous_remaining.saturating_sub(subset_overlap);
            let growth = independent.saturating_sub(previous_independent);
            let first = last_reading.map_or(first_ordinal, |(pos, _)| pos + 1);
            let gap =
                (remaining > previous_remaining && omitted_detail).then_some(Gap::Unattributed);
            let bounded = if let Some(responses) = bounded_responses {
                Some(BoundedGrowth {
                    responses,
                    independent: remaining
                        .saturating_sub(previous_remaining)
                        .saturating_sub(subset_overlap),
                    // Pool the actual counter increments. Net residuals can
                    // contract when a response supplies detail between readings.
                    measured: last_reading
                        .map_or(growth_from_origin, |(_, previous)| total - previous),
                    budget: add(detailed, subset_overlap)?,
                })
            } else {
                None
            };
            let span = Span {
                first,
                last: ordinal,
                anchor: ordinal,
                field,
                count: Some(growth),
                flat: last_reading.is_some_and(|(_, previous)| previous == total),
                gap,
                shares_resume_overlap: false,
                bounded,
                unresolved: None,
            };
            if growth > 0 {
                first_residual.get_or_insert(span);
            }
            spans.push(span);
            previous_remaining = remaining;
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
                counter_evidence().any(|ev| {
                    ev.ordinal >= first.first
                        && ev.ordinal <= last.max(late)
                        && ranges.iter().any(|range| range.includes(ev.ordinal))
                        && match ev.source {
                            Source::Response => ev.response_overlap(field, parent) > 0,
                            Source::Snapshot => is_positive(ev.observed[field]),
                        }
                })
            };
            if reconciled.is_none() {
                if selected_usage() {
                    return Err(ambiguous(first.anchor, last.max(late)));
                }
            } else if let Some(remaining) = reconciled {
                let count = remaining.saturating_sub(subset_overlap);
                if count > 0
                    && !ranges
                        .iter()
                        .any(|range| range.includes(first.first) && range.includes(last))
                    && selected_usage()
                {
                    return Err(ambiguous(first.anchor, last));
                }
                let gap = (remaining > 0 && omitted_detail).then_some(Gap::Unattributed);
                spans.push(Span {
                    first: first.first,
                    last,
                    anchor: first.anchor,
                    field,
                    count: Some(count),
                    flat: false,
                    gap,
                    shares_resume_overlap: false,
                    bounded: None,
                    unresolved: None,
                });
            }
        }

        if let Some(interval) = unbounded_responses {
            // Keep the cumulative interval for durable credit identity. A cut
            // can rely on its growth only if it also covers the unresolved detail.
            for span in &mut spans {
                if settled_through.is_none_or(|ordinal| span.anchor > ordinal)
                    && (is_positive(span.count) || span.gap == Some(Gap::Unattributed))
                {
                    span.unresolved = Some(interval);
                    span.gap.get_or_insert(Gap::Unattributed);
                }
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
    fn project_spans(
        &self,
        range: OrdinalRange,
        shared_growth: &mut SharedGrowth,
    ) -> Result<Vec<Span>, String> {
        let OrdinalRange {
            first: start,
            last: end,
        } = range;
        let mut selected = Vec::new();
        let mut resumed: [Option<Span>; FIELD_COUNT] = [None; FIELD_COUNT];
        for mut span in self.spans.iter().copied() {
            let ownership = span.possible_ownership();
            let first = ownership.first.max(start);
            let last = ownership.last.min(end);
            if first > last {
                continue;
            }
            let clipped = first != ownership.first || last != ownership.last;
            if span.shares_resume_overlap && !clipped {
                let field = span.field;
                shared_growth.record(&span, span.count.unwrap_or(0), self.overlap_budget[field])?;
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
            let measurement_selected = start <= span.first && span.last <= end;
            let unresolved_selected = span
                .unresolved
                .is_none_or(|interval| start <= interval.first && interval.last <= end);
            let bounded = span
                .bounded
                .filter(|_| measurement_selected && unresolved_selected);
            if let Some(growth) = bounded {
                shared_growth.record(&span, growth.measured, growth.budget)?;
            }
            if clipped {
                span.flat = false;
                if span.count != Some(0) {
                    span.count = bounded
                        .map(|growth| growth.independent)
                        .filter(|&count| count > 0);
                    span.gap.get_or_insert(Gap::Unattributed);
                }
                if !is_positive(span.count) {
                    if span.anchor < start {
                        span.anchor = last;
                    }
                    span.first = first;
                    span.last = last;
                }
            }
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
fn summarize(mut selected: Vec<Span>, keep_flat: bool) -> Result<Vec<Summary>, String> {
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
        if let Some(summary) = summarize_group(group, first.first, end, keep_flat)? {
            summaries.push(summary);
        }
        pending = rest;
    }
    Ok(summaries)
}

fn summarize_group(
    group: &[Span],
    first: u64,
    last: u64,
    keep_flat: bool,
) -> Result<Option<Summary>, String> {
    if !group
        .iter()
        .any(|span| span.gap.is_some() || is_positive(span.count) || (keep_flat && span.flat))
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
                credits.push(DesktopUsageCredit {
                    kind: if span.shares_resume_overlap {
                        DesktopCreditKind::ResumedGrowth
                    } else {
                        DesktopCreditKind::Delta
                    },
                    field: TOKEN_FIELDS[field],
                    snapshot: span.anchor,
                    interval: OrdinalRange {
                        first: span.first,
                        last: span.last,
                    },
                    tokens: count,
                });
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
    reconcile_subsets(&mut sums, &mut incomplete, || unattributed = true);
    credits.retain(|credit| is_positive(sums[credit.field as usize]));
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

fn reconcile_subsets(
    sums: &mut Fields,
    incomplete: &mut [bool; FIELD_COUNT],
    mut conflict: impl FnMut(),
) {
    for (subset, parent) in SUBSET_PARENTS {
        let Some(subset_count) = sums[subset] else {
            continue;
        };
        let parent_count = sums[parent].unwrap_or(0);
        if subset_count <= parent_count {
            continue;
        }
        if incomplete[parent] {
            // Subsets can overlap each other. Each proven lower bound also
            // bounds its parent, even when the subset's total is incomplete.
            sums[parent] = Some(subset_count);
        } else if sums[parent].is_some() {
            sums[subset] = None;
            incomplete[subset] = true;
            conflict();
        }
    }
}
