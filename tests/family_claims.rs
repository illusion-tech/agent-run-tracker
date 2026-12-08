//! One upstream message reported by several Claude Code sources.
mod support;

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::schema::{EventEnvelope, EventPayload};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use agent_run_tracker::validate::validate_data_repo;
use support::{append, run, started, temp};

/// Parse a finished Claude Code log of `run`.
fn log(run: &str, lines: &[&str]) -> Vec<EventEnvelope> {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    parse_claude_code_jsonl(run, "prod", None, true, &text).unwrap()
}

/// A stream-json message M whose turn ended without a `result`: its last
/// snapshot, finalized.
fn stream(run: &str, output: u64) -> Vec<EventEnvelope> {
    log(
        run,
        &[&format!(
            r#"{{"type":"assistant","uuid":"U1","session_id":"S","timestamp":"2026-12-08T10:00:01.000Z","message":{{"id":"M","model":"claude","usage":{{"input_tokens":7,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{output}}}}}}}"#
        )],
    )
}

/// The OTel record of the same message M, as it ended.
fn otel(run: &str, output: u64) -> Vec<EventEnvelope> {
    log(
        run,
        &[&format!(
            r#"{{"event_id":"e1","message_id":"M","session_id":"S","model":"claude","started_at_ms":1796637600000,"ended_at_ms":1796637601000,"uncached_input_tokens":7,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{output},"includes_subagents":false,"is_cumulative":false}}"#
        )],
    )
}

fn project(batches: &[&[EventEnvelope]]) -> TaskSummary {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    for batch in batches {
        db.ingest_events(batch).unwrap();
    }
    db.task_summary("t").unwrap()
}

fn requests(summary: &TaskSummary) -> usize {
    summary.effort_distribution.values().sum()
}

fn is_request(event: &EventEnvelope) -> bool {
    matches!(event.payload, EventPayload::RequestCompleted { .. })
}

#[test]
fn a_message_from_two_claude_sources_is_one_request() {
    let id = run(1);
    let root = started(&id, "t");
    let (s, o) = (stream(&id, 3), otel(&id, 3));
    for batches in [
        [std::slice::from_ref(&root), &s, &o],
        [std::slice::from_ref(&root), &o, &s],
    ] {
        let summary = project(&batches);
        assert_eq!(requests(&summary), 1, "{:?}", summary.effort_distribution);
        assert_eq!(summary.observed_input_tokens, Some(7));
        assert_eq!(summary.observed_output_tokens, Some(3));
        assert_eq!(summary.input_tokens, Some(7));
        assert_eq!(summary.output_tokens, Some(3));
    }
}

#[test]
fn a_snapshot_never_overrides_the_count_a_terminal_record_states() {
    let id = run(1);
    let root = started(&id, "t");
    // The stream snapshot saw 2 output tokens; the message ended with 5.
    let (s, o) = (stream(&id, 2), otel(&id, 5));
    for batches in [
        [std::slice::from_ref(&root), &s, &o],
        [std::slice::from_ref(&root), &o, &s],
    ] {
        let summary = project(&batches);
        assert_eq!(requests(&summary), 1);
        assert_eq!(summary.output_tokens, Some(5));
        assert_eq!(summary.observed_output_tokens, Some(5));
    }
    // The snapshot alone is only what was observed.
    let alone = project(&[std::slice::from_ref(&root), &s]);
    assert_eq!(alone.observed_output_tokens, Some(2));
}

#[test]
fn another_run_never_claims_a_message_from_another_claude_source() {
    let dir = temp("family-claims");
    let (first, second) = (run(1), run(2));
    append(&dir, "demo", &first, &[started(&first, "t")]).unwrap();
    append(&dir, "demo", &second, &[started(&second, "t")]).unwrap();
    append(&dir, "demo", &first, &stream(&first, 3)).unwrap();

    let err = append(&dir, "demo", &second, &otel(&second, 3)).unwrap_err();
    assert!(err.contains("record_owned_by_other_run"), "{err}");

    // The same Run takes the second source of its own message.
    append(&dir, "demo", &first, &otel(&first, 3)).unwrap();
    let report = validate_data_repo(&dir).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
}

#[test]
fn two_run_files_that_claim_one_message_from_two_sources_fail_validation() {
    let dir = temp("family-claims-merge");
    let (first, second) = (run(1), run(2));
    append(&dir, "demo", &first, &[started(&first, "t")]).unwrap();
    append(&dir, "demo", &first, &stream(&first, 3)).unwrap();
    // Written apart, as two worktrees would, then merged into one repo.
    let other = temp("family-claims-other");
    append(&other, "demo", &second, &[started(&second, "t")]).unwrap();
    let records: Vec<EventEnvelope> = otel(&second, 3).into_iter().filter(is_request).collect();
    append(&other, "demo", &second, &records).unwrap();
    std::fs::copy(
        support::run_file(&other, "demo", &second),
        support::run_file(&dir, "demo", &second),
    )
    .unwrap();

    let report = validate_data_repo(&dir).unwrap();
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("record_owned_by_other_run")),
        "{:?}",
        report.errors
    );
}
