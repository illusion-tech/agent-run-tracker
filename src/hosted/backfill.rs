//! Receipt selection runs after the guarded reader has joined every native
//! request to its launch. Only the original bytes have physical coordinates.
use super::{Guard, Reason};
use agent_run_tracker::{
    adapters::codex,
    execution::{HostedMember, record_digest},
    identity::{PublicAnchor, RecordKey},
    registration::{
        self, HostedBackfillImport, HostedPosition, HostedReader, HostedRecord, Interval, Origin,
    },
    schema::{EventEnvelope, EventPayload, ExecutionFact},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

#[derive(Default)]
pub(super) struct Review {
    windows: Vec<HostedBackfillImport>,
    gaps: BTreeMap<PublicAnchor, &'static str>,
    pub summary: Option<Value>,
    pub receipts: Vec<EventEnvelope>,
}

fn member(e: &EventEnvelope) -> Option<&HostedMember> {
    match &e.payload {
        EventPayload::ExecutionEvidence {
            fact: ExecutionFact::HostedMember(m),
        } => Some(m),
        _ => None,
    }
}

#[derive(Deserialize)]
struct Position {
    ordinal: Option<u64>,
    step_index: Option<u64>,
}

/// Locate the exact selected requests in the source, keeping whitespace,
/// CRLF, blank lines and an unterminated final record in the byte domain.
fn locate(
    guard: &Guard,
    registered: Option<&Interval>,
    source: PublicAnchor,
    dependencies: &BTreeMap<u64, BTreeSet<u64>>,
) -> Result<(Interval, PublicAnchor, BTreeMap<u64, u64>), Reason> {
    let raw = guard.planner_original.as_deref().unwrap_or(&guard.snapshot);
    let l = &guard.launch;
    let mut required = BTreeSet::new();
    for witness in &l.requests {
        required.insert(witness.position);
        if let Some(rows) = dependencies.get(&witness.position) {
            required.extend(rows);
        }
    }
    let mut positions = BTreeMap::new();
    let mut first = None;
    let mut last = 0;
    let mut start = 0;
    let mut end = 0;
    let mut offset = 0;
    for (i, line) in raw.split_inclusive('\n').enumerate() {
        let n = i as u64 + 1;
        let text = line.trim_start_matches('\u{feff}').trim();
        let mut selected = false;
        if !text.is_empty() && !required.is_empty() {
            let row: Position = serde_json::from_str(text).map_err(|_| Reason::Position)?;
            let p = if l.thread_id.is_some() {
                row.ordinal
            } else {
                row.step_index
            }
            .ok_or(Reason::Position)?;
            if required.remove(&p) {
                positions.insert(p, n);
                // A delegate can review a contributing context or reconnect
                // only within the explicitly authorized native launch range.
                selected = (l.from..=l.to).contains(&p);
            }
        }
        if registered.map_or(selected, |r| (r.first..=r.last).contains(&n)) {
            if first.is_none() {
                first = Some(n);
                start = offset;
            }
            last = n;
            end = offset + line.len();
        }
        offset += line.len();
        if required.is_empty() && registered.is_none_or(|r| n >= r.last) {
            break;
        }
    }
    if !required.is_empty() || registered.is_some_and(|r| last != r.last) {
        return Err(Reason::Range);
    }
    let digest = public_digest(&raw.as_bytes()[start..end]);
    Ok((
        Interval {
            source,
            first: first.ok_or(Reason::Range)?,
            last,
        },
        digest,
        positions,
    ))
}

fn public_digest(bytes: &[u8]) -> PublicAnchor {
    PublicAnchor::derive("art-backfill-content-v1", &crate::bytes_digest(bytes))
}

impl Review {
    pub fn extend(&mut self, other: Self) {
        self.windows.extend(other.windows);
        self.gaps.extend(other.gaps);
    }

    pub fn select(
        guard: &Guard,
        known: &HashMap<String, EventEnvelope>,
        facts: &[EventEnvelope],
        changed: &HashSet<String>,
        diagnostics: Option<&codex::Diagnostics>,
    ) -> Result<Self, Reason> {
        let mut review = Self::default();
        let Some((registration, original, digest)) = known.values().find_map(|e| {
            let Origin::Backfill {
                interval,
                source_digest,
                ..
            } = &registration::fact(e)?.origin
            else {
                return None;
            };
            Some((record_digest(e), interval, source_digest))
        }) else {
            return Ok(review);
        };
        let l = &guard.launch;
        let hosts: Vec<_> = facts.iter().filter_map(member).collect();
        let first = hosts.first().ok_or(Reason::Count)?;
        let source = RecordKey::decode(&first.record_id)
            .map_err(|_| Reason::Identity)?
            .anchor()
            .ok_or(Reason::Identity)?
            .clone();
        let root = l.agent_ref == "root";
        let empty = BTreeMap::new();
        let dependencies = if l.thread_id.is_some() {
            &diagnostics.ok_or(Reason::Native)?.request_dependencies
        } else {
            &empty
        };
        let (interval, source_digest, positions) =
            locate(guard, root.then_some(original), source, dependencies)?;
        let problem = if l.history.is_some() {
            Some("unsupported_history")
        } else if root && registration::session_anchor(&l.session_id) != original.source {
            Some("backfill_session_mismatch")
        } else if root && source_digest != *digest {
            Some("unverified_backfill_source")
        } else if !root && (first.delegation.is_none() || source_digest == *digest) {
            Some("invalid_delegation")
        } else if l.native_delegation.is_some()
            && registration::session_anchor(&l.session_id) != original.source
        {
            Some("backfill_session_mismatch")
        } else {
            None
        };
        let mut records = Vec::new();
        let range = interval.first..=interval.last;
        for (host, witness) in hosts.into_iter().zip(&l.requests) {
            let line = positions[&witness.position];
            let mut record = HostedRecord::new(line, witness.position, host);
            if let Some(rows) = dependencies.get(&witness.position) {
                record.dependencies = rows
                    .iter()
                    .map(|&position| HostedPosition {
                        line: positions[&position],
                        position,
                    })
                    .collect();
            }
            let gap = if !range.contains(&line) {
                Some("backfill_selection_outside_interval")
            } else if record.dependencies.iter().any(|d| !range.contains(&d.line)) {
                Some("backfill_metadata_outside_interval")
            } else if changed.contains(&host.record_id) {
                Some("measurement_changed")
            } else {
                problem
            };
            if let Some(reason) = gap {
                review.gaps.insert(host.record_digest.clone(), reason);
            } else {
                records.push(record);
            }
        }
        review.windows.push(HostedBackfillImport {
            registration,
            interval,
            source_digest,
            reader: if l.thread_id.is_some() {
                HostedReader::Codex
            } else {
                HostedReader::Antigravity
            },
            records,
        });
        Ok(review)
    }

    /// Commit to the full selection before subtracting existing receipts.
    /// A retry or an overlapping confirmation can only reduce the append.
    pub fn finish<'a>(
        &mut self,
        history: &[EventEnvelope],
        proposals: impl Iterator<Item = &'a EventEnvelope>,
        selection: &mut String,
        receipts_only: bool,
    ) -> Result<(), Reason> {
        if self.windows.is_empty() {
            return if receipts_only {
                Err(Reason::Rule("missing_hosted_backfill"))
            } else {
                Ok(())
            };
        }
        if receipts_only
            && !history
                .iter()
                .any(|e| matches!(e.payload, EventPayload::RunEnded { .. }))
        {
            return Err(Reason::Rule("missing_hosted_backfill"));
        }
        let mut measured = BTreeSet::new();
        let mut covered = BTreeSet::new();
        let mut members = BTreeSet::new();
        for e in history {
            if registration::measurement(e) {
                measured.insert(record_digest(e));
            } else if let Some(host) = member(e) {
                members.insert(host.record_digest.clone());
            } else if let EventPayload::ExecutionEvidence { fact } = &e.payload {
                match fact {
                    ExecutionFact::HostedBackfillImport(r) => {
                        covered.extend(r.records.iter().map(|row| row.record.clone()))
                    }
                    ExecutionFact::BackfillImport(r) => covered.extend(r.records.iter().cloned()),
                    _ => {}
                }
            }
        }
        let before = measured.len();
        if !receipts_only {
            measured.extend(
                proposals
                    .filter(|e| registration::measurement(e))
                    .map(record_digest),
            );
        }
        let mut selected = BTreeSet::new();
        let mut excluded = 0usize;
        for w in &mut self.windows {
            w.records.retain(|r| {
                if !measured.contains(&r.record) {
                    excluded += 1;
                    return false;
                }
                if receipts_only && !members.contains(&r.record) {
                    self.gaps.insert(r.record.clone(), "missing_hosted_member");
                    return false;
                }
                selected.insert(r.record.clone())
            });
        }
        let bytes = serde_json::to_vec(&(
            "art-hosted-backfill-v1",
            &selection,
            receipts_only,
            &self.windows,
            &self.gaps,
        ))
        .map_err(|_| Reason::Projection)?;
        *selection = format!("sel_{}", crate::bytes_digest(&bytes));
        let mut reasons = BTreeMap::new();
        for key in measured
            .difference(&covered)
            .filter(|k| !selected.contains(*k))
        {
            let reason = self
                .gaps
                .get(key)
                .copied()
                .unwrap_or(if members.contains(key) {
                    "outside_reviewed_selection"
                } else {
                    "no_native_request_binding"
                });
            *reasons.entry(reason).or_insert(0usize) += 1;
        }
        let mut sources = vec![];
        for mut w in self.windows.drain(..) {
            let count = w.records.len();
            w.records.retain(|r| !covered.contains(&r.record));
            sources.push(json!({
                "interval": w.interval, "reader": w.reader, "source_digest": w.source_digest,
                "eligible_records": w.records.len(), "already_covered_records": count - w.records.len()
            }));
            if !w.records.is_empty() {
                let run_id = &history.first().ok_or(Reason::Held)?.run_id;
                self.receipts.push(
                    ExecutionFact::HostedBackfillImport(Box::new(w)).event(run_id, crate::now_ms()),
                );
            }
        }
        self.summary = Some(json!({
            "receipts_only": receipts_only,
            "eligible_records": selected.difference(&covered).count(),
            "already_covered_records": covered.len(),
            "remaining_records": reasons.values().sum::<usize>(),
            "reasons": reasons,
            "new_measurements": measured.len() - before,
            "excluded_new_records": excluded,
            "sources": sources,
        }));
        Ok(())
    }
}
