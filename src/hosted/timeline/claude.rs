//! T3 exposes several native references to one Claude Code message. Resolve
//! them before dropping child records, then let the transcript adapter fold
//! all blocks of each proved message. This is never an inventory of the turn.
use super::{Item, Reason, antigravity::decode_uri};
use agent_run_tracker::{
    adapters::claude_transcript,
    schema::{EventEnvelope, EventPayload, MetricScope},
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Key {
    Message,
    Block,
    Tool,
    ServerSearch,
}

fn identifier(id: &str, prefix: &str) -> bool {
    id.strip_prefix(prefix).is_some_and(|s| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}

fn uuid(id: &str) -> bool {
    id.len() == 36
        && id.bytes().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == b'-',
            _ => c.is_ascii_hexdigit(),
        })
}

fn reference(item: &Item) -> Option<(String, Key)> {
    let native = decode_uri(
        item.item_id
            .strip_prefix("turn-item:provider:claudeAgent:native-item:")?,
    )?;
    let kind = match item.kind.as_str() {
        "assistant_message" if uuid(&native) => return Some((native, Key::Block)),
        "assistant_message" => "text",
        "reasoning" => "thinking",
        "web_search" | "dynamic_tool" if identifier(&native, "srvtoolu_") => {
            return Some((native, Key::ServerSearch));
        }
        "command_execution" | "file_change" | "dynamic_tool" | "web_search" => {
            return identifier(&native, "toolu_").then_some((native, Key::Tool));
        }
        _ => return None,
    };
    // The index belongs to the SDK stream. A transcript line can hold more
    // than one block and its position is not a stream index.
    let (message, tail) = native.split_once(':')?;
    let (block, index) = tail.split_once(':')?;
    (block == kind
        && identifier(message, "msg_")
        && index.parse::<u32>().is_ok_and(|n| n.to_string() == index))
    .then(|| (message.to_owned(), Key::Message))
}

fn root(row: &Value) -> bool {
    row.get("isSidechain").is_none_or(|v| v == false)
        && row["agentId"].is_null()
        && row["parent_tool_use_id"].is_null()
        && row["isApiErrorMessage"] != true
        && row["message"]["model"] != "<synthetic>"
}

fn matched(
    lines: &[(usize, Value)],
    keys: &HashMap<String, Key>,
) -> Result<(String, HashSet<String>), Reason> {
    let mut aliases = HashMap::new();
    let mut selected = HashSet::new();
    let mut session = None;
    for (_, row) in lines {
        if row["type"] != "assistant" {
            continue;
        }
        let msg = &row["message"];
        let Some(id) = msg["id"].as_str() else {
            continue;
        };
        let tools = msg["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|b| match b["type"].as_str()? {
                "tool_use" => Some((b["id"].as_str(), Key::Tool)),
                "server_tool_use" if b["name"] == "web_search" => {
                    Some((b["id"].as_str(), Key::ServerSearch))
                }
                _ => None,
            });
        for (key, kind) in [(Some(id), Key::Message), (row["uuid"].as_str(), Key::Block)]
            .into_iter()
            .chain(tools)
        {
            let Some(key) = key.filter(|key| keys.get(*key) == Some(&kind)) else {
                continue;
            };
            if aliases.insert(key, id).is_some_and(|old| old != id) {
                return Err(Reason::Response);
            }
            if !root(row) {
                continue;
            }
            let owner = row["sessionId"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .ok_or(Reason::Session)?;
            if session.replace(owner).is_some_and(|old| old != owner) {
                return Err(Reason::Session);
            }
            selected.insert(id.to_owned());
        }
    }
    let session = session.ok_or(Reason::Activity)?;
    // The adapter folds *all* records bearing the message ID. A different
    // owner or request on an unreferenced block would corrupt that fold.
    let mut attempts = HashMap::new();
    for (_, row) in lines {
        if row["type"] != "assistant" {
            continue;
        }
        let Some(id) = row["message"]["id"]
            .as_str()
            .filter(|id| selected.contains(*id))
        else {
            continue;
        };
        if !root(row) || row["sessionId"] != session || !identifier(id, "msg_") {
            return Err(Reason::Response);
        }
        for field in ["requestRef", "requestId"] {
            if let Some(request) = row[field].as_str()
                && attempts
                    .insert((id, field), request)
                    .is_some_and(|prev| prev != request)
            {
                return Err(Reason::Response);
            }
        }
    }
    Ok((session.to_owned(), selected))
}

