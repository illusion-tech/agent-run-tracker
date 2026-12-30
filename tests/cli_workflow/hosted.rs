//! #188. Use only synthetic launch references and native files.
use super::{MONTH, Workspace, success, work_item};
use crate::registry::workflow;
use serde_json::{Value, json};
use std::{fs, process::Output};

#[path = "hosted_backfill.rs"]
mod backfill;
#[path = "hosted_child.rs"]
mod child;
#[path = "hosted_evidence.rs"]
mod evidence;
#[path = "codex_meter.rs"]
mod meter;
#[path = "hosted_timeline.rs"]
mod timeline;

const T3: &str = "t3tools/t3code/desktop";
const CX: &str = "openai/codex";
const AG: &str = "google/antigravity";
const SESSION: &str = "private-session";
const ROOT: &str = "private-root-thread";
const CHILD: &str = "private-child-thread";
pub(super) const CODEX: &str = r#"{"ordinal":0,"type":"session_meta","payload":{"session_id":"private-session","id":"private-session","cli_version":"0.179.0"}}
{"ordinal":1,"type":"token_usage_record","payload":{"session_id":"private-session","thread_id":"private-session","response_id":"private-response","model":"gpt-5.4","usage":{"input_tokens":300,"output_tokens":100}}}
"#;
const ANTI: &str = r#"{"step_index":3,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":500,"output_tokens":100}
"#;

fn started(label: &str) -> (Workspace, String) {
    let w = Workspace::new(label);
    w.declare(&w.tree);
    let id = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            T3,
            "--runtime",
            CX,
            "--year-month",
            MONTH,
            "--task",
            &work_item("one"),
        ],
    ))["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    fs::write(w.tree.join("cx.jsonl"), CODEX).unwrap();
    fs::write(w.tree.join("ag.jsonl"), ANTI).unwrap();
    for (file, proof) in [("cx.json", cx(&id)), ("ag.json", ag(&id))] {
        fs::write(w.tree.join(file), proof.to_string()).unwrap();
    }
    (w, id)
}

fn cx(run: &str) -> Value {
    json!({"schema_version":1,"run_id":run,"harness_id":T3,"runtime_id":CX,"instance_id":"private-openai","agent_ref":"root",
        "host_thread_id":ROOT,"session_id":SESSION,"thread_id":SESSION,"from":1,"to":1,
        "requests":[{"position":1,"response_id":"private-response"}]})
}

fn ag(run: &str) -> Value {
    json!({"schema_version":1,"run_id":run,"harness_id":T3,"runtime_id":AG,"instance_id":"private-google","agent_ref":"child-1",
        "host_thread_id":CHILD,"session_id":"private-transcript","from":3,"to":3,
        "delegation":{"parent_host_thread_id":ROOT,"child_host_thread_id":CHILD,"delegation_id":"private-delegation"},
        "requests":[{"position":3,"created_at_ms":1796351970000_i64}]})
}

fn command(w: &Workspace, args: &[&str]) -> Output {
    let out = w
        .command(&w.tree)
        .args(["--repo", "demo", "--data-repo"])
        .arg(&w.data)
        .args(args)
        .output()
        .unwrap();
    for bytes in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("private-"), "{text}");
    }
    out
}

fn collect(w: &Workspace, run: &str, engine: &str, token: Option<&str>) -> Output {
    collect_for(w, run, engine, token, None)
}

fn collect_for(
    w: &Workspace,
    run: &str,
    engine: &str,
    token: Option<&str>,
    native_child: Option<&str>,
) -> Output {
    collect_range(w, run, engine, token, native_child, "1")
}

fn collect_range(
    w: &Workspace,
    run: &str,
    engine: &str,
    token: Option<&str>,
    native_child: Option<&str>,
    to_ordinal: &str,
) -> Output {
    collect_bounds(w, run, engine, token, native_child, ("1", to_ordinal))
}

