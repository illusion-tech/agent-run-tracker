//! Direct Codex Desktop tools keep one ordinal entity for the entire attempt.
//! Result revisions are immutable and may only strengthen its evidence.
use crate::identity::{Claim, DesktopRecord, PublicAnchor, RecordKey, desktop_request_position};
use crate::outcomes::{self, Fact};
use crate::schema::{
    Completeness, EventEnvelope, EventPayload, MetricMode, MetricScope, ToolStatus,
};
use std::collections::{HashMap, HashSet};

pub const VERSION: &str = "codex-desktop-tools-1";

#[derive(Default, Debug, serde::Serialize)]
pub struct Counts {
    pub attempts: usize,
    pub confirmed: usize,
    pub pending: usize,
    pub unknown: usize,
}

impl Counts {
    pub(super) fn observe(&mut self, e: &EventEnvelope) {
        self.attempts += 1;
        match stage(e) {
            0 => self.pending += 1,
            3 => self.confirmed += 1,
            _ => self.unknown += 1,
        }
    }
}

pub(crate) fn guarded_call(e: &EventEnvelope) -> Option<&str> {
    match outcomes::fact(e)? {
        Fact::CodexToolPosition {
            desktop_call: Some(call),
            ..
        } => Some(call.as_str()),
        _ => None,
    }
}

pub(crate) fn call_key(e: &EventEnvelope) -> Option<&str> {
    match &e.payload {
        EventPayload::ToolCallCompleted {
            native_item_id: Some(call),
            provenance,
            ..
        } if provenance.source == super::DESKTOP_SOURCE
            && provenance.adapter_version == VERSION =>
        {
            Some(call)
        }
        _ => None,
    }
}

pub(crate) fn is_direct(e: &EventEnvelope) -> bool {
    matches!(&e.payload, EventPayload::ToolCallCompleted { provenance, .. }
        if provenance.source == super::DESKTOP_SOURCE)
}

/// Direct tools do not carry a verified log. Compare their positions
/// against each suffix, without equating two independently bound logs.
pub(crate) fn suffix_position(e: &EventEnvelope) -> Option<String> {
    if let Some(Fact::CodexToolPosition {
        thread,
        log: Some(_),
        ordinal,
        ..
    }) = outcomes::fact(e)
    {
        return Some(outcomes::position_key(thread, None, *ordinal));
    }
    let member = crate::execution::member(e)?;
    let history = member.history.as_ref()?;
    let RecordKey::CodexDesktop { anchor, .. } = RecordKey::decode(&member.record_id).ok()? else {
        return None;
    };
    Some(outcomes::position_key(&anchor, None, history.ordinal))
}

pub(crate) fn is_update(e: &EventEnvelope) -> bool {
    matches!(e.payload, EventPayload::ToolCallCompleted { .. })
        && matches!(
            RecordKey::decode(&e.ingest_event_id),
            Ok(RecordKey::CodexDesktop {
                record: DesktopRecord::ToolUpdate { .. },
                ..
            })
        )
}

/// A missing result can still be pending or explicitly finalized. An
/// unstructured result is unknown even while the file continues to grow.
pub(super) fn gaps(
    status: ToolStatus,
    missing: bool,
    started: Option<i64>,
    ended: Option<i64>,
) -> Vec<&'static str> {
    let mut gaps = Vec::new();
    if missing {
        gaps.push("missing_tool_result");
    }
    match status {
        ToolStatus::Pending => gaps.push("pending_tool_result"),
        ToolStatus::Unknown => gaps.push("unknown_tool_status"),
        _ => {}
    }
    if started.is_none() || ended.is_none() {
        gaps.push("missing_timestamp");
    } else if ended < started {
        gaps.push("invalid_tool_interval");
    }
    gaps
}

/// No result yet, finalized without a result, observed output of unknown
/// status, or a verified terminal. A text output is never a timestamped exit.
pub(crate) fn stage(e: &EventEnvelope) -> u64 {
    let EventPayload::ToolCallCompleted {
        status, provenance, ..
    } = &e.payload
    else {
        return 0;
    };
    match status {
        ToolStatus::Pending => 0,
        ToolStatus::Unknown
            if provenance
                .gap_reason
                .as_deref()
                .is_some_and(|r| r.split(',').any(|g| g == "missing_tool_result")) =>
        {
            1
        }
        ToolStatus::Unknown => 2,
        _ => 3,
    }
}

