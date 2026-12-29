//! Synthetic native inputs. The independent expected amounts below come
//! from the literal deltas, never from adding up report rows.
use super::{DEMO, Desktop, IMPORT, NEXT, TASK, evidence::PARTIAL, options};
use agent_run_tracker::{schema::EventEnvelope, store::TelemetryDb};
use serde_json::{Value, json};
use std::fs;

const META: &str = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"PRIVATE-session"}}"#;
const KNOWN: &str = r#"{"ordinal":1,"timestamp_ms":100,"type":"token_usage_record","payload":{"response_id":"r","model":"gpt-6-astra","usage":{"input_tokens":11,"output_tokens":3,"cached_input_tokens":0,"cache_write_input_tokens":0}}}"#;
const CALL: &str = r#"{"ordinal":2,"timestamp_ms":200,"type":"response_item","payload":{"type":"function_call","call_id":"PRIVATE-a","name":"read_file"}}"#;
const TEXT: &str = r#"{"ordinal":3,"timestamp_ms":300,"type":"response_item","payload":{"type":"function_call_output","call_id":"PRIVATE-a","output":"PRIVATE-succeeded"}}"#;
const MARKER: &str = r#"{"ordinal":4,"timestamp_ms":400,"type":"compacted","payload":{"compaction_response_id":"compact"}}"#;
const RESULT: &str = r#"{"ordinal":5,"timestamp_ms":500,"type":"response_item","payload":{"type":"function_call_output","call_id":"PRIVATE-a","success":true}}"#;
const LATE: &str = r#"{"ordinal":6,"timestamp_ms":600,"type":"token_usage_record","payload":{"response_id":"compact","model":"gpt-6-astra","usage":{"input_tokens":5,"output_tokens":2}}}"#;

fn compare(t: &Desktop, items: &[&str]) -> Value {
    let members = items
        .iter()
        .map(|id| {
            json!({
                "task_id":id, "group":"A", "entry_ms":1, "outcome":"unknown", "first":"unknown"
            })
        })
        .collect::<Vec<_>>();
    let cohort = json!({"schema_version":1,
        "scope":{"dataset":"demo","study":"metrics","snapshot":"toy","task_family":"fix",
            "difficulty":"M","clock":"utc","start_ms":1,"end_exclusive_ms":100,"cutoff_ms":4102444800000_i64},
        "groups":[{"id":"A","token_basis":"tokens-v1","acceptance_rule":"suite-v1","strategy":[{"role":"implementation"}]}],
        "members":members
    });
    fs::write(t.root.join("metrics.json"), cohort.to_string()).unwrap();
    t.json(&["report", "compare", "--cohort", "metrics.json"])["all"]["included"].take()
}

fn reports(t: &Desktop, items: &[&str]) -> Value {
    let task = t.json(TASK);
    let run = &task["runs"][0];
    let id = run["run_id"].as_str().unwrap();
    let rows = t.json(&["report", "runs", DEMO, "--run", id]);
    let breakdown = t.json(&["report", "breakdown", DEMO, "--by", "all"]);
    let doctor = t.json(&["report", "doctor"]);
    let comparison = compare(t, items);
    let metrics = &task["metric_coverage"];
    assert!(metrics.is_object());
    for view in [&rows["runs"][0], &breakdown, &doctor, &comparison] {
        assert_eq!(&view["metric_coverage"], metrics);
    }
    assert_eq!(rows["runs"][0]["end_declaration"], run["end_declaration"]);
    assert_eq!(rows["runs"][0]["gap_reason"], run["gap_reason"]);
    if let Some(reasons) = run["gap_reason"].as_str() {
        assert_eq!(doctor["completeness_gaps"][0]["gap_reason"], reasons);
        let codes = reasons
            .split(',')
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(codes.len(), reasons.split(',').count());
        for code in codes {
            assert!(
                breakdown["warnings"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(code))
            );
        }
    }
    for item in items {
        assert_eq!(
            t.json(&["report", "task", item])["metric_coverage"],
            *metrics
        );
    }
    assert_eq!(comparison["runs"], 1);
    assert_eq!(task["total_tokens"], comparison["tokens"]);
    assert_eq!(task["total_tokens"], breakdown["tokens"]);
    assert_eq!(t.rebuilt(), task);
    task
}

fn replay(t: &Desktop, run: &str, src: &str, start: &str, end: &str) {
    t.write(src);
    let cmd = options(
        IMPORT,
        &["--run", run, "--from-ordinal", start, "--to-ordinal", end],
    );
    assert!(t.json(&cmd)["events_written"].as_u64().unwrap() > 0);
    let saved = fs::read(&t.run).unwrap();
    assert_eq!(t.json(&cmd)["events_written"], 0);
    assert_eq!(fs::read(&t.run).unwrap(), saved);
}

