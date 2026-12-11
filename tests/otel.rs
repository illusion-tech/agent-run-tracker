//! Claude Code OTel log events (adapters section 1.2, Claude Code OTel logs).
mod support;

use agent_run_tracker::adapters::claude_otlp::{OtlpFilter, Parsed, parse};
use agent_run_tracker::schema::{
    CostBasis, EventEnvelope, EventPayload, MetricScope, RunStatus, ToolStatus,
};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use agent_run_tracker::validate::validate_data_repo;
use serde_json::{Value, json};
use support::{append, linked, message, repo_dir, run, run_file, started, task, temp};

/// 2026-12-08T10:00:00Z.
const T: i64 = 1_796_724_000_000;

fn fixture(name: &str) -> String {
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
fn event(name: &str, session: &str, offset: i64, seq: u64, attrs: Value) -> Value {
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
fn line(records: &[Value]) -> String {
    json!({"resourceLogs": [{
        "resource": {"attributes": [
            {"key": "service.name", "value": {"stringValue": "claude-code"}},
            {"key": "service.version", "value": {"stringValue": "2.1.340"}},
        ]},
        "scopeLogs": [{"scope": {"name": "com.anthropic.claude_code.events"}, "logRecords": records}],
    }]})
    .to_string()
}

fn lines(records: &[Value]) -> String {
    records
        .iter()
        .map(|r| line(std::slice::from_ref(r)) + "\n")
        .collect()
}

fn request(session: &str, offset: i64, seq: u64, id: &str, output: u64) -> Value {
    event(
        "api_request",
        session,
        offset,
        seq,
        json!({
            "request_id": id, "client_request_id": format!("c-{id}"), "model": "claude",
            "input_tokens": 2, "output_tokens": output, "cache_read_tokens": 10,
            "cache_creation_tokens": 3, "cost_usd": 0.5, "duration_ms": 400,
            "effort": "medium", "query_source": "sdk",
        }),
    )
}

fn tool(session: &str, offset: i64, seq: u64, id: &str, request: Option<&str>) -> Value {
    event(
        "tool_result",
        session,
        offset,
        seq,
        json!({"tool_name": "Read", "tool_use_id": id, "success": "true",
               "duration_ms": "20", "request_id": request}),
    )
}

fn parsed(raw: &str, filter: OtlpFilter) -> Parsed {
    parse(&run(1), "prod", None, raw, &filter).unwrap()
}

fn err(raw: &str) -> String {
    parse(&run(1), "prod", None, raw, &OtlpFilter::default()).unwrap_err()
}

fn ids(events: &[EventEnvelope]) -> Vec<&str> {
    events.iter().map(|e| e.ingest_event_id.as_str()).collect()
}

fn report(root: &std::path::Path, task: &str) -> TaskSummary {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&repo_dir(root, "demo")).unwrap();
    db.task_summary(task).unwrap()
}

#[test]
fn the_recorded_session_equals_the_engines_own_totals() {
    let parsed = parsed(
        &fixture("session.otlp.jsonl"),
        OtlpFilter {
            finalize: true,
            ..OtlpFilter::default()
        },
    );
    let cost_state: Value = serde_json::from_str(&fixture("cost-state.json")).unwrap();
    let mut sums = [0u64; 4];
    let mut cost = 0.0;
    let mut requests = 0;
    for event in &parsed.events {
        if let EventPayload::RequestCompleted {
            usage, cost_usd, ..
        } = &event.payload
        {
            requests += 1;
            for (sum, field) in sums.iter_mut().zip([
                usage.uncached_input_tokens,
                usage.cache_read_input_tokens,
                usage.cache_write_input_tokens,
                usage.output_tokens,
            ]) {
                *sum += field.unwrap();
            }
            cost += cost_usd.unwrap();
        }
    }
    let mut expected = [0u64; 4];
    for model in cost_state["modelUsage"].as_object().unwrap().values() {
        for (slot, key) in expected.iter_mut().zip([
            "inputTokens",
            "cacheReadInputTokens",
            "cacheCreationInputTokens",
            "outputTokens",
        ]) {
            *slot += model[key].as_u64().unwrap();
        }
    }
    assert!(requests > 0);
    assert_eq!(sums, expected);
    assert!(
        (cost - cost_state["totalCostUSD"].as_f64().unwrap()).abs() < 1e-9,
        "{cost}"
    );
    assert_eq!(parsed.diagnostics.suspected_lost_events, 0);
    assert_eq!(parsed.pending.pending_tools, 0);
    // Account attributes never reach a record.
    let text = serde_json::to_string(&parsed.events).unwrap();
    assert!(!text.contains("user.") && !text.contains("organization"));
}

#[test]
fn an_imported_session_reports_exact_requests_and_lower_bound_totals() {
    let root = temp("otel-report");
    let r = run(1);
    let raw = fixture("session.otlp.jsonl");
    let finalize = OtlpFilter {
        finalize: true,
        ..OtlpFilter::default()
    };
    let events = parse(&r, "prod", None, &raw, &finalize).unwrap().events;
    append(&root, "demo", &r, &[started(&r), linked(&r, &task(9))]).unwrap();
    append(&root, "demo", &r, &events).unwrap();
    // A replay writes nothing new.
    let again = parse(&r, "prod", None, &raw, &finalize).unwrap().events;
    assert_eq!(
        append(&root, "demo", &r, &again)
            .unwrap()
            .skipped_duplicates,
        again.len()
    );
    let summary = report(&root, &task(9));
    assert_eq!(summary.input_tokens, None);
    assert!(!summary.request_count_known);
    // What arrived is reported in full: the input of each request is its
    // three categories, and a subagent's request is a request, never a Run
    // usage summary.
    let cost_state: Value = serde_json::from_str(&fixture("cost-state.json")).unwrap();
    let total = |keys: &[&str]| -> u64 {
        cost_state["modelUsage"]
            .as_object()
            .unwrap()
            .values()
            .map(|m| keys.iter().map(|k| m[*k].as_u64().unwrap()).sum::<u64>())
            .sum()
    };
    assert_eq!(
        summary.observed_input_tokens,
        Some(total(&[
            "inputTokens",
            "cacheReadInputTokens",
            "cacheCreationInputTokens"
        ]))
    );
    assert_eq!(
        summary.observed_output_tokens,
        Some(total(&["outputTokens"]))
    );
    let requests = events
        .iter()
        .filter(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }))
        .count();
    let subagent = events
        .iter()
        .filter(|e| {
            matches!(&e.payload, EventPayload::RequestCompleted { provenance, .. }
                if provenance.scope == MetricScope::RunTree)
        })
        .count();
    assert!(subagent > 0 && subagent < requests);
    assert_eq!(summary.single_model_requests, requests);
    assert_eq!(summary.run_level_usage_summaries, 0);
    assert_eq!(
        summary.effort_distribution.values().sum::<usize>(),
        requests
    );
    assert!(
        summary
            .coverage_warnings
            .iter()
            .any(|w| w.contains("otel_delivery_unconfirmed")),
        "{:?}",
        summary.coverage_warnings
    );
    assert!(validate_data_repo(&root).unwrap().errors.is_empty());
}