fn collect_bounds(
    w: &Workspace,
    run: &str,
    engine: &str,
    token: Option<&str>,
    native_child: Option<&str>,
    (from_ordinal, to_ordinal): (&str, &str),
) -> Output {
    let mut args = vec!["ingest"];
    if token.is_none() {
        args.push("inspect");
    }
    if engine == CX {
        if let Some(child) = native_child {
            args.extend(["codex", "--agent-ref", child]);
        } else {
            args.push("codex");
        }
        args.extend([
            "--file",
            "cx.jsonl",
            "--evidence-file",
            "cx.json",
            "--from-ordinal",
            from_ordinal,
            "--to-ordinal",
            to_ordinal,
        ]);
    } else {
        args.extend([
            "antigravity",
            "--file",
            "ag.jsonl",
            "--evidence-file",
            "ag.json",
            "--from-step",
            "3",
            "--to-step",
            "3",
            "--agent-ref",
            "child-1",
            "--source-anchor",
            "private-transcript",
        ]);
    }
    args.extend(["--run", run, "--year-month", MONTH, "--runtime", engine]);
    if let Some(selection) = token {
        args.extend(["--expect-selection", selection]);
    } else {
        args.extend(["--harness", T3]);
    }
    command(w, &args)
}

fn preview(w: &Workspace, run: &str, engine: &str) -> String {
    let out = success(collect(w, run, engine, None));
    assert_eq!(out["binding"]["delegated"], engine == AG);
    assert_eq!(out["binding"]["runtime_id"], engine);
    assert_eq!(out["request_coverage"]["observed_request_count"], 1);
    assert!(out["request_coverage"]["exact_request_count"].is_null());
    out["selection"].as_str().unwrap().to_owned()
}

#[track_caller]
fn rejection(out: Output) -> Value {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let bytes = if out.stdout.is_empty() {
        &out.stderr
    } else {
        &out.stdout
    };
    let result: Value = serde_json::from_slice(bytes).unwrap();
    assert_eq!(result["ok"], false, "{result}");
    result
}

#[track_caller]
fn reject(out: Output, code: &str) {
    let result = rejection(out);
    assert_eq!(result["kind"], "validation", "{result}");
    assert_eq!(result["code"], code, "{result}");
    assert!(result["error"].as_str().unwrap().contains(code), "{result}");
}

// Direct readers, validation, publication and Run commands keep their
// original error envelopes. Check the specific reason there as well.
#[track_caller]
fn reject_other(out: Output, reason: &str) {
    let result = rejection(out);
    assert!(
        ["error", "errors"]
            .iter()
            .any(|key| result[*key].to_string().contains(reason)),
        "{reason}: {result}"
    );
}

#[test]
fn launch_errors_match_in_preview_and_write_without_exposing_input() {
    let (w, run) = started("hosted-reasons");
    let file = w.runs().join(format!("{run}.jsonl"));
    let before = fs::read(&file).unwrap();
    let selection = preview(&w, &run, CX);
    for (field, value, code) in [
        (
            "/requests/0/response_id",
            json!("private-other"),
            "evidence_response_mismatch",
        ),
        (
            "/thread_id",
            json!("private-other"),
            "evidence_thread_mismatch",
        ),
        (
            "/session_id",
            json!("private-other"),
            "evidence_session_mismatch",
        ),
        (
            "/requests/0/position",
            json!(2),
            "evidence_position_mismatch",
        ),
        ("/run_id", json!("private-other"), "evidence_run_mismatch"),
        (
            "/harness_id",
            json!("private-other"),
            "evidence_harness_mismatch",
        ),
        ("/runtime_id", json!(AG), "evidence_runtime_mismatch"),
        ("/schema_version", json!(9), "unsupported_evidence_version"),
        ("/from", json!(0), "evidence_range_mismatch"),
        ("/requests", json!([]), "evidence_request_count_mismatch"),
        ("/instance_id", json!(""), "invalid_provider_instance"),
        ("/agent_ref", json!("child-1"), "evidence_agent_mismatch"),
    ] {
        let mut proof = cx(&run);
        *proof.pointer_mut(field).unwrap() = value;
        fs::write(w.tree.join("cx.json"), proof.to_string()).unwrap();
        for token in [None, Some(selection.as_str())] {
            reject(collect(&w, &run, CX, token), code);
            assert_eq!(fs::read(&file).unwrap(), before);
        }
    }
    let child = preview(&w, &run, AG);
    let mut proof = ag(&run);
    proof.as_object_mut().unwrap().remove("delegation");
    fs::write(w.tree.join("ag.json"), proof.to_string()).unwrap();
    for token in [None, Some(child.as_str())] {
        reject(collect(&w, &run, AG, token), "invalid_delegation");
    }
    let mut proof = cx(&run);
    proof["private-field"] = json!("private-content");
    fs::write(w.tree.join("cx.json"), proof.to_string()).unwrap();
    for token in [None, Some(selection.as_str())] {
        reject(collect(&w, &run, CX, token), "invalid_evidence_format");
    }
    assert_eq!(fs::read(file).unwrap(), before);
}

