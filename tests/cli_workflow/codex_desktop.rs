use std::fs;
use std::path::PathBuf;
use std::process::Output;

use serde_json::Value;

use super::{run_art, run_git, temp_dir};

struct Desktop {
    root: PathBuf,
    run: PathBuf,
}

impl Desktop {
    fn new() -> Self {
        let root = temp_dir("desktop");
        run_git(&root, &["init", "--template=", "-b", "main"]);
        let mut test = Self {
            root,
            run: PathBuf::new(),
        };
        test.start_run();
        test
    }

    fn start_run(&mut self) {
        let started = self.json(&[
            "run",
            "start",
            "--harness",
            "openai/codex/desktop",
            "--task",
            "demo",
        ]);
        self.run = started["jsonl_path"].as_str().unwrap().into();
    }

    fn command(&self, args: &[&str]) -> Output {
        let mut opts = vec!["--data-repo", "data", "--repo", "demo", "--json"];
        opts.extend_from_slice(args);
        run_art(&self.root, &self.root.join("config.json"), &opts)
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.command(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn write(&self, source: &str) {
        fs::write(self.root.join("private.jsonl"), source).unwrap();
    }

    fn events(&self) -> Vec<Value> {
        fs::read_to_string(&self.run)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for Desktop {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

const INSPECT: &[&str] = &["ingest", "inspect", "codex", "--file", "private.jsonl"];
const IMPORT: &[&str] = &["ingest", "codex", "--file", "private.jsonl"];
const TASK: &[&str] = &["report", "task", "demo"];

fn options<'a>(cmd: &[&'a str], flags: &[&'a str]) -> Vec<&'a str> {
    [cmd, flags].concat()
}

/// Exact synthetic reproducer from #9.
#[test]
fn desktop_response_and_its_snapshot_count_once_on_import_and_rebuild() {
    let test = Desktop::new();
    test.write(r#"{"ordinal":0,"type":"turn_context","payload":{"model":"demo","effort":"high"}}
{"ordinal":1,"type":"response_item","payload":{"type":"custom_tool_call","call_id":"a","name":"exec"}}
{"ordinal":2,"type":"token_usage_record","payload":{"response_id":"r","usage":{"input_tokens":12,"output_tokens":3}}}
{"ordinal":3,"type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"a"}}
{"ordinal":4,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12,"output_tokens":3}}}}"#);
    let dry = test.json(&options(INSPECT, &["--finalize"]));
    assert_eq!(dry["events"], 2);
    assert_eq!(dry["source"], "codex_desktop_jsonl");
    assert_eq!(dry["requests"], 1);
    assert_eq!(dry["tools"], 1);
    assert_eq!(test.events().len(), 1);
    let ingest = options(IMPORT, &["--finalize"]);
    assert_eq!(test.json(&ingest)["events_written"], 2);
    let before = fs::read(&test.run).unwrap();
    let replay = test.json(&ingest);
    assert_eq!(replay["events_written"], 0);
    assert_eq!(replay["events_skipped_duplicate"], 2);
    assert_eq!(fs::read(&test.run).unwrap(), before);
    let events = test.events();
    let request = events
        .iter()
        .find(|ev| ev["event_type"] == "request_completed")
        .unwrap();
    assert_eq!(request["model_id"], "demo");
    assert_eq!(request["effort"]["configured_effort"], "high");
    assert!(request["effort"]["requested_effort"].is_null());
    assert!(request["effort"]["reported_effort"].is_null());
    assert!(request["request_latency_ms"].is_null());
    let tool = events
        .iter()
        .find(|ev| ev["event_type"] == "tool_call_completed")
        .unwrap();
    assert_eq!(tool["tool_name"], "exec");
    assert_eq!(tool["status"], "unknown");
    test.json(&["run", "end", "--status", "succeeded"]);
    test.json(&["validate"]);
    assert_eq!(
        test.json(&["sync", "rebuild", "--db", "cache.sqlite"])["events_ingested"],
        4
    );
    let report = test.json(TASK);
    assert_eq!(report["single_model_requests"], 1);
    assert_eq!(report["tool_logical_calls"], 1);
    assert_eq!(report["total_tokens"], 15);
    assert_eq!(report["request_latency_known"], false);
    assert_eq!(report["complete_runs"], 0);
    assert_eq!(report["uncertain_coverage"], true);
    let gaps = test.json(&["report", "doctor"])["completeness_gaps"].clone();
    assert_eq!(gaps[0]["completeness"], "partial");
    assert!(
        gaps[0]["gap_reason"]
            .as_str()
            .unwrap()
            .contains("unknown_tool_status")
    );
}

#[test]
fn slices_keep_context_baseline_and_only_the_selected_calls_even_when_results_arrive_later() {
    let test = Desktop::new();
    // Every private value is synthetic, including all native join keys.
    let prefix = r#"{"ordinal":7,"type":"session_meta","payload":{"id":"SECRET-session","account":"SECRET-account","cwd":"/tmp/SECRET-work"}}
{"ordinal":8,"type":"turn_context","payload":{"turn_id":"SECRET-turn","model":"gpt-demo","effort":"low","cwd":"C:\\SECRET-work"}}
{"ordinal":9,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":120,"cached_input_tokens":10,"output_tokens":20,"reasoning_output_tokens":5}}}}
{"ordinal":10,"type":"response_item","payload":{"type":"function_call","call_id":"SECRET-old","name":"unselected"}}
{"ordinal":11,"timestamp":"2026-12-01T00:00:00.000Z","type":"response_item","payload":{"type":"custom_tool_call","call_id":"SECRET-a","id":"SECRET-item","name":"exec","status":"completed","input":"SECRET-command"}}
{"ordinal":12,"timestamp":"2026-12-01T00:00:00.010Z","type":"response_item","payload":{"type":"function_call","call_id":"SECRET-b","name":"lookup","arguments":"SECRET-args"}}
{"ordinal":13,"timestamp":"2026-12-01T00:00:00.012Z","type":"token_usage_record","payload":{"response_id":"SECRET-response","thread_id":"SECRET-thread","session_id":"SECRET-session","usage":{"input_tokens":12,"cached_input_tokens":4,"cache_write_input_tokens":1,"output_tokens":3,"reasoning_output_tokens":2,"total_tokens":15,"private":"SECRET"},"thread_token_usage":{"input_tokens":132},"turn_token_usage":{"input_tokens":12}}}
{"ordinal":14,"type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-old","output":"SECRET-previous"}}
{"ordinal":15,"type":"event_msg","payload":{"type":"token_count","info":{"last_token_usage":{"input_tokens":12,"output_tokens":3},"total_token_usage":{"input_tokens":132,"cached_input_tokens":14,"output_tokens":23,"reasoning_output_tokens":7}}}}
{"ordinal":16,"type":"response_item","payload":{"type":"message","content":[{"type":"output_text","text":"SECRET-body"}]}}
{"ordinal":17,"type":"turn_context","payload":{"model":"demo-2","effort":"high"}}
{"ordinal":18,"type":"token_usage_record","payload":{"response_id":"SECRET-next","usage":{"input_tokens":5,"cached_input_tokens":1,"cache_write_input_tokens":0,"output_tokens":2,"reasoning_output_tokens":1}}}
"#;
    let bounds = ["--from-ordinal", "11", "--to-ordinal", "18"];
    let preview = options(INSPECT, &bounds);
    let import = options(IMPORT, &bounds);
    test.write(&format!("{prefix}{{\"ordinal\":19,"));
    let initial = test.json(&preview);
    assert_eq!(initial["pending_tools"], 2);
    assert_eq!(initial["incomplete_tail"], true);
    assert_eq!(initial["last_ordinal"], 18);
    let written = test.json(&import);
    assert_eq!(written["events_written"], 2);
    assert_eq!(written["pending_tools"], 2);

    let tail = r#"{"ordinal":19,"timestamp":"2026-12-01T00:00:00.030Z","type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-b","success":false,"output":"SECRET-result"}}
{"ordinal":20,"timestamp":"2026-12-01T00:00:00.100Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"SECRET-a","output":"SECRET-Exit code 0"}}
{"ordinal":21,"type":"token_usage_record","payload":{"response_id":"SECRET-next","usage":{"input_tokens":5,"cached_input_tokens":1,"cache_write_input_tokens":0,"output_tokens":2,"reasoning_output_tokens":1}}}
{"ordinal":22,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":137,"cached_input_tokens":15,"output_tokens":25,"reasoning_output_tokens":8}}}}
{"ordinal":23,"type":"token_usage_record","payload":{"response_id":"SECRET-later","usage":{"input_tokens":1000,"output_tokens":100}}}"#;
    test.write(&format!("{prefix}{tail}"));
    let dry = test.json(&preview);
    assert_eq!(dry["pending_tools"], 1);
    assert_eq!(dry["tools"], 1);
    let next = test.json(&import);
    assert_eq!(next["producer_id"], written["producer_id"]);
    assert_eq!(next["events_written"], 1);
    assert_eq!(next["events_skipped_duplicate"], 2);
    assert_eq!(test.json(&import)["events_written"], 0);
    let finalized = options(&import, &["--finalize"]);
    assert_eq!(test.json(&finalized)["events_written"], 1);
    assert_eq!(test.json(&finalized)["events_written"], 0);
    // A duplicate response and a covering snapshot in the adjacent range
    // belong to the earlier consumption, as do the two delayed results.
    assert_eq!(
        test.json(&options(
            INSPECT,
            &["--from-ordinal", "19", "--to-ordinal", "22"]
        ))["events"],
        0
    );
    assert_eq!(
        test.json(&options(INSPECT, &["--from-ordinal", "19"]))["requests"],
        1
    );
    let events = test.events();
    let tool = |name| events.iter().find(|e| e["tool_name"] == name).unwrap();
    assert_eq!(tool("exec")["status"], "unknown");
    assert_eq!(tool("lookup")["status"], "failed");
    assert!(tool("lookup")["native_item_id"].is_null());
    let report = test.json(TASK);
    assert_eq!(report["single_model_requests"], 2);
    assert_eq!(report["total_tokens"], 22);
    assert_eq!(report["cache_read_input_tokens"], 5);
    assert_eq!(report["cache_write_input_tokens"], 1);
    assert_eq!(report["reasoning_output_tokens"], 3);
    assert_eq!(report["effort_distribution"]["openai/gpt-demo[low]"], 1);
    assert_eq!(report["effort_distribution"]["demo-2[high]"], 1);
    assert_eq!(report["tool_cumulative_time_ms"], 120);
    assert_eq!(report["tool_active_time_ms"], 100);
    for output in [
        initial,
        written,
        dry,
        next,
        report,
        test.json(&["report", "doctor"]),
    ] {
        assert!(!output.to_string().contains("SECRET"));
    }
    assert!(!fs::read_to_string(&test.run).unwrap().contains("SECRET"));
    test.json(&["validate"]);
}

#[test]
fn snapshot_only_slices_use_high_water_marks_and_distinguish_a_missing_baseline() {
    let source = r#"{"ordinal":31,"type":"turn_context","payload":{"model":"old"}}
{"ordinal":32,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":120,"output_tokens":10,"cached_input_tokens":5,"reasoning_output_tokens":3}}}}
{"ordinal":33,"type":"turn_context","payload":{"model":"next","effort":"medium"}}
{"ordinal":34,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":150,"output_tokens":20,"cached_input_tokens":8,"reasoning_output_tokens":5}}}}
{"ordinal":35,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":125,"output_tokens":13,"cached_input_tokens":5,"reasoning_output_tokens":4}}}}
{"ordinal":36,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":165,"output_tokens":30,"cached_input_tokens":10,"reasoning_output_tokens":8}}}}"#;
    for (from, known) in [("33", true), ("31", false)] {
        let test = Desktop::new();
        test.write(source);
        let flags = ["--from-ordinal", from];
        let dry = test.json(&options(INSPECT, &flags));
        assert_eq!(dry["requests"], 0);
        assert_eq!(dry["usage_summaries"], if known { 2 } else { 3 });
        let import = options(IMPORT, &flags);
        assert_eq!(test.json(&import)["events_written"], dry["events"]);
        assert_eq!(test.json(&import)["events_written"], 0);
        let report = test.json(TASK);
        assert_eq!(report["single_model_requests"], 0);
        assert_eq!(report["request_count_known"], false);
        assert_eq!(report["observed_input_tokens"], 45);
        assert_eq!(report["observed_output_tokens"], 20);
        if known {
            assert_eq!(report["total_tokens"], 65);
            assert_eq!(report["cache_read_input_tokens"], 5);
            assert_eq!(report["reasoning_output_tokens"], 5);
        } else {
            assert!(report["total_tokens"].is_null());
            assert!(
                report["coverage_warnings"]
                    .to_string()
                    .contains("missing_initial_baseline")
            );
        }
        let summary = test.json(&["report", "summary"]);
        assert_eq!(summary["total_requests"], 0);
        assert_eq!(summary["complete_runs"], 0);
        assert_eq!(test.json(&["run", "list"])[0]["completeness"], "partial");
    }
}

#[test]
fn unsupported_mixed_or_malformed_input_fails_closed_without_echoing_private_fields() {
    let test = Desktop::new();
    let before = fs::read(&test.run).unwrap();
    for (bad, expected) in [
        (
            r#"{"type":"SECRET","text":"SECRET"}"#,
            "unsupported_codex_format",
        ),
        (
            r#"{"type":"event_msg","payload":{"type":"SECRET"}}"#,
            "unsupported_codex_format",
        ),
        (
            r#"{"type":"response_item","payload":{"type":"SECRET"}}"#,
            "unsupported_codex_format",
        ),
        (
            r#"{"type":"turn.started"}
{"type":"turn_context","payload":{"model":"SECRET"}}"#,
            "CLI",
        ),
        (
            r#"{"type":"token_usage_record","payload":{"usage":{"input_tokens":"SECRET"}}}"#,
            "字段",
        ),
        (
            r#"{"type":"token_usage_record","payload":{"usage":{"input_tokens":1,"cached_input_tokens":2}}}"#,
            "cache_read",
        ),
        (
            r#"{"type":"response_item","payload":{"type":"function_call","name":"SECRET@example.org","call_id":"SECRET"}}"#,
            "不安全",
        ),
        (
            r#"{"ordinal":1,"type":"turn_context","payload":{"model":"demo"}}
{"ordinal":1,"type":"token_usage_record","payload":{}}"#,
            "ordinal",
        ),
        (
            r#"{"type":"turn_context","payload":{"model":"demo"}}
{"ordinal":1,"type":"token_usage_record","payload":{}}"#,
            "ordinal",
        ),
        (
            r#"{"type":"token_usage_record","payload":{"response_id":"SECRET","usage":{"input_tokens":1}}}
{"type":"token_usage_record","payload":{"response_id":"SECRET","usage":{"input_tokens":2}}}"#,
            "冲突",
        ),
        (
            r#"{"type":"session_meta","payload":{"id":"SECRET-A"}}
{"type":"session_meta","payload":{"id":"SECRET-B"}}"#,
            "会话",
        ),
        (
            r#"{"type":"response_item","payload":{"type":"function_call","call_id":"SECRET-a"}}
{"type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-a"}}
{"type":"response_item","payload":{"type":"function_call","call_id":"SECRET-a"}}"#,
            "冲突",
        ),
    ] {
        test.write(bad);
        for cmd in [INSPECT, IMPORT] {
            let out = test.command(cmd);
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            assert!(out.stdout.is_empty());
            let err: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(err["ok"], false);
            assert!(err["error"].as_str().unwrap().contains(expected), "{err}");
            assert!(!err.to_string().contains("SECRET"));
        }
        assert_eq!(fs::read(&test.run).unwrap(), before);
        assert!(!test.root.join("producers.json").exists());
    }
}

#[test]
fn partial_usage_keeps_observed_totals_and_late_responses_use_their_own_context() {
    let test = Desktop::new();
    test.write(r#"{"ordinal":0,"type":"turn_context","payload":{"turn_id":"SECRET-1","model":"first","effort":"low"}}
{"ordinal":1,"type":"turn_context","payload":{"model":"second"}}
{"ordinal":2,"type":"token_usage_record","payload":{"turn_id":"SECRET-1","response_id":"a","usage":{"input_tokens":12,"output_tokens":3}}}
{"ordinal":3,"type":"token_usage_record","payload":{"response_id":"b","usage":{"output_tokens":2}}}
{"ordinal":4,"type":"token_usage_record","payload":{"turn_id":"SECRET-unknown","response_id":"c","usage":{"input_tokens":0,"output_tokens":0}}}"#);
    assert_eq!(test.json(IMPORT)["events_written"], 3);
    let report = test.json(TASK);
    assert_eq!(report["effort_distribution"]["first[low]"], 1);
    assert_eq!(report["effort_distribution"]["second[unspecified]"], 1);
    assert_eq!(report["effort_distribution"]["unknown[unspecified]"], 1);
    assert_eq!(report["observed_input_tokens"], 12);
    assert!(report["input_tokens"].is_null());
    assert_eq!(report["output_tokens"], 5);
    assert!(report["total_tokens"].is_null());
    assert!(
        test.json(&["report", "doctor"])
            .to_string()
            .contains("missing_usage")
    );
    assert!(!fs::read_to_string(&test.run).unwrap().contains("SECRET"));
}

#[test]
fn an_earlier_snapshot_and_a_later_response_need_evidence_of_disjoint_usage() {
    let test = Desktop::new();
    let snapshot = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12,"output_tokens":3}}}}"#;
    let response = r#"{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"private","usage":{"input_tokens":12,"output_tokens":3}}}"#;
    test.write(snapshot);
    test.json(IMPORT);
    let before = fs::read(&test.run).unwrap();
    test.write(&format!("{snapshot}\n{response}"));
    // Counting both immutable records could bill for the same tokens twice.
    for cmd in [INSPECT, IMPORT] {
        let out = test.command(cmd);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous_usage_overlap"));
    }
    assert_eq!(before, fs::read(&test.run).unwrap());
    let proof = r#"{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":24,"output_tokens":6}}}}"#;
    test.write(&format!("{snapshot}\n{response}\n{proof}"));
    assert_eq!(test.json(IMPORT)["events_written"], 1);
    let task = test.json(TASK);
    assert_eq!(task["total_tokens"], 30);
    assert_eq!(task["single_model_requests"], 1);
    assert_eq!(task["request_count_known"], false);
    assert_eq!(test.json(&["report", "summary"])["total_requests"], 1);
}

#[test]
fn adjacent_slices_reject_usage_overlap_without_mutating_existing_events() {
    let test = Desktop::new();
    let prefix = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12,"output_tokens":3}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"private","usage":{"input_tokens":12,"output_tokens":3}}}"#;
    let start = &["--to-ordinal", "0"];
    // Import while only the first observation is available.
    test.write(prefix.lines().next().unwrap());
    assert_eq!(test.json(&options(IMPORT, start))["events_written"], 1);
    let before = fs::read(&test.run).unwrap();
    test.write(prefix);
    for cmd in [INSPECT, IMPORT] {
        for bounds in [&[][..], &["--from-ordinal", "1", "--to-ordinal", "1"]] {
            let out = test.command(&options(cmd, bounds));
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous_usage_overlap"));
        }
    }
    assert_eq!(fs::read(&test.run).unwrap(), before);
    assert_eq!(test.json(TASK)["total_tokens"], 15);

    let proof = r#"{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":24,"output_tokens":6}}}}"#;
    test.write(&format!("{prefix}\n{proof}"));
    // The full total is now known, but the snapshot-only 12/3 could fall
    // on either side of the lower bound. Keep the entire evidence interval.
    reject_usage(&test, &["--from-ordinal", "1", "--to-ordinal", "2"]);
    assert_eq!(test.json(IMPORT)["events_written"], 1);
    let total = test.json(TASK);
    assert_eq!(total["total_tokens"], 30);
    assert_eq!(total["single_model_requests"], 1);
    let replay = test.json(IMPORT);
    assert_eq!(replay["events_written"], 0);
    assert_eq!(replay["events_skipped_duplicate"], 2);
}

#[test]
fn a_fresh_session_counts_the_uncovered_part_of_its_first_snapshot() {
    let source = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private"}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"r","usage":{"input_tokens":12,"output_tokens":3}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":20,"output_tokens":5}}}}"#;
    let test = Desktop::new();
    test.write(source);
    assert_eq!(
        test.json(&options(IMPORT, &["--to-ordinal", "1"]))["events_written"],
        2
    );
    let partial = test.json(TASK);
    assert!(partial["total_tokens"].is_null());
    assert_eq!(partial["observed_input_tokens"], 12);
    assert_eq!(partial["observed_output_tokens"], 3);
    let summary = test.json(&options(INSPECT, &["--from-ordinal", "2"]));
    assert_eq!(summary["usage_summaries"], 1);
    assert!(
        !summary["gap_reasons"]
            .to_string()
            .contains("missing_initial_baseline")
    );
    assert!(
        summary["gap_reasons"]
            .to_string()
            .contains("unattributed_snapshot_usage")
    );
    assert_eq!(test.json(IMPORT)["events_written"], 1);
    let report = test.json(TASK);
    assert_eq!(report["total_tokens"], 25);
    assert_eq!(report["single_model_requests"], 1);
    let replay = test.json(IMPORT);
    assert_eq!(replay["events_written"], 0);
    assert_eq!(replay["events_skipped_duplicate"], 2);
}

