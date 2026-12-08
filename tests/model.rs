//! Model IDs (architecture section 3.4): records keep the model name that
//! upstream wrote, and reports name the canonical model that the registry
//! gives it, whichever harness reached it.
mod support;

use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::schema::{EventEnvelope, EventPayload};
use agent_run_tracker::store::TelemetryDb;
use support::{claude, message, run, started};

/// The request of transcript message `id`, served by model `model`.
fn request(run: &str, id: &str, at: u32, model: &str) -> EventEnvelope {
    let lines = message(id, at, 5, 1)
        .lines()
        .replace(r#""model":"claude""#, &format!(r#""model":"{model}""#));
    claude(run, &lines, false).remove(0)
}

/// One cumulative Codex reading of model `model`.
fn reading(run: &str, model: &str) -> EventEnvelope {
    let log = format!(
        "{}\n{{\"timestamp_ms\":100,\"type\":\"turn.completed\",\"model\":\"{model}\",\"effort\":\"low\",\"usage\":{{\"input_tokens\":10,\"output_tokens\":1}}}}\n",
        r#"{"type":"thread.started","thread_id":"S"}"#
    );
    parse_codex_jsonl(run, Some("e1"), "prod", None, "1", &log)
        .unwrap()
        .remove(0)
}

fn raw_model(event: &EventEnvelope) -> &str {
    match &event.payload {
        EventPayload::RequestCompleted { raw_model_id, .. } => raw_model_id,
        other => panic!("not a request: {other:?}"),
    }
}

#[test]
fn reports_name_canonical_models_while_records_keep_upstream_names() {
    let (claude_run, codex_run) = (run(1), run(2));
    let requests = [
        request(&claude_run, "M1", 0, "claude-opus-5-5"),
        // A registered alias of the same model.
        request(&claude_run, "M2", 10, "claude-opus-5.5"),
        request(&claude_run, "M3", 20, "claude-haiku-5-5"),
        // A model of another provider, reached through Claude Code.
        request(&claude_run, "M4", 30, "kimi-k3"),
    ];
    let names: Vec<&str> = requests.iter().map(raw_model).collect();
    assert_eq!(
        names,
        [
            "claude-opus-5-5",
            "claude-opus-5.5",
            "claude-haiku-5-5",
            "kimi-k3"
        ]
    );
    let auto_review = reading(&codex_run, "codex-auto-review");
    assert_eq!(raw_model(&auto_review), "codex-auto-review");

    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[started(&claude_run, "t"), started(&codex_run, "t")])
        .unwrap();
    db.ingest_events(&requests).unwrap();
    db.ingest_events(&[auto_review]).unwrap();

    let task = db.task_summary("t").unwrap();
    let expected = [
        ("anthropic/claude-haiku-5-5[medium]", 1),
        ("anthropic/claude-opus-5-5[medium]", 2),
        ("codex-auto-review[low]", 1),
        ("moonshotai/kimi-k3[medium]", 1),
    ];
    let found: Vec<(&str, usize)> = task
        .effort_distribution
        .iter()
        .map(|(key, count)| (key.as_str(), *count))
        .collect();
    assert_eq!(found, expected);
    // The harness name that no provider uses is listed as unregistered.
    assert_eq!(task.unregistered_models, ["codex-auto-review"]);

    let global = db.global_summary().unwrap();
    let found: Vec<(&str, usize)> = global
        .model_effort_requests
        .iter()
        .map(|(key, count)| (key.as_str(), *count))
        .collect();
    assert_eq!(found, expected);
    assert_eq!(global.unregistered_models, ["codex-auto-review"]);
}