// Every field other than the result, its revision key and the reporting
// producer belongs to the original initiation. Use the same normalization
// for CLI replay and the compact proof kept in the projection.
fn initiation(e: &EventEnvelope) -> EventEnvelope {
    let mut initial = e.clone();
    initial.ingest_event_id.clear();
    if let EventPayload::ToolCallCompleted {
        status,
        ended_at_ms,
        provenance,
        ..
    } = &mut initial.payload
    {
        *status = ToolStatus::Pending;
        *ended_at_ms = None;
        provenance.producer_instance_id.clear();
        provenance.completeness = Completeness::Partial;
        provenance.gap_reason = None;
    }
    initial
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Attempt {
    call: PublicAnchor,
    initiation: PublicAnchor,
    original: Option<u64>,
    first_update: Option<u64>,
    terminal: Option<(ToolStatus, Option<i64>)>,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum Direct {
    // Without a native ID, only an exact replay by the same Run is safe.
    Original(PublicAnchor),
    Tracked(Attempt),
}

/// The scope comes from the native attempt and the digest comes from
/// its locator. Either can occur first in a batch or in a Run file.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct GuardedCalls {
    scopes: HashMap<PublicAnchor, PublicAnchor>,
    digests: HashMap<PublicAnchor, PublicAnchor>,
}

impl GuardedCalls {
    pub(crate) fn observe(&mut self, e: &EventEnvelope) -> Result<(), &'static str> {
        let (index, attempt, value) = match outcomes::fact(e) {
            Some(Fact::ToolAttempt {
                scope,
                call,
                attempt,
                request: None,
            }) if *attempt == outcomes::native_attempt(call) => (&mut self.scopes, attempt, scope),
            Some(Fact::CodexToolPosition {
                attempt,
                desktop_call: Some(call),
                ..
            }) => (&mut self.digests, attempt, call),
            _ => return Ok(()),
        };
        if index
            .insert(attempt.clone(), value.clone())
            .is_some_and(|held| held != *value)
        {
            return Err("conflicting_desktop_tool");
        }
        Ok(())
    }

    fn scoped(&self) -> impl Iterator<Item = Option<(&PublicAnchor, &PublicAnchor)>> {
        self.digests
            .iter()
            .map(|(attempt, call)| self.scopes.get(attempt).map(|scope| (scope, call)))
    }

    pub(crate) fn claims(&self) -> impl Iterator<Item = Claim> {
        self.scoped()
            .flatten()
            .map(|(scope, call)| Claim::Record(format!("scoped-desktop-call:{scope}:{call}")))
    }

    fn check(&self) -> Result<(), &'static str> {
        // Each identified attempt needs a scope. Within that scope the
        // same digest must point back to just one attempt, even across logs.
        let mut seen = HashSet::new();
        for identity in self.scoped() {
            if !seen.insert(identity.ok_or("conflicting_desktop_tool")?) {
                return Err("conflicting_desktop_tool");
            }
        }
        Ok(())
    }
}

/// Direct and guarded imports must not count the same native position.
#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Ledger {
    direct: HashMap<String, Direct>,
    // Ownership also checks the Run for each scoped attempt. An older
    // locator and its later corroboration have different fact IDs.
    guarded: HashMap<String, PublicAnchor>,
    guarded_calls: GuardedCalls,
    suffixes: HashSet<String>,
}

