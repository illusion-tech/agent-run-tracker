//! Reader for persisted GitHub Copilot session journals.
//!
//! Phase 0 recognizes stable accounting evidence and correlation fields only.
//! It never reads message content or emits accounting events. In addition to
//! Phase 0 inspection, it may reconcile a journal against an existing OTel
//! primary.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use crate::copilot::{
    COPILOT_SESSION, CallAlias, CopilotCallKey, KeyScheme, PrimaryMeter, PrimaryRegistration,
};
use crate::identity::{CopilotRecord, PublicAnchor, RecordKey};
use crate::schema::{EventEnvelope, EventPayload, NormalizedUsage};

pub const SOURCE_NAME: &str = "copilot_session_journal";
pub const ADAPTER_VERSION: &str = "copilot-session-0.1";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Diagnostics {
    pub adapter_version: &'static str,
    pub records: usize,
    pub stream_events: usize,
    pub usage_records: usize,
    pub assistant_messages: usize,
    pub usage_checkpoints: usize,
    pub shutdowns: usize,
    pub source_sessions: usize,
    pub evidence_containers: usize,
    pub matched_api_call_ids: usize,
    pub unmatched_api_call_ids: usize,
    pub unmatched_usage_ids: usize,
    pub source_session_mismatches: usize,
    pub usage_sequences_complete: bool,
    pub shutdown_usage_watermarks: usize,
    /// Assistant messages that carry an explicit chunk index/count.
    pub chunked_messages: usize,
    /// API calls reported by more than one assistant message.
    pub api_calls_with_multiple_messages: usize,
    /// The largest number of assistant messages seen for one API call.
    pub max_messages_per_api_call: usize,
    /// `subagent.started/completed/failed/configured` events observed.
    pub subagent_events: usize,
    /// Events whose envelope carries `occurredAt`: a record copied from
    /// another session, such as a subagent event forwarded to its parent.
    pub forwarded_events: usize,
    /// Distinct agent instance IDs and agent names observed on subagent
    /// events.
    pub agent_instances: usize,
    pub agent_definitions: usize,
    /// Lifecycle events that change how a session continues.
    pub aborted_events: usize,
    pub resumed_events: usize,
    pub compaction_events: usize,
}

#[derive(Clone, Debug)]
struct UsageRecord {
    source_session: String,
    usage_id: String,
    sequence: u64,
    api_call_id_from_usage_id: bool,
    /// Token fields the journal states for this call. `None` means the
    /// journal does not state the field, which is not a contradiction.
    tokens: NormalizedUsage,
}

/// Counts produced by reconciliation; no raw identifier is included.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Reconciliation {
    pub source_anchor: String,
    pub journal_calls: usize,
    pub matched_primary_calls: usize,
    pub primary_calls_without_usage: usize,
}

#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub diagnostics: Diagnostics,
    usage: Vec<UsageRecord>,
    api_calls: Vec<(String, String)>,
    declared_session: Option<String>,
    messages: Vec<MessageEvidence>,
    agent_instances: BTreeSet<String>,
    agent_definitions: BTreeSet<String>,
}

/// One assistant message's correlation and chunk evidence.
#[derive(Clone, Debug, Default)]
struct MessageEvidence {
    api_call_id: Option<String>,
    chunk_index: Option<u64>,
    chunk_count: Option<u64>,
}

impl Parsed {
    pub fn accounting_call_count(&self) -> usize {
        self.usage.len()
    }

    pub fn assistant_message_count(&self) -> usize {
        self.api_calls.len()
    }

    /// The public anchor of the original source session.
    ///
    /// The anchor comes from the accounting `sourceSessionId`, not from the
    /// journal container: forwarded child evidence lives in a parent journal
    /// but keeps the child's identity scope. A container mismatch is
    /// therefore evidence, not a conflict.
    ///
    /// # Errors
    /// Rejects an absent/multiple source session or unsupported accounting
    /// generation.
    pub fn source_anchor(&self) -> Result<PublicAnchor, String> {
        let session = self
            .usage
            .first()
            .map(|usage| usage.source_session.as_str())
            .ok_or("Copilot journal 没有 session.usage_record (copilot_missing_usage_record)")?;
        if self.diagnostics.source_sessions != 1 {
            return Err(
                "Copilot journal 含多个 sourceSessionId，一次只导入一个 source session (copilot_multiple_source_sessions)"
                    .into(),
            );
        }
        if !self.diagnostics.usage_sequences_complete {
            return Err(
                "Copilot accounting sequence 不连续，不能证明 journal 区间 (copilot_usage_sequence_gap)"
                    .into(),
            );
        }
        if self
            .usage
            .iter()
            .any(|usage| !usage.api_call_id_from_usage_id)
        {
            return Err(
                "当前 generation 未证明 accounting usageId 等同 apiCallId，journal 只能 inspect (copilot_unverified_usage_identity)"
                    .into(),
            );
        }
        Ok(PublicAnchor::derive(COPILOT_SESSION, session))
    }

