//! Inspect-only reader for Copilot CLI's local OTel file exporter.
//!
//! This probe accepts the flattened JSON-lines format emitted by Copilot
//! 1.0.125 (`span` and `metric` records). It deliberately produces no ART
//! accounting events until the supported generation and public contract are
//! frozen.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;
use serde_json::Value;

use crate::schema::NormalizedUsage;

pub const SOURCE_NAME: &str = "copilot_otel";
pub const ADAPTER_VERSION: &str = "copilot-otel-probe-0.1";
pub const SERVICE_NAME: &str = "github-copilot";
pub const INSTRUMENTATION_SCOPE: &str = "github.copilot";

/// A sanitized overview of one Copilot OTel file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Diagnostics {
    pub adapter_version: &'static str,
    pub records: usize,
    pub spans: usize,
    pub metrics: usize,
    pub unsupported_records: usize,
    pub foreign_records: usize,
    pub chat_spans: usize,
    pub invoke_agent_spans: usize,
    pub tool_spans: usize,
    pub source_sessions: usize,
    pub response_id_calls: usize,
    pub trace_span_fallback_calls: usize,
    pub canonical_call_candidates: usize,
    pub repeated_interaction_ids: usize,
    pub content_attributes: usize,
    pub calls: Vec<CallSummary>,
}

/// One call shown by inspect, without raw IDs or content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CallSummary {
    pub model_resolution: ModelResolution,
    pub status: TerminalStatus,
    pub usage: NormalizedUsage,
    pub has_conversation_id: bool,
    pub has_response_id: bool,
    pub has_trace_span_id: bool,
    pub has_interaction_id: bool,
    pub has_service_request_id: bool,
}

/// Whether requested and resolved model evidence differ, without exposing
/// free-form model strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ModelResolution {
    Missing,
    RequestedOnly,
    ResolvedOnly,
    Same,
    Different,
}

/// Terminal state derived from end time, explicit error and response finish.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalStatus {
    Pending,
    Succeeded,
    Failed,
    Cancelled,
    Unknown,
}

#[derive(Clone, Debug)]
struct Call {
    conversation: Option<String>,
    interaction: Option<String>,
    response: Option<String>,
    trace: String,
    span: String,
    requested_model: Option<String>,
    resolved_model: Option<String>,
    service_request: Option<String>,
    usage: NormalizedUsage,
    status: TerminalStatus,
}

/// A parsed file whose raw identifiers remain private to the reader.
#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub diagnostics: Diagnostics,
    calls: Vec<Call>,
}

impl Parsed {
    pub fn unique_response_ids(&self) -> usize {
        self.calls
            .iter()
            .filter_map(|call| call.response.as_deref())
            .collect::<BTreeSet<_>>()
            .len()
    }

    pub fn unique_source_sessions(&self) -> usize {
        self.calls
            .iter()
            .filter_map(|call| call.conversation.as_deref())
            .collect::<BTreeSet<_>>()
            .len()
    }

    fn unique_call_identities(&self) -> BTreeSet<String> {
        self.calls
            .iter()
            .map(|call| match &call.response {
                Some(response) => format!("response:{response}"),
                None => format!("trace-span:{}:{}", call.trace, call.span),
            })
            .collect()
    }

    pub fn call_count(&self) -> usize {
        self.calls.len()
    }
}

fn string<'a>(object: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    object
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

fn count(object: &serde_json::Map<String, Value>, key: &str) -> Option<u64> {
    match object.get(key)? {
        Value::Number(value) => value.as_u64(),
        Value::String(text) => text.parse().ok(),
        _ => None,
    }
}

fn text_scope(record: &Value) -> Option<&str> {
    record
        .get("instrumentationScope")
        .and_then(|scope| scope.get("name"))
        .and_then(Value::as_str)
}

fn resource_attributes(record: &Value) -> Option<&serde_json::Map<String, Value>> {
    record
        .get("resource")
        .and_then(|resource| resource.get("attributes"))
        .and_then(Value::as_object)
}

fn attributes(record: &Value) -> Option<&serde_json::Map<String, Value>> {
    record.get("attributes").and_then(Value::as_object)
}

