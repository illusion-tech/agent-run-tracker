//! Claude Code OTLP/JSON input shared by the adapter and coverage tests.
use serde_json::{Value, json};

/// 2026-12-08T10:00:00Z.
pub(super) const T: i64 = 1_796_724_000_000;

pub(super) fn fixture(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude_code_otel")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("{}: {err}", path.display()))
}

fn value(v: &Value) -> Value {
    match v {
        Value::String(s) => json!({"stringValue": s}),
        Value::Bool(b) => json!({"boolValue": b}),
        Value::Number(n) if n.is_f64() => json!({"doubleValue": n}),
        Value::Number(n) => json!({"intValue": n.to_string()}),
        other => panic!("unsupported attribute {other}"),
    }
}

/// One log event of session `session` at `T + offset` ms, numbered `seq`.
pub(super) fn event(name: &str, session: &str, offset: i64, seq: u64, attrs: Value) -> Value {
    let at = T + offset;
    let secs = at / 1000;
    let stamp = format!(
        "2026-12-08T{:02}:{:02}:{:02}.{:03}Z",
        secs / 3600 % 24,
        secs / 60 % 60,
        secs % 60,
        at % 1000
    );
    let mut all = json!({
        "event.name": name, "event.timestamp": stamp, "event.sequence": seq,
        "session.id": session, "app.version": "2.1.340",
        "user.email": "someone@example.com", "organization.id": "org",
    });
    for (k, v) in attrs.as_object().unwrap() {
        all[k] = v.clone();
    }
    let attributes: Vec<Value> = all
        .as_object()
        .unwrap()
        .iter()
        .filter(|(_, v)| !v.is_null())
        .map(|(k, v)| json!({"key": k, "value": value(v)}))
        .collect();
    json!({"timeUnixNano": format!("{at}000000"), "body": {"stringValue": format!("claude_code.{name}")}, "attributes": attributes})
}

/// One OTLP/JSON line of `records`.
pub(super) fn line(records: &[Value]) -> String {
    json!({"resourceLogs": [{
        "resource": {"attributes": [
            {"key": "service.name", "value": {"stringValue": "claude-code"}},
            {"key": "service.version", "value": {"stringValue": "2.1.340"}},
        ]},
        "scopeLogs": [{"scope": {"name": "com.anthropic.claude_code.events"}, "logRecords": records}],
    }]})
    .to_string()
}