#[test]
fn native_search_is_counted_and_unmapped_native_tools_leave_a_coverage_gap() {
    let test = Desktop::new();
    let search = r#"{"ordinal":0,"timestamp":"2026-12-01T00:00:00Z","type":"response_item","payload":{"type":"web_search_call","id":"SECRET-native","status":"completed","action":{"type":"search","query":"SECRET-query"},"output":"SECRET-result"}}"#;
    test.write(search);
    let preview = test.json(INSPECT);
    assert_eq!(preview["tools"], 1);
    assert!(
        preview["gap_reasons"]
            .to_string()
            .contains("missing_timestamp")
    );
    assert_eq!(test.json(IMPORT)["events_written"], 1);
    assert_eq!(test.events()[1]["tool_name"], "web_search");
    assert_eq!(test.events()[1]["status"], "succeeded");
    assert!(test.events()[1]["started_at_ms"].is_null());
    assert!(test.events()[1]["native_item_id"].is_null());
    assert_eq!(test.json(TASK)["tool_logical_calls"], 1);

    let unsupported = r#"{"ordinal":1,"type":"response_item","payload":{"type":"image_generation_call","id":"SECRET-image","status":"completed","revised_prompt":"SECRET-prompt","result":"SECRET-result"}}
{"ordinal":2,"type":"response_item","payload":{"type":"local_shell_call","id":"SECRET-shell","action":{"command":["SECRET-command"]}}}
{"ordinal":3,"type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-shell","output":"SECRET-shell-output"}}
{"ordinal":4,"type":"response_item","payload":{"type":"tool_search_call","arguments":{"query":"SECRET-tool-search"}}}
{"ordinal":5,"type":"response_item","payload":{"type":"tool_search_output","tools":[{"name":"SECRET-tool"}]}}"#;
    test.write(&format!("{search}\n{unsupported}"));
    assert_eq!(test.json(IMPORT)["events_written"], 3);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    test.json(&["run", "end", "--status", "succeeded"]);
    test.json(&["validate"]);
    let task = test.json(TASK);
    assert_eq!(task["tool_logical_calls"], 4);
    assert_eq!(task["complete_runs"], 0);
    assert!(
        test.json(&["report", "doctor"])
            .to_string()
            .contains("unsupported_tool_type")
    );
    assert!(!fs::read_to_string(&test.run).unwrap().contains("SECRET"));
}

