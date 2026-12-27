//! T3 ACP tool IDs can identify individual native planner requests. A
//! provider turn number or a text segment alone only identifies a session.
use super::{Item, Reason};
use agent_run_tracker::adapters::parse_rfc3339_to_epoch_ms;
use serde::Deserialize;
use std::collections::HashSet;

const PREFIX: &str = "turn-item:provider:antigravity:native-item:";

/// Accept exactly the UTF-8 component spelling produced by T3's
/// encodeURIComponent, including its extra five unescaped punctuation marks.
pub(super) fn decode_uri(value: &str) -> Option<String> {
    fn plain(b: u8) -> bool {
        b.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&b)
    }
    fn hex(b: u8) -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    }
    let mut decoded = Vec::with_capacity(value.len());
    let mut bytes = value.bytes();
    while let Some(b) = bytes.next() {
        if plain(b) {
            decoded.push(b);
        } else if b == b'%' {
            let escaped = (hex(bytes.next()?)? << 4) | hex(bytes.next()?)?;
            if plain(escaped) {
                return None;
            }
            decoded.push(escaped);
        } else {
            return None;
        }
    }
    String::from_utf8(decoded).ok()
}

struct Evidence {
    session: String,
    calls: HashSet<String>,
}

fn identify(items: &[&Item], instance: &str) -> Result<Evidence, Reason> {
    let mut session = None;
    let mut calls = HashSet::new();
    for item in items {
        let Some(encoded) = item.item_id.strip_prefix(PREFIX) else {
            continue;
        };
        let id = decode_uri(encoded).ok_or(Reason::Activity)?;
        let (native, scoped) = if let Some(rest) = id.strip_prefix("provider-instance:") {
            let (provider, native) = rest.split_once(':').ok_or(Reason::Activity)?;
            if decode_uri(provider).as_deref() != Some(instance) {
                return Err(Reason::Instance);
            }
            (native, true)
        } else {
            (id.as_str(), false)
        };
        let Some((conversation, suffix)) = native.split_once(':') else {
            continue;
        };
        if let Some(call) = suffix.strip_prefix("tool:") {
            if !matches!(
                item.kind.as_str(),
                "dynamic_tool" | "command_execution" | "file_change" | "web_search"
            ) || !super::super::usable(call)
            {
                return Err(Reason::Activity);
            }
            calls.insert(call.to_owned());
        } else if let Some(turn) = suffix.strip_prefix("turn:") {
            let (ordinal, part) = turn.split_once(':').ok_or(Reason::Activity)?;
            let recognized = match item.kind.as_str() {
                "assistant_message" => part.strip_prefix("assistant:").is_some_and(|n| {
                    n.parse::<u64>().is_ok()
                        || n.strip_prefix("message:").is_some_and(super::super::usable)
                }),
                "reasoning" => part
                    .strip_prefix("reasoning:message:")
                    .is_some_and(super::super::usable),
                _ => false,
            };
            if !recognized || ordinal.parse::<u64>().is_err() {
                continue;
            }
        } else {
            // T3 also emits synthetic events with unrelated ID formats.
            continue;
        }
        if !scoped && instance != "antigravity" {
            return Err(Reason::Instance);
        }
        if !(1..=64).contains(&conversation.len())
            || !conversation
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            || session.as_deref().is_some_and(|old| old != conversation)
        {
            return Err(Reason::Session);
        }
        session.get_or_insert_with(|| conversation.to_owned());
    }
    Ok(Evidence {
        session: session.ok_or(Reason::Activity)?,
        calls,
    })
}

/// Only for a separately witnessed native range. The caller must also check
/// the conversation against the native source anchor.
pub(super) fn session(items: &[&Item], instance: &str) -> Result<String, Reason> {
    Ok(identify(items, instance)?.session)
}

#[derive(Deserialize)]
struct Step {
    step_index: u64,
    #[serde(rename = "type")]
    kind: String,
    source: Option<String>,
    created_at: Option<String>,
    tool_calls: Option<Vec<Call>>,
}

#[derive(Deserialize)]
struct Call {
    #[serde(alias = "call_id")]
    id: Option<String>,
}

type Steps = Vec<(u64, i64)>;