fn terminal_status(record: &Value, attrs: &serde_json::Map<String, Value>) -> TerminalStatus {
    let ended = record.get("endTime").is_some();
    if !ended {
        return TerminalStatus::Pending;
    }
    if string(attrs, "error.type").is_some()
        || record
            .get("status")
            .and_then(|status| status.get("code"))
            .and_then(Value::as_i64)
            .is_some_and(|code| code == 2)
    {
        return TerminalStatus::Failed;
    }
    if attrs
        .get("github.copilot.cancelled")
        .or_else(|| attrs.get("gen_ai.cancelled"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        return TerminalStatus::Cancelled;
    }
    let status_ok = record
        .get("status")
        .and_then(|status| status.get("code"))
        .and_then(Value::as_i64)
        == Some(1);
    let finish_reason = attrs
        .get("gen_ai.response.finish_reasons")
        .and_then(Value::as_array)
        .is_some_and(|reasons| !reasons.is_empty());
    if status_ok || finish_reason {
        TerminalStatus::Succeeded
    } else {
        TerminalStatus::Unknown
    }
}

fn is_content_key(key: &str) -> bool {
    matches!(
        key,
        "gen_ai.input.messages"
            | "gen_ai.output.messages"
            | "gen_ai.tool.call.arguments"
            | "gen_ai.tool.call.result"
            | "github.copilot.prompt"
            | "github.copilot.response"
    ) || key.ends_with(".input.messages")
        || key.ends_with(".output.messages")
}

fn content_attribute_count(record: &Value, attrs: &serde_json::Map<String, Value>) -> usize {
    let span_attrs = attrs.keys().filter(|key| is_content_key(key)).count();
    let event_attrs = record
        .get("events")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|event| event.get("attributes").and_then(Value::as_object))
        .flat_map(serde_json::Map::keys)
        .filter(|key| is_content_key(key))
        .count();
    span_attrs + event_attrs
}

fn parse_call(record: &Value, attrs: &serde_json::Map<String, Value>) -> Option<Call> {
    if string(attrs, "gen_ai.operation.name") != Some("chat") {
        return None;
    }
    Some(Call {
        conversation: string(attrs, "gen_ai.conversation.id").map(str::to_owned),
        interaction: string(attrs, "github.copilot.interaction_id").map(str::to_owned),
        response: string(attrs, "gen_ai.response.id").map(str::to_owned),
        trace: record.get("traceId")?.as_str()?.to_owned(),
        span: record.get("spanId")?.as_str()?.to_owned(),
        requested_model: string(attrs, "gen_ai.request.model").map(str::to_owned),
        resolved_model: string(attrs, "gen_ai.response.model").map(str::to_owned),
        service_request: string(attrs, "github.copilot.service_request_id").map(str::to_owned),
        usage: NormalizedUsage {
            input_tokens: count(attrs, "gen_ai.usage.input_tokens"),
            cache_read_input_tokens: count(attrs, "gen_ai.usage.cache_read.input_tokens"),
            cache_write_input_tokens: count(attrs, "gen_ai.usage.cache_write.input_tokens"),
            output_tokens: count(attrs, "gen_ai.usage.output_tokens"),
            reasoning_output_tokens: count(attrs, "gen_ai.usage.reasoning.output_tokens"),
            ..Default::default()
        },
        status: terminal_status(record, attrs),
    })
}

fn summary(call: &Call) -> CallSummary {
    CallSummary {
        model_resolution: match (
            call.requested_model.as_deref(),
            call.resolved_model.as_deref(),
        ) {
            (None, None) => ModelResolution::Missing,
            (Some(_), None) => ModelResolution::RequestedOnly,
            (None, Some(_)) => ModelResolution::ResolvedOnly,
            (Some(requested), Some(resolved)) if requested == resolved => ModelResolution::Same,
            (Some(_), Some(_)) => ModelResolution::Different,
        },
        status: call.status,
        usage: call.usage.clone(),
        has_conversation_id: call.conversation.is_some(),
        has_response_id: call.response.is_some(),
        has_trace_span_id: !call.trace.is_empty() && !call.span.is_empty(),
        has_interaction_id: call.interaction.is_some(),
        has_service_request_id: call.service_request.is_some(),
    }
}