#[test]
fn repeated_tool_results_must_agree_even_after_the_selected_range() {
    let test = Desktop::new();
    let call = r#"{"ordinal":0,"type":"response_item","payload":{"type":"function_call","call_id":"SECRET-call","name":"lookup","arguments":"SECRET-args"}}"#;
    let result = r#"{"ordinal":1,"type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-call","success":true,"output":"SECRET-first"}}"#;
    let source = format!("{call}\n{result}");
    test.write(&source);
    let range = &["--to-ordinal", "0"];
    let import = options(IMPORT, range);
    assert_eq!(test.json(&import)["events_written"], 1);
    let original = fs::read(&test.run).unwrap();
    let duplicate = r#"{"ordinal":2,"type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-call","success":true,"output":"SECRET-duplicate"}}"#;
    test.write(&format!("{source}\n{duplicate}"));
    assert_eq!(test.json(&import)["events_skipped_duplicate"], 1);
    assert_eq!(test.json(&options(INSPECT, range))["tools"], 1);
    for conflict in [
        duplicate.replace("true", "false"),
        duplicate.replace("function_call_output", "custom_tool_call_output"),
    ] {
        test.write(&format!("{source}\n{conflict}"));
        for cmd in [INSPECT, IMPORT] {
            for bounds in [&[][..], &range[..]] {
                let out = test.command(&options(cmd, bounds));
                assert_eq!(out.status.code(), Some(2), "{out:?}");
                let stderr = String::from_utf8_lossy(&out.stderr);
                assert!(
                    stderr.contains("工具结果") && stderr.contains("冲突"),
                    "{out:?}"
                );
                assert!(!stderr.contains("SECRET"), "{out:?}");
            }
        }
        assert_eq!(fs::read(&test.run).unwrap(), original);
    }
    let repeated_call = call.replace(r#""ordinal":0"#, r#""ordinal":2"#);
    test.write(&format!("{source}\n{repeated_call}"));
    for cmd in [INSPECT, IMPORT] {
        let out = test.command(&options(cmd, range));
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("调用标识冲突"));
    }
    assert_eq!(fs::read(&test.run).unwrap(), original);
}

