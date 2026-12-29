use std::path::Path;

use agent_run_tracker::store::TelemetryDb;
use serde_json::json;

use super::*;

fn snapshot(ordinal: u64, input: u64, output: u64) -> String {
    json!({"ordinal": ordinal, "type": "event_msg", "payload": {"type": "token_count",
        "info": {"total_token_usage": {"input_tokens": input, "output_tokens": output}}}})
    .to_string()
}

fn search(ordinal: u64, id: &str) -> String {
    json!({"ordinal": ordinal, "type": "response_item", "payload": {"type": "web_search_call",
        "id": id, "status": "completed"}})
    .to_string()
}

fn response(ordinal: u64, id: &str, payload: Value) -> String {
    let mut payload = payload;
    payload["response_id"] = id.into();
    json!({"ordinal": ordinal, "type": "token_usage_record", "payload": payload}).to_string()
}

fn assert_rejected(output: Output, reason: &str) {
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    assert!(
        String::from_utf8_lossy(&output.stderr).contains(reason)
            || String::from_utf8_lossy(&output.stdout).contains(reason),
        "{output:?}"
    );
}

fn reverse_rebuild(paths: &[&Path]) -> Value {
    let mut events = Vec::new();
    for path in paths.iter().rev() {
        events.extend(
            fs::read_to_string(path)
                .unwrap()
                .lines()
                .rev()
                .map(|line| serde_json::from_str(line).unwrap()),
        );
    }
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&events).unwrap();
    serde_json::to_value(db.task_summary(super::DEMO).unwrap()).unwrap()
}

#[test]
fn flat_readings_are_immutable_and_preserve_an_observed_zero() {
    let prefix = [snapshot(0, 0, 0), snapshot(1, 10, 0), snapshot(2, 10, 0)].join("\n");
    let test = Desktop::new();
    test.write(&prefix);
    test.json(IMPORT);
    let published = fs::read(&test.run).unwrap();
    for (middle, end) in [(10, 20), (20, 20)] {
        test.write(
            &[
                snapshot(0, 0, 0),
                snapshot(1, middle, 0),
                snapshot(2, end, 0),
            ]
            .join("\n"),
        );
        assert_rejected(test.command(IMPORT), "ambiguous_usage_overlap");
        assert_eq!(fs::read(&test.run).unwrap(), published);
        assert_eq!(test.json(TASK)["input_tokens"], 10);
    }
    test.write(&format!("{prefix}\n{}", snapshot(3, 20, 0)));
    test.json(IMPORT);
    let task = test.json(TASK);
    assert_eq!(task["input_tokens"], 20);
    assert!(fs::read(&test.run).unwrap().starts_with(&published));
    assert_task_rebuild(&test, &task);

    let records = test.events();
    let last = records.last().unwrap();
    let credit = records
        .iter()
        .find_map(|event| {
            event["credits"].as_array()?.iter().find(|credit| {
                credit["field"] == "input" && credit["snapshot"] == 2 && credit["tokens"] == 0
            })
        })
        .unwrap();
    let good = fs::read_to_string(&test.run).unwrap();
    for (tokens, first, valid) in [(0, 2, true), (1, 2, false), (0, 1, false)] {
        let mut repeated = last.clone();
        repeated["revision"] = 3.into();
        repeated["ingest_event_id"] = last["ingest_event_id"]
            .as_str()
            .unwrap()
            .strip_suffix(":2")
            .map(|id| format!("{id}:3"))
            .unwrap()
            .into();
        repeated["ranges"] = json!([]);
        let mut reading = credit.clone();
        reading["tokens"] = tokens.into();
        reading["interval"]["first"] = first.into();
        repeated["credits"] = json!([reading]);
        fs::write(&test.run, format!("{good}{repeated}\n")).unwrap();
        let status = test.command(&["validate"]);
        assert_eq!(status.status.success(), valid, "{status:?}");
    }
    fs::write(&test.run, good).unwrap();

    for output in [2, 3] {
        let flat = Desktop::new();
        flat.write(
            &[
                snapshot(0, 0, 0),
                snapshot(1, 20, 2),
                snapshot(2, 20, output),
            ]
            .join("\n"),
        );
        flat.json(&options(IMPORT, &["--from-ordinal", "2"]));
        let task = flat.json(TASK);
        assert_eq!(task["observed_input_tokens"], 0);
        assert_eq!(task["observed_output_tokens"], output - 2);
        assert_task_rebuild(&flat, &task);
    }

    let resumed = Desktop::new();
    let session =
        r#"{"ordinal":0,"type":"session_meta","payload":{"missing_initial_baseline":true}}"#;
    let stream = |amount| {
        [
            session.to_owned(),
            snapshot(1, amount, 2),
            snapshot(2, amount, 2),
        ]
        .join("\n")
    };
    resumed.write(&stream(20));
    resumed.json(IMPORT);
    let original = fs::read(&resumed.run).unwrap();
    resumed.write(&stream(21));
    assert_rejected(resumed.command(IMPORT), "ambiguous_usage_overlap");
    assert_eq!(fs::read(&resumed.run).unwrap(), original);
}

