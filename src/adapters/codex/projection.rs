//! Reconcile a producer's admitted intervals before replacing its Run summary.

use std::collections::{BTreeMap, BTreeSet};

use crate::schema::{
    Completeness, DesktopUsageCredit, EventEnvelope, EventPayload, MetricMode, MetricScope,
    NormalizedUsage, OrdinalRange, Provenance, SCHEMA_VERSION,
};

use super::{DESKTOP_SOURCE, DesktopFilter, Diagnostics, totals};

const OVERLAP: &str = "ambiguous_usage_overlap";

pub(super) fn read_run(contents: &str) -> Result<Vec<EventEnvelope>, String> {
    contents
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            serde_json::from_str(line).map_err(|_| "已有 Run 记录无法解析，不能核验累计用量".into())
        })
        .collect()
}

pub(super) struct Revision<'a> {
    number: u64,
    source_last_ordinal: u64,
    ranges: &'a [OrdinalRange],
    credits: &'a [DesktopUsageCredit],
    usage: Option<&'a NormalizedUsage>,
    gap_reason: Option<&'a str>,
}

pub(super) fn latest_revisions(events: &[EventEnvelope]) -> BTreeMap<&str, Revision<'_>> {
    let mut latest = BTreeMap::<_, Revision<'_>>::new();
    for event in events {
        if let EventPayload::DesktopUsage {
            revision,
            source_last_ordinal,
            ranges,
            credits,
            usage,
            provenance,
        } = &event.payload
            && provenance.source == DESKTOP_SOURCE
        {
            let producer = provenance.producer_instance_id.as_str();
            if latest
                .get(producer)
                .is_none_or(|old| old.number < *revision)
            {
                latest.insert(
                    producer,
                    Revision {
                        number: *revision,
                        source_last_ordinal: *source_last_ordinal,
                        ranges,
                        credits,
                        usage: usage.as_ref(),
                        gap_reason: provenance.gap_reason.as_deref(),
                    },
                );
            }
        }
    }
    latest
}

fn insert_range(ranges: &[OrdinalRange], current: OrdinalRange) -> Vec<OrdinalRange> {
    let mut ordered = ranges.to_vec();
    ordered.push(current);
    ordered.sort_unstable_by_key(|range| range.first);
    let mut joined: Vec<OrdinalRange> = Vec::new();
    for range in ordered {
        if let Some(tail) = joined
            .last_mut()
            .filter(|tail| range.first <= tail.last.saturating_add(1))
        {
            tail.last = tail.last.max(range.last);
        } else {
            joined.push(range);
        }
    }
    joined
}

impl Diagnostics {
    fn current_range(&self, filter: &DesktopFilter) -> Option<OrdinalRange> {
        let first = self.first_ordinal?.max(filter.from_ordinal.unwrap_or(0));
        let last = self
            .last_ordinal?
            .min(filter.to_ordinal.unwrap_or(u64::MAX));
        (first <= last).then_some(OrdinalRange { first, last })
    }

