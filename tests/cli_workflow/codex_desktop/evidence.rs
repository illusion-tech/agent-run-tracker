use super::*;

pub(super) const CALL: &str = r#"{"timestamp":"2026-06-09T08:00:00Z","type":"session_meta","payload":{"id":"SECRET-session"}}
{"timestamp":"2026-06-09T08:00:01Z","type":"response_item","payload":{"type":"function_call","call_id":"SECRET-call","name":"read_file","arguments":"SECRET-args","status":"completed"}}"#;
pub(super) const TEXT: &str = r#"{"timestamp":"2026-06-09T08:00:02Z","type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-call","output":"SECRET-success"}}"#;
pub(super) const DONE: &str = r#"{"timestamp":"2026-06-09T08:00:03Z","type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-call","success":true}}"#;
pub(super) const PARTIAL: &[&str] = &[
    "run",
    "end",
    "--status",
    "succeeded",
    "--completeness",
    "partial",
    "--gap-reason",
    "unresolved_tool_results",
];

#[test]
fn a_response_revision_cannot_take_the_position_of_a_tool() {
    let meta = CALL.lines().next().unwrap();
    let response = r#"{"type":"token_usage_record","payload":{"response_id":"R","usage":{"input_tokens":12,"output_tokens":3}}}"#;
    let revised = response.replace(r#""usage":"#, r#""model":"demo","usage":"#);
    let snapshot = format!("{meta}\n{response}\n{revised}");
    // A fresh import can contain only the metadata revision for ordinal 1.
    let fresh = Desktop::new();
    fresh.write(&snapshot);
    fresh.json(IMPORT);
    assert!(fresh.events().iter().any(|row| {
        row["ingest_event_id"]
            .as_str()
            .unwrap()
            .ends_with(":ord:1:metadata:2")
    }));
    assert_eq!(fresh.rebuilt()["single_model_requests"], 1);
    let published = fs::read(&fresh.run).unwrap();
    fresh.write(CALL);
    assert_eq!(fresh.command(IMPORT).status.code(), Some(2));
    assert_eq!(fs::read(&fresh.run).unwrap(), published);

    for across_runs in [false, true] {
        let mut t = Desktop::new();
        t.write(CALL);
        t.json(IMPORT);
        let original = t.run.clone();
        if across_runs {
            t.json(PARTIAL);
            t.start_task_run(NEXT);
        }
        let before = fs::read(&original).unwrap();
        let target = fs::read(&t.run).unwrap();
        t.write(&snapshot);
        let out = t.command(IMPORT);
        assert_eq!(
            out.status.code(),
            Some(2),
            "across_runs={across_runs}: {out:?}"
        );
        assert_eq!(fs::read(&original).unwrap(), before);
        assert_eq!(fs::read(&t.run).unwrap(), target);
        assert_eq!(t.rebuilt()["tool_logical_calls"], 1);
    }
}

#[test]
fn nonterminal_search_cannot_claim_a_result_even_without_an_id() {
    let t = Desktop::new();
    let before = fs::read(&t.run).unwrap();
    for (status, success, id) in [
        ("running", true, None),
        ("pending", false, Some("")),
        ("searching", true, None),
        ("in_progress", false, None),
        ("queued", true, Some("SECRET-search")),
    ] {
        let mut item =
            serde_json::json!({"type":"web_search_call","status":status,"success":success});
        if let Some(id) = id {
            item["id"] = id.into();
        }
        t.write(&format!(r#"{{"type":"response_item","payload":{item}}}"#));
        for cmd in [INSPECT, IMPORT] {
            let out = t.command(cmd);
            assert_eq!(out.status.code(), Some(2), "{status}: {out:?}");
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(err.contains("工具结果状态冲突"), "{err}");
            assert!(!err.contains("SECRET"));
        }
        assert_eq!(fs::read(&t.run).unwrap(), before);
    }
    // A running search with no ID and no terminal flag remains
    // unresolved. Its position alone cannot join a later search.
    t.write(r#"{"type":"response_item","payload":{"type":"web_search_call","status":"running"}}"#);
    assert_eq!(t.json(INSPECT)["native_tools"]["unknown"], 1);
    assert_eq!(t.json(IMPORT)["native_tools"]["confirmed"], 0);
    assert_eq!(t.rebuilt()["outcomes"]["tools"]["results"]["unknown"], 1);
}

#[test]
fn native_evidence_survives_reopen_and_late_completion() {
    for (text, state) in [(false, "pending"), (true, "unknown")] {
        let test = Desktop::new();
        let prefix = if text {
            format!("{CALL}\n{TEXT}")
        } else {
            CALL.to_owned()
        };
        let bound = if text { "2" } else { "1" };
        let range = ["--from-ordinal", "0", "--to-ordinal", bound];
        test.write(&prefix);
        for cmd in [INSPECT, IMPORT] {
            let receipt = test.json(&options(cmd, &range));
            assert_eq!(receipt["native_tools"]["attempts"], 1);
            assert_eq!(receipt["native_tools"][state], 1);
            assert_eq!(receipt["native_tools"]["confirmed"], 0);
        }
        let before = fs::read(&test.run).unwrap();
        let full = test.command(&[
            "run",
            "end",
            "--status",
            "succeeded",
            "--completeness",
            "complete",
        ]);
        assert_eq!(full.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&full.stderr).contains("unresolved_tools_at_end"));
        let mut unrelated = PARTIAL.to_vec();
        *unrelated.last_mut().unwrap() = "missing_response_records";
        assert_eq!(test.command(&unrelated).status.code(), Some(2));
        assert_eq!(fs::read(&test.run).unwrap(), before);
        test.json(PARTIAL);
        let old = test.json(TASK)["runs"][0]["run_id"]
            .as_str()
            .unwrap()
            .to_owned();
        let summary = test.rebuilt();
        assert_eq!(summary["complete_runs"], 0);
        assert_eq!(summary["tool_logical_calls"], 1);
        assert_eq!(summary["outcomes"]["tools"]["results"][state], 1);
        assert_eq!(summary["tool_total_attempts"], 1);
        assert_eq!(summary["tool_cumulative_time_ms"], 0);
        let frozen = fs::read_to_string(&test.run).unwrap();
        assert!(!frozen.contains("SECRET"));
        let original = test.run.clone();
        let mut test = test;
        test.start_task_run(NEXT);
        test.write(&format!("{prefix}\n{DONE}"));
        let tail = if text { "3" } else { "2" };
        test.json(&options(IMPORT, &["--from-ordinal", tail]));
        let fix = options(&options(IMPORT, &range), &["--run", &old]);
        assert_eq!(test.json(&fix)["events_written"], 1);
        assert_eq!(test.json(&fix)["events_written"], 0);
        let saved = fs::read_to_string(original).unwrap();
        assert!(saved.starts_with(&frozen));
        assert!(!saved.contains("SECRET"));
        test.json(&["validate"]);
        let r = test.rebuilt();
        // Only the original attempt was missing. Its receipt closes the
        // current gap; the declaration remains immutable.
        assert_eq!(r["complete_runs"], 1);
        let row = &r["runs"][0];
        assert_eq!(row["completeness"], "complete");
        assert!(row["gap_reason"].is_null());
        assert_eq!(row["end_declaration"]["completeness"], "partial");
        assert_eq!(
            row["end_declaration"]["gap_reason"],
            "unresolved_tool_results"
        );
        let reason = if text {
            "unknown_tool_status"
        } else {
            "pending_tool_result"
        };
        assert_eq!(row["end_declaration"]["tool_gaps"][reason], 1);
        assert_eq!(
            r["outcomes"]["tools"]["results"],
            serde_json::json!({"succeeded":1})
        );
        assert_eq!(r["tool_logical_calls"], 1);
        assert_eq!(r["tool_total_attempts"], 1);
        assert_eq!(r["tool_cumulative_time_ms"], 2000);
        assert_eq!(r["tool_active_time_ms"], 2000);
        assert_eq!(
            test.json(&["report", "task", NEXT])["tool_logical_calls"],
            0
        );
    }
}

#[test]
fn direct_tool_capability_is_scoped_to_native_desktop() {
    let t = Desktop::new();
    for harness in [
        "openai/codex/desktop",
        "openai/codex/cli",
        "t3tools/t3code/desktop",
    ] {
        let cap = t.json(&["ingest", "capabilities", "--harness", harness]);
        for source in cap["sources"].as_array().unwrap() {
            if harness == "openai/codex/desktop" {
                assert_eq!(source["direct_tools"], "codex-desktop-tools-1");
            } else {
                assert!(source.get("direct_tools").is_none());
            }
        }
    }
}

#[test]
fn a_late_search_result_cannot_consume_an_existing_idless_attempt() {
    let prefix = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private"}}
{"ordinal":1,"type":"response_item","payload":{"type":"web_search_call","id":"SECRET-search","status":"running"}}"#;
    let neighbor = r#"{"ordinal":2,"type":"response_item","payload":{"type":"web_search_call","status":"completed"}}"#;
    let completed = |n| {
        serde_json::json!({"ordinal":n, "type":"response_item",
        "payload":{"type":"web_search_call","id":"SECRET-search","status":"completed"}})
    };
    let corrected = format!("{prefix}\n{}", completed(2));
    let fresh = Desktop::new();
    fresh.write(&corrected);
    fresh.json(IMPORT);
    assert_eq!(fresh.rebuilt()["tool_total_attempts"], 1);

    let t = Desktop::new();
    t.write(&format!("{prefix}\n{neighbor}"));
    let range = options(
        IMPORT,
        &["--from-ordinal", "1", "--to-ordinal", "2", "--finalize"],
    );
    t.json(&range);
    let id = t.json(TASK)["runs"][0]["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    t.json(PARTIAL);
    let before = fs::read(&t.run).unwrap();
    let summary = t.rebuilt();
    assert_eq!(summary["tool_total_attempts"], 2);
    t.write(&corrected);
    for to in ["2", "1"] {
        let args = options(
            IMPORT,
            &["--from-ordinal", "1", "--to-ordinal", to, "--run", &id],
        );
        let out = t.command(&args);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("conflicting_desktop_tool"), "{err}");
        assert!(!err.contains("SECRET"));
        assert_eq!(fs::read(&t.run).unwrap(), before);
        assert_eq!(t.rebuilt(), summary);
    }
    t.write(&format!("{prefix}\n{neighbor}\n{}", completed(3)));
    let replay = options(&range, &["--run", &id]);
    assert_eq!(t.json(&replay)["events_written"], 1);
    assert_eq!(t.json(&replay)["events_written"], 0);
    assert_eq!(t.rebuilt()["outcomes"]["tools"]["results"]["succeeded"], 2);
}

#[test]
fn a_result_outside_the_range_cannot_reuse_a_tool_in_another_run() {
    let mut t = Desktop::new();
    let search =
        r#"{"type":"response_item","payload":{"type":"web_search_call","status":"completed"}}"#;
    t.write(&format!("{CALL}\n{search}"));
    t.json(&options(IMPORT, &["--from-ordinal", "2"]));
    t.json(PARTIAL);
    t.start_task_run(NEXT);
    let before = fs::read(&t.run).unwrap();
    let args = options(IMPORT, &["--to-ordinal", "1"]);
    let log = format!("{CALL}\n{DONE}");
    t.write(&log);
    let out = t.command(&args);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous_usage_overlap"));
    assert_eq!(fs::read(&t.run).unwrap(), before);
    t.write(&log.replace("SECRET-session", "SECRET-other"));
    assert_eq!(t.json(&args)["native_tools"]["confirmed"], 1);
}

#[test]
fn finalized_unknown_can_be_confirmed_by_the_original_range() {
    let t = Desktop::new();
    let prefix = format!("{CALL}\n{TEXT}");
    t.write(&prefix);
    let args = options(IMPORT, &["--to-ordinal", "2", "--finalize"]);
    t.json(&args);
    let id = t.json(TASK)["runs"][0]["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    t.json(PARTIAL);
    t.write(&format!("{prefix}\n{DONE}"));
    let fix = options(&args, &["--run", &id]);
    assert_eq!(t.json(&fix)["events_written"], 1);
    assert_eq!(t.json(&fix)["events_written"], 0);
    assert_eq!(t.rebuilt()["outcomes"]["tools"]["results"]["succeeded"], 1);
}

#[test]
fn native_results_refine_once_during_concurrent_import_and_crash_recovery() {
    use agent_run_tracker::fs_atomic::SingleWriterLock;
    let t = Desktop::new();
    t.write(CALL);
    let args = options(IMPORT, &["--to-ordinal", "1"]);
    let race = || {
        std::thread::scope(|scope| {
            let threads: Vec<_> = (0..4)
                .map(|_| scope.spawn(|| t.json(&args)["events_written"].as_u64().unwrap()))
                .collect();
            threads
                .into_iter()
                .map(|child| child.join().unwrap())
                .sum::<u64>()
        })
    };
    assert_eq!(race(), 2); // initiation and range admission
    let initial = fs::read(&t.run).unwrap();
    let name = t.run.file_name().unwrap().to_str().unwrap();
    let lock = t.run.with_file_name(format!(".{name}.lock"));
    // A killed writer left a marked lock after the atomic append but
    // before acknowledging it. Reopen with a new CLI process and retry.
    let held = SingleWriterLock::with_guard(
        &lock,
        &t.root.join("data/.art/ingest.lock"),
        std::time::Duration::from_secs(5),
    )
    .unwrap();
    let mark = fs::read(held.path()).unwrap();
    drop(held);
    fs::write(&lock, &mark).unwrap();
    assert_eq!(t.json(&args)["events_written"], 0);
    assert_eq!(fs::read(&t.run).unwrap(), initial);
    assert!(!lock.exists());
    t.write(&format!("{CALL}\n{TEXT}"));
    assert_eq!(race(), 1);
    assert_eq!(t.rebuilt()["outcomes"]["tools"]["results"]["unknown"], 1);
    t.write(&format!("{CALL}\n{TEXT}\n{DONE}"));
    assert_eq!(race(), 1);
    let final_rows = fs::read(&t.run).unwrap();
    fs::write(&lock, &mark).unwrap();
    assert_eq!(t.json(&args)["events_written"], 0);
    assert_eq!(fs::read(&t.run).unwrap(), final_rows);
    t.json(&["run", "end", "--status", "succeeded"]);
    let r = t.rebuilt();
    assert_eq!(r["complete_runs"], 1);
    assert_eq!(r["tool_logical_calls"], 1);
    assert_eq!(r["outcomes"]["tools"]["confirmed"], 1);
    assert_eq!(r["tool_cumulative_time_ms"], 2000);
}

#[test]
fn earlier_snapshots_do_not_retract_results_or_move_the_initiation() {
    let t = Desktop::new();
    let args = options(IMPORT, &["--to-ordinal", "1"]);
    t.write(CALL);
    t.json(&args);
    t.write(&format!("{CALL}\n{DONE}"));
    t.json(&args);
    let saved = fs::read(&t.run).unwrap();
    for log in [
        format!("{CALL}\n{TEXT}"),
        format!("{CALL}\n{}", DONE.replace("true", "false")),
        format!("{CALL}\n{DONE}").replace("SECRET-call", "SECRET-another"),
    ] {
        t.write(&log);
        if log.contains("SECRET-success") {
            assert_eq!(t.json(&args)["events_written"], 0);
        } else {
            let out = t.command(&args);
            assert_eq!(out.status.code(), Some(2));
            assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
        }
        assert_eq!(fs::read(&t.run).unwrap(), saved);
    }
    let shifted = CALL.replace(
        '\n',
        "\n{\"type\":\"response_item\",\"payload\":{\"type\":\"message\"}}\n",
    );
    t.write(&shifted);
    assert_eq!(t.command(IMPORT).status.code(), Some(2));
    assert_eq!(fs::read(&t.run).unwrap(), saved);
    assert_eq!(t.rebuilt()["outcomes"]["tools"]["confirmed"], 1);
}

#[test]
fn no_result_finalized_then_text_and_terminal_keep_one_attempt() {
    let t = Desktop::new();
    let args = options(IMPORT, &["--to-ordinal", "1"]);
    t.write(CALL);
    t.json(&args);
    let finalized = options(&args, &["--finalize"]);
    assert_eq!(t.json(&finalized)["events_written"], 1);
    t.json(PARTIAL);
    let id = t.json(TASK)["runs"][0]["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let extra = options(&args, &["--run", &id]);
    t.write(&format!("{CALL}\n{TEXT}"));
    assert_eq!(t.json(&extra)["events_written"], 1);
    let text = t.rebuilt();
    assert_eq!(text["outcomes"]["tools"]["results"]["unknown"], 1);
    assert!(!text.to_string().contains("missing_tool_result"));
    t.write(&format!("{CALL}\n{TEXT}\n{DONE}"));
    assert_eq!(t.json(&extra)["events_written"], 1);
    let saved = t.events();
    let attempts: Vec<_> = saved
        .iter()
        .filter(|e| e["event_type"] == "tool_call_completed")
        .collect();
    assert_eq!(attempts.len(), 4);
    assert!(
        attempts
            .iter()
            .all(|e| e["tool_call_id"] == attempts[0]["tool_call_id"]
                && e["native_item_id"] == attempts[0]["native_item_id"])
    );
    let r = t.rebuilt();
    assert_eq!(r["tool_logical_calls"], 1);
    assert_eq!(r["tool_total_attempts"], 1);
    assert_eq!(r["outcomes"]["tools"]["confirmed"], 1);
    assert_eq!(r["tool_cumulative_time_ms"], 2000);
    assert_eq!(r["tool_active_time_ms"], 2000);
    let mut db = agent_run_tracker::store::TelemetryDb::open_in_memory().unwrap();
    let reversed: Vec<_> = saved
        .iter()
        .rev()
        .map(|x| serde_json::from_value(x.clone()).unwrap())
        .collect();
    db.ingest_events(&reversed).unwrap();
    assert_eq!(db.task_summary(DEMO).unwrap().tool_cumulative_time_ms, 2000);
}

#[test]
fn terminal_before_call_and_explicit_running_are_distinct() {
    let t = Desktop::new();
    let (meta, call) = CALL.split_once('\n').unwrap();
    let running = TEXT.replace("\"output\":", "\"status\":\"running\",\"output\":");
    t.write(&format!("{meta}\n{running}\n{call}"));
    let range = ["--from-ordinal", "2", "--to-ordinal", "2"];
    let imp = options(IMPORT, &range);
    assert_eq!(t.json(&imp)["pending_tools"], 1);
    t.write(&format!("{meta}\n{running}\n{call}\n{DONE}"));
    assert_eq!(t.json(&imp)["native_tools"]["confirmed"], 1);
    assert_eq!(t.rebuilt()["tool_total_attempts"], 1);
    let t = Desktop::new();
    t.write(&format!("{meta}\n{DONE}\n{call}"));
    assert_eq!(t.json(&imp)["native_tools"]["confirmed"], 1);
    assert_eq!(t.rebuilt()["tool_cumulative_time_ms"], 2000);
}

#[test]
fn closed_run_accepts_each_structured_result_once_even_outside_the_range() {
    let t = Desktop::new();
    let (meta, call) = CALL.split_once('\n').unwrap();
    let mcp = r#"{"timestamp":"2026-06-09T08:00:03Z","type":"event_msg","payload":{"type":"mcp_tool_call_end","call_id":"SECRET-call","result":{"Ok":{"content":[]}}}}"#;
    let results = [
        DONE.replace("true", "false"),
        DONE.replace(r#""success":true"#, r#""status":"cancelled""#),
        DONE.replace(r#""success":true"#, r#""status":"timeout""#),
        mcp.to_owned(),
    ];
    let mut log = meta.to_owned();
    let mut tail = String::new();
    for (i, result) in results.iter().enumerate() {
        let key = format!("SECRET-{i}");
        log.push_str(&format!("\n{}", call.replace("SECRET-call", &key)));
        tail.push_str(&format!("\n{}", result.replace("SECRET-call", &key)));
    }
    let args = options(IMPORT, &["--to-ordinal", "4"]);
    t.write(&log);
    assert_eq!(t.json(&args)["native_tools"]["pending"], 4);
    let ended = t.json(PARTIAL);
    let id = ended["run_id"].as_str().unwrap();
    let fix = options(&args, &["--run", id]);
    t.write(&format!("{log}{tail}"));
    assert_eq!(t.json(&fix)["events_written"], 4);
    assert_eq!(t.json(&fix)["events_written"], 0);
    for r in [t.json(TASK), t.rebuilt()] {
        let tools = &r["outcomes"]["tools"];
        assert_eq!(tools["confirmed"], 4);
        assert_eq!(tools["unresolved_results"], 0);
        assert_eq!(
            tools["results"],
            serde_json::json!({
                "succeeded":1, "failed":1, "cancelled":1, "timed_out":1
            })
        );
        assert_eq!(r["tool_logical_calls"], 4);
        assert_eq!(r["tool_total_attempts"], 4);
        assert_eq!(r["tool_cumulative_time_ms"], 8000);
        assert_eq!(r["tool_active_time_ms"], 2000);
    }
    assert!(!fs::read_to_string(&t.run).unwrap().contains("SECRET"));
}

fn write_fixture(t: &Desktop, events: &[Value]) {
    let data: String = events.iter().map(|e| format!("{e}\n")).collect();
    fs::write(&t.run, data).unwrap();
}

#[test]
fn old_finalized_text_preserves_its_time_without_guessing_a_later_match() {
    let t = Desktop::new();
    let source = format!("{CALL}\n{TEXT}");
    t.write(&source);
    let args = options(IMPORT, &["--to-ordinal", "2", "--finalize"]);
    t.json(&args);
    // Recreate the old on-disk shape. The old writer recorded the
    // timestamp of a text output and had no native join key.
    let mut old = t.events();
    let tool = old
        .iter_mut()
        .find(|v| v["event_type"] == "tool_call_completed")
        .unwrap();
    tool["provenance"]["adapter_version"] = "codex-desktop-0.1".into();
    tool["provenance"]["gap_reason"] = "unknown_tool_status".into();
    tool["native_item_id"] = Value::Null;
    tool["ended_at_ms"] = (tool["started_at_ms"].as_i64().unwrap() + 1000).into();
    write_fixture(&t, &old);
    let before = fs::read(&t.run).unwrap();
    let r = t.rebuilt();
    assert_eq!(r["outcomes"]["tools"]["results"]["unknown"], 1);
    assert_eq!(r["tool_cumulative_time_ms"], 1000);
    assert_eq!(t.json(&args)["events_written"], 0);
    t.write(&format!("{source}\n{DONE}"));
    let out = t.command(&args);
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unverified_desktop_tool"));
    assert_eq!(fs::read(&t.run).unwrap(), before);
}

#[test]
fn moved_call_cannot_be_claimed_by_a_later_run_in_the_same_session() {
    let mut t = Desktop::new();
    t.write(CALL);
    t.json(IMPORT);
    t.json(PARTIAL);
    t.start_task_run(NEXT);
    let before = fs::read(&t.run).unwrap();
    let (meta, call) = CALL.split_once('\n').unwrap();
    let shifted = format!(
        r#"{meta}
{{"type":"response_item","payload":{{"type":"message"}}}}
{call}
{DONE}"#
    );
    t.write(&shifted);
    let args = options(IMPORT, &["--from-ordinal", "2"]);
    let out = t.command(&args);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
    assert_eq!(fs::read(&t.run).unwrap(), before);
    // Native call IDs may recur independently in another session.
    t.write(&shifted.replace("SECRET-session", "SECRET-other"));
    assert_eq!(t.json(&args)["native_tools"]["confirmed"], 1);
    assert_eq!(t.rebuilt()["outcomes"]["tools"]["results"]["pending"], 1);
}

#[test]
fn validation_and_cold_rebuild_reject_detached_or_inconsistent_tool_evidence() {
    use agent_run_tracker::{store::TelemetryDb, validate::validate_data_repo};
    let t = Desktop::new();
    t.write(CALL);
    t.json(IMPORT);
    t.write(&format!("{CALL}\n{DONE}"));
    t.json(IMPORT);
    let data = t.root.join("data");
    let original = t.events();
    let attempts: Vec<_> = original
        .iter()
        .enumerate()
        .filter_map(|(i, e)| (e["event_type"] == "tool_call_completed").then_some(i))
        .collect();
    let [base, update] = attempts[..] else {
        panic!("expected one refinement")
    };
    for case in [
        "orphan",
        "identity",
        "interval",
        "gap",
        "name",
        "stage",
        "duplicate",
    ] {
        let mut events = original.clone();
        match case {
            "orphan" => {
                events.remove(base);
            }
            "identity" => events[update]["native_item_id"] = Value::Null,
            "interval" => events[base]["ended_at_ms"] = events[update]["ended_at_ms"].clone(),
            "gap" => events[base]["provenance"]["gap_reason"] = "unknown_tool_status".into(),
            "name" => events[update]["tool_name"] = "different".into(),
            "stage" => {
                events[update]["ingest_event_id"] = events[update]["ingest_event_id"]
                    .as_str()
                    .unwrap()
                    .replace(":tool:3", ":tool:2")
                    .into()
            }
            "duplicate" => {
                let mut second = events[update].clone();
                second["status"] = "failed".into();
                events.push(second);
            }
            _ => unreachable!(),
        }
        write_fixture(&t, &events);
        let batch: Vec<_> = events
            .iter()
            .cloned()
            .map(|e| serde_json::from_value(e).unwrap())
            .collect();
        let mut incremental = TelemetryDb::open_in_memory().unwrap();
        assert!(
            incremental.ingest_events(&batch).is_err(),
            "incremental: {case}"
        );
        assert!(
            !validate_data_repo(&data).unwrap().errors.is_empty(),
            "{case}"
        );
        let mut db = TelemetryDb::open_in_memory().unwrap();
        assert!(
            db.load_repo_dir(&data.join("data/v1/repos/demo")).is_err(),
            "{case}"
        );
    }
}