#[test]
fn tool_only_import_checks_earlier_source_measurements_at_any_file_length() {
    for named in [false, true] {
        let middle = |input| {
            if named {
                response(
                    1,
                    "r",
                    json!({"usage": {"input_tokens": input, "output_tokens": 4}}),
                )
            } else {
                snapshot(1, input, 4)
            }
        };
        let tool = search(2, "test-search");
        let original = [snapshot(0, 0, 0), middle(20), tool.clone()].join("\n");
        let mut test = Desktop::new();
        test.write(&original);
        test.json(&options(IMPORT, &["--to-ordinal", "1"]));
        test.json(&["run", "end", "--status", "succeeded"]);
        let prior = test.run.clone();
        let published = fs::read(&prior).unwrap();
        test.start_run();
        let before = fs::read(&test.run).unwrap();
        let range = options(IMPORT, &["--from-ordinal", "2", "--to-ordinal", "2"]);
        for more_context in [false, true] {
            let mut changed = [snapshot(0, 0, 0), middle(10), tool.clone()].join("\n");
            if more_context {
                changed.push_str(
                    "\n{\"ordinal\":3,\"type\":\"turn_context\",\"payload\":{\"model\":\"demo\"}}",
                );
            }
            test.write(&changed);
            assert_rejected(test.command(&range), "ambiguous_usage_overlap");
            assert_eq!(fs::read(&prior).unwrap(), published);
            assert_eq!(fs::read(&test.run).unwrap(), before);
        }
        test.write(&original);
        test.json(&range);
        let task = test.json(TASK);
        crate::assert_uncovered_total(&task, 20, 4, 1);
        assert_eq!(task["tool_logical_calls"], 1);
        assert_task_rebuild(&test, &task);
        assert_eq!(
            reverse_rebuild(&[&prior, &test.run])["tool_logical_calls"],
            1
        );
    }

    let prefix = [
        snapshot(0, 0, 0),
        response(
            1,
            "known",
            json!({"usage":{"input_tokens":5,"output_tokens":1}}),
        ),
        r#"{"ordinal":2,"type":"turn_context","payload":{"model":"demo"}}"#.to_owned(),
    ]
    .join("\n");
    let mut test = Desktop::new();
    test.write(&prefix);
    test.json(IMPORT);
    test.json(&[
        "run",
        "end",
        "--status",
        "succeeded",
        "--completeness",
        "partial",
        "--gap-reason",
        "missing_usage",
    ]);
    test.start_run();
    test.write(&format!(
        "{prefix}\n{}\n{}",
        snapshot(3, 10, 2),
        search(4, "next")
    ));
    test.json(&options(IMPORT, &["--from-ordinal", "4"]));
    let task = test.json(TASK);
    assert_eq!(task["observed_input_tokens"], 5);
    assert_eq!(task["tool_logical_calls"], 1);
    assert_eq!(task["request_count_known"], false);
    assert_task_rebuild(&test, &task);
}