/// Check the entire file, including steps after the last match. An ID at
/// multiple native slots is ambiguous even if both belong to one planner.
pub(super) fn select(
    raw: &str,
    items: &[&Item],
    instance: &str,
) -> Result<(String, Steps), Reason> {
    let Evidence { session, calls } = identify(items, instance)?;
    if calls.is_empty() {
        return Err(Reason::Activity);
    }
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    let mut last = None;
    for line in raw.lines() {
        let text = line.trim_start_matches('\u{feff}').trim();
        if text.is_empty() {
            continue;
        }
        let step: Step = serde_json::from_str(text).map_err(|_| Reason::Native)?;
        if last
            .replace(step.step_index)
            .is_some_and(|n| n >= step.step_index)
        {
            return Err(Reason::Position);
        }
        if step.kind != "PLANNER_RESPONSE" {
            continue;
        }
        let mut matched = false;
        for call in step.tool_calls.unwrap_or_default() {
            if let Some(id) = call.id
                && calls.contains(&id)
            {
                if !seen.insert(id) {
                    return Err(Reason::Planner);
                }
                matched = true;
            }
        }
        if matched {
            if step.source.as_deref().is_some_and(|s| s != "MODEL") {
                return Err(Reason::Planner);
            }
            let created = step
                .created_at
                .as_deref()
                .filter(|s| s.is_ascii())
                .and_then(parse_rfc3339_to_epoch_ms)
                .ok_or(Reason::Planner)?;
            selected.push((step.step_index, created));
        }
    }
    if selected.is_empty() {
        return Err(Reason::Activity);
    }
    Ok((session, selected))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: &str, id: &str) -> Item {
        serde_json::from_value(serde_json::json!({
            "runId": "run:thread:task:ordinal:2", "type": kind,
            "itemId": format!("{PREFIX}{id}")
        }))
        .unwrap()
    }

    fn tool(id: &str) -> Item {
        item(
            "dynamic_tool",
            &format!("provider-instance%3Aantigravity%3Aag-session%3Atool%3A{id}"),
        )
    }

    const STEP: &str = r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":500,"output_tokens":100,"tool_calls":[{"id":"call_1","name":"read_file"},{"id":"call_2","name":"list_dir"}]}"#;

    #[test]
    fn component_requires_canonical_escaping_and_valid_utf8() {
        assert_eq!(
            decode_uri("a-_.!~*'()%3A%2B%25%E5%8D%81").as_deref(),
            Some("a-_.!~*'():+%十")
        );
        for bad in ["a:b", "a+b", "a%3ab", "%", "%2", "%61", "%FF", "十"] {
            assert!(decode_uri(bad).is_none());
        }
    }

    #[test]
    fn several_calls_at_one_step_select_only_that_step_once() {
        let next = STEP
            .replace("index\":3", "index\":4")
            .replace("call_", "other_");
        let raw = format!("{STEP}\n{next}");
        let items = [&tool("call_1"), &tool("call_2"), &tool("unknown")];
        assert_eq!(
            select(&raw, &items, "antigravity").unwrap(),
            ("ag-session".into(), vec![(3, 1_796_351_970_000)])
        );
        assert!(select(&raw, &[&tool("ag-session%3A3")], "antigravity").is_err());
    }

    #[test]
    fn conflicting_slots_or_invalid_native_steps_do_not_bind() {
        for raw in [
            STEP.replace("call_2", "call_1"),
            format!("{STEP}\n{}", STEP.replace("index\":3", "index\":4")),
            STEP.replace("MODEL", "USER"),
            STEP.replace("2026", "none"),
        ] {
            assert!(matches!(
                select(&raw, &[&tool("call_1")], "antigravity"),
                Err(Reason::Planner)
            ));
        }
    }

    #[test]
    fn turn_segments_can_confirm_a_session_but_never_a_planner() {
        let answer = item("assistant_message", "ag-session%3Aturn%3A1%3Aassistant%3A0");
        let thought = item(
            "reasoning",
            "ag-session%3Aturn%3A1%3Areasoning%3Amessage%3Aabc123",
        );
        assert_eq!(
            session(&[&answer, &thought], "antigravity").unwrap(),
            "ag-session"
        );
        assert!(matches!(
            select(STEP, &[&answer, &thought], "antigravity"),
            Err(Reason::Activity)
        ));
        assert!(matches!(
            session(&[&answer], "other"),
            Err(Reason::Instance)
        ));
        let other = item("dynamic_tool", "different%3Atool%3Acall_1");
        assert!(matches!(
            session(&[&answer, &other], "antigravity"),
            Err(Reason::Session)
        ));
    }

    #[test]
    fn nested_instance_encoding_and_item_kinds_are_checked() {
        let id = "provider-instance%3Atest%253Aabc%3Aag-session%3Atool%3Acall_1";
        let call = item("command_execution", id);
        assert!(select(STEP, &[&call], "test:abc").is_ok());
        assert!(matches!(session(&[&call], "wrong"), Err(Reason::Instance)));
        assert!(session(&[&item("assistant_message", id)], "test:abc").is_err());
        assert!(
            session(
                &[&item("dynamic_tool", "..%2Fabc%3Atool%3Acall_1")],
                "antigravity"
            )
            .is_err()
        );
    }
}