    /// Reconcile this secondary journal with public OTel-primary facts.
    ///
    /// No event is returned and no usage is admitted. A journal call that the
    /// OTel primary cannot account for is rejected.
    ///
    /// # Errors
    /// Rejects missing/conflicting primary registration, an unsupported
    /// generation, or secondary evidence of an unmatched call.
    pub fn reconcile(&self, existing_events: &[EventEnvelope]) -> Result<Reconciliation, String> {
        let anchor = self.source_anchor()?;
        let mut registrations = BTreeSet::new();
        for event in existing_events {
            if event.source_anchor() != Some(anchor.as_str()) {
                continue;
            }
            if let EventPayload::CopilotPrimary {
                primary_meter,
                key_scheme,
                ..
            } = &event.payload
            {
                registrations.insert((*primary_meter, *key_scheme));
            }
        }
        if registrations.len() > 1 {
            return Err(
                "同一 session 的公开 primary registration 冲突 (copilot_primary_conflict)".into(),
            );
        }
        let (meter, scheme) = registrations.iter().next().copied().ok_or(
            "Copilot session 尚未登记 primary，journal 不在首版中补建计量 (copilot_primary_missing)",
        )?;
        if meter != PrimaryMeter::Otel {
            return Err(
                "首版 journal reconciliation 只接受 OTel primary (copilot_secondary_primary_mismatch)"
                    .into(),
            );
        }
        let registration = PrimaryRegistration::new(anchor.clone(), meter, scheme)
            .map_err(|err| err.to_string())?;

        let mut primary_calls = BTreeSet::new();
        // alias digest -> canonical call digest. The journal names a
        // response alias; without the mapping the trace/span scheme could
        // only prove existence and never compare fields.
        let mut aliases: BTreeMap<String, String> = BTreeMap::new();
        // Known same-semantic fields of each primary request, keyed by call
        // digest. Reconciliation is read-only, but it still compares the
        // fields both channels state and rejects a contradiction.
        let mut primary_usage: BTreeMap<String, NormalizedUsage> = BTreeMap::new();
        for event in existing_events {
            if event.source_anchor() != Some(anchor.as_str()) {
                continue;
            }
            if let EventPayload::RequestCompleted { usage, .. } = &event.payload
                && let Ok(RecordKey::Copilot {
                    record: CopilotRecord::Call { call },
                    ..
                }) = RecordKey::decode(&event.ingest_event_id)
            {
                primary_calls.insert(call.clone());
                primary_usage.insert(call.clone(), usage.clone());
            }
            if let EventPayload::CopilotCallAlias {
                call_digest,
                alias_namespace,
                alias_digest,
                ..
            } = &event.payload
                && alias_namespace == "response_id"
            {
                aliases.insert(alias_digest.clone(), call_digest.clone());
            }
        }

        let mut matched = BTreeSet::new();
        for usage in &self.usage {
            let (found, call_digest) = match scheme {
                KeyScheme::OtelResponseIdV1 => {
                    let call = CopilotCallKey::otel_response(&registration, &usage.usage_id)
                        .map_err(|err| err.to_string())?;
                    (
                        primary_calls.contains(call.digest().as_str()),
                        Some(call.digest().as_str().to_owned()),
                    )
                }
                KeyScheme::OtelTraceSpanV1 => {
                    let alias = CallAlias::response_id(&anchor, &usage.usage_id)
                        .map_err(|err| err.to_string())?;
                    let call = aliases.get(alias.digest().as_str()).cloned();
                    (call.is_some(), call)
                }
                KeyScheme::JournalAccountingV1 | KeyScheme::SdkApiCallV1 => {
                    unreachable!("OTel primary cannot have a non-OTel key scheme")
                }
            };
            if !found {
                return Err(
                    "journal secondary 发现 OTel primary 未解释的调用；首版不得补计 (copilot_secondary_unmatched_call)"
                        .into(),
                );
            }
            if let Some(call) = call_digest
                && let Some(primary) = primary_usage.get(&call)
            {
                check_usage_agreement(primary, usage)?;
            }
            matched.insert(&usage.usage_id);
        }
        Ok(Reconciliation {
            source_anchor: anchor.to_string(),
            journal_calls: matched.len(),
            matched_primary_calls: matched.len(),
            primary_calls_without_usage: primary_calls.len().saturating_sub(matched.len()),
        })
    }
}

