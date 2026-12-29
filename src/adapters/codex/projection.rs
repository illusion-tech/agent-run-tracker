//! Reconcile a source anchor's admitted intervals before replacing its Run summary.

use std::collections::{BTreeMap, BTreeSet};

use crate::schema::{
    Completeness, DesktopCreditKind, DesktopUsageCredit, DesktopUsageUpdate, EVENT_SCHEMA_VERSION,
    EventEnvelope, EventPayload, MetricMode, MetricScope, NormalizedUsage, OrdinalRange,
    Provenance, TokenField, has_declared_usage_gap,
};

use super::{
    DESKTOP_SOURCE, DesktopFilter, Diagnostics, desktop_position, desktop_request_identity,
    desktop_request_with_metadata, source_anchor, totals,
};
use crate::identity::{DesktopRecord, PublicAnchor, RecordKey};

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

type CreditKey = (DesktopCreditKind, TokenField, u64);

struct Revision<'a> {
    event: &'a EventEnvelope,
    number: u64,
    source_last_ordinal: u64,
    admitted: BTreeMap<u64, u64>,
    credits: BTreeMap<CreditKey, &'a DesktopUsageCredit>,
    usage: Option<&'a NormalizedUsage>,
    gap_reason: Option<&'a str>,
    missing_compaction_responses: &'a [PublicAnchor],
}

impl Revision<'_> {
    fn check_compaction_markers(&self, markers: &[super::CompactionMarker]) -> Result<(), String> {
        if !crate::pending_state::names(self.gap_reason, "missing_compaction_response") {
            return Ok(());
        }
        // Only the original ranges can witness the previously admitted
        // markers. A historical unenumerated reason proves at least one.
        let retained: BTreeSet<_> = markers
            .iter()
            .filter(|m| {
                self.admitted
                    .range(..=m.ordinal)
                    .next_back()
                    .is_some_and(|(_, last)| m.ordinal <= *last)
            })
            .map(|m| &m.response)
            .collect();
        if retained.is_empty()
            || self
                .missing_compaction_responses
                .iter()
                .any(|id| !retained.contains(id))
        {
            return Err(format!(
                "Codex Desktop 原选区缺少已记录的压缩标记 ({OVERLAP})"
            ));
        }
        Ok(())
    }

    fn ranges(&self) -> Vec<OrdinalRange> {
        self.admitted
            .iter()
            .map(|(&first, &last)| OrdinalRange { first, last })
            .collect()
    }
}

pub(super) fn validate_history(events: &[EventEnvelope]) -> Result<(), String> {
    latest_revisions(events).map(|_| ())
}