#[test]
fn requests_map_usage_cost_time_and_scope() {
    let mut sub = request("S", 1_000, 1, "req_sub", 5);
    sub["attributes"]
        .as_array_mut()
        .unwrap()
        .push(json!({"key": "agent_id", "value": {"stringValue": "a1"}}));
    let raw = lines(&[request("S", 0, 0, "req_main", 7), sub]);
    let events = parsed(&raw, OtlpFilter::default()).events;
    assert_eq!(
        ids(&events),
        [
            "claude_code_otlp:req:req_main",
            "claude_code_otlp:req:req_sub"
        ]
    );
    let EventPayload::RequestCompleted {
        usage,
        cost_usd,
        cost_basis,
        started_at_ms,
        ended_at_ms,
        request_latency_ms,
        effort,
        native_message_id,
        provenance,
        status,
        ..
    } = &events[0].payload
    else {
        panic!("not a request");
    };
    assert_eq!(events[0].native_event_id.as_deref(), Some("req_main"));
    assert_eq!(*native_message_id, None);
    assert_eq!(usage.input_tokens, None);
    assert_eq!(usage.uncached_input_tokens, Some(2));
    assert_eq!(usage.cache_read_input_tokens, Some(10));
    assert_eq!(usage.cache_write_input_tokens, Some(3));
    assert_eq!(usage.output_tokens, Some(7));
    assert_eq!(*cost_usd, Some(0.5));
    assert_eq!(*cost_basis, Some(CostBasis::SdkEstimated));
    assert_eq!(
        (*started_at_ms, *ended_at_ms, *request_latency_ms),
        (Some(T - 400), Some(T), Some(400))
    );
    assert_eq!(effort.requested_effort.as_deref(), Some("medium"));
    assert_eq!(*status, RunStatus::Succeeded);
    assert_eq!(provenance.scope, MetricScope::RunSelf);
    assert!(provenance.gap_reason.is_none());
    let EventPayload::RequestCompleted { provenance, .. } = &events[1].payload else {
        panic!("not a request");
    };
    assert_eq!(provenance.scope, MetricScope::RunTree);

    // Through the report: both are requests, and the input of each is its
    // three categories (2 + 10 + 3).
    let root = temp("otel-scope-report");
    let r = run(1);
    append(&root, "demo", &r, &[started(&r), linked(&r, &task(9))]).unwrap();
    append(&root, "demo", &r, &events).unwrap();
    let summary = report(&root, &task(9));
    assert_eq!(summary.single_model_requests, 2);
    assert_eq!(summary.run_level_usage_summaries, 0);
    assert_eq!(summary.observed_input_tokens, Some(30));
    assert_eq!(summary.observed_output_tokens, Some(12));
}