    /// Prepare the next snapshot projection while the target Run is locked.
    ///
    /// # Errors
    /// Rejects an ambiguous attribution or any retracting change to a published credit.
    pub fn prepare_desktop_usage(
        &mut self,
        filter: &DesktopFilter,
        run: &str,
        producer: &str,
        existing: &str,
    ) -> Result<Option<EventEnvelope>, String> {
        let (Some(source), Some(current)) = (&self.desktop_totals, self.current_range(filter))
        else {
            return Ok(None);
        };
        let events = read_run(existing)?;
        let revisions = latest_revisions(&events);
        let previous = revisions.get(producer);
        let first = self.first_ordinal.unwrap_or(0);
        let source_last_ordinal = self.last_ordinal.unwrap_or(0);
        if let Some(previous) = previous
            && previous.source_last_ordinal > source_last_ordinal
        {
            return Err(format!(
                "Codex Desktop 日志早于已发布的用量证据 ({OVERLAP})"
            ));
        }
        let ranges = insert_range(previous.map_or(&[], |old| old.ranges), current);
        let projected = source.project_ranges(first, &ranges)?;
        let credits = projected.credits();
        if let Some(previous) = previous {
            check_published_credits(previous, &credits)?;
        }
        let totals::UsageBounds { usage, gaps } = projected.bounds()?;
        self.usage_summaries = projected.summaries.len();
        self.snapshot_audit = projected.audit;
        self.gap_reasons
            .extend(gaps.iter().map(|reason| (*reason).to_owned()));

        if previous.is_none() {
            let producers = BTreeSet::from([producer.to_owned()]);
            self.check_existing_usage(&producers, Some(producer), existing)?;
            let legacy: Vec<_> = events
                .iter()
                .filter_map(|event| match &event.payload {
                    EventPayload::RequestCompleted {
                        usage, provenance, ..
                    } if provenance.source == DESKTOP_SOURCE
                        && provenance.scope == MetricScope::RunSelf
                        && provenance.producer_instance_id == producer =>
                    {
                        Some(usage)
                    }
                    _ => None,
                })
                .collect();
            if totals::sum_decreases(legacy, usage.as_ref())? {
                return Err(format!("请按原范围重放已有 Codex Desktop 汇总 ({OVERLAP})"));
            }
        }
        let gap_reason = (!gaps.is_empty()).then(|| gaps.into_iter().collect::<Vec<_>>().join(","));
        let unchanged = previous.is_some_and(|old| {
            old.ranges == ranges
                && old.credits == credits
                && old.usage == usage.as_ref()
                && old.gap_reason == gap_reason.as_deref()
        });
        let revision = previous
            .map_or(0, |old| old.number)
            .checked_add(u64::from(!unchanged))
            .ok_or("Codex Desktop 修订序号溢出")?;
        let source_last_ordinal = previous
            .filter(|_| unchanged)
            .map_or(source_last_ordinal, |old| old.source_last_ordinal);
        Ok(Some(EventEnvelope {
            schema_version: SCHEMA_VERSION,
            ingest_event_id: format!("{DESKTOP_SOURCE}:{producer}:usage:{run}:{revision}"),
            native_event_id: None,
            run_id: run.to_owned(),
            recorded_at_ms: None,
            payload: EventPayload::DesktopUsage {
                revision,
                source_last_ordinal,
                ranges,
                credits,
                usage,
                provenance: Provenance {
                    source: DESKTOP_SOURCE.into(),
                    producer_instance_id: producer.to_owned(),
                    metric_mode: MetricMode::Delta,
                    scope: MetricScope::RunSelf,
                    completeness: if gap_reason.is_none() {
                        Completeness::Complete
                    } else {
                        Completeness::Partial
                    },
                    gap_reason,
                    adapter_version: "codex-desktop-0.2".into(),
                },
            },
        }))
    }

    /// Check whether the new admission would overlap another Run's recorded usage.
    ///
    /// # Errors
    /// Rejects overlap, invalid records and retractions of earlier published usage.
    pub fn check_other_desktop_usage(
        &self,
        filter: &DesktopFilter,
        producers: &BTreeSet<String>,
        existing: &str,
    ) -> Result<(), String> {
        let (Some(source), Some(current)) = (&self.desktop_totals, self.current_range(filter))
        else {
            return Ok(());
        };
        if !source.overlaps(current, &[current]) {
            return Ok(());
        }
        let events = read_run(existing)?;
        for (producer, previous) in latest_revisions(&events) {
            if producers.contains(producer) {
                if previous.source_last_ordinal > self.last_ordinal.unwrap_or(0) {
                    return Err(format!(
                        "Codex Desktop 日志早于另一 Run 已用的证据 ({OVERLAP})"
                    ));
                }
                if source.overlaps(current, previous.ranges) {
                    return Err(format!(
                        "Codex Desktop 选区包含另一 Run 已导入的用量 ({OVERLAP})"
                    ));
                }
                if !previous.credits.is_empty() {
                    let projected =
                        source.project_ranges(self.first_ordinal.unwrap_or(0), previous.ranges)?;
                    check_published_credits(&previous, &projected.credits())?;
                }
            }
        }
        self.check_existing_usage(producers, None, existing)
    }
}

fn check_published_credits(
    previous: &Revision<'_>,
    current: &[DesktopUsageCredit],
) -> Result<(), String> {
    let current: BTreeMap<_, _> = current
        .iter()
        .map(|credit| ((credit.kind, credit.field, credit.snapshot), credit.tokens))
        .collect();
    if previous.credits.iter().any(|old| {
        current
            .get(&(old.kind, old.field, old.snapshot))
            .is_none_or(|&count| count < old.tokens)
    }) {
        return Err(format!("Codex Desktop 新证据与已发布用量重叠 ({OVERLAP})"));
    }
    Ok(())
}