#[test]
fn only_the_matching_gap_is_discharged_and_links_do_not_multiply_work() {
    let t = Desktop::new();
    t.json(&["run", "link-task", "--task", NEXT]);
    let mut src = [META, KNOWN, CALL, TEXT, MARKER].join("\n");
    t.write(&src);
    t.json(&options(IMPORT, &["--to-ordinal", "4"]));
    let terminal = t.json(PARTIAL);
    assert_eq!(terminal["tool_gaps"], json!({"unknown_tool_status":1}));
    let id = end_id(&t.events()).to_owned();
    for (lang, label, original) in [
        ("en", "Metrics", "Original end"),
        ("zh-CN", "指标完整度", "原始收尾"),
    ] {
        let out = super::run_art(
            &t.root,
            &t.root.join("config.json"),
            &[
                "--data-repo",
                "data",
                "--repo",
                "demo",
                "--lang",
                lang,
                "report",
                "runs",
                DEMO,
                "--run",
                &id,
                "--pretty",
            ],
        );
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            text.contains(label)
                && text.contains(original)
                && text.contains("unknown_tool_status=1"),
            "{text}"
        );
        assert!(!text.contains("PRIVATE"));
    }
    let original = fs::read_to_string(&t.run).unwrap();
    assert!(!original.contains("PRIVATE"));
    let end = t.events().pop().unwrap();
    assert_eq!(end["tool_gaps"][0]["state"], "unknown");
    let items = &[DEMO, NEXT];
    let a = reports(&t, items);
    let id = a["runs"][0]["run_id"].as_str().unwrap();
    let m = &a["metric_coverage"];
    assert_eq!(m["total_tokens"]["state"], "lower_bound");
    assert_eq!(m["total_tokens"]["value"], 14);
    assert_eq!(
        m["total_tokens"]["reasons"],
        json!({"missing_compaction_response":1})
    );
    assert_eq!(m["tool_results"]["state"], "unknown");
    assert_eq!(m["tool_active_time_ms"]["state"], "unknown");
    assert!(m["tool_active_time_ms"].get("value").is_none());
    src.push_str(&format!("\n{RESULT}"));
    replay(&t, id, &src, "0", "4");
    let b = reports(&t, items);
    let run = &b["runs"][0];
    assert_eq!(
        run["gap_reason"],
        "missing_compaction_response,missing_request_latency"
    );
    assert_eq!(
        run["end_declaration"]["ended_at_ms"],
        terminal["ended_at_ms"]
    );
    assert_eq!(
        run["end_declaration"]["gap_reason"],
        "unresolved_tool_results"
    );
    assert_eq!(b["metric_coverage"]["total_tokens"], m["total_tokens"]);
    assert_eq!(b["metric_coverage"]["tool_results"]["value"], 1);
    assert_eq!(b["metric_coverage"]["tool_active_time_ms"]["value"], 300);
    src.push_str(&format!("\n{LATE}"));
    replay(&t, id, &src, "0", "4");
    let c = reports(&t, items);
    assert_eq!(c["runs"][0]["gap_reason"], "missing_request_latency");
    assert_eq!(c["metric_coverage"]["total_tokens"]["state"], "exact");
    assert_eq!(
        c["total_tokens"], 14,
        "resolving the marker does not own the outside response"
    );
    replay(&t, id, &src, "6", "6");
    let d = reports(&t, items);
    assert_eq!(d["total_tokens"], 21);
    assert_eq!(d["metric_coverage"]["requests"]["value"], 2);
    assert_eq!(
        d["metric_coverage"]["requests_with_latency"]["reasons"]["missing_request_latency"],
        2
    );
    assert_eq!(d["runs"][0]["end_declaration"], run["end_declaration"]);
    assert!(fs::read_to_string(&t.run).unwrap().starts_with(&original));
    // Force the reader to rely on the public events alone.
    fs::remove_file(t.root.join("private.jsonl")).unwrap();
    t.json(&["sync", "rebuild"]);
    assert_eq!(reports(&t, items), d);

    // Settling the original attempt cannot change the identity of its end.
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&t.root.join("data/data/v1/repos/demo"))
        .unwrap();
    let end = serde_json::from_value::<EventEnvelope>(end).unwrap();
    assert_eq!(db.ingest_events(&[end]).unwrap(), 0);
    assert_eq!(
        serde_json::to_value(db.task_summary(DEMO).unwrap()).unwrap(),
        d
    );
}

#[test]
fn each_pending_attempt_needs_its_own_result() {
    let t = Desktop::new();
    let second = CALL
        .replace("PRIVATE-a", "PRIVATE-b")
        .replace("\"ordinal\":2", "\"ordinal\":3")
        .replace("\"timestamp_ms\":200", "\"timestamp_ms\":300");
    let mut src = [META, KNOWN, CALL, &second].join("\n");
    t.write(&src);
    t.json(IMPORT);
    let terminal = t.json(PARTIAL);
    assert_eq!(terminal["tool_gaps"], json!({"pending_tool_result":2}));
    let before = reports(&t, &[DEMO]);
    let id = before["runs"][0]["run_id"].as_str().unwrap();
    let original = &before["runs"][0]["end_declaration"];
    assert_eq!(
        before["metric_coverage"]["tool_results"]["reasons"],
        terminal["tool_gaps"]
    );
    src.push_str(&format!("\n{RESULT}"));
    replay(&t, id, &src, "0", "3");
    let middle = reports(&t, &[DEMO]);
    let tools = &middle["metric_coverage"]["tool_results"];
    assert_eq!(tools["state"], "lower_bound");
    assert_eq!(tools["value"], 1);
    assert_eq!(tools["reasons"], json!({"pending_tool_result":1}));
    assert!(
        middle["runs"][0]["gap_reason"]
            .as_str()
            .unwrap()
            .contains("unresolved_tool_results")
    );
    assert_eq!(middle["runs"][0]["end_declaration"], *original);
    let done = RESULT
        .replace("PRIVATE-a", "PRIVATE-b")
        .replace("\"ordinal\":5", "\"ordinal\":6")
        .replace("\"timestamp_ms\":500", "\"timestamp_ms\":600")
        .replace("\"success\":true", "\"success\":false");
    replay(&t, id, &format!("{src}\n{done}"), "0", "3");
    let after = reports(&t, &[DEMO]);
    let m = &after["metric_coverage"];
    assert_eq!(m["tool_results"]["state"], "exact");
    assert_eq!(m["tool_results"]["value"], 2);
    assert_eq!(m["tool_active_time_ms"]["value"], 400);
    assert_eq!(m["tool_cumulative_time_ms"]["value"], 600);
    assert_eq!(after["total_tokens"], 14);
    assert_eq!(after["runs"][0]["end_declaration"], *original);
    assert_eq!(after["runs"][0]["gap_reason"], "missing_request_latency");
}