#[test]
fn a_failed_request_has_unknown_usage_and_an_unidentified_one_is_counted() {
    let error = event(
        "api_error",
        "S",
        0,
        0,
        json!({"client_request_id": "c1", "request_id": "req_x", "model": "claude", "duration_ms": 900, "attempt": 11}),
    );
    let nameless = event(
        "api_request",
        "S",
        10,
        1,
        json!({"model": "claude", "input_tokens": 1}),
    );
    let client_only = event(
        "api_request",
        "S",
        20,
        2,
        json!({"client_request_id": "c2", "model": "claude", "input_tokens": 1, "output_tokens": 1, "cache_read_tokens": 0, "cache_creation_tokens": 0}),
    );
    let parsed = parsed(
        &lines(&[error, nameless, client_only]),
        OtlpFilter::default(),
    );
    assert_eq!(
        ids(&parsed.events),
        [
            "claude_code_otlp:client_req:c2",
            "claude_code_otlp:error:c1"
        ]
    );
    let EventPayload::RequestCompleted {
        status,
        provenance,
        cost_usd,
        ..
    } = &parsed.events[1].payload
    else {
        panic!();
    };
    assert_eq!(*status, RunStatus::Failed);
    assert_eq!(provenance.gap_reason.as_deref(), Some("missing_usage"));
    assert_eq!(*cost_usd, None);
    assert_eq!(parsed.diagnostics.unidentified_requests, 1);
}

