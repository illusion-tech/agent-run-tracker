//! Read-only parser for GitHub Copilot Agent Tasks API responses.
//!
//! The API is public preview and reports per-session usage in raw billing
//! units: `ai_credits` is nano-AI-credits (divide by 1e9 for credits) and
//! `premium_requests` is fractional premium requests. This reader keeps those
//! raw units, never maps them to tokens or USD, and reports `partial` unless
//! every session is terminal and states usage.
//!
//! This is a report-only reader. It never writes ART accounting facts: a cloud
//! task aggregate is not per-call evidence.

use serde::Serialize;
use serde_json::Value;

pub const SOURCE_NAME: &str = "copilot_cloud_task";
pub const ADAPTER_VERSION: &str = "copilot-cloud-0.1";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Diagnostics {
    pub adapter_version: &'static str,
    pub tasks: usize,
    pub sessions: usize,
    pub usage_rows: usize,
    pub sessions_without_usage: usize,
    pub unknown_usage_types: usize,
    pub ai_credits_nano: u64,
    pub premium_requests_milli: u64,
    pub terminal_sessions: usize,
    pub non_terminal_sessions: usize,
    /// `complete` only when every session is terminal and states usage.
    pub coverage: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct Parsed {
    pub diagnostics: Diagnostics,
}

impl Parsed {
    /// The aggregate in raw billing units; no token or currency conversion.
    pub fn is_partial(&self) -> bool {
        self.diagnostics.coverage != "complete"
    }
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

fn non_negative(value: f64) -> Option<u64> {
    if value.is_finite() && value >= 0.0 {
        Some(value.round() as u64)
    } else {
        None
    }
}

fn terminal(state: &str) -> bool {
    matches!(
        state,
        "completed" | "failed" | "cancelled" | "timed_out" | "idle"
    )
}

fn collect_session(session: &Value, parsed: &mut Parsed) {
    parsed.diagnostics.sessions += 1;
    let state = session.get("state").and_then(Value::as_str).unwrap_or("");
    if terminal(state) {
        parsed.diagnostics.terminal_sessions += 1;
    } else {
        parsed.diagnostics.non_terminal_sessions += 1;
    }
    // The live API states usage as a flat `premium_requests` count on the
    // session, not as a `usage` object. Keep both shapes: the flat field is
    // what the endpoint returns today, the object form is the documented
    // preview shape.
    if let Some(milli) = session
        .get("premium_requests")
        .and_then(Value::as_f64)
        .and_then(|requests| non_negative(requests * 1000.0))
    {
        parsed.diagnostics.premium_requests_milli = parsed
            .diagnostics
            .premium_requests_milli
            .saturating_add(milli);
        parsed.diagnostics.usage_rows += 1;
        return;
    }
    let Some(usage) = session.get("usage") else {
        parsed.diagnostics.sessions_without_usage += 1;
        return;
    };
    let Some(kind) = usage.get("type").and_then(Value::as_str) else {
        parsed.diagnostics.unknown_usage_types += 1;
        parsed.diagnostics.sessions_without_usage += 1;
        return;
    };
    let Some(amount) = number(usage, "amount") else {
        // A null amount is not a read amount. Counting the session as
        // usage-bearing would present a known part as a complete aggregate.
        parsed.diagnostics.unknown_usage_types += 1;
        parsed.diagnostics.sessions_without_usage += 1;
        return;
    };
    match kind {
        "ai_credits" => {
            if let Some(nano) = non_negative(amount) {
                parsed.diagnostics.ai_credits_nano =
                    parsed.diagnostics.ai_credits_nano.saturating_add(nano);
                parsed.diagnostics.usage_rows += 1;
            } else {
                parsed.diagnostics.unknown_usage_types += 1;
                parsed.diagnostics.sessions_without_usage += 1;
            }
        }
        "premium_requests" => {
            if let Some(milli) = non_negative(amount * 1000.0) {
                parsed.diagnostics.premium_requests_milli = parsed
                    .diagnostics
                    .premium_requests_milli
                    .saturating_add(milli);
                parsed.diagnostics.usage_rows += 1;
            } else {
                parsed.diagnostics.unknown_usage_types += 1;
                parsed.diagnostics.sessions_without_usage += 1;
            }
        }
        _ => {
            parsed.diagnostics.unknown_usage_types += 1;
            parsed.diagnostics.sessions_without_usage += 1;
        }
    }
}

fn collect_sessions(task: &Value, parsed: &mut Parsed) {
    let Some(sessions) = task.get("sessions") else {
        return;
    };
    let Some(sessions) = sessions.as_array() else {
        return;
    };
    for session in sessions {
        collect_session(session, parsed);
    }
}

/// Parse an Agent Tasks API response.
///
/// Accepts a single task object (with `sessions`), a `{"tasks": [...]}` list,
/// or a bare `{"sessions": [...]}`. Raw IDs, prompts, branches and error
/// messages are never included in diagnostics.
///
/// # Errors
/// Fails on malformed JSON or an unrecognized shape.
pub fn parse(raw: &str) -> Result<Parsed, String> {
    let document: Value = serde_json::from_str(raw).map_err(|err| {
        format!("Agent Tasks 响应不是有效 JSON: {err} (invalid_copilot_cloud_json)")
    })?;
    let mut parsed = Parsed {
        diagnostics: Diagnostics {
            adapter_version: ADAPTER_VERSION,
            ..Default::default()
        },
    };
    if let Some(tasks) = document.get("tasks").and_then(Value::as_array) {
        parsed.diagnostics.tasks = tasks.len();
        for task in tasks {
            collect_sessions(task, &mut parsed);
        }
    } else if let Some(sessions) = document.get("sessions").and_then(Value::as_array) {
        parsed.diagnostics.tasks = 1;
        for session in sessions {
            collect_session(session, &mut parsed);
        }
    } else if document.get("id").is_some() {
        parsed.diagnostics.tasks = 1;
        collect_sessions(&document, &mut parsed);
    } else {
        return Err("响应既不是 Agent Task 对象也不是任务列表 (copilot_cloud_shape)".to_string());
    }
    parsed.diagnostics.coverage = if parsed.diagnostics.sessions > 0
        && parsed.diagnostics.non_terminal_sessions == 0
        && parsed.diagnostics.sessions_without_usage == 0
    {
        "complete"
    } else {
        "partial"
    };
    Ok(parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TASK: &str = r#"{
        "id": "task-private",
        "state": "completed",
        "prompt": "do not retain",
        "sessions": [
            {"id": "session-a", "state": "completed", "model": "m", "usage": {"type": "ai_credits", "amount": 45196200}},
            {"id": "session-b", "state": "completed", "model": "m", "usage": {"type": "premium_requests", "amount": 1.5}}
        ]
    }"#;

    #[test]
    fn keeps_raw_billing_units_and_never_tokens() {
        let parsed = parse(TASK).unwrap();
        assert_eq!(parsed.diagnostics.sessions, 2);
        assert_eq!(parsed.diagnostics.usage_rows, 2);
        assert_eq!(parsed.diagnostics.ai_credits_nano, 45_196_200);
        assert_eq!(parsed.diagnostics.premium_requests_milli, 1_500);
        assert_eq!(parsed.diagnostics.coverage, "complete");
        assert!(!parsed.is_partial());
        let json = serde_json::to_string(&parsed.diagnostics).unwrap();
        assert!(!json.contains("task-private"));
        assert!(!json.contains("do not retain"));
        assert!(!json.contains("session-a"));
    }

    #[test]
    fn non_terminal_or_missing_usage_is_partial() {
        let task = TASK
            .replace("\"state\": \"completed\", \"model\": \"m\", \"usage\": {\"type\": \"premium_requests\", \"amount\": 1.5}", "\"state\": \"in_progress\", \"model\": \"m\"");
        let parsed = parse(&task).unwrap();
        assert_eq!(parsed.diagnostics.non_terminal_sessions, 1);
        assert_eq!(parsed.diagnostics.sessions_without_usage, 1);
        assert_eq!(parsed.diagnostics.coverage, "partial");
        assert!(parsed.is_partial());
    }

    #[test]
    fn unknown_usage_type_is_counted_not_mapped() {
        let task = TASK.replace("\"type\": \"ai_credits\"", "\"type\": \"tokens\"");
        let parsed = parse(&task).unwrap();
        assert_eq!(parsed.diagnostics.unknown_usage_types, 1);
        assert_eq!(parsed.diagnostics.usage_rows, 1);
    }

    #[test]
    fn the_live_flat_premium_requests_field_counts_without_a_usage_object() {
        // The live Agent Tasks detail endpoint states usage as a flat
        // `premium_requests` integer on the session, not as a `usage` object.
        let live = r#"{
            "id": "task-private",
            "state": "idle",
            "sessions": [
                {"id": "session-a", "state": "idle", "premium_requests": 2}
            ]
        }"#;
        let parsed = parse(live).unwrap();
        assert_eq!(parsed.diagnostics.sessions, 1);
        assert_eq!(parsed.diagnostics.usage_rows, 1);
        assert_eq!(parsed.diagnostics.premium_requests_milli, 2_000);
        assert_eq!(parsed.diagnostics.sessions_without_usage, 0);
        assert_eq!(parsed.diagnostics.coverage, "complete");
    }

    #[test]
    fn a_task_list_without_sessions_reports_no_sessions_and_stays_partial() {
        // The live list endpoint returns `session_count` and a null `sessions`.
        let list =
            r#"{"tasks":[{"id":"task-a","state":"idle","session_count":1,"sessions":null}]}"#;
        let parsed = parse(list).unwrap();
        assert_eq!(parsed.diagnostics.tasks, 1);
        assert_eq!(parsed.diagnostics.sessions, 0);
        assert_eq!(parsed.diagnostics.coverage, "partial");
    }
}