#[test]
fn a_tool_call_has_one_run_for_default_and_explicit_producers() {
    let function = r#"{"ordinal":0,"type":"response_item","payload":{"type":"function_call","call_id":"a","name":"lookup"}}
{"ordinal":1,"type":"response_item","payload":{"type":"function_call_output","call_id":"a","success":true}}"#;
    for first in [search(0, "first"), function.to_owned()] {
        for (a, b) in [
            (&[][..], &[][..]),
            (
                &["--producer-id", "shared"][..],
                &["--producer-id", "shared"][..],
            ),
            (&[][..], &["--producer-id", "other"][..]),
        ] {
            let mut test = Desktop::new();
            test.write(&first);
            test.json(&options(IMPORT, a));
            assert_eq!(test.json(&options(IMPORT, a))["events_written"], 0);
            test.json(&["run", "end", "--status", "succeeded"]);
            let prior = test.run.clone();
            let published = fs::read(&prior).unwrap();
            test.start_run();
            let before = fs::read(&test.run).unwrap();
            assert_rejected(test.command(&options(IMPORT, b)), "ambiguous_usage_overlap");
            assert_eq!(fs::read(&prior).unwrap(), published);
            assert_eq!(fs::read(&test.run).unwrap(), before);
            assert_eq!(test.json(TASK)["tool_logical_calls"], 1);
            test.write(&format!("{first}\n{}", search(2, "second")));
            let other = [IMPORT, &["--from-ordinal", "2"], b].concat();
            test.json(&other);
            assert_eq!(test.json(&other)["events_written"], 0);
            let task = test.json(TASK);
            assert_eq!(task["tool_logical_calls"], 2);
            assert_task_rebuild(&test, &task);
            assert_eq!(
                reverse_rebuild(&[&prior, &test.run])["tool_logical_calls"],
                2
            );
        }
    }
}