struct Selection {
    session: String,
    selected: HashSet<String>,
    lines: Vec<(usize, Value)>,
}

fn selection(raw: &str, items: &[&Item]) -> Result<Selection, Reason> {
    let keys: HashMap<_, _> = items.iter().filter_map(|item| reference(item)).collect();
    if keys.is_empty() {
        return Err(Reason::Activity);
    }
    let mut lines = Vec::new();
    let mut offset = 0;
    for line in raw.split_inclusive('\n') {
        let at = offset;
        offset += line.len();
        let text = line.trim_start_matches('\u{feff}').trim();
        if !text.is_empty() {
            let row = serde_json::from_str(text).map_err(|_| Reason::Native)?;
            if !claude_transcript::is_transcript_record(&row) {
                return Err(Reason::Native);
            }
            lines.push((at, row));
        }
    }
    let (session, selected) = matched(&lines, &keys)?;
    // A different session in a fork cannot close this session's active tail.
    lines.retain(|(_, row)| row["sessionId"] == session);
    Ok(Selection {
        session,
        selected,
        lines,
    })
}

pub(super) fn session(raw: &str, items: &[&Item]) -> Result<String, Reason> {
    Ok(selection(raw, items)?.session)
}

pub(super) fn select(
    run: &str,
    producer: &str,
    raw: &str,
    items: &[&Item],
    ended: bool,
) -> Result<(Vec<EventEnvelope>, usize), Reason> {
    let Selection {
        session,
        selected,
        lines,
    } = selection(raw, items)?;
    // Host completion settles a terminal block at EOF. Never promote
    // a forced incomplete request, an unanswered attempt or a tool.
    let terminal: HashSet<_> = lines
        .iter()
        .filter(|(_, v)| {
            v["type"] == "assistant"
                && v["message"]["stop_reason"]
                    .as_str()
                    .is_some_and(|s| !s.is_empty())
        })
        .filter_map(|(_, v)| v["message"]["id"].as_str())
        .collect();
    let mut events = claude_transcript::parse(run, producer, Some(&session), ended, &lines)
        .map_err(|_| Reason::Native)?;
    events.retain(|event| {
        matches!(&event.payload,
            EventPayload::RequestCompleted { native_message_id: Some(id), provenance, .. }
            if selected.contains(id) && terminal.contains(id.as_str()) && provenance.scope == MetricScope::RunSelf)
    });
    let pending = selected
        .len()
        .checked_sub(events.len())
        .ok_or(Reason::Response)?;
    Ok((events, pending))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const UUID: &str = "bc45d987-d0d7-495e-8fda-3bcaefca0123";

    fn item(kind: &str, native: &str) -> Item {
        serde_json::from_value(json!({
            "runId": "run:thread:test:ordinal:3", "type": kind,
            "itemId": format!("turn-item:provider:claudeAgent:native-item:{native}")
        }))
        .unwrap()
    }

    fn block(id: &str, uuid: &str, content: Value) -> Value {
        json!({
            "type": "assistant", "uuid": uuid, "parentUuid": null, "sessionId": "S",
            "version": "2.1.358", "timestamp": "2026-12-04T02:39:30Z",
            "message": {
                "id": id, "model": "claude-opus-4-6", "role": "assistant",
                "content": [content], "stop_reason": "end_turn",
                "usage": {"input_tokens": 100, "cache_read_input_tokens": 150,
                          "cache_creation_input_tokens": 50, "output_tokens": 100}
            }
        })
    }

    fn after() -> Value {
        json!({"type":"system", "sessionId":"S", "subtype":"turn_duration"})
    }

    fn read(rows: &[Value], items: &[&Item]) -> Result<Vec<EventEnvelope>, Reason> {
        let raw = rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        select("sample", "producer", &raw, items, false).map(|(events, _)| events)
    }

    #[test]
    fn streaming_blocks_sdk_uuid_and_tool_select_one_request_without_neighbors() {
        let rows = [
            block("msg_other", "earlier", json!({"type":"text"})),
            block("msg_one", "part-0", json!({"type":"thinking"})),
            block("msg_one", UUID, json!({"type":"text"})),
            block(
                "msg_one",
                "part-2",
                json!({"type":"tool_use", "id":"toolu_7"}),
            ),
            block("msg_later", "later", json!({"type":"text"})),
            after(),
        ];
        let ids = [
            item("assistant_message", "msg_one%3Atext%3A1"),
            item("reasoning", "msg_one%3Athinking%3A0"),
            item("assistant_message", UUID),
            item("dynamic_tool", "toolu_7"),
        ];
        for id in &ids {
            assert_eq!(read(&rows, &[id]).unwrap().len(), 1);
        }
        let records = read(&rows, &ids.iter().collect::<Vec<_>>()).unwrap();
        assert_eq!(records.len(), 1);
        let EventPayload::RequestCompleted {
            usage,
            native_message_id,
            ..
        } = &records[0].payload
        else {
            panic!("expected one request");
        };
        assert_eq!(native_message_id.as_deref(), Some("msg_one"));
        assert_eq!(usage.uncached_input_tokens, Some(100));
        assert_eq!(usage.cache_read_input_tokens, Some(150));
        assert_eq!(usage.cache_write_input_tokens, Some(50));
        assert_eq!(usage.output_tokens, Some(100));
    }

    #[test]
    fn no_borrowing_from_children_synthetic_messages_or_another_session() {
        let item = item("assistant_message", "msg_one%3Atext%3A0");
        let mut row = block("msg_one", UUID, json!({"type":"text"}));
        let mut other = after();
        other["sessionId"] = json!("another");
        assert!(read(&[row.clone(), other], &[&item]).unwrap().is_empty());
        row["isSidechain"] = json!(true);
        assert!(read(&[row.clone(), after()], &[&item]).is_err());
        row["isSidechain"] = json!(false);
        row["message"]["stop_reason"] = Value::Null;
        assert!(read(&[row.clone(), after()], &[&item]).unwrap().is_empty());
        row["message"]["stop_reason"] = json!("end_turn");
        row["message"]["model"] = json!("<synthetic>");
        assert!(read(&[row, after()], &[&item]).is_err());
    }

    #[test]
    fn server_search_is_scoped_to_the_named_tool() {
        let id = item("web_search", "srvtoolu_lookup");
        let mut msg = block(
            "msg_search",
            UUID,
            json!({"type":"server_tool_use","name":"web_search","id":"srvtoolu_lookup"}),
        );
        assert_eq!(read(&[msg.clone(), after()], &[&id]).unwrap().len(), 1);
        msg["message"]["content"][0]["name"] = json!("another");
        assert!(read(&[msg, after()], &[&id]).is_err());
    }

    #[test]
    fn rejects_ambiguous_block_owners_even_in_the_tail() {
        let tool = json!({"type":"tool_use","id":"toolu_7"});
        let first = block("msg_one", UUID, tool.clone());
        let second = block("msg_two", UUID, tool);
        for id in [
            item("assistant_message", UUID),
            item("command_execution", "toolu_7"),
        ] {
            assert!(matches!(
                read(&[first.clone(), after(), second.clone()], &[&id]),
                Err(Reason::Response)
            ));
        }
        let mut conflicting = block("msg_one", "another-block", json!({"type":"text"}));
        conflicting["sessionId"] = json!("another");
        assert!(matches!(
            read(
                &[first, conflicting, after()],
                &[&item("assistant_message", UUID)]
            ),
            Err(Reason::Response)
        ));
    }

    #[test]
    fn rejects_weak_malformed_or_noncanonical_references() {
        for native in [
            "msg_one",
            "msg_one%3Atext%3A01",
            "msg_one:text:0",
            "msg_one%3Athinking%3A1",
            "msg_one%253Atext%253A0",
            "toolu_7",
            "plain-text",
        ] {
            assert!(reference(&item("assistant_message", native)).is_none());
        }
        assert!(matches!(
            select(
                "sample",
                "producer",
                "{}",
                &[&item("dynamic_tool", "toolu_7")],
                false
            ),
            Err(Reason::Native)
        ));
    }
}