fn rewrite(t: &Desktop, events: &[Value]) {
    let contents = events.iter().map(|e| format!("{e}\n")).collect::<String>();
    fs::write(&t.run, contents).unwrap();
}

#[test]
fn old_unscoped_ends_remain_partial_even_after_a_tool_result() {
    for reason in ["missing_response_records", "unresolved_tool_results"] {
        let t = Desktop::new();
        let src = [META, KNOWN, CALL, TEXT].join("\n");
        t.write(&src);
        t.json(IMPORT);
        t.json(PARTIAL);
        // Construct an older v3 input before any reads. Only this local
        // synthetic fixture is edited. No new proof can be inferred from it.
        let mut events = t.events();
        let end = events.last_mut().unwrap();
        end.as_object_mut().unwrap().remove("tool_gaps");
        end["provenance"]["gap_reason"] = json!(reason);
        rewrite(&t, &events);
        let id = end_id(&events);
        replay(&t, id, &format!("{src}\n{RESULT}"), "0", "3");
        let after = reports(&t, &[DEMO]);
        assert_eq!(after["complete_runs"], 0);
        assert_eq!(
            after["runs"][0]["gap_reason"],
            format!("{reason},missing_request_latency")
        );
        assert_eq!(after["outcomes"]["tools"]["confirmed"], 1);
        let m = &after["metric_coverage"];
        assert_eq!(m["total_tokens"]["value"], 14);
        if reason == "missing_response_records" {
            assert!(after["total_tokens"].is_null());
            assert_eq!(m["total_tokens"]["state"], "lower_bound");
            assert_eq!(m["tool_results"]["state"], "exact");
        } else {
            assert_eq!(after["total_tokens"], 14);
            assert_eq!(m["tool_results"]["reasons"]["unscoped_tool_gap"], 1);
        }
    }
}

fn end_id(events: &[Value]) -> &str {
    events[0]["run_id"].as_str().unwrap()
}

#[test]
fn snapshots_need_exact_same_run_attempts_and_states() {
    let t = Desktop::new();
    t.write(&[META, KNOWN, CALL, TEXT].join("\n"));
    t.json(IMPORT);
    t.json(PARTIAL);
    let events = t.events();
    for change in ["state", "attempt", "duplicate", "body", "declaration"] {
        let mut bad = events.clone();
        let end = bad.last_mut().unwrap();
        match change {
            "state" => end["tool_gaps"][0]["state"] = json!("pending"),
            "attempt" => {
                end["tool_gaps"][0]["attempt"] = json!(
                    agent_run_tracker::identity::PublicAnchor::derive("test", "another")
                )
            }
            "duplicate" => {
                let gap = end["tool_gaps"][0].clone();
                end["tool_gaps"].as_array_mut().unwrap().push(gap);
            }
            "body" => end["tool_gaps"][0]["output"] = json!("PRIVATE-BODY"),
            _ => end["provenance"]["gap_reason"] = json!("missing_response_records"),
        }
        rewrite(&t, &bad);
        let report = agent_run_tracker::validate::validate_data_repo(&t.root.join("data")).unwrap();
        assert!(!report.errors.is_empty(), "{change}");
        let mut db = TelemetryDb::open_in_memory().unwrap();
        assert!(
            db.load_repo_dir(&t.root.join("data/data/v1/repos/demo"))
                .is_err(),
            "{change}"
        );
        if change == "body" {
            continue;
        }
        let mut ordered = bad
            .iter()
            .map(|e| serde_json::from_value::<EventEnvelope>(e.clone()).unwrap())
            .collect::<Vec<_>>();
        let mut db = TelemetryDb::open_in_memory().unwrap();
        assert!(db.ingest_events(&ordered).is_err(), "{change}");
        assert_eq!(db.task_summary(DEMO).unwrap().total_runs, 0);
        let end = ordered.pop().unwrap();
        db.ingest_events(&ordered).unwrap();
        assert!(db.ingest_events(&[end]).is_err(), "{change}");
        assert!(
            db.task_summary(DEMO).unwrap().runs[0]
                .end_declaration
                .is_none()
        );
    }
}

#[test]
fn measured_zero_survives_missing_request_latency_and_model_identity() {
    let t = Desktop::new();
    let mut zero = serde_json::from_str::<Value>(KNOWN).unwrap();
    zero["payload"].as_object_mut().unwrap().remove("model");
    zero["payload"]["usage"]["input_tokens"] = json!(0);
    zero["payload"]["usage"]["output_tokens"] = json!(0);
    let done = RESULT.replace("\"timestamp_ms\":500", "\"timestamp_ms\":200");
    t.write(&[META, &zero.to_string(), CALL, &done].join("\n"));
    t.json(IMPORT);
    t.json(&[
        "run",
        "end",
        "--status",
        "failed",
        "--known-wait-ms",
        "0",
        "--completeness",
        "partial",
        "--gap-reason",
        "missing_request_latency",
    ]);
    let r = reports(&t, &[DEMO]);
    let m = &r["metric_coverage"];
    for key in [
        "total_tokens",
        "cache_read_input_tokens",
        "reported_wait_ms",
        "tool_cumulative_time_ms",
        "tool_active_time_ms",
    ] {
        assert_eq!(m[key]["state"], "exact", "{key} {}", m[key]);
        assert_eq!(m[key]["value"], 0);
    }
    assert_eq!(m["requests"]["state"], "lower_bound");
    assert_eq!(
        m["requests_with_latency"]["reasons"]["missing_request_latency"],
        1
    );
    assert_eq!(m["request_latency_sum_ms"]["state"], "unknown");
    assert!(m["request_latency_sum_ms"].get("value").is_none());
    assert_eq!(m["provider_model"]["state"], "not_applicable");
    assert_eq!(m["model"]["state"], "unknown");
    let q = &compare(&t, &[DEMO])["model_quality"];
    assert_eq!(q["unattributed_requests"], 1);
    assert_eq!(q["excluded"], json!({"missing_model":1}));
    assert_eq!(r["failed_or_cancelled_runs"], 1);
}

