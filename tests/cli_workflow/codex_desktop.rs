use std::fs;
use std::path::PathBuf;
use std::process::Output;

use agent_run_tracker::adapters::codex::DesktopFilter;
use serde_json::Value;

use super::{init_empty_repo, run_art, temp_dir};

#[path = "codex_desktop/acceptance.rs"]
mod acceptance;

#[path = "codex_desktop/evidence.rs"]
mod evidence;

#[path = "codex_desktop/incremental.rs"]
mod incremental;

#[path = "codex_desktop/metrics.rs"]
mod metrics;

struct Desktop {
    root: PathBuf,
    run: PathBuf,
}

/// The work items of the tests, of the repository that `Desktop::new`
/// declares for dataset `demo`.
const DEMO: &str = "gh:illusion-tech/demo#1";
const NEXT: &str = "gh:illusion-tech/demo#2";

impl Desktop {
    fn new() -> Self {
        let root = temp_dir("desktop");
        init_empty_repo(&root);
        super::support::declare(&root.join("data"), "demo");
        let mut test = Self {
            root,
            run: PathBuf::new(),
        };
        test.start_run();
        test
    }

    fn start_run(&mut self) {
        self.start_task_run(DEMO);
    }

    fn start_task_run(&mut self, task: &str) {
        let started = self.json(&[
            "run",
            "start",
            "--harness",
            "openai/codex/desktop",
            "--task",
            task,
        ]);
        self.run = started["jsonl_path"].as_str().unwrap().into();
    }