/// Reject a journal field that contradicts a known primary field.
///
/// Both channels state the same semantic field, so a disagreement is a
/// conflict, not a refinement. An unknown value on either side is not a
/// contradiction.
fn check_usage_agreement(primary: &NormalizedUsage, journal: &UsageRecord) -> Result<(), String> {
    let stated = &journal.tokens;
    let pairs = [
        ("input_tokens", primary.input_tokens, stated.input_tokens),
        ("output_tokens", primary.output_tokens, stated.output_tokens),
        (
            "cache_read_input_tokens",
            primary.cache_read_input_tokens,
            stated.cache_read_input_tokens,
        ),
        (
            "cache_write_input_tokens",
            primary.cache_write_input_tokens,
            stated.cache_write_input_tokens,
        ),
        (
            "reasoning_output_tokens",
            primary.reasoning_output_tokens,
            stated.reasoning_output_tokens,
        ),
    ];
    for (field, left, right) in pairs {
        if let (Some(left), Some(right)) = (left, right)
            && left != right
        {
            return Err(format!(
                "journal 与 OTel primary 的 {field} 冲突：{left} 与 {right} (copilot_reconciliation_field_conflict)"
            ));
        }
    }
    Ok(())
}

fn text<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    current.as_str().filter(|value| !value.is_empty())
}

fn number(value: &Value, path: &[&str]) -> Option<u64> {
    let mut current = value;
    for segment in path {
        current = current.get(*segment)?;
    }
    current.as_u64()
}

fn object_keys(value: &Value, path: &[&str]) -> usize {
    let mut current = value;
    for segment in path {
        current = match current.get(*segment) {
            Some(next) => next,
            None => return 0,
        };
    }
    current.as_object().map_or(0, serde_json::Map::len)
}

fn parse_usage(record: &Value) -> Result<Option<UsageRecord>, String> {
    if record.get("type").and_then(Value::as_str) != Some("session.usage_record") {
        return Ok(None);
    }
    let source_session = text(&record["data"], &["usage", "accounting", "sourceSessionId"])
        .ok_or("session.usage_record 缺少 accounting.sourceSessionId")?;
    let usage_id = text(&record["data"], &["usage", "accounting", "usageId"])
        .ok_or("session.usage_record 缺少 accounting.usageId")?;
    let sequence = number(&record["data"], &["usage", "accounting", "sequence"])
        .ok_or("session.usage_record 缺少 accounting.sequence")?;
    Ok(Some(UsageRecord {
        source_session: source_session.to_owned(),
        usage_id: usage_id.to_owned(),
        sequence,
        api_call_id_from_usage_id: record["data"]
            .get("apiCallIdFromUsageId")
            .and_then(Value::as_bool)
            == Some(true),
        tokens: NormalizedUsage {
            input_tokens: number(&record["data"], &["usage", "inputTokens"]),
            cache_read_input_tokens: number(&record["data"], &["usage", "cacheReadTokens"]),
            cache_write_input_tokens: number(&record["data"], &["usage", "cacheWriteTokens"]),
            output_tokens: number(&record["data"], &["usage", "outputTokens"]),
            reasoning_output_tokens: number(&record["data"], &["usage", "reasoningTokens"]),
            ..Default::default()
        },
    }))
}