impl Ledger {
    pub(crate) fn observe(&mut self, e: &EventEnvelope) -> Result<(), &'static str> {
        self.guarded_calls.observe(e)?;
        if let Some(key) = suffix_position(e) {
            self.suffixes.insert(key);
        }
        if let Some(Fact::CodexToolPosition {
            thread,
            log,
            ordinal,
            attempt,
            ..
        }) = outcomes::fact(e)
        {
            // Use the exact same namespace as the catalog. A verified
            // rollback log can reuse an ordinal in a different history.
            let key = outcomes::position_key(thread, log.as_ref(), *ordinal);
            if self
                .guarded
                .insert(key, attempt.clone())
                .is_some_and(|held| held != *attempt)
            {
                return Err("conflicting_desktop_tool");
            }
            return Ok(());
        }
        let EventPayload::ToolCallCompleted {
            request_id,
            parent_tool_call_id,
            attempt_count,
            provenance,
            status,
            started_at_ms,
            ended_at_ms,
            ..
        } = &e.payload
        else {
            return Ok(());
        };
        if provenance.source != super::DESKTOP_SOURCE {
            return if *status == ToolStatus::Pending {
                Err("invalid_desktop_tool")
            } else {
                Ok(())
            };
        }
        if provenance.adapter_version != VERSION {
            if *status == ToolStatus::Pending || is_update(e) {
                return Err("invalid_desktop_tool");
            }
            let digest = crate::execution::record_digest(e);
            let held = self
                .direct
                .entry(e.ingest_event_id.clone())
                .or_insert_with(|| Direct::Original(digest.clone()));
            if !matches!(held, Direct::Original(original) if *original == digest) {
                return Err("conflicting_desktop_tool");
            }
            return Ok(());
        }

        let call = PublicAnchor::parse(call_key(e).ok_or("missing_desktop_tool_identity")?)
            .map_err(|_| "invalid_desktop_tool")?;
        let rank = stage(e);
        let expected = gaps(*status, rank <= 1, *started_at_ms, *ended_at_ms);
        let completeness = if expected.is_empty() {
            Completeness::Complete
        } else {
            Completeness::Partial
        };
        if *attempt_count != 1
            || request_id.is_some()
            || parent_tool_call_id.is_some()
            || provenance.scope != MetricScope::RunSelf
            || provenance.metric_mode != MetricMode::Delta
            || provenance.gap_reason != (!expected.is_empty()).then(|| expected.join(","))
            || provenance.completeness != completeness
            || (rank < 3 && ended_at_ms.is_some())
        {
            return Err("invalid_desktop_tool");
        }

        let key = RecordKey::decode(&e.ingest_event_id).map_err(|_| "invalid_desktop_tool")?;
        let initial = PublicAnchor::derive(
            "codex-desktop-initiation-v1",
            &serde_json::to_string(&initiation(e)).map_err(|_| "invalid_desktop_tool")?,
        );
        let Direct::Tracked(attempt) =
            self.direct
                .entry(key.described().encode())
                .or_insert_with(|| {
                    Direct::Tracked(Attempt {
                        call: call.clone(),
                        initiation: initial.clone(),
                        original: None,
                        first_update: None,
                        terminal: None,
                    })
                })
        else {
            return Err("conflicting_desktop_tool");
        };
        if attempt.call != call || attempt.initiation != initial {
            return Err("conflicting_desktop_tool");
        }
        // The two unknown stages and pending have a canonical payload.
        // Terminals at the same stage must also agree on status and time.
        if rank == 3
            && attempt
                .terminal
                .replace((*status, *ended_at_ms))
                .is_some_and(|old| old != (*status, *ended_at_ms))
        {
            return Err("conflicting_desktop_tool");
        }
        if matches!(
            key,
            RecordKey::CodexDesktop {
                record: DesktopRecord::ToolUpdate { .. },
                ..
            }
        ) {
            attempt.first_update = Some(attempt.first_update.map_or(rank, |old| old.min(rank)));
        } else if attempt
            .original
            .replace(rank)
            .is_some_and(|old| old != rank)
        {
            return Err("conflicting_desktop_tool");
        }
        Ok(())
    }

    /// Defer presence and ordering checks until the complete batch is known.
    /// Intermediate updates can arrive late but must improve on the original.
    pub(crate) fn check(
        &self,
        mut requests: impl Iterator<Item = impl AsRef<str>>,
    ) -> Result<(), &'static str> {
        if self.direct.is_empty() && self.guarded.is_empty() {
            return Ok(());
        }
        if self
            .guarded
            .keys()
            .chain(&self.suffixes)
            .any(|key| self.direct.contains_key(key))
            || requests.any(|key| {
                self.direct.contains_key(key.as_ref()) || self.guarded.contains_key(key.as_ref())
            })
        {
            return Err("conflicting_desktop_tool");
        }
        self.guarded_calls.check()?;
        // A direct import lacks the evidence to distinguish guarded scopes.
        let mut calls: HashSet<_> = self.guarded_calls.digests.values().collect();
        for tool in self.direct.values() {
            let Direct::Tracked(attempt) = tool else {
                continue;
            };
            let base = attempt.original.ok_or("missing_desktop_tool")?;
            if !calls.insert(&attempt.call) || attempt.first_update.is_some_and(|rank| rank <= base)
            {
                return Err("conflicting_desktop_tool");
            }
        }
        Ok(())
    }
}