#[test]
fn tools_follow_the_request_they_name_and_otherwise_stand_alone() {
    // The request at 10:00:00, its tool 2 s later; a tool without a request
    // at 10:00:01.
    let raw = lines(&[
        request("S", 0, 0, "req_r", 1),
        tool("S", 2_000, 1, "toolu_t", Some("req_r")),
        tool("S", 1_000, 2, "toolu_free", None),
    ]);
    let earlier = parsed(
        &raw,
        OtlpFilter {
            until_ms: Some(T + 1_499),
            ..OtlpFilter::default()
        },
    );
    assert_eq!(
        ids(&earlier.events),
        [
            "claude_code_otlp:req:req_r",
            "claude_code_otlp:tool:toolu_free",
            "claude_code_otlp:tool:toolu_t"
        ]
    );
    let later = parsed(
        &raw,
        OtlpFilter {
            since_ms: Some(T + 1_500),
            ..OtlpFilter::default()
        },
    );
    assert!(later.events.is_empty());
    let EventPayload::ToolCallCompleted {
        request_id,
        started_at_ms,
        ended_at_ms,
        status,
        ..
    } = &earlier.events[2].payload
    else {
        panic!();
    };
    assert_eq!(
        request_id.as_deref(),
        Some(format!("{}:claude_code_otlp:req:req_r", run(1)).as_str())
    );
    assert_eq!(
        (*started_at_ms, *ended_at_ms),
        (Some(T + 1_980), Some(T + 2_000))
    );
    assert_eq!(*status, ToolStatus::Succeeded);
    let EventPayload::ToolCallCompleted { request_id, .. } = &earlier.events[1].payload else {
        panic!();
    };
    assert_eq!(*request_id, None);
}

#[test]
fn a_tool_whose_request_is_missing_waits_and_finalize_never_publishes_it() {
    let head_cut = lines(&[tool("S", 2_000, 1, "toolu_t", Some("req_r"))]);
    let waiting = parsed(
        &head_cut,
        OtlpFilter {
            since_ms: Some(T + 1_500),
            ..OtlpFilter::default()
        },
    );
    assert!(waiting.events.is_empty());
    assert_eq!(waiting.pending.pending_tools, 1);
    let finalized = parsed(
        &head_cut,
        OtlpFilter {
            finalize: true,
            ..OtlpFilter::default()
        },
    );
    assert!(finalized.events.is_empty());
    assert_eq!(finalized.pending.pending_tools, 0);
    assert_eq!(finalized.diagnostics.orphan_tools, 1);
}

#[test]
fn decisions_publish_rejected_tools_and_finalize_accepted_ones() {
    let decision = |offset, seq, id: &str, decision: &str| {
        event(
            "tool_decision",
            "S",
            offset,
            seq,
            json!({"tool_name": "Bash", "tool_use_id": id, "decision": decision, "request_id": "req_r"}),
        )
    };
    let raw = lines(&[
        request("S", 0, 0, "req_r", 1),
        decision(10, 1, "toolu_no", "reject"),
        decision(20, 2, "toolu_wait", "accept"),
    ]);
    let growing = parsed(&raw, OtlpFilter::default());
    assert_eq!(
        ids(&growing.events),
        [
            "claude_code_otlp:req:req_r",
            "claude_code_otlp:tool:toolu_no"
        ]
    );
    assert_eq!(growing.pending.pending_tools, 1);
    let EventPayload::ToolCallCompleted {
        status,
        started_at_ms,
        ..
    } = &growing.events[1].payload
    else {
        panic!();
    };
    assert_eq!((*status, *started_at_ms), (ToolStatus::Cancelled, None));
    let ended = parsed(
        &raw,
        OtlpFilter {
            finalize: true,
            ..OtlpFilter::default()
        },
    );
    let EventPayload::ToolCallCompleted {
        status, provenance, ..
    } = &ended.events[2].payload
    else {
        panic!();
    };
    assert_eq!(*status, ToolStatus::Unknown);
    assert_eq!(
        provenance.gap_reason.as_deref(),
        Some("missing_tool_result")
    );
}

#[test]
fn sessions_are_selected_and_resent_batches_counted_once() {
    let a = request("A", 0, 0, "req_a", 1);
    let b = request("B", 10, 0, "req_b", 1);
    let raw = lines(&[a.clone(), a, b]);
    assert!(err(&raw).contains("multiple_source_anchors"));
    let only_a = parse(&run(1), "prod", Some("A"), &raw, &OtlpFilter::default()).unwrap();
    assert_eq!(ids(&only_a.events), ["claude_code_otlp:req:req_a"]);
    assert_eq!(only_a.diagnostics.suspected_lost_events, 0);
    assert!(
        parse(&run(1), "prod", Some("C"), &raw, &OtlpFilter::default())
            .unwrap_err()
            .contains("source_anchor_mismatch")
    );
    // The anchor is the transcript's.
    assert_eq!(
        only_a.events[0].source_anchor(),
        support::claude(
            &run(1),
            &message("m", 0, 1, 1).lines().replace("\"S\"", "\"A\""),
            false
        )[0]
        .source_anchor()
    );
}