#[test]
fn initial_gap_is_independent_of_tool_updates_before_end() {
    let t = Desktop::new();
    t.write(&[META, KNOWN].join("\n"));
    t.json(IMPORT);
    let mut events = t.events();
    let start = &mut events[0]["provenance"];
    start["completeness"] = json!("partial");
    start["gap_reason"] = json!("missing_compaction_response");
    rewrite(&t, &events);
    let before = t.rebuilt();
    let m = &before["metric_coverage"]["total_tokens"];
    assert_eq!(m["state"], "lower_bound");
    assert_eq!(m["value"], 14);
    assert_eq!(m["reasons"], json!({"missing_compaction_response":1}));
    t.write(&[META, KNOWN, CALL, RESULT].join("\n"));
    t.json(IMPORT);
    let after = t.rebuilt();
    assert_eq!(after["metric_coverage"]["total_tokens"], *m);
    assert_eq!(after["metric_coverage"]["tool_results"]["value"], 1);
}

#[test]
fn missing_desktop_output_is_distinct_from_an_unknown_exit() {
    let t = Desktop::new();
    let second = CALL
        .replace("PRIVATE-a", "PRIVATE-b")
        .replace("\"ordinal\":2", "\"ordinal\":3");
    let mut src = [META, KNOWN, CALL, &second].join("\n");
    t.write(&src);
    t.json(&options(IMPORT, &["--finalize"]));
    t.json(PARTIAL);
    let id = end_id(&t.events()).to_owned();
    for missing in (0..=2).rev() {
        if missing != 2 {
            let text = TEXT
                .replace("\"ordinal\":3", &format!("\"ordinal\":{}", 5 - missing))
                .replace(
                    "PRIVATE-a",
                    if missing == 1 {
                        "PRIVATE-a"
                    } else {
                        "PRIVATE-b"
                    },
                );
            src.push_str(&format!("\n{text}"));
            t.write(&src);
            let cmd = options(IMPORT, &["--run", &id, "--to-ordinal", "3", "--finalize"]);
            assert_eq!(t.json(&cmd)["events_written"], 1);
            assert_eq!(t.json(&cmd)["events_written"], 0);
        }
        let task = reports(&t, &[DEMO]);
        let tools = &task["metric_coverage"]["tool_results"];
        assert_eq!(tools["reasons"]["unknown_tool_status"], 2);
        assert_eq!(
            tools["reasons"]["missing_tool_result"]
                .as_u64()
                .unwrap_or(0),
            missing
        );
        assert_eq!(tools["state"], "unknown");
        assert_eq!(task["total_tokens"], 14);
    }
}

#[test]
fn a_scoped_end_is_checked_at_its_file_position() {
    let t = Desktop::new();
    let src = [META, KNOWN, CALL].join("\n");
    t.write(&src);
    t.json(IMPORT);
    t.json(PARTIAL);
    let id = end_id(&t.events()).to_owned();
    replay(&t, &id, &format!("{src}\n{RESULT}"), "0", "2");
    let mut events = t.events();
    let result = events.pop().unwrap();
    assert_eq!(result["event_type"], "tool_call_completed");
    events.insert(events.len() - 1, result);
    rewrite(&t, &events);
    let data = t.root.join("data");
    assert!(
        !agent_run_tracker::validate::validate_data_repo(&data)
            .unwrap()
            .errors
            .is_empty()
    );
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let err = db
        .load_repo_dir(&data.join("data/v1/repos/demo"))
        .unwrap_err();
    assert!(err.contains("invalid_tool_gap_snapshot"), "{err}");
}

#[test]
fn a_supplement_alone_cannot_witness_a_scoped_end() {
    let t = Desktop::new();
    t.write(&[META, KNOWN, CALL].join("\n"));
    t.json(IMPORT);
    t.write(&[META, KNOWN, CALL, TEXT].join("\n"));
    t.json(IMPORT);
    t.json(PARTIAL);
    let mut events = t.events();
    let first = events
        .iter()
        .position(|e| e["event_type"] == "tool_call_completed")
        .unwrap();
    assert_eq!(events[first]["status"], "pending");
    let call = events.remove(first);
    events.push(call);
    rewrite(&t, &events);
    let data = t.root.join("data");
    let errors = agent_run_tracker::validate::validate_data_repo(&data)
        .unwrap()
        .errors;
    assert!(
        format!("{errors:?}").contains("invalid_tool_gap_snapshot"),
        "{errors:?}"
    );
}