/// Parse a local Copilot OTel file for Phase 0 inspection.
///
/// The file may mix spans and metrics. Records from another service or
/// instrumentation scope are counted and ignored.
///
/// # Errors
/// Fails on malformed JSON or an invalid record that looks like a matching
/// Copilot span but lacks a usable object shape. Error messages never include
/// the raw line or attribute map.
pub fn parse(raw: &str) -> Result<Parsed, String> {
    let mut parsed = Parsed {
        diagnostics: Diagnostics {
            adapter_version: ADAPTER_VERSION,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut interactions: BTreeMap<String, usize> = BTreeMap::new();

    for (index, line) in raw.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        parsed.diagnostics.records += 1;
        let record: Value = serde_json::from_str(line).map_err(|err| {
            format!(
                "第 {} 行不是有效 JSON: {} (invalid_copilot_otel_json)",
                index + 1,
                err
            )
        })?;
        let signal = record.get("type").and_then(Value::as_str);
        let resource = resource_attributes(&record);
        let matching = text_scope(&record) == Some(INSTRUMENTATION_SCOPE)
            && resource.and_then(|attrs| string(attrs, "service.name")) == Some(SERVICE_NAME);
        if !matching {
            parsed.diagnostics.foreign_records += 1;
            continue;
        }
        match signal {
            Some("span") => {
                parsed.diagnostics.spans += 1;
                let attrs = attributes(&record).ok_or_else(|| {
                    format!(
                        "第 {} 行的 Copilot span 缺少 attributes (invalid_copilot_otel_span)",
                        index + 1
                    )
                })?;
                parsed.diagnostics.content_attributes += content_attribute_count(&record, attrs);
                match string(attrs, "gen_ai.operation.name") {
                    Some("invoke_agent") => parsed.diagnostics.invoke_agent_spans += 1,
                    Some("execute_tool") => parsed.diagnostics.tool_spans += 1,
                    Some("chat") => {
                        let call = parse_call(&record, attrs).ok_or_else(|| {
                            format!(
                                "第 {} 行的 chat span 缺少 trace/span identity (invalid_copilot_chat_span)",
                                index + 1
                            )
                        })?;
                        if let Some(interaction) = &call.interaction {
                            *interactions.entry(interaction.clone()).or_default() += 1;
                        }
                        parsed.calls.push(call);
                    }
                    _ => {}
                }
            }
            Some("metric") => parsed.diagnostics.metrics += 1,
            _ => parsed.diagnostics.unsupported_records += 1,
        }
    }

    parsed.diagnostics.chat_spans = parsed.calls.len();
    parsed.diagnostics.source_sessions = parsed.unique_source_sessions();
    parsed.diagnostics.response_id_calls = parsed.unique_response_ids();
    parsed.diagnostics.trace_span_fallback_calls = parsed
        .calls
        .iter()
        .filter(|call| call.response.is_none())
        .count();
    parsed.diagnostics.canonical_call_candidates = parsed.unique_call_identities().len();
    parsed.diagnostics.repeated_interaction_ids =
        interactions.values().filter(|count| **count > 1).count();
    parsed.diagnostics.calls = parsed.calls.iter().map(summary).collect();
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHAT: &str = r#"{"type":"span","traceId":"trace-a","spanId":"span-a","name":"chat model-a","startTime":[1,0],"endTime":[2,0],"attributes":{"gen_ai.operation.name":"chat","gen_ai.request.model":"auto","gen_ai.response.model":"model-a","gen_ai.conversation.id":"session-a","gen_ai.response.id":"call-a","github.copilot.interaction_id":"interaction-a","github.copilot.service_request_id":"service-a","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":10,"gen_ai.usage.cache_read.input_tokens":3,"gen_ai.usage.output_tokens":2},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.125"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.125"}}"#;

    #[test]
    fn parses_one_flattened_file_chat_without_content() {
        let parsed = parse(CHAT).unwrap();
        assert_eq!(parsed.call_count(), 1);
        assert_eq!(parsed.diagnostics.response_id_calls, 1);
        assert_eq!(
            parsed.diagnostics.calls[0].status,
            TerminalStatus::Succeeded
        );
        assert_eq!(
            parsed.diagnostics.calls[0].model_resolution,
            ModelResolution::Different
        );
        assert_eq!(parsed.diagnostics.calls[0].usage.input_tokens, Some(10));
        assert_eq!(parsed.diagnostics.content_attributes, 0);
    }

    #[test]
    fn mixed_signals_and_foreign_products_are_counted_separately() {
        let metric = r#"{"type":"metric","name":"gen_ai.client.inference.duration","dataPoints":[],"resource":{"attributes":{"service.name":"github-copilot"}},"instrumentationScope":{"name":"github.copilot"}}"#;
        let foreign = r#"{"type":"span","attributes":{},"resource":{"attributes":{"service.name":"other"}},"instrumentationScope":{"name":"other"}}"#;
        let parsed = parse(&format!("{CHAT}\n{metric}\n{foreign}\n")).unwrap();
        assert_eq!(parsed.diagnostics.spans, 1);
        assert_eq!(parsed.diagnostics.metrics, 1);
        assert_eq!(parsed.diagnostics.foreign_records, 1);
    }

    #[test]
    fn repeated_interaction_does_not_reduce_distinct_calls() {
        let second = CHAT
            .replace("trace-a", "trace-b")
            .replace("span-a", "span-b")
            .replace("call-a", "call-b");
        let parsed = parse(&format!("{CHAT}\n{second}\n")).unwrap();
        assert_eq!(parsed.call_count(), 2);
        assert_eq!(parsed.unique_response_ids(), 2);
        assert_eq!(parsed.diagnostics.repeated_interaction_ids, 1);
    }

    #[test]
    fn repeated_span_observations_keep_one_call_candidate() {
        let parsed = parse(&format!("{CHAT}\n{CHAT}\n")).unwrap();
        assert_eq!(parsed.diagnostics.chat_spans, 2);
        assert_eq!(parsed.diagnostics.canonical_call_candidates, 1);
    }

    #[test]
    fn content_capture_on_span_events_is_reported_without_echoing_content() {
        let captured = CHAT.replace(
            "\"status\":{\"code\":0},",
            "\"status\":{\"code\":0},\"events\":[{\"name\":\"prompt\",\"attributes\":{\"gen_ai.input.messages\":\"secret\"}}],",
        );
        let parsed = parse(&captured).unwrap();
        assert_eq!(parsed.diagnostics.content_attributes, 1);
        let output = serde_json::to_string(&parsed.diagnostics).unwrap();
        assert!(!output.contains("secret"));
    }
}