fn latest_revisions(events: &[EventEnvelope]) -> Result<BTreeMap<&str, Revision<'_>>, String> {
    // The public log can be read in either order. Apply changes in revision
    // order, retaining only the current intervals and credit values.
    let mut ordered: Vec<_> = events
        .iter()
        .filter_map(|event| {
            if let EventPayload::DesktopUsage {
                revision,
                provenance,
                ..
            } = &event.payload
                && provenance.source == DESKTOP_SOURCE
            {
                Some((*revision, event))
            } else {
                None
            }
        })
        .collect();
    ordered.sort_unstable_by_key(|(revision, _)| *revision);
    let mut latest = BTreeMap::<_, Revision<'_>>::new();
    let mut measurements = BTreeMap::new();
    for (revision, event) in ordered {
        let EventPayload::DesktopUsage {
            source_last_ordinal,
            update,
            ranges,
            credits,
            missing_compaction_responses,
            usage,
            provenance,
            ..
        } = &event.payload
        else {
            continue;
        };
        let anchor = source_anchor(provenance);
        let previous = latest.remove(anchor);
        let invalid = || format!("Codex Desktop 用量修订 {revision} 的证据或范围无效");
        let incremental = *update == DesktopUsageUpdate::Delta;
        if previous.as_ref().is_some_and(|old| old.number >= revision)
            || incremental
                && (previous.as_ref().map_or(0, |old| old.number).checked_add(1) != Some(revision)
                    || previous
                        .as_ref()
                        .is_some_and(|old| old.source_last_ordinal > *source_last_ordinal))
        {
            return Err(invalid());
        }
        let (mut admitted, mut known) = previous.filter(|_| incremental).map_or_else(
            || (BTreeMap::new(), BTreeMap::new()),
            |old| (old.admitted, old.credits),
        );
        for &range in ranges {
            if range.first > range.last || range.last > *source_last_ordinal {
                return Err(invalid());
            }
            include_range(&mut admitted, range);
        }
        if admitted.is_empty() {
            return Err(invalid());
        }
        let mut changed = BTreeSet::new();
        for credit in credits {
            let key = credit.key();
            if !changed.insert(key)
                || !credit.interval.includes(credit.snapshot)
                || !admitted
                    .range(..=credit.interval.first)
                    .next_back()
                    .is_some_and(|(_, &last)| last >= credit.interval.last)
                || (credit.kind == DesktopCreditKind::Delta
                    && known
                        .get(&key)
                        .is_some_and(|old| old.tokens > credit.tokens))
                || (credit.kind != DesktopCreditKind::Delta
                    && measurements
                        .insert((anchor, key), credit)
                        .is_some_and(|old| old != credit))
            {
                return Err(invalid());
            }
            known.insert(key, credit);
        }
        latest.insert(
            anchor,
            Revision {
                event,
                number: revision,
                source_last_ordinal: *source_last_ordinal,
                admitted,
                credits: known,
                usage: usage.as_ref(),
                gap_reason: provenance.gap_reason.as_deref(),
                missing_compaction_responses,
            },
        );
    }
    Ok(latest)
}

fn include_range(admitted: &mut BTreeMap<u64, u64>, mut range: OrdinalRange) {
    if let Some((&first, &last)) = admitted.range(..=range.first).next_back()
        && range.first <= last.saturating_add(1)
    {
        admitted.remove(&first);
        range.first = first;
        range.last = range.last.max(last);
    }
    while let Some((&first, &last)) = admitted
        .range(range.first..=range.last.saturating_add(1))
        .next()
    {
        admitted.remove(&first);
        range.last = range.last.max(last);
    }
    admitted.insert(range.first, range.last);
}

fn new_admissions(admitted: &[OrdinalRange], current: OrdinalRange) -> Vec<OrdinalRange> {
    let mut pending = current.first;
    let mut additions = Vec::new();
    for range in admitted {
        if range.last < pending {
            continue;
        }
        if range.first > current.last {
            break;
        }
        if pending < range.first {
            additions.push(OrdinalRange {
                first: pending,
                last: range.first - 1,
            });
        }
        if range.last >= current.last {
            return additions;
        }
        pending = range.last + 1;
    }
    additions.push(OrdinalRange {
        first: pending,
        last: current.last,
    });
    additions
}