#[test]
fn only_fully_observed_token_subsets_are_totals() {
    let test = Desktop::new();
    let first = r#"{"ordinal":0,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":10,"cached_input_tokens":3,"cache_write_input_tokens":2,"output_tokens":6,"reasoning_output_tokens":4}}}"#;
    let second = r#"{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"b","usage":{"input_tokens":20,"output_tokens":8}}}"#;
    test.write(&format!("{first}\n{second}"));
    assert_eq!(test.json(IMPORT)["events_written"], 2);
    let report = test.json(TASK);
    assert_eq!(report["input_tokens"], 30);
    assert_eq!(report["output_tokens"], 14);
    assert_eq!(report["total_tokens"], 44);
    assert_eq!(report.get("cache_read_input_tokens"), Some(&Value::Null));
    assert_eq!(report.get("cache_write_input_tokens"), Some(&Value::Null));
    assert_eq!(report.get("reasoning_output_tokens"), Some(&Value::Null));

    // A missing field affects its own dimension. An explicit zero is evidence.
    let known_zero = Desktop::new();
    let second = second.replace(
        "\"output_tokens\":8",
        "\"cached_input_tokens\":0,\"output_tokens\":8,\"reasoning_output_tokens\":0",
    );
    known_zero.write(&format!("{first}\n{second}"));
    known_zero.json(IMPORT);
    let report = known_zero.json(TASK);
    assert_eq!(report["cache_read_input_tokens"], 3);
    assert_eq!(report["reasoning_output_tokens"], 4);
    assert!(report["cache_write_input_tokens"].is_null());
}