    fn command(&self, args: &[&str]) -> Output {
        let mut opts = vec!["--data-repo", "data", "--repo", "demo", "--json"];
        opts.extend_from_slice(args);
        let log = args
            .iter()
            .position(|arg| *arg == "--file")
            .and_then(|i| args.get(i + 1))
            .filter(|_| args.contains(&"codex"))
            .and_then(|file| fs::read_to_string(self.root.join(file)).ok());
        if let Some(log) = log {
            // Most fixtures omit `session_meta`; give them the session ID the others use.
            // Desktop anchors only on a session ID; Codex CLI on `thread.started`.
            if !args.contains(&"--source-anchor")
                && !log.contains(r#""session_id""#)
                && !log.contains("thread.started")
                && !log
                    .lines()
                    .any(|line| line.contains("session_meta") && line.contains(r#""id""#))
            {
                opts.extend_from_slice(&["--source-anchor", "private"]);
            }
            // A Codex CLI stdout log names no execution; give each one the same value.
            if log.contains(r#""type":"turn."#) || log.contains(r#""type":"item."#) {
                opts.extend_from_slice(&["--execution-id", "private-exec"]);
            }
        }
        run_art(&self.root, &self.root.join("config.json"), &opts)
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.command(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// Validate the data repository and rebuild its projection in process:
    /// the semantic checks that need no CLI process.
    fn rebuilt(&self) -> Value {
        use agent_run_tracker::store::TelemetryDb;
        use agent_run_tracker::validate::validate_data_repo;

        let data = self.root.join("data");
        let report = validate_data_repo(&data).unwrap();
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.load_repo_dir(&data.join("data/v1/repos/demo")).unwrap();
        serde_json::to_value(db.task_summary(DEMO).unwrap()).unwrap()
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
const TASK: &[&str] = &["report", "task", DEMO];

// The compacted marker follows the response. The next token_count describes
// the smaller context in last_token_usage, with no growth in the total.
const REMOTE_COMPACTION: &str = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private"}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"first","usage":{"input_tokens":100,"output_tokens":10}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"output_tokens":10}}}}
{"ordinal":3,"type":"token_usage_record","payload":{"response_id":"SECRET-compact","usage":{"input_tokens":70,"output_tokens":8}}}
{"ordinal":4,"type":"compacted","payload":{"compaction_response_id":"SECRET-compact"}}
{"ordinal":5,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"output_tokens":10},"last_token_usage":{"total_tokens":33}}}}"#;

#[test]
fn remote_compaction_counts_once_across_ranges_and_repeated_responses() {
    let test = Desktop::new();
    let next = r#"{"ordinal":6,"type":"token_usage_record","payload":{"response_id":"next","usage":{"input_tokens":30,"output_tokens":4}}}
{"ordinal":7,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":130,"output_tokens":14}}}}
{"ordinal":8,"type":"token_usage_record","payload":{"response_id":"SECRET-compact","usage":{"input_tokens":70,"output_tokens":8}}}"#;
    test.write(&format!("{REMOTE_COMPACTION}\n{next}"));
    assert_eq!(test.json(INSPECT)["usage_summaries"], 0);
    for (first, last, total) in [(3, 5, 78), (6, 8, 112), (0, 2, 222)] {
        let out = import_ordinals(&test, first, last);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(test.rebuilt()["total_tokens"], total);
    }
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    assert_eq!(test.rebuilt()["single_model_requests"], 3);
    assert!(
        !fs::read_to_string(&test.run)
            .unwrap()
            .contains("SECRET-compact")
    );
}

#[test]
fn a_marker_alone_does_not_prove_the_response_is_outside_the_counter() {
    let growth = r#"{"ordinal":6,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":170,"output_tokens":18}}}}"#;
    for (source, missing) in [
        // A matching response already included in the next reading.
        (
            REMOTE_COMPACTION
                .lines()
                .take(5)
                .collect::<Vec<_>>()
                .join("\n"),
            false,
        ),
        // A different response whose usage arrives one reading late.
        (
            REMOTE_COMPACTION.replace(
                r#""compaction_response_id":"SECRET-compact""#,
                r#""compaction_response_id":"other""#,
            ),
            true,
        ),
    ] {
        let test = Desktop::new();
        test.write(&format!("{source}\n{growth}"));
        assert_eq!(test.json(INSPECT)["usage_summaries"], 0);
        test.json(IMPORT);
        let report = test.rebuilt();
        assert_eq!(report["observed_input_tokens"], 170);
        assert_eq!(report["observed_output_tokens"], 18);
        assert_eq!(
            report["total_tokens"],
            if missing {
                Value::Null
            } else {
                Value::from(188)
            }
        );
        assert_eq!(report["request_count_known"], !missing);
    }
}

const MISSING_COMPACTION: &str = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private"}}
{"ordinal":1,"timestamp_ms":1797975600000,"type":"token_usage_record","payload":{"model":"gpt-6-astra","response_id":"first","usage":{"input_tokens":100,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":10}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"output_tokens":10}}}}
{"ordinal":3,"type":"compacted","payload":{"compaction_response_id":"SECRET-missing"}}
{"ordinal":4,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"output_tokens":10}}}}
{"ordinal":5,"timestamp_ms":1797975601000,"type":"token_usage_record","payload":{"model":"gpt-6-astra","response_id":"next","usage":{"input_tokens":30,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":4}}}
{"ordinal":6,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":130,"output_tokens":14}}}}"#;

#[test]
fn missing_compaction_keeps_only_observed_usage_after_a_complete_end() {
    let test = Desktop::new();
    test.write(MISSING_COMPACTION);
    let preview = test.json(INSPECT);
    test.json(IMPORT);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    test.json(&[
        "run",
        "end",
        "--status",
        "succeeded",
        "--completeness",
        "complete",
    ]);
    for report in [test.json(TASK), test.rebuilt()] {
        assert_eq!(report["observed_input_tokens"], 130);
        assert_eq!(report["observed_output_tokens"], 14);
        assert_eq!(report["single_model_requests"], 2);
        assert_eq!(report["run_level_usage_summaries"], 0);
        assert!(report["total_tokens"].is_null(), "{report}");
        assert!(report["estimated_cost_usd"].is_null());
        assert!(report["observed_estimated_cost_usd"].as_f64().unwrap() > 0.0);
        assert_eq!(report["request_count_known"], false);
        assert!(
            report["runs"][0]["gap_reason"]
                .as_str()
                .unwrap()
                .contains("missing_compaction_response")
        );
    }
    assert_eq!(preview["requests"], 2);
    assert_eq!(preview["usage_summaries"], 0);
    assert!(
        preview["gap_reasons"]
            .as_array()
            .unwrap()
            .contains(&Value::from("missing_compaction_response"))
    );
    assert!(!preview.to_string().contains("SECRET-missing"));
    let events = test.events();
    assert!(!format!("{events:?}").contains("SECRET-missing"));
    let usage = events
        .iter()
        .find(|e| e["event_type"] == "desktop_usage")
        .unwrap();
    assert!(usage["usage"].is_null());
    assert_eq!(
        usage["provenance"]["gap_reason"],
        "missing_compaction_response"
    );
}

#[test]
fn missing_compaction_follows_admitted_ranges_and_late_evidence() {
    let test = Desktop::new();
    test.write(MISSING_COMPACTION);
    let admit = |first, last| {
        let out = import_ordinals(&test, first, last);
        assert!(out.status.success(), "{out:?}");
        test.rebuilt()
    };
    // The response is missing, but neither selected range owns the marker.
    assert_eq!(admit(0, 2)["total_tokens"], 110);
    assert_eq!(admit(4, 6)["total_tokens"], 144);
    let preview = test.json(&options(
        INSPECT,
        &["--from-ordinal", "3", "--to-ordinal", "3"],
    ));
    assert_eq!(preview["requests"], 0);
    assert_eq!(preview["usage_summaries"], 0);
    assert_eq!(
        preview["gap_reasons"],
        serde_json::json!(["missing_compaction_response"])
    );
    for report in [admit(3, 3), admit(4, 6)] {
        assert!(report["total_tokens"].is_null());
        assert_eq!(report["request_count_known"], false);
        assert_eq!(report["single_model_requests"], 2);
        assert_eq!(report["observed_input_tokens"], 130);
    }
    // The full file resolves the marker before selecting the new slice.
    // Admission of the response itself remains tied to its own ordinal.
    let late = r#"{"ordinal":7,"type":"token_usage_record","payload":{"response_id":"SECRET-missing","usage":{"input_tokens":70,"output_tokens":8}}}"#;
    test.write(&format!("{MISSING_COMPACTION}\n{late}"));
    let resolved = admit(3, 3);
    assert_eq!(resolved["total_tokens"], 144);
    assert_eq!(resolved["single_model_requests"], 2);
    assert_eq!(resolved["request_count_known"], true);
    assert!(!resolved.to_string().contains("missing_compaction_response"));
    assert_eq!(admit(7, 7)["total_tokens"], 222);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    assert_eq!(test.json(TASK), test.rebuilt());
}

#[test]
fn missing_compaction_with_snapshot_growth_does_not_invent_a_request() {
    let test = Desktop::new();
    let source = MISSING_COMPACTION
        .lines()
        .filter(|s| !s.contains("token_usage_record"))
        .collect::<Vec<_>>()
        .join("\n");
    test.write(&source);
    let preview = test.json(INSPECT);
    assert_eq!(preview["requests"], 0);
    assert!(preview["usage_summaries"].as_u64().unwrap() > 0);
    test.json(IMPORT);
    let report = test.rebuilt();
    assert_eq!(report["observed_input_tokens"], 130);
    assert_eq!(report["observed_output_tokens"], 14);
    assert_eq!(report["single_model_requests"], 0);
    assert!(report["total_tokens"].is_null());
    assert!(
        report["runs"][0]["gap_reason"]
            .as_str()
            .unwrap()
            .contains("missing_compaction_response")
    );
    assert!(
        !test
            .events()
            .iter()
            .any(|e| e["event_type"] == "request_completed")
    );
}

#[test]
fn compacted_without_a_usable_id_does_not_imply_an_unrecorded_call() {
    for marker in [
        r#"{}"#,
        r#"{"compaction_response_id":null}"#,
        r#"{"compaction_response_id":""}"#,
        r#"{"compaction_response_id":" "}"#,
    ] {
        let test = Desktop::new();
        test.write(
            &MISSING_COMPACTION.replace(r#"{"compaction_response_id":"SECRET-missing"}"#, marker),
        );
        test.json(IMPORT);
        let report = test.rebuilt();
        assert_eq!(report["total_tokens"], 144);
        assert_eq!(report["request_count_known"], true);
    }
}

#[test]
fn missing_compaction_withholds_an_otherwise_exact_cost() {
    // Output-only usage is exactly priceable without an uncached-input field.
    let source = MISSING_COMPACTION
        .replace(r#""input_tokens":100"#, r#""input_tokens":0"#)
        .replace(r#""input_tokens":30"#, r#""input_tokens":0"#)
        .replace(r#""input_tokens":130"#, r#""input_tokens":0"#);
    let test = Desktop::new();
    test.write(&source);
    for (first, last) in [(0, 2), (4, 6)] {
        assert!(import_ordinals(&test, first, last).status.success());
    }
    let exact = test.rebuilt()["estimated_cost_usd"].clone();
    assert!(exact.as_f64().unwrap() > 0.0);
    assert!(import_ordinals(&test, 3, 3).status.success());
    let partial = test.rebuilt();
    assert!(partial["estimated_cost_usd"].is_null());
    assert_eq!(partial["observed_estimated_cost_usd"], exact);
}

#[test]
fn missing_compaction_in_a_marker_only_run_does_not_taint_another_run() {
    let mut test = Desktop::new();
    test.write(MISSING_COMPACTION);
    assert!(import_ordinals(&test, 3, 3).status.success());
    test.json(&["run", "end", "--status", "succeeded"]);
    let empty = test.rebuilt();
    assert_eq!(empty["single_model_requests"], 0);
    assert_eq!(empty["run_level_usage_summaries"], 0);
    assert!(empty["observed_input_tokens"].is_null());
    assert!(empty["observed_output_tokens"].is_null());
    assert_eq!(
        empty["runs"][0]["gap_reason"],
        "missing_compaction_response"
    );
    test.start_task_run(NEXT);
    assert!(import_ordinals(&test, 4, 6).status.success());
    let other = test.json(&["report", "task", NEXT]);
    assert_eq!(other["total_tokens"], 34);
    assert_eq!(other["request_count_known"], true);
    assert_eq!(test.rebuilt(), empty);
}

#[test]
fn compaction_does_not_consume_later_growth_without_response_detail() {
    let test = Desktop::new();
    let source = REMOTE_COMPACTION
        .replace(r#""output_tokens":10"#, r#""output_tokens":10,"cached_input_tokens":20,"cache_write_input_tokens":2,"reasoning_output_tokens":4"#)
        .replace(r#""output_tokens":8"#, r#""output_tokens":8,"cached_input_tokens":40,"cache_write_input_tokens":4,"reasoning_output_tokens":3"#);
    test.write(&source);
    test.json(IMPORT);
    assert_eq!(test.rebuilt()["total_tokens"], 188);
    let next = r#"{"ordinal":6,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":130,"output_tokens":14,"cached_input_tokens":25,"cache_write_input_tokens":3,"reasoning_output_tokens":6}}}}"#;
    test.write(&format!("{source}\n{next}"));
    assert_eq!(test.json(INSPECT)["usage_summaries"], 1);
    test.json(IMPORT);
    let report = test.rebuilt();
    assert_eq!(report["observed_input_tokens"], 200);
    assert_eq!(report["observed_output_tokens"], 22);
    assert_eq!(report["total_tokens"], 222, "{report}");
    assert_eq!(report["cache_read_input_tokens"], 65);
    assert_eq!(report["cache_write_input_tokens"], 7);
    assert_eq!(report["reasoning_output_tokens"], 9);
    assert_eq!(report["single_model_requests"], 2);
    assert_eq!(report["request_count_known"], false);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
}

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
    assert_eq!(test.events().len(), 2);
    let ingest = options(IMPORT, &["--finalize"]);
    assert_eq!(test.json(&ingest)["events_written"], 3);
    let before = fs::read(&test.run).unwrap();
    let replay = test.json(&ingest);
    assert_eq!(replay["events_written"], 0);
    assert_eq!(replay["events_skipped_duplicate"], 3);
    assert_eq!(fs::read(&test.run).unwrap(), before);
    let events = test.events();
    let request = events
        .iter()
        .find(|ev| ev["event_type"] == "request_completed")
        .unwrap();
    assert_eq!(request["raw_model_id"], "demo");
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
    test.json(evidence::PARTIAL);
    test.json(&["validate"]);
    assert_eq!(
        test.json(&["sync", "rebuild", "--db", "cache.sqlite"])["events_ingested"],
        6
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
    let prefix = r#"{"ordinal":7,"type":"session_meta","payload":{"id":"SECRET-session","cli_version":"0.151.2","account":"SECRET-account","cwd":"/tmp/SECRET-work"}}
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
    assert_eq!(initial["first_ordinal"], 7);
    assert_eq!(initial["identity"]["harness_version"], "0.151.2");
    assert_eq!(initial["range"]["first_ordinal"], 11);
    assert_eq!(initial["range"]["last_ordinal"], 18);
    assert!(!initial.to_string().contains("SECRET"));
    let written = test.json(&import);
    assert_eq!(written["events_written"], 5);
    assert_eq!(written["pending_tools"], 2);

    let tail = r#"{"ordinal":19,"timestamp":"2026-12-01T00:00:00.030Z","type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-b","success":false,"output":"SECRET-result"}}
{"ordinal":20,"timestamp":"2026-12-01T00:00:00.100Z","type":"response_item","payload":{"type":"custom_tool_call_output","call_id":"SECRET-a","output":"SECRET-Exit code 0"}}
{"ordinal":21,"type":"token_usage_record","payload":{"response_id":"SECRET-next","usage":{"input_tokens":5,"cached_input_tokens":1,"cache_write_input_tokens":0,"output_tokens":2,"reasoning_output_tokens":1}}}
{"ordinal":22,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":137,"cached_input_tokens":15,"output_tokens":25,"reasoning_output_tokens":8}}}}
{"ordinal":23,"type":"token_usage_record","payload":{"response_id":"SECRET-later","usage":{"input_tokens":1000,"output_tokens":100}}}"#;
    test.write(&format!("{prefix}{tail}"));
    let dry = test.json(&preview);
    assert_eq!(dry["pending_tools"], 0);
    assert_eq!(dry["native_tools"]["unknown"], 1);
    assert_eq!(dry["native_tools"]["confirmed"], 1);
    assert_eq!(dry["tools"], 2);
    let next = test.json(&import);
    assert_eq!(next["producer_id"], written["producer_id"]);
    assert_eq!(next["events_written"], 2);
    assert_eq!(next["events_skipped_duplicate"], 3);
    assert_eq!(test.json(&import)["events_written"], 0);
    let finalized = options(&import, &["--finalize"]);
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
    let tool = |name| {
        events
            .iter()
            .rev()
            .find(|e| e["tool_name"] == name)
            .unwrap()
    };
    assert_eq!(tool("exec")["status"], "unknown");
    assert_eq!(tool("lookup")["status"], "failed");
    assert!(
        tool("lookup")["native_item_id"]
            .as_str()
            .unwrap()
            .starts_with("src_")
    );
    assert!(tool("exec")["ended_at_ms"].is_null());
    let report = test.json(TASK);
    assert_eq!(report["single_model_requests"], 2);
    assert_eq!(report["total_tokens"], 22);
    assert_eq!(report["cache_read_input_tokens"], 5);
    assert_eq!(report["cache_write_input_tokens"], 1);
    assert_eq!(report["reasoning_output_tokens"], 3);
    assert_eq!(report["effort_distribution"]["openai/gpt-demo[low]"], 1);
    assert_eq!(report["effort_distribution"]["demo-2[high]"], 1);
    // The text at 100 ms establishes no terminal. Only lookup has an interval.
    assert_eq!(report["tool_cumulative_time_ms"], 20);
    assert_eq!(report["tool_active_time_ms"], 20);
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
        assert_eq!(test.json(&import)["events_written"], 1);
        assert_eq!(test.json(&import)["events_written"], 0);
        let report = test.json(TASK);
        assert_eq!(report["single_model_requests"], 0);
        let timing = &report["runs"][0]["timing"];
        assert_eq!(timing["observed_requests"], 0);
        assert_eq!(timing["timed_requests"], 0);
        assert!(timing["observation_span_ms"].is_null());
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
    assert_eq!(test.json(IMPORT)["events_written"], 4);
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
    assert_eq!(test.json(IMPORT)["events_written"], 2);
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
    let next = &["--from-ordinal", "1", "--to-ordinal", "2"];
    // Preview checks this slice by itself. Import joins it with the range
    // already admitted to this Run, making the full interval attributable.
    let preview = test.command(&options(INSPECT, next));
    assert_eq!(preview.status.code(), Some(2), "{preview:?}");
    assert!(String::from_utf8_lossy(&preview.stderr).contains("ambiguous_usage_overlap"));
    assert_eq!(test.json(&options(IMPORT, next))["events_written"], 2);
    let total = test.json(TASK);
    assert_eq!(total["total_tokens"], 30);
    assert_eq!(total["single_model_requests"], 1);
    let replay = test.json(IMPORT);
    assert_eq!(replay["events_written"], 0);
    assert_eq!(replay["events_skipped_duplicate"], 2);
}

#[test]
fn desktop_zero_output_pins_reasoning_only_in_reports() {
    let test = Desktop::new();
    test.write(r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private"}}
{"ordinal":1,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":9,"output_tokens":0}}}}"#);
    assert_eq!(test.json(IMPORT)["events_written"], 1);
    let summary = test
        .events()
        .into_iter()
        .find(|e| e["event_type"] == "desktop_usage")
        .unwrap();
    assert_eq!(summary["usage"]["output_tokens"], 0);
    assert!(summary["usage"]["reasoning_output_tokens"].is_null());
    for report in [test.json(TASK), test.rebuilt()] {
        assert_eq!(report["output_tokens"], 0);
        assert_eq!(report["reasoning_output_tokens"], 0);
        assert_eq!(report["total_tokens"], 9);
        assert_eq!(report["request_count_known"], false);
    }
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
    assert_eq!(summary["requests"], 0);
    assert_eq!(summary["identity"]["unattributed_requests"], 0);
    assert_eq!(
        summary["identity"]["observed_models"],
        serde_json::json!([])
    );
    assert_eq!(summary["range"]["first_ordinal"], 2);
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
    assert_eq!(test.json(IMPORT)["events_written"], 2);
    assert_eq!(test.events()[2]["tool_name"], "web_search");
    assert_eq!(test.events()[2]["status"], "succeeded");
    assert!(test.events()[2]["started_at_ms"].is_null());
    assert!(
        test.events()[2]["native_item_id"]
            .as_str()
            .unwrap()
            .starts_with("src_")
    );
    assert_eq!(test.json(TASK)["tool_logical_calls"], 1);

    let unsupported = r#"{"ordinal":1,"type":"response_item","payload":{"type":"image_generation_call","id":"SECRET-image","status":"completed","revised_prompt":"SECRET-prompt","result":"SECRET-result"}}
{"ordinal":2,"type":"response_item","payload":{"type":"local_shell_call","id":"SECRET-shell","action":{"command":["SECRET-command"]}}}
{"ordinal":3,"type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-shell","output":"SECRET-shell-output"}}
{"ordinal":4,"type":"response_item","payload":{"type":"tool_search_call","arguments":{"query":"SECRET-tool-search"}}}
{"ordinal":5,"type":"response_item","payload":{"type":"tool_search_output","tools":[{"name":"SECRET-tool"}]}}"#;
    test.write(&format!("{search}\n{unsupported}"));
    assert_eq!(test.json(IMPORT)["events_written"], 4);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    test.json(evidence::PARTIAL);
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
    assert_eq!(test.json(&import)["events_written"], 2);
    let original = fs::read(&test.run).unwrap();
    let duplicate = r#"{"ordinal":2,"type":"response_item","payload":{"type":"function_call_output","call_id":"SECRET-call","success":true,"output":"SECRET-duplicate"}}"#;
    test.write(&format!("{source}\n{duplicate}"));
    assert_eq!(test.json(&import)["events_skipped_duplicate"], 2);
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
    assert_eq!(test.json(IMPORT)["events_written"], 3);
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
        let records = if mode == "slices" { 6 } else { 5 };
        assert_eq!(test.json(&["validate"])["events_checked"], records);
        assert_eq!(
            test.json(&["sync", "rebuild", "--db", "test.sqlite"])["events_ingested"],
            records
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
        2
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
        assert_eq!(complete.json(&left)["events_written"], 2);
        complete.json(&["run", "end", "--status", "succeeded"]);
        complete.start_run();
        assert_eq!(complete.json(&right)["events_written"], 2);
        assert_eq!(complete.json(&right)["events_written"], 0);
        let task = complete.json(TASK);
        assert_eq!(task["total_tokens"], 30);
        assert_eq!(task["single_model_requests"], 2);
    }
}

#[test]
fn late_resumed_responses_cannot_retract_another_runs_net_usage() {
    let prefix = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private","missing_initial_baseline":true}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":10,"output_tokens":2}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":6,"output_tokens":1}}}}
{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":106,"output_tokens":21}}}}"#;
    let tail = r#"{"ordinal":4,"type":"token_usage_record","payload":{"response_id":"b","usage":{"input_tokens":90,"output_tokens":18}}}
{"ordinal":5,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":106,"output_tokens":21}}}}"#;
    for late in [
        tail.to_owned(),
        tail.replace("90,\"output_tokens\":18", "60,\"output_tokens\":12"),
    ] {
        let source = format!("{prefix}\n{late}");
        for producer in [&[][..], &["--producer-id", "same-source"][..]] {
            let left = [IMPORT, &["--to-ordinal", "3"], producer].concat();
            let right = [IMPORT, &["--from-ordinal", "4"], producer].concat();
            let mut test = Desktop::new();
            test.write(prefix);
            test.json(&left);
            test.json(&["run", "end", "--status", "succeeded"]);
            let prior_run = test.run.clone();
            let published = fs::read(&prior_run).unwrap();
            test.write(&source);
            test.start_run();
            let before = fs::read(&test.run).unwrap();
            let out = test.command(&right);
            assert_eq!(out.status.code(), Some(2), "{producer:?}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous_usage_overlap"));
            assert_eq!(fs::read(&test.run).unwrap(), before);
            assert_eq!(fs::read(&prior_run).unwrap(), published);
            assert_eq!(test.json(TASK)["single_model_requests"], 1);

            let mut complete = Desktop::new();
            complete.write(&source);
            complete.json(&left);
            complete.json(&["run", "end", "--status", "succeeded"]);
            let prior_complete = complete.run.clone();
            complete.start_run();
            complete.json(&right);
            complete.json(&["validate"]);
            let expected = complete.json(TASK);
            assert_eq!(expected["observed_input_tokens"], 100);
            assert_eq!(expected["observed_output_tokens"], 20);
            assert_eq!(expected["single_model_requests"], 2);
            let mut events = Vec::new();
            for path in [&complete.run, &prior_complete] {
                for line in fs::read_to_string(path).unwrap().lines().rev() {
                    events.push(serde_json::from_str(line).unwrap());
                }
            }
            let mut db = agent_run_tracker::store::TelemetryDb::open_in_memory().unwrap();
            db.ingest_events(&events).unwrap();
            assert_eq!(
                usage_result(&serde_json::to_value(db.task_summary(DEMO).unwrap()).unwrap()),
                usage_result(&expected)
            );

            let same = Desktop::new();
            same.write(prefix);
            same.json(&left);
            same.write(&source);
            same.json(&right);
            assert_eq!(usage_result(&same.json(TASK)), usage_result(&expected));
        }
    }
}

#[test]
fn growing_source_cannot_invalidate_another_runs_exact_usage() {
    for (detail, requests) in [
        (
            r#"{"ordinal":1,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":5,"output_tokens":1}}}}"#,
            0,
        ),
        (
            r#"{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":5,"output_tokens":1}}}"#,
            1,
        ),
    ] {
        let lines = [
            r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"output_tokens":0}}}}"#,
            detail,
            r#"{"ordinal":2,"type":"turn_context","payload":{"model":"demo"}}"#,
            r#"{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":2}}}}"#,
            r#"{"ordinal":4,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":12,"output_tokens":3}}}}"#,
        ];
        let source = lines.join("\n");
        for (suffix_task, suffix_start, expected_observed) in [(DEMO, 4, (7, 2)), (NEXT, 3, (5, 1))]
        {
            for visible in 3..=5 {
                let mut test = Desktop::new();
                test.write(&lines[..visible].join("\n"));
                test.json(&options(IMPORT, &["--to-ordinal", "2"]));
                test.json(&["run", "end", "--status", "succeeded"]);
                let prior = test.run.clone();
                let published = fs::read(&prior).unwrap();
                let previous = test.json(TASK);
                assert_eq!(
                    previous["total_tokens"].as_u64(),
                    (visible == 3).then_some(6)
                );
                assert_eq!(
                    previous["request_count_known"],
                    visible == 3 && requests == 1
                );
                if requests == 1 && visible == 3 {
                    let revision = test
                        .events()
                        .into_iter()
                        .find(|event| event["event_type"] == "desktop_usage")
                        .unwrap();
                    assert!(revision["usage"].is_null());
                    assert!(
                        revision["credits"]
                            .as_array()
                            .unwrap()
                            .iter()
                            .all(|credit| credit["tokens"] == 0)
                    );
                }

                test.write(&source);
                test.start_task_run(suffix_task);
                let before = fs::read(&test.run).unwrap();
                let out = import_ordinals(&test, suffix_start, 4);
                assert_eq!(fs::read(&prior).unwrap(), published);
                if visible == 3 {
                    assert_eq!(out.status.code(), Some(2), "{out:?}");
                    assert!(
                        String::from_utf8_lossy(&out.stderr).contains("ambiguous_usage_overlap")
                    );
                    assert_eq!(fs::read(&test.run).unwrap(), before);
                } else {
                    assert!(out.status.success(), "{out:?}");
                }
                let task = test.json(TASK);
                if visible == 3 && suffix_task == DEMO {
                    // The rejected import leaves an empty Run on this item.
                    crate::assert_uncovered_total(&task, 5, 1, 1);
                    assert_eq!(
                        task["single_model_requests"],
                        previous["single_model_requests"]
                    );
                    assert_eq!(task["request_count_known"], previous["request_count_known"]);
                } else if visible == 3 {
                    assert_eq!(usage_result(&task), usage_result(&previous));
                } else {
                    assert_eq!(task["observed_input_tokens"], expected_observed.0);
                    assert_eq!(task["observed_output_tokens"], expected_observed.1);
                    assert!(task["input_tokens"].is_null());
                    assert!(task["output_tokens"].is_null());
                    assert!(task["total_tokens"].is_null());
                    assert_eq!(task["single_model_requests"], requests);
                    assert_eq!(task["request_count_known"], false);
                }
                assert_task_rebuild(&test, &task);
            }
        }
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
    let published = fs::read(&test.run).unwrap();
    // The source anchor, not the producer, identifies the upstream session.
    let duplicate = test.json(&options(IMPORT, &["--producer-id", "different-producer"]));
    assert_eq!(duplicate["events_written"], 0, "{duplicate}");
    assert_eq!(fs::read(&test.run).unwrap(), published);
    for open_new_run in [false, true] {
        if open_new_run {
            test.json(&["run", "end", "--status", "succeeded"]);
            test.start_run();
        }
        let before = fs::read(&test.run).unwrap();
        let out = test.command(&right);
        if open_new_run {
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("ambiguous_usage_overlap"));
        } else {
            assert!(out.status.success(), "{out:?}");
            assert_eq!(
                serde_json::from_slice::<Value>(&out.stdout).unwrap()["events_written"],
                0
            );
        }
        assert_eq!(fs::read(&test.run).unwrap(), before);
        let task = test.json(TASK);
        if open_new_run {
            crate::assert_uncovered_total(&task, 20, 5, 1);
        } else {
            assert_eq!(task["total_tokens"], 25);
        }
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
fn incomplete_responses_preserve_confirmed_snapshot_growth() {
    let first = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"output_tokens":0,"cached_input_tokens":0}}}}"#;
    let last = r#"{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"output_tokens":1,"cached_input_tokens":8}}}}"#;
    for (usage, input) in [
        (serde_json::json!({"output_tokens": 1}), None),
        (
            serde_json::json!({"output_tokens": 1,"input_tokens": 0}),
            Some(100),
        ),
        (
            serde_json::json!({"output_tokens": 1,"cached_input_tokens": 8}),
            None,
        ),
    ] {
        let response = serde_json::json!({
            "ordinal": 1,
            "type": "token_usage_record",
            "payload": {"response_id": "a", "usage": usage}
        });
        let source = format!("{first}\n{response}\n{last}");
        let task = assert_import_equivalence(&source, 0, 2);
        assert_eq!(task["observed_input_tokens"], 100, "{usage}");
        assert_eq!(task["input_tokens"].as_u64(), input, "{usage}");
        assert_eq!(task["observed_output_tokens"], 1, "{usage}");
        assert_eq!(task["output_tokens"], 1, "{usage}");
        assert_eq!(task["single_model_requests"], 1, "{usage}");

        let finalized = Desktop::new();
        finalized.write(&source);
        finalized.json(&options(IMPORT, &["--finalize"]));
        assert_eq!(usage_result(&finalized.json(TASK)), usage_result(&task));
        assert_task_rebuild(&finalized, &task);
    }
}

#[test]
fn a_later_snapshot_cannot_attribute_growth_to_a_slice_that_excludes_an_incomplete_response() {
    let first = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"output_tokens":0}}}}"#;
    let middle = r#"{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"output_tokens":0}}}}"#;
    let last = r#"{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"output_tokens":1}}}}"#;
    for (usage, tail_input) in [
        (serde_json::json!({"output_tokens": 1}), None),
        (
            serde_json::json!({"input_tokens": 100, "output_tokens": 1}),
            None,
        ),
        (
            serde_json::json!({"input_tokens": 0, "output_tokens": 1}),
            Some(100),
        ),
        (
            serde_json::json!({"cached_input_tokens": 8, "output_tokens": 1}),
            None,
        ),
    ] {
        let response = serde_json::json!({
            "ordinal": 1,
            "type": "token_usage_record",
            "payload": {"response_id": "a", "usage": usage}
        });
        let source = format!("{first}\n{response}\n{middle}\n{last}");
        let tail = Desktop::new();
        tail.write(&source);
        tail.json(&options(IMPORT, &["--from-ordinal", "3"]));
        let task = tail.json(TASK);
        assert_eq!(
            task["observed_input_tokens"].as_u64(),
            tail_input,
            "{usage}"
        );
        assert_eq!(task["single_model_requests"], 0, "{usage}");
        assert_task_rebuild(&tail, &task);

        let full = Desktop::new();
        full.write(&source);
        full.json(IMPORT);
        let task = full.json(TASK);
        assert_eq!(task["observed_input_tokens"], 100, "{usage}");
        assert_eq!(task["observed_output_tokens"], 1, "{usage}");
        assert_eq!(task["single_model_requests"], 1, "{usage}");
        assert_task_rebuild(&full, &task);
        if usage["input_tokens"].is_null() && usage["cached_input_tokens"].is_null() {
            assert_eq!(
                usage_result(&assert_import_equivalence(&source, 0, 3)),
                usage_result(&task),
            );
        }
    }
}

#[test]
fn a_slice_charges_the_possible_overlap_of_an_undisclosed_subset() {
    let constant = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":0}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":8,"output_tokens":1}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":6}}}}"#;
    let reading = |ordinal, tokens| {
        serde_json::json!({
            "ordinal": ordinal,
            "type": "event_msg",
            "payload": {"type": "token_count", "info": {
                "total_token_usage": {"cache_write_input_tokens": tokens}
            }}
        })
    };
    for (ending, intermediate, tail_input) in [
        (10, None, None),
        (10, Some(8), None),
        (20, None, Some(6)),
        (20, Some(6), Some(6)),
        (20, Some(13), Some(6)),
        (20, Some(20), Some(6)),
    ] {
        let between = intermediate.map_or_else(
            || serde_json::json!({"ordinal": 3, "type": "turn_context", "payload": {"model": "demo"}}),
            |tokens| reading(3, tokens),
        );
        let source = format!("{constant}\n{between}\n{}", reading(4, ending));

        let tail = Desktop::new();
        tail.write(&source);
        tail.json(&options(IMPORT, &["--from-ordinal", "3"]));
        let task = tail.json(TASK);
        assert_eq!(
            task["observed_input_tokens"].as_u64(),
            tail_input,
            "{ending} with {intermediate:?}"
        );
        assert!(task["input_tokens"].is_null());
        assert_task_rebuild(&tail, &task);

        let full = Desktop::new();
        full.write(&source);
        full.json(IMPORT);
        let task = full.json(TASK);
        assert_eq!(task["observed_input_tokens"], ending);
        assert_eq!(task["observed_output_tokens"], 1);
        assert_task_rebuild(&full, &task);

        if intermediate == Some(13) {
            let tail_replay = assert_import_equivalence(&source, 3, 4);
            assert_eq!(tail_replay["observed_input_tokens"], 6);

            let disconnected = Desktop::new();
            disconnected.write(&format!(
                "{constant}\n{between}\n{}\n{}",
                reading(4, 15),
                reading(5, 20),
            ));
            for ordinal in [3, 5] {
                let imported = import_ordinals(&disconnected, ordinal, ordinal);
                assert!(imported.status.success(), "{imported:?}");
            }
            let task = disconnected.json(TASK);
            assert_eq!(task["observed_input_tokens"], 4);
            assert_task_rebuild(&disconnected, &task);
        }
    }
}

#[test]
fn shared_snapshot_growth_counts_late_response_usage_once() {
    let test = Desktop::new();
    test.write(r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":0}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":8,"output_tokens":1}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":6}}}}
{"ordinal":3,"type":"token_usage_record","payload":{"response_id":"b","usage":{"input_tokens":6,"cache_write_input_tokens":6,"output_tokens":1}}}
{"ordinal":4,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":6}}}}
{"ordinal":5,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":14}}}}"#);
    test.json(IMPORT);
    let task = test.json(TASK);
    assert_eq!(task["observed_input_tokens"], 14);
    assert_eq!(task["observed_output_tokens"], 2);
    assert_eq!(task["single_model_requests"], 2);
    assert_task_rebuild(&test, &task);
}

#[test]
fn late_responses_can_regroup_previously_admitted_counter_readings() {
    let prefix = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":0}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":8,"output_tokens":1}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":10}}}}"#;
    let response = r#"{"ordinal":3,"type":"token_usage_record","payload":{"response_id":"b","usage":{"input_tokens":1,"cache_write_input_tokens":1,"output_tokens":1}}}"#;
    let reading = |ordinal, total| {
        serde_json::json!({
            "ordinal": ordinal,
            "type": "event_msg",
            "payload": {"type": "token_count", "info": {
                "total_token_usage": {"cache_write_input_tokens": total}
            }}
        })
    };
    for extra_reading in [false, true] {
        let admitted = if extra_reading {
            format!("{prefix}\n{}", reading(3, 11))
        } else {
            prefix.to_owned()
        };
        let late_ordinal = if extra_reading { 4 } else { 3 };
        let suffix = format!(
            "{}\n{}",
            response.replace("\"ordinal\":3", &format!("\"ordinal\":{late_ordinal}")),
            reading(late_ordinal + 1, 8 + late_ordinal),
        );
        let source = format!("{admitted}\n{suffix}");
        let full = Desktop::new();
        full.write(&source);
        full.json(IMPORT);
        let expected = full.json(TASK);
        assert_eq!(expected["observed_input_tokens"], 8 + late_ordinal);
        assert_eq!(expected["observed_output_tokens"], 2);
        assert_eq!(expected["single_model_requests"], 2);
        assert_task_rebuild(&full, &expected);

        let replay = Desktop::new();
        replay.write(&admitted);
        replay.json(IMPORT);
        let old = replay.json(TASK);
        assert_eq!(old["observed_input_tokens"], 7 + late_ordinal);
        assert_eq!(old["observed_output_tokens"], 1);
        assert_eq!(old["single_model_requests"], 1);

        // Earlier versions persisted the derived delta as well as its raw increments.
        let mut events = replay.events();
        let revision = events.last_mut().unwrap();
        let credits = revision["credits"].as_array_mut().unwrap();
        if !credits.iter().any(|credit| credit["kind"] == "delta") {
            for snapshot in 2..late_ordinal {
                let mut attributed = credits
                    .iter()
                    .find(|credit| credit["snapshot"] == snapshot)
                    .unwrap()
                    .clone();
                attributed["kind"] = "delta".into();
                attributed["tokens"] = (4 - snapshot).into();
                credits.push(attributed);
            }
            let mut published = events
                .iter()
                .map(Value::to_string)
                .collect::<Vec<_>>()
                .join("\n");
            published.push('\n');
            fs::write(&replay.run, published).unwrap();
        }
        let published = fs::read(&replay.run).unwrap();

        replay.write(&source.replacen(
            "\"cache_write_input_tokens\":10",
            "\"cache_write_input_tokens\":9",
            1,
        ));
        let changed = replay.command(IMPORT);
        assert_eq!(changed.status.code(), Some(2), "{changed:?}");
        assert!(String::from_utf8_lossy(&changed.stderr).contains("ambiguous_usage_overlap"));
        assert_eq!(fs::read(&replay.run).unwrap(), published);

        replay.write(&source);
        replay.json(IMPORT);
        assert!(fs::read(&replay.run).unwrap().starts_with(&published));
        let events = replay.events();
        let appended = events.last().unwrap()["credits"].as_array().unwrap();
        assert_eq!(appended.len(), 1);
        assert_eq!(appended[0]["kind"], "resumed_growth");
        assert_eq!(appended[0]["snapshot"], late_ordinal + 1);
        assert_eq!(appended[0]["tokens"], 1);
        assert_eq!(replay.json(IMPORT)["events_written"], 0);
        let rebuilt = replay.json(TASK);
        assert_eq!(usage_result(&rebuilt), usage_result(&expected));
        assert_task_rebuild(&replay, &expected);
    }
}

#[test]
fn distinct_responses_each_contribute_their_subset_lower_bounds() {
    let first = r#"{"ordinal":0,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":5,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":1,"reasoning_output_tokens":0}}}"#;
    for (read, write) in [(8, 6), (6, 8)] {
        let test = Desktop::new();
        let second = serde_json::json!({
            "ordinal": 1,
            "type": "token_usage_record",
            "payload": {"response_id": "b", "usage": {
                "cached_input_tokens": read,
                "cache_write_input_tokens": write,
                "reasoning_output_tokens": 8,
            }}
        });
        test.write(&format!("{first}\n{second}"));
        test.json(IMPORT);
        let task = test.json(TASK);
        assert_eq!(task["observed_input_tokens"], 13);
        assert_eq!(task["observed_output_tokens"], 9);
        assert_eq!(task["cache_read_input_tokens"], read);
        assert_eq!(task["cache_write_input_tokens"], write);
        assert_eq!(task["reasoning_output_tokens"], 8);
        assert_eq!(task["single_model_requests"], 2);
        for field in ["input_tokens", "output_tokens", "total_tokens"] {
            assert!(task[field].is_null(), "{field}: {task}");
        }
        assert_task_rebuild(&test, &task);
    }
}

#[test]
fn snapshot_subsets_do_not_repeat_within_a_response_parent_lower_bound() {
    let lines = [
        r#"{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"cached_input_tokens":8,"output_tokens":1}}}"#,
        r#"{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":0}}}}"#,
        r#"{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":10}}}}"#,
    ];
    for resumed in [true, false] {
        let test = Desktop::new();
        let session = serde_json::json!({
            "ordinal": 0,
            "type": "session_meta",
            "payload": {"id": "private", "missing_initial_baseline": resumed}
        });
        test.write(&format!("{session}\n{}", lines.join("\n")));
        test.json(IMPORT);
        let task = test.json(TASK);
        assert_eq!(task["observed_input_tokens"], 10, "resumed {resumed}");
        assert!(task["input_tokens"].is_null());
        assert_eq!(task["single_model_requests"], 1);
        assert_task_rebuild(&test, &task);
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
    let confirmed = fs::read(&replay.run).unwrap();
    replay.write(prefix);
    let stale = replay.command(&left);
    assert_eq!(stale.status.code(), Some(2), "{stale:?}");
    assert!(String::from_utf8_lossy(&stale.stderr).contains("ambiguous_usage_overlap"));
    assert_eq!(fs::read(&replay.run).unwrap(), confirmed);
    replay.write(&complete);
    let fresh = Desktop::new();
    fresh.write(&complete);
    assert_eq!(fresh.json(&left)["events_written"], 2);
    for (test, input, output, requests) in [(&replay, 3, 1, 1), (&fresh, 3, 1, 1)] {
        let report = test.json(TASK);
        assert_eq!(report["input_tokens"], input);
        assert_eq!(report["output_tokens"], output);
        assert_eq!(report["single_model_requests"], requests);
        assert_eq!(report["request_count_known"], true);
    }

    assert_eq!(replay.json(IMPORT)["events_written"], 2);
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
        let report = db.task_summary(DEMO).unwrap();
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

fn usage_result(report: &Value) -> Vec<Value> {
    [
        "input_tokens",
        "output_tokens",
        "cache_read_input_tokens",
        "cache_write_input_tokens",
        "reasoning_output_tokens",
        "observed_input_tokens",
        "observed_output_tokens",
        "total_tokens",
        "single_model_requests",
        "request_count_known",
    ]
    .into_iter()
    .map(|field| report[field].clone())
    .collect()
}

fn assert_task_rebuild(test: &Desktop, expected: &Value) {
    assert_eq!(usage_result(&test.rebuilt()), usage_result(expected));
}

fn import_ordinals(test: &Desktop, first: usize, last: usize) -> Output {
    test.command(&options(
        IMPORT,
        &[
            "--from-ordinal",
            &first.to_string(),
            "--to-ordinal",
            &last.to_string(),
        ],
    ))
}

/// Continue a single-source, snapshot-only Run started and seeded by the CLI.
/// Reopen the actual file and the writer for each step, including no-op replays.
fn append_snapshot(test: &Desktop, producer: &str, filter: DesktopFilter) -> u64 {
    use agent_run_tracker::adapters::codex::read_codex_for_import;
    use agent_run_tracker::write::{DataRepo, RunOpen, RunRef};

    let target = RunRef {
        repo: "demo",
        month: test
            .run
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap(),
        run_id: test.run.file_stem().unwrap().to_str().unwrap(),
    };
    let source = fs::read(test.root.join("private.jsonl")).unwrap();
    let (mut events, mut diagnostics) = read_codex_for_import(
        target.run_id,
        None,
        producer,
        Some("private"),
        "0",
        source.as_slice(),
        &filter,
    )
    .unwrap();
    let data = DataRepo::new(test.root.join("data"));
    let mut txn = data.begin(target, RunOpen::Existing).unwrap();
    let usage = diagnostics
        .prepare_desktop_usage(&filter, target.run_id, txn.contents(), &mut events)
        .unwrap();
    events.extend(usage);
    txn.stage(&events).unwrap();
    txn.commit().unwrap().report().written as u64
}

enum Replay {
    Cli,
    Snapshots,
}

fn assert_import_equivalence(source: &str, first: usize, last: usize) -> Value {
    check_imports(source, first, last, Replay::Cli)
}

fn check_imports(source: &str, first: usize, last: usize, replay: Replay) -> Value {
    use agent_run_tracker::store::TelemetryDb;

    let lines: Vec<_> = source.lines().collect();
    let full = Desktop::new();
    full.write(source);
    let once = import_ordinals(&full, first, last);
    assert!(once.status.success(), "{once:?}");
    let baseline = full.json(TASK);
    let expected = usage_result(&baseline);
    for cut in first..last {
        for mode in ["split", "reverse-split", "grow", "grow-and-split"] {
            let test = Desktop::new();
            let before = fs::read(&test.run).unwrap();
            let initial = if matches!(mode, "split" | "reverse-split") {
                test.write(source);
                if mode == "split" {
                    import_ordinals(&test, first, cut)
                } else {
                    import_ordinals(&test, cut + 1, last)
                }
            } else {
                test.write(&lines[..=cut].join("\n"));
                import_ordinals(&test, first, if mode == "grow" { last } else { cut })
            };
            if !initial.status.success() {
                assert!(matches!(mode, "grow" | "grow-and-split"), "{initial:?}");
                assert_eq!(initial.status.code(), Some(2), "{initial:?}");
                assert!(
                    String::from_utf8_lossy(&initial.stderr).contains("ambiguous_usage_overlap")
                );
                assert_eq!(fs::read(&test.run).unwrap(), before);
            }
            let old = fs::read(&test.run).unwrap();
            test.write(source);
            if mode == "grow-and-split" && !initial.status.success() {
                let retry = import_ordinals(&test, first, cut);
                assert!(retry.status.success(), "{retry:?}");
            }
            // For every ordering, finish the first cut and any rejected prefix via the CLI.
            let seed =
                (matches!(replay, Replay::Snapshots) && cut != first && initial.status.success())
                    .then(|| serde_json::from_slice::<Value>(&initial.stdout).unwrap());
            let import = |from: usize, to: usize| {
                if let Some(seed) = &seed {
                    let filter = DesktopFilter {
                        from_ordinal: Some(from as u64),
                        to_ordinal: Some(to as u64),
                        finalize: false,
                    };
                    return append_snapshot(&test, seed["producer_id"].as_str().unwrap(), filter);
                }
                let out = import_ordinals(&test, from, to);
                assert!(
                    out.status.success(),
                    "{first}..={last} at {cut} {mode}: {out:?}"
                );
                serde_json::from_slice::<Value>(&out.stdout).unwrap()["events_written"]
                    .as_u64()
                    .unwrap()
            };
            match mode {
                "grow" => import(first, last),
                "reverse-split" => import(first, cut),
                _ => import(cut + 1, last),
            };
            let after = fs::read(&test.run).unwrap();
            assert!(after.starts_with(&old));
            assert_eq!(import(first, last), 0, "{first}..={last} at {cut} {mode}");
            assert_eq!(fs::read(&test.run).unwrap(), after);
            let mut admitted = Vec::new();
            for event in test
                .events()
                .iter()
                .filter(|event| event["event_type"] == "desktop_usage")
            {
                for range in event["ranges"].as_array().unwrap() {
                    admitted
                        .extend(range["first"].as_u64().unwrap()..=range["last"].as_u64().unwrap());
                }
            }
            admitted.sort_unstable();
            assert_eq!(admitted, (first as u64..=last as u64).collect::<Vec<_>>());
            assert_eq!(
                usage_result(&test.rebuilt()),
                expected,
                "rebuild {first}..={last} at {cut} {mode}"
            );
            let reversed: Vec<_> = fs::read_to_string(&test.run)
                .unwrap()
                .lines()
                .rev()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect();
            let mut db = TelemetryDb::open_in_memory().unwrap();
            db.ingest_events(&reversed).unwrap();
            let rebuilt = serde_json::to_value(db.task_summary(DEMO).unwrap()).unwrap();
            assert_eq!(
                usage_result(&rebuilt),
                expected,
                "reverse rebuild {first}..={last} at {cut} {mode}"
            );
        }
    }
    baseline
}

#[test]
fn resumed_snapshot_usage_is_equivalent_across_all_cuts_and_growth() {
    let source = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private","missing_initial_baseline":true}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":10,"output_tokens":2}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":6,"output_tokens":1}}}}
{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":11,"output_tokens":2}}}}
{"ordinal":4,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":106,"output_tokens":21}}}}"#;
    let result = assert_import_equivalence(source, 0, 4);
    assert_eq!(result["observed_input_tokens"], 100);
    assert_eq!(result["observed_output_tokens"], 20);
    assert!(result["total_tokens"].is_null());

    let (prefix, last) = source.rsplit_once('\n').unwrap();
    let zero_growth = r#"{"ordinal":4,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":11,"output_tokens":2}}}}"#;
    let disjoint = Desktop::new();
    disjoint.write(&format!(
        "{prefix}\n{zero_growth}\n{}",
        last.replacen("\"ordinal\":4", "\"ordinal\":5", 1)
    ));
    assert!(import_ordinals(&disjoint, 0, 3).status.success());
    assert!(import_ordinals(&disjoint, 5, 5).status.success());
    assert_eq!(usage_result(&disjoint.json(TASK)), usage_result(&result));
}

#[test]
fn exact_subsets_bound_partial_parents_across_all_cuts_and_growth() {
    for (native, subset, parent, observed, other) in [
        (
            "cached_input_tokens",
            "cache_read_input_tokens",
            "input_tokens",
            "observed_input_tokens",
            "output_tokens",
        ),
        (
            "cache_write_input_tokens",
            "cache_write_input_tokens",
            "input_tokens",
            "observed_input_tokens",
            "output_tokens",
        ),
        (
            "reasoning_output_tokens",
            "reasoning_output_tokens",
            "output_tokens",
            "observed_output_tokens",
            "input_tokens",
        ),
    ] {
        let native_parent = if parent == "input_tokens" {
            "input_tokens"
        } else {
            "output_tokens"
        };
        let snapshot = |ordinal, usage: Value| {
            serde_json::json!({
                "ordinal": ordinal,
                "type": "event_msg",
                "payload": {"type":"token_count", "info":{"total_token_usage":usage}}
            })
            .to_string()
        };
        let source = [
            snapshot(
                0,
                serde_json::json!({(native_parent):0,(other):0,(native):0}),
            ),
            snapshot(1, serde_json::json!({(native_parent):5})),
            snapshot(2, serde_json::json!({(other):1,(native):8})),
            r#"{"ordinal":3,"type":"turn_context","payload":{"model":"demo"}}"#.into(),
            snapshot(
                4,
                serde_json::json!({(native_parent):20,(other):2,(native):10}),
            ),
        ]
        .join("\n");
        let result = check_imports(&source, 0, 2, Replay::Snapshots);
        assert_eq!(result[subset], 8, "{subset}");
        assert_eq!(result[observed], 8, "{observed}");
        assert!(result[parent].is_null(), "{parent}");

        let widened = check_imports(&source, 0, 3, Replay::Snapshots);
        assert_eq!(widened[observed], 8, "{observed}");
        assert!(widened[parent].is_null(), "{parent}");
        assert!(widened[subset].is_null(), "{subset}");

        let same = Desktop::new();
        same.write(&source);
        assert!(import_ordinals(&same, 0, 2).status.success());
        let widen = import_ordinals(&same, 0, 3);
        assert!(widen.status.success(), "{widen:?}");
        assert_eq!(usage_result(&same.json(TASK)), usage_result(&widened));
        let revision = same.events().pop().unwrap();
        assert_eq!(revision["usage"][subset], 8, "{subset}");
        assert_eq!(revision["usage"][parent], 8, "{parent}");
    }
}

#[test]
fn growing_snapshot_replay_does_not_copy_previous_credits() {
    use agent_run_tracker::store::TelemetryDb;
    use std::io::Write;

    let growing = Desktop::new();
    let one_shot = Desktop::new();
    let mut source = fs::File::create(growing.root.join("private.jsonl")).unwrap();
    let mut sizes = Vec::new();
    let mut producer: Option<String> = None;
    for count in 1..=128 {
        writeln!(source, "{}", serde_json::json!({
            "ordinal":count - 1, "type":"event_msg",
            "payload":{"type":"token_count", "info":{"total_token_usage":{"input_tokens":count,"output_tokens":count}}},
        })).unwrap();
        // The CLI must be able to continue the writer's history at every size check.
        let checkpoint = [32, 64, 128].contains(&count);
        if let Some(id) = &producer
            && !checkpoint
        {
            assert_eq!(
                append_snapshot(&growing, id, DesktopFilter::default()),
                1,
                "{count}"
            );
        } else {
            let import = growing.json(IMPORT);
            assert_eq!(import["events_written"], 1);
            let id = import["producer_id"].as_str().unwrap();
            assert_eq!(producer.get_or_insert_with(|| id.to_owned()), id);
        }
        if checkpoint {
            let revisions: Vec<_> = growing
                .events()
                .into_iter()
                .filter(|event| event["event_type"] == "desktop_usage")
                .collect();
            let credits: usize = revisions
                .iter()
                .map(|event| event["credits"].as_array().unwrap().len())
                .sum();
            assert_eq!(credits, 2 * count);
            sizes.push(fs::metadata(&growing.run).unwrap().len());
        }
    }
    drop(source);
    fs::copy(
        growing.root.join("private.jsonl"),
        one_shot.root.join("private.jsonl"),
    )
    .unwrap();
    one_shot.json(IMPORT);
    let full_size = fs::metadata(&one_shot.run).unwrap().len();
    eprintln!(
        "Desktop usage JSONL bytes at 32/64/128 snapshots: {sizes:?}; one-shot 128: {full_size}"
    );
    assert!(sizes.windows(2).all(|pair| pair[1] * 2 < pair[0] * 5));
    assert!(sizes[2] < full_size * 6);
    assert_eq!(growing.json(IMPORT)["events_written"], 0);
    growing.json(&["validate"]);
    let expected = one_shot.json(TASK);
    assert_eq!(expected["total_tokens"], 256);
    assert_eq!(usage_result(&growing.json(TASK)), usage_result(&expected));
    let reversed: Vec<_> = fs::read_to_string(&growing.run)
        .unwrap()
        .lines()
        .rev()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&reversed).unwrap();
    assert_eq!(
        usage_result(&serde_json::to_value(db.task_summary(DEMO).unwrap()).unwrap()),
        usage_result(&expected)
    );
}

#[test]
fn desktop_usage_delta_extends_a_legacy_snapshot_in_either_file_order() {
    let source = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1,"output_tokens":1}}}}
{"ordinal":1,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":2,"output_tokens":2}}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":3,"output_tokens":3}}}}"#;
    let (prefix, _) = source.rsplit_once('\n').unwrap();
    let test = Desktop::new();
    test.write(prefix);
    test.json(IMPORT);
    let initial = fs::read_to_string(&test.run).unwrap();
    let legacy = initial
        .replace("\"update\":\"delta\",", "")
        .replace("codex-desktop-0.4", "codex-desktop-0.2");
    assert_ne!(legacy, initial);
    fs::write(&test.run, &legacy).unwrap();
    test.json(&["validate"]);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    test.write(source);
    assert_eq!(test.json(IMPORT)["events_written"], 1);
    let current = fs::read_to_string(&test.run).unwrap();
    assert!(current.starts_with(&legacy));
    let final_revision = test.events().pop().unwrap();
    assert_eq!(
        final_revision["ranges"],
        serde_json::json!([{"first":2,"last":2}])
    );
    assert_eq!(final_revision["credits"].as_array().unwrap().len(), 2);

    let lines: Vec<_> = current.lines().collect();
    fs::write(
        &test.run,
        format!("{}\n{}\n{}\n{}\n", lines[0], lines[1], lines[3], lines[2]),
    )
    .unwrap();
    test.json(&["validate"]);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    assert_eq!(test.json(TASK)["total_tokens"], 6);

    fs::write(
        &test.run,
        format!("{}\n{}\n{}\n", lines[0], lines[1], lines[3]),
    )
    .unwrap();
    assert_eq!(test.command(&["validate"]).status.code(), Some(2));
    assert_eq!(test.command(IMPORT).status.code(), Some(2));
}

#[test]
fn late_responses_retire_gaps_on_both_sides_of_the_cut() {
    let source = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"output_tokens":0}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":3,"output_tokens":1}}}
{"ordinal":2,"type":"turn_context","payload":{"model":"demo"}}
{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":5}}}}
{"ordinal":4,"type":"token_usage_record","payload":{"response_id":"b","usage":{"input_tokens":7,"output_tokens":4}}}
{"ordinal":5,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":5}}}}"#;
    for (first, last, expected_input, expected_output) in [(0, 2, 3, 1), (2, 5, 7, 4)] {
        let result = assert_import_equivalence(source, first, last);
        assert_eq!(result["input_tokens"], expected_input);
        assert_eq!(result["output_tokens"], expected_output);
        assert_eq!(result["single_model_requests"], 1);
        assert_eq!(result["request_count_known"], true);

        // Rebuild a Run containing the older per-snapshot gap shape, then
        // append a revision using the original producer and slice.
        let legacy = Desktop::new();
        let run_id = legacy.run.file_stem().unwrap().to_str().unwrap();
        let prefix = source.lines().take(4).collect::<Vec<_>>().join("\n");
        let producer = "previous-desktop-producer";
        let (events, _) = agent_run_tracker::adapters::codex::read_codex_jsonl(
            run_id,
            None,
            producer,
            Some("private"),
            "",
            prefix.as_bytes(),
            &agent_run_tracker::adapters::codex::DesktopFilter {
                from_ordinal: Some(first as u64),
                to_ordinal: Some(last as u64),
                finalize: false,
            },
        )
        .unwrap();
        let mut record = fs::read_to_string(&legacy.run).unwrap();
        for event in events {
            record.push_str(&serde_json::to_string(&event).unwrap());
            record.push('\n');
        }
        fs::write(&legacy.run, &record).unwrap();
        assert!(legacy.json(TASK)["total_tokens"].is_null());
        legacy.write(source);
        legacy.json(&options(
            IMPORT,
            &[
                "--from-ordinal",
                &first.to_string(),
                "--to-ordinal",
                &last.to_string(),
                "--producer-id",
                producer,
            ],
        ));
        assert!(
            fs::read(&legacy.run)
                .unwrap()
                .starts_with(record.as_bytes())
        );
        assert_eq!(usage_result(&legacy.json(TASK)), usage_result(&result));
        legacy.json(&["validate"]);
    }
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
    assert_eq!(test.json(&options(IMPORT, flags))["events_written"], 2);
    assert_eq!(test.events()[2]["status"], "succeeded");
    assert_eq!(test.json(&options(IMPORT, flags))["events_written"], 0);
}

#[test]
fn a_tool_only_import_checks_actual_claims_of_an_earlier_run() {
    for (detail, previous_requests, previous_tools) in [
        (
            r#"{"ordinal":1,"type":"response_item","payload":{"type":"web_search_call","id":"x","status":"completed"}}"#,
            0,
            1,
        ),
        (
            r#"{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":5,"output_tokens":1}}}"#,
            1,
            0,
        ),
    ] {
        let lines = [
            r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":0,"output_tokens":0}}}}"#,
            detail,
            r#"{"ordinal":2,"type":"turn_context","payload":{"model":"demo"}}"#,
            r#"{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":2}}}}"#,
            r#"{"ordinal":4,"type":"response_item","payload":{"type":"web_search_call","id":"y","status":"completed"}}"#,
        ];
        let complete = lines.join("\n");
        for visible in [3, 5] {
            let mut test = Desktop::new();
            test.write(&lines[..visible].join("\n"));
            test.json(&options(IMPORT, &["--to-ordinal", "2"]));
            test.json(&[
                "run",
                "end",
                "--status",
                "succeeded",
                "--completeness",
                "partial",
                "--gap-reason",
                if previous_requests == 0 {
                    "missing_usage"
                } else {
                    "missing_request_latency"
                },
            ]);
            let first_run = test.run.clone();
            let published = fs::read(&first_run).unwrap();
            let old_task = test.json(TASK);
            let exact = previous_requests == 1 && visible == 3;
            assert_eq!(old_task["total_tokens"].as_u64(), exact.then_some(6));
            assert_eq!(old_task["request_count_known"], exact);
            assert_eq!(old_task["tool_logical_calls"], previous_tools);
            assert_eq!(old_task["single_model_requests"], previous_requests);

            test.write(&complete);
            test.start_task_run(NEXT);
            let before = fs::read(&test.run).unwrap();
            let range = &["--from-ordinal", "4", "--to-ordinal", "4"];
            let inspect = test.json(&options(INSPECT, range));
            assert_eq!(inspect["tools"], 1);
            assert_eq!(inspect["requests"], 0);
            assert_eq!(inspect["usage_summaries"], 0);
            let imported = test.command(&options(IMPORT, range));
            if exact {
                assert_eq!(imported.status.code(), Some(2), "{imported:?}");
                assert!(
                    String::from_utf8_lossy(&imported.stderr).contains("ambiguous_usage_overlap")
                );
                assert_eq!(fs::read(&test.run).unwrap(), before);
            } else {
                assert!(imported.status.success(), "{imported:?}");
                assert_eq!(test.json(&options(IMPORT, range))["events_written"], 0);
            }
            assert_eq!(fs::read(&first_run).unwrap(), published);
            test.json(&["validate"]);
            test.json(&["sync", "rebuild", "--db", "tools.sqlite"]);
            let rebuilt_old = test.json(&options(TASK, &["--db", "tools.sqlite"]));
            assert_eq!(usage_result(&rebuilt_old), usage_result(&old_task));
            assert_eq!(rebuilt_old["tool_logical_calls"], previous_tools);
            let rebuilt_new = test.json(&["report", "task", NEXT, "--db", "tools.sqlite"]);
            assert_eq!(rebuilt_new["tool_logical_calls"], u64::from(!exact));
            assert!(rebuilt_new["total_tokens"].is_null());
        }
    }
}

#[test]
fn a_tool_only_run_can_keep_unallocated_counter_measurements_after_regrouping() {
    let prefix = r#"{"ordinal":0,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":0}}}}
{"ordinal":1,"type":"token_usage_record","payload":{"response_id":"a","usage":{"input_tokens":8,"output_tokens":1}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":6}}}}
{"ordinal":3,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":10}}}}
{"ordinal":4,"type":"response_item","payload":{"type":"web_search_call","id":"x","status":"completed"}}"#;
    let suffix = r#"{"ordinal":5,"type":"token_usage_record","payload":{"response_id":"b","usage":{"input_tokens":1,"cache_write_input_tokens":1,"output_tokens":1}}}
{"ordinal":6,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"cache_write_input_tokens":11}}}}
{"ordinal":7,"type":"response_item","payload":{"type":"web_search_call","id":"y","status":"completed"}}"#;
    let mut test = Desktop::new();
    test.write(prefix);
    let tools = import_ordinals(&test, 3, 4);
    assert!(tools.status.success(), "{tools:?}");
    test.json(&["run", "end", "--status", "succeeded"]);
    let first_run = test.run.clone();
    let published = fs::read(&first_run).unwrap();
    let prior = test.json(TASK);
    assert_eq!(prior["tool_logical_calls"], 1);
    assert!(prior["observed_input_tokens"].is_null());
    assert_eq!(prior["request_count_known"], false);
    let events = test.events();
    let revision = events
        .iter()
        .find(|ev| ev["event_type"] == "desktop_usage")
        .unwrap();
    assert!(
        revision["credits"]
            .as_array()
            .unwrap()
            .iter()
            .any(|credit| credit["snapshot"] == 3 && credit["tokens"] == 4)
    );

    test.write(&format!("{prefix}\n{suffix}"));
    test.start_run();
    let second = import_ordinals(&test, 7, 7);
    assert!(second.status.success(), "{second:?}");
    assert_eq!(fs::read(&first_run).unwrap(), published);
    let task = test.json(TASK);
    assert_eq!(task["tool_logical_calls"], 2);
    assert_eq!(usage_result(&task), usage_result(&prior));
    assert_task_rebuild(&test, &task);
    let rebuilt = test.json(&options(TASK, &["--db", "usage.sqlite"]));
    assert_eq!(rebuilt["tool_logical_calls"], 2);
}

#[test]
fn zero_token_responses_still_claim_a_request_in_their_run() {
    for (output, producer) in [
        (0, &[][..]),
        (1, &[][..]),
        (0, &["--producer-id", "alias"][..]),
    ] {
        let response = serde_json::json!({
            "ordinal": 0,
            "type": "token_usage_record",
            "payload": {"response_id": "r0", "model": "demo", "usage": {
                "input_tokens": 0, "output_tokens": output,
            }}
        });
        let mut test = Desktop::new();
        test.write(&response.to_string());
        test.json(IMPORT);
        assert_eq!(test.json(IMPORT)["events_written"], 0);
        test.json(&["run", "end", "--status", "succeeded"]);
        let first_run = test.run.clone();
        let published = fs::read(&first_run).unwrap();
        test.start_run();
        let before = fs::read(&test.run).unwrap();
        let duplicate = test.command(&options(IMPORT, producer));
        assert_eq!(duplicate.status.code(), Some(2), "{duplicate:?}");
        assert!(String::from_utf8_lossy(&duplicate.stderr).contains("ambiguous_usage_overlap"));
        assert_eq!(fs::read(&first_run).unwrap(), published);
        assert_eq!(fs::read(&test.run).unwrap(), before);
        let task = test.json(TASK);
        assert_eq!(task["single_model_requests"], 1);
        assert_eq!(task["request_count_known"], true);
        crate::assert_uncovered_total(&task, 0, output, 1);
        assert_task_rebuild(&test, &task);

        // A distinct zero reading closes that gap without adding tokens.
        let mut distinct = response.clone();
        distinct["ordinal"] = 1.into();
        distinct["payload"]["response_id"] = "r1".into();
        distinct["payload"]["usage"]["output_tokens"] = 0.into();
        test.write(&format!("{response}\n{distinct}"));
        let second = [IMPORT, &["--from-ordinal", "1"], producer].concat();
        test.json(&second);
        assert_eq!(test.json(&second)["events_written"], 0);
        let task = test.json(TASK);
        assert_eq!(task["single_model_requests"], 2);
        assert_eq!(task["request_count_known"], true);
        assert_eq!(task["total_tokens"], output);
        assert_task_rebuild(&test, &task);
    }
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
    assert_eq!(test.json(&options(IMPORT, range))["events_written"], 2);
    assert_eq!(test.json(IMPORT)["events_written"], 2);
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
    assert_eq!(test.json(IMPORT)["events_written"], 3);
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
        assert_eq!(test.json(&options(IMPORT, flags))["events_written"], 2);
        assert_eq!(test.events()[2]["status"], expected);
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
        let initial = if status == "failed" {
            "unknown"
        } else {
            "pending"
        };
        assert_eq!(test.json(&preview)["native_tools"][initial], 1, "{status}");
        assert_eq!(test.json(&ingest)["events_written"], 2, "{status}");
        assert_eq!(test.json(TASK)["outcomes"]["tools"]["results"][initial], 1);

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
        let admitted = u64::from(waiting.contains("session_meta"));
        assert_eq!(test.json(IMPORT)["events_written"], admitted);
    }
    test.write(r#"{"type":"turn.completed","usage":{"input_tokens":2,"output_tokens":1}}"#);
    let cli = test.json(INSPECT);
    assert_eq!(cli["source"], "codex_cli_jsonl");
    assert!(cli.get("native_tools").is_none());
    assert_eq!(test.json(IMPORT)["events_written"], 1);
    assert_eq!(test.json(IMPORT)["events_written"], 0);
    for cmd in [INSPECT, IMPORT] {
        let out = test.command(&options(cmd, &["--from-ordinal", "1"]));
        assert_eq!(out.status.code(), Some(2));
    }
    test.write(r#"{"type":"response_item","payload":{"type":"function_call","name":"lookup","call_id":"a"}}"#);
    assert_eq!(test.json(INSPECT)["pending_tools"], 1);
    assert_eq!(test.json(IMPORT)["events_written"], 1);
    assert_eq!(test.events().last().unwrap()["status"], "pending");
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

/// A late `session_meta` must not move responses a shorter prefix identified.
#[test]
fn desktop_anchor_stays_put_when_session_meta_arrives_late() {
    let test = Desktop::new();
    let response = r#"{"ordinal":0,"type":"token_usage_record","payload":{"session_id":"S","thread_id":"T","response_id":"R","usage":{"input_tokens":12,"output_tokens":3}}}"#;
    test.write(response);
    // The response's own session ID is the anchor, so naming it agrees.
    let explicit = test.json(&options(INSPECT, &["--source-anchor", "S"]));
    assert_eq!(explicit["requests"], 1);
    assert_eq!(test.json(IMPORT)["events_written"], 2);

    test.write(&format!(
        "{response}\n{}",
        r#"{"ordinal":1,"type":"session_meta","payload":{"id":"S"}}"#
    ));
    // The request keeps its ID; only the range record grows to the new ordinal.
    let again = test.json(IMPORT);
    assert_eq!(again["events_skipped_duplicate"], 1, "{again}");
    assert_eq!(again["events_written"], 1, "{again}");
    let requests = |test: &Desktop| {
        test.events()
            .iter()
            .filter(|ev| ev["event_type"] == "request_completed")
            .count()
    };
    assert_eq!(requests(&test), 1);
    // Replaying from another machine writes nothing either.
    assert_eq!(
        test.json(&options(IMPORT, &["--producer-id", "other-machine"]))["events_written"],
        0
    );

    test.write(&format!(
        "{response}\n{}",
        r#"{"ordinal":1,"type":"session_meta","payload":{"id":"other"}}"#
    ));
    assert_eq!(test.command(IMPORT).status.code(), Some(2));

    test.json(&["run", "end", "--status", "succeeded"]);
    test.json(&["validate"]);
    test.json(&["sync", "rebuild", "--db", "cache.sqlite"]);
    let report = test.json(TASK);
    assert_eq!(report["single_model_requests"], 1);
    assert_eq!(report["input_tokens"], 12);
    assert_eq!(report["output_tokens"], 3);
}

/// Metadata found later is one revision, whichever machine imports it.
#[test]
fn desktop_metadata_revision_is_written_once_across_producers() {
    let test = Desktop::new();
    let first = concat!(
        r#"{"ordinal":0,"type":"session_meta","payload":{"id":"S"}}"#,
        "\n",
        r#"{"ordinal":1,"timestamp_ms":1600000000000,"type":"token_usage_record","payload":{"response_id":"R","usage":{"input_tokens":12,"output_tokens":3}}}"#,
    );
    test.write(first);
    assert_eq!(
        test.json(&options(IMPORT, &["--producer-id", "machine-a"]))["events_written"],
        2
    );
    let initial = test.json(TASK)["runs"][0]["timing"].clone();
    assert_eq!(initial["observed_requests"], 1);
    assert_eq!(initial["timed_requests"], 1);
    assert!(initial["observation_span_ms"].is_null());
    assert!(initial["diagnostics"].is_null());
    test.write(&format!(
        "{first}\n{}",
        r#"{"ordinal":2,"timestamp_ms":1600000000000,"type":"token_usage_record","payload":{"response_id":"R","model":"demo","usage":{"input_tokens":12,"output_tokens":3}}}"#
    ));
    let revised = test.json(&options(IMPORT, &["--producer-id", "machine-b"]));
    assert_eq!(test.json(TASK)["runs"][0]["timing"], initial);
    let requests = || {
        test.events()
            .into_iter()
            .filter(|ev| ev["event_type"] == "request_completed")
            .collect::<Vec<_>>()
    };
    assert_eq!(requests().len(), 2, "{revised}");
    assert_eq!(requests()[1]["raw_model_id"], "demo");
    let again = test.json(&options(IMPORT, &["--producer-id", "machine-c"]));
    assert_eq!(requests().len(), 2, "{again}");
    test.json(&["run", "end", "--status", "succeeded"]);
    test.json(&["validate"]);
    test.json(&["sync", "rebuild", "--db", "cache.sqlite"]);
    let report = test.json(TASK);
    assert_eq!(report["single_model_requests"], 1);
    assert_eq!(report["input_tokens"], 12);
    let timing = &report["runs"][0]["timing"];
    assert_eq!(timing["observed_requests"], 1);
    assert_eq!(timing["timed_requests"], 1);
    assert!(timing["observation_span_ms"].is_null());
    assert!(timing["diagnostics"].is_null());
}

/// Desktop names one model `gpt-…` in some records and `openai/gpt-…` in
/// others: records keep the name Desktop first wrote, a replay under the
/// other name changes nothing, and reports name one canonical model.
#[test]
fn desktop_keeps_qualified_model_names_and_replays_either_spelling() {
    for (first, second) in [
        ("openai/gpt-6.2-sol", "gpt-6.2-sol"),
        ("gpt-6.2-sol", "openai/gpt-6.2-sol"),
    ] {
        let test = Desktop::new();
        let line = |model: &str| {
            format!(
                r#"{{"ordinal":0,"type":"turn_context","payload":{{"model":"{model}","effort":"high"}}}}
{{"ordinal":1,"type":"token_usage_record","payload":{{"response_id":"r","model":"{model}","usage":{{"input_tokens":12,"output_tokens":3}}}}}}"#
            )
        };
        test.write(&line(first));
        let ingest = options(IMPORT, &["--finalize"]);
        assert_eq!(test.json(&ingest)["events_written"], 2);
        let before = fs::read(&test.run).unwrap();
        test.write(&line(second));
        let replay = test.json(&ingest);
        assert_eq!(replay["events_written"], 0, "{first} then {second}");
        assert_eq!(fs::read(&test.run).unwrap(), before);
        let request = test
            .events()
            .into_iter()
            .find(|ev| ev["event_type"] == "request_completed")
            .unwrap();
        assert_eq!(request["raw_model_id"], first);
        test.json(&["run", "end", "--status", "succeeded"]);
        test.json(&["validate"]);
        let report = test.json(TASK);
        assert_eq!(report["single_model_requests"], 1);
        let text = report.to_string();
        assert!(text.contains("openai/gpt-6.2-sol[high]"), "{text}");
    }
}

/// A model of another provider reached through Desktop keeps its qualified
/// name; the bare and qualified names report one canonical model.
#[test]
fn desktop_accepts_provider_qualified_names_of_any_provider() {
    for (qualified, bare) in [
        ("moonshotai/kimi-k3", "kimi-k3"),
        ("anthropic/claude-opus-5-5", "claude-opus-5-5"),
    ] {
        let test = Desktop::new();
        test.write(&format!(
            r#"{{"ordinal":0,"type":"turn_context","payload":{{"model":"{bare}","effort":"low"}}}}
{{"ordinal":1,"type":"token_usage_record","payload":{{"response_id":"a","model":"{qualified}","usage":{{"input_tokens":12,"output_tokens":3}}}}}}
{{"ordinal":2,"type":"token_usage_record","payload":{{"response_id":"b","usage":{{"input_tokens":5,"output_tokens":1}}}}}}"#
        ));
        assert_eq!(test.json(&options(INSPECT, &["--finalize"]))["requests"], 2);
        test.json(&options(IMPORT, &["--finalize"]));
        let raw: Vec<Value> = test
            .events()
            .into_iter()
            .filter(|ev| ev["event_type"] == "request_completed")
            .map(|ev| ev["raw_model_id"].clone())
            .collect();
        assert_eq!(raw, [qualified, bare]);
        test.json(&["run", "end", "--status", "succeeded"]);
        test.json(&["validate"]);
        let text = test.json(TASK).to_string();
        assert!(text.contains(&format!("\"{qualified}[low]\":2")), "{text}");
    }
}

/// A revision that adds metadata to a published response keeps the model
/// name the response was first published with, when the later records name
/// the same model under the other spelling.
#[test]
fn a_desktop_revision_keeps_the_first_spelling_of_its_model() {
    for (first, second) in [
        ("openai/gpt-6.2-sol", "gpt-6.2-sol"),
        ("gpt-6.2-sol", "openai/gpt-6.2-sol"),
    ] {
        let test = Desktop::new();
        let prefix = format!(
            r#"{{"ordinal":0,"type":"session_meta","payload":{{"id":"S"}}}}
{{"ordinal":1,"type":"turn_context","payload":{{"model":"{first}"}}}}
{{"ordinal":2,"type":"token_usage_record","payload":{{"response_id":"R","usage":{{"input_tokens":12,"output_tokens":3}}}}}}"#
        );
        test.write(&prefix);
        assert_eq!(test.json(IMPORT)["events_written"], 2);
        test.write(&format!(
            r#"{prefix}
{{"ordinal":3,"type":"turn_context","payload":{{"turn_id":"T","model":"{second}","effort":"high"}}}}
{{"ordinal":4,"type":"token_usage_record","payload":{{"response_id":"R","turn_id":"T","model":"{second}","usage":{{"input_tokens":12,"output_tokens":3}}}}}}"#
        ));
        let revised = test.json(IMPORT);
        let requests: Vec<Value> = test
            .events()
            .into_iter()
            .filter(|ev| ev["event_type"] == "request_completed")
            .collect();
        assert_eq!(requests.len(), 2, "{first}: {revised}");
        assert_eq!(requests[1]["raw_model_id"], first);
        assert_eq!(requests[1]["effort"]["configured_effort"], "high");
        test.json(&["run", "end", "--status", "succeeded"]);
        test.json(&["validate"]);
        test.json(&["sync", "rebuild", "--db", "cache.sqlite"]);
        let report = test.json(TASK);
        assert_eq!(report["single_model_requests"], 1);
        let text = report.to_string();
        assert!(text.contains("openai/gpt-6.2-sol[high]"), "{text}");
    }
}