fn include_admission(previous: Option<&Revision<'_>>, current: OrdinalRange) -> Vec<OrdinalRange> {
    let mut admitted = previous.map_or_else(BTreeMap::new, |old| old.admitted.clone());
    include_range(&mut admitted, current);
    admitted
        .into_iter()
        .map(|(first, last)| OrdinalRange { first, last })
        .collect()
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
    /// Rejects an ambiguous attribution, changed measurements or lost observed usage.
    pub fn prepare_desktop_usage(
        &mut self,
        filter: &DesktopFilter,
        run: &str,
        existing: &str,
        incoming: &mut Vec<EventEnvelope>,
    ) -> Result<Option<EventEnvelope>, String> {
        self.tool_replay = false;
        let (Some(source), Some(current), Some(anchor)) = (
            &self.desktop_totals,
            self.current_range(filter),
            self.source_anchor.as_deref(),
        ) else {
            return Ok(None);
        };
        let events = read_run(existing)?;
        // Folding a result into its call removes the result position from
        // incoming events. It must not swallow a previously recorded attempt.
        if !self.desktop_result_ordinals.is_empty()
            && events.iter().any(|event| {
                super::tools::is_direct(event)
                    && desktop_position(event, anchor)
                        .is_some_and(|n| self.desktop_result_ordinals.contains(&n))
            })
        {
            return Err("Codex Desktop 工具调用身份冲突 (conflicting_desktop_tool)".into());
        }
        let replay = super::tools::reconcile(&events, incoming)?;
        check_published_responses(source, &events, |id, _| id == anchor, |_| None)?;
        self.refresh_request_metadata(anchor, filter, &events, incoming)?;
        let revisions = latest_revisions(&events)?;
        let previous = revisions.get(anchor);
        let first = self.first_ordinal.unwrap_or(0);
        let source_last_ordinal = self.last_ordinal.unwrap_or(0);
        if let Some(previous) = previous
            && previous.source_last_ordinal > source_last_ordinal
        {
            return Err(format!(
                "Codex Desktop 日志早于已发布的用量证据 ({OVERLAP})"
            ));
        }
        if let Some(old) = previous {
            old.check_compaction_markers(&self.compaction_markers)?;
        }
        let ranges = include_admission(previous, current);
        let credits = source.measurements(first, &ranges);
        let projected = source.project_ranges(first, &ranges)?;
        let totals::UsageBounds { usage, mut gaps } = projected.bounds()?;
        // Check all admitted ranges on every revision. A new slice cannot
        // clear an older gap, but a response anywhere in the grown file can.
        let mut missing_compaction_responses: Vec<_> = self
            .compaction_markers
            .iter()
            .filter(|marker| {
                !marker.matched && ranges.iter().any(|range| range.includes(marker.ordinal))
            })
            .map(|marker| marker.response.clone())
            .collect();
        missing_compaction_responses.sort_unstable();
        missing_compaction_responses.dedup();
        if !missing_compaction_responses.is_empty() {
            gaps.insert("missing_compaction_response");
        }
        if let Some(previous) = previous {
            check_published_measurements(source, previous, &credits)?;
            let attributed = previous
                .usage
                .map(|usage| totals::complete_summary_usage(usage, previous.gap_reason));
            if totals::sum_decreases(attributed.iter(), usage.as_ref())? {
                return Err(format!(
                    "Codex Desktop 新证据无法支持此 Run 已精确归属的用量 ({OVERLAP})"
                ));
            }
            let recorded_requests: BTreeMap<_, _> = events
                .iter()
                .filter_map(|event| match &event.payload {
                    EventPayload::RequestCompleted {
                        request_id,
                        usage,
                        provenance,
                        ..
                    } if provenance.source == DESKTOP_SOURCE
                        && provenance.scope == MetricScope::Request
                        && source_anchor(provenance) == anchor =>
                    {
                        Some((request_id, usage.observed_lower_bound()))
                    }
                    _ => None,
                })
                .collect();
            let published = previous.usage.into_iter().chain(recorded_requests.values());
            let observed = source.observed_usage(&ranges, usage.as_ref())?;
            if totals::sum_decreases(published, Some(&observed))? {
                return Err(format!(
                    "Codex Desktop 新证据无法支持此 Run 已发布的用量下界 ({OVERLAP})"
                ));
            }
        }
        self.usage_summaries = projected.summaries.len();
        self.snapshot_audit = projected.audit;
        self.gap_reasons
            .extend(gaps.iter().map(|reason| (*reason).to_owned()));

        if previous.is_none() {
            self.check_existing_usage(true, existing)?;
            let legacy: Vec<_> = events
                .iter()
                .filter_map(|event| match &event.payload {
                    EventPayload::RequestCompleted {
                        usage, provenance, ..
                    } if provenance.source == DESKTOP_SOURCE
                        && provenance.scope == MetricScope::RunSelf
                        && source_anchor(provenance) == anchor =>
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
        let ranges = new_admissions(&previous.map_or_else(Vec::new, Revision::ranges), current);
        let credits: Vec<_> = credits
            .into_iter()
            .filter(|credit| {
                previous
                    .and_then(|old| old.credits.get(&credit.key()))
                    .is_none_or(|&old| old != credit)
            })
            .collect();
        if let Some(old) = previous
            && ranges.is_empty()
            && credits.is_empty()
            && old.usage == usage.as_ref()
            && old.gap_reason == gap_reason.as_deref()
            && old.missing_compaction_responses == missing_compaction_responses
        {
            // A matched result can coexist with an independently bound
            // request only when no claim, credit or usage is being added.
            self.tool_replay = replay && incoming.iter().all(super::tools::is_direct);
            return Ok(Some(old.event.clone()));
        }
        let revision = previous
            .map_or(0, |old| old.number)
            .checked_add(1)
            .filter(|&number| i64::try_from(number).is_ok())
            .ok_or("Codex Desktop 修订序号溢出")?;
        Ok(Some(EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: RecordKey::CodexDesktop {
                anchor: PublicAnchor::parse(anchor)?,
                record: DesktopRecord::Usage {
                    run: run.to_owned(),
                    revision,
                },
            }
            .encode(),
            native_event_id: None,
            run_id: run.to_owned(),
            recorded_at_ms: None,
            payload: EventPayload::DesktopUsage {
                revision,
                source_last_ordinal,
                update: DesktopUsageUpdate::Delta,
                ranges,
                credits,
                missing_compaction_responses,
                usage,
                provenance: Provenance {
                    source: DESKTOP_SOURCE.into(),
                    producer_instance_id: self.producer_instance_id.clone(),
                    source_anchor: Some(anchor.to_owned()),
                    metric_mode: MetricMode::Delta,
                    scope: MetricScope::RunSelf,
                    completeness: if gap_reason.is_none() {
                        Completeness::Complete
                    } else {
                        Completeness::Partial
                    },
                    gap_reason,
                    adapter_version: super::DESKTOP_USAGE_VERSION.into(),
                },
            },
        }))
    }

    fn refresh_request_metadata(
        &self,
        anchor: &str,
        filter: &DesktopFilter,
        published: &[EventEnvelope],
        incoming: &mut Vec<EventEnvelope>,
    ) -> Result<(), String> {
        let mut latest = BTreeMap::<u64, (i64, &EventEnvelope)>::new();
        for event in published {
            if let EventPayload::RequestCompleted { provenance, .. } = &event.payload
                && source_anchor(provenance) == anchor
                && let Some((ordinal, revision)) = desktop_request_identity(event)
                && latest.get(&ordinal).is_none_or(|(old, _)| revision > *old)
            {
                latest.insert(ordinal, (revision, event));
            }
        }
        if latest.is_empty() {
            return Ok(());
        }
        incoming.retain(|event| {
            desktop_request_identity(event)
                .is_none_or(|(ordinal, _)| !latest.contains_key(&ordinal))
        });
        for (ordinal, (revision, old)) in latest {
            let Some(current) = self.desktop_requests.get(&ordinal) else {
                return Err(format!(
                    "Codex Desktop 序号 {ordinal} 已发布响应缺失 ({OVERLAP})"
                ));
            };
            let (_, current_revision) = desktop_request_identity(current).unwrap_or_default();
            // Desktop names one model `gpt-…` in some records and
            // `openai/gpt-…` in others; a replay and a revision both keep
            // the name the response was first published with.
            let mut kept = current.clone();
            if let (
                EventPayload::RequestCompleted { raw_model_id, .. },
                EventPayload::RequestCompleted {
                    raw_model_id: old_raw,
                    ..
                },
            ) = (&mut kept.payload, &old.payload)
                && super::desktop::same_desktop_model(raw_model_id, old_raw)
            {
                raw_model_id.clone_from(old_raw);
            }
            let mut replayed = kept.clone();
            replayed.ingest_event_id.clone_from(&old.ingest_event_id);
            if replayed.same_record(old) {
                if filter.includes(ordinal) {
                    incoming.push(old.clone());
                }
                continue;
            }
            if current_revision <= revision
                || !desktop_request_with_metadata(old, &kept)
                    .is_some_and(|merged| merged.same_record(&kept))
            {
                return Err(format!(
                    "Codex Desktop 序号 {ordinal} 已发布响应归属冲突 ({OVERLAP})"
                ));
            }
            incoming.push(kept);
        }
        Ok(())
    }

    /// Bind the response history up to this hosted turn. Later imports may
    /// select a shorter prefix without access to this snapshot. Keep only
    /// opaque comparisons, never native IDs or additional usage records.
    pub fn hosted_prefix(
        &self,
        last: u64,
        selected: &[EventEnvelope],
    ) -> Vec<(PublicAnchor, PublicAnchor)> {
        if self.reverted {
            return Vec::new();
        }
        let originals: BTreeMap<_, _> = selected
            .iter()
            .filter_map(|e| Some((desktop_request_identity(e)?.0, e)))
            .collect();
        self.desktop_requests
            .range(..=last)
            .filter_map(|(&ordinal, event)| {
                let record = originals.get(&ordinal).copied().unwrap_or(event);
                let EventPayload::RequestCompleted { usage, .. } = &record.payload else {
                    return None;
                };
                let key = PublicAnchor::derive(
                    "art-codex-position-v1",
                    &format!("{}:{ordinal}", self.source_anchor.as_deref()?),
                );
                let digest = PublicAnchor::derive(
                    "art-codex-prefix-v1",
                    &serde_json::to_string(&(
                        &key,
                        self.hosted_responses.get(&ordinal),
                        crate::usage::fields(usage),
                    ))
                    .expect("response fields"),
                );
                Some((key, digest))
            })
            .collect()
    }

    /// Check whether the new admission would overlap another Run's recorded usage.
    ///
    /// # Errors
    /// Rejects overlap, invalid records and retractions of earlier published usage.
    pub fn check_other_desktop_usage(
        &self,
        filter: &DesktopFilter,
        existing: &str,
    ) -> Result<(), String> {
        self.check_other_desktop_records(filter, &read_run(existing)?)
    }

    pub(crate) fn check_other_desktop_records(
        &self,
        filter: &DesktopFilter,
        events: &[EventEnvelope],
    ) -> Result<(), String> {
        let (Some(source), Some(current), Some(target)) = (
            &self.desktop_totals,
            self.current_range(filter),
            self.source_anchor.as_deref(),
        ) else {
            return Ok(());
        };
        let claims_source = source.overlaps_admission(current, &[current]);
        let first = self.first_ordinal.unwrap_or(0);
        let source_last = self.last_ordinal.unwrap_or(0);
        let mut bound = BTreeSet::new();
        // Two independently guarded branches may reuse an ordinal.
        // Hosted ownership already checks the response and log identities.
        // Never relax the ordinal check on unbound legacy observations.
        if self.hosted_tools.is_some() {
            let held: Vec<_> = events
                .iter()
                .filter_map(crate::execution::member)
                .filter(|m| {
                    RecordKey::decode(&m.record_id)
                        .is_ok_and(|k| k.anchor().is_some_and(|a| a.as_str() == target))
                })
                .collect();
            bound.extend(held.iter().map(|m| m.record_id.as_str()));
            if !held.is_empty()
                && (self.reverted || held.iter().any(|m| m.history.is_some()))
                && events
                    .iter()
                    .filter(|e| {
                        e.source() == Some(DESKTOP_SOURCE) && e.source_anchor() == Some(target)
                    })
                    .all(|e| held.iter().any(|m| m.record_id == e.ingest_event_id))
            {
                return Ok(());
            }
            for m in held {
                if let Ok(RecordKey::CodexDesktop {
                    record: DesktopRecord::Position(n),
                    ..
                }) = RecordKey::decode(&m.record_id)
                    && n <= source_last
                    && self.hosted_responses.get(&n) != m.response.as_ref()
                {
                    return Err(format!("Codex Desktop 响应身份不一致 ({OVERLAP})"));
                }
            }
        }
        // A rollback request is keyed by its subject. Recover its ordinal
        // only from the immutable binding to this exact response and base.
        // The ordinary measurement and overlapping range checks still apply.
        let mut suffix = BTreeMap::new();
        if self.tool_replay
            && let Some((base, session)) = &self.history_base
        {
            for event in events {
                if let Some(m) = crate::execution::member(event)
                    && let Some(h) = &m.history
                    && !current.includes(h.ordinal)
                    && &m.session == session
                    && base.matches(&m.instance, h)
                    && m.valid_shape()
                    && self.hosted_responses.get(&h.ordinal) == m.response.as_ref()
                    && suffix
                        .insert(m.record_id.as_str(), (&event.run_id, m, h.ordinal))
                        .is_some()
                {
                    return Err(format!("Codex Desktop 回退响应绑定冲突 ({OVERLAP})"));
                }
            }
        }
        let request_anchors = check_published_responses(
            source,
            events,
            |id, event| {
                // A hosted prefix cannot attest to future bound turns. The
                // longer snapshot must still agree on the entire shared prefix.
                id == target
                    && !(bound.contains(event.ingest_event_id.as_str())
                        && desktop_request_identity(event).is_some_and(|(n, _)| n > source_last))
            },
            |event| {
                let &(run, member, ordinal) = suffix.get(event.ingest_event_id.as_str())?;
                (run == &event.run_id && member.matches(event)).then_some(ordinal)
            },
        )?;
        let declared_gap = events.iter().any(|event| {
            matches!(&event.payload, EventPayload::RunEnded { provenance, .. }
                if has_declared_usage_gap(provenance.gap_reason.as_deref()))
        });
        for event in events {
            let EventPayload::ToolCallCompleted { provenance, .. } = &event.payload else {
                continue;
            };
            let anchor = source_anchor(provenance);
            if provenance.source == DESKTOP_SOURCE
                && anchor == target
                && desktop_position(event, anchor).is_some_and(|ordinal| {
                    self.desktop_tool_ordinals.contains(&ordinal)
                        || self.desktop_result_ordinals.contains(&ordinal)
                })
            {
                return Err(format!("Codex Desktop 工具调用已归属另一 Run ({OVERLAP})"));
            }
        }
        for (anchor, previous) in latest_revisions(events)? {
            if anchor != target {
                continue;
            }
            let had_requests = request_anchors.contains(anchor);
            let known_request_count = had_requests && !declared_gap;
            let must_preserve_bounds = known_request_count
                || previous
                    .usage
                    .is_some_and(|usage| totals::has_usage_claim(usage, previous.gap_reason));
            if !had_requests && !must_preserve_bounds && previous.credits.is_empty() {
                continue;
            }
            if previous.source_last_ordinal > source_last {
                return Err(format!(
                    "Codex Desktop 日志早于另一 Run 已用的证据 ({OVERLAP})"
                ));
            }
            let ranges = previous.ranges();
            if claims_source && source.overlaps_admission(current, &ranges) {
                return Err(format!(
                    "Codex Desktop 选区包含另一 Run 已导入的请求或用量 ({OVERLAP})"
                ));
            }
            if !previous.credits.is_empty() {
                check_published_measurements(
                    source,
                    &previous,
                    &source.measurements(first, &ranges),
                )?;
            }
            if must_preserve_bounds
                && !source
                    .project_ranges(first, &ranges)?
                    .bounds()?
                    .supports_published(previous.usage, previous.gap_reason, known_request_count)
            {
                return Err(format!(
                    "Codex Desktop 新证据无法支持另一 Run 已入账的用量或请求覆盖 ({OVERLAP})"
                ));
            }
        }
        if claims_source && let Some(audit) = &self.snapshot_audit {
            self.check_usage_records(false, events, target, audit)?;
        }
        Ok(())
    }
}

fn check_published_responses<'a>(
    source: &totals::Totals,
    events: &'a [EventEnvelope],
    includes: impl Fn(&str, &EventEnvelope) -> bool,
    bound_ordinal: impl Fn(&EventEnvelope) -> Option<u64>,
) -> Result<BTreeSet<&'a str>, String> {
    let mut anchors = BTreeSet::new();
    for event in events {
        let EventPayload::RequestCompleted {
            usage, provenance, ..
        } = &event.payload
        else {
            continue;
        };
        let anchor = source_anchor(provenance);
        if provenance.source != DESKTOP_SOURCE
            || provenance.scope != MetricScope::Request
            || !includes(anchor, event)
        {
            continue;
        }
        let ordinal = desktop_request_identity(event)
            .map(|(ordinal, _)| ordinal)
            .or_else(|| bound_ordinal(event));
        if !ordinal.is_some_and(|ordinal| source.supports_response(ordinal, usage)) {
            return Err(format!(
                "Codex Desktop 已发布的响应测量与当前日志不符 ({OVERLAP})"
            ));
        }
        anchors.insert(anchor);
    }
    Ok(anchors)
}