const OVERLAP: &str = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12,"output_tokens":3}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"SECRET-A","usage":{"input_tokens":12,"output_tokens":3}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":24,"output_tokens":6}}}}
{"ordinal":3,"type":"token_usage_record","payload":{"response_id":"SECRET-B","usage":{"input_tokens":12,"output_tokens":3}}}
{"ordinal":4,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":24,"output_tokens":6}}}}"#;

fn reject_usage(test: &Desktop, flags: &[&str]) {
    let before = fs::read(&test.run).unwrap();
    for cmd in [INSPECT, IMPORT] {
        let out = test.command(&options(cmd, flags));
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous_usage_overlap"));
    }
    assert_eq!(fs::read(&test.run).unwrap(), before);
}

#[test]
fn final_cumulative_evidence_cannot_be_added_to_the_responses_it_covers() {
    for mode in ["full", "slices", "finalized"] {
        let test = Desktop::new();
        test.write(OVERLAP);
        match mode {
            "slices" => {
                test.json(&options(IMPORT, &["--to-ordinal", "2"]));
                test.json(&options(
                    IMPORT,
                    &["--from-ordinal", "3", "--to-ordinal", "4"],
                ));
            }
            "finalized" => {
                test.write(&format!(
                    "{OVERLAP}\n{}",
                    r#"{"ordinal":5,"type":"event_msg","payload":{"type":"task_complete"}}"#
                ));
                test.json(&options(IMPORT, &["--finalize"]));
            }
            _ => {
                test.json(IMPORT);
            }
        }
        let report = test.json(TASK);
        assert_eq!(report["input_tokens"], 24, "{mode}");
        assert_eq!(report["output_tokens"], 6, "{mode}");
        assert_eq!(report["single_model_requests"], 2, "{mode}");
        assert_eq!(test.json(IMPORT)["events_written"], 0, "{mode}");
        assert_eq!(test.json(&["validate"])["events_checked"], 3);
        assert_eq!(
            test.json(&["sync", "rebuild", "--db", "test.sqlite"])["events_ingested"],
            3
        );
    }

    let test = Desktop::new();
    let before_final = OVERLAP.rsplit_once('\n').unwrap().0;
    test.write(before_final);
    reject_usage(&test, &["--to-ordinal", "2"]);
    reject_usage(&test, &["--to-ordinal", "2", "--finalize"]);
}

#[test]
fn a_fully_covered_checkpoint_keeps_later_independent_growth_sliceable() {
    let source = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12,"output_tokens":3}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"A","usage":{"input_tokens":12,"output_tokens":3}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12,"output_tokens":3}}}}
{"ordinal":3,"type":"token_usage_record","payload":{"response_id":"B","usage":{"input_tokens":12,"output_tokens":3}}}
{"ordinal":4,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":25,"output_tokens":7}}}}"#;
    let test = Desktop::new();
    test.write(source);
    assert_eq!(
        test.json(&options(IMPORT, &["--to-ordinal", "2"]))["events_written"],
        1
    );
    assert_eq!(test.json(TASK)["total_tokens"], 15);
    assert_eq!(
        test.json(&options(IMPORT, &["--from-ordinal", "3"]))["events_written"],
        2
    );
    assert_eq!(test.json(TASK)["total_tokens"], 32);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
}

#[test]
fn existing_aggregate_is_checked_when_later_detail_would_change_it() {
    let test = Desktop::new();
    test.write(
        OVERLAP
            .lines()
            .take(3)
            .collect::<Vec<_>>()
            .join("\n")
            .as_str(),
    );
    assert_eq!(test.json(IMPORT)["events_written"], 2);
    assert_eq!(test.json(TASK)["total_tokens"], 30);
    let before = fs::read(&test.run).unwrap();
    test.write(OVERLAP);
    assert_eq!(test.json(INSPECT)["requests"], 2);
    let events = test.events();
    let run_id = events[0]["run_id"].as_str().unwrap();
    let month = test
        .run
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    for args in [
        IMPORT.to_vec(),
        options(IMPORT, &["--from-ordinal", "3"]),
        options(
            IMPORT,
            &[
                "--from-ordinal",
                "3",
                "--run",
                run_id,
                "--year-month",
                month,
            ],
        ),
    ] {
        let out = test.command(&args);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous_usage_overlap"));
        assert_eq!(fs::read(&test.run).unwrap(), before);
    }
}

#[test]
fn growing_source_checks_usage_published_to_an_earlier_run() {
    let prefix = OVERLAP.lines().take(3).collect::<Vec<_>>().join("\n");
    let generated = &[][..];
    let explicit = &["--producer-id", "shared-source"][..];
    let other = &["--producer-id", "second-producer"][..];
    for (prior_producer, next_producer) in [
        (generated, generated),
        (explicit, explicit),
        (explicit, other),
        (explicit, generated),
    ] {
        let mut test = Desktop::new();
        test.write(&prefix);
        let left = [IMPORT, &["--to-ordinal", "2"], prior_producer].concat();
        assert_eq!(test.json(&left)["events_written"], 2);
        test.json(&["run", "end", "--status", "succeeded"]);
        let prior_run = test.run.clone();
        let published = fs::read(&prior_run).unwrap();

        test.write(OVERLAP);
        test.start_run();
        let before = fs::read(&test.run).unwrap();
        let right = [IMPORT, &["--from-ordinal", "3"], next_producer].concat();
        let out = test.command(&right);
        assert_eq!(
            out.status.code(),
            Some(2),
            "{prior_producer:?} {next_producer:?}: {out:?}"
        );
        assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous_usage_overlap"));
        assert_eq!(fs::read(&test.run).unwrap(), before);
        assert_eq!(fs::read(&prior_run).unwrap(), published);

        let mut complete = Desktop::new();
        complete.write(OVERLAP);
        assert_eq!(complete.json(&left)["events_written"], 1);
        complete.json(&["run", "end", "--status", "succeeded"]);
        complete.start_run();
        assert_eq!(complete.json(&right)["events_written"], 1);
        assert_eq!(complete.json(&right)["events_written"], 0);
        let task = complete.json(TASK);
        assert_eq!(task["total_tokens"], 30);
        assert_eq!(task["single_model_requests"], 2);
    }
}

#[test]
fn different_summary_ordinals_still_cannot_credit_the_same_snapshot_interval() {
    let source = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private"}}
{"ordinal":1,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12}}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":20,"output_tokens":5}}}}"#;
    let right = options(IMPORT, &["--from-ordinal", "2"]);
    let mut test = Desktop::new();
    test.write(source);
    test.json(IMPORT);
    for open_new_run in [false, true] {
        if open_new_run {
            test.json(&["run", "end", "--status", "succeeded"]);
            test.start_run();
        }
        let before = fs::read(&test.run).unwrap();
        let out = test.command(&right);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous_usage_overlap"));
        assert_eq!(fs::read(&test.run).unwrap(), before);
        assert_eq!(test.json(TASK)["total_tokens"], 25);
    }

    let mut split = Desktop::new();
    split.write(source);
    split.json(&options(IMPORT, &["--to-ordinal", "1"]));
    split.json(&["run", "end", "--status", "succeeded"]);
    split.start_run();
    split.json(&right);
    let report = split.json(TASK);
    assert_eq!(report["input_tokens"], 20);
    assert!(report["output_tokens"].is_null());
}