#[test]
fn numbers_a_process_skips_are_only_a_hint() {
    let raw = lines(&[
        request("S", 0, 0, "req_1", 1),
        request("S", 10, 3, "req_2", 1),
        request("S", 20, 0, "req_3", 1),
    ]);
    let parsed = parsed(&raw, OtlpFilter::default());
    assert_eq!(parsed.events.len(), 3);
    assert_eq!(parsed.diagnostics.suspected_lost_events, 2);
}

#[test]
fn foreign_records_old_engines_and_conflicts_fail_before_writes() {
    let metrics = "{\"resourceMetrics\":[]}\n";
    let ok = parsed(
        &(metrics.to_owned() + &lines(&[request("S", 0, 0, "req_1", 1)])),
        OtlpFilter::default(),
    );
    assert_eq!(ok.diagnostics.skipped_signal_lines, 1);
    assert!(err("{\"type\":\"user\"}\n").contains("unsupported_claude_code_log"));
    let other_service =
        line(&[request("S", 0, 0, "req_1", 1)]).replace("\"claude-code\"", "\"other\"");
    assert!(err(&other_service).contains("unsupported_claude_code_log"));
    let old = lines(&[request("S", 0, 0, "req_1", 1)]).replace("2.1.340", "2.1.334");
    assert!(err(&old).contains("unsupported_engine_version"));
    let mut nameless = request("S", 0, 0, "req_1", 1);
    nameless["attributes"]
        .as_array_mut()
        .unwrap()
        .retain(|a| a["key"] != "app.version");
    assert!(err(&lines(&[nameless])).contains("missing_engine_version"));
    let mut sessionless = request("S", 0, 0, "req_1", 1);
    sessionless["attributes"]
        .as_array_mut()
        .unwrap()
        .retain(|a| a["key"] != "session.id");
    assert!(err(&lines(&[sessionless])).contains("missing_session_id"));
    let conflict = lines(&[
        request("S", 0, 0, "req_1", 1),
        request("S", 5, 1, "req_1", 2),
    ]);
    assert!(err(&conflict).contains("conflicting_record"));
}

#[test]
fn one_session_is_imported_through_one_source() {
    let root = temp("otel-anchor");
    let (r1, r2) = (run(1), run(2));
    append(&root, "demo", &r1, &[started(&r1), linked(&r1, &task(9))]).unwrap();
    append(&root, "demo", &r2, &[started(&r2), linked(&r2, &task(9))]).unwrap();
    append(&root, "demo", &r1, &[message("m", 0, 1, 1).request(&r1)]).unwrap();
    let otel = |run: &str| {
        parse(
            run,
            "prod",
            None,
            &lines(&[request("S", 0, 0, "req_1", 1)]),
            &OtlpFilter::default(),
        )
        .unwrap()
        .events
    };
    let elsewhere = append(&root, "demo", &r2, &otel(&r2)).unwrap_err();
    assert!(elsewhere.contains("anchor_source_conflict"), "{elsewhere}");
    let same_run = append(&root, "demo", &r1, &otel(&r1)).unwrap_err();
    assert!(same_run.contains("anchor_source_conflict"), "{same_run}");

    // Two Run files merged from different data repositories.
    let other = temp("otel-anchor-other");
    append(&other, "demo", &r2, &[started(&r2), linked(&r2, &task(9))]).unwrap();
    append(&other, "demo", &r2, &otel(&r2)).unwrap();
    std::fs::copy(run_file(&other, "demo", &r2), run_file(&root, "demo", &r2)).unwrap();
    let report = validate_data_repo(&root).unwrap();
    assert!(
        report
            .errors
            .iter()
            .any(|e| e.contains("anchor_source_conflict")),
        "{:?}",
        report.errors
    );
}