#[test]
fn evidence_messages_localize_the_hint_and_preserve_the_code() {
    let (w, run) = started("hosted-language");
    fs::write(
        w.tree.join("proof.json"),
        r#"{"private-field":"private-content"}"#,
    )
    .unwrap();
    for (lang, hint) in [("en", "field types"), ("zh-CN", "字段类型")] {
        let output = std::process::Command::new(super::art_bin())
            .current_dir(&w.tree)
            .env("ART_CONFIG", w.root.join("config.json"))
            .args(["--lang", lang, "--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .args([
                "ingest",
                "evidence",
                "--run",
                &run,
                "--year-month",
                MONTH,
                "--evidence-file",
                "proof.json",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(
            message.contains("invalid_evidence_format") && message.contains(hint),
            "{message}"
        );
        assert!(
            !message.contains("private-") && !message.contains("proof.json"),
            "{message}"
        );
    }
}

#[test]
fn a03_two_native_children_keep_one_root_session_and_disjoint_work() {
    let (w, id) = started("hosted-native");
    let routes = workflow(
        &w.tree,
        T3,
        &["--runtime", CX, "--native-version", "0.179.0"],
        "native-child",
        "codex_desktop_jsonl",
    );
    assert_eq!(routes[0]["schema_version"], 1);
    assert_eq!(routes[0]["status"], "requires_evidence");
    assert!(
        routes[0]["requires"]
            .as_array()
            .unwrap()
            .contains(&json!("native_delegation"))
    );
    let root = preview(&w, &id, CX);
    let file = w.runs().join(format!("{id}.jsonl"));
    let put = |body: &str, proof: &Value| {
        fs::write(w.tree.join("cx.jsonl"), body).unwrap();
        fs::write(w.tree.join("cx.json"), proof.to_string()).unwrap();
    };
    for (alias, thread) in [("child-1", "private-alpha"), ("child-2", "private-beta")] {
        let child = CODEX
            .replace(
                "\"id\":\"private-session\"",
                &format!("\"id\":\"{thread}\",\"parent_thread_id\":\"private-session\""),
            )
            .replace(
                "\"thread_id\":\"private-session\"",
                &format!("\"thread_id\":\"{thread}\""),
            );
        let mut proof = cx(&id);
        proof["thread_id"] = json!(thread);
        proof["agent_ref"] = json!(alias);
        put(&child, &proof);
        let before = fs::read(&file).unwrap();
        reject(
            collect_for(&w, &id, CX, None, Some(alias)),
            "invalid_delegation",
        );
        proof["native_delegation"] = json!({"parent_thread_id":SESSION,"child_thread_id":thread,"delegation_id":format!("private-delegate-{alias}")});
        put(&child, &proof);
        let inspected = success(collect_for(&w, &id, CX, None, Some(alias)));
        assert_eq!(inspected["binding"]["delegation_kind"], "native");
        assert_eq!(inspected["binding"]["runtime_version"], "0.179.0");
        let token = inspected["selection"].as_str().unwrap();
        put(
            &child.replace(
                "\"parent_thread_id\":\"private-session\"",
                "\"parent_thread_id\":\"private-other\"",
            ),
            &proof,
        );
        reject(
            collect_for(&w, &id, CX, Some(token), Some(alias)),
            "invalid_delegation",
        );
        assert_eq!(fs::read(&file).unwrap(), before);
        put(&child, &proof);
        assert_eq!(
            success(collect_for(&w, &id, CX, Some(token), Some(alias)))["events_written"],
            3
        );
    }
    let mut changed = cx(&id);
    changed["instance_id"] = json!("private-another-instance");
    put(CODEX, &changed);
    reject(collect(&w, &id, CX, None), "conflicting_native_parent");
    put(CODEX, &cx(&id));
    success(collect(&w, &id, CX, Some(&root)));
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    success(command(&w, &["validate"]));
    let task = work_item("one");
    let result = success(command(&w, &["report", "breakdown", &task, "--by", "all"]));
    assert_eq!(result["tokens"], 1200);
    assert_eq!(result["by"]["runtime"]["groups"][0]["tokens"], 1200);
    assert_eq!(result["by"]["agent"]["groups"].as_array().unwrap().len(), 3);
    assert_eq!(result["request_coverage"]["observed_request_count"], 3);
    assert!(!fs::read_to_string(&file).unwrap().contains("private-"));
    for (lang, caption) in [("en", "EXECUTING AGENT"), ("zh-CN", "执行主体")] {
        let out = std::process::Command::new(super::art_bin())
            .current_dir(&w.tree)
            .env("ART_CONFIG", w.root.join("config.json"))
            .args(["--lang", lang, "--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .args(["report", "breakdown", &task, "--by", "agent", "--pretty"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(text.contains(caption), "{text}");
    }
}

#[test]
fn concurrent_replays_keep_one_atomic_batch_and_block_an_alternate_owner() {
    let (w, id) = started("hosted-concurrent");
    let token = preview(&w, &id, CX);
    let barrier = std::sync::Barrier::new(2);
    let mut written = std::thread::scope(|scope| {
        let run = || {
            barrier.wait();
            success(collect(&w, &id, CX, Some(&token)))["events_written"]
                .as_u64()
                .unwrap()
        };
        let other = scope.spawn(run);
        [run(), other.join().unwrap()]
    });
    written.sort();
    assert_eq!(written, [0, 3]);
    let file = w.runs().join(format!("{id}.jsonl"));
    let original = fs::read(&file).unwrap();
    let mut changed = cx(&id);
    changed["agent_ref"] = json!("child-3");
    changed["host_thread_id"] = json!("private-alternate-child");
    changed["delegation"] = json!({"parent_host_thread_id":ROOT,"child_host_thread_id":"private-alternate-child","delegation_id":"private-alias"});
    fs::write(w.tree.join("cx.json"), changed.to_string()).unwrap();
    reject(
        collect_for(&w, &id, CX, None, Some("child-3")),
        "duplicate_hosted_subject",
    );
    assert_eq!(fs::read(&file).unwrap(), original);
    success(command(&w, &["validate"]));
}

#[test]
fn a18_hosted_parent_and_child_keep_their_engines_in_either_order() {
    for order in [[CX, AG], [AG, CX]] {
        let (w, run) = started("hosted-mixed");
        let routes = workflow(
            &w.tree,
            T3,
            &["--runtime", AG],
            "host-delegation",
            "antigravity_transcript",
        );
        let route = routes
            .iter()
            .find(|r| r["schema_version"] == ag(&run)["schema_version"])
            .unwrap();
        assert_eq!(route["status"], "requires_evidence");
        assert!(
            route["requires"]
                .as_array()
                .unwrap()
                .contains(&json!("delegation"))
        );
        let file = w.runs().join(format!("{run}.jsonl"));
        let original = fs::read(&file).unwrap();
        let first = preview(&w, &run, order[0]);
        let second = preview(&w, &run, order[1]);
        assert_eq!(fs::read(&file).unwrap(), original);
        for (engine, token) in [(order[0], first), (order[1], second)] {
            let written = success(collect(&w, &run, engine, Some(&token)));
            let batch = if engine == CX { 3 } else { 2 };
            assert_eq!(written["events_written"], batch);
            let replay = success(collect(&w, &run, engine, Some(&token)));
            assert_eq!(replay["events_written"], 0);
            assert_eq!(replay["events_skipped_duplicate"], batch);
            assert_eq!(preview(&w, &run, engine), token);
        }
        success(w.run(&w.tree, &["end", "--status", "succeeded"]));
        let published = fs::read_to_string(&file).unwrap();
        assert!(!published.contains("private-"));
        assert!(!published.contains("sel_"));
        assert_eq!(success(command(&w, &["validate"]))["events_checked"], 9);
        for _ in 0..2 {
            assert_eq!(
                success(command(&w, &["sync", "rebuild"]))["events_ingested"],
                9
            );
            let task = work_item("one");
            let totals = success(command(&w, &["report", "task", &task]));
            assert_eq!(totals["total_tokens"], 1000, "{totals}");
            assert_eq!(totals["runs"][0]["declared_root_runtime"]["runtime_id"], CX);
            assert_eq!(totals["request_coverage"]["observed_request_count"], 2);
            assert!(totals["request_coverage"]["exact_request_count"].is_null());
            for (dim, expected) in [
                ("runtime", [(CX.to_string(), 400), (AG.to_string(), 600)]),
                (
                    "agent",
                    [
                        (format!("{run}:root"), 400),
                        (format!("{run}:child-1"), 600),
                    ],
                ),
            ] {
                let report = success(command(&w, &["report", "breakdown", &task, "--by", dim]));
                let by = &report["by"][dim];
                assert_eq!(by["attributed_tokens"], 1000, "{report}");
                assert_eq!(by["unattributed_tokens"], 0);
                for (key, amount) in expected {
                    let group = by["groups"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .find(|g| g["key"] == key)
                        .unwrap();
                    assert_eq!(group["tokens"], amount);
                    assert_eq!(group["records"], 1);
                }
            }
        }
        // A cold reader must refuse incomplete or detached execution evidence.
        let stripped = published
            .lines()
            .filter(|l| !l.contains("hosted_member"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(&file, stripped).unwrap();
        reject_other(command(&w, &["validate"]), "missing_hosted_member");
        assert!(!command(&w, &["sync", "rebuild"]).status.success());
        fs::write(
            &file,
            published.replace("\"input_tokens\":500", "\"input_tokens\":501"),
        )
        .unwrap();
        reject_other(command(&w, &["validate"]), "invalid_hosted_member");
        fs::write(&file, published).unwrap();
    }
}

#[test]
fn independent_data_copies_cannot_merge_conflicting_meters() {
    for format in ["sha1", "sha256"] {
        let (w, id) = started("hosted-conflict");
        super::run_git(
            &w.data,
            &[
                "init",
                "-q",
                "-b",
                "main",
                &format!("--object-format={format}"),
            ],
        );
        let token = preview(&w, &id, CX);
        success(w.run(&w.tree, &["end", "--status", "succeeded"]));
        let file = w.runs().join(format!("{id}.jsonl"));
        let before = fs::read(&file).unwrap();
        success(collect(&w, &id, CX, Some(&token)));
        let native = fs::read(&file).unwrap();
        let base = super::super::validate_base::commit(&w.data, "native scope");
        success(command(&w, &["validate", "--base", &base]));
        // A second writer works from the earlier snapshot, then their
        // individually valid CLI file is combined with the native one.
        fs::write(&file, &before).unwrap();
        success(w.start_declared(&w.tree, "one"));
        fs::write(
            w.tree.join("exec.jsonl"),
            r#"{"type":"thread.started","thread_id":"private-session"}
{"type":"turn.completed","usage":{"input_tokens":300,"output_tokens":100}}
"#,
        )
        .unwrap();
        success(command(
            &w,
            &[
                "ingest",
                "codex",
                "--file",
                "exec.jsonl",
                "--execution-id",
                "cli",
            ],
        ));
        success(command(&w, &["validate"]));
        fs::write(&file, &native).unwrap();
        for args in [&["validate"][..], &["validate", "--base", &base]] {
            let out = command(&w, args);
            assert!(
                String::from_utf8_lossy(&out.stdout).contains("anchor_source_conflict"),
                "{out:?}"
            );
            reject_other(out, "anchor_source_conflict");
        }
        let reload = command(&w, &["sync", "rebuild"]);
        assert!(!reload.status.success());
        assert!(
            String::from_utf8_lossy(&reload.stderr).contains("anchor_source_conflict"),
            "{reload:?}"
        );
    }
}

#[test]
fn a04_possible_cli_overlap_blocks_the_second_channel_across_runs() {
    let cli = r#"{"type":"thread.started","thread_id":"private-session"}
{"type":"turn.completed","usage":{"input_tokens":300,"output_tokens":100}}
"#;
    for native_first in [true, false] {
        let (w, id) = started("hosted-meter");
        let token = preview(&w, &id, CX);
        success(w.run(&w.tree, &["end", "--status", "succeeded"]));
        let other = success(w.start_declared(&w.tree, "one"));
        fs::write(w.tree.join("exec.jsonl"), cli).unwrap();
        let direct = || {
            command(
                &w,
                &[
                    "ingest",
                    "codex",
                    "--file",
                    "exec.jsonl",
                    "--execution-id",
                    "test-execution",
                ],
            )
        };
        let native = || collect(&w, &id, CX, Some(&token));
        let other_file = w
            .runs()
            .join(format!("{}.jsonl", other["run_id"].as_str().unwrap()));
        let file = w.runs().join(format!("{id}.jsonl"));
        if native_first {
            success(native());
            let before = fs::read(&other_file).unwrap();
            reject_other(direct(), "anchor_source_conflict");
            assert_eq!(fs::read(&other_file).unwrap(), before);
        } else {
            success(direct());
            let before = fs::read(&file).unwrap();
            reject(native(), "conflicting_host_claim");
            reject(collect(&w, &id, CX, None), "conflicting_host_claim");
            assert_eq!(fs::read(&file).unwrap(), before);
            let split = success(command(
                &w,
                &["report", "breakdown", &work_item("one"), "--by", "runtime"],
            ));
            let by = &split["by"]["runtime"];
            assert!(by["attributed_tokens"].is_null());
            assert!(by["unattributed_tokens"].is_null());
            assert_eq!(by["observed_unattributed_tokens"], 0);
        }
        success(command(&w, &["validate"]));
        let total = success(command(&w, &["report", "task", &work_item("one")]));
        if native_first {
            assert_eq!(total["observed_input_tokens"], 300, "{total}");
            assert_eq!(total["observed_output_tokens"], 100, "{total}");
        } else {
            assert_eq!(total["observed_input_tokens"], 0, "{total}");
            assert_eq!(total["observed_output_tokens"], 0, "{total}");
            assert!(total.to_string().contains("missing_initial_baseline"));
            assert!(total["total_tokens"].is_null());
        }
    }
}

#[test]
fn a03_session_and_thread_are_checked_independently() {
    let (w, _) = started("hosted-threads");
    let file = w.tree.join("cx.jsonl");
    let inspect = || {
        command(
            &w,
            &[
                "ingest",
                "inspect",
                "codex",
                "--file",
                "cx.jsonl",
                "--harness",
                T3,
                "--runtime",
                CX,
            ],
        )
    };
    let root = success(inspect());
    let mut anchors = std::collections::HashSet::new();
    for id in ["private-c", "private-d"] {
        let child = CODEX
            .replace(
                "\"id\":\"private-session\"",
                &format!("\"id\":\"{id}\",\"parent_thread_id\":\"private-session\""),
            )
            .replace(
                "\"thread_id\":\"private-session\"",
                &format!("\"thread_id\":\"{id}\""),
            );
        fs::write(&file, &child).unwrap();
        let checked = success(inspect());
        assert_eq!(checked["requests"], 1);
        assert_ne!(checked["source_anchor"], root["source_anchor"], "{checked}");
        assert!(anchors.insert(checked["source_anchor"].clone()));
        for (changed, reason) in [
            (
                child.replace(
                    &format!("\"thread_id\":\"{id}\""),
                    "\"thread_id\":\"private-other\"",
                ),
                "单份 Codex Desktop 会话",
            ),
            (
                child.replacen(
                    "\"session_id\":\"private-session\"",
                    "\"session_id\":\"private-other\"",
                    1,
                ),
                "单份 Codex Desktop 会话",
            ),
            (
                child.replace(
                    "\"parent_thread_id\":\"private-session\"",
                    &format!("\"parent_thread_id\":\"{id}\""),
                ),
                "invalid_parent_thread",
            ),
        ] {
            fs::write(&file, changed).unwrap();
            reject_other(inspect(), reason);
        }
    }
}

#[test]
fn bounded_batches_never_write_a_prefix_or_accept_unresolved_history() {
    let (w, run) = started("hosted-batch");
    let file = w.runs().join(format!("{run}.jsonl"));
    let before = fs::read(&file).unwrap();
    let log = w.tree.join("cx.jsonl");
    let proof = w.tree.join("cx.json");
    let second = CODEX
        .lines()
        .nth(1)
        .unwrap()
        .replace("\"ordinal\":1", "\"ordinal\":2")
        .replace("private-response", "private-another");
    let both = format!("{CODEX}{second}\n");
    let mut launch = cx(&run);
    launch["to"] = json!(2);
    launch["requests"]
        .as_array_mut()
        .unwrap()
        .push(json!({"position":2,"response_id":"private-another"}));
    fs::write(&log, &both).unwrap();
    fs::write(&proof, launch.to_string()).unwrap();
    let batch = |selection: Option<&str>| collect_range(&w, &run, CX, selection, None, "2");
    let inspected = success(batch(None));
    assert_eq!(inspected["binding"]["members"], 2);
    let token = inspected["selection"].as_str().unwrap();
    for (changed, reason) in [
        (
            both.replace("private-another", "private-replaced"),
            "evidence_response_mismatch",
        ),
        (
            both.replace(
                "\"cli_version\"",
                "\"missing_initial_baseline\":true,\"cli_version\"",
            ),
            "invalid_native_history",
        ),
        (
            both.replace(
                "\"ordinal\":2",
                "\"ordinal\":2,\"missing_initial_baseline\":true",
            ),
            "invalid_native_history",
        ),
        (
            format!(
                "{both}{{\"ordinal\":3,\"type\":\"event_msg\",\"payload\":{{\"type\":\"thread_rolled_back\"}}}}\n"
            ),
            "invalid_native_history",
        ),
    ] {
        fs::write(&log, changed).unwrap();
        reject(batch(None), reason);
        reject(batch(Some(token)), reason);
        assert_eq!(fs::read(&file).unwrap(), before);
    }
    fs::write(&log, both).unwrap();
    assert_eq!(success(batch(Some(token)))["events_written"], 6);
    assert_eq!(success(batch(Some(token)))["events_written"], 0);
    success(command(&w, &["validate"]));
    let totals = success(command(
        &w,
        &["report", "breakdown", &work_item("one"), "--by", "agent"],
    ));
    assert_eq!(totals["by"]["agent"]["groups"][0]["tokens"], 800);
}

#[test]
fn a_guarded_planner_request_requires_an_explicit_outcome_and_no_tools() {
    let (w, run) = started("hosted-planner");
    let path = w.tree.join("ag.jsonl");
    let file = w.runs().join(format!("{run}.jsonl"));
    let before = fs::read(&file).unwrap();
    let token = preview(&w, &run, AG);
    for (changed, reason) in [
        (
            ANTI.replace("\"status\":\"DONE\",", ""),
            "invalid_planner_evidence",
        ),
        (ANTI.replace("DONE", "PENDING"), "invalid_planner_evidence"),
        (ANTI.replace("DONE", "UNKNOWN"), "invalid_planner_evidence"),
        (
            ANTI.replace("\"MODEL\"", "\"USER\""),
            "invalid_planner_evidence",
        ),
        (
            ANTI.replace(
                "\"model\"",
                "\"tool_calls\":[{\"name\":\"run_command\"}],\"model\"",
            ),
            "evidence_request_count_mismatch",
        ),
    ] {
        fs::write(&path, changed).unwrap();
        reject(collect(&w, &run, AG, None), reason);
        reject(collect(&w, &run, AG, Some(&token)), reason);
        assert_eq!(fs::read(&file).unwrap(), before);
    }
    fs::write(&path, ANTI.replace("DONE", "ERROR")).unwrap();
    let failed = preview(&w, &run, AG);
    assert_eq!(
        success(collect(&w, &run, AG, Some(&failed)))["events_written"],
        2
    );
    let totals = success(command(
        &w,
        &["report", "breakdown", &work_item("one"), "--by", "runtime"],
    ));
    assert_eq!(totals["by"]["runtime"]["groups"][0]["tokens"], 600);
}

#[test]
fn a07_bound_preview_rejects_changed_input_or_delegation_and_accepts_an_unrelated_tail() {
    let (w, run) = started("hosted-guard");
    let file = w.runs().join(format!("{run}.jsonl"));
    let original = fs::read(&file).unwrap();
    let token = preview(&w, &run, CX);
    let child = preview(&w, &run, AG);
    let log = w.tree.join("cx.jsonl");
    for (changed, reason) in [
        (CODEX.replace(":300", ":301"), "stale_selection"),
        (
            CODEX.replace("private-response", "private-replaced"),
            "evidence_response_mismatch",
        ),
        (CODEX.replace("0.179.0", "0.178.0"), "stale_selection"),
        (
            CODEX.replace(
                "\"thread_id\":\"private-session\"",
                "\"thread_id\":\"private-next\"",
            ),
            "invalid_native_input",
        ),
        (
            CODEX.replace("\"cli_version\"", "\"history_base\":{},\"cli_version\""),
            "invalid_native_input",
        ),
    ] {
        fs::write(&log, changed).unwrap();
        reject(collect(&w, &run, CX, Some(&token)), reason);
        assert_eq!(fs::read(&file).unwrap(), original);
    }
    let path = w.tree.join("ag.json");
    for (case, reason) in [
        "stale_selection",
        "invalid_delegation",
        "invalid_evidence_format",
        "invalid_planner_evidence",
        "evidence_agent_mismatch",
    ]
    .into_iter()
    .enumerate()
    {
        let mut proof = ag(&run);
        match case {
            0 => proof["delegation"]["delegation_id"] = json!("private-alternate"),
            1 => proof["delegation"] = Value::Null,
            2 => proof["prompt"] = json!("private-secret"),
            3 => proof["requests"][0]["created_at_ms"] = json!(0),
            _ => proof["agent_ref"] = json!("root"),
        }
        fs::write(&path, proof.to_string()).unwrap();
        reject(collect(&w, &run, AG, Some(&child)), reason);
        assert_eq!(fs::read(&file).unwrap(), original);
    }
    fs::write(&log, format!("{CODEX}{{\"ordinal\":2,\"type\":\"turn_context\",\"payload\":{{\"model\":\"gpt-5.4\"}}}}\n")).unwrap();
    assert_eq!(
        success(collect(&w, &run, CX, Some(&token)))["events_written"],
        3
    );
    let mut wrong = ag(&run);
    wrong["delegation"]["parent_host_thread_id"] = json!("private-other");
    fs::write(&path, wrong.to_string()).unwrap();
    reject(collect(&w, &run, AG, None), "conflicting_host_binding");
    fs::write(&path, ag(&run).to_string()).unwrap();
    assert_eq!(
        success(collect(&w, &run, AG, Some(&child)))["events_written"],
        2
    );
}