#[test]
fn residuals_are_reconciled_for_all_five_token_fields() {
    let test = Desktop::new();
    test.write(r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":2,"cached_input_tokens":4,"cache_write_input_tokens":3,"reasoning_output_tokens":1}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":10,"output_tokens":2,"cached_input_tokens":4,"cache_write_input_tokens":3,"reasoning_output_tokens":1}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":20,"output_tokens":4,"cached_input_tokens":4,"cache_write_input_tokens":3,"reasoning_output_tokens":1}}}}"#);
    test.json(IMPORT);
    let task = test.json(TASK);
    for (field, expected) in [
        ("input_tokens", 20),
        ("output_tokens", 4),
        ("cache_read_input_tokens", 4),
        ("cache_write_input_tokens", 3),
        ("reasoning_output_tokens", 1),
        ("single_model_requests", 1),
    ] {
        assert_eq!(task[field], expected, "{field}");
    }
}

#[test]
fn late_disclosure_uses_zero_origin_but_cannot_allocate_across_a_missing_boundary() {
    let source = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private"}}
{"ordinal":1,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12}}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":20,"output_tokens":5}}}}"#;
    for (flags, input, output) in [
        (&[][..], 20, Some(5)),
        (&["--from-ordinal", "0", "--to-ordinal", "1"][..], 12, None),
        (&["--from-ordinal", "2"][..], 8, None),
    ] {
        let test = Desktop::new();
        test.write(source);
        let import = options(IMPORT, flags);
        test.json(&import);
        let task = test.json(TASK);
        assert_eq!(task["input_tokens"], input, "{flags:?}");
        assert_eq!(task["output_tokens"].as_u64(), output, "{flags:?}");
        assert_eq!(task["observed_output_tokens"].as_u64(), output, "{flags:?}");
        assert_eq!(test.json(&import)["events_written"], 0);
    }
}

#[test]
fn snapshot_residual_crossing_either_edge_leaves_slice_usage_unknown() {
    let first_late = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private"}}
{"ordinal":1,"type":"event_msg","payload":{"type":"task_started"}}
{"ordinal":2,"type":"event_msg","payload":{"type":"task_complete"}}
{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":20,"output_tokens":5}}}}"#;
    let test = Desktop::new();
    test.write(first_late);
    test.json(&options(IMPORT, &["--from-ordinal", "3"]));
    let task = test.json(TASK);
    assert!(task["total_tokens"].is_null(), "{task}");
    assert!(task["observed_input_tokens"].is_null(), "{task}");

    let crosses_cut = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"output_tokens":0}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":3,"output_tokens":1}}}
{"ordinal":2,"type":"turn_context","payload":{"model":"demo"}}
{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":5}}}}"#;
    for (bounds, observed_input, observed_output) in [
        (&["--to-ordinal", "2"][..], Some(3), Some(1)),
        (&["--from-ordinal", "3"][..], None, None),
    ] {
        let test = Desktop::new();
        test.write(crosses_cut);
        let import = options(IMPORT, bounds);
        test.json(&import);
        assert_eq!(test.json(&import)["events_written"], 0);
        let task = test.json(TASK);
        assert!(task["total_tokens"].is_null(), "{bounds:?}: {task}");
        assert_eq!(task["request_count_known"], false, "{bounds:?}: {task}");
        assert_eq!(task["observed_input_tokens"].as_u64(), observed_input);
        assert_eq!(task["observed_output_tokens"].as_u64(), observed_output);
        test.json(&["validate"]);
    }
    let test = Desktop::new();
    test.write(crosses_cut);
    test.json(IMPORT);
    assert_eq!(test.json(TASK)["total_tokens"], 15);
}

#[test]
fn moving_either_slice_edge_preserves_confirmed_snapshot_growth() {
    let before_cut = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"output_tokens":0}}}}
{"ordinal":1,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":5}}}}
{"ordinal":2,"type":"turn_context","payload":{"model":"demo"}}
{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":15,"output_tokens":4}}}}"#;
    let after_cut = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"output_tokens":0}}}}
{"ordinal":1,"type":"turn_context","payload":{"model":"demo"}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":5}}}}
{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":15,"output_tokens":4}}}}"#;
    for (source, edge, narrow, wide, observed) in [
        (before_cut, "--to-ordinal", "1", "2", 5),
        (after_cut, "--from-ordinal", "3", "2", 10),
    ] {
        for (bound, complete) in [(narrow, true), (wide, false)] {
            let test = Desktop::new();
            test.write(source);
            let import = options(IMPORT, &[edge, bound]);
            test.json(&import);
            assert_eq!(test.json(&import)["events_written"], 0);
            let report = test.json(TASK);
            assert_eq!(report["observed_input_tokens"], observed, "{edge} {bound}");
            assert_eq!(
                report["input_tokens"].as_u64(),
                complete.then_some(observed)
            );
            assert!(report["output_tokens"].is_null());
            test.json(&["validate"]);
        }
    }
}

#[test]
fn a_late_response_can_resolve_an_existing_gap_without_a_positive_summary() {
    let prefix = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"output_tokens":0}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":3,"output_tokens":1}}}
{"ordinal":2,"type":"turn_context","payload":{"model":"demo"}}
{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":5}}}}"#;
    let tail = r#"{"ordinal":4,"type":"token_usage_record","payload":{"response_id":"b","usage":{"input_tokens":7,"output_tokens":4}}}
{"ordinal":5,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":5}}}}"#;
    let complete = format!("{prefix}\n{tail}");
    let left = options(IMPORT, &["--to-ordinal", "2"]);
    let replay = Desktop::new();
    replay.write(prefix);
    assert_eq!(replay.json(&left)["events_written"], 2);
    let partial = replay.json(TASK);
    assert_eq!(partial["observed_input_tokens"], 3);
    assert!(partial["total_tokens"].is_null());
    assert_eq!(partial["request_count_known"], false);
    let published = fs::read(&replay.run).unwrap();

    replay.write(&complete);
    assert_eq!(replay.json(&left)["events_written"], 1);
    assert_eq!(replay.json(&left)["events_written"], 0);
    assert!(fs::read(&replay.run).unwrap().starts_with(&published));
    let fresh = Desktop::new();
    fresh.write(&complete);
    assert_eq!(fresh.json(&left)["events_written"], 1);
    for (test, input, output, requests) in [(&replay, 3, 1, 1), (&fresh, 3, 1, 1)] {
        let report = test.json(TASK);
        assert_eq!(report["input_tokens"], input);
        assert_eq!(report["output_tokens"], output);
        assert_eq!(report["single_model_requests"], requests);
        assert_eq!(report["request_count_known"], true);
    }

    assert_eq!(replay.json(IMPORT)["events_written"], 1);
    assert_eq!(replay.json(IMPORT)["events_written"], 0);
    fresh.json(IMPORT);
    assert_eq!(fresh.json(TASK)["total_tokens"], 15);
    replay.json(&["validate"]);
    replay.json(&["sync", "rebuild", "--db", "resolved.sqlite"]);
    let events = fs::read_to_string(&replay.run).unwrap();
    let records: Vec<agent_run_tracker::schema::EventEnvelope> = events
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for mut order in [records.clone(), records.into_iter().rev().collect()] {
        let mut db = agent_run_tracker::store::TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&order).unwrap();
        order.reverse();
        assert_eq!(db.ingest_events(&order).unwrap(), 0);
        let report = db.task_summary("demo").unwrap();
        assert_eq!(report.total_tokens, Some(15));
        assert_eq!(report.single_model_requests, 2);
        assert!(report.request_count_known);
    }
}

#[test]
fn a_resumed_snapshot_adds_only_growth_that_cannot_overlap_a_response() {
    let source = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private","missing_initial_baseline":true}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":10,"output_tokens":2}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":6,"output_tokens":1}}}}
{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":2}}}}"#;
    let growth = source.replace(
        "\"total_token_usage\":{\"input_tokens\":10,\"output_tokens\":2}",
        "\"total_token_usage\":{\"input_tokens\":106,\"output_tokens\":21}",
    );
    let (prefix, end) = growth.rsplit_once('\n').unwrap();
    let intermediate = r#"{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":11,"output_tokens":2}}}}"#;
    let multi_reading = format!(
        "{prefix}\n{intermediate}\n{}",
        end.replacen("\"ordinal\":3", "\"ordinal\":4", 1)
    );
    for (source, input, output) in [
        (source, 10, 2),
        (growth.as_str(), 100, 20),
        (multi_reading.as_str(), 100, 20),
    ] {
        for mode in ["full", "slices", "finalized"] {
            let test = Desktop::new();
            test.write(source);
            match mode {
                "slices" => {
                    test.json(&options(IMPORT, &["--to-ordinal", "2"]));
                    test.json(&options(IMPORT, &["--from-ordinal", "3"]));
                }
                "finalized" => {
                    test.json(&options(IMPORT, &["--finalize"]));
                }
                _ => {
                    test.json(IMPORT);
                }
            }
            let task = test.json(TASK);
            assert!(task["total_tokens"].is_null(), "{mode}: {task}");
            assert_eq!(task["observed_input_tokens"], input, "{mode}: {task}");
            assert_eq!(task["observed_output_tokens"], output, "{mode}: {task}");
            assert_eq!(task["single_model_requests"], 1, "{mode}: {task}");
            test.json(&["validate"]);
        }
    }

    let growth_only = Desktop::new();
    growth_only.write(&growth);
    growth_only.json(&options(IMPORT, &["--from-ordinal", "3"]));
    let growth = growth_only.json(TASK);
    assert_eq!(growth["observed_input_tokens"], 90);
    assert_eq!(growth["observed_output_tokens"], 18);
    assert!(growth["total_tokens"].is_null());
}

#[test]
fn ambiguous_usage_in_the_prefix_does_not_block_a_tool_only_range() {
    let test = Desktop::new();
    test.write(r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12,"output_tokens":3}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"private","usage":{"input_tokens":12,"output_tokens":3}}}
{"ordinal":2,"type":"response_item","payload":{"type":"function_call","call_id":"x","name":"lookup"}}
{"ordinal":3,"type":"response_item","payload":{"type":"function_call_output","call_id":"x","success":true}}"#);
    reject_usage(&test, &["--from-ordinal", "1", "--to-ordinal", "1"]);
    let flags = &["--from-ordinal", "2", "--to-ordinal", "3"];
    let inspect = test.json(&options(INSPECT, flags));
    assert_eq!(inspect["events"], 1);
    assert_eq!(inspect["tools"], 1);
    assert_eq!(inspect["requests"], 0);
    assert_eq!(test.json(&options(IMPORT, flags))["events_written"], 1);
    assert_eq!(test.events()[1]["status"], "succeeded");
    assert_eq!(test.json(&options(IMPORT, flags))["events_written"], 0);
}