#[test]
fn results_before_calls_keep_structured_terminal_evidence() {
    for (kind, legacy) in [
        ("function_call", false),
        ("custom_tool_call", false),
        ("function_call", true),
    ] {
        for reverse in [false, true] {
            let call_at = u64::from(reverse);
            let result_at = 1 - call_at;
            let call = json!({"ordinal": call_at, "timestamp_ms": 10, "type": "response_item",
                "payload": {"type": kind, "call_id": "private", "name": "lookup"}});
            let result = if legacy {
                json!({"ordinal": result_at, "timestamp_ms": 20, "type": "event_msg",
                    "payload": {"type": "mcp_tool_call_end", "call_id": "private", "result": {"Err": "private"}}})
            } else {
                json!({"ordinal": result_at, "timestamp_ms": 20, "type": "response_item",
                    "payload": {"type": format!("{kind}_output"), "call_id": "private", "success": false}})
            };
            let source = if reverse {
                format!("{result}\n{call}")
            } else {
                format!("{call}\n{result}")
            };
            for sliced in [false, true] {
                let test = Desktop::new();
                test.write(&source);
                let ordinal = call_at.to_string();
                let flags = ["--from-ordinal", &ordinal, "--to-ordinal", &ordinal];
                let preview = test.json(&options(INSPECT, if sliced { &flags } else { &[] }));
                assert_eq!(preview["tools"], 1);
                assert_eq!(preview["pending_tools"], 0);
                let cmd = options(IMPORT, if sliced { &flags } else { &[] });
                test.json(&cmd);
                let records = test.events();
                let tool = records
                    .iter()
                    .find(|event| event["event_type"] == "tool_call_completed")
                    .unwrap();
                assert_eq!(tool["status"], "failed");
                assert_eq!(tool["started_at_ms"], 10);
                assert_eq!(tool["ended_at_ms"], 20);
                assert_eq!(tool["attempt_count"], 1);
                assert_eq!(
                    test.json(&options(&cmd, &["--finalize"]))["events_written"],
                    0
                );
                assert_task_rebuild(&test, &test.json(TASK));
            }
        }
    }
    let result = r#"{"ordinal":0,"type":"response_item","payload":{"type":"function_call_output","call_id":"x","success":false}}"#;
    let test = Desktop::new();
    test.write(result);
    assert_rejected(test.command(IMPORT), "缺少对应调用");
    test.write(&format!("{result}\n{}", r#"{"ordinal":1,"type":"response_item","payload":{"type":"custom_tool_call","call_id":"x","name":"lookup"}}"#));
    assert_rejected(test.command(IMPORT), "工具结果类型冲突");
}

#[test]
fn request_metadata_merges_across_order_and_updates_without_counting_twice() {
    let context = r#"{"ordinal":0,"type":"turn_context","payload":{"turn_id":"a","model":"fallback","effort":"high"}}
{"ordinal":1,"type":"turn_context","payload":{"turn_id":"b","model":"fallback","effort":"low"}}"#;
    let record = |ordinal, model: Option<&str>, turn| {
        response(
            ordinal,
            "same",
            json!({"model": model, "turn_id": turn, "usage": {"input_tokens":2,"output_tokens":1}}),
        )
    };
    for (first, second, expected) in [
        (None, Some("beta"), "beta"),
        (Some("openai/gpt-demo"), Some("gpt-demo"), "openai/gpt-demo"),
    ] {
        for order in [[first, second], [second, first]] {
            let source = format!(
                "{context}\n{}\n{}",
                record(2, order[0], "a"),
                record(3, order[1], "a")
            );
            let test = Desktop::new();
            test.write(&source);
            test.json(IMPORT);
            let task = test.json(TASK);
            assert_eq!(task["single_model_requests"], 1);
            assert_eq!(task["effort_distribution"][format!("{expected}[high]")], 1);
            assert_task_rebuild(&test, &task);
        }
    }
    let before = record(2, None, "a");
    let after = record(3, Some("beta"), "a");
    let test = Desktop::new();
    test.write(&format!("{context}\n{before}"));
    test.json(IMPORT);
    assert_eq!(test.json(TASK)["effort_distribution"]["fallback[high]"], 1);
    test.json(&["sync", "rebuild", "--db", "older.sqlite"]);
    let older_path = test.root.join("older.sqlite");
    rusqlite::Connection::open(&older_path)
        .unwrap()
        // A cache of an earlier format carries an earlier version.
        .execute_batch(
            "ALTER TABLE requests DROP COLUMN metadata_revision; PRAGMA user_version = 4",
        )
        .unwrap();
    let published = fs::read(&test.run).unwrap();
    test.write(&format!("{context}\n{before}\n{after}"));
    test.json(&options(IMPORT, &["--from-ordinal", "3"]));
    assert!(fs::read(&test.run).unwrap().starts_with(&published));
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    let task = test.json(TASK);
    assert_eq!(task["effort_distribution"], json!({"beta[high]": 1}));
    assert_eq!(task["single_model_requests"], 1);
    assert_eq!(task["total_tokens"], 3);
    assert_task_rebuild(&test, &task);
    assert_eq!(
        reverse_rebuild(&[&test.run])["effort_distribution"],
        task["effort_distribution"]
    );
    let mut older = TelemetryDb::open(&older_path).unwrap();
    let events: Vec<_> = fs::read_to_string(&test.run)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    older.ingest_events(&events).unwrap();
    let updated = serde_json::to_value(older.task_summary(super::DEMO).unwrap()).unwrap();
    assert_eq!(updated["effort_distribution"], task["effort_distribution"]);
    assert_eq!(usage_result(&updated), usage_result(&task));
    let original = fs::read_to_string(&test.run).unwrap();
    let mut changed = test.events();
    let revision = changed
        .iter_mut()
        .find(|ev| {
            ev["ingest_event_id"]
                .as_str()
                .is_some_and(|id| id.ends_with(":metadata:3"))
        })
        .unwrap();
    revision["usage"]["input_tokens"] = 99.into();
    fs::write(
        &test.run,
        changed
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    )
    .unwrap();
    assert_rejected(test.command(&["validate"]), "响应归属修订不一致");
    fs::write(&test.run, original).unwrap();

    for (a, b, diagnostic) in [
        ((Some("alpha"), "a"), (Some("beta"), "a"), "模型冲突"),
        ((None, "a"), (None, "b"), "所属 turn冲突"),
    ] {
        for (first, second) in [(a, b), (b, a)] {
            let test = Desktop::new();
            let published = fs::read(&test.run).unwrap();
            test.write(&format!(
                "{context}\n{}\n{}",
                record(2, first.0, first.1),
                record(3, second.0, second.1)
            ));
            for command in [INSPECT, IMPORT] {
                assert_rejected(test.command(command), diagnostic);
            }
            assert_eq!(fs::read(&test.run).unwrap(), published);
        }
    }
}

#[test]
fn repeated_responses_across_turns_use_first_context_until_explicitly_enriched() {
    let turn = |ordinal, id, model, effort| {
        json!({"ordinal": ordinal, "type": "turn_context", "payload": {
            "turn_id": id, "model": model, "effort": effort,
        }})
    };
    for (b_model, b_effort, mut first, added_metadata, expected) in [
        (
            "fallback",
            "high",
            json!({"model":"beta"}),
            json!({}),
            json!({"beta[high]":2}),
        ),
        (
            "later",
            "low",
            json!({}),
            json!({}),
            json!({"fallback[high]":1,"beta[low]":1}),
        ),
        (
            "later",
            "low",
            json!({}),
            json!({"model":"beta"}),
            json!({"beta[high]":1,"beta[low]":1}),
        ),
        (
            "later",
            "low",
            json!({}),
            json!({"turn_id":"b"}),
            json!({"later[low]":1,"beta[low]":1}),
        ),
    ] {
        let usage = json!({"input_tokens":2,"output_tokens":1});
        first["usage"] = usage.clone();
        let mut repeated = first.clone();
        repeated
            .as_object_mut()
            .unwrap()
            .extend(added_metadata.as_object().unwrap().clone());
        let prefix = format!(
            "{}\n{}",
            turn(0, "a", "fallback", "high"),
            response(1, "r", first)
        );
        let full = format!(
            "{prefix}\n{}\n{}\n{}",
            turn(2, "b", b_model, b_effort),
            response(3, "r", repeated),
            response(4, "s", json!({"turn_id":"b","model":"beta","usage":usage}))
        );

        for growing in [false, true] {
            let test = Desktop::new();
            if growing {
                test.write(&prefix);
                test.json(IMPORT);
                let before = test.json(TASK);
                assert_eq!(before["single_model_requests"], 1);
                assert_eq!(before["total_tokens"], 3);
                let published = fs::read(&test.run).unwrap();
                test.write(&full);
                test.json(&options(IMPORT, &["--from-ordinal", "2"]));
                assert!(fs::read(&test.run).unwrap().starts_with(&published));
            } else {
                test.write(&full);
                test.json(IMPORT);
            }
            assert_eq!(test.json(IMPORT)["events_written"], 0);
            let task = test.json(TASK);
            assert_eq!(task["input_tokens"], 4);
            assert_eq!(task["output_tokens"], 2);
            assert_eq!(task["single_model_requests"], 2);
            assert_eq!(task["request_count_known"], true);
            assert_eq!(task["effort_distribution"], expected);
            assert_task_rebuild(&test, &task);
            let rebuilt = test.json(&options(TASK, &["--db", "usage.sqlite"]));
            assert_eq!(rebuilt["effort_distribution"], expected);
            let reversed = reverse_rebuild(&[&test.run]);
            assert_eq!(usage_result(&reversed), usage_result(&task));
            assert_eq!(reversed["effort_distribution"], expected);
        }
    }
}

#[test]
fn task_coverage_preserves_observations_across_runs_and_rebuild_orders() {
    for (reason, has_tool, record_count_known) in [
        ("missing_usage", true, false),
        ("missing_usage", false, false),
        ("missing_response_records", false, false),
        ("missing_request_latency,missing_timestamp", false, true),
        ("unknown_tool_status", true, true),
    ] {
        for reverse in [false, true] {
            let mut test = Desktop::new();
            let order = if reverse {
                [true, false]
            } else {
                [false, true]
            };
            let mut paths = Vec::new();
            for (index, complete_run) in order.into_iter().enumerate() {
                if index > 0 {
                    test.start_run();
                }
                if complete_run {
                    test.write(&response(1, "known", json!({"usage": {"input_tokens":5,"output_tokens":1,"cached_input_tokens":2}})));
                    test.json(&options(IMPORT, &["--from-ordinal", "1"]));
                    test.json(&["run", "end", "--status", "succeeded"]);
                } else {
                    if has_tool {
                        // Use a separate private source for the tool Run.
                        fs::write(test.root.join("tool.jsonl"), search(0, "first")).unwrap();
                        test.json(&[
                            "ingest",
                            "codex",
                            "--file",
                            "tool.jsonl",
                            "--source-anchor",
                            "tool-session",
                        ]);
                    }
                    test.json(&[
                        "run",
                        "end",
                        "--status",
                        "succeeded",
                        "--completeness",
                        "partial",
                        "--gap-reason",
                        reason,
                    ]);
                }
                paths.push(test.run.clone());
            }
            let task = test.json(TASK);
            assert_eq!(task["observed_input_tokens"], 5);
            assert_eq!(task["observed_output_tokens"], 1);
            assert_eq!(task["single_model_requests"], 1);
            // The second Run never supplied a reading. A latency or tool
            // gap alone leaves the legacy record count intact.
            crate::assert_uncovered_total(&task, 5, 1, 1);
            assert!(task["cache_read_input_tokens"].is_null());
            let cache = &task["metric_coverage"]["cache_read_input_tokens"];
            assert_eq!(cache["state"], "lower_bound");
            assert_eq!(cache["value"], 2);
            assert_eq!(task["request_count_known"], record_count_known);
            assert_task_rebuild(&test, &task);
            assert_eq!(
                usage_result(&reverse_rebuild(&[&paths[0], &paths[1]])),
                usage_result(&task)
            );
        }
    }
}

#[test]
fn desktop_format_recognition_is_independent_of_empty_selection() {
    for line in [
        search(10, "known"),
        r#"{"ordinal":10,"type":"response_item","payload":{"type":"message"}}"#.to_owned(),
    ] {
        let test = Desktop::new();
        test.write(&line);
        for range in [["--to-ordinal", "9"], ["--from-ordinal", "12"]] {
            let preview = test.json(&options(INSPECT, &range));
            assert_eq!(preview["source"], "codex_desktop_jsonl");
            assert_eq!(preview["events"], 0);
            assert_eq!(test.json(&options(IMPORT, &range))["events_written"], 0);
        }
    }
    let test = Desktop::new();
    test.write(r#"{"ordinal":10,"type":"response_item","payload":{"type":"unrecognized"}}"#);
    assert_rejected(
        test.command(&options(INSPECT, &["--to-ordinal", "9"])),
        "unsupported_codex_format",
    );
    test.write(&format!(
        "{}\n{}",
        search(10, "known"),
        r#"{"type":"thread.started","thread_id":"cli"}"#
    ));
    assert_rejected(
        test.command(&options(INSPECT, &["--to-ordinal", "9"])),
        "混用了",
    );
}