#[test]
fn an_uncovered_run_with_only_tools_limits_all_report_totals() {
    let mut t = Desktop::new();
    let priced = KNOWN
        .replace(r#""input_tokens":11"#, r#""input_tokens":0"#)
        .replace(r#""timestamp_ms":100"#, r#""timestamp_ms":1797900000000"#);
    t.write(&[META, &priced].join("\n"));
    t.json(IMPORT);
    t.json(&["run", "end", "--status", "succeeded"]);
    let initial = t.json(TASK);
    assert_eq!(initial["total_tokens"], 3);
    assert_eq!(initial["estimated_cost_usd"], 0.00015);

    t.start_run();
    t.write(
        &[
            &META.replace("PRIVATE-session", "PRIVATE-tools"),
            CALL,
            RESULT,
        ]
        .join("\n"),
    );
    t.json(IMPORT);
    t.json(&["run", "end", "--status", "failed"]);
    let task = t.json(TASK);
    assert_eq!(t.rebuilt(), task);
    let b = t.json(&["report", "breakdown", DEMO, "--by", "all"]);
    let comparison = compare(&t, &[DEMO]);
    let doctor = t.json(&["report", "doctor"]);
    for view in [&task, &b, &comparison, &doctor] {
        let m = &view["metric_coverage"];
        assert_eq!(m["total_tokens"]["state"], "lower_bound");
        assert_eq!(m["total_tokens"]["value"], 3);
        assert_eq!(m["estimated_cost_usd"]["state"], "lower_bound");
        assert_eq!(m["estimated_cost_usd"]["value"], 0.00015);
        assert_eq!(m["total_tokens"]["reasons"]["unmeasured_run"], 1);
    }
    assert!(task["total_tokens"].is_null());
    assert!(task["input_tokens"].is_null());
    assert_eq!(task["observed_input_tokens"], 0);
    assert_eq!(task["observed_output_tokens"], 3);
    assert_eq!(task["uncertain_coverage"], true);
    for view in [&task, &b, &comparison] {
        assert!(view["estimated_cost_usd"].is_null());
        assert_eq!(view["observed_estimated_cost_usd"], 0.00015);
        if let Some(by_basis) = view["cost_by_basis"].as_object() {
            for amount in by_basis.values() {
                assert!(amount["estimated_cost_usd"].is_null());
                assert_eq!(amount["observed_estimated_cost_usd"], 0.00015);
            }
        }
    }
    for view in [&b, &comparison] {
        assert!(view["tokens"].is_null());
        assert_eq!(view["observed_tokens"], 3);
    }
    let role = &b["by"]["role"];
    assert!(role["attributed_tokens"].is_null());
    assert_eq!(role["observed_attributed_tokens"], 3);
    assert_eq!(role["reason"], "incomplete_evidence");
    for axis in ["role", "harness"] {
        let together = &b["by"][axis]["groups"][0];
        assert_eq!(together["runs"], 2);
        assert!(together["tokens"].is_null());
        assert_eq!(together["observed_tokens"], 3);
        assert!(together["estimated_cost_usd"].is_null());
        assert_eq!(together["observed_estimated_cost_usd"], 0.00015);
    }
    // The status axis separates the measured Run from the empty one.
    let succeeded = b["by"]["status"]["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == "succeeded")
        .unwrap();
    assert_eq!(succeeded["tokens"], 3);
    assert_eq!(succeeded["estimated_cost_usd"], 0.00015);
}

#[test]
fn missing_work_item_limits_comparison_times_without_losing_zero() {
    let t = Desktop::new();
    t.write(&[META, KNOWN, CALL, RESULT].join("\n"));
    t.json(IMPORT);
    t.json(&[
        "run",
        "end",
        "--status",
        "succeeded",
        "--known-wait-ms",
        "0",
    ]);
    let full = compare(&t, &[DEMO]);
    let partial = compare(&t, &[DEMO, NEXT]);
    for field in [
        "reported_wall_ms",
        "reported_wait_ms",
        "tool_active_time_ms",
        "tool_cumulative_time_ms",
    ] {
        let exact = &full["metric_coverage"][field];
        assert_eq!(exact["state"], "exact", "{field}");
        let lower = &partial["metric_coverage"][field];
        assert_eq!(lower["state"], "lower_bound", "{field}");
        assert_eq!(lower["value"], exact["value"]);
        assert_eq!(lower["reasons"]["incomplete_selection"], 1);
    }
    assert_eq!(partial["metric_coverage"]["reported_wait_ms"]["value"], 0);
    assert_eq!(partial["metric_coverage"]["tool_results"]["measured"], 1);
}

fn compaction_markers() -> String {
    let mut lines = vec![META.to_owned(), KNOWN.to_owned()];
    // A appears twice. The last marker is outside the admitted range.
    for id in ["PRIVATE-A", "PRIVATE-B", "PRIVATE-A", "PRIVATE-outside"] {
        lines.push(
            json!({"ordinal":lines.len(), "type":"compacted",
            "payload":{"compaction_response_id":id}})
            .to_string(),
        );
    }
    lines.join("\n")
}

#[test]
fn direct_compaction_gaps_follow_distinct_responses_across_revisions() {
    let t = Desktop::new();
    let mut src = compaction_markers();
    let id = end_id(&t.events()).to_owned();
    replay(&t, &id, &src, "0", "4");
    t.json(&["run", "end", "--status", "succeeded"]);
    let mut previous = Vec::new();
    for missing in (0..=2).rev() {
        if missing < 2 {
            let mut response: Value = serde_json::from_str(LATE).unwrap();
            response["ordinal"] = json!(7 - missing);
            response["payload"]["response_id"] = json!(if missing == 1 {
                "PRIVATE-A"
            } else {
                "PRIVATE-B"
            });
            src.push_str(&format!("\n{response}"));
            // The selected ordinals and the selected usage never change.
            replay(&t, &id, &src, "0", "4");
        }
        t.json(&["sync", "rebuild"]);
        let report = reports(&t, &[DEMO]);
        let metrics = &report["metric_coverage"];
        for field in ["requests", "total_tokens", "estimated_cost_usd"] {
            assert_eq!(
                metrics[field]["reasons"].get("missing_compaction_response"),
                (missing > 0).then(|| json!(missing)).as_ref(),
                "{field}"
            );
        }
        assert_eq!(metrics["total_tokens"]["value"], 14);
        assert_eq!(
            metrics["total_tokens"]["state"],
            if missing == 0 { "exact" } else { "lower_bound" }
        );
        assert_eq!(metrics["requests"]["value"], 1);
        let rows = t.events();
        let revisions: Vec<_> = rows
            .iter()
            .filter(|e| e["event_type"] == "desktop_usage")
            .collect();
        assert_eq!(revisions.len(), 3 - missing);
        let current = revisions.last().unwrap();
        let ids = current["missing_compaction_responses"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        assert_eq!(ids.len(), missing);
        if missing == 1 {
            assert!(previous.contains(&ids[0]));
        }
        if missing == 0 {
            assert!(current.get("missing_compaction_responses").is_none());
        }
        previous = ids;
        assert!(!fs::read_to_string(&t.run).unwrap().contains("PRIVATE-"));

        let mut reversed = as_events(&rows);
        reversed.reverse();
        let mut db = TelemetryDb::open_in_memory().unwrap();
        assert_eq!(db.ingest_events(&reversed).unwrap(), reversed.len());
        assert_eq!(
            serde_json::to_value(db.task_summary(DEMO).unwrap()).unwrap(),
            report
        );
    }
}

#[test]
fn losing_a_marker_is_not_evidence_of_its_response() {
    let t = Desktop::new();
    let src = compaction_markers();
    let id = end_id(&t.events()).to_owned();
    replay(&t, &id, &src, "0", "4");
    let saved = fs::read(&t.run).unwrap();
    let cmd = options(
        IMPORT,
        &["--run", &id, "--from-ordinal", "0", "--to-ordinal", "4"],
    );
    // A longer file with an unrelated receipt cannot drop or replace B.
    for replacement in ["", "PRIVATE-different"] {
        t.write(&format!(
            "{}\n{LATE}",
            src.replace("PRIVATE-B", replacement)
        ));
        let result = t.command(&cmd);
        assert!(!result.status.success());
        let error = String::from_utf8_lossy(&result.stderr);
        assert!(error.contains("ambiguous_usage_overlap"), "{error}");
        assert!(!error.contains("PRIVATE-"));
        assert_eq!(fs::read(&t.run).unwrap(), saved);
    }
    // The same receipt alongside the original prefix changes nothing.
    t.write(&format!("{src}\n{LATE}"));
    assert_eq!(t.json(&cmd)["events_written"], 0);
    assert_eq!(fs::read(&t.run).unwrap(), saved);
    let receipt = LATE.replace("compact", "PRIVATE-B");
    replay(&t, &id, &format!("{src}\n{receipt}"), "0", "4");
    let after = t.rebuilt();
    assert_eq!(
        after["metric_coverage"]["requests"]["reasons"]["missing_compaction_response"],
        1
    );
    assert_eq!(
        after["metric_coverage"]["total_tokens"]["state"],
        "lower_bound"
    );
}

#[test]
fn compaction_evidence_requires_an_ordered_set_of_opaque_ids_and_its_reason() {
    let t = Desktop::new();
    t.write(&compaction_markers());
    t.json(&options(IMPORT, &["--to-ordinal", "4"]));
    let events = t.events();
    let key = "missing_compaction_responses";
    for case in [
        "raw",
        "duplicate",
        "reversed",
        "omitted",
        "reason",
        "complete",
    ] {
        let mut bad = events.clone();
        let row = bad
            .iter_mut()
            .find(|e| e["event_type"] == "desktop_usage")
            .unwrap();
        match case {
            "raw" => row[key][0] = json!("PRIVATE-A"),
            "duplicate" => row[key][0] = row[key][1].clone(),
            "reversed" => row[key].as_array_mut().unwrap().reverse(),
            "omitted" => {
                row.as_object_mut().unwrap().remove(key);
            }
            "reason" => row["provenance"]["gap_reason"] = json!("missing_response_records"),
            _ => row["provenance"]["completeness"] = json!("complete"),
        }
        if case == "raw" {
            assert!(agent_run_tracker::redaction::check_raw_public_event_json(row).is_err());
            assert!(serde_json::from_value::<EventEnvelope>(row.clone()).is_err());
        } else {
            let mut db = TelemetryDb::open_in_memory().unwrap();
            let err = db.ingest_events(&as_events(&bad)).unwrap_err();
            assert!(err.contains("invalid_desktop_usage"), "{case}: {err}");
            assert_eq!(db.task_summary(DEMO).unwrap().total_runs, 0);
        }
        rewrite(&t, &bad);
        let report = agent_run_tracker::validate::validate_data_repo(&t.root.join("data")).unwrap();
        assert!(!report.errors.is_empty(), "{case}");
        let mut db = TelemetryDb::open_in_memory().unwrap();
        assert!(
            db.load_repo_dir(&t.root.join("data/data/v1/repos/demo"))
                .is_err(),
            "{case}"
        );
    }
}

#[test]
fn a_legacy_compaction_gap_is_unenumerated_until_the_original_range_is_read() {
    let t = Desktop::new();
    let src = compaction_markers();
    t.write(&src);
    t.json(&options(IMPORT, &["--to-ordinal", "4"]));
    t.json(&["run", "end", "--status", "succeeded"]);
    let mut events = t.events();
    as_legacy_usage(&mut events);
    rewrite(&t, &events);
    let before = fs::read(&t.run).unwrap();
    let legacy = t.rebuilt();
    assert_eq!(
        legacy["metric_coverage"]["requests"]["reasons"]["missing_compaction_response"],
        1
    );
    assert!(legacy["total_tokens"].is_null());
    assert_eq!(fs::read(&t.run).unwrap(), before);
    // A newly selected, unrelated marker cannot stand in for the old range.
    t.write(&src.replace("PRIVATE-A", "").replace("PRIVATE-B", ""));
    let lost = t.command(&options(
        IMPORT,
        &[
            "--run",
            end_id(&events),
            "--from-ordinal",
            "5",
            "--to-ordinal",
            "5",
        ],
    ));
    assert!(!lost.status.success());
    assert!(String::from_utf8_lossy(&lost.stderr).contains("ambiguous_usage_overlap"));
    assert_eq!(fs::read(&t.run).unwrap(), before);
    replay(&t, end_id(&events), &src, "0", "4");
    assert!(fs::read(&t.run).unwrap().starts_with(&before));
    assert_eq!(
        t.rebuilt()["metric_coverage"]["requests"]["reasons"]["missing_compaction_response"],
        2
    );
}

fn as_events(rows: &[Value]) -> Vec<EventEnvelope> {
    rows.iter()
        .map(|e| serde_json::from_value(e.clone()).unwrap())
        .collect()
}

#[test]
fn conflicting_scoped_ends_roll_back_in_either_order_and_after_reopen() {
    use agent_run_tracker::outcomes::ToolProgress;
    let t = Desktop::new();
    let mut src = [META, KNOWN, CALL].join("\n");
    t.write(&src);
    t.json(IMPORT);
    let mut one = t.events();
    let second = CALL
        .replace("PRIVATE-a", "PRIVATE-b")
        .replace("\"ordinal\":2", "\"ordinal\":3");
    src.push_str(&format!("\n{second}"));
    t.write(&src);
    t.json(IMPORT);
    t.json(PARTIAL);
    let both = t.events();
    let mut end = both.last().unwrap().clone();
    assert_eq!(end["tool_gaps"].as_array().unwrap().len(), 2);
    let mut progress = ToolProgress::default();
    for event in as_events(&one) {
        progress.observe(&event);
    }
    end["tool_gaps"] = json!(progress.gaps());
    assert_eq!(end["tool_gaps"].as_array().unwrap().len(), 1);
    one.push(end);
    let mut reason = one.clone();
    reason.last_mut().unwrap()["provenance"]["gap_reason"] =
        json!("unresolved_tool_results,missing_response_records");
    let mut status = one.clone();
    status.last_mut().unwrap()["status"] = json!("failed");
    let mut legacy = one.clone();
    legacy
        .last_mut()
        .unwrap()
        .as_object_mut()
        .unwrap()
        .remove("tool_gaps");
    check_conflicting_replays(
        &t,
        "conflicting_run_end",
        &[
            ("change reason", &one, &reason),
            ("restore reason", &reason, &one),
            ("add gap", &one, &both),
            ("drop gap", &both, &one),
            ("change status", &one, &status),
            ("restore status", &status, &one),
            ("drop scope", &one, &legacy),
            ("add scope", &legacy, &one),
        ],
    );
}

fn check_conflicting_replays(t: &Desktop, error: &str, cases: &[(&str, &[Value], &[Value])]) {
    let other = Desktop::new();
    let unrelated = as_events(&other.events());
    let mut db_number = 0;
    for &(case, first, second) in cases {
        // Every alternative is valid in isolation, including at its file position.
        rewrite(t, first);
        let expected = t.rebuilt();
        let first = as_events(first);
        let second = as_events(second);
        assert_eq!(
            first.last().unwrap().ingest_event_id,
            second.last().unwrap().ingest_event_id
        );
        assert_ne!(first.last(), second.last(), "{case}");
        for mode in ["one batch", "reopen", "rebuild"] {
            db_number += 1;
            let path = t.root.join(format!("conflict-{db_number}.db"));
            let mut db = TelemetryDb::open(&path).unwrap();
            let mut batch = Vec::new();
            match mode {
                "one batch" => batch.extend_from_slice(&first),
                "reopen" => {
                    assert_eq!(db.ingest_events(&first).unwrap(), first.len());
                    drop(db);
                    db = TelemetryDb::open(&path).unwrap();
                }
                _ => {
                    let loaded = db
                        .load_repo_dir(&t.root.join("data/data/v1/repos/demo"))
                        .unwrap();
                    assert_eq!(loaded, first.len(), "{case}");
                }
            }
            let before = db.task_summary(DEMO).unwrap();
            batch.extend_from_slice(&unrelated);
            batch.extend_from_slice(&second);
            assert_eq!(
                db.ingest_events(&batch),
                Err(error.into()),
                "{case}, {mode}"
            );
            assert_eq!(db.task_summary(DEMO).unwrap(), before);
            let retry = db.ingest_events(&first).unwrap();
            assert_eq!(retry, if mode == "one batch" { first.len() } else { 0 });
            assert_eq!(db.ingest_events(&first).unwrap(), 0);
            assert_eq!(
                serde_json::to_value(db.task_summary(DEMO).unwrap()).unwrap(),
                expected
            );
            assert_eq!(db.ingest_events(&unrelated).unwrap(), unrelated.len());
        }
    }
}

fn as_legacy_usage(events: &mut [Value]) {
    for row in events
        .iter_mut()
        .filter(|e| e["event_type"] == "desktop_usage")
    {
        row.as_object_mut()
            .unwrap()
            .remove("missing_compaction_responses");
        row["provenance"]["adapter_version"] = json!("codex-desktop-0.3");
    }
}

#[test]
fn mixed_sources_count_one_unenumerated_run_beside_identified_responses() {
    let t = Desktop::new();
    let id = end_id(&t.events()).to_owned();
    let a = compaction_markers();
    let b = a.replace("PRIVATE-", "SECOND-");
    let c = a.replace("PRIVATE-", "THIRD-");
    for source in [&a, &b] {
        replay(&t, &id, source, "0", "4");
    }
    t.json(&["run", "end", "--status", "succeeded"]);
    let mut old = t.events();
    as_legacy_usage(&mut old);
    rewrite(&t, &old);
    let prefix = fs::read(&t.run).unwrap();
    let check = |expected: usize| {
        let current = reports(&t, &[DEMO]);
        for metric in ["requests", "total_tokens", "estimated_cost_usd"] {
            assert_eq!(
                current["metric_coverage"][metric]["reasons"]["missing_compaction_response"],
                expected,
                "{metric}"
            );
        }
        assert_eq!(
            current["metric_coverage"]["total_tokens"]["state"],
            "lower_bound"
        );
        t.json(&["sync", "rebuild"]);
        assert_eq!(t.json(TASK), current);
        assert!(fs::read(&t.run).unwrap().starts_with(&prefix));
    };
    check(1);
    // C adds two known identities. A and B still contribute one Run together.
    for (source, count) in [(&c, 3), (&a, 5), (&b, 6)] {
        replay(&t, &id, source, "0", "4");
        check(count);
    }
}

fn usage_fork(t: &Desktop, prefix: &[Value], first: &str, second: &str) -> Vec<Value> {
    rewrite(t, prefix);
    let receipt = |ordinal: u64, id: &str| {
        let mut row: Value = serde_json::from_str(LATE).unwrap();
        row["ordinal"] = json!(ordinal);
        row["payload"]["response_id"] = json!(id);
        row.to_string()
    };
    let src = [compaction_markers(), receipt(6, first), receipt(7, second)].join("\n");
    replay(t, end_id(prefix), &src, "0", "4");
    let events = t.events();
    assert_eq!(events.len(), prefix.len() + 1);
    events
}

#[test]
fn conflicting_desktop_revisions_abort_the_batch_in_either_order() {
    let t = Desktop::new();
    replay(&t, end_id(&t.events()), &compaction_markers(), "0", "4");
    let base = t.events();
    let mut legacy = base.clone();
    as_legacy_usage(&mut legacy);
    let a = usage_fork(&t, &base, "PRIVATE-A", "other");
    let b = usage_fork(&t, &base, "PRIVATE-B", "other");
    let both = usage_fork(&t, &base, "PRIVATE-A", "PRIVATE-B");
    let mut normalized = a.clone();
    let key = "missing_compaction_responses";
    normalized.last_mut().unwrap()[key] = b.last().unwrap()[key].clone();
    assert_eq!(normalized, b, "only the outstanding identity differs");
    assert!(both.last().unwrap().get(key).is_none());
    let mut longer = both.clone();
    longer.last_mut().unwrap()["source_last_ordinal"] = json!(8);
    check_conflicting_replays(
        &t,
        "conflicting_desktop_usage",
        &[
            ("different identity", &a, &b),
            ("reverse identity", &b, &a),
            ("settled", &a, &both),
            ("unsettled", &both, &a),
            ("change clear revision", &both, &longer),
            ("restore clear revision", &longer, &both),
            ("old first", &legacy, &base),
            ("new first", &base, &legacy),
        ],
    );
}

#[test]
fn desktop_replay_ignores_producer_but_checks_old_revisions_and_cold_files() {
    let t = Desktop::new();
    replay(&t, end_id(&t.events()), &compaction_markers(), "0", "4");
    let base = t.events();
    let partial = usage_fork(&t, &base, "PRIVATE-A", "other");
    let full = usage_fork(&t, &base, "PRIVATE-A", "PRIVATE-B");
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let original = as_events(&full);
    assert_eq!(db.ingest_events(&original).unwrap(), original.len());
    // The producer belongs to provenance, even on an explicitly clear revision.
    let mut other = full.clone();
    for e in other
        .iter_mut()
        .filter(|e| e["event_type"] == "desktop_usage")
    {
        e["provenance"]["producer_instance_id"] = json!("prod_01m9t077mgftpd8f0vn49n2v94");
    }
    let equivalent = as_events(&other);
    assert_ne!(original, equivalent);
    assert!(
        original
            .iter()
            .zip(&equivalent)
            .all(|(a, b)| a.same_record(b))
    );
    assert_eq!(db.ingest_events(&equivalent).unwrap(), 0);
    let mut legacy = base;
    as_legacy_usage(&mut legacy);
    let old = as_events(&legacy);
    assert_eq!(
        db.ingest_events(&old[old.len() - 1..]),
        Err("conflicting_desktop_usage".into())
    );
    for (first, second) in [(&full, &partial), (&partial, &full)] {
        let mut bad = first.clone();
        bad.push(second.last().unwrap().clone());
        rewrite(&t, &bad);
        let data = t.root.join("data");
        let validation = agent_run_tracker::validate::validate_data_repo(&data).unwrap();
        assert!(!validation.errors.is_empty());
        let mut cold = TelemetryDb::open_in_memory().unwrap();
        let error = cold
            .load_repo_dir(&data.join("data/v1/repos/demo"))
            .unwrap_err();
        assert!(error.contains("conflicting_desktop_usage"), "{error}");
        assert_eq!(cold.task_summary(DEMO).unwrap().total_runs, 0);
        assert!(!t.command(&["sync", "rebuild"]).status.success());
    }
}
