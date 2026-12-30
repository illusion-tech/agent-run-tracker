//! T3 exposes several native references to one Claude Code message. Resolve
//! them before dropping child records, then let the transcript adapter fold
//! all blocks of each proved message. This is never an inventory of the turn.
use super::{Item, Reason, uri};
use agent_run_tracker::{
    adapters::claude_transcript,
    identity::{RecordKey, TranscriptRecord},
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
    let native = uri::decode(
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

/// Check both kinds of native identity before a Run exists. The bound
/// reader uses the same enclosures to select the billable requests.
pub(super) fn identities(
    raw: &str,
    items: &[&Item],
    log: Option<&str>,
) -> Result<(String, Vec<TranscriptRecord>), Reason> {
    let Selection {
        session,
        selected,
        lines,
    } = selection(raw, items)?;
    let mut records = Vec::new();
    if let Some(log) = log {
        let calls = parse_log(log)?;
        let (requests, _) = compactions(&lines, &selected, &session, Some(&calls))?;
        records.extend(requests.into_iter().map(TranscriptRecord::CompactRequest));
    }
    records.extend(selected.into_iter().map(TranscriptRecord::Message));
    Ok((session, records))
}

fn parse_log(raw: &str) -> Result<Vec<Value>, Reason> {
    raw.trim_start_matches('\u{feff}')
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).map_err(|_| Reason::Native))
        .collect()
}

pub(super) struct Selected {
    pub events: Vec<EventEnvelope>,
    pub pending: usize,
    pub compactions: usize,
    /// Boundaries inside or next to this launch without an attributed call.
    pub missing_compactions: usize,
}

/// Attribute a call only when the launch encloses it on both sides. Its
/// boundary lies between two matched messages of this launch, it names the
/// root of the segment that this boundary closes, and it ran between them.
/// A boundary at the edge of the launch can belong to a neighbor.
fn compactions(
    lines: &[(usize, Value)],
    selected: &HashSet<String>,
    session: &str,
    log: Option<&[Value]>,
) -> Result<(HashSet<String>, usize), Reason> {
    let rows: Vec<_> = lines.iter().map(|(_, row)| row).collect();
    let calls = match log {
        Some(records) => {
            if !claude_transcript::is_compaction_log_of(records, session) {
                return Err(Reason::Session);
            }
            claude_transcript::answered_compactions(records, session).ok_or(Reason::Native)?
        }
        None => vec![],
    };
    let boundaries = claude_transcript::compaction_boundaries(&rows);
    if boundaries.is_empty() {
        return Ok((HashSet::new(), 0));
    }
    // A precomputed summary may start several messages before its boundary.
    // Never extend that window across a message of another launch.
    let mut first = None;
    let mut messages = Vec::new();
    for (at, row) in rows.iter().enumerate() {
        if row["type"] == "assistant" && root(row) {
            let id = row["message"]["id"].as_str();
            if id.is_some_and(|id| selected.contains(id)) {
                first.get_or_insert(at);
            } else {
                first = None;
            }
            messages.push((at, id, first));
        }
    }
    let mut requests = HashSet::new();
    let mut missing = 0;
    for (at, segment) in boundaries {
        let split = messages.partition_point(|(pos, ..)| *pos < at);
        let left = messages[..split].last().filter(|m| m.2.is_some());
        let right = messages[split..].first().filter(|m| m.2.is_some());
        if left.is_none() && right.is_none() {
            continue;
        }
        let window = left
            .zip(right)
            .and_then(|(&(.., before, first), &(next, after, _))| {
                let from = claude_transcript::timestamp(rows[first?])?;
                let boundary = claude_transcript::timestamp(rows[at])?;
                let to = claude_transcript::timestamp(rows[next])?;
                (before != after && boundary <= to).then_some(from..=boundary)
            });
        let mut enclosed = calls.iter().filter(|call| {
            segment.is_some()
                && call.root == segment
                && window.as_ref().is_some_and(|w| {
                    w.contains(&call.started_at_ms) && w.contains(&call.ended_at_ms)
                })
        });
        match (enclosed.next(), enclosed.next()) {
            (Some(call), None) if requests.insert(call.request.clone()) => (),
            _ => missing += 1,
        }
    }
    Ok((requests, missing))
}

pub(super) fn select(
    run: &str,
    producer: &str,
    raw: &str,
    items: &[&Item],
    ended: bool,
    log: Option<&str>,
) -> Result<Selected, Reason> {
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
    let log = log.map(parse_log).transpose()?;
    let (requests, missing_compactions) = compactions(&lines, &selected, &session, log.as_deref())?;
    if let Some(log) = log.filter(|_| !requests.is_empty()) {
        let log: Vec<_> = log.into_iter().enumerate().collect();
        let calls = claude_transcript::parse(run, producer, Some(&session), false, &log)
            .map_err(|_| Reason::Native)?;
        events.extend(calls.into_iter().filter(|event| {
            matches!(RecordKey::decode(&event.ingest_event_id),
                Ok(RecordKey::ClaudeTranscript(TranscriptRecord::CompactRequest(id)))
                if requests.contains(&id))
        }));
    }
    Ok(Selected {
        events,
        pending,
        compactions: requests.len(),
        missing_compactions,
    })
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
        select("sample", "producer", &raw, items, false, None).map(|s| s.events)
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
                false,
                None
            ),
            Err(Reason::Native)
        ));
    }
}
