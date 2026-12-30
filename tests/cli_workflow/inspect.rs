//! Observe only what an import would publish from the same selection.
use std::fs;
use std::path::{Path, PathBuf};

use agent_run_tracker::adapters::copilot_otel;
use serde_json::{Value, json};

use super::{declare_datasets, init_empty_repo, run_art, temp_dir};

fn json_at(root: &Path, args: &[&str]) -> Value {
    let out = run_art(
        root,
        &root.join("config.json"),
        &[&["--json"][..], args].concat(),
    );
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn t3_file_context_separates_native_version_and_explicit_runtime() {
    let root = temp_dir("t3-preview");
    let t3 = "t3tools/t3code/desktop";
    fs::write(root.join("session.jsonl"), r#"{"type":"session_meta","payload":{"id":"hidden-session","cli_version":"0.151.2"}}
{"type":"turn_context","payload":{"model":"gpt-5.4"}}
{"type":"token_usage_record","payload":{"response_id":"r1","usage":{"input_tokens":10,"output_tokens":2}}}
"#).unwrap();
    let args = [
        "ingest",
        "inspect",
        "codex",
        "--file",
        "session.jsonl",
        "--harness",
        t3,
    ];
    let host = json_at(&root, &args);
    assert!(host["identity"]["runtime_id"].is_null());
    let report = json_at(&root, &[&args[..], &["--runtime", "openai/codex"]].concat());
    assert_eq!(report["identity"]["source"], "codex_desktop_jsonl");
    assert_eq!(report["identity"]["runtime_version"], "0.151.2");
    assert_eq!(report["identity"]["harness_id"], t3);
    assert!(report["identity"]["harness_version"].is_null());
    assert_eq!(report["request_coverage"]["observed_request_count"], 1);
    assert!(report["request_coverage"]["exact_request_count"].is_null());
    assert!(!report.to_string().contains("hidden-session"));

    fs::write(root.join("step.jsonl"), r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":10,"output_tokens":2}
"#).unwrap();
    let ag = json_at(
        &root,
        &[
            "ingest",
            "inspect",
            "antigravity",
            "--file",
            "step.jsonl",
            "--source-anchor",
            "private-session",
            "--harness",
            t3,
            "--runtime",
            "google/antigravity",
            "--from-step",
            "1",
            "--to-step",
            "1",
        ],
    );
    assert_eq!(ag["identity"]["source"], "antigravity_transcript");
    assert!(ag["identity"]["runtime_version"].is_null());
    assert_eq!(ag["request_coverage"]["observed_request_count"], 1);

    let reject = |extra: &[&str]| {
        let out = run_art(
            &root,
            &root.join("config.json"),
            &[&["--json"][..], &args, extra].concat(),
        );
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("source_mismatch"));
    };
    reject(&["--runtime", "google/antigravity"]);
    fs::write(
        root.join("session.jsonl"),
        r#"{"type":"thread.started","thread_id":"th_main"}
{"type":"turn.completed","usage":{"input_tokens":10,"output_tokens":2}}
"#,
    )
    .unwrap();
    reject(&["--runtime", "openai/codex", "--execution-id", "one"]);
    let direct = json_at(
        &root,
        &[
            "ingest",
            "inspect",
            "codex",
            "--file",
            "session.jsonl",
            "--harness",
            "openai/codex/cli",
            "--runtime",
            "openai/codex",
            "--execution-id",
            "one",
        ],
    );
    assert_eq!(direct["request_coverage"]["observed_request_count"], 0);
    assert_eq!(direct["request_coverage"]["request_count_known"], false);
}

const MCODE: &[&str] = &["ingest", "inspect", "mcode", "--file", "messages.jsonl"];

fn message(at: i64, name: Option<&str>) -> String {
    json!({"message_id":format!("msg_{at}"), "turn_id":"t", "message":{
        "role":"assistant", "timestamp":at, "model":name, "api":"test-protocol",
        "responseId":format!("resp_{at}"), "stopReason":"stop",
        "content":[{"type":"text","text":"private prompt"}]
    }})
    .to_string()
}

#[test]
fn workflow_mcode_inheritance_distinguishes_replay_from_request_ownership() {
    let root = temp_dir("mcode-inherited");
    init_empty_repo(&root);
    declare_datasets(&root.join("data"));
    let harness = "minimax/minimax-code/desktop";
    let opts = &["--data-repo", "data", "--repo", "demo"][..];
    let run = |args: &[&str]| json_at(&root, &[opts, args].concat());
    let start = |task: &str| run(&["run", "start", "--harness", harness, "--task", task]);
    let parent = message(1000, Some("MiniMax-M4"));
    let continued = message(1500, Some("MiniMax-M4"));
    let own = message(2000, Some("MiniMax-M4"));
    for (session, log) in [
        ("parent", format!("{parent}\n")),
        ("continuation", format!("{parent}\n{continued}\n")),
        ("fork", format!("{parent}\n{own}\n")),
    ] {
        let dir = root.join(session);
        fs::create_dir(&dir).unwrap();
        fs::write(
            dir.join("manifest.json"),
            json!({"sessionId":session}).to_string(),
        )
        .unwrap();
        fs::write(dir.join("messages.jsonl"), log).unwrap();
    }
    let routes = super::registry::workflow(
        &root,
        harness,
        &[],
        "inherited-history",
        "minimax_code_session_jsonl",
    );

    // Replaying an inherited request in its own Run skips the copy.
    let first = start("gh:illusion-tech/demo#1");
    let original = run(&["ingest", "mcode", "--file", "parent/messages.jsonl"]);
    assert_eq!(original["events_written"], 1);
    let continuation = &["ingest", "mcode", "--file", "continuation/messages.jsonl"];
    let written = run(continuation);
    assert_eq!(written["run_id"], first["run_id"]);
    assert_eq!(written["events_written"], 1);
    assert_eq!(written["events_skipped_duplicate"], 1);
    assert_eq!(run(continuation)["events_written"], 0);
    run(&["run", "end", "--status", "succeeded"]);

    // A new Run still sees the inherited request. It cannot claim it.
    let second = start("gh:illusion-tech/demo#2");
    let file = second["jsonl_path"].as_str().unwrap();
    let before = fs::read(file).unwrap();
    let inspect = &[
        "ingest",
        "inspect",
        "mcode",
        "--file",
        "fork/messages.jsonl",
    ][..];
    let import = &["ingest", "mcode", "--file", "fork/messages.jsonl"][..];
    assert_eq!(run(inspect)["requests"], 2);
    let rejected = run_art(
        &root,
        &root.join("config.json"),
        &[&["--json"][..], opts, import].concat(),
    );
    assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
    assert!(
        String::from_utf8_lossy(&rejected.stderr).contains("record_owned_by_other_run"),
        "{rejected:?}"
    );
    assert_eq!(fs::read(file).unwrap(), before);

    let own_range = &["--since-ms", "2000", "--until-ms", "2000"][..];
    let selected = run(&[inspect, own_range].concat());
    assert_eq!(selected["requests"], 1);
    assert_eq!(selected["range"]["first_request_at_ms"], 2000);
    let written = run(&[import, own_range].concat());
    assert_eq!(written["run_id"], second["run_id"]);
    assert_eq!(written["events_written"], 1);
    assert_eq!(written["events_skipped_duplicate"], 0);
    fs::remove_dir_all(root).unwrap();

    let row = &routes[0];
    assert_eq!(row["via"], "direct");
    assert_eq!(row["status"], "check_input");
    let required = row["requires"].as_array().unwrap();
    let limits = row["limits"].as_array().unwrap();
    assert!(required.contains(&json!("stable_response_ids")), "{row}");
    assert!(required.contains(&json!("separate_run_own_range")), "{row}");
    assert!(limits.contains(&json!("same_run_dedup_only")), "{row}");
    assert!(limits.contains(&json!("unverified_range_gap")), "{row}");
    assert!(limits.contains(&json!("no_delegation")), "{row}");
}

#[test]
fn mcode_range_includes_both_endpoints_and_keeps_late_tool_results() {
    let root = temp_dir("inspect-mcode");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcode-session");
    fs::copy(fixture.join("manifest.json"), root.join("manifest.json")).unwrap();
    let source = fs::read_to_string(fixture.join("messages.jsonl")).unwrap();
    let input = format!(
        "{}\n{}\n{{\"unfinished\":",
        message(1, Some("gpt-5.4")),
        source
    );
    fs::write(root.join("messages.jsonl"), &input).unwrap();
    let bounds = ["--since-ms", "1767225601000", "--until-ms", "1767225621000"];
    let dry = json_at(&root, &[MCODE, &bounds].concat());
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["requests"], 2);
    assert_eq!(dry["tools"], 3);
    assert_eq!(dry["pending_tools"], 0);
    assert_eq!(dry["incomplete_tail"], true);
    assert_eq!(
        dry["identity"],
        json!({
            "source":"minimax_code_session_jsonl", "registry_version":agent_run_registry::VERSION,
            "harness_version":null, "version_reason":"missing", "unattributed_requests":0,
            "observed_models":[{"raw_model_id":"MiniMax-M4","canonical_id":"minimax/MiniMax-M4","registered":true,"requests":2}]
        })
    );
    assert_eq!(
        dry["range"],
        json!({
            "unit":"request", "inclusive":true, "missing_times":0,
            "requested":{"since_ms":1_767_225_601_000_i64,"until_ms":1_767_225_621_000_i64},
            "first_request_at_ms":1_767_225_601_000_i64, "last_request_at_ms":1_767_225_621_000_i64
        })
    );
    assert!(!dry.to_string().contains("mvs_"));
    let empty = json_at(
        &root,
        &[
            MCODE,
            &["--since-ms", "1767225621001", "--until-ms", "1767225649999"],
        ]
        .concat(),
    );
    assert_eq!(empty["requests"], 0);
    assert_eq!(empty["identity"]["observed_models"], json!([]));
    assert_eq!(empty["range"]["first_request_at_ms"], Value::Null);
    assert_eq!(empty["range"]["last_request_at_ms"], Value::Null);
    let tail = json_at(&root, &[MCODE, &["--since-ms", "1767225650000"]].concat());
    assert_eq!(tail["pending_tools"], 1);
    assert_eq!(tail["requests"], 1);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
    assert_eq!(
        fs::read_to_string(root.join("messages.jsonl")).unwrap(),
        input
    );

    init_empty_repo(&root);
    declare_datasets(&root.join("data"));
    let opts = &["--data-repo", "data", "--repo", "demo"][..];
    json_at(
        &root,
        &[
            opts,
            &[
                "run",
                "start",
                "--task",
                "gh:illusion-tech/demo#1",
                "--harness",
                "minimax/minimax-code/desktop",
            ],
        ]
        .concat(),
    );
    let imported = json_at(
        &root,
        &[
            opts,
            &["ingest", "mcode", "--file", "messages.jsonl"],
            &bounds,
        ]
        .concat(),
    );
    assert_eq!(imported["events_written"], dry["events"]);
    assert_eq!(imported["incomplete_tail"], dry["incomplete_tail"]);
    assert!(imported.get("identity").is_none() && imported.get("range").is_none());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn group_by_observed_spelling_and_account_for_unknown_and_missing_models() {
    let root = temp_dir("inspect-models");
    let input = [
        message(3, Some("MiniMax-M4")),
        message(2, Some("minimax/MiniMax-M4")),
        message(4, Some("gpt-5.4")),
        message(1, None),
        message(6, Some("gpt-99-unknown")),
        message(5, Some("mvs_private_session")),
        message(7, Some("private prompt --private-arg")),
    ]
    .join("\n");
    fs::write(root.join("messages.jsonl"), input).unwrap();
    let dry = json_at(&root, MCODE);
    assert_eq!(dry["requests"], 7);
    assert_eq!(dry["range"]["first_request_at_ms"], 1);
    assert_eq!(dry["range"]["last_request_at_ms"], 7);
    assert_eq!(dry["identity"]["unattributed_requests"], 1);
    assert_eq!(
        dry["identity"]["observed_models"],
        json!([
            {"raw_model_id":null, "canonical_id":null,"registered":false,"requests":3},
            {"raw_model_id":"MiniMax-M4","canonical_id":"minimax/MiniMax-M4","registered":true,"requests":1},
            {"raw_model_id":"gpt-5.4","canonical_id":"openai/gpt-5.4","registered":true,"requests":1},
            {"raw_model_id":"minimax/MiniMax-M4","canonical_id":"minimax/MiniMax-M4","registered":true,"requests":1}
        ])
    );
    let human = run_art(&root, &root.join("config.json"), MCODE);
    assert!(human.status.success());
    let text = String::from_utf8(human.stdout).unwrap();
    assert!(text.contains("MiniMax-M4 -> minimax/MiniMax-M4"));
    for secret in ["private", "mvs_", "test-protocol", "gpt-99-unknown"] {
        assert!(!dry.to_string().contains(secret) && !text.contains(secret));
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn redaction_failure_suppresses_identity_and_unsafe_versions_are_never_echoed() {
    let root = temp_dir("inspect-redaction");
    let config = root.join("config.json");
    let bad = [
        message(1, Some("MiniMax-M4")),
        message(2, Some("/home/private/command")),
    ]
    .join("\n");
    fs::write(root.join("messages.jsonl"), bad).unwrap();
    let out = run_art(&root, &config, &[&["--json"][..], MCODE].concat());
    assert_eq!(out.status.code(), Some(2));
    let dry: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(!dry["redaction_violations"].as_array().unwrap().is_empty());
    assert_eq!(dry["identity"]["observed_models"], json!([]));
    assert_eq!(dry["identity"]["version_reason"], "redaction");
    assert!(!dry.to_string().contains("private"));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("private"));
    for version in [json!("1.2.3+private"), json!({"path":"/home/private"})] {
        let log =
            json!({"type":"session_meta", "payload":{"id":"private_id","cli_version":version}});
        fs::write(root.join("session.jsonl"), log.to_string()).unwrap();
        let preview = json_at(
            &root,
            &["ingest", "inspect", "codex", "--file", "session.jsonl"],
        );
        assert_eq!(preview["identity"]["version_reason"], "invalid");
        assert_eq!(preview["identity"]["harness_version"], Value::Null);
        assert!(!preview.to_string().contains("private"));
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn otlp_uses_the_event_timestamp_even_when_a_duration_is_available() {
    let root = temp_dir("inspect-otel");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/claude_code_otel/session.otlp.jsonl");
    let dry = json_at(
        &root,
        &[
            "ingest",
            "inspect",
            "claude-code-otel",
            "--file",
            fixture.to_str().unwrap(),
            "--since-ms",
            "1796925939666",
            "--until-ms",
            "1796925939666",
        ],
    );
    assert_eq!(dry["requests"], 1);
    assert_eq!(dry["identity"]["harness_version"], "2.1.340");
    assert_eq!(dry["range"]["first_request_at_ms"], 1_796_925_939_666_i64);
    assert_eq!(dry["range"]["last_request_at_ms"], 1_796_925_939_666_i64);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_phase0_probes_are_inspect_only_and_redacted() {
    let root = temp_dir("inspect-copilot-phase0");
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/copilot-cli-1.0.125");

    let otel = json_at(
        &root,
        &[
            "ingest",
            "inspect",
            "copilot-otel",
            "--file",
            fixtures.join("otel.jsonl").to_str().unwrap(),
        ],
    );
    assert_eq!(otel["events"], 0);
    assert_eq!(otel["requests"], 0);
    assert_eq!(otel["phase0_copilot_otel"]["chat_spans"], 1);
    assert_eq!(otel["phase0_copilot_otel"]["response_id_calls"], 1);
    assert_eq!(
        otel["phase0_copilot_otel"]["calls"][0]["model_resolution"],
        "different"
    );
    let otel_text = otel.to_string();
    assert!(!otel_text.contains("call-fixture-a"));
    assert!(!otel_text.contains("session-fixture-a"));
    assert!(!otel_text.contains("interaction-fixture-a"));

    let journal = json_at(
        &root,
        &[
            "ingest",
            "inspect",
            "copilot-session",
            "--file",
            fixtures.join("session-events.jsonl").to_str().unwrap(),
        ],
    );
    assert_eq!(journal["events"], 0);
    assert_eq!(journal["phase0_copilot_session"]["usage_records"], 1);
    assert_eq!(journal["phase0_copilot_session"]["matched_api_call_ids"], 1);
    assert_eq!(
        journal["phase0_copilot_session"]["shutdown_usage_watermarks"],
        1
    );
    let journal_text = journal.to_string();
    assert!(!journal_text.contains("call-fixture-a"));
    assert!(!journal_text.contains("session-fixture-a"));
    assert!(!journal_text.contains("message-fixture-a"));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_explicit_otel_ingest_requires_run_and_is_idempotent() {
    let root = temp_dir("ingest-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/copilot-cli-1.0.125/otel.jsonl");
    let config = root.join("config.json");
    let base = [
        "--data-repo",
        data_repo.to_str().unwrap(),
        "--repo",
        "demo",
        "ingest",
        "copilot-otel",
        "--file",
        fixture.to_str().unwrap(),
        "--year-month",
        "2026-12",
    ];

    let missing_run = run_art(&root, &config, &base);
    assert_eq!(missing_run.status.code(), Some(2));

    let run = "run_01kbg8m2q4r6t8v9x0z2b4d6f8";
    let mut args = vec!["--json"];
    args.extend(base);
    args.extend(["--run", run]);
    let imported = run_art(&root, &config, &args);
    assert!(imported.status.success(), "{imported:?}");
    let result: Value = serde_json::from_slice(&imported.stdout).unwrap();
    assert!(result["events_written"].as_u64().unwrap() > 1);
    assert_eq!(result["events_skipped_duplicate"], 0);

    let replayed = run_art(&root, &config, &args);
    assert!(replayed.status.success(), "{replayed:?}");
    let replay: Value = serde_json::from_slice(&replayed.stdout).unwrap();
    assert_eq!(replay["events_written"], 0);
    assert!(replay["events_skipped_duplicate"].as_u64().unwrap() > 1);

    let public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{run}.jsonl")),
    )
    .unwrap();
    assert!(public.contains("\"event_type\":\"copilot_primary\""));
    assert!(public.contains("\"event_type\":\"copilot_unit_ownership\""));
    assert!(public.contains("\"event_type\":\"request_completed\""));
    assert!(!public.contains("session-fixture-a"));
    assert!(!public.contains("call-fixture-a"));

    let journal = fixture.parent().unwrap().join("session-events.jsonl");
    let journal_args = [
        "--json",
        "--data-repo",
        data_repo.to_str().unwrap(),
        "--repo",
        "demo",
        "ingest",
        "copilot-session",
        "--file",
        journal.to_str().unwrap(),
        "--year-month",
        "2026-12",
        "--run",
        run,
    ];
    let reconciled = run_art(&root, &config, &journal_args);
    assert!(reconciled.status.success(), "{reconciled:?}");
    let reconciliation: Value = serde_json::from_slice(&reconciled.stdout).unwrap();
    assert_eq!(reconciliation["events_written"], 0);
    assert_eq!(reconciliation["reconciliation"]["journal_calls"], 1);
    assert_eq!(reconciliation["reconciliation"]["matched_primary_calls"], 1);

    let second_file = root.join("copilot-second-range.jsonl");
    let second = fs::read_to_string(&fixture)
        .unwrap()
        .replace("trace-fixture-a", "trace-fixture-b")
        .replace("span-agent-a", "span-agent-b")
        .replace("span-chat-a", "span-chat-b")
        .replace("call-fixture-a", "call-fixture-b");
    fs::write(&second_file, second).unwrap();
    let second_run = "run_01kbg8m2q4r6t8v9x0z2b4d6f9";
    let second_args = [
        "--json",
        "--data-repo",
        data_repo.to_str().unwrap(),
        "--repo",
        "demo",
        "ingest",
        "copilot-otel",
        "--file",
        second_file.to_str().unwrap(),
        "--year-month",
        "2026-12",
        "--run",
        second_run,
    ];
    let second_import = run_art(&root, &config, &second_args);
    assert!(second_import.status.success(), "{second_import:?}");
    let second_public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{second_run}.jsonl")),
    )
    .unwrap();
    assert!(!second_public.contains("\"event_type\":\"copilot_primary\""));
    assert!(second_public.contains("\"event_type\":\"request_completed\""));

    let tool_fixture = fixture.parent().unwrap().join("tool-otel.jsonl");
    let tool_run = "run_01kbg8m2q4r6t8v9x0z2b4d700";
    let tool_args = [
        "--json",
        "--data-repo",
        data_repo.to_str().unwrap(),
        "--repo",
        "demo",
        "ingest",
        "copilot-otel",
        "--file",
        tool_fixture.to_str().unwrap(),
        "--year-month",
        "2026-12",
        "--run",
        tool_run,
    ];
    let tool_import = run_art(&root, &config, &tool_args);
    assert!(tool_import.status.success(), "{tool_import:?}");
    let tool_public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{tool_run}.jsonl")),
    )
    .unwrap();
    assert!(tool_public.contains("\"event_type\":\"tool_call_completed\""));
    assert!(!tool_public.contains("session-tool-fixture"));
    assert!(!tool_public.contains("tool-call-fixture"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_otel_session_filter_selects_one_session_of_a_shared_file() {
    let root = temp_dir("copilot-session-filter");
    for harness in ["github/copilot/cli", "github/copilot/desktop"] {
        let rows = super::registry::workflow(&root, harness, &[], "compaction", "copilot_otel");
        let row = &rows[0];
        assert_eq!(row["via"], "direct");
        assert_eq!(row["status"], "check_input");
        assert_eq!(row["requires"], json!(["chat_span"]));
        let limits = row["limits"].as_array().unwrap();
        for limit in ["one_session", "unclassified_requests", "diagnostic_preview"] {
            assert!(limits.contains(&json!(limit)), "{row}");
        }
    }
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/copilot-cli-1.0.125/tool-otel.jsonl");
    let source = fs::read_to_string(&fixture).unwrap();
    // A second session in the same append-only file, as the App produces.
    let other = source
        .replace("session-tool-fixture", "session-other-fixture")
        .replace("trace-tool-fixture", "trace-other-fixture")
        .replace("call-tool-request-one-fixture", "call-other-one-fixture")
        .replace("call-tool-request-two-fixture", "call-other-two-fixture")
        .replace("span-chat-one-fixture", "span-other-chat-one")
        .replace("span-chat-two-fixture", "span-other-chat-two")
        .replace("span-agent-fixture", "span-other-agent")
        .replace("span-tool-fixture", "span-other-tool")
        .replace("tool-call-fixture", "tool-call-other-fixture")
        .replace("interaction-tool-fixture", "interaction-other-fixture");
    let shared = root.join("shared-otel.jsonl");
    fs::write(&shared, format!("{source}{other}")).unwrap();
    // Compactions are ordinary chat spans. Inspect diagnoses the full file.
    let preview = json_at(
        &root,
        &[
            "ingest",
            "inspect",
            "copilot-otel",
            "--file",
            shared.to_str().unwrap(),
        ],
    );
    assert_eq!(preview["phase0_copilot_otel"]["chat_spans"], 4);
    assert_eq!(preview["requests"], 0);

    let base = [
        "--data-repo",
        data_repo.to_str().unwrap(),
        "--repo",
        "demo",
        "ingest",
        "copilot-otel",
        "--file",
        shared.to_str().unwrap(),
        "--year-month",
        "2026-12",
    ];
    // Without a session the shared file is rejected.
    let mut unfiltered = vec!["--json"];
    unfiltered.extend(base);
    unfiltered.extend(["--run", "run_01kbg8m2q4r6t8v9x0z2b4d6f8"]);
    let rejected = run_art(&root, &config, &unfiltered);
    assert_eq!(rejected.status.code(), Some(2));

    let mut args = vec!["--json"];
    args.extend(base);
    args.extend([
        "--run",
        "run_01kbg8m2q4r6t8v9x0z2b4e011",
        "--session",
        "session-tool-fixture",
    ]);
    let imported = run_art(&root, &config, &args);
    assert!(imported.status.success(), "{imported:?}");
    let public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join("run_01kbg8m2q4r6t8v9x0z2b4e011.jsonl"),
    )
    .unwrap();
    assert_eq!(
        public
            .matches("\"event_type\":\"request_completed\"")
            .count(),
        2
    );
    assert!(!public.contains("session-other-fixture"));
    assert!(!public.contains("call-other-one-fixture"));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_watcher_uses_explicit_run_and_recovers_pending_evidence() {
    let root = temp_dir("watch-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");

    const PENDING_AGENT: &str = r#"{"type":"span","traceId":"trace-pending-fixture","spanId":"span-pending-agent","name":"invoke_agent","kind":0,"startTime":[99,0],"endTime":[103,0],"attributes":{"gen_ai.operation.name":"invoke_agent","gen_ai.conversation.id":"session-fixture-a","gen_ai.agent.invocation.root":true},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.125"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.125"}}"#;
    const PENDING_CHAT: &str = r#"{"type":"span","traceId":"trace-pending-fixture","spanId":"span-pending-chat","parentSpanId":"span-pending-agent","name":"chat model-fixture","kind":2,"startTime":[100,0],"attributes":{"gen_ai.operation.name":"chat","gen_ai.request.model":"auto","gen_ai.response.model":"model-fixture","gen_ai.conversation.id":"session-fixture-a","gen_ai.response.id":"call-pending-fixture","github.copilot.interaction_id":"interaction-fixture-a","gen_ai.usage.input_tokens":1},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.125"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.125"}}"#;
    const COMPLETED_CHAT: &str = r#"{"type":"span","traceId":"trace-pending-fixture","spanId":"span-pending-chat","parentSpanId":"span-pending-agent","name":"chat model-fixture","kind":2,"startTime":[100,0],"endTime":[102,0],"attributes":{"gen_ai.operation.name":"chat","gen_ai.request.model":"auto","gen_ai.response.model":"model-fixture","gen_ai.conversation.id":"session-fixture-a","gen_ai.response.id":"call-pending-fixture","github.copilot.interaction_id":"interaction-fixture-a","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":1},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.125"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.125"}}"#;

    let source = root.join("copilot-watch.jsonl");
    let first = fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/copilot-cli-1.0.125/otel.jsonl"),
    )
    .unwrap();
    fs::write(&source, &first).unwrap();
    let run = "run_01kbg8m2q4r6t8v9x0z2b4d701";
    let watch = |source: &Path, run: &str| {
        let args = [
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "copilot",
            "watch",
            "--file",
            source.to_str().unwrap(),
            "--run",
            run,
            "--year-month",
            "2026-12",
            "--once",
        ];
        run_art(&root, &config, &args)
    };

    let first_run = watch(&source, run);
    assert!(first_run.status.success(), "{first_run:?}");
    let first_result: Value = serde_json::from_slice(&first_run.stdout).unwrap();
    assert!(first_result["events_written"].as_u64().unwrap() > 1);
    let state_files: Vec<_> = fs::read_dir(data_repo.join(".art").join("copilot-watch"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    assert_eq!(state_files.len(), 1, "one private watcher state");
    let anchor = agent_run_tracker::identity::PublicAnchor::derive(
        agent_run_tracker::copilot::COPILOT_SESSION,
        "session-fixture-a",
    )
    .to_string();
    let state: Value = serde_json::from_str(&fs::read_to_string(&state_files[0]).unwrap()).unwrap();
    assert_eq!(
        state["committed_offset"].as_u64().unwrap(),
        first.len() as u64
    );
    assert!(
        state["pending"]
            .get(anchor.as_str())
            .is_none_or(Value::is_null),
        "no pending evidence yet, got {state}"
    );

    let replay = watch(&source, run);
    assert!(replay.status.success(), "{replay:?}");
    let replay_result: Value = serde_json::from_slice(&replay.stdout).unwrap();
    assert_eq!(replay_result["events_written"], 0);

    // A pending chat span stays unwritten; the watermark keeps its offset.
    let pending = format!("{first}\n{PENDING_AGENT}\n{PENDING_CHAT}\n");
    fs::write(&source, &pending).unwrap();
    let pending_run = watch(&source, run);
    assert!(pending_run.status.success(), "{pending_run:?}");
    let pending_result: Value = serde_json::from_slice(&pending_run.stdout).unwrap();
    assert_eq!(pending_result["events_written"], 0);
    let state: Value = serde_json::from_str(&fs::read_to_string(&state_files[0]).unwrap()).unwrap();
    let watermark = state["pending"][anchor.as_str()][0]["offset"]
        .as_u64()
        .unwrap();
    assert!(watermark > 0 && watermark < pending.len() as u64);
    let public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{run}.jsonl")),
    )
    .unwrap();
    assert!(!public.contains("call-pending-fixture"));

    // Completing the span lets the next poll publish the same canonical call.
    let completed = format!("{first}\n{PENDING_AGENT}\n{COMPLETED_CHAT}\n");
    fs::write(&source, &completed).unwrap();
    let completed_run = watch(&source, run);
    assert!(completed_run.status.success(), "{completed_run:?}");
    let completed_result: Value = serde_json::from_slice(&completed_run.stdout).unwrap();
    assert!(completed_result["events_written"].as_u64().unwrap() > 1);
    let state: Value = serde_json::from_str(&fs::read_to_string(&state_files[0]).unwrap()).unwrap();
    assert!(
        state["pending"]
            .get(anchor.as_str())
            .is_none_or(Value::is_null),
        "the pending evidence is resolved, got {state}"
    );
    let public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{run}.jsonl")),
    )
    .unwrap();
    assert_eq!(
        public
            .lines()
            .filter(|line| line.contains("\"event_type\":\"request_completed\""))
            .count(),
        2
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_watcher_recovers_pending_evidence_across_rotation() {
    let root = temp_dir("rotate-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let dir = root.join("otel");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("otel.jsonl");

    // Generation A: one complete request plus a chat whose root is missing.
    const GEN_A_ROOT: &str = r#"{"type":"span","traceId":"trace-gen-a","spanId":"span-gen-a-root","name":"invoke_agent","kind":0,"startTime":[100,0],"endTime":[101,0],"attributes":{"gen_ai.operation.name":"invoke_agent","gen_ai.conversation.id":"session-gen-fixture","gen_ai.agent.invocation.root":true},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.126-4"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.126-4"}}"#;
    const GEN_A_CHAT: &str = r#"{"type":"span","traceId":"trace-gen-a","spanId":"span-gen-a-chat","parentSpanId":"span-gen-a-root","name":"chat model","kind":2,"startTime":[100,500000000],"endTime":[101,0],"attributes":{"gen_ai.operation.name":"chat","gen_ai.request.model":"m","gen_ai.response.model":"m","gen_ai.conversation.id":"session-gen-fixture","gen_ai.response.id":"call-gen-a","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":10,"gen_ai.usage.output_tokens":2},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.126-4"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.126-4"}}"#;
    const GEN_A_PENDING: &str = r#"{"type":"span","traceId":"trace-gen-b","spanId":"span-gen-b-chat","parentSpanId":"span-gen-b-root","name":"chat model","kind":2,"startTime":[101,0],"endTime":[102,0],"attributes":{"gen_ai.operation.name":"chat","gen_ai.request.model":"m","gen_ai.response.model":"m","gen_ai.conversation.id":"session-gen-fixture","gen_ai.response.id":"call-gen-b","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":20,"gen_ai.usage.output_tokens":4},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.126-4"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.126-4"}}"#;
    // Generation B: the late root for trace-gen-b plus one complete request.
    const GEN_B_ROOT: &str = r#"{"type":"span","traceId":"trace-gen-b","spanId":"span-gen-b-root","name":"invoke_agent","kind":0,"startTime":[100,0],"endTime":[103,0],"attributes":{"gen_ai.operation.name":"invoke_agent","gen_ai.conversation.id":"session-gen-fixture","gen_ai.agent.invocation.root":true},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.126-4"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.126-4"}}"#;
    const GEN_B_CHAT: &str = r#"{"type":"span","traceId":"trace-gen-b","spanId":"span-gen-c-chat","parentSpanId":"span-gen-b-root","name":"chat model","kind":2,"startTime":[102,0],"endTime":[103,0],"attributes":{"gen_ai.operation.name":"chat","gen_ai.request.model":"m","gen_ai.response.model":"m","gen_ai.conversation.id":"session-gen-fixture","gen_ai.response.id":"call-gen-c","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":30,"gen_ai.usage.output_tokens":6},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.126-4"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.126-4"}}"#;

    let gen_a = format!("{GEN_A_ROOT}\n{GEN_A_CHAT}\n{GEN_A_PENDING}\n");
    fs::write(&source, &gen_a).unwrap();
    let run = "run_01kbg8m2q4r6t8v9x0z2b4e0a1";
    let watch = |source: &Path, run: &str| {
        let args = [
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "copilot",
            "watch",
            "--file",
            source.to_str().unwrap(),
            "--run",
            run,
            "--year-month",
            "2026-12",
            "--once",
        ];
        run_art(&root, &config, &args)
    };
    let first = watch(&source, run);
    assert!(first.status.success(), "{first:?}");

    // Rotate: the old generation stays on disk as `otel.1.jsonl`.
    let rotated = dir.join("otel.1.jsonl");
    fs::rename(&source, &rotated).unwrap();
    let gen_b = format!("{GEN_B_ROOT}\n{GEN_B_CHAT}\n");
    fs::write(&source, &gen_b).unwrap();

    let second = watch(&source, run);
    assert!(second.status.success(), "{second:?}");
    let public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{run}.jsonl")),
    )
    .unwrap();
    let requests = public
        .lines()
        .filter(|line| line.contains("\"event_type\":\"request_completed\""))
        .count();
    assert_eq!(
        requests, 3,
        "the late root must close the old generation's pending chat"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_watcher_keeps_pending_evidence_across_consecutive_rotations() {
    let root = temp_dir("rotate-multi-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let dir = root.join("otel");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("otel.jsonl");

    // A span line of one generation. Every span belongs to the same session.
    let line = |trace: &str,
                span_id: &str,
                parent: Option<&str>,
                name: &str,
                op: &str,
                attrs: &str| {
        let parent = parent
            .map(|value| format!(r#""parentSpanId":"{value}","#))
            .unwrap_or_default();
        format!(
            r#"{{"type":"span","traceId":"{trace}","spanId":"{span_id}",{parent}"name":"{name}","kind":0,"startTime":[100,0],"endTime":[101,0],"attributes":{{"gen_ai.operation.name":"{op}","gen_ai.conversation.id":"session-rotate-fixture"{attrs}}},"status":{{"code":0}},"resource":{{"attributes":{{"service.name":"github-copilot","service.version":"1.0.126-4"}}}},"instrumentationScope":{{"name":"github.copilot","version":"1.0.126-4"}}}}"#
        )
    };
    let root_span = |trace: &str, span_id: &str| {
        line(
            trace,
            span_id,
            None,
            "invoke_agent",
            "invoke_agent",
            r#","gen_ai.agent.invocation.root":true"#,
        )
    };
    let chat_span = |trace: &str, span_id: &str, parent: &str, response: &str| {
        line(
            trace,
            span_id,
            Some(parent),
            "chat model",
            "chat",
            &format!(
                r#","gen_ai.response.id":"{response}","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":10,"gen_ai.usage.output_tokens":2"#
            ),
        )
    };

    let run = "run_01kbg8m2q4r6t8v9x0z2b4e0a1";
    let watch = |source: &Path, run: &str| {
        let args = [
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "copilot",
            "watch",
            "--file",
            source.to_str().unwrap(),
            "--run",
            run,
            "--year-month",
            "2026-12",
            "--once",
        ];
        run_art(&root, &config, &args)
    };

    // G1: A complete, B's chat exported without its root.
    let gen1 = format!(
        "{}\n{}\n{}\n",
        root_span("trace-a", "span-a-root"),
        chat_span("trace-a", "span-a-chat", "span-a-root", "call-a"),
        chat_span("trace-b", "span-b-chat", "span-b-root", "call-b"),
    );
    fs::write(&source, &gen1).unwrap();
    let first = watch(&source, run);
    assert!(first.status.success(), "{first:?}");

    // G2: C's chat only; B's root has still not been exported, so both B and
    // C stay pending in two different generations.
    fs::rename(&source, dir.join("otel.1.jsonl")).unwrap();
    let gen2 = format!(
        "{}\n",
        chat_span("trace-c", "span-c-chat", "span-c-root", "call-c"),
    );
    fs::write(&source, &gen2).unwrap();
    let second = watch(&source, run);
    assert!(second.status.success(), "{second:?}");

    // G3: the roots for B and C, plus one complete request D.
    fs::rename(&source, dir.join("otel.2.jsonl")).unwrap();
    let gen3 = format!(
        "{}\n{}\n{}\n{}\n",
        root_span("trace-b", "span-b-root"),
        root_span("trace-c", "span-c-root"),
        root_span("trace-d", "span-d-root"),
        chat_span("trace-d", "span-d-chat", "span-d-root", "call-d"),
    );
    fs::write(&source, &gen3).unwrap();
    let third = watch(&source, run);
    assert!(third.status.success(), "{third:?}");

    let public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{run}.jsonl")),
    )
    .unwrap();
    let requests = public
        .lines()
        .filter(|line| line.contains("\"event_type\":\"request_completed\""))
        .count();
    assert_eq!(
        requests, 4,
        "B and C must close from roots in a later generation"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_hook_pending_is_kept_per_session() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let root = temp_dir("hook-multi-session");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let dir = root.join("otel");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("otel.jsonl");

    let line = |session: &str,
                trace: &str,
                span_id: &str,
                parent: Option<&str>,
                name: &str,
                op: &str,
                attrs: &str| {
        let parent = parent
            .map(|value| format!(r#""parentSpanId":"{value}","#))
            .unwrap_or_default();
        format!(
            r#"{{"type":"span","traceId":"{trace}","spanId":"{span_id}",{parent}"name":"{name}","kind":0,"startTime":[100,0],"endTime":[101,0],"attributes":{{"gen_ai.operation.name":"{op}","gen_ai.conversation.id":"{session}"{attrs}}},"status":{{"code":0}},"resource":{{"attributes":{{"service.name":"github-copilot","service.version":"1.0.126-4"}}}},"instrumentationScope":{{"name":"github.copilot","version":"1.0.126-4"}}}}"#
        )
    };
    let root_span = |session: &str, trace: &str, span_id: &str| {
        line(
            session,
            trace,
            span_id,
            None,
            "invoke_agent",
            "invoke_agent",
            r#","gen_ai.agent.invocation.root":true"#,
        )
    };
    let chat_span = |session: &str, trace: &str, span_id: &str, parent: &str, response: &str| {
        line(
            session,
            trace,
            span_id,
            Some(parent),
            "chat model",
            "chat",
            &format!(
                r#","gen_ai.response.id":"{response}","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":10,"gen_ai.usage.output_tokens":2"#
            ),
        )
    };

    let run_a = "run_01kbg8m2q4r6t8v9x0z2b4e0a1";
    let run_b = "run_01kbg8m2q4r6t8v9x0z2b4e0a2";
    let run_hook = |session: &str, run: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_art"))
            .current_dir(&root)
            .env("ART_CONFIG", &config)
            .args([
                "--json",
                "--data-repo",
                data_repo.to_str().unwrap(),
                "--repo",
                "demo",
                "copilot",
                "watch",
                "--file",
                source.to_str().unwrap(),
                "--run",
                run,
                "--year-month",
                "2026-12",
                "--hook",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!(r#"{{"sessionId":"{session}"}}"#).as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    // G1: session A has one complete request and one chat without a root;
    // session B has one complete request.
    let gen1 = format!(
        "{}\n{}\n{}\n{}\n{}\n",
        root_span("session-a", "trace-a1", "span-a1-root"),
        chat_span(
            "session-a",
            "trace-a1",
            "span-a1-chat",
            "span-a1-root",
            "call-a1"
        ),
        chat_span(
            "session-a",
            "trace-a2",
            "span-a2-chat",
            "span-a2-root",
            "call-a2"
        ),
        root_span("session-b", "trace-b1", "span-b1-root"),
        chat_span(
            "session-b",
            "trace-b1",
            "span-b1-chat",
            "span-b1-root",
            "call-b1"
        ),
    );
    fs::write(&source, &gen1).unwrap();

    let hook_a = run_hook("session-a", run_a);
    assert!(hook_a.status.success(), "{hook_a:?}");
    let hook_b = run_hook("session-b", run_b);
    assert!(hook_b.status.success(), "{hook_b:?}");

    let state_files: Vec<_> = fs::read_dir(data_repo.join(".art").join("copilot-watch"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    let state: Value = serde_json::from_str(&fs::read_to_string(&state_files[0]).unwrap()).unwrap();
    let anchor_a = agent_run_tracker::identity::PublicAnchor::derive(
        agent_run_tracker::copilot::COPILOT_SESSION,
        "session-a",
    )
    .to_string();
    assert!(
        state["pending"][anchor_a.as_str()][0]["offset"]
            .as_u64()
            .is_some(),
        "hook B must not clear session A's pending evidence, got {state}"
    );

    // Rotate and close A's pending chat with a root in the new generation.
    fs::rename(&source, dir.join("otel.1.jsonl")).unwrap();
    let gen2 = format!(
        "{}\n{}\n{}\n",
        root_span("session-a", "trace-a2", "span-a2-root"),
        root_span("session-a", "trace-a3", "span-a3-root"),
        chat_span(
            "session-a",
            "trace-a3",
            "span-a3-chat",
            "span-a3-root",
            "call-a3"
        ),
    );
    fs::write(&source, &gen2).unwrap();
    let hook_a2 = run_hook("session-a", run_a);
    assert!(hook_a2.status.success(), "{hook_a2:?}");

    let public_a = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{run_a}.jsonl")),
    )
    .unwrap();
    let requests_a = public_a
        .lines()
        .filter(|line| line.contains("\"event_type\":\"request_completed\""))
        .count();
    assert_eq!(requests_a, 3, "A's pending chat must close after rotation");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_watcher_resolves_the_session_from_a_shared_archive() {
    let root = temp_dir("rotate-shared-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let dir = root.join("otel");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("otel.jsonl");

    let line = |session: &str,
                trace: &str,
                span_id: &str,
                parent: Option<&str>,
                name: &str,
                op: &str,
                attrs: &str| {
        let parent = parent
            .map(|value| format!(r#""parentSpanId":"{value}","#))
            .unwrap_or_default();
        format!(
            r#"{{"type":"span","traceId":"{trace}","spanId":"{span_id}",{parent}"name":"{name}","kind":0,"startTime":[100,0],"endTime":[101,0],"attributes":{{"gen_ai.operation.name":"{op}","gen_ai.conversation.id":"{session}"{attrs}}},"status":{{"code":0}},"resource":{{"attributes":{{"service.name":"github-copilot","service.version":"1.0.126-4"}}}},"instrumentationScope":{{"name":"github.copilot","version":"1.0.126-4"}}}}"#
        )
    };
    let root_span = |session: &str, trace: &str, span_id: &str| {
        line(
            session,
            trace,
            span_id,
            None,
            "invoke_agent",
            "invoke_agent",
            r#","gen_ai.agent.invocation.root":true"#,
        )
    };
    let chat_span = |session: &str, trace: &str, span_id: &str, parent: &str, response: &str| {
        line(
            session,
            trace,
            span_id,
            Some(parent),
            "chat model",
            "chat",
            &format!(
                r#","gen_ai.response.id":"{response}","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":10,"gen_ai.usage.output_tokens":2"#
            ),
        )
    };

    let run = "run_01kbg8m2q4r6t8v9x0z2b4e0a1";
    let watch = |source: &Path, run: &str| {
        let args = [
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "copilot",
            "watch",
            "--file",
            source.to_str().unwrap(),
            "--run",
            run,
            "--year-month",
            "2026-12",
            "--once",
        ];
        run_art(&root, &config, &args)
    };
    let hook = |source: &Path, run: &str, session: &str| {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new(env!("CARGO_BIN_EXE_art"))
            .current_dir(&root)
            .env("ART_CONFIG", &config)
            .args([
                "--json",
                "--data-repo",
                data_repo.to_str().unwrap(),
                "--repo",
                "demo",
                "copilot",
                "watch",
                "--file",
                source.to_str().unwrap(),
                "--run",
                run,
                "--year-month",
                "2026-12",
                "--hook",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!(r#"{{"sessionId":"{session}"}}"#).as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    // Generation 1 holds session A's complete request, session A's pending
    // chat, and a complete request of session B in the same archive. The
    // hook names A, so the first round imports A and records its pending
    // evidence.
    let gen1 = format!(
        "{}\n{}\n{}\n{}\n{}\n",
        root_span("session-shared-a", "trace-sa1", "span-sa1-root"),
        chat_span(
            "session-shared-a",
            "trace-sa1",
            "span-sa1-chat",
            "span-sa1-root",
            "call-sa1",
        ),
        chat_span(
            "session-shared-a",
            "trace-sa2",
            "span-sa2-chat",
            "span-sa2-root",
            "call-sa2",
        ),
        root_span("session-shared-b", "trace-sb1", "span-sb1-root"),
        chat_span(
            "session-shared-b",
            "trace-sb1",
            "span-sb1-chat",
            "span-sb1-root",
            "call-sb1",
        ),
    );
    fs::write(&source, &gen1).unwrap();
    let first = hook(&source, run, "session-shared-a");
    assert!(first.status.success(), "{first:?}");

    // Generation 2 holds only session A's late root. A normal watch must
    // resolve A from the pending anchor even though the archived generation
    // also holds session B.
    fs::rename(&source, dir.join("otel.1.jsonl")).unwrap();
    let gen2 = format!(
        "{}\n",
        root_span("session-shared-a", "trace-sa2", "span-sa2-root"),
    );
    fs::write(&source, &gen2).unwrap();
    let second = watch(&source, run);
    assert!(second.status.success(), "{second:?}");

    let public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{run}.jsonl")),
    )
    .unwrap();
    let requests = public
        .lines()
        .filter(|line| line.contains("\"event_type\":\"request_completed\""))
        .count();
    assert_eq!(
        requests, 2,
        "the late root must close A's pending chat even when the archive holds B"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_watcher_refuses_an_ambiguous_late_root() {
    let root = temp_dir("rotate-ambiguous-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let dir = root.join("otel");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("otel.jsonl");

    let line = |session: &str,
                trace: &str,
                span_id: &str,
                parent: Option<&str>,
                name: &str,
                op: &str,
                attrs: &str| {
        let parent = parent
            .map(|value| format!(r#""parentSpanId":"{value}","#))
            .unwrap_or_default();
        format!(
            r#"{{"type":"span","traceId":"{trace}","spanId":"{span_id}",{parent}"name":"{name}","kind":0,"startTime":[100,0],"endTime":[101,0],"attributes":{{"gen_ai.operation.name":"{op}","gen_ai.conversation.id":"{session}"{attrs}}},"status":{{"code":0}},"resource":{{"attributes":{{"service.name":"github-copilot","service.version":"1.0.126-4"}}}},"instrumentationScope":{{"name":"github.copilot","version":"1.0.126-4"}}}}"#
        )
    };
    let root_span = |session: &str, trace: &str, span_id: &str| {
        line(
            session,
            trace,
            span_id,
            None,
            "invoke_agent",
            "invoke_agent",
            r#","gen_ai.agent.invocation.root":true"#,
        )
    };
    let chat_span = |session: &str, trace: &str, span_id: &str, parent: &str, response: &str| {
        line(
            session,
            trace,
            span_id,
            Some(parent),
            "chat model",
            "chat",
            &format!(
                r#","gen_ai.response.id":"{response}","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":10,"gen_ai.usage.output_tokens":2"#
            ),
        )
    };

    let run_a = "run_01kbg8m2q4r6t8v9x0z2b4e0a1";
    let run_b = "run_01kbg8m2q4r6t8v9x0z2b4e0a2";
    let hook = |source: &Path, run: &str, session: &str| {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new(env!("CARGO_BIN_EXE_art"))
            .current_dir(&root)
            .env("ART_CONFIG", &config)
            .args([
                "--json",
                "--data-repo",
                data_repo.to_str().unwrap(),
                "--repo",
                "demo",
                "copilot",
                "watch",
                "--file",
                source.to_str().unwrap(),
                "--run",
                run,
                "--year-month",
                "2026-12",
                "--hook",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!(r#"{{"sessionId":"{session}"}}"#).as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    // Both sessions leave a pending chat in the same archive, so two anchors
    // hold recoverable evidence.
    let gen1 = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n",
        root_span("session-amb-a", "trace-aa1", "span-aa1-root"),
        chat_span(
            "session-amb-a",
            "trace-aa1",
            "span-aa1-chat",
            "span-aa1-root",
            "call-aa1",
        ),
        chat_span(
            "session-amb-a",
            "trace-aa2",
            "span-aa2-chat",
            "span-aa2-root",
            "call-aa2",
        ),
        root_span("session-amb-b", "trace-ab1", "span-ab1-root"),
        chat_span(
            "session-amb-b",
            "trace-ab1",
            "span-ab1-chat",
            "span-ab1-root",
            "call-ab1",
        ),
        chat_span(
            "session-amb-b",
            "trace-ab2",
            "span-ab2-chat",
            "span-ab2-root",
            "call-ab2",
        ),
    );
    fs::write(&source, &gen1).unwrap();
    let first_a = hook(&source, run_a, "session-amb-a");
    assert!(first_a.status.success(), "{first_a:?}");
    let first_b = hook(&source, run_b, "session-amb-b");
    assert!(first_b.status.success(), "{first_b:?}");

    // The next generation holds one late root that names session A. A's
    // pending chat is recoverable, so the watcher must close it even though
    // session B also has pending evidence.
    fs::rename(&source, dir.join("otel.1.jsonl")).unwrap();
    let gen2 = format!(
        "{}\n",
        root_span("session-amb-a", "trace-aa2", "span-aa2-root"),
    );
    fs::write(&source, &gen2).unwrap();
    let second = run_art(
        &root,
        &config,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "copilot",
            "watch",
            "--file",
            source.to_str().unwrap(),
            "--run",
            run_a,
            "--year-month",
            "2026-12",
            "--once",
        ],
    );
    assert!(second.status.success(), "{second:?}");
    let public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{run_a}.jsonl")),
    )
    .unwrap();
    let requests = public
        .lines()
        .filter(|line| line.contains("\"event_type\":\"request_completed\""))
        .count();
    assert_eq!(
        requests, 2,
        "the late root's own session must close its pending chat"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_watcher_refuses_when_no_pending_session_can_be_narrowed() {
    let root = temp_dir("rotate-no-candidate-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let dir = root.join("otel");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("otel.jsonl");

    let line = |session: &str,
                trace: &str,
                span_id: &str,
                parent: Option<&str>,
                name: &str,
                op: &str,
                attrs: &str| {
        let parent = parent
            .map(|value| format!(r#""parentSpanId":"{value}","#))
            .unwrap_or_default();
        format!(
            r#"{{"type":"span","traceId":"{trace}","spanId":"{span_id}",{parent}"name":"{name}","kind":0,"startTime":[100,0],"endTime":[101,0],"attributes":{{"gen_ai.operation.name":"{op}","gen_ai.conversation.id":"{session}"{attrs}}},"status":{{"code":0}},"resource":{{"attributes":{{"service.name":"github-copilot","service.version":"1.0.126-4"}}}},"instrumentationScope":{{"name":"github.copilot","version":"1.0.126-4"}}}}"#
        )
    };
    let root_span = |session: &str, trace: &str, span_id: &str| {
        line(
            session,
            trace,
            span_id,
            None,
            "invoke_agent",
            "invoke_agent",
            r#","gen_ai.agent.invocation.root":true"#,
        )
    };
    let chat_span = |session: &str, trace: &str, span_id: &str, parent: &str, response: &str| {
        line(
            session,
            trace,
            span_id,
            Some(parent),
            "chat model",
            "chat",
            &format!(
                r#","gen_ai.response.id":"{response}","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":10,"gen_ai.usage.output_tokens":2"#
            ),
        )
    };

    let run_a = "run_01kbg8m2q4r6t8v9x0z2b4e0a1";
    let hook = |source: &Path, run: &str, session: &str| {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new(env!("CARGO_BIN_EXE_art"))
            .current_dir(&root)
            .env("ART_CONFIG", &config)
            .args([
                "--json",
                "--data-repo",
                data_repo.to_str().unwrap(),
                "--repo",
                "demo",
                "copilot",
                "watch",
                "--file",
                source.to_str().unwrap(),
                "--run",
                run,
                "--year-month",
                "2026-12",
                "--hook",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!(r#"{{"sessionId":"{session}"}}"#).as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    let gen1 = format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n",
        root_span("session-none-a", "trace-na1", "span-na1-root"),
        chat_span(
            "session-none-a",
            "trace-na1",
            "span-na1-chat",
            "span-na1-root",
            "call-na1",
        ),
        chat_span(
            "session-none-a",
            "trace-na2",
            "span-na2-chat",
            "span-na2-root",
            "call-na2",
        ),
        root_span("session-none-b", "trace-nb1", "span-nb1-root"),
        chat_span(
            "session-none-b",
            "trace-nb1",
            "span-nb1-chat",
            "span-nb1-root",
            "call-nb1",
        ),
        chat_span(
            "session-none-b",
            "trace-nb2",
            "span-nb2-chat",
            "span-nb2-root",
            "call-nb2",
        ),
    );
    fs::write(&source, &gen1).unwrap();
    // Both sessions are imported into the same Run, so neither candidate is
    // excluded by the binding filter and the ambiguity is genuine.
    let first_a = hook(&source, run_a, "session-none-a");
    assert!(first_a.status.success(), "{first_a:?}");
    let first_b = hook(&source, run_a, "session-none-b");
    assert!(first_b.status.success(), "{first_b:?}");

    // The next generation names no session at all, and two anchors still
    // hold pending evidence for the same Run, so the watcher cannot narrow
    // the candidate.
    fs::rename(&source, dir.join("otel.1.jsonl")).unwrap();
    fs::write(&source, "{}\n").unwrap();
    let second = run_art(
        &root,
        &config,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "copilot",
            "watch",
            "--file",
            source.to_str().unwrap(),
            "--run",
            run_a,
            "--year-month",
            "2026-12",
            "--once",
        ],
    );
    assert_eq!(second.status.code(), Some(2), "{second:?}");
    let error = String::from_utf8_lossy(&second.stderr);
    assert!(
        error.contains("copilot_ambiguous_session"),
        "two pending sessions with no narrowing evidence must be ambiguous, got {error}"
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&second.stderr).unwrap()["code"],
        "copilot_ambiguous_session"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_watcher_recovers_a_root_read_while_the_archive_was_unreadable() {
    let root = temp_dir("rotate-unreadable-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let dir = root.join("otel");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("otel.jsonl");

    let line = |trace: &str,
                span_id: &str,
                parent: Option<&str>,
                name: &str,
                op: &str,
                attrs: &str| {
        let parent = parent
            .map(|value| format!(r#""parentSpanId":"{value}","#))
            .unwrap_or_default();
        format!(
            r#"{{"type":"span","traceId":"{trace}","spanId":"{span_id}",{parent}"name":"{name}","kind":0,"startTime":[100,0],"endTime":[101,0],"attributes":{{"gen_ai.operation.name":"{op}","gen_ai.conversation.id":"session-unreadable-fixture"{attrs}}},"status":{{"code":0}},"resource":{{"attributes":{{"service.name":"github-copilot","service.version":"1.0.126-4"}}}},"instrumentationScope":{{"name":"github.copilot","version":"1.0.126-4"}}}}"#
        )
    };
    let root_span = |trace: &str, span_id: &str| {
        line(
            trace,
            span_id,
            None,
            "invoke_agent",
            "invoke_agent",
            r#","gen_ai.agent.invocation.root":true"#,
        )
    };
    let chat_span = |trace: &str, span_id: &str, parent: &str, response: &str| {
        line(
            trace,
            span_id,
            Some(parent),
            "chat model",
            "chat",
            &format!(
                r#","gen_ai.response.id":"{response}","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":10,"gen_ai.usage.output_tokens":2"#
            ),
        )
    };

    let run = "run_01kbg8m2q4r6t8v9x0z2b4e0a1";
    let watch = |source: &Path, run: &str| {
        let args = [
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "copilot",
            "watch",
            "--file",
            source.to_str().unwrap(),
            "--run",
            run,
            "--year-month",
            "2026-12",
            "--once",
        ];
        run_art(&root, &config, &args)
    };

    // G1: A complete, B's chat exported without its root.
    let gen1 = format!(
        "{}\n{}\n{}\n",
        root_span("trace-u-a", "span-u-a-root"),
        chat_span("trace-u-a", "span-u-a-chat", "span-u-a-root", "call-u-a"),
        chat_span("trace-u-b", "span-u-b-chat", "span-u-b-root", "call-u-b"),
    );
    fs::write(&source, &gen1).unwrap();
    let first = watch(&source, run);
    assert!(first.status.success(), "{first:?}");

    // G2: B's root plus a complete C, then a later pending chat E, while
    // G1's archive is unreadable. The later pending entry is what used to
    // push the generation's recovery offset past B's root.
    fs::rename(&source, dir.join("otel.1.jsonl")).unwrap();
    fs::rename(dir.join("otel.1.jsonl"), dir.join("hidden.1.jsonl")).unwrap();
    let gen2 = format!(
        "{}\n{}\n{}\n",
        root_span("trace-u-b", "span-u-b-root"),
        chat_span("trace-u-b", "span-u-c-chat", "span-u-b-root", "call-u-c"),
        chat_span("trace-u-e", "span-u-e-chat", "span-u-e-root", "call-u-e"),
    );
    fs::write(&source, &gen2).unwrap();
    let second = watch(&source, run);
    assert!(second.status.success(), "{second:?}");

    // G3: G1 is readable again, G2 is now an archive, and D is complete.
    // B's root sits before G2's pending chat, so recovering G2 from its
    // first pending offset would cut B off; the generation must be recovered
    // from offset zero.
    fs::rename(dir.join("hidden.1.jsonl"), dir.join("otel.1.jsonl")).unwrap();
    fs::rename(&source, dir.join("otel.2.jsonl")).unwrap();
    let gen3 = format!(
        "{}\n{}\n",
        root_span("trace-u-d", "span-u-d-root"),
        chat_span("trace-u-d", "span-u-d-chat", "span-u-d-root", "call-u-d"),
    );
    fs::write(&source, &gen3).unwrap();
    let third = watch(&source, run);
    assert!(third.status.success(), "{third:?}");

    let public = fs::read_to_string(
        data_repo
            .join("data/v1/repos/demo/runs/2026-12")
            .join(format!("{run}.jsonl")),
    )
    .unwrap();
    let requests = public
        .lines()
        .filter(|line| line.contains("\"event_type\":\"request_completed\""))
        .count();
    assert_eq!(
        requests, 4,
        "B's root precedes a later pending chat of the same generation and must still close B"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_watcher_rejects_a_multi_session_generation_instead_of_using_an_archive() {
    let root = temp_dir("multi-session-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let dir = root.join("otel");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("otel.jsonl");

    let line = |session: &str,
                trace: &str,
                span_id: &str,
                parent: Option<&str>,
                name: &str,
                op: &str,
                attrs: &str| {
        let parent = parent
            .map(|value| format!(r#""parentSpanId":"{value}","#))
            .unwrap_or_default();
        format!(
            r#"{{"type":"span","traceId":"{trace}","spanId":"{span_id}",{parent}"name":"{name}","kind":0,"startTime":[100,0],"endTime":[101,0],"attributes":{{"gen_ai.operation.name":"{op}","gen_ai.conversation.id":"{session}"{attrs}}},"status":{{"code":0}},"resource":{{"attributes":{{"service.name":"github-copilot","service.version":"1.0.126-4"}}}},"instrumentationScope":{{"name":"github.copilot","version":"1.0.126-4"}}}}"#
        )
    };
    let root_span = |session: &str, trace: &str, span_id: &str| {
        line(
            session,
            trace,
            span_id,
            None,
            "invoke_agent",
            "invoke_agent",
            r#","gen_ai.agent.invocation.root":true"#,
        )
    };
    let chat_span = |session: &str, trace: &str, span_id: &str, parent: &str, response: &str| {
        line(
            session,
            trace,
            span_id,
            Some(parent),
            "chat model",
            "chat",
            &format!(
                r#","gen_ai.response.id":"{response}","gen_ai.response.finish_reasons":["stop"],"gen_ai.usage.input_tokens":10,"gen_ai.usage.output_tokens":2"#
            ),
        )
    };

    let run = "run_01kbg8m2q4r6t8v9x0z2b4e0a1";
    let hook = |source: &Path, run: &str, session: &str| {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new(env!("CARGO_BIN_EXE_art"))
            .current_dir(&root)
            .env("ART_CONFIG", &config)
            .args([
                "--json",
                "--data-repo",
                data_repo.to_str().unwrap(),
                "--repo",
                "demo",
                "copilot",
                "watch",
                "--file",
                source.to_str().unwrap(),
                "--run",
                run,
                "--year-month",
                "2026-12",
                "--hook",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(format!(r#"{{"sessionId":"{session}"}}"#).as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    // Session A leaves a pending chat, so the archive holds one recoverable
    // session.
    let gen1 = format!(
        "{}\n{}\n{}\n",
        root_span("session-multi-a", "trace-ma1", "span-ma1-root"),
        chat_span(
            "session-multi-a",
            "trace-ma1",
            "span-ma1-chat",
            "span-ma1-root",
            "call-ma1",
        ),
        chat_span(
            "session-multi-a",
            "trace-ma2",
            "span-ma2-chat",
            "span-ma2-root",
            "call-ma2",
        ),
    );
    fs::write(&source, &gen1).unwrap();
    let first = hook(&source, run, "session-multi-a");
    assert!(first.status.success(), "{first:?}");

    // The next generation names two sessions of its own. The archive still
    // holds a unique recoverable session, but the watcher must not switch to
    // it and silently drop the spans that are present.
    fs::rename(&source, dir.join("otel.1.jsonl")).unwrap();
    let gen2 = format!(
        "{}\n{}\n",
        chat_span(
            "session-multi-b",
            "trace-mb1",
            "span-mb1-chat",
            "span-mb1-root",
            "call-mb1",
        ),
        chat_span(
            "session-multi-c",
            "trace-mc1",
            "span-mc1-chat",
            "span-mc1-root",
            "call-mc1",
        ),
    );
    fs::write(&source, &gen2).unwrap();
    let second = run_art(
        &root,
        &config,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "copilot",
            "watch",
            "--file",
            source.to_str().unwrap(),
            "--run",
            run,
            "--year-month",
            "2026-12",
            "--once",
        ],
    );
    assert_eq!(second.status.code(), Some(2), "{second:?}");
    let error = String::from_utf8_lossy(&second.stderr);
    assert!(
        error.contains("copilot_multiple_source_sessions"),
        "a multi-session generation must be an error, not an archive fallback, got {error}"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_watcher_records_the_generation_of_the_first_round() {
    let root = temp_dir("first-generation-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let dir = root.join("otel");
    fs::create_dir_all(&dir).unwrap();
    let source = dir.join("otel.jsonl");

    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/copilot-cli-1.0.125/otel.jsonl");
    fs::write(&source, fs::read_to_string(&fixture).unwrap()).unwrap();
    let run = "run_01kbg8m2q4r6t8v9x0z2b4e0a1";
    let out = run_art(
        &root,
        &config,
        &[
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "copilot",
            "watch",
            "--file",
            source.to_str().unwrap(),
            "--run",
            run,
            "--year-month",
            "2026-12",
            "--once",
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let state_files: Vec<_> = fs::read_dir(data_repo.join(".art").join("copilot-watch"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    let state: Value = serde_json::from_str(&fs::read_to_string(&state_files[0]).unwrap()).unwrap();
    assert!(
        state["generation"].as_str().is_some(),
        "the first successful round must persist the generation it saw, got {state}"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_hook_reads_stdin_and_rejects_a_foreign_session() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let root = temp_dir("hook-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let fixture =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/copilot-cli-1.0.125/otel.jsonl");
    let run = "run_01kbg8m2q4r6t8v9x0z2b4d706";
    let run_hook = |stdin: &str| {
        let mut child = Command::new(env!("CARGO_BIN_EXE_art"))
            .current_dir(&root)
            .env("ART_CONFIG", &config)
            .args([
                "--json",
                "--data-repo",
                data_repo.to_str().unwrap(),
                "--repo",
                "demo",
                "copilot",
                "watch",
                "--file",
                fixture.to_str().unwrap(),
                "--run",
                run,
                "--year-month",
                "2026-12",
                "--hook",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(stdin.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };

    let matching = run_hook(
        r#"{"sessionId":"session-fixture-a","timestamp":"2026-12-15T10:00:00Z","cwd":"."}"#,
    );
    assert!(matching.status.success(), "{matching:?}");
    let result: Value = serde_json::from_slice(&matching.stdout).unwrap();
    assert!(result["events_written"].as_u64().unwrap() > 1);

    let foreign =
        run_hook(r#"{"sessionId":"session-other","timestamp":"2026-12-15T10:00:00Z","cwd":"."}"#);
    assert!(!foreign.status.success());
    let error = String::from_utf8_lossy(&foreign.stderr);
    assert!(error.contains("copilot_hook_session_mismatch"), "{error}");

    // Claude Code hook naming is accepted too.
    let claude_style = run_hook(
        r#"{"session_id":"session-fixture-a","timestamp":"2026-12-15T10:00:00Z","cwd":"."}"#,
    );
    assert!(claude_style.status.success(), "{claude_style:?}");
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_hook_keeps_the_pending_watermark() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let root = temp_dir("hook-watermark-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    declare_datasets(&data_repo);
    let config = root.join("config.json");
    let fixture_source =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/copilot-cli-1.0.125/otel.jsonl");
    let first = fs::read_to_string(&fixture_source).unwrap();
    const LOCAL_PENDING_AGENT: &str = r#"{"type":"span","traceId":"trace-pending-fixture","spanId":"span-pending-agent","name":"invoke_agent","kind":0,"startTime":[99,0],"endTime":[103,0],"attributes":{"gen_ai.operation.name":"invoke_agent","gen_ai.conversation.id":"session-fixture-a","gen_ai.agent.invocation.root":true},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.125"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.125"}}"#;
    const LOCAL_PENDING_CHAT: &str = r#"{"type":"span","traceId":"trace-pending-fixture","spanId":"span-pending-chat","parentSpanId":"span-pending-agent","name":"chat model-fixture","kind":2,"startTime":[100,0],"attributes":{"gen_ai.operation.name":"chat","gen_ai.request.model":"auto","gen_ai.response.model":"model-fixture","gen_ai.conversation.id":"session-fixture-a","gen_ai.response.id":"call-pending-fixture","github.copilot.interaction_id":"interaction-fixture-a","gen_ai.usage.input_tokens":1},"status":{"code":0},"resource":{"attributes":{"service.name":"github-copilot","service.version":"1.0.125"}},"instrumentationScope":{"name":"github.copilot","version":"1.0.125"}}"#;
    // A complete request plus a chat whose root has not been exported yet.
    let fixture = root.join("otel.jsonl");
    fs::write(
        &fixture,
        format!("{first}\n{LOCAL_PENDING_AGENT}\n{LOCAL_PENDING_CHAT}\n"),
    )
    .unwrap();
    let run = "run_01kbg8m2q4r6t8v9x0z2b4d708";
    let mut child = Command::new(env!("CARGO_BIN_EXE_art"))
        .current_dir(&root)
        .env("ART_CONFIG", &config)
        .args([
            "--json",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "copilot",
            "watch",
            "--file",
            fixture.to_str().unwrap(),
            "--run",
            run,
            "--year-month",
            "2026-12",
            "--hook",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"sessionId":"session-fixture-a"}"#)
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "{output:?}");

    let state_files: Vec<_> = fs::read_dir(data_repo.join(".art").join("copilot-watch"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect();
    let state: Value = serde_json::from_str(&fs::read_to_string(&state_files[0]).unwrap()).unwrap();
    let anchor = agent_run_tracker::identity::PublicAnchor::derive(
        agent_run_tracker::copilot::COPILOT_SESSION,
        "session-fixture-a",
    )
    .to_string();
    assert!(
        state["pending"][anchor.as_str()][0]["offset"]
            .as_u64()
            .is_some(),
        "the hook must keep the pending watermark, got {state}"
    );
    let _ = fs::remove_dir_all(root);
}

#[test]
fn copilot_install_hooks_writes_a_valid_hook_file() {
    let root = temp_dir("install-hooks-copilot");
    let data_repo = root.join("data");
    fs::create_dir_all(&data_repo).unwrap();
    let config = root.join("config.json");
    let otel = root.join("copilot otel.jsonl");
    let run = "run_01kbg8m2q4r6t8v9x0z2b4d707";
    let target = root.join("hooks").join("art-copilot.json");

    let out = run_art(
        &root,
        &config,
        &[
            "--json",
            "copilot",
            "install-hooks",
            "--otel-file",
            otel.to_str().unwrap(),
            "--run",
            run,
            "--year-month",
            "2026-12",
            "--data-repo",
            data_repo.to_str().unwrap(),
            "--repo",
            "demo",
            "--event",
            "sessionEnd",
            "--event",
            "agentStop",
            "--output",
            target.to_str().unwrap(),
        ],
    );
    assert!(out.status.success(), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["events"].as_array().unwrap().len(), 2);
    assert_eq!(report["run_id"], run);
    let path = ["copilot", "install-hooks"];
    crate::diagnostics::check_receipt(&path, &[], &report);
    let printed = run_art(
        &root,
        &config,
        &[
            "--json",
            "--data-repo",
            "data-example",
            "--repo",
            "example-repo",
            "copilot",
            "install-hooks",
            "--otel-file",
            "example.jsonl",
            "--run",
            run,
            "--print",
        ],
    );
    assert!(printed.status.success(), "{printed:?}");
    let preview: Value = serde_json::from_slice(&printed.stdout).unwrap();
    crate::diagnostics::check_receipt(&path, &["print"], &preview);
    let cmd = preview["hooks"]["sessionEnd"][0]["bash"].as_str().unwrap();
    assert!(cmd.contains("example-repo") && cmd.contains("data-example"));

    let hook: Value = serde_json::from_str(&fs::read_to_string(&target).unwrap()).unwrap();
    assert_eq!(hook["version"], 1);
    for event in ["sessionEnd", "agentStop"] {
        let entry = &hook["hooks"][event][0];
        assert_eq!(entry["type"], "command");
        assert_eq!(entry["timeoutSec"], 60);
        let bash = entry["bash"].as_str().unwrap();
        let powershell = entry["powershell"].as_str().unwrap();
        for command in [bash, powershell] {
            assert!(
                command.starts_with("art copilot watch --file "),
                "{command}"
            );
            assert!(command.contains("--hook"), "{command}");
            assert!(command.contains("--run"), "{command}");
            assert!(command.contains("--year-month"), "{command}");
            assert!(command.contains("--data-repo"), "{command}");
            assert!(command.contains("--repo"), "{command}");
        }
    }
    // A second install refuses to overwrite without --force.
    let install = [
        "copilot",
        "install-hooks",
        "--otel-file",
        otel.to_str().unwrap(),
        "--run",
        run,
        "--output",
        target.to_str().unwrap(),
    ];
    let refused = run_art(&root, &config, &install);
    assert!(!refused.status.success());
    let error = String::from_utf8_lossy(&refused.stderr);
    assert!(error.contains("--force"), "{error}");
    let before = fs::read(&target).unwrap();
    for lang in ["en", "zh-CN"] {
        let args = [&["--lang", lang, "--json"][..], &install].concat();
        let out = run_art(&root, &config, &args);
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diag["code"], "overwrite_authorization_required");
        assert_eq!(diag["retry"], "authorize");
        assert_eq!(diag["outcome"], "failed");
        assert_eq!(fs::read(&target).unwrap(), before);
    }

    // Unknown events are rejected before any file is written.
    let unknown = run_art(
        &root,
        &config,
        &[
            "copilot",
            "install-hooks",
            "--otel-file",
            otel.to_str().unwrap(),
            "--run",
            run,
            "--event",
            "notAnEvent",
            "--output",
            root.join("other.json").to_str().unwrap(),
        ],
    );
    assert!(!unknown.status.success());
    assert!(!root.join("other.json").exists());
    let _ = fs::remove_dir_all(root);
}

/// One watched OTel file whose spans all belong to one session, and the Run
/// it is imported into.
struct Watched {
    root: PathBuf,
    source: PathBuf,
}

impl Watched {
    const SESSION: &str = "session-tools-fixture";
    const RUN: &str = "run_01kbg8m2q4r6t8v9x0z2b4e0a1";

    fn new(name: &str) -> Self {
        let root = temp_dir(name);
        let data = root.join("data");
        fs::create_dir_all(&data).unwrap();
        declare_datasets(&data);
        let dir = root.join("otel");
        fs::create_dir_all(&dir).unwrap();
        Self {
            source: dir.join("otel.jsonl"),
            root,
        }
    }

    /// An ended span of trace `trace`.
    fn span(trace: &str, id: &str, operation: &str, attributes: Value) -> String {
        let mut all = json!({
            "gen_ai.operation.name": operation,
            "gen_ai.conversation.id": Self::SESSION,
        });
        all.as_object_mut()
            .unwrap()
            .extend(attributes.as_object().unwrap().clone());
        let mut span = json!({
            "type": "span", "traceId": format!("trace-{trace}"), "spanId": format!("{id}-{trace}"),
            "name": operation, "startTime": [100, 0], "endTime": [101, 0],
            "attributes": all, "status": {"code": 0},
            "resource": {"attributes": {"service.name": "github-copilot"}},
            "instrumentationScope": {"name": "github.copilot"},
        });
        if operation != "invoke_agent" {
            span["parentSpanId"] = json!(format!("root-{trace}"));
        }
        format!("{span}\n")
    }

    fn agent(trace: &str) -> String {
        let root = json!({"gen_ai.agent.invocation.root": true});
        Self::span(trace, "root", "invoke_agent", root)
    }

    fn chat(trace: &str) -> String {
        let reply = json!({
            "gen_ai.response.id": format!("call-{trace}"),
            "gen_ai.response.model": format!("model-{trace}"),
            "gen_ai.response.finish_reasons": ["stop"],
            "gen_ai.usage.input_tokens": 10,
            "gen_ai.usage.output_tokens": 2,
        });
        Self::span(trace, "chat", "chat", reply)
    }

    fn tool(trace: &str) -> String {
        let call = json!({
            "gen_ai.tool.call.id": format!("tool-call-{trace}"),
            "gen_ai.tool.name": "powershell",
            "process.exit.code": 0,
        });
        Self::span(trace, "tool", "execute_tool", call)
    }

    /// A tool that names the chat of its trace in each attribute of `by`.
    fn linked_tool(trace: &str, by: &[&str]) -> String {
        let named = |name: &str| by.contains(&name).then_some(trace);
        Self::tool_naming(trace, named("span_id"), named("response_id"))
    }

    /// A tool that names the span of one chat and the response of another.
    fn tool_naming(trace: &str, span: Option<&str>, response: Option<&str>) -> String {
        let mut call = json!({
            "gen_ai.tool.call.id": format!("linked-call-{trace}"),
            "gen_ai.tool.name": format!("tool-{trace}"),
            "process.exit.code": 0,
        });
        if let Some(chat) = span {
            call["github.copilot.model_call.span_id"] = json!(format!("chat-{chat}"));
        }
        if let Some(chat) = response {
            call["github.copilot.model_call.response_id"] = json!(format!("call-{chat}"));
        }
        Self::span(trace, "linked", "execute_tool", call)
    }

    /// The archive that holds generation `number` after its rotation.
    fn archive(&self, number: usize) -> PathBuf {
        self.source.with_file_name(format!("otel.{number}.jsonl"))
    }

    /// The invocation of a subagent whose spans have trace `trace`, started by
    /// the tool of trace `parent`.
    fn subagent(trace: &str, parent: &str) -> String {
        let text = Self::span(trace, "sub", "invoke_agent", json!({}));
        let mut span: Value = serde_json::from_str(&text).unwrap();
        span["parentSpanId"] = json!(format!("tool-{parent}"));
        format!("{span}\n")
    }

    /// The spans of `text`, started now instead of long ago. No earlier round
    /// ran in the same millisecond.
    fn started_now(text: &str) -> String {
        std::thread::sleep(std::time::Duration::from_millis(5));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap();
        let time = json!([now.as_secs(), now.subsec_nanos()]);
        text.lines()
            .map(|line| {
                let mut span: Value = serde_json::from_str(line).unwrap();
                span["startTime"] = time.clone();
                span["endTime"] = time.clone();
                format!("{span}\n")
            })
            .collect()
    }

    /// Where generation `number` is while the watcher cannot find it.
    fn hidden(&self, number: usize) -> PathBuf {
        self.source.with_file_name(format!("hidden.{number}.jsonl"))
    }

    /// Make generation `number` readable again.
    fn restore(&self, number: usize) {
        fs::rename(self.hidden(number), self.archive(number)).unwrap();
    }

    /// The chat and the root of trace `trace` in `session`.
    fn done(session: &str, trace: &str) -> String {
        let text = Self::chat(trace) + &Self::agent(trace);
        text.replace(Self::SESSION, session)
    }

    /// A file of session `two` after two that were renamed. The second one has a
    /// tool of session `one` that waits, because the first one is away: only that
    /// can show that the request of the tool is nowhere.
    fn with_waiting_tool(name: &str) -> Self {
        let watched = Self::new(name);
        fs::write(&watched.source, Self::done("three", "k")).unwrap();
        watched.poll();
        let tool = Self::linked_tool("t", &["span_id"]) + &Self::agent("t");
        let tool = tool.replace(Self::SESSION, "one") + &Self::done("one", "p");
        watched.rotate(watched.hidden(1), &tool);
        watched.rotate(watched.archive(2), &Self::done("two", "x"));
        watched
    }

    /// Leave only those of the first two generations beside the current file that
    /// are not in `away`.
    fn hide(&self, away: &[usize]) {
        for number in [1, 2] {
            let (there, hidden) = (self.archive(number), self.hidden(number));
            match (away.contains(&number), there.exists()) {
                (true, true) => fs::rename(there, hidden).unwrap(),
                (false, false) => fs::rename(hidden, there).unwrap(),
                _ => {}
            }
        }
    }

    /// Add `text` to the current generation. No round reads it there unless
    /// the test runs one.
    fn grow(&self, text: &str) {
        let held = fs::read_to_string(&self.source).unwrap();
        fs::write(&self.source, held + text).unwrap();
    }

    /// Move the current generation to `away`, start the next one with `text`
    /// and run a round.
    fn rotate(&self, away: PathBuf, text: &str) {
        fs::rename(&self.source, away).unwrap();
        fs::write(&self.source, text).unwrap();
        self.poll();
    }

    /// Run `command` on the file.
    fn run(&self, command: &[&str]) -> std::process::Output {
        let target = [
            "--file",
            self.source.to_str().unwrap(),
            "--run",
            Self::RUN,
            "--year-month",
            "2026-12",
        ];
        let global = ["--json", "--data-repo", "data", "--repo", "demo"];
        let args = [&global, command, &target].concat();
        run_art(&self.root, &self.root.join("config.json"), &args)
    }

    /// Import the file with `command`, which must succeed whatever it finds.
    fn import(&self, command: &[&str]) {
        let out = self.run(command);
        assert!(out.status.success(), "{out:?}");
    }

    /// One round of the watcher, and what it warns of.
    fn warnings(&self) -> String {
        let out = self.run(&["copilot", "watch", "--once"]);
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stderr).unwrap()
    }

    /// One round of the watcher.
    fn poll(&self) {
        self.import(&["copilot", "watch", "--once"]);
    }

    /// One round of the watcher for `session`, as its hook starts it.
    fn hook(&self, session: &str) -> std::process::Output {
        use std::io::Write;
        use std::process::{Command, Stdio};
        let mut child = Command::new(env!("CARGO_BIN_EXE_art"))
            .current_dir(&self.root)
            .env("ART_CONFIG", self.root.join("config.json"))
            .args(["--json", "--data-repo", "data", "--repo", "demo"])
            .args(["copilot", "watch", "--hook", "--run", Self::RUN])
            .args(["--year-month", "2026-12", "--file"])
            .arg(&self.source)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let event = json!({"sessionId": session}).to_string();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(event.as_bytes()).unwrap();
        drop(stdin);
        child.wait_with_output().unwrap()
    }

    fn run_file(&self) -> PathBuf {
        self.root
            .join("data/data/v1/repos/demo/runs/2026-12")
            .join(format!("{}.jsonl", Self::RUN))
    }

    /// Publish `texts`, each read on its own.
    fn publish(&self, texts: &[String]) {
        let mut seen = std::collections::BTreeSet::new();
        let mut lines = String::new();
        for text in texts {
            let events = copilot_otel::parse(text)
                .unwrap()
                .events(Self::RUN, "producer")
                .unwrap();
            for event in events {
                if seen.insert(event.ingest_event_id.clone()) {
                    lines += &format!("{}\n", serde_json::to_string(&event).unwrap());
                }
            }
        }
        fs::create_dir_all(self.run_file().parent().unwrap()).unwrap();
        fs::write(self.run_file(), lines).unwrap();
    }

    /// One round of the watcher that must fail with `code` and write nothing.
    fn refuse(&self, code: &str) {
        let before = fs::read(self.run_file()).unwrap();
        let out = self.run(&["copilot", "watch", "--once"]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains(code), "{error}");
        assert_eq!(fs::read(self.run_file()).unwrap(), before);
    }

    /// The published records of one type.
    fn records(&self, event: &str) -> Vec<Value> {
        fs::read_to_string(self.run_file())
            .unwrap_or_default()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|record| record["event_type"] == event)
            .collect()
    }

    /// The requests and the tool calls published so far.
    fn published(&self) -> (usize, usize) {
        (
            self.records("request_completed").len(),
            self.records("tool_call_completed").len(),
        )
    }

    /// The traces of the published requests: a chat of trace `a` states the
    /// model `model-a`.
    fn requests(&self) -> Vec<String> {
        let mut traces: Vec<_> = self
            .records("request_completed")
            .iter()
            .map(|request| request["raw_model_id"].as_str().unwrap()["model-".len()..].to_owned())
            .collect();
        traces.sort();
        traces
    }

    /// The published tools by name, each with the model of the request that
    /// its `request_id` names. A chat of trace `a` states the model `model-a`.
    fn links(&self) -> Vec<(String, Option<String>)> {
        let requests = self.records("request_completed");
        let mut links: Vec<_> = self
            .records("tool_call_completed")
            .iter()
            .map(|tool| {
                let model = tool["request_id"].as_str().map(|id| {
                    let request = requests
                        .iter()
                        .find(|request| request["request_id"] == id)
                        .expect("a tool names a published request");
                    request["raw_model_id"].as_str().unwrap().to_owned()
                });
                (tool["tool_name"].as_str().unwrap().to_owned(), model)
            })
            .collect();
        links.sort();
        links
    }

    /// The private state file of the watcher.
    fn state_file(&self) -> PathBuf {
        fs::read_dir(self.root.join("data/.art/copilot-watch"))
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|ext| ext == "json"))
            .unwrap()
    }

    /// The key of the session in the state.
    fn anchor(&self) -> String {
        let source = agent_run_tracker::copilot::COPILOT_SESSION;
        let anchor = agent_run_tracker::identity::PublicAnchor::derive(source, Self::SESSION);
        anchor.as_str().to_owned()
    }

    /// The offsets kept for the session, one per generation, and the
    /// committed offset of the file.
    fn kept(&self) -> (Vec<u64>, u64) {
        let state = fs::read_to_string(self.state_file()).unwrap();
        let state: Value = serde_json::from_str(&state).unwrap();
        let offsets = state["pending"][self.anchor()]
            .as_array()
            .map(|kept| {
                kept.iter()
                    .map(|entry| entry["offset"].as_u64().unwrap())
                    .collect()
            })
            .unwrap_or_default();
        (offsets, state["committed_offset"].as_u64().unwrap())
    }
}

/// Add `text` to the end of the file at `path`, as a process does that has it
/// open.
fn append(path: &Path, text: &str) {
    use std::io::Write;
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    file.write_all(text.as_bytes()).unwrap();
}

impl Drop for Watched {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A tool call is published with a request of its session, so a round that
/// finds only finished tools imports nothing, waits and keeps them, also when
/// the file is rotated before the first request has finished.
#[test]
fn copilot_watcher_waits_while_only_tools_have_finished() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::tool);
    let cases = [
        // The chat of a second invocation, which is still running.
        (
            "watch-tools-chat-pending",
            [agent("a"), tool("a"), chat("b")].concat(),
            agent("b"),
        ),
        // No chat at all yet.
        (
            "watch-tools-no-chat",
            [tool("a"), agent("a")].concat(),
            [chat("b"), agent("b")].concat(),
        ),
    ];
    for (name, waiting, finished) in cases {
        let watched = Watched::new(name);
        fs::write(&watched.source, &waiting).unwrap();
        for _ in 0..2 {
            watched.poll();
            assert_eq!(watched.published(), (0, 0), "{name}");
            assert_eq!(watched.kept(), (vec![0], 0), "{name}");
        }

        fs::rename(&watched.source, watched.archive(1)).unwrap();
        fs::write(&watched.source, &finished).unwrap();
        watched.poll();
        assert_eq!(watched.published(), (1, 1), "{name}");
        assert_eq!(
            watched.kept(),
            (Vec::new(), finished.len() as u64),
            "{name}"
        );
    }
}

/// The request that issued a tool can sit in an archive that cannot be read
/// now. The tools of the current file wait for it too.
#[test]
fn copilot_watcher_keeps_finished_tools_while_their_chat_is_unreadable() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::tool);
    let watched = Watched::new("watch-tools-chat-unreadable");
    fs::write(&watched.source, chat("a")).unwrap();
    watched.poll();

    let hidden = watched.source.with_file_name("hidden.jsonl");
    fs::rename(&watched.source, &hidden).unwrap();
    fs::write(&watched.source, [tool("a"), agent("a")].concat()).unwrap();
    watched.poll();
    assert_eq!(watched.published(), (0, 0));

    fs::rename(&hidden, watched.archive(1)).unwrap();
    fs::rename(&watched.source, watched.archive(2)).unwrap();
    fs::write(&watched.source, [chat("b"), agent("b")].concat()).unwrap();
    watched.poll();
    assert_eq!(watched.published(), (2, 1));
    assert_eq!(watched.kept().0, Vec::<u64>::new());
}

/// A finished request of the session says nothing about the request that
/// another tool names. While that one may sit in an archive that cannot be
/// read now, the tool waits: published without its request, the same call
/// would state something else once the archive is back.
#[test]
fn copilot_watcher_holds_a_tool_until_the_request_it_names_can_be_read() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::linked_tool);
    let link = |tool: &str, model: Option<&str>| (tool.to_owned(), model.map(str::to_owned));
    // How the tools name their request, and how many files follow.
    let cases: [(&[&str], usize); 3] = [
        (&["span_id"], 0),
        (&["response_id"], 1),
        (&["span_id", "response_id"], 2),
    ];
    for (by, rotations) in cases {
        let name = format!("watch-tool-link-{}-{rotations}", by.join("-"));
        let watched = Watched::new(&name);
        fs::write(&watched.source, chat("a")).unwrap();
        watched.poll();

        // B has finished, and the chat of A cannot be read.
        let hidden = watched.source.with_file_name("hidden.jsonl");
        fs::rename(&watched.source, &hidden).unwrap();
        let second = [
            tool("a", by),
            agent("a"),
            Watched::tool("b"),
            chat("b"),
            tool("b", by),
            agent("b"),
        ];
        fs::write(&watched.source, second.concat()).unwrap();
        let mut expected = vec![link("powershell", None), link("tool-b", Some("model-b"))];
        for _ in 0..2 {
            watched.poll();
            assert_eq!(watched.published(), (1, 2), "{name}");
            assert_eq!(watched.links(), expected, "{name}");
        }

        // More files follow before A is back.
        for (index, trace) in ["c", "d"].iter().take(rotations).enumerate() {
            fs::rename(&watched.source, watched.archive(index + 2)).unwrap();
            fs::write(&watched.source, [chat(trace), agent(trace)].concat()).unwrap();
            watched.poll();
            assert_eq!(watched.links(), expected, "{name}");
        }

        fs::rename(&hidden, watched.archive(1)).unwrap();
        expected.insert(1, link("tool-a", Some("model-a")));
        for _ in 0..2 {
            watched.poll();
            assert_eq!(watched.published().0, 2 + rotations, "{name}");
            assert_eq!(watched.links(), expected, "{name}");
            assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
        }
    }
}

/// The root of a request can be read while the file of that request cannot. It
/// is kept until that file is back, however many files follow, and so is each
/// span of the chain that leads from a subagent to the root.
#[test]
fn copilot_watcher_keeps_the_root_of_a_request_that_cannot_be_read() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::tool);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let sub = Watched::subagent("s", "a");
    // The first file as one round reads it, what is added to it after that
    // round, the files that follow, and the requests of all of them.
    let cases = [
        (
            "root",
            [chat("a"), String::new()],
            vec![[agent("a"), done("b")].concat(), done("c")],
            "a b c",
        ),
        (
            "root-before-a-pending-chat",
            [chat("a"), String::new()],
            vec![
                [agent("a"), done("b"), chat("e")].concat(),
                [agent("e"), done("c")].concat(),
                done("d"),
            ],
            "a b c d e",
        ),
        (
            "added-after-the-round",
            [chat("a"), chat("x")],
            vec![[agent("a"), agent("x"), done("b")].concat(), done("c")],
            "a b c x",
        ),
        (
            "subagent",
            [chat("s"), String::new()],
            vec![
                [sub.clone(), done("b")].concat(),
                [tool("a"), done("c")].concat(),
                [agent("a"), done("d")].concat(),
                done("e"),
            ],
            "b c d e s",
        ),
        (
            "subagent-invocation-hidden",
            [[chat("s"), sub].concat(), String::new()],
            vec![
                [tool("a"), done("b")].concat(),
                [agent("a"), done("c")].concat(),
                done("d"),
            ],
            "b c d s",
        ),
    ];
    for (name, [first, added], files, requests) in cases {
        let watched = Watched::new(&format!("watch-root-kept-{name}"));
        fs::write(&watched.source, &first).unwrap();
        watched.poll();
        fs::write(&watched.source, [first, added].concat()).unwrap();
        for (index, file) in files.iter().enumerate() {
            let away = match index + 1 {
                1 => watched.hidden(1),
                number => watched.archive(number),
            };
            watched.rotate(away, file);
        }
        let hidden = watched.requests();
        assert!(hidden.len() < requests.split(' ').count(), "{name}");

        watched.restore(1);
        for _ in 0..2 {
            watched.poll();
            assert_eq!(watched.requests().join(" "), requests, "{name}");
            assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
        }
    }
}

/// The file with the root can be out of reach too, and the two files can come
/// back in either order.
#[test]
fn copilot_watcher_waits_for_every_file_between_a_request_and_its_root() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::tool);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    for order in [[1, 2], [2, 1]] {
        let watched = Watched::new(&format!("watch-chain-hidden-{}", order[0]));
        fs::write(&watched.source, chat("s")).unwrap();
        watched.poll();
        let second = [Watched::subagent("s", "a"), done("b")].concat();
        watched.rotate(watched.hidden(1), &second);
        let third = [tool("a"), agent("a"), done("c")].concat();
        watched.rotate(watched.hidden(2), &third);
        watched.rotate(watched.archive(3), &done("d"));

        watched.restore(order[0]);
        watched.poll();
        watched.rotate(watched.archive(4), &done("e"));
        assert_eq!(watched.requests().join(" "), "b c d e");

        watched.restore(order[1]);
        for _ in 0..2 {
            watched.poll();
            assert_eq!(watched.requests().join(" "), "b c d e s");
            assert_eq!(watched.kept().0, Vec::<u64>::new());
        }
    }
}

/// A file can grow between its last round and its rotation, and then be out of
/// reach. That it held no needed span until then does not mean that it holds
/// none, so the watcher waits for it.
#[test]
fn copilot_watcher_waits_for_a_file_that_grew_after_its_last_round() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let new = |trace: &str| Watched::started_now(&done(trace));
    for order in [[1, 3], [3, 1]] {
        let watched = Watched::new(&format!("watch-root-unread-{}", order[0]));
        fs::write(&watched.source, chat("a")).unwrap();
        watched.poll();
        watched.rotate(watched.hidden(1), &done("b"));
        // The third file holds only newer spans when it is read.
        watched.rotate(watched.archive(2), &new("c"));
        watched.grow(&agent("a"));
        watched.rotate(watched.hidden(3), &new("d"));
        watched.rotate(watched.archive(4), &new("e"));

        for number in order {
            assert_eq!(watched.requests().join(" "), "b c d e");
            watched.restore(number);
            watched.poll();
        }
        watched.poll();
        assert_eq!(watched.requests().join(" "), "a b c d e");
        assert_eq!(watched.kept().0, Vec::<u64>::new());
    }
}

/// It waits for such a file also when everything it knows of is published.
#[test]
fn copilot_watcher_waits_for_a_grown_file_after_the_rest_is_published() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let new = |trace: &str| Watched::started_now(&done(trace));
    let watched = Watched::new("watch-rest-published");
    fs::write(&watched.source, chat("a")).unwrap();
    watched.poll();
    watched.rotate(watched.hidden(1), &done("b"));
    watched.grow(&new("x"));
    watched.rotate(watched.hidden(2), &[agent("a"), new("c")].concat());
    watched.restore(1);
    watched.poll();
    assert_eq!(watched.requests().join(" "), "a b c");
    watched.rotate(watched.archive(3), &new("d"));

    watched.restore(2);
    watched.poll();
    assert_eq!(watched.requests().join(" "), "a b c d x");
    assert_eq!(watched.kept().0, Vec::<u64>::new());
}

/// What a hidden file holds beyond its last round can need a later file, too.
#[test]
fn copilot_watcher_keeps_the_root_of_a_request_that_no_round_has_read() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let new = |trace: &str| Watched::started_now(&done(trace));
    let watched = Watched::new("watch-request-unread");
    fs::write(&watched.source, chat("a")).unwrap();
    watched.poll();
    watched.rotate(watched.hidden(1), &[agent("a"), done("b")].concat());
    // The invocation of X starts first, and its root is exported last.
    let root = Watched::started_now(&agent("x"));
    watched.grow(&Watched::started_now(&chat("x")));
    watched.rotate(watched.hidden(2), &[root, new("c")].concat());
    watched.rotate(watched.archive(3), &new("d"));
    watched.rotate(watched.archive(4), &new("e"));
    assert_eq!(watched.requests().join(" "), "b c d e");

    watched.restore(1);
    watched.restore(2);
    for _ in 0..2 {
        watched.poll();
        assert_eq!(watched.requests().join(" "), "a b c d e x");
        assert_eq!(watched.kept().0, Vec::<u64>::new());
    }
}

/// A file that is kept for a hidden one can hold a request that is published
/// already. Its root is not read any more, and nothing waits for it.
#[test]
fn copilot_watcher_forgets_a_published_request_without_its_root() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let watched = Watched::new("watch-root-gone");
    fs::write(&watched.source, chat("a")).unwrap();
    watched.poll();
    let second = [agent("a"), done("b")].concat();
    watched.rotate(watched.hidden(1), &second);
    // C starts after the first file was replaced, and ends in the third one.
    let second = [second, Watched::started_now(&chat("c"))].concat();
    fs::write(&watched.source, second).unwrap();
    watched.poll();
    for (number, text) in [(2, [agent("c"), done("d")].concat()), (3, done("e"))] {
        watched.rotate(watched.archive(number), &Watched::started_now(&text));
    }
    assert_eq!(watched.requests(), ["b", "c", "d", "e"]);

    watched.restore(1);
    for _ in 0..2 {
        watched.poll();
        assert_eq!(watched.requests(), ["a", "b", "c", "d", "e"]);
        assert_eq!(watched.kept().0, Vec::<u64>::new());
    }
}

/// The state of an earlier version names only the generation and the offset,
/// and lists a file that cannot be read after the current one.
#[test]
fn copilot_watcher_keeps_the_root_with_the_state_of_an_earlier_version() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let watched = Watched::new("watch-root-kept-old-state");
    fs::write(&watched.source, chat("a")).unwrap();
    watched.poll();
    watched.rotate(watched.hidden(1), &[agent("a"), done("b")].concat());

    let mut state: Value =
        serde_json::from_str(&fs::read_to_string(watched.state_file()).unwrap()).unwrap();
    let generation = state["generation"].clone();
    for entries in state["pending"].as_object_mut().unwrap().values_mut() {
        let entries = entries.as_array_mut().unwrap();
        assert_eq!(entries.len(), 2);
        for entry in entries.iter_mut() {
            *entry = json!({"generation": entry["generation"], "offset": entry["offset"]});
        }
        let current = entries
            .iter()
            .position(|entry| entry["generation"] == generation)
            .unwrap();
        entries.swap(0, current);
    }
    fs::write(watched.state_file(), format!("{state}\n")).unwrap();

    watched.rotate(watched.archive(2), &done("c"));
    watched.restore(1);
    watched.poll();
    assert_eq!(watched.requests(), ["a", "b", "c"]);
    assert_eq!(watched.kept().0, Vec::<u64>::new());
}

/// An archive that is lost for good is never read again. The files that follow
/// are not kept for it when their archives can be read. When these are lost
/// too, the watcher waits for a few of them and says when it gives one up.
#[test]
fn copilot_watcher_state_does_not_grow_after_an_archive_is_lost() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    for lost in [false, true] {
        let watched = Watched::new(&format!("watch-archive-lost-{lost}"));
        fs::write(&watched.source, chat("lost")).unwrap();
        watched.poll();
        watched.rotate(
            watched.hidden(1),
            &[agent("lost"), chat("2"), agent("2")].concat(),
        );
        let mut rounds = Vec::new();
        for number in 3..=13 {
            let away = if lost {
                watched.hidden(number - 1)
            } else {
                watched.archive(number - 1)
            };
            fs::rename(&watched.source, away).unwrap();
            let trace = number.to_string();
            let text = Watched::started_now(&[chat(&trace), agent(&trace)].concat());
            fs::write(&watched.source, text).unwrap();
            let out = watched.run(&["--lang", "en", "copilot", "watch", "--once"]);
            assert!(out.status.success(), "{out:?}");
            let warnings = String::from_utf8_lossy(&out.stderr);
            // The current file is read whole in each round anyway.
            let given_up = warnings.contains("(pending_recovery_given_up)");
            rounds.push((watched.kept().0.len(), given_up));
        }
        assert_eq!(watched.published().0, 12);
        // The lost file, the one that holds its root, and the current one.
        let mut expected = vec![(3, false); 11];
        if lost {
            // At most eight more: 4 to 11 entries, and then one goes each time.
            for (index, round) in expected.iter_mut().enumerate() {
                *round = (3 + index.min(8), index > 8);
            }
        }
        assert_eq!(rounds, expected, "lost: {lost}");
    }
}

/// Lines can be added to a file after its last round. The first round after the
/// rotation reads them, whether or not the file had unfinished work, and then
/// the file is done.
#[test]
fn copilot_watcher_reads_what_was_added_to_a_file_before_its_rotation() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::tool);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    // A subagent that outlives the invocation that started it.
    let late = [Watched::subagent("s", "a"), chat("s")].concat();
    let parent = [tool("a"), done("a")].concat();
    // Each file as its last round reads it, what is added to it after that
    // round, and the requests of all files.
    let cases = [
        (
            "request",
            vec![[done("a"), done("b")], [done("c"), String::new()]],
            "a b c",
        ),
        (
            "request-that-ends-later",
            vec![
                [done("a"), chat("b")],
                [[agent("b"), done("c")].concat(), String::new()],
            ],
            "a b c",
        ),
        (
            "root-of-an-older-file",
            vec![
                [chat("a"), String::new()],
                [done("b"), agent("a")],
                [done("c"), String::new()],
            ],
            "a b c",
        ),
        (
            "every-file",
            vec![
                [done("a"), done("b")],
                [done("c"), done("d")],
                [done("e"), String::new()],
            ],
            "a b c d e",
        ),
        // The new lines need lines that were done long before.
        (
            "late-subagent",
            vec![[parent.clone(), late.clone()], [done("c"), String::new()]],
            "a c s",
        ),
        (
            "late-subagent-after-a-pending-chat",
            vec![
                [[parent, chat("x")].concat(), late],
                [[agent("x"), done("c")].concat(), String::new()],
            ],
            "a c s x",
        ),
    ];
    for (name, files, requests) in cases {
        let watched = Watched::new(&format!("watch-added-{name}"));
        for (index, [read, added]) in files.iter().enumerate() {
            if index == 0 {
                fs::write(&watched.source, read).unwrap();
                watched.poll();
            } else {
                watched.rotate(watched.archive(index), read);
            }
            watched.grow(added);
        }
        for _ in 0..2 {
            assert_eq!(watched.requests().join(" "), requests, "{name}");
            assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
            watched.poll();
        }
    }
}

/// The rotated file can be out of reach at first. The watcher waits for it, and
/// so does a tool whose request may be in it.
#[test]
fn copilot_watcher_waits_for_a_finished_file_that_cannot_be_read() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::linked_tool);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let watched = Watched::new("watch-added-hidden");
    fs::write(&watched.source, done("a")).unwrap();
    watched.poll();
    watched.grow(&chat("b"));
    let second = [tool("b", &["span_id"]), agent("b"), done("c")].concat();
    watched.rotate(watched.hidden(1), &second);
    watched.rotate(watched.archive(2), &Watched::started_now(&done("d")));
    assert_eq!(watched.requests().join(" "), "a c d");
    assert_eq!(watched.links(), []);

    watched.restore(1);
    for _ in 0..2 {
        watched.poll();
        assert_eq!(watched.requests().join(" "), "a b c d");
        let request = Some("model-b".to_owned());
        assert_eq!(watched.links(), [("tool-b".to_owned(), request)]);
        assert_eq!(watched.kept().0, Vec::<u64>::new());
    }
}

/// The sessions of one file end their rounds at different places, and one may
/// have its first round only after the rotation.
#[test]
fn copilot_watcher_reads_the_end_of_a_file_for_every_session() {
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    let of = |session: &str, trace: &str| done(trace).replace(Watched::SESSION, session);
    let watched = Watched::new("watch-added-sessions");
    let round = |session: &str| {
        let out = watched.hook(session);
        assert!(out.status.success(), "{session}: {out:?}");
    };
    let first = [of("one", "a"), of("two", "b"), of("three", "c")].concat();
    fs::write(&watched.source, first).unwrap();
    round("one");
    watched.grow(&[of("one", "d"), of("two", "e")].concat());
    round("two");
    watched.grow(&[of("one", "f"), of("two", "g")].concat());
    assert_eq!(watched.requests().join(" "), "a b e");

    fs::rename(&watched.source, watched.archive(1)).unwrap();
    let second = [of("one", "h"), of("two", "i"), of("three", "j")].concat();
    fs::write(&watched.source, second).unwrap();
    for (session, requests) in [
        ("three", "a b c e j"),
        ("two", "a b c e g i j"),
        ("one", "a b c d e f g h i j"),
    ] {
        for _ in 0..2 {
            round(session);
            assert_eq!(watched.requests().join(" "), requests, "{session}");
        }
    }
    let state: Value =
        serde_json::from_str(&fs::read_to_string(watched.state_file()).unwrap()).unwrap();
    assert_eq!(state["pending"], json!({}));
}

/// Rounds of other sessions can come between the rotation and the next round of
/// a session, and so can another rotation.
#[test]
fn copilot_watcher_reads_every_file_since_the_last_round_of_a_session() {
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    let of = |session: &str, trace: &str| done(trace).replace(Watched::SESSION, session);
    let watched = Watched::new("watch-added-other-rounds");
    // Whether a round for `session` says that it cannot read a file.
    let warns = |session: &str| {
        let out = watched.hook(session);
        assert!(out.status.success(), "{session}: {out:?}");
        String::from_utf8_lossy(&out.stderr).contains("(pending_recovery_unavailable)")
    };
    fs::write(&watched.source, of("one", "a")).unwrap();
    assert!(!warns("one"));
    watched.grow(&[of("one", "b"), of("two", "c")].concat());
    for (number, traces) in [(1, ["d", "e", "f"]), (2, ["g", "h", "i"])] {
        fs::rename(&watched.source, watched.archive(number)).unwrap();
        let sessions = ["one", "two", "three"].into_iter().zip(traces);
        let text: String = sessions
            .map(|(session, trace)| of(session, trace))
            .collect();
        fs::write(&watched.source, text).unwrap();
        assert!(!warns("three"));
    }
    assert_eq!(watched.requests().join(" "), "a f i");
    assert!(!warns("one"));
    assert_eq!(watched.requests().join(" "), "a b d f g i");
    // The first round of this session.
    assert!(!warns("two"));
    assert_eq!(watched.requests().join(" "), "a b c d e f g h i");

    // This file is lost.
    fs::write(&watched.source, of("one", "j")).unwrap();
    assert!(warns("one"));
    assert_eq!(watched.requests().join(" "), "a b c d e f g h i j");
}

/// A process that is stopped while it writes leaves half a line. It is the last
/// one of its file and will not be completed, so it does not stop the watcher.
#[test]
fn copilot_watcher_reads_a_rotated_file_up_to_an_unfinished_line() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let accent = "{\"type\":\"span\",\"name\":\"\u{e9}";
    for (name, end) in [
        ("half", accent.as_bytes()),
        ("half-character", &accent.as_bytes()[..accent.len() - 1]),
        ("no-line-break", b"{}"),
    ] {
        // Whether the file has unfinished work when its last round ends.
        for (read, last) in [(done("a"), "c"), (chat("a"), "a")] {
            let watched = Watched::new(&format!("watch-added-{name}-{last}"));
            fs::write(&watched.source, read).unwrap();
            watched.poll();
            let held = fs::read(&watched.source).unwrap();
            let text = [held.as_slice(), done("b").as_bytes(), end].concat();
            fs::write(&watched.source, text).unwrap();
            let root = if last == "a" {
                agent("a")
            } else {
                String::new()
            };
            watched.rotate(watched.archive(1), &[root, done("c")].concat());
            assert_eq!(watched.requests().join(" "), "a b c", "{name}");
            assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
        }
    }
}

/// What was added can be such that no import takes it. The watcher says so and
/// goes on with the new file, but a tool whose request may be in the other one
/// waits, because a tool that is published without its request stays so.
#[test]
fn copilot_watcher_waits_for_a_file_that_no_import_takes() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let content = Watched::span("x", "chat", "chat", json!({"gen_ai.input.messages": "[]"}));
    // The request is in the rotated file, and the root of the tool is not.
    let tool = Watched::tool_naming("c", None, Some("b"));
    for (name, refused) in [("content", content.as_str()), ("broken", "{\"type\":\n")] {
        for explicit in [false, true] {
            let watched = Watched::new(&format!("watch-added-refused-{name}-{explicit}"));
            fs::write(&watched.source, done("a")).unwrap();
            watched.poll();
            watched.grow(&[refused, &done("b")].concat());
            let out = watched.run(&["copilot", "watch", "--once"]);
            assert_eq!(out.status.code(), Some(2), "{name}: {out:?}");

            fs::rename(&watched.source, watched.archive(1)).unwrap();
            fs::write(&watched.source, [tool.clone(), done("c")].concat()).unwrap();
            let code = "(rotated_file_refused)";
            assert!(watched.warnings().contains(code), "{name}");
            watched.rotate(watched.archive(2), &Watched::started_now(&done("d")));
            assert!(watched.warnings().contains(code), "{name}");
            assert_eq!(watched.requests().join(" "), "a c d", "{name}");
            assert_eq!(watched.links(), [], "{name}");

            // The user corrects the file, or a copy of it for an import.
            let corrected = [done("a"), done("b")].concat();
            let linked = [("tool-c".to_owned(), Some("model-b".to_owned()))];
            if explicit {
                let held = fs::read(&watched.source).unwrap();
                fs::write(&watched.source, &corrected).unwrap();
                watched.import(&["ingest", "copilot-otel"]);
                fs::write(&watched.source, held).unwrap();
                watched.poll();
                assert_eq!(watched.links(), linked, "{name}");
            }
            fs::write(watched.archive(1), corrected).unwrap();
            for _ in 0..2 {
                assert_eq!(watched.warnings(), "", "{name}");
                assert_eq!(watched.requests().join(" "), "a b c d", "{name}");
                assert_eq!(watched.links(), linked, "{name}");
                assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
            }
        }
    }
}

/// The same holds for a file that was kept for another one, and for one with a
/// request that has not finished.
#[test]
fn copilot_watcher_goes_on_when_a_kept_file_is_refused() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let content = Watched::span("x", "chat", "chat", json!({"gen_ai.input.messages": "[]"}));
    let tool = Watched::tool_naming("c", None, Some("q"));
    for (name, second) in [
        ("kept", done("b")),
        ("pending", [done("b"), chat("p")].concat()),
    ] {
        let watched = Watched::new(&format!("watch-kept-refused-{name}"));
        fs::write(&watched.source, chat("a")).unwrap();
        watched.poll();
        watched.rotate(watched.hidden(1), &second);
        watched.grow(&[content.clone(), done("q")].concat());
        watched.restore(1);
        let third = [agent("a"), agent("p"), tool.clone(), done("c")].concat();
        fs::rename(&watched.source, watched.archive(2)).unwrap();
        fs::write(&watched.source, third).unwrap();
        for _ in 0..2 {
            assert!(watched.warnings().contains("(rotated_file_refused)"));
            assert_eq!(watched.requests().join(" "), "a b c", "{name}");
            assert_eq!(watched.links(), [], "{name}");
        }

        fs::write(watched.archive(2), [second.clone(), done("q")].concat()).unwrap();
        watched.poll();
        let requests = if name == "kept" {
            "a b c q"
        } else {
            "a b c p q"
        };
        assert_eq!(watched.requests().join(" "), requests, "{name}");
        let linked = [("tool-c".to_owned(), Some("model-q".to_owned()))];
        assert_eq!(watched.links(), linked, "{name}");
        assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
    }
}

/// Copies of a file can lie beside its archive. An earlier copy does not hide
/// what the archive has beyond it, and files that differ are not guessed at.
#[test]
fn copilot_watcher_tells_a_rotated_file_from_its_copies() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let code = "(rotated_file_ambiguous)";
    // The second case has unfinished work when the last round ends.
    for (name, first, root) in [
        ("done", done("a"), String::new()),
        ("open", chat("a"), agent("a")),
    ] {
        let watched = Watched::new(&format!("watch-copies-{name}"));
        fs::write(&watched.source, &first).unwrap();
        watched.poll();
        // The copy sorts before the archive.
        fs::copy(&watched.source, watched.archive(0)).unwrap();
        watched.grow(&done("b"));
        watched.rotate(watched.archive(1), &[root, done("c")].concat());
        assert_eq!(watched.requests().join(" "), "a b c", "{name}");
        assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
        // So does one that goes on with the files after it, as an import of
        // several files needs it.
        watched.grow(&done("d"));
        let files = [1, 0].map(|number| match number {
            1 => fs::read_to_string(watched.archive(1)).unwrap(),
            _ => fs::read_to_string(&watched.source).unwrap(),
        });
        fs::write(
            watched.source.with_file_name("otel.all.jsonl"),
            files.concat(),
        )
        .unwrap();
        watched.rotate(watched.archive(2), &done("e"));
        assert_eq!(watched.requests().join(" "), "a b c d e", "{name}");
        assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");

        // Only a copy from before the last round is there.
        let copy = watched.source.with_file_name("otel.copy.jsonl");
        fs::copy(&watched.source, &copy).unwrap();
        watched.grow(&done("f"));
        watched.poll();
        watched.grow(&done("g"));
        fs::rename(&watched.source, watched.hidden(3)).unwrap();
        fs::write(&watched.source, done("h")).unwrap();
        for _ in 0..2 {
            assert!(watched.warnings().contains(code), "{name}");
            assert_eq!(watched.requests().join(" "), "a b c d e f h", "{name}");
        }
        watched.restore(3);
        assert_eq!(watched.warnings(), "", "{name}");
        assert_eq!(watched.requests().join(" "), "a b c d e f g h", "{name}");
        assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");

        // Two files go on in different ways.
        let held = fs::read_to_string(&watched.source).unwrap();
        fs::write(&copy, [held, done("x"), done("y")].concat()).unwrap();
        watched.grow(&done("i"));
        fs::rename(&watched.source, watched.archive(4)).unwrap();
        fs::write(&watched.source, done("j")).unwrap();
        for _ in 0..2 {
            assert!(watched.warnings().contains(code), "{name}");
            assert_eq!(watched.requests().join(" "), "a b c d e f g h j", "{name}");
        }
        fs::remove_file(&copy).unwrap();
        assert_eq!(watched.warnings(), "", "{name}");
        assert_eq!(
            watched.requests().join(" "),
            "a b c d e f g h i j",
            "{name}"
        );
        assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
    }
}

/// A copy that is too short to be the archive still counts against a longer file
/// that differs from it, so that one is not imported while the archive is away.
#[test]
fn copilot_watcher_reads_no_file_that_contradicts_a_shorter_copy() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    for open in [false, true] {
        // Whether the file has unfinished work when its last round ends.
        let (last, root) = if open {
            (chat("b"), agent("b"))
        } else {
            (done("b"), String::new())
        };
        let watched = Watched::new(&format!("watch-copies-contradict-{open}"));
        fs::write(&watched.source, done("a")).unwrap();
        watched.poll();
        fs::copy(&watched.source, watched.archive(0)).unwrap();
        watched.grow(&last);
        watched.poll();
        watched.grow(&done("c"));
        fs::rename(&watched.source, watched.hidden(1)).unwrap();
        // It has the first line of the copy, and more than what was read.
        let other = watched.source.with_file_name("otel.other.jsonl");
        let lines = [chat("a"), done("x"), done("y"), done("z")].concat();
        fs::write(&other, lines).unwrap();
        fs::write(&watched.source, [root, done("d")].concat()).unwrap();

        let requests = if open { "a d" } else { "a b d" };
        let code = "(rotated_file_ambiguous)";
        for restored in [false, false, true] {
            if restored {
                watched.restore(1);
            }
            assert!(watched.warnings().contains(code), "{open}");
            assert_eq!(watched.requests().join(" "), requests, "{open}");
        }
        fs::remove_file(&other).unwrap();
        assert_eq!(watched.warnings(), "", "{open}");
        assert_eq!(watched.requests().join(" "), "a b c d", "{open}");
        assert_eq!(watched.kept().0, Vec::<u64>::new(), "{open}");
    }
}

/// The spans of a session that a round can read do not tell when the session
/// started. Its first round waits for a file that it may have started in.
#[test]
fn copilot_watcher_waits_for_the_earlier_files_of_a_session_in_its_first_round() {
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    let of = |session: &str, trace: &str| done(trace).replace(Watched::SESSION, session);
    let watched = Watched::new("watch-first-round-hidden");
    let round = |session: &str| {
        let out = watched.hook(session);
        assert!(out.status.success(), "{session}: {out:?}");
        String::from_utf8(out.stderr).unwrap()
    };
    fs::write(&watched.source, [of("one", "a"), of("two", "b")].concat()).unwrap();
    round("one");
    fs::rename(&watched.source, watched.hidden(1)).unwrap();
    fs::write(&watched.source, of("one", "c")).unwrap();
    round("one");
    // This session goes on only after the rotation was found.
    watched.grow(&Watched::started_now(&of("two", "d")));
    assert!(round("two").contains("(pending_recovery_unavailable)"));
    assert_eq!(watched.requests().join(" "), "a c d");

    watched.restore(1);
    for session in ["two", "one", "two"] {
        assert_eq!(round(session), "");
        assert_eq!(watched.requests().join(" "), "a b c d");
    }
    let state = fs::read_to_string(watched.state_file()).unwrap();
    let state: Value = serde_json::from_str(&state).unwrap();
    assert_eq!(state["pending"], json!({}));
}

/// The new file can name no session yet. The session is then the one whose
/// file has grown since its last round.
#[test]
fn copilot_watcher_reads_the_end_of_a_file_before_the_next_one_names_a_session() {
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    for (name, added) in [("grown", done("b")), ("complete", String::new())] {
        let watched = Watched::new(&format!("watch-added-no-session-{name}"));
        fs::write(&watched.source, done("a")).unwrap();
        watched.poll();
        watched.grow(&added);
        fs::rename(&watched.source, watched.archive(1)).unwrap();
        fs::write(&watched.source, "{}\n").unwrap();
        let requests = if added.is_empty() { "a" } else { "a b" };
        for _ in 0..2 {
            // Once everything is read, the round has nothing to do.
            assert_eq!(watched.warnings(), "", "{name}");
            assert_eq!(watched.requests().join(" "), requests, "{name}");
        }
    }

    // The first round on a file must find a session.
    let watched = Watched::new("watch-no-session");
    fs::write(&watched.source, "{}\n").unwrap();
    let out = watched.run(&["copilot", "watch", "--once"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("copilot_missing_chat"), "{error}");
}

/// A process keeps the file it opened. When the file is renamed, the process
/// goes on writing to it, also after a round has read it to its end, and the
/// next file only comes with the next process.
#[test]
fn copilot_watcher_reads_what_a_process_adds_to_a_renamed_file() {
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    let of = |session: &str, trace: &str| done(trace).replace(Watched::SESSION, session);
    let watched = Watched::new("watch-renamed");
    let round = |requests: &str| {
        let out = watched.hook("one");
        assert!(out.status.success(), "{requests}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{requests}");
        assert_eq!(watched.requests().join(" "), requests);
    };
    fs::write(&watched.source, of("one", "a")).unwrap();
    round("a");
    fs::rename(&watched.source, watched.archive(1)).unwrap();
    // There is no new file yet.
    round("a");
    append(&watched.archive(1), &of("one", "b"));
    round("a b");
    // Another session starts one, and this session is still in the old file.
    fs::write(&watched.source, of("two", "x")).unwrap();
    round("a b");
    append(&watched.archive(1), &of("one", "c"));
    round("a b c");
    append(&watched.archive(1), &of("two", "y"));
    round("a b c");
    // The session goes on in the new file, and other files follow.
    append(&watched.archive(1), &of("one", "d"));
    append(&watched.source, &of("one", "e"));
    round("a b c d e");
    fs::rename(&watched.source, watched.archive(2)).unwrap();
    fs::write(&watched.source, of("one", "f")).unwrap();
    round("a b c d e f");
    append(&watched.archive(1), &of("one", "g"));
    append(&watched.archive(2), &of("one", "h"));
    round("a b c d e f g h");
    // A file that has been read can be deleted.
    fs::remove_file(watched.archive(1)).unwrap();
    round("a b c d e f g h");
    // The rounds of a session do not count for the others.
    assert!(watched.hook("two").status.success());
    assert_eq!(watched.requests().join(" "), "a b c d e f g h x");
}

/// What is added to a renamed file can complete what it held before: half a
/// line, a request whose root was missing, or the tool that started a subagent.
#[test]
fn copilot_watcher_completes_what_a_renamed_file_held() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::tool);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let line = agent("b");
    let (start, end) = line.split_at(40);
    let late = [Watched::subagent("s", "a"), chat("s")].concat();
    let cases = [
        // The first text is there at the rename, the second one in the first
        // round after it, and the third one comes later.
        (
            "half-line",
            [done("a"), chat("b") + start, end.into()],
            ("a", "a b"),
        ),
        ("root", [done("a"), chat("b"), agent("b")], ("a", "a b")),
        (
            "subagent",
            [[tool("a"), done("a")].concat(), done("b"), late.clone()],
            ("a b", "a b s"),
        ),
        (
            "subagent-after-a-pending-request",
            [
                [tool("a"), done("a")].concat(),
                chat("b"),
                [late, agent("b")].concat(),
            ],
            ("a", "a b s"),
        ),
    ];
    for (name, [held, added, later], (first, all)) in cases {
        let watched = Watched::new(&format!("watch-renamed-{name}"));
        fs::write(&watched.source, held).unwrap();
        watched.poll();
        append(&watched.source, &added);
        watched.rotate(watched.archive(1), &done("z"));
        assert_eq!(watched.requests().join(" "), format!("{first} z"), "{name}");
        append(&watched.archive(1), &later);
        for _ in 0..2 {
            assert_eq!(watched.warnings(), "", "{name}");
            assert_eq!(watched.requests().join(" "), format!("{all} z"), "{name}");
            assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
        }
    }
}

/// New lines of a renamed file that no import takes are refused like those of
/// a file that is read for the first time.
#[test]
fn copilot_watcher_waits_for_a_renamed_file_that_no_import_takes_any_more() {
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    let content = Watched::span(
        "b",
        "chat",
        "chat",
        json!({"gen_ai.input.messages": "private", "gen_ai.response.finish_reasons": ["stop"]}),
    );
    let watched = Watched::new("watch-renamed-refused");
    fs::write(&watched.source, done("a")).unwrap();
    watched.poll();
    watched.rotate(watched.archive(1), &done("c"));
    append(&watched.archive(1), &(content + &Watched::agent("b")));
    assert!(watched.warnings().contains("(rotated_file_refused)"));
    assert_eq!(watched.requests().join(" "), "a c");
    fs::write(watched.archive(1), done("a") + &done("b")).unwrap();
    assert_eq!(watched.warnings(), "");
    assert_eq!(watched.requests().join(" "), "a b c");
}

/// The watcher follows the session that the current file names. One that had a
/// round before can go on in a renamed file at the same time.
#[test]
fn copilot_watcher_follows_a_session_that_stays_in_a_renamed_file() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let named = |session: &str, text: String| text.replace(Watched::SESSION, session);
    let of = |session: &str, trace: &str| named(session, chat(trace) + &agent(trace));
    let watched = Watched::new("watch-renamed-others");
    let round = |requests: &str| {
        assert_eq!(watched.warnings(), "", "{requests}");
        assert_eq!(watched.requests().join(" "), requests);
    };
    fs::write(&watched.source, of("one", "a")).unwrap();
    round("a");
    fs::rename(&watched.source, watched.archive(1)).unwrap();
    fs::write(&watched.source, of("two", "x")).unwrap();
    round("a x");
    append(&watched.archive(1), &of("one", "b"));
    round("a b x");
    // Requests of both sessions end in a later round.
    let start = fs::metadata(&watched.source).unwrap().len();
    append(&watched.archive(1), &named("one", chat("c")));
    append(&watched.source, &named("two", chat("y")));
    round("a b x");
    assert_eq!(watched.kept().1, start);
    append(&watched.archive(1), &named("one", agent("c")));
    round("a b c x");
    assert_eq!(watched.kept().1, start);
    append(&watched.source, &named("two", agent("y")));
    round("a b c x y");
    // Both files are renamed, and nothing is in their place yet.
    fs::rename(&watched.source, watched.archive(2)).unwrap();
    append(&watched.archive(1), &of("one", "d"));
    append(&watched.archive(2), &of("two", "z"));
    round("a b c d x y z");
    round("a b c d x y z");
    // A session that no round has imported into the Run is not one of them.
    append(&watched.archive(1), &of("three", "n"));
    fs::write(&watched.source, of("four", "e")).unwrap();
    round("a b c d e x y z");

    // The file of one session cannot be imported. Each round imports the others,
    // and the reason is given once per run of the watcher.
    let content = json!({"gen_ai.input.messages": "private"});
    append(
        &watched.archive(1),
        &named("one", Watched::span("p", "chat", "chat", content)),
    );
    append(&watched.source, &of("four", "f"));
    let warnings = watched.warnings();
    assert_eq!(
        warnings.matches("(rotated_file_refused)").count(),
        1,
        "{warnings}"
    );
    assert_eq!(watched.requests().join(" "), "a b c d e f x y z");
}

/// A copy from before the rename has less than a round has read of the renamed
/// file. While that is away, the copy does not take its place, also if the file
/// got a line after that which no import takes.
#[test]
fn copilot_watcher_does_not_go_back_to_a_shorter_copy_of_a_renamed_file() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let done = |trace: &str| [chat(trace), agent(trace)].concat();
    let content = json!({"gen_ai.input.messages": "private"});
    let content = Watched::span("p", "chat", "chat", content);
    let refused: [(&str, &[u8]); 4] = [
        ("nothing", b""),
        ("content", content.as_bytes()),
        ("json", b"{]\n"),
        ("text", b"{\"a\":\"\xc3\"}\n"),
    ];
    let add = |path: &Path, line: &[u8]| {
        let held = fs::read(path).unwrap();
        fs::write(path, [&held, line].concat()).unwrap();
    };
    // Whether the request was read before the rename or after it.
    for (is_before, (name, refused)) in [true, false]
        .map(|it| refused.map(|line| (it, line)))
        .concat()
    {
        let name = format!("{name}-{is_before}");
        let watched = Watched::new(&format!("watch-renamed-backup-{name}"));
        fs::write(&watched.source, done("a")).unwrap();
        watched.poll();
        let backup = watched.source.with_file_name("otel.backup.jsonl");
        fs::copy(&watched.source, backup).unwrap();
        let whole = [done("a"), chat("b")].concat();
        if is_before {
            append(&watched.source, &chat("b"));
            watched.poll();
            add(&watched.source, refused);
            watched.rotate(watched.archive(1), &done("z"));
        } else {
            watched.rotate(watched.archive(1), &done("z"));
            append(&watched.archive(1), &chat("b"));
            assert_eq!(watched.warnings(), "", "{name}");
            assert_eq!(watched.kept().0, [done("a").len() as u64], "{name}");
            add(&watched.archive(1), refused);
        }
        // It can only be read up to there again when it is corrected.
        for _ in 0..2 {
            let warnings = watched.warnings();
            let is_refused = warnings.contains("(rotated_file_refused)");
            assert_eq!(is_refused, !refused.is_empty(), "{name}: {warnings}");
        }

        fs::rename(watched.archive(1), watched.hidden(1)).unwrap();
        for _ in 0..2 {
            let warnings = watched.warnings();
            let waits = warnings.contains("(rotated_file_ambiguous)");
            assert!(waits, "{name}: {warnings}");
            assert_eq!(watched.requests().join(" "), "a z", "{name}");
            // The archive and the current file.
            assert_eq!(watched.kept().0.len(), 2, "{name}");
        }
        fs::write(watched.hidden(1), whole).unwrap();
        watched.restore(1);
        append(&watched.archive(1), &agent("b"));
        for _ in 0..2 {
            assert_eq!(watched.warnings(), "", "{name}");
            assert_eq!(watched.requests().join(" "), "a b z", "{name}");
            assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
        }
    }
}

/// What a round has read of a renamed file can have to be corrected as well: a
/// session does not mind the lines of others until it has new ones of its own.
#[test]
fn copilot_watcher_reads_a_renamed_file_that_was_corrected_to_less() {
    let of = |session: &str, trace: &str| {
        let text = [Watched::chat(trace), Watched::agent(trace)].concat();
        text.replace(Watched::SESSION, session)
    };
    let content = json!({"gen_ai.input.messages": "private".repeat(500)});
    let content = Watched::span("p", "chat", "chat", content).replace(Watched::SESSION, "two");
    let watched = Watched::new("watch-renamed-corrected");
    let round = |code: &str| {
        let out = watched.hook("one");
        assert!(out.status.success(), "{out:?}");
        let warnings = String::from_utf8(out.stderr).unwrap();
        assert!(warnings.contains(code) && code.is_empty() == warnings.is_empty());
    };
    fs::write(&watched.source, of("one", "a")).unwrap();
    round("");
    fs::rename(&watched.source, watched.archive(1)).unwrap();
    append(&watched.archive(1), &content);
    round("");
    append(&watched.archive(1), &of("one", "b"));
    round("(rotated_file_refused)");
    fs::write(watched.archive(1), of("one", "a") + &of("one", "b")).unwrap();
    round("");
    assert_eq!(watched.requests().join(" "), "a b");
}

/// A session with nothing to import yet does not mind a wrong line of another
/// one either. Of what it has read, the corrected file then has the part before
/// that line, which a copy from before does not have.
#[test]
fn copilot_watcher_waits_for_the_sound_part_of_a_renamed_file() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let content = json!({"gen_ai.input.messages": "private".repeat(500)});
    let content = Watched::span("p", "chat", "chat", content).replace(Watched::SESSION, "two");
    let watched = Watched::new("watch-renamed-sound-part");
    let round = |code: &str| {
        let out = watched.hook(Watched::SESSION);
        assert!(out.status.success(), "{out:?}");
        let warnings = String::from_utf8(out.stderr).unwrap();
        assert!(warnings.contains(code), "{code}: {warnings}");
        assert_eq!(code.is_empty(), warnings.is_empty(), "{warnings}");
    };
    fs::write(&watched.source, "{}\n").unwrap();
    let backup = watched.source.with_file_name("otel.backup.jsonl");
    fs::copy(&watched.source, backup).unwrap();
    append(&watched.source, &(chat("b") + &content));
    round("");
    fs::rename(&watched.source, watched.archive(1)).unwrap();
    fs::write(&watched.source, chat("z") + &agent("z")).unwrap();
    for _ in 0..2 {
        round("(rotated_file_refused)");
    }
    fs::rename(watched.archive(1), watched.hidden(1)).unwrap();
    for _ in 0..2 {
        round("(rotated_file_ambiguous)");
    }
    fs::write(
        watched.archive(1),
        ["{}\n", &chat("b"), &agent("b")].concat(),
    )
    .unwrap();
    for _ in 0..2 {
        round("");
        assert_eq!(watched.requests().join(" "), "b z");
        assert_eq!(watched.kept().0, Vec::<u64>::new());
    }
}

/// The same line can be corrected before a round finds it in the renamed file.
/// What the session had read of the file is no measure for its length then, also
/// not for a session that has not read it.
#[test]
fn copilot_watcher_reads_a_file_that_was_corrected_right_after_its_rename() {
    let content = json!({"gen_ai.input.messages": "private".repeat(500)});
    let content = Watched::span("p", "chat", "chat", content).replace(Watched::SESSION, "two");
    let watched = Watched::new("watch-renamed-corrected-first");
    let sound = Watched::chat("b") + &Watched::done("three", "c");
    fs::write(&watched.source, sound.clone() + &content).unwrap();
    let round = |session: &str, requests: &str| {
        let out = watched.hook(session);
        assert!(out.status.success(), "{session}: {out:?}");
        assert_eq!(String::from_utf8_lossy(&out.stderr), "", "{session}");
        assert_eq!(watched.requests().join(" "), requests, "{session}");
    };
    round(Watched::SESSION, "");
    fs::rename(&watched.source, watched.archive(1)).unwrap();
    let sound = sound + &Watched::agent("b");
    fs::write(watched.archive(1), &sound).unwrap();
    round(Watched::SESSION, "b");
    round("three", "b c");

    // The line can come after the rename as well.
    append(&watched.archive(1), &content);
    round("three", "b c");
    fs::write(watched.archive(1), sound + &Watched::done("three", "d")).unwrap();
    round("three", "b c d");

    // Or it takes the place of lines that were read.
    let (first, last) = (Watched::chat("b"), Watched::done("three", "e"));
    fs::write(
        watched.archive(1),
        [&first, &content, &last].map(String::as_str).concat(),
    )
    .unwrap();
    let out = watched.hook("three");
    let warnings = String::from_utf8_lossy(&out.stderr);
    assert!(warnings.contains("(rotated_file_refused)"), "{warnings}");
    fs::write(watched.archive(1), first + &last).unwrap();
    round("three", "b c d e");
}

/// A process can end in the middle of a line. The file does not change after
/// that, so no round reads it again.
#[test]
fn copilot_watcher_does_not_read_an_unchanged_renamed_file_again() {
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    let line = done("b");
    // Whether the session goes on in the new file, or another one is there, and
    // whether a request waits for its root, which is the unfinished line.
    let root = line.len() - 40;
    for (session, at) in [(Watched::SESSION, 40), ("two", 40), ("two", root)] {
        let (start, end) = line.split_at(at);
        let watched = Watched::new(&format!("watch-renamed-unchanged-{session}-{at}"));
        fs::write(&watched.source, done("a")).unwrap();
        watched.poll();
        append(&watched.source, start);
        fs::rename(&watched.source, watched.archive(1)).unwrap();
        fs::write(
            &watched.source,
            done("z").replace(Watched::SESSION, session),
        )
        .unwrap();
        watched.poll();

        // The state holds the length of the file, not only of its whole lines.
        let whole = fs::read(watched.archive(1)).unwrap();
        let state = fs::read_to_string(watched.state_file()).unwrap();
        let state: Value = serde_json::from_str(&state).unwrap();
        let seen = &state["archives"][watched.anchor()][0];
        let lengths = [&seen["copies"][0][0], &seen["searched"][0][0]];
        assert!(lengths.contains(&&json!(whole.len())), "{session}: {state}");

        // A round that reads the file finds that no import takes it.
        let modified = fs::metadata(watched.archive(1))
            .unwrap()
            .modified()
            .unwrap();
        let first = whole.iter().position(|byte| *byte == b'\n').unwrap() + 1;
        let other = [
            &whole[..first],
            &b"]".repeat(whole.len() - first - 1),
            b"\n",
        ]
        .concat();
        let replace = |bytes: &[u8]| {
            fs::write(watched.archive(1), bytes).unwrap();
            let file = fs::File::options().write(true).open(watched.archive(1));
            file.unwrap().set_modified(modified).unwrap();
        };
        replace(&other);
        for _ in 0..2 {
            assert_eq!(watched.warnings(), "", "{session}");
        }
        replace(&whole);
        assert_eq!(watched.requests().join(" "), "a z");
        append(&watched.archive(1), end);
        for _ in 0..2 {
            assert_eq!(watched.warnings(), "", "{session}");
            assert_eq!(watched.requests().join(" "), "a b z", "{session}");
        }
    }
}

/// A file that comes back as it was can complete what a session waits for, also
/// when the current file is of another session.
#[test]
fn copilot_watcher_goes_on_with_a_session_when_its_file_is_back() {
    let named = |text: String| text.replace(Watched::SESSION, "one");
    // The request is in the first file, and its root in the second one.
    let watched = Watched::new("watch-back-request");
    fs::write(&watched.source, named(Watched::chat("a"))).unwrap();
    watched.poll();
    watched.rotate(watched.archive(1), &Watched::done("one", "p"));
    fs::rename(watched.archive(1), watched.hidden(1)).unwrap();
    append(&watched.source, &named(Watched::agent("a")));
    watched.poll();
    watched.rotate(watched.archive(2), &Watched::done("two", "x"));
    // Only the session of the current file reports that it waits. Nothing has
    // changed for the other one.
    let warnings = watched.warnings();
    let waits = warnings.matches("(pending_recovery_unavailable)").count();
    assert_eq!(waits, 1, "{warnings}");
    assert_eq!(watched.requests().join(" "), "p x");
    watched.restore(1);
    for _ in 0..2 {
        assert_eq!(watched.warnings(), "");
        assert_eq!(watched.requests().join(" "), "a p x");
    }
}

/// The files that a session needs together can come back one after the other,
/// each as it was. None of them is enough for a round of the session.
#[test]
fn copilot_watcher_goes_on_with_a_session_when_its_last_file_is_back() {
    // The files that are away after each round.
    let orders: [&[&[usize]]; 5] = [
        &[&[]],
        &[&[1, 2], &[2], &[]],
        &[&[1, 2], &[1], &[]],
        &[&[2], &[]],
        &[&[1, 2], &[2], &[1], &[1, 2], &[2], &[]],
    ];
    for (number, order) in orders.into_iter().enumerate() {
        let watched = Watched::with_waiting_tool(&format!("watch-back-in-turn-{number}"));
        for away in order {
            assert_eq!(watched.links(), [], "{order:?}: {away:?}");
            watched.hide(away);
            watched.poll();
        }
        for _ in 0..2 {
            assert_eq!(watched.links(), [("tool-t".to_owned(), None)], "{order:?}");
            assert_eq!(watched.requests().join(" "), "k p x", "{order:?}");
            assert_eq!(watched.warnings(), "", "{order:?}");
        }
    }
}

/// While a session waits, no round searches the same files for it again, and it
/// has no round of its own when a file was only away for a while.
#[test]
fn copilot_watcher_does_not_search_unchanged_files_for_a_session_again() {
    let watched = Watched::with_waiting_tool("watch-back-searched");
    // Each session that has a round says that it waits.
    let waiting = || {
        let warnings = watched.warnings();
        warnings.matches("(pending_recovery_unavailable)").count()
    };
    for away in [&[1][..], &[1, 2], &[1]] {
        watched.hide(away);
        assert_eq!(waiting(), 1, "the session of the current file: {away:?}");
    }

    // The first file does not name the session, and the second one is away.
    watched.hide(&[2]);
    assert_eq!(waiting(), 0);
    let file = watched.archive(1);
    let modified = fs::metadata(&file).unwrap().modified().unwrap();
    let whole = fs::read_to_string(&file).unwrap();
    let (first, second) = whole.split_once('\n').unwrap();
    let named = second.trim_end().replace("three", "one");
    let named = format!("{first}\n{named:0$}\n", second.len() - 1);
    assert_eq!(named.len(), whole.len());
    let replace = |text: &str| {
        fs::write(&file, text).unwrap();
        let file = fs::File::options().write(true).open(&file).unwrap();
        file.set_modified(modified).unwrap();
    };
    // A search would find the session now.
    replace(&named);
    for _ in 0..2 {
        assert_eq!(waiting(), 0);
    }
    replace(&whole);
    watched.hide(&[]);
    assert_eq!(watched.warnings(), "");
    assert_eq!(watched.links(), [("tool-t".to_owned(), None)]);
}

/// The renamed file of a session can become unusable while the current file is of
/// another one. The next round of the session does not take the file as read.
#[test]
fn copilot_watcher_does_not_skip_an_unusable_renamed_file_of_another_session() {
    let of = |session: &str, trace: &str| {
        let text = [Watched::chat(trace), Watched::agent(trace)].concat();
        text.replace(Watched::SESSION, session)
    };
    for (name, unusable) in [("json", &b"{]\n"[..]), ("text", b"{\"a\":\"\xc3\"}\n")] {
        let watched = Watched::new(&format!("watch-renamed-unusable-{name}"));
        let hook = |session: &str| {
            let out = watched.hook(session);
            assert!(out.status.success(), "{session}: {out:?}");
            String::from_utf8(out.stderr).unwrap()
        };
        fs::write(&watched.source, of("one", "a")).unwrap();
        watched.poll();
        fs::rename(&watched.source, watched.archive(1)).unwrap();
        fs::write(&watched.source, of("two", "x")).unwrap();
        // Each session has had a round after the rename.
        assert_eq!([hook("one"), hook("two")], ["", ""]);

        let text = [
            of("one", "a").as_bytes(),
            unusable,
            of("one", "b").as_bytes(),
        ]
        .concat();
        fs::write(watched.archive(1), text).unwrap();
        // The session of the current file has read the renamed one as well.
        let refused = |warnings: String| warnings.matches("(rotated_file_refused)").count();
        for round in [
            watched.warnings(),
            watched.warnings(),
            hook("one"),
            watched.warnings(),
        ] {
            assert_eq!(refused(round), 1, "{name}");
        }
        assert_eq!(watched.requests().join(" "), "a x");

        fs::write(watched.archive(1), of("one", "a") + &of("one", "b")).unwrap();
        for _ in 0..2 {
            assert_eq!(watched.warnings(), "", "{name}");
            assert_eq!(watched.requests().join(" "), "a b x");
        }
    }
}

/// The state belongs to the file that a link names, also while that is missing.
#[cfg(unix)]
#[test]
fn copilot_watcher_follows_a_link_to_a_renamed_file() {
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    let mut watched = Watched::new("watch-renamed-link");
    let file = watched.source.clone();
    fs::write(&file, done("a")).unwrap();
    let (link, second) = (watched.root.join("link"), watched.root.join("second"));
    std::os::unix::fs::symlink("otel/otel.jsonl", &second).unwrap();
    std::os::unix::fs::symlink(&second, &link).unwrap();
    watched.source = link;
    watched.poll();
    let archive = file.with_file_name("otel.1.jsonl");
    fs::rename(&file, &archive).unwrap();
    append(&archive, &done("b"));
    for _ in 0..2 {
        assert_eq!(watched.warnings(), "");
        assert_eq!(watched.requests().join(" "), "a b");
    }
}

/// Between the rename and the next process there is no file. Only a file that
/// no round has read is an error.
#[test]
fn copilot_watcher_waits_for_the_next_file_after_a_rename() {
    use std::process::{Command, Stdio};
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    let watched = Watched::new("watch-renamed-live");
    let once = watched.run(&["copilot", "watch", "--once"]);
    assert_eq!(once.status.code(), Some(1), "{once:?}");

    fs::write(&watched.source, done("a")).unwrap();
    let mut live = Command::new(env!("CARGO_BIN_EXE_art"))
        .current_dir(&watched.root)
        .env("ART_CONFIG", watched.root.join("config.json"))
        .args(["--json", "--data-repo", "data", "--repo", "demo"])
        .args(["copilot", "watch", "--interval-ms", "20"])
        .args(["--run", Watched::RUN, "--year-month", "2026-12", "--file"])
        .arg(&watched.source)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut reaches = |requests: &str| {
        for _ in 0..500 {
            if watched.requests().join(" ") == requests {
                return true;
            }
            if live.try_wait().unwrap().is_some() {
                return false;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        false
    };
    let steps: [(&str, &dyn Fn()); 5] = [
        ("a", &|| {}),
        ("a b", &|| {
            fs::rename(&watched.source, watched.archive(1)).unwrap();
            append(&watched.archive(1), &done("b"));
        }),
        // The first lines of a process name no session.
        ("a b c", &|| {
            fs::write(&watched.source, "{}\n").unwrap();
            append(&watched.archive(1), &done("c"));
        }),
        ("a b c d", &|| append(&watched.source, &done("d"))),
        // Copied and emptied in place.
        ("a b c d e", &|| {
            fs::copy(&watched.source, watched.archive(2)).unwrap();
            fs::write(&watched.source, "").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(100));
            append(&watched.source, &done("e"));
        }),
    ];
    let failed = steps.iter().find(|(requests, step)| {
        step();
        !reaches(requests)
    });
    let failed = failed.map(|(requests, _)| *requests);
    let _ = live.kill();
    let out = live.wait_with_output().unwrap();
    assert_eq!(failed, None, "{out:?}");
}

/// The state of an earlier version does not say how far its rounds had read.
#[test]
fn copilot_watcher_reads_the_end_of_a_file_with_the_state_of_an_earlier_version() {
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    let watched = Watched::new("watch-added-old-state");
    fs::write(&watched.source, done("a")).unwrap();
    watched.poll();
    let mut state: Value =
        serde_json::from_str(&fs::read_to_string(watched.state_file()).unwrap()).unwrap();
    state.as_object_mut().unwrap().remove("read");
    fs::write(watched.state_file(), format!("{state}\n")).unwrap();

    watched.grow(&done("b"));
    watched.rotate(watched.archive(1), &done("c"));
    assert_eq!(watched.requests().join(" "), "a b c");
    assert_eq!(watched.kept().0, Vec::<u64>::new());
}

/// Files can be deleted instead of moved. Nobody knows what was added to them,
/// so the watcher waits for the last ones, and an old one is given up.
#[test]
fn copilot_watcher_state_does_not_grow_when_finished_files_are_lost() {
    let done = |trace: &str| [Watched::chat(trace), Watched::agent(trace)].concat();
    let watched = Watched::new("watch-added-lost");
    fs::write(&watched.source, done("1")).unwrap();
    watched.poll();
    let mut rounds = Vec::new();
    for number in 2..=12 {
        let text = Watched::started_now(&done(&number.to_string()));
        fs::write(&watched.source, text).unwrap();
        let out = watched.run(&["copilot", "watch", "--once"]);
        assert!(out.status.success(), "{out:?}");
        let warnings = String::from_utf8_lossy(&out.stderr);
        let given_up = warnings.contains("(pending_recovery_given_up)");
        rounds.push((watched.kept().0.len(), given_up));
    }
    assert_eq!(watched.published().0, 12);
    // At most eight lost files, and the current one.
    let expected: Vec<_> = (0..11).map(|lost| (2 + lost.min(7), lost > 7)).collect();
    assert_eq!(rounds, expected);
}

/// The wait ends when no unread archive is left that could hold the request.
#[test]
fn copilot_watcher_publishes_a_tool_whose_request_is_in_no_file() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::linked_tool);
    let watched = Watched::new("watch-tool-link-lost");
    fs::write(&watched.source, chat("x")).unwrap();
    watched.poll();

    let hidden = watched.source.with_file_name("hidden.jsonl");
    fs::rename(&watched.source, &hidden).unwrap();
    let second = [tool("a", &["span_id"]), agent("a"), chat("b"), agent("b")];
    fs::write(&watched.source, second.concat()).unwrap();
    watched.poll();
    assert_eq!(watched.published(), (1, 0));

    fs::rename(&hidden, watched.archive(1)).unwrap();
    for _ in 0..2 {
        watched.poll();
        assert_eq!(watched.published(), (1, 1));
        assert_eq!(watched.links(), [("tool-a".to_owned(), None)]);
    }
}

/// An archive can be lost. An explicit import knows of no missing file and
/// publishes the tool that the watcher holds for it. The tool stays as it is
/// when the archive comes back after all.
#[test]
fn copilot_watcher_goes_on_after_an_explicit_import_of_a_held_tool() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::linked_tool);
    let watched = Watched::new("watch-tool-link-gone");
    fs::write(&watched.source, chat("a")).unwrap();
    watched.poll();

    let hidden = watched.source.with_file_name("hidden.jsonl");
    fs::rename(&watched.source, &hidden).unwrap();
    let second = [tool("a", &["span_id"]), agent("a"), chat("b"), agent("b")];
    fs::write(&watched.source, second.concat()).unwrap();
    watched.poll();
    assert_eq!(watched.published(), (1, 0));

    watched.import(&["ingest", "copilot-otel"]);
    watched.poll();
    assert_eq!(watched.published(), (1, 1));
    assert_eq!(watched.links(), [("tool-a".to_owned(), None)]);

    fs::rename(&hidden, watched.archive(1)).unwrap();
    for _ in 0..2 {
        watched.poll();
        assert_eq!(watched.published(), (2, 1));
        assert_eq!(watched.links(), [("tool-a".to_owned(), None)]);
        assert_eq!(watched.kept().0, Vec::<u64>::new());
    }
}

/// A file can be rotated between a request and the tool it issued. Its archive
/// is not read again once the request is imported, while the current file is
/// read whole in every round.
#[test]
fn copilot_watcher_keeps_the_request_of_a_tool_after_its_archive_is_done() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::linked_tool);
    let links = [("tool-a".to_owned(), Some("model-a".to_owned()))];
    let attributes: [&[&str]; 3] = [&["span_id"], &["response_id"], &["span_id", "response_id"]];
    for by in attributes {
        let watched = Watched::new(&format!("watch-tool-link-done-{}", by.join("-")));
        fs::write(&watched.source, chat("a")).unwrap();
        watched.poll();

        fs::rename(&watched.source, watched.archive(1)).unwrap();
        let second = [tool("a", by), agent("a"), chat("b"), agent("b")].concat();
        fs::write(&watched.source, &second).unwrap();
        for _ in 0..2 {
            watched.poll();
            assert_eq!(watched.published(), (2, 1), "{by:?}");
            assert_eq!(watched.links(), links, "{by:?}");
        }
        // The archive is not needed any more, nor is the private state.
        fs::remove_file(watched.archive(1)).unwrap();
        fs::remove_dir_all(watched.root.join("data/.art/copilot-watch")).unwrap();
        watched.poll();
        assert_eq!(watched.links(), links, "{by:?}");
        assert_eq!(watched.kept(), (Vec::new(), second.len() as u64), "{by:?}");
    }
}

/// The request a tool names can be in the Run already when the tool is first
/// read, and its file is gone. The Run holds the link then, not another
/// request that happens to finish.
#[test]
fn copilot_watcher_links_a_tool_first_read_after_its_request_was_imported() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::linked_tool);
    let links = [("tool-a".to_owned(), Some("model-a".to_owned()))];
    let other = [chat("b"), agent("b")].concat();
    let cases: [(&[&str], String, usize); 4] = [
        // The tool is exported after the root of its invocation.
        (&["span_id"], String::new(), 1),
        (&["response_id"], other.clone(), 2),
        // The new file holds the root as well.
        (&["response_id"], agent("a"), 1),
        (&["span_id", "response_id"], [agent("a"), other].concat(), 2),
    ];
    for (index, (by, rest, requests)) in cases.iter().enumerate() {
        let name = format!("watch-tool-link-late-{index}");
        let watched = Watched::new(&name);
        watched.publish(&[[chat("a"), agent("a")].concat()]);
        fs::write(&watched.source, [tool("a", by), rest.clone()].concat()).unwrap();
        for _ in 0..2 {
            watched.poll();
            assert_eq!(watched.published(), (*requests, 1), "{name}");
            assert_eq!(watched.links(), links, "{name}");
            assert_eq!(watched.kept().0, Vec::<u64>::new(), "{name}");
        }
    }
}

/// A session that the Run holds already takes a tool without a request beside
/// it, whether the tool names none or one that is in no file.
#[test]
fn a_copilot_tool_of_a_published_session_needs_no_request_beside_it() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    for command in [
        &["copilot", "watch", "--once"][..],
        &["ingest", "copilot-otel"],
    ] {
        let watched = Watched::new(&format!("watch-tool-alone-{}", command[0]));
        watched.publish(&[[chat("a"), agent("a")].concat()]);
        let lost = Watched::linked_tool("b", &["span_id"]);
        fs::write(
            &watched.source,
            [Watched::tool("b"), lost, agent("b")].concat(),
        )
        .unwrap();
        for _ in 0..2 {
            watched.import(command);
            assert_eq!(watched.published(), (1, 2), "{command:?}");
            let links = [("powershell".to_owned(), None), ("tool-b".to_owned(), None)];
            assert_eq!(watched.links(), links, "{command:?}");
        }
    }
}

/// A request that is in the file and has not ended will have a record. The
/// tool that names it waits, whatever else has finished.
#[test]
fn a_copilot_tool_waits_for_a_request_of_its_file_that_has_not_ended() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::linked_tool);
    let running = chat("a").replace(r#""endTime":[101,0],"#, "");
    assert_ne!(running, chat("a"));
    for by in [&["span_id"][..], &["response_id"]] {
        let watched = Watched::new(&format!("watch-tool-link-running-{}", by.join("-")));
        let waiting = [agent("a"), running.clone(), tool("a", by)].concat();
        let waiting = [waiting, chat("b"), agent("b")].concat();
        fs::write(&watched.source, &waiting).unwrap();
        watched.import(&["ingest", "copilot-otel"]);
        assert_eq!(watched.published(), (1, 0), "{by:?}");
        watched.poll();
        assert_eq!(watched.published(), (1, 0), "{by:?}");
        assert_eq!(watched.kept(), (vec![0], 0), "{by:?}");

        fs::write(&watched.source, [waiting, chat("a")].concat()).unwrap();
        for _ in 0..2 {
            watched.poll();
            assert_eq!(watched.published(), (2, 1), "{by:?}");
            let link = ("tool-a".to_owned(), Some("model-a".to_owned()));
            assert_eq!(watched.links(), [link], "{by:?}");
        }
    }
}

/// The two attributes of a tool must name one request, also when the Run and
/// not the file shows that they do not.
#[test]
fn copilot_watcher_refuses_a_tool_whose_attributes_name_two_published_requests() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let requests = [chat("a"), agent("a"), chat("c"), agent("c")].concat();
    let linked = Watched::linked_tool("a", &["span_id", "response_id"]);
    let torn = Watched::tool_naming("a", Some("a"), Some("c"));
    let alone = [linked.clone(), agent("a"), chat("b"), agent("b")].concat();
    let published = [
        // The tool is new, or published with its request, or without one.
        vec![requests.clone()],
        vec![[requests.clone(), linked].concat()],
        vec![alone, requests],
    ];
    for (index, published) in published.iter().enumerate() {
        let watched = Watched::new(&format!("watch-tool-link-torn-{index}"));
        watched.publish(published);
        fs::write(&watched.source, [torn.clone(), agent("a")].concat()).unwrap();
        watched.refuse("copilot_tool_request_conflict");
    }
}

/// A span ID is unique only within its trace. A tool that names a span means
/// the one of its own trace, wherever the request is, and never a request of
/// another trace whose span has the same ID.
#[test]
fn a_copilot_tool_names_a_span_of_its_own_trace() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let ended = r#""endTime":[101,0],"#;
    // The request of trace `b` has the span ID of the request of trace `a`.
    let twin = chat("b").replace(r#""spanId":"chat-b""#, r#""spanId":"chat-a""#);
    assert_ne!(twin, chat("b"));
    let tool_a = Watched::tool_naming("a", Some("a"), None);
    let tool_b = Watched::tool_naming("b", Some("a"), None);
    let roots = [agent("a"), agent("b")].concat();
    let earlier = [chat("x"), agent("x")].concat();
    let requests = [chat("x"), chat("a"), agent("x"), agent("a")].concat();
    let link = |tool: &str, model: Option<&str>| (tool.to_owned(), model.map(str::to_owned));
    let (own_a, own_b) = (
        link("tool-a", Some("model-a")),
        link("tool-b", Some("model-b")),
    );
    let cases = [
        // Both requests are in the file, in either order.
        (
            &earlier,
            [chat("a"), twin.clone(), tool_a.clone(), tool_b.clone()].concat(),
            vec![own_a.clone(), own_b.clone()],
        ),
        (
            &earlier,
            [twin.clone(), chat("a"), tool_a.clone(), tool_b.clone()].concat(),
            vec![own_a.clone(), own_b.clone()],
        ),
        // The request of the tool is in the Run, its twin in the file.
        (
            &requests,
            [twin.clone(), tool_a.clone(), tool_b.clone()].concat(),
            vec![own_a.clone(), own_b],
        ),
        // The request is in no file, and its twin is no substitute.
        (
            &earlier,
            [twin.clone(), tool_a.clone()].concat(),
            vec![link("tool-a", None)],
        ),
        // The tool waits for its own request, not for the twin.
        (
            &earlier,
            [chat("a").replace(ended, ""), twin.clone(), tool_a.clone()].concat(),
            Vec::new(),
        ),
        (
            &earlier,
            [chat("a"), twin.replace(ended, ""), tool_a].concat(),
            vec![own_a],
        ),
    ];
    for (index, (published, file, links)) in cases.iter().enumerate() {
        let watched = Watched::new(&format!("watch-tool-link-twin-{index}"));
        watched.publish(std::slice::from_ref(*published));
        fs::write(&watched.source, [file, &roots].map(String::as_str).concat()).unwrap();
        for _ in 0..2 {
            watched.poll();
            assert_eq!(watched.links(), *links, "{index}");
        }
    }
}

/// One attribute of a tool can be found while the other may still lead to an
/// archive that cannot be read. Only the tool waits.
#[test]
fn copilot_watcher_holds_a_tool_until_both_of_its_attributes_are_settled() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let torn = [("a", "c"), ("c", "a")];
    for (index, (span, response)) in torn.into_iter().enumerate() {
        // The span is looked up in the trace of the tool.
        let tool = Watched::tool_naming(span, Some(span), Some(response));
        for (archived, conflict) in [("c", true), ("x", false)] {
            let watched = Watched::new(&format!("watch-tool-link-half-{index}-{archived}"));
            fs::write(&watched.source, chat(archived)).unwrap();
            watched.poll();
            let hidden = watched.source.with_file_name("hidden.jsonl");
            fs::rename(&watched.source, &hidden).unwrap();
            let second = [
                chat("a"),
                agent("a"),
                tool.clone(),
                agent("c"),
                chat("b"),
                agent("b"),
            ];
            fs::write(&watched.source, second.concat()).unwrap();
            for _ in 0..2 {
                watched.poll();
                assert_eq!(watched.published(), (2, 0), "{index} {archived}");
            }

            fs::rename(&hidden, watched.archive(1)).unwrap();
            if conflict {
                watched.refuse("copilot_tool_request_conflict");
            } else {
                watched.poll();
                let link = (format!("tool-{span}"), Some("model-a".to_owned()));
                assert_eq!(watched.links(), [link], "{index} {archived}");
            }
        }
    }
}

/// A call that was published without its request stays as it is, wherever the
/// request turns up later, and the file that holds it can still be read again.
/// Any other change of the call is refused.
#[test]
fn copilot_watcher_leaves_a_tool_that_was_published_without_its_request() {
    let (agent, chat, tool) = (Watched::agent, Watched::chat, Watched::linked_tool);
    let unlinked = [("tool-a".to_owned(), None)];
    let running = chat("a").replace(r#""endTime":[101,0],"#, "");
    let attributes: [&[&str]; 3] = [&["span_id"], &["response_id"], &["span_id", "response_id"]];
    for by in attributes {
        let watched = Watched::new(&format!("watch-unlinked-{}", by.join("-")));
        let file = [tool("a", by), agent("a"), chat("b"), agent("b")].concat();
        watched.publish(std::slice::from_ref(&file));

        // The request follows in the same file, first while it runs.
        for (rest, requests) in [(&running, 1), (&chat("a"), 2)] {
            fs::write(&watched.source, [file.clone(), rest.clone()].concat()).unwrap();
            for _ in 0..2 {
                watched.poll();
                assert_eq!(watched.published(), (requests, 1), "{by:?}");
                assert_eq!(watched.links(), unlinked, "{by:?}");
            }
        }
        // The request is in the Run and no longer in the file.
        fs::write(&watched.source, &file).unwrap();
        watched.poll();
        assert_eq!(watched.published(), (2, 1), "{by:?}");
        assert_eq!(watched.links(), unlinked, "{by:?}");

        let changed = file.replace(r#""process.exit.code":0"#, r#""process.exit.code":1"#);
        assert_ne!(changed, file);
        for rest in [String::new(), chat("a")] {
            fs::write(&watched.source, [changed.clone(), rest].concat()).unwrap();
            watched.refuse("conflicting_record");
        }
    }
}

/// Records of a session that an early build registered with response IDs as
/// its keys. ART reads them and adds nothing to them.
const RETIRED_KEY: &str = include_str!("../fixtures/copilot-retired-key/run.jsonl");

#[test]
fn a_copilot_session_with_the_retired_key_scheme_takes_no_import() {
    let (agent, chat) = (Watched::agent, Watched::chat);
    let own = Watched::linked_tool("a", &["span_id", "response_id"]);
    // Another span of the published response, which the retired scheme takes
    // for the same request.
    let again = chat("a").replace(r#""spanId":"chat-a""#, r#""spanId":"chat-again""#);
    assert_ne!(again, chat("a"));
    let files = [
        // The published records again, a request more, and only a tool.
        [chat("a"), own.clone(), agent("a")].concat(),
        [chat("b"), agent("b")].concat(),
        [own.clone(), agent("a")].concat(),
        [again, own, agent("a")].concat(),
    ];
    let other_run = "run_01kbg8m2q4r6t8v9x0z2b4e0a2";
    for (index, file) in files.iter().enumerate() {
        for holder in [Watched::RUN, other_run] {
            let watched = Watched::new(&format!("watch-retired-key-{index}-{holder}"));
            let records = watched.run_file().with_file_name(format!("{holder}.jsonl"));
            let before = RETIRED_KEY.replace(Watched::RUN, holder);
            fs::create_dir_all(records.parent().unwrap()).unwrap();
            fs::write(&records, &before).unwrap();
            fs::write(&watched.source, file).unwrap();
            // A tool of a session that this Run does not hold waits.
            let waits = index == 2 && holder == other_run;
            for command in [
                &["copilot", "watch", "--once"][..],
                &["ingest", "copilot-otel"],
            ] {
                let out = watched.run(command);
                let error = String::from_utf8_lossy(&out.stderr);
                if !waits {
                    assert_eq!(out.status.code(), Some(2), "{index} {holder}: {out:?}");
                    assert!(error.contains("copilot_retired_key_scheme"), "{error}");
                }
                assert_eq!(fs::read_to_string(&records).unwrap(), before);
                assert_eq!(watched.run_file().exists(), holder == Watched::RUN);
            }
        }
    }
}

#[test]
fn records_with_the_retired_copilot_key_scheme_stay_readable() {
    let watched = Watched::new("watch-retired-key-read");
    fs::create_dir_all(watched.run_file().parent().unwrap()).unwrap();
    fs::write(watched.run_file(), RETIRED_KEY).unwrap();

    // The refusal says how to go on, in both languages.
    fs::write(
        &watched.source,
        [Watched::chat("b"), Watched::agent("b")].concat(),
    )
    .unwrap();
    for (lang, hint) in [
        ("en", "a new Copilot session"),
        ("zh-CN", "新的 Copilot 会话"),
    ] {
        let source = watched.source.to_str().unwrap();
        let args = [
            "--lang",
            lang,
            "--data-repo",
            "data",
            "--repo",
            "demo",
            "ingest",
            "copilot-otel",
            "--file",
            source,
            "--run",
            Watched::RUN,
            "--year-month",
            "2026-12",
        ];
        let out = run_art(&watched.root, &watched.root.join("config.json"), &args);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains(hint), "{error}");
        assert_eq!(
            error.matches("copilot_retired_key_scheme").count(),
            1,
            "{error}"
        );
    }

    let global = ["--data-repo", "data", "--repo", "demo"];
    let validated = json_at(&watched.root, &[&global[..], &["validate"]].concat());
    assert_eq!(
        validated["events_checked"],
        RETIRED_KEY.lines().count(),
        "{validated}"
    );
    let summary = json_at(
        &watched.root,
        &[&global[..], &["report", "summary"]].concat(),
    );
    assert_eq!(summary["total_requests"], 1, "{summary}");
    assert_eq!(
        watched.links(),
        [("tool-a".to_owned(), Some("model-a".to_owned()))]
    );
}
