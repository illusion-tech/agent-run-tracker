//! Claude Code session events shared by the adapter, identity and CLI tests:
//! the recorded shape of `list_events` pages, with synthetic content.
#![allow(dead_code)]
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

/// 2026-12-11T14:40:00Z, the time every time of the fixture is an offset from.
pub(super) const T0: i64 = 1_797_000_000_000;
/// The session of the fixture.
pub(super) const SESSION: &str = "5e551010-0000-4000-8000-000000000001";
/// The text planted in every field that the adapter does not read.
pub(super) const PLANTED: &str = "PLANTED-claude-events-fixture";
/// The model of the main loop.
pub(super) const OPUS: &str = "claude-opus-5-6";

pub(super) fn fixture_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/claude-code-events/session.txt")
}

pub(super) fn fixture() -> String {
    std::fs::read_to_string(fixture_path()).unwrap()
}

/// `T0 + offset` as `list_events` writes it.
pub(super) fn stamp(offset: i64) -> String {
    let at = T0 + offset;
    let seconds = at.div_euclid(1000) - (1_797_000_000 - 14 * 3600 - 40 * 60);
    format!(
        "2026-12-11T{:02}:{:02}:{:02}.{:03}000Z",
        seconds / 3600,
        seconds / 60 % 60,
        seconds % 60,
        at.rem_euclid(1000)
    )
}

/// One event of `session`: `kind` names its outer key.
pub(super) fn event_in(
    session: &str,
    kind: &str,
    offset: i64,
    uuid: &str,
    mut body: Value,
) -> Value {
    body["session_id"] = json!(session);
    json!({
        "created_at": stamp(offset),
        kind: {"uuid": uuid, "internal_anthropic_catchall": body},
    })
}

pub(super) fn event(kind: &str, offset: i64, uuid: &str, body: Value) -> Value {
    event_in(SESSION, kind, offset, uuid, body)
}

pub(super) fn init(offset: i64, version: &str) -> Value {
    event(
        "system",
        offset,
        &format!("init-{offset}"),
        json!({"subtype": "init", "claude_code_version": version, "model": OPUS}),
    )
}

pub(super) fn compacting(offset: i64) -> Value {
    event(
        "system",
        offset,
        &format!("compacting-{offset}"),
        json!({"subtype": "status", "status": "compacting"}),
    )
}

fn usage(counts: [u64; 4]) -> Value {
    json!({
        "input_tokens": counts[0], "cache_read_input_tokens": counts[1],
        "cache_creation_input_tokens": counts[2], "output_tokens": counts[3],
    })
}

/// A reply of the main loop that makes the tool calls `tools`.
pub(super) fn reply(offset: i64, message: &str, input: [u64; 3], tools: &[&str]) -> Value {
    reply_of(OPUS, None, offset, message, input, tools)
}

/// A reply of `model`, in the subagent that the tool call `parent` launched.
pub(super) fn reply_of(
    model: &str,
    parent: Option<&str>,
    offset: i64,
    message: &str,
    input: [u64; 3],
    tools: &[&str],
) -> Value {
    let content: Vec<Value> = tools
        .iter()
        .map(|id| json!({"type": "tool_use", "id": id, "name": "Bash", "input": {}}))
        .collect();
    event(
        "assistant",
        offset,
        &format!("reply-{message}-{offset}"),
        json!({
            "message": {
                "id": message, "model": model, "content": content,
                "usage": usage([input[0], input[1], input[2], 1]),
            },
            "parent_tool_use_id": parent,
        }),
    )
}

/// The running total of one model, with a cost of a tenth of a cent a token.
pub(super) fn total(counts: [u64; 4]) -> Value {
    let tokens = u32::try_from(counts.iter().sum::<u64>()).unwrap();
    json!({
        "inputTokens": counts[0], "cacheReadInputTokens": counts[1],
        "cacheCreationInputTokens": counts[2], "outputTokens": counts[3],
        "thinkingTokens": 0, "costUSD": f64::from(tokens) / 1000.0, "costBasis": "list",
    })
}

/// The `result` that ends a turn of two seconds: its own usage, and the
/// running totals after it.
pub(super) fn result(offset: i64, uuid: &str, own: [u64; 4], totals: Value) -> Value {
    event(
        "result",
        offset,
        uuid,
        json!({
            "subtype": "success", "is_error": false, "terminal_reason": "completed",
            "duration_ms": 2000, "num_turns": 1, "usage": usage(own), "modelUsage": totals,
        }),
    )
}

/// The `result` that the engine writes when it starts, with the totals that
/// it restores.
pub(super) fn starting(offset: i64, uuid: &str, totals: Value) -> Value {
    event(
        "result",
        offset,
        uuid,
        json!({
            "subtype": "success", "is_error": false, "terminal_reason": null,
            "duration_ms": 0, "num_turns": 0, "usage": usage([0; 4]), "modelUsage": totals,
        }),
    )
}

/// The events with the messages of every turn listed in its `result`, as the
/// engine does. Without this, they are those of an older engine.
pub(super) fn listed(mut events: Vec<Value>) -> Vec<Value> {
    let mut begun: Vec<Value> = Vec::new();
    for event in &mut events {
        let body = &event["assistant"]["internal_anthropic_catchall"];
        if body["parent_tool_use_id"].is_null() && body["message"]["id"].is_string() {
            begun.push(body["message"]["id"].clone());
        } else if event["system"]["internal_anthropic_catchall"]["subtype"] == "init" {
            begun.clear();
        } else if event.get("result").is_some() {
            begun.dedup();
            let ids = std::mem::take(&mut begun);
            event["result"]["internal_anthropic_catchall"]["begun_message_ids"] = ids.into();
        }
    }
    events
}

/// The ID of an event.
pub(super) fn id_of(event: &Value) -> &str {
    let outer = event.as_object().unwrap().values();
    outer
        .filter_map(|body| body["uuid"].as_str())
        .next()
        .unwrap()
}

/// One `list_events` page of `events`, the oldest of its session.
pub(super) fn page(events: &[Value]) -> String {
    json!({"ccr": {"data": events}}).to_string()
}

/// The page that `list_events` returns for `before_id` from a session of
/// `events`: at most `limit` events, up to the one before the cursor.
pub(super) fn page_before(events: &[Value], before_id: Option<&str>, limit: usize) -> String {
    let end = before_id.map_or(events.len(), |id| {
        events.iter().position(|e| id_of(e) == id).unwrap()
    });
    let start = end.saturating_sub(limit);
    let data = &events[start..end];
    let mut ccr = json!({
        "data": data, "first_id": id_of(&data[0]), "last_id": id_of(&data[data.len() - 1]),
    });
    if start > 0 {
        ccr["has_more"] = json!(true);
    }
    json!({"ccr": ccr}).to_string()
}
