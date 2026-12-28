//! Direct Codex Desktop tools keep one ordinal entity for the entire attempt.
//! Result revisions are immutable and may only strengthen its evidence.
use crate::identity::{DesktopRecord, PublicAnchor, RecordKey};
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

/// The native key is only meaningful within one source, session and namespace.
pub(super) fn call_digest(thread: &PublicAnchor, namespace: &str, id: &str) -> String {
    PublicAnchor::derive(
        "codex-desktop-tool-v1",
        &format!("{thread}:{namespace}:{id}"),
    )
    .to_string()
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

fn same_initiation(a: &EventEnvelope, b: &EventEnvelope) -> bool {
    let mut copy = a.clone();
    let (
        EventPayload::ToolCallCompleted {
            status,
            ended_at_ms,
            provenance,
            ..
        },
        EventPayload::ToolCallCompleted {
            status: next,
            ended_at_ms: end,
            provenance: p,
            ..
        },
    ) = (&mut copy.payload, &b.payload)
    else {
        return false;
    };
    *status = *next;
    *ended_at_ms = *end;
    provenance.completeness = p.completeness;
    provenance.gap_reason.clone_from(&p.gap_reason);
    copy.ingest_event_id.clone_from(&b.ingest_event_id);
    copy.same_record(b)
}

/// Validate the entire evidence set, independent of file or insertion order.
/// A supplement cannot create a call or change the original member.
pub(crate) fn check<'a>(
    events: impl Iterator<Item = &'a EventEnvelope>,
) -> Result<(), &'static str> {
    let mut originals = HashMap::new();
    let mut seen = HashSet::new();
    let mut positions = HashMap::new();
    let mut changes = Vec::new();
    for e in events {
        let EventPayload::ToolCallCompleted {
            tool_call_id,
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
            continue;
        };
        if provenance.source != super::DESKTOP_SOURCE || provenance.adapter_version != VERSION {
            if *status == ToolStatus::Pending
                || (provenance.source == super::DESKTOP_SOURCE && is_update(e))
            {
                return Err("invalid_desktop_tool");
            }
            continue;
        }
        let call = call_key(e).ok_or("missing_desktop_tool_identity")?;
        if !seen.insert(&e.ingest_event_id) {
            return Err("duplicate_identity");
        }
        let expected = gaps(*status, stage(e) <= 1, *started_at_ms, *ended_at_ms);
        let completeness = if expected.is_empty() {
            Completeness::Complete
        } else {
            Completeness::Partial
        };
        if PublicAnchor::parse(call).is_err()
            || *attempt_count != 1
            || request_id.is_some()
            || parent_tool_call_id.is_some()
            || provenance.scope != MetricScope::RunSelf
            || provenance.metric_mode != MetricMode::Delta
            || provenance.gap_reason != (!expected.is_empty()).then(|| expected.join(","))
            || provenance.completeness != completeness
            || (matches!(status, ToolStatus::Unknown | ToolStatus::Pending)
                && ended_at_ms.is_some())
        {
            return Err("invalid_desktop_tool");
        }
        if positions
            .insert(call, tool_call_id)
            .is_some_and(|previous| previous != tool_call_id)
        {
            return Err("conflicting_desktop_tool");
        }
        if is_update(e) {
            changes.push((tool_call_id, e));
        } else {
            originals.insert(tool_call_id, e);
        }
    }
    for (id, e) in changes {
        let base = *originals.get(id).ok_or("missing_desktop_tool")?;
        if stage(e) <= stage(base) || !same_initiation(base, e) {
            return Err("conflicting_desktop_tool");
        }
    }
    Ok(())
}

/// Called under the Run lock. Replays reuse the original key and facts,
/// even if the caller read a less informative snapshot before taking the lock.
pub(super) fn reconcile(
    existing: &[EventEnvelope],
    incoming: &mut [EventEnvelope],
) -> Result<(), String> {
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
    for e in incoming {
        if call_key(e).is_none() {
            continue;
        }
        let EventPayload::ToolCallCompleted { tool_call_id, .. } = &e.payload else {
            continue;
        };
        let Some(&old) = latest.get(tool_call_id.as_str()) else {
            continue;
        };
        if call_key(old).is_none() {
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
            let no_new_result =
                stage(&legacy) < 3 && stage(&legacy) <= stage(old) && same_initiation(old, &legacy);
            if !legacy.same_record(old) && !no_new_result {
                return Err("旧工具记录缺少可核验的原始调用身份 (unverified_desktop_tool)".into());
            }
            *e = old.clone();
            continue;
        }
        if !same_initiation(old, e) {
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
    Ok(())
}
