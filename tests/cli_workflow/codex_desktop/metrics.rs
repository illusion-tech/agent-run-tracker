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