/// A Run file must be self-contained. Unlike API retries, duplicate
/// physical lines in the same file are invalid even when identical.
pub(crate) fn check<'a>(
    events: impl Iterator<Item = &'a EventEnvelope> + Clone,
) -> Result<(), &'static str> {
    let mut ledger = Ledger::default();
    let mut seen = HashSet::new();
    for event in events.clone() {
        if is_direct(event) && !seen.insert(&event.ingest_event_id) {
            return Err("duplicate_identity");
        }
        ledger.observe(event)?;
    }
    ledger.check(events.filter_map(desktop_request_position))
}

/// Called under the Run lock. Replays reuse the original key and facts,
/// even if the caller read a less informative snapshot before taking the lock.
/// Returns true only for known tools. An unkeyed neighbor must be an exact
/// replay of its original evidence and cannot acquire a result by position.
pub(super) fn reconcile(
    existing: &[EventEnvelope],
    incoming: &mut [EventEnvelope],
) -> Result<bool, String> {
    let mut latest = HashMap::<&str, &EventEnvelope>::new();
    for e in existing {
        if let EventPayload::ToolCallCompleted {
            tool_call_id,
            provenance,
            ..
        } = &e.payload
            && provenance.source == super::DESKTOP_SOURCE
            && latest
                .get(tool_call_id.as_str())
                .is_none_or(|old| stage(old) < stage(e))
        {
            latest.insert(tool_call_id, e);
        }
    }
    let mut replay = !incoming.is_empty();
    for e in incoming {
        let EventPayload::ToolCallCompleted { tool_call_id, .. } = &e.payload else {
            replay = false;
            continue;
        };
        let Some(&old) = latest.get(tool_call_id.as_str()) else {
            replay = false;
            continue;
        };
        if call_key(e).is_none() {
            replay &= old.same_record(e);
            continue;
        }
        if call_key(old).is_none() {
            replay = false;
            // Old records have no call digest. An unchanged historical row
            // may replay, but the ordinal alone cannot prove a new result.
            let mut legacy = e.clone();
            if let EventPayload::ToolCallCompleted {
                native_item_id,
                provenance,
                ..
            } = &mut legacy.payload
            {
                *native_item_id = None;
                provenance.adapter_version = super::desktop::ADAPTER_VERSION.into();
            }
            // Earlier readers timed text-only outputs. Preserve that old
            // interval on a replay, and never promote an ordinal-only match.
            let no_new_result = stage(&legacy) < 3
                && stage(&legacy) <= stage(old)
                && initiation(old) == initiation(&legacy);
            if !legacy.same_record(old) && !no_new_result {
                return Err("旧工具记录缺少可核验的原始调用身份 (unverified_desktop_tool)".into());
            }
            *e = old.clone();
            continue;
        }
        if initiation(old) != initiation(e) {
            return Err("Codex Desktop 工具调用身份冲突 (conflicting_desktop_tool)".into());
        }
        if stage(e) <= stage(old) {
            if stage(e) == stage(old) {
                e.ingest_event_id.clone_from(&old.ingest_event_id);
                if !e.same_record(old) {
                    return Err("Codex Desktop 工具结果状态冲突 (conflicting_desktop_tool)".into());
                }
            }
            *e = old.clone();
            continue;
        }
        let Ok(RecordKey::CodexDesktop {
            anchor,
            record: DesktopRecord::Position(ordinal),
        }) = RecordKey::decode(&e.ingest_event_id)
        else {
            return Err("invalid_desktop_tool".into());
        };
        e.ingest_event_id = RecordKey::CodexDesktop {
            anchor,
            record: DesktopRecord::ToolUpdate {
                ordinal,
                stage: stage(e),
            },
        }
        .encode();
    }
    Ok(replay)
}