fn check_published_measurements(
    source: &totals::Totals,
    previous: &Revision<'_>,
    current: &[DesktopUsageCredit],
) -> Result<(), String> {
    let readings: BTreeMap<_, _> = current
        .iter()
        .filter(|reading| reading.kind == DesktopCreditKind::ResumedGrowth)
        .map(|reading| ((reading.field, reading.snapshot), reading))
        .collect();
    for &old in previous.credits.values() {
        if old.kind == DesktopCreditKind::CounterReading {
            if source.counter_reading(old.snapshot, old.field) != Some(old.tokens) {
                return Err(format!(
                    "Codex Desktop 已发布的快照读数与当前日志不符 ({OVERLAP})"
                ));
            }
            continue;
        }
        let supported = readings
            .get(&(old.field, old.snapshot))
            .is_some_and(|&reading| {
                match old.kind {
                    DesktopCreditKind::ResumedGrowth => reading == old,
                    DesktopCreditKind::Delta => {
                        // Older revisions stored an attributed amount. Its source
                        // interval still needs enough measured growth after regrouping.
                        old.interval.includes(reading.interval.first)
                            && readings
                                .range(
                                    (old.field, old.interval.first)
                                        ..=(old.field, old.interval.last),
                                )
                                .map(|(_, measurement)| measurement)
                                .filter(|measurement| {
                                    old.interval.includes(measurement.interval.first)
                                })
                                .map(|measurement| measurement.tokens)
                                .sum::<u64>()
                                >= old.tokens
                    }
                    DesktopCreditKind::CounterReading => false,
                }
            });
        if !supported {
            return Err(format!(
                "Codex Desktop 已发布的快照测量与当前日志不符 ({OVERLAP})"
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::adapters::codex::desktop::same_desktop_model;

    #[test]
    fn desktop_model_names_with_and_without_openai_are_one_model() {
        assert!(same_desktop_model("gpt-6.2-sol", "openai/gpt-6.2-sol"));
        assert!(same_desktop_model("openai/gpt-6.2-sol", "gpt-6.2-sol"));
        assert!(same_desktop_model("demo", "demo"));
        assert!(!same_desktop_model("gpt-6.2-sol", "gpt-6.2-astra"));
        assert!(!same_desktop_model("demo", "openai/demo"));
    }
}