#[test]
fn a_responses_model_takes_precedence_and_effort_belongs_to_its_turn() {
    let test = Desktop::new();
    test.write(r#"{"ordinal":0,"type":"turn_context","payload":{"turn_id":"old","model":"gpt-selected","effort":"high"}}
{"ordinal":1,"type":"turn_context","payload":{"turn_id":"new","model":"gpt-new","effort":"low"}}
{"ordinal":2,"type":"token_usage_record","payload":{"turn_id":"old","response_id":"r1","model":"gpt-actual","usage":{"input_tokens":3,"output_tokens":1}}}
{"ordinal":3,"type":"token_usage_record","payload":{"turn_id":"old","response_id":"r2","usage":{"input_tokens":3,"output_tokens":1}}}
{"ordinal":4,"type":"token_usage_record","payload":{"turn_id":"unknown","response_id":"r3","model":"gpt-other","usage":{"input_tokens":3,"output_tokens":1}}}"#);
    test.json(IMPORT);
    let counts = &test.json(TASK)["effort_distribution"];
    for model in [
        "openai/gpt-actual[high]",
        "openai/gpt-selected[high]",
        "openai/gpt-other[unspecified]",
    ] {
        assert_eq!(counts[model], 1, "{model}");
    }
}

#[test]
fn web_search_updates_are_reconciled_by_private_item_id() {
    let test = Desktop::new();
    let search = |ordinal, id, status| {
        serde_json::json!({
        "ordinal":ordinal,
        "type":"response_item",
        "payload":{"type":"web_search_call","id":id,"status":status,"action":{"query":"SECRET-query"}}
    }).to_string()
    };
    let start = search(0, "SECRET-a", "in_progress");
    let completed = search(1, "SECRET-a", "completed");
    let duplicate = search(2, "SECRET-a", "completed");
    let other = search(3, "SECRET-b", "completed");
    test.write(&start);
    let range = &["--to-ordinal", "0"];
    assert_eq!(test.json(&options(INSPECT, range))["pending_tools"], 1);
    test.write(&format!("{start}\n{completed}\n{duplicate}\n{other}"));
    assert_eq!(test.json(INSPECT)["tools"], 2);
    assert_eq!(test.json(&options(IMPORT, range))["events_written"], 1);
    assert_eq!(test.json(IMPORT)["events_written"], 1);
    assert_eq!(test.json(TASK)["tool_logical_calls"], 2);
    let prior = fs::read_to_string(&test.run).unwrap();
    assert!(!prior.contains("SECRET"));
    let failed = search(4, "SECRET-a", "failed");
    test.write(&format!(
        "{start}\n{completed}\n{duplicate}\n{other}\n{failed}"
    ));
    for cmd in [INSPECT, IMPORT] {
        let out = test.command(&options(cmd, range));
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("工具结果状态冲突"));
        assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
    }
    assert_eq!(fs::read_to_string(&test.run).unwrap(), prior);
    let without_id = |ordinal| {
        serde_json::json!({
            "ordinal":ordinal,"type":"response_item",
            "payload":{"type":"web_search_call","status":"completed"}
        })
    };
    test.write(&format!(
        "{start}\n{completed}\n{duplicate}\n{other}\n{}\n{}",
        without_id(4),
        without_id(5)
    ));
    assert_eq!(test.json(IMPORT)["events_written"], 2);
    assert_eq!(test.json(TASK)["tool_logical_calls"], 4);
}

