//! Check the inclusive native boundary on the same bytes as the Desktop
//! reader. Read only ordinal and lifecycle metadata, never caller-supplied
//! paths. An unrelated completion cannot close a selected turn.
use super::Bounds;
use serde::Deserialize;
use serde_json::value::RawValue;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

#[derive(Deserialize)]
struct Line<'a> {
    ordinal: Option<u64>,
    #[serde(rename = "type")]
    kind: Option<String>,
    #[serde(borrow)]
    payload: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct Marker {
    #[serde(rename = "type")]
    kind: Option<String>,
    turn_id: Option<String>,
}

pub(super) fn review(
    raw: &str,
    bounds: Bounds,
    range: Bounds,
    selection: &mut String,
) -> Option<(&'static str, u64)> {
    // Mirror the T3 guard. The prefix contributes context even when the
    // requested range starts later. The direct reader separately binds late
    // results and any counter revision from outside that prefix.
    let mut digest = Sha256::new();
    digest.update(selection.as_bytes());
    let gap = gap(raw, bounds, range, &mut digest);
    *selection = format!("sel_{:x}", digest.finalize());
    gap
}

fn gap(
    raw: &str,
    bounds: Bounds,
    range: Bounds,
    digest: &mut Sha256,
) -> Option<(&'static str, u64)> {
    let mut next = range.first;
    let mut open = BTreeMap::new();
    let mut completed = None;
    for (index, line) in raw
        .lines()
        .map(|l| l.trim_start_matches('\u{feff}').trim())
        .filter(|s| !s.is_empty())
        .enumerate()
    {
        let Ok(row) = serde_json::from_str::<Line<'_>>(line) else {
            return Some(("incomplete_tail", next));
        };
        let n = row.ordinal.unwrap_or(index as u64);
        if n > range.last {
            break;
        }
        digest.update(line.as_bytes());
        digest.update(b"\n");
        if n >= range.first {
            if n != next {
                return Some(("missing_codex_ordinal", next));
            }
            next = n + 1;
        }
        // Partial windows need not end at a turn boundary. The last
        // window proves closure for the whole authorized interval.
        if range.last != bounds.last || n < bounds.first {
            continue;
        }
        let usage = row.kind.as_deref() == Some("token_usage_record");
        if !usage && row.kind.as_deref() != Some("event_msg") {
            continue;
        }
        let Some(marker) = row
            .payload
            .and_then(|p| serde_json::from_str::<Marker>(p.get()).ok())
        else {
            return Some(("unverified_codex_boundary", n));
        };
        if usage {
            // A completed neighbor is no proof for an orphan response.
            // Older records omit the turn ID. Only an unambiguous open
            // turn can then supply its boundaries.
            let turn = match marker.turn_id {
                Some(id) => open.get_mut(&id),
                None if open.len() == 1 => open.values_mut().next(),
                None => None,
            };
            let Some((_, measured)) = turn else {
                return Some(("unverified_codex_boundary", n));
            };
            *measured = true;
            continue;
        }
        match marker.kind.as_deref() {
            Some("task_started") => {
                let Some(id) = marker.turn_id.filter(|s| !s.is_empty()) else {
                    return Some(("unverified_codex_boundary", n));
                };
                if open.insert(id, (n, false)).is_some() {
                    return Some(("unverified_codex_boundary", n));
                }
            }
            Some("task_complete") => {
                let Some((start, measured)) = marker.turn_id.and_then(|id| open.remove(&id)) else {
                    return Some(("unverified_codex_boundary", n));
                };
                if !measured {
                    return Some(("missing_response_records", start));
                }
                completed = Some(n);
            }
            Some("turn_aborted") => return Some(("interrupted_codex_turn", n)),
            _ => (),
        }
    }
    if next <= range.last {
        return Some(("missing_codex_ordinal", next));
    }
    if let Some((n, _)) = open.into_values().min() {
        return Some(("pending_codex_turn", n));
    }
    if range.last == bounds.last && completed.is_none() {
        return Some(("unverified_codex_boundary", range.last));
    }
    None
}