/// Parse a persisted `events.jsonl` without reading content fields.
///
/// # Errors
/// Fails on malformed JSON or a malformed `session.usage_record`. Diagnostics
/// never echo the raw line, prompt, response or attribute values.
pub fn parse(raw: &str) -> Result<Parsed, String> {
    let mut parsed = Parsed {
        diagnostics: Diagnostics {
            adapter_version: ADAPTER_VERSION,
            usage_sequences_complete: true,
            ..Default::default()
        },
        ..Default::default()
    };

    for (index, line) in raw.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        parsed.diagnostics.records += 1;
        let record: Value = serde_json::from_str(line).map_err(|err| {
            format!(
                "第 {} 行不是有效 JSON: {} (invalid_copilot_session_json)",
                index + 1,
                err
            )
        })?;
        let event_type = record.get("type").and_then(Value::as_str);
        match event_type {
            Some("session.start") => {
                parsed.declared_session = text(&record, &["data", "sessionId"]).map(str::to_owned);
            }
            Some("session.usage_record") => {
                parsed.diagnostics.usage_records += 1;
                if let Some(usage) = parse_usage(&record)
                    .map_err(|message| format!("第 {} 行 {message}", index + 1))?
                {
                    parsed.usage.push(usage);
                }
            }
            Some("assistant.message") => {
                parsed.diagnostics.assistant_messages += 1;
                let message = MessageEvidence {
                    api_call_id: text(&record, &["data", "apiCallId"]).map(str::to_owned),
                    chunk_index: number(&record, &["data", "chunkIndex"]),
                    chunk_count: number(&record, &["data", "chunkCount"]),
                };
                if message.chunk_index.is_some() || message.chunk_count.is_some() {
                    parsed.diagnostics.chunked_messages += 1;
                }
                if let Some(api_call_id) = &message.api_call_id {
                    let event_id = record
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    parsed.api_calls.push((event_id, api_call_id.clone()));
                }
                parsed.messages.push(message);
            }
            Some(kind) if kind.starts_with("subagent.") => {
                parsed.diagnostics.subagent_events += 1;
                if let Some(instance) = text(&record, &["data", "agentId"]) {
                    parsed.agent_instances.insert(instance.to_owned());
                }
                if let Some(definition) = text(&record, &["data", "agentName"]) {
                    parsed.agent_definitions.insert(definition.to_owned());
                }
            }
            Some("session.usage_checkpoint") => parsed.diagnostics.usage_checkpoints += 1,
            Some("session.shutdown") => {
                parsed.diagnostics.shutdowns += 1;
                parsed.diagnostics.shutdown_usage_watermarks +=
                    object_keys(&record, &["data", "usageAccountingWatermarks"]);
            }
            Some(other) => {
                let kind = other.to_ascii_lowercase();
                if kind.contains("abort") || kind.contains("cancel") {
                    parsed.diagnostics.aborted_events += 1;
                }
                if kind.contains("resume") || kind.contains("fork") {
                    parsed.diagnostics.resumed_events += 1;
                }
                if kind.contains("compact") || kind.contains("rewind") {
                    parsed.diagnostics.compaction_events += 1;
                }
            }
            None => {}
        }
        if record.get("occurredAt").and_then(Value::as_str).is_some() {
            parsed.diagnostics.forwarded_events += 1;
        }
        if event_type.is_some_and(|kind| {
            kind.contains("turn") || kind.contains("message") || kind.starts_with("model.call")
        }) {
            parsed.diagnostics.stream_events += 1;
        }
    }

    let mut messages_per_call: BTreeMap<&str, usize> = BTreeMap::new();
    for message in &parsed.messages {
        if let Some(api_call_id) = &message.api_call_id {
            *messages_per_call.entry(api_call_id.as_str()).or_default() += 1;
        }
    }
    parsed.diagnostics.api_calls_with_multiple_messages = messages_per_call
        .values()
        .filter(|count| **count > 1)
        .count();
    parsed.diagnostics.max_messages_per_api_call =
        messages_per_call.into_values().max().unwrap_or_default();
    parsed.diagnostics.agent_instances = parsed.agent_instances.len();
    parsed.diagnostics.agent_definitions = parsed.agent_definitions.len();

    let usage_ids: BTreeSet<&str> = parsed
        .usage
        .iter()
        .map(|usage| usage.usage_id.as_str())
        .collect();
    let message_ids: BTreeSet<&str> = parsed
        .api_calls
        .iter()
        .map(|(_, api_call_id)| api_call_id.as_str())
        .collect();
    parsed.diagnostics.matched_api_call_ids = usage_ids.intersection(&message_ids).count();
    parsed.diagnostics.unmatched_usage_ids = usage_ids.difference(&message_ids).count();
    parsed.diagnostics.unmatched_api_call_ids = message_ids.difference(&usage_ids).count();
    parsed.diagnostics.source_sessions = parsed
        .usage
        .iter()
        .map(|usage| usage.source_session.as_str())
        .collect::<BTreeSet<_>>()
        .len();
    parsed.diagnostics.evidence_containers = parsed.declared_session.iter().count();
    parsed.diagnostics.source_session_mismatches =
        parsed.declared_session.as_deref().map_or(0, |container| {
            parsed
                .usage
                .iter()
                .filter(|usage| usage.source_session != container)
                .count()
        });

    let mut sequences: BTreeMap<&str, Vec<u64>> = BTreeMap::new();
    for usage in &parsed.usage {
        sequences
            .entry(usage.source_session.as_str())
            .or_default()
            .push(usage.sequence);
    }
    parsed.diagnostics.usage_sequences_complete = sequences.values().all(|sequence| {
        let mut sequence = sequence.clone();
        sequence.sort_unstable();
        sequence.iter().copied().eq(1..=sequence.len() as u64)
    });
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const JOURNAL: &str = r#"{"type":"session.start","data":{"sessionId":"session-a","version":1},"id":"event-start"}
{"type":"session.usage_record","data":{"usage":{"accounting":{"sourceSessionId":"session-a","sequence":1,"usageId":"call-a"},"model":"model-a","inputTokens":10,"outputTokens":2}},"id":"event-usage"}
{"type":"assistant.message","data":{"messageId":"message-a","apiCallId":"call-a","content":"do not retain"},"id":"event-message"}
{"type":"session.shutdown","data":{"usageAccountingWatermarks":{"session-a":1}},"id":"event-shutdown"}"#;

    #[test]
    fn journal_matches_accounting_id_to_assistant_api_call() {
        let parsed = parse(JOURNAL).unwrap();
        assert_eq!(parsed.accounting_call_count(), 1);
        assert_eq!(parsed.assistant_message_count(), 1);
        assert_eq!(parsed.diagnostics.matched_api_call_ids, 1);
        assert_eq!(parsed.diagnostics.unmatched_usage_ids, 0);
        assert_eq!(parsed.diagnostics.unmatched_api_call_ids, 0);
        assert!(parsed.diagnostics.usage_sequences_complete);
    }

    #[test]
    fn assistant_message_content_is_not_part_of_diagnostics() {
        let parsed = parse(JOURNAL).unwrap();
        let json = serde_json::to_string(&parsed.diagnostics).unwrap();
        assert!(!json.contains("do not retain"));
        assert!(!json.contains("call-a"));
        assert!(!json.contains("session-a"));
    }

    #[test]
    fn detects_source_session_and_sequence_gaps() {
        let journal = JOURNAL.replace(
            "\"sourceSessionId\":\"session-a\",\"sequence\":1",
            "\"sourceSessionId\":\"session-b\",\"sequence\":2",
        );
        let parsed = parse(&journal).unwrap();
        assert_eq!(parsed.diagnostics.source_session_mismatches, 1);
        assert!(!parsed.diagnostics.usage_sequences_complete);
    }

    #[test]
    fn assistant_message_chunks_do_not_multiply_calls() {
        let parsed = parse(include_str!(
            "../../tests/fixtures/copilot-cli-1.0.125/chunk-session.jsonl"
        ))
        .unwrap();
        assert_eq!(parsed.accounting_call_count(), 1);
        assert_eq!(parsed.diagnostics.assistant_messages, 2);
        assert_eq!(parsed.diagnostics.chunked_messages, 2);
        assert_eq!(parsed.diagnostics.api_calls_with_multiple_messages, 1);
        assert_eq!(parsed.diagnostics.max_messages_per_api_call, 2);
    }

    #[test]
    fn forwarded_child_evidence_uses_the_source_session_anchor() {
        let parsed = parse(include_str!(
            "../../tests/fixtures/copilot-cli-1.0.125/forward-session.jsonl"
        ))
        .unwrap();
        assert_eq!(parsed.accounting_call_count(), 1);
        assert_eq!(parsed.diagnostics.forwarded_events, 1);
        assert_eq!(parsed.diagnostics.subagent_events, 1);
        assert_eq!(parsed.diagnostics.agent_instances, 1);
        assert_eq!(parsed.diagnostics.agent_definitions, 1);
        assert_eq!(parsed.diagnostics.source_session_mismatches, 1);
        assert_eq!(
            parsed.source_anchor().unwrap(),
            PublicAnchor::derive(COPILOT_SESSION, "session-child-fixture")
        );
    }

    #[test]
    fn lifecycle_events_are_counted_without_changing_call_count() {
        let parsed = parse(include_str!(
            "../../tests/fixtures/copilot-cli-1.0.125/lifecycle-session.jsonl"
        ))
        .unwrap();
        assert_eq!(parsed.accounting_call_count(), 1);
        assert_eq!(parsed.diagnostics.aborted_events, 1);
        assert_eq!(parsed.diagnostics.resumed_events, 2);
        assert_eq!(parsed.diagnostics.compaction_events, 1);
    }

    #[test]
    fn reconciles_journal_against_an_existing_otel_primary() {
        let otel = crate::adapters::copilot_otel::parse(include_str!(
            "../../tests/fixtures/copilot-cli-1.0.125/otel.jsonl"
        ))
        .unwrap();
        let events = otel
            .events("run_01kbg8m2q4r6t8v9x0z2b4d6f8", "producer")
            .unwrap();
        let journal = parse(include_str!(
            "../../tests/fixtures/copilot-cli-1.0.125/session-events.jsonl"
        ))
        .unwrap();
        let report = journal.reconcile(&events).unwrap();
        assert_eq!(report.journal_calls, 1);
        assert_eq!(report.matched_primary_calls, 1);
        assert_eq!(report.primary_calls_without_usage, 0);
    }

    #[test]
    fn trace_span_scheme_still_compares_known_fields() {
        // The default scheme is trace/span, so the journal reaches the call
        // through the response alias. The comparison must run on that path,
        // not only on the response-ID scheme.
        let otel = crate::adapters::copilot_otel::parse(include_str!(
            "../../tests/fixtures/copilot-cli-1.0.125/otel.jsonl"
        ))
        .unwrap();
        let events = otel
            .events("run_01kbg8m2q4r6t8v9x0z2b4d6f8", "producer")
            .unwrap();
        assert!(events.iter().any(|event| matches!(
            event.payload,
            EventPayload::CopilotPrimary {
                key_scheme: KeyScheme::OtelTraceSpanV1,
                ..
            }
        )));

        let journal = parse(include_str!(
            "../../tests/fixtures/copilot-cli-1.0.125/session-events.jsonl"
        ))
        .unwrap();
        // The journal agrees, so reconciliation succeeds.
        assert_eq!(journal.reconcile(&events).unwrap().matched_primary_calls, 1);

        // The same journal with a contradictory input token count is rejected.
        let conflicting = parse(
            &include_str!("../../tests/fixtures/copilot-cli-1.0.125/session-events.jsonl")
                .replace("\"inputTokens\":123", "\"inputTokens\":999"),
        )
        .unwrap();
        let error = conflicting.reconcile(&events).unwrap_err();
        assert!(
            error.contains("copilot_reconciliation_field_conflict"),
            "the trace/span path must compare fields, got {error}"
        );
    }

    #[test]
    fn secondary_cannot_admit_an_unmatched_journal_call() {
        let otel = crate::adapters::copilot_otel::parse(include_str!(
            "../../tests/fixtures/copilot-cli-1.0.125/otel.jsonl"
        ))
        .unwrap();
        let events = otel
            .events("run_01kbg8m2q4r6t8v9x0z2b4d6f8", "producer")
            .unwrap();
        let journal = parse(
            &include_str!("../../tests/fixtures/copilot-cli-1.0.125/session-events.jsonl")
                .replace("call-fixture-a", "unmatched-call"),
        )
        .unwrap();
        assert_eq!(
            journal.reconcile(&events).unwrap_err(),
            "journal secondary 发现 OTel primary 未解释的调用；首版不得补计 (copilot_secondary_unmatched_call)"
        );
    }
}
