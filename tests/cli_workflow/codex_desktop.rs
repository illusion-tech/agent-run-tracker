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
        let started = test.json(&[
            "run",
            "start",
            "--harness",
            "openai/codex/desktop",
            "--task",
            "demo",
        ]);
        test.run = started["jsonl_path"].as_str().unwrap().into();
        test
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
    let dry = test.json(INSPECT);
    assert_eq!(dry["events"], 2);
    assert_eq!(dry["source"], "codex_desktop_jsonl");
    assert_eq!(dry["requests"], 1);
    assert_eq!(dry["tools"], 1);
    assert_eq!(test.events().len(), 1);
    assert_eq!(test.json(IMPORT)["events_written"], 2);
    let before = fs::read(&test.run).unwrap();
    let replay = test.json(IMPORT);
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
    assert_eq!(dry["pending_tools"], 0);
    assert_eq!(dry["tools"], 2);
    let next = test.json(&import);
    assert_eq!(next["producer_id"], written["producer_id"]);
    assert_eq!(next["events_written"], 2);
    assert_eq!(next["events_skipped_duplicate"], 2);
    assert_eq!(test.json(&import)["events_written"], 0);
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
{"ordinal":1,"type":"turn_context","payload":{"turn_id":"SECRET-2","model":"second"}}
{"ordinal":2,"type":"token_usage_record","payload":{"turn_id":"SECRET-1","response_id":"a","usage":{"input_tokens":12,"output_tokens":3}}}
{"ordinal":3,"type":"token_usage_record","payload":{"turn_id":"SECRET-2","response_id":"b","usage":{"output_tokens":2}}}"#);
    assert_eq!(test.json(IMPORT)["events_written"], 2);
    let report = test.json(TASK);
    assert_eq!(report["effort_distribution"]["first[low]"], 1);
    assert_eq!(report["effort_distribution"]["second[unspecified]"], 1);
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