#[test]
fn legacy_mcp_completion_supplies_terminal_evidence_for_the_same_call() {
    for (result, expected, opposite) in [
        (r#"{"Err":"SECRET-error"}"#, "failed", "true"),
        (
            r#"{"Ok":{"isError":true,"content":[{"type":"text","text":"SECRET-failure"}]}}"#,
            "failed",
            "true",
        ),
        (r#"{"Ok":{"is_error":true,"content":[]}}"#, "failed", "true"),
        (
            r#"{"Ok":{"isError":false,"content":[{"type":"text","text":"SECRET-success"}]}}"#,
            "succeeded",
            "false",
        ),
        (r#"{"Ok":{"content":[]}}"#, "succeeded", "false"),
    ] {
        let test = Desktop::new();
        let call = r#"{"ordinal":0,"type":"response_item","payload":{"type":"function_call","call_id":"SECRET-call","name":"lookup","arguments":"SECRET-args"}}"#;
        let end = format!(
            r#"{{"ordinal":1,"type":"event_msg","payload":{{"type":"mcp_tool_call_end","call_id":"SECRET-call","invocation":{{"arguments":"SECRET-argument"}},"result":{result}}}}}"#
        );
        let output = r#"{"ordinal":2,"type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-call","output":"SECRET-output"}}"#;
        test.write(&format!("{call}\n{end}\n{output}"));
        let flags = &["--to-ordinal", "0"];
        assert_eq!(test.json(&options(IMPORT, flags))["events_written"], 1);
        assert_eq!(test.events()[1]["status"], expected);
        assert_eq!(test.json(TASK)["tool_logical_calls"], 1);
        let before = fs::read_to_string(&test.run).unwrap();
        assert!(!before.contains("SECRET"));
        // A legacy end event can appear after the unstructured output.
        let earlier_output = output.replace(r#""ordinal":2"#, r#""ordinal":1"#);
        let later_end = end.replace(r#""ordinal":1"#, r#""ordinal":2"#);
        test.write(&format!("{call}\n{earlier_output}\n{later_end}"));
        assert_eq!(test.json(&options(INSPECT, flags))["tools"], 1);
        assert_eq!(test.json(&options(IMPORT, flags))["events_written"], 0);
        let conflicting = output.replace(
            r#""output":"SECRET-output""#,
            &format!(r#""success":{opposite}"#),
        );
        test.write(&format!("{call}\n{end}\n{conflicting}"));
        for cmd in [INSPECT, IMPORT] {
            let out = test.command(&options(cmd, flags));
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("工具结果状态冲突"));
            assert!(!String::from_utf8_lossy(&out.stderr).contains("SECRET"));
        }
        assert_eq!(fs::read_to_string(&test.run).unwrap(), before);
    }
}

#[test]
fn growing_tool_logs_replay_unknown_outcomes_until_terminal_evidence_arrives() {
    let mcp = r#"{"ordinal":0,"type":"response_item","payload":{"type":"function_call","name":"lookup","call_id":"SECRET-call"}}
{"ordinal":1,"type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-call","output":"SECRET-output"}}"#;
    let mcp_failure = r#"{"ordinal":2,"type":"event_msg","payload":{"type":"mcp_tool_call_end","call_id":"SECRET-call","result":{"Err":"SECRET-error"}}}"#;
    let mcp_conflict = r#"{"ordinal":3,"type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-call","success":true}}"#;
    let search = r#"{"ordinal":0,"type":"response_item","payload":{"type":"web_search_call","id":"SECRET-search"}}"#;
    let search_success = r#"{"ordinal":1,"type":"response_item","payload":{"type":"web_search_call","id":"SECRET-search","status":"completed"}}"#;
    let search_conflict = r#"{"ordinal":2,"type":"response_item","payload":{"type":"web_search_call","id":"SECRET-search","status":"failed"}}"#;
    for (prefix, terminal, conflict, status) in [
        (mcp, mcp_failure, mcp_conflict, "failed"),
        (search, search_success, search_conflict, "succeeded"),
    ] {
        let test = Desktop::new();
        let range = &["--to-ordinal", "0"];
        let preview = options(INSPECT, range);
        let ingest = options(IMPORT, range);
        test.write(prefix);
        assert_eq!(test.json(&preview)["pending_tools"], 1, "{status}");
        let original = fs::read(&test.run).unwrap();
        assert_eq!(test.json(&ingest)["events_written"], 0, "{status}");
        assert_eq!(fs::read(&test.run).unwrap(), original);

        let complete = format!("{prefix}\n{terminal}");
        test.write(&complete);
        assert_eq!(test.json(&preview)["pending_tools"], 0);
        assert_eq!(test.json(&ingest)["events_written"], 1);
        assert_eq!(test.json(&ingest)["events_written"], 0);
        test.json(&["validate"]);
        test.json(&["sync", "rebuild", "--db", "tool.sqlite"]);
        let db = rusqlite::Connection::open(test.root.join("tool.sqlite")).unwrap();
        let indexed: (i64, String) = db
            .query_row("SELECT COUNT(*), MIN(status) FROM tool_calls", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })
            .unwrap();
        assert_eq!(indexed, (1, status.to_owned()));
        assert_eq!(test.json(TASK)["tool_logical_calls"], 1);
        let saved = fs::read_to_string(&test.run).unwrap();
        assert!(!saved.contains("SECRET"));

        test.write(&format!("{complete}\n{conflict}"));
        for args in [&preview, &ingest] {
            let out = test.command(args);
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("工具结果状态冲突"));
        }
        assert_eq!(fs::read_to_string(&test.run).unwrap(), saved);
    }
}

#[test]
fn waiting_finalization_and_cli_compatibility() {
    let test = Desktop::new();
    for waiting in [
        "\u{feff}\n",
        r#"{"type":"thread.started","thread_id":"private"}"#,
        r#"{"type":"turn.started"}"#,
        r#"{"type":"session_meta","payload":{"id":"private"}}"#,
        r#"{"type":"event_msg","payload":{"type":"token_count","info":null}}"#,
    ] {
        test.write(waiting);
        assert_eq!(test.json(INSPECT)["events"], 0);
        assert_eq!(test.json(IMPORT)["events_written"], 0);
    }
    test.write(r#"{"type":"turn.completed","usage":{"input_tokens":2,"output_tokens":1}}"#);
    assert_eq!(test.json(INSPECT)["source"], "codex_cli_jsonl");
    assert_eq!(test.json(IMPORT)["events_written"], 1);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    for cmd in [INSPECT, IMPORT] {
        let out = test.command(&options(cmd, &["--from-ordinal", "1"]));
        assert_eq!(out.status.code(), Some(2));
    }
    test.write(r#"{"type":"response_item","payload":{"type":"function_call","name":"lookup","call_id":"a"}}"#);
    assert_eq!(test.json(INSPECT)["pending_tools"], 1);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    assert_eq!(
        test.command(&options(
            IMPORT,
            &["--from-ordinal", "5", "--to-ordinal", "1"]
        ))
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        test.json(&options(IMPORT, &["--finalize"]))["events_written"],
        1
    );
    assert_eq!(
        test.json(&options(IMPORT, &["--finalize"]))["events_written"],
        0
    );
    assert_eq!(test.events().last().unwrap()["status"], "unknown");
    assert!(
        test.json(&["report", "doctor"])
            .to_string()
            .contains("missing_tool_result")
    );
}
