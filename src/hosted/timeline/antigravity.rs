//! T3 ACP tool IDs can identify individual native planner requests. A
//! provider turn number or a text segment alone only identifies a session.
use super::{Item, Reason, uri};
use agent_run_tracker::{adapters::parse_rfc3339_to_epoch_ms, identity::PublicAnchor};
use serde::Deserialize;
use std::collections::HashSet;

const PREFIX: &str = "turn-item:provider:antigravity:native-item:";

struct Evidence {
    session: String,
    calls: HashSet<String>,
    anchors: HashSet<u64>,
}

fn identify(items: &[&Item], instance: &str) -> Result<Evidence, Reason> {
    let mut session = None;
    let mut calls = HashSet::new();
    let mut anchors = HashSet::new();
    for item in items {
        let Some(encoded) = item.item_id.strip_prefix(PREFIX) else {
            continue;
        };
        let id = uri::decode(encoded).ok_or(Reason::Activity)?;
        let (native, scoped) = if let Some(rest) = id.strip_prefix("provider-instance:") {
            let (provider, native) = rest.split_once(':').ok_or(Reason::Activity)?;
            if uri::decode(provider).as_deref() != Some(instance) {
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
            if let Some(s) = part.split_once(":message:step-").map(|(_, s)| s)
                && let Ok(index) = s.parse::<u64>()
                && index.to_string() == s
            {
                anchors.insert(index);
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
        anchors,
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
    response_id: Option<String>,
}

#[derive(Deserialize)]
struct Call {
    #[serde(alias = "call_id")]
    id: Option<String>,
}

type Steps = Vec<(u64, i64)>;

pub(super) struct Selection {
    pub session: String,
    pub steps: Steps,
    pub send: Option<PublicAnchor>,
}

pub(super) fn resolve(
    run: &super::Run,
    file: &std::path::Path,
    raw: &str,
    items: &[&Item],
    diagnostic: Option<&str>,
) -> Result<Selection, Reason> {
    let provider = &run.provider_instance_id;
    let (session, steps, send) = if let Some(log) = diagnostic {
        let (session, steps, send) = from_acp(raw, items, provider, log)?;
        (session, steps, Some(send))
    } else {
        let (session, steps) = select(raw, items, provider, &run.steps)?;
        (session, steps, None)
    };
    let anchor = agent_run_tracker::adapters::antigravity::resolve_source_anchor(file, None)
        .map_err(|_| Reason::Session)?;
    if anchor.as_ref() != Some(&session) {
        return Err(Reason::Session);
    }
    Ok(Selection {
        session,
        steps,
        send,
    })
}

/// Check the entire transcript for both tool selection and independent
/// step witnesses. A message can constrain the user interval without
/// selecting a request. Unmapped item IDs supply no such constraint.
pub(super) fn select(
    raw: &str,
    items: &[&Item],
    instance: &str,
    steps: &[super::Step],
) -> Result<(String, Steps), Reason> {
    let Evidence {
        session,
        calls,
        anchors,
    } = identify(items, instance)?;
    if calls.is_empty() && steps.is_empty() {
        return Err(Reason::Activity);
    }
    let mut seen = HashSet::new();
    let mut selected = Vec::new();
    let mut last = None;
    let mut interval = 0_u64;
    let mut witnessed = None;
    let mut responses = super::super::PlannerResponses::default();
    // Native positions and explicit witnesses are both strictly increasing.
    // Check them together even when planning without a bound Run.
    let mut remaining = steps.iter().peekable();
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
        if step.kind == "USER_INPUT" {
            interval += 1;
            continue;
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
        let explicit = remaining.next_if(|s| s.position == step.step_index);
        if matched && !steps.is_empty() && explicit.is_none() {
            return Err(Reason::Planner);
        }
        if (matched || explicit.is_some() || anchors.contains(&step.step_index))
            && witnessed
                .replace(interval)
                .is_some_and(|prior| prior != interval)
        {
            return Err(Reason::Planner);
        }
        let relevant = matched || explicit.is_some();
        responses.check(step.response_id.as_deref(), relevant)?;
        if relevant {
            if step.source.as_deref().is_some_and(|s| s != "MODEL") {
                return Err(Reason::Planner);
            }
            let created = step
                .created_at
                .as_deref()
                .filter(|s| s.is_ascii())
                .and_then(parse_rfc3339_to_epoch_ms)
                .ok_or(Reason::Planner)?;
            if explicit.is_some_and(|s| s.created_at_ms != created) {
                return Err(Reason::Planner);
            }
            selected.push((step.step_index, created));
        }
    }
    if remaining.next().is_some() {
        return Err(Reason::Planner);
    }
    if selected.is_empty() {
        return Err(Reason::Activity);
    }
    Ok((session, selected))
}

/// Use the message step only to locate a user interval. The independent
/// server receipt for each response must belong to the same send, in
/// native order. Extra server calls (e.g. background work) have no charge.
pub(super) fn from_acp(
    raw: &str,
    items: &[&Item],
    instance: &str,
    log: &str,
) -> Result<(String, Steps, PublicAnchor), Reason> {
    let Evidence {
        session,
        anchors,
        calls,
    } = identify(items, instance)?;
    let last = *anchors.iter().max().ok_or(Reason::Activity)?;
    let rows: Vec<Step> = raw
        .trim_start_matches('\u{feff}')
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).map_err(|_| Reason::Native))
        .collect::<Result<_, _>>()?;
    if rows.windows(2).any(|w| w[0].step_index >= w[1].step_index) {
        return Err(Reason::Position);
    }
    let end = rows
        .iter()
        .position(|r| r.step_index == last)
        .ok_or(Reason::Activity)?;
    let start = rows[..=end]
        .iter()
        .rposition(|r| r.kind == "USER_INPUT")
        .ok_or(Reason::Activity)?;
    let window = &rows[start..=end];
    if window
        .windows(2)
        .any(|w| w[0].step_index + 1 != w[1].step_index)
        || anchors.iter().any(|n| {
            !window
                .iter()
                .any(|s| s.kind == "PLANNER_RESPONSE" && s.step_index == *n)
        })
    {
        return Err(Reason::Activity);
    }
    // A server receipt is a fallback, not authority to disregard a
    // positively identified tool in a different native user interval.
    let mut seen_calls = HashSet::new();
    let mut seen = HashSet::new();
    let mut foreign = HashSet::new();
    let mut interval = None;
    for row in &rows {
        if row.kind == "USER_INPUT" {
            interval = Some(row.step_index);
        }
        if row.kind != "PLANNER_RESPONSE" {
            continue;
        }
        let other = interval != Some(rows[start].step_index);
        for call in row.tool_calls.iter().flatten() {
            if let Some(id) = call.id.as_deref()
                && calls.contains(id)
                && (other || !seen_calls.insert(id) || row.source.as_deref() != Some("MODEL"))
            {
                return Err(Reason::Planner);
            }
        }
        if let Some(id) = row.response_id.as_deref() {
            if !seen.insert(id) {
                return Err(Reason::Response);
            }
            if other {
                foreign.insert(id);
            }
        }
    }
    let mut expected = Vec::new();
    let mut selected = Vec::new();
    for row in window.iter().filter(|s| s.kind == "PLANNER_RESPONSE") {
        if row.source.as_deref() != Some("MODEL") {
            return Err(Reason::Planner);
        }
        let id = row
            .response_id
            .as_deref()
            .filter(|id| super::super::usable(id))
            .ok_or(Reason::Response)?;
        expected.push(id);
        let time = row
            .created_at
            .as_deref()
            .filter(|s| s.is_ascii())
            .and_then(parse_rfc3339_to_epoch_ms)
            .ok_or(Reason::Planner)?;
        selected.push((row.step_index, time));
    }
    let send = verify_receipts(log, instance, &session, &expected, &foreign)?;
    Ok((session, selected, send))
}

fn verify_receipts(
    log: &str,
    instance: &str,
    session: &str,
    expected: &[&str],
    foreign: &HashSet<&str>,
) -> Result<PublicAnchor, Reason> {
    let wanted: HashSet<_> = expected.iter().copied().collect();
    let mut sender = None;
    let mut found = 0;
    let mut launch = None;
    let mut first = None;
    let mut send_key = None;
    let mut ambiguous = false;
    for (line_no, line) in log.lines().enumerate() {
        let Some((head, msg)) = line.split_once("] ") else {
            continue;
        };
        let Some((src, number)) = head
            .split_whitespace()
            .next_back()
            .and_then(|x| x.split_once(':'))
        else {
            continue;
        };
        if !line.starts_with('I') || number.parse::<u32>().is_err() {
            continue;
        }
        if src == "server.go" {
            if let Some(rest) = msg.strip_prefix("Sending user message to conversation ") {
                // A second send before any receipt leaves no reliable
                // way to attribute the following response to either one.
                ambiguous = sender.is_some() && first.is_none();
                sender = rest.split_whitespace().next().map(|id| (line_no, id));
                first = None;
            } else if msg.starts_with("Stream goroutine exited for ") {
                sender = None;
                first = None;
            }
        } else if src == "http_helpers.go" {
            let fields = msg.split_ascii_whitespace().collect::<Vec<_>>();
            let ["URL:", url, "Trace:", _, "ResponseID:", id] = fields.as_slice() else {
                continue;
            };
            if !url
                .split('?')
                .next()
                .is_some_and(|u| u.ends_with("/v1internal:streamGenerateContent"))
            {
                continue;
            }
            let start = *first.get_or_insert(*id);
            if foreign.contains(id) {
                if sender.is_some_and(|(send, _)| launch == Some(send)) {
                    return Err(Reason::Session);
                }
                ambiguous = true;
            }
            if !wanted.contains(id) {
                continue;
            }
            let (send, owner) = sender.ok_or(Reason::Session)?;
            if ambiguous || owner != session || launch.replace(send).is_some_and(|n| n != send) {
                return Err(Reason::Session);
            }
            // First receipt under this server send is stable when a
            // later batch selects a different slice of the transcript.
            send_key.get_or_insert(start);
            if expected.get(found) != Some(id) {
                return Err(Reason::Response);
            }
            found += 1;
        }
    }
    if found != expected.len() {
        return Err(Reason::Response);
    }
    let key = (instance, session, send_key.ok_or(Reason::Response)?);
    Ok(PublicAnchor::derive(
        "art-acp-send-v1",
        &serde_json::to_string(&key).map_err(|_| Reason::Response)?,
    ))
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
            uri::decode("a-_.!~*'()%3A%2B%25%E5%8D%81").as_deref(),
            Some("a-_.!~*'():+%十")
        );
        for bad in ["a:b", "a+b", "a%3ab", "%", "%2", "%61", "%FF", "十"] {
            assert!(uri::decode(bad).is_none());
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
            select(&raw, &items, "antigravity", &[]).unwrap(),
            ("ag-session".into(), vec![(3, 1_796_351_970_000)])
        );
        assert!(select(&raw, &[&tool("ag-session%3A3")], "antigravity", &[]).is_err());
    }

    #[test]
    fn duplicate_responses_matter_only_when_a_selected_step_is_involved() {
        let mut first: serde_json::Value = serde_json::from_str(STEP).unwrap();
        let extra = |n| {
            serde_json::json!({
                "type":"PLANNER_RESPONSE", "step_index":n, "response_id":"private-response"
            })
        };
        let tail = format!("{}\n{}", extra(4), extra(5));
        let items = [&tool("call_1")];
        let check =
            |row: &serde_json::Value| select(&format!("{row}\n{tail}"), &items, "antigravity", &[]);
        assert!(check(&first).is_ok());
        first["response_id"] = serde_json::json!("private-response");
        assert!(matches!(
            check(&first),
            Err(Reason::Rule("conflicting_response_binding"))
        ));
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
                select(&raw, &[&tool("call_1")], "antigravity", &[]),
                Err(Reason::Planner)
            ));
        }
    }

    #[test]
    fn only_mapped_message_steps_constrain_a_tool_selection() {
        let call = tool("call_1");
        let message = |index: u64| {
            item(
                "reasoning",
                &format!("ag-session%3Aturn%3A1%3Areasoning%3Amessage%3Astep-{index}"),
            )
        };
        let later = STEP
            .replace("index\":3", "index\":5")
            .replace("call_", "other_");
        let raw = format!("{STEP}\n{{\"type\":\"USER_INPUT\",\"step_index\":4}}\n{later}");
        // A missing message step does not override a unique tool match.
        assert_eq!(
            select(&raw, &[&call, &message(99)], "antigravity", &[])
                .unwrap()
                .1,
            vec![(3, 1_796_351_970_000)]
        );
        // An agreeing anchor must not hide a conflicting one after the tool.
        assert!(matches!(
            select(&raw, &[&call, &message(3), &message(5)], "antigravity", &[]),
            Err(Reason::Planner)
        ));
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
            select(STEP, &[&answer, &thought], "antigravity", &[]),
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
        assert!(select(STEP, &[&call], "test:abc", &[]).is_ok());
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
