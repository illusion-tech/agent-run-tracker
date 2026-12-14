//! Inspect-only reader for persisted GitHub Copilot session journals.
//!
//! Phase 0 recognizes stable accounting evidence and correlation fields only.
//! It never reads message content and never emits ART accounting events.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

pub const SOURCE_NAME: &str = "copilot_session_journal";
pub const ADAPTER_VERSION: &str = "copilot-session-probe-0.1";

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
}

#[derive(Clone, Debug)]
struct UsageRecord {
    source_session: String,
    usage_id: String,
    sequence: u64,
}

#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub diagnostics: Diagnostics,
    usage: Vec<UsageRecord>,
    api_calls: Vec<(String, String)>,
    declared_session: Option<String>,
}

impl Parsed {
    pub fn accounting_call_count(&self) -> usize {
        self.usage.len()
    }

    pub fn assistant_message_count(&self) -> usize {
        self.api_calls.len()
    }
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
                if let Some(api_call_id) = text(&record, &["data", "apiCallId"]) {
                    let event_id = record
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    parsed.api_calls.push((event_id, api_call_id.to_owned()));
                }
            }
            Some("session.usage_checkpoint") => parsed.diagnostics.usage_checkpoints += 1,
            Some("session.shutdown") => {
                parsed.diagnostics.shutdowns += 1;
                parsed.diagnostics.shutdown_usage_watermarks +=
                    object_keys(&record, &["data", "usageAccountingWatermarks"]);
            }
            _ => {}
        }
        if event_type.is_some_and(|kind| {
            kind.contains("turn") || kind.contains("message") || kind.starts_with("model.call")
        }) {
            parsed.diagnostics.stream_events += 1;
        }
    }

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
}
