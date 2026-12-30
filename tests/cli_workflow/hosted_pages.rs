//! Synthetic host pages only. Compare the public result with the v5 reader.
use super::*;
use std::{io::Write, process::Stdio};

const SAMPLE: &str =
    include_str!("../../skills/agent-run-tracker/references/examples/t3-pages.json");
const LOG: &str = include_str!("../../skills/agent-run-tracker/references/examples/t3-codex.jsonl");

pub(super) fn pages(
    w: &Workspace,
    input: &Value,
    sources: &[(&str, &str)],
    runs: &[String],
    key: Option<&str>,
) -> Output {
    let mut cmd = w.command(&w.tree);
    if !runs.is_empty() {
        cmd.args(["--repo", "demo", "--data-repo"]).arg(&w.data);
    }
    cmd.args(["ingest", "t3", "--pages"]);
    if runs.is_empty() {
        cmd.arg("--plan");
    } else {
        cmd.args(["--year-month", MONTH]);
        for id in runs {
            cmd.args(["--run", id]);
        }
    }
    for (name, path) in sources {
        cmd.args(["--source", name, path]);
    }
    if let Some(key) = key {
        cmd.args(["--expect-selection", key]);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            if runs.is_empty() {
                // A Windows PowerShell pipeline can prepend a UTF-8 BOM.
                format!("\u{feff}{input}")
            } else {
                input.to_string()
            }
            .as_bytes(),
        )
        .unwrap();
    let out = child.wait_with_output().unwrap();
    for bytes in [&out.stdout, &out.stderr] {
        let text = String::from_utf8_lossy(bytes);
        for private in [
            "private-",
            "turn-item:",
            "run:thread:",
            "example-session",
            "studio",
            "t3-codex.jsonl",
        ] {
            assert!(!text.contains(private), "{text}");
        }
    }
    out
}

fn sample() -> Value {
    serde_json::from_str(SAMPLE).unwrap()
}

#[test]
fn shipped_sample_plans_without_a_repository_and_cannot_confirm() {
    let w = Workspace::new("pages-sample");
    fs::write(w.tree.join("t3-codex.jsonl"), LOG).unwrap();
    let input = sample();
    let files = [("cx", "t3-codex.jsonl")];
    let plan = success(pages(&w, &input, &files, &[], None));
    assert_eq!(
        plan,
        json!({
            "ok":true, "schema_version":1, "dry_run":true, "required_runs":1,
            "segments":[{"index":0,"run_id":null,"from_ordinal":2,"to_ordinal":2,"runtime_id":CX}],
            "gaps":[]
        })
    );
    assert!(!w.data.exists());
    let out = w
        .command(&w.tree)
        .args([
            "ingest",
            "t3",
            "--pages",
            "--plan",
            "--expect-selection",
            "private-selection",
        ])
        .output()
        .unwrap();
    assert_eq!(rejection(out)["error"], "invalid_arguments");
    assert!(!w.data.exists());
    for runtime in [CX, CC, AG] {
        let query = success(command(
            &w,
            &[
                "ingest",
                "capabilities",
                "--harness",
                T3,
                "--runtime",
                runtime,
            ],
        ));
        assert_eq!(
            query["sources"][0]["timeline"]["pages"]["schema_version"],
            1
        );
    }
}

#[test]
fn a_single_turn_and_running_prefix_match_the_native_tools_and_usage() {
    let (w, id) = started("pages-prefix");
    let runs = [id];
    let mut input = sample();
    let mut rows: Vec<Value> = LOG
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let mut end = rows.pop().unwrap();
    let mut anchor = rows.pop().unwrap();
    rows.push(json!({"type":"response_item","ordinal":3,"timestamp_ms":30,"payload":{
        "type":"function_call","call_id":"call_private-tool","name":"private-tool","status":"completed"}}));
    rows.push(json!({"type":"response_item","ordinal":4,"timestamp_ms":40,"payload":{
        "type":"function_call_output","call_id":"call_private-tool","success":true,"output":"private-body"}}));
    anchor["ordinal"] = json!(5);
    rows.push(anchor);
    end["ordinal"] = json!(6);
    let sources = [("cx", "t3-codex.jsonl")];
    let mut old_key = None;
    for open in [true, false] {
        if !open {
            rows.push(end.clone());
        }
        fs::write(
            w.tree.join(sources[0].1),
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let page = &mut input["pages"][0];
        page["recentRuns"][0]["status"] = if open {
            json!("running")
        } else {
            json!("completed")
        };
        page["thread"]["activeRunId"] = if open {
            page["recentRuns"][0]["runId"].clone()
        } else {
            Value::Null
        };
        let mut v5 = json!({"schema_version":5,"run_id":runs[0],"thread":page["thread"],"fromOrdinal":2,"toOrdinal":2,
            "recentRuns":page["recentRuns"],"items":page["items"]});
        v5["recentRuns"][0]["driverKind"] = json!("codex");
        v5["recentRuns"][0]["fileIndex"] = json!(0);
        let before = snapshot(&w, &runs);
        let plan = success(pages(&w, &input, &sources, &[], None));
        assert_eq!(
            plan["gaps"],
            if open {
                json!([{"ordinal":2,"reason":"uncollected_tail"}])
            } else {
                json!([])
            }
        );
        let dry = success(pages(&w, &input, &sources, &runs, None));
        let expected = success(ingest(&w, &runs, &v5, &["t3-codex.jsonl"], None));
        assert_eq!(dry["turns"], expected["turns"]);
        let turn = &dry["turns"][0];
        assert_eq!(turn["run_id"], runs[0]);
        assert_eq!(turn["codex_turn"]["active_prefix"], open);
        assert_eq!(turn["native_tools"]["attempts"], 1);
        assert_eq!(turn["observed_usage"]["input_tokens"], 30);
        if let Some(key) = old_key.as_deref() {
            reject(
                pages(&w, &input, &sources, &runs, Some(key)),
                "stale_selection",
            );
        }
        assert_eq!(snapshot(&w, &runs), before);
        old_key = Some(dry["selection"].as_str().unwrap().to_owned());
        let wrote = success(pages(&w, &input, &sources, &runs, old_key.as_deref()));
        assert_eq!(wrote["turns"], dry["turns"]);
        let saved = snapshot(&w, &runs).join("");
        for marker in [
            "private-",
            "example-session",
            "studio",
            "msg_example",
            "turn-item:",
            "t3-codex.jsonl",
            "recentRuns",
        ] {
            assert!(!saved.contains(marker));
        }
    }
}

#[test]
fn overlapping_pages_and_engine_returns_match_existing_preview_and_replay() {
    let (w, runs, v5) = fixture("pages-switch");
    let bindings = json!([
        {"ordinal":1,"source":"cx","itemId":v5["items"][0]["itemId"]},
        {"ordinal":2,"source":"cc"},
        {"ordinal":3,"source":"ag"},
        {"ordinal":4,"source":"back","itemId":v5["items"][4]["itemId"]}
    ]);
    let mut input = json!({"schema_version":1,"fromOrdinal":1,"toOrdinal":4,"bindings":bindings,
    "pages":[
        {"thread":v5["thread"],"recentRuns":v5["recentRuns"],"items":[v5["items"][4],v5["items"][3],v5["items"][2]]},
        {"thread":v5["thread"],"items":[v5["items"][2],v5["items"][1],v5["items"][0]]}
    ]});
    for run in input["pages"][0]["recentRuns"].as_array_mut().unwrap() {
        run.as_object_mut().unwrap().remove("fileIndex");
    }
    let first = input["pages"][0]["recentRuns"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    input["pages"][1]["recentRuns"] = json!([first, input["pages"][0]["recentRuns"][0]]);
    let mut sources = [
        ("cx", FILES[0]),
        ("cc", FILES[1]),
        ("ag", FILES[2]),
        ("back", FILES[3]),
    ];
    let before = snapshot(&w, &runs);
    let plan = success(pages(&w, &input, &sources, &[], None));
    assert_eq!(plan["required_runs"], 4);
    assert_eq!(
        plan["gaps"],
        json!([
            {"ordinal":2,"reason":"partial_t3_turn"},
            {"ordinal":3,"reason":"partial_t3_turn"}
        ])
    );
    for (i, runtime) in [CX, CC, AG, CX].iter().enumerate() {
        assert_eq!(plan["segments"][i]["runtime_id"], *runtime);
        assert_eq!(plan["segments"][i]["from_ordinal"], i + 1);
    }
    let dry = success(pages(&w, &input, &sources, &runs, None));
    let existing = success(ingest(&w, &runs, &v5, &FILES, None));
    assert_eq!(dry["turns"], existing["turns"]);
    assert_eq!(snapshot(&w, &runs), before);
    let mut mismatch = input.clone();
    mismatch["bindings"][3]["sessionId"] = json!("private-wrong");
    let err = rejection(pages(
        &w,
        &mismatch,
        &sources,
        &runs,
        dry["selection"].as_str(),
    ));
    assert_eq!(err["ordinal"], 4);
    assert_eq!(err["code"], "evidence_session_mismatch");
    assert_eq!(snapshot(&w, &runs), before);
    input["pages"][1]["items"].as_array_mut().unwrap().reverse();
    input["bindings"].as_array_mut().unwrap().reverse();
    input["pages"][0]["recentRuns"][0]["model"] = json!("private-model");
    sources.reverse();
    let key = dry["selection"].as_str();
    let written = success(pages(&w, &input, &sources, &runs, key));
    assert_eq!(written["turns"], existing["turns"]);
    assert_eq!(
        success(pages(&w, &input, &sources, &runs, key))["events_written"],
        0
    );
    assert!(!snapshot(&w, &runs).join("").contains("private-"));
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
}

#[test]
fn explicit_planner_steps_must_match_the_native_transcript_before_registration() {
    let (w, runs, v5) = fixture("pages-witness");
    let mut header = v5["recentRuns"][2].clone();
    header.as_object_mut().unwrap().remove("fileIndex");
    let anchor = item(
        3,
        "antigravity",
        "assistant_message",
        "provider-instance%3Aantigravity%3Aprivate-ag%3Aturn%3A1%3Aassistant%3Amessage%3Asynthetic",
    );
    let mut p = json!({"schema_version":1,"fromOrdinal":3,"toOrdinal":3,
        "pages":[{"thread":v5["thread"],"recentRuns":[header],"items":[anchor]}],
        "bindings":[{"ordinal":3,"source":"ag","steps":[{"position":3,"created_at_ms":1796351970000_i64}]}]});
    let files = [("ag", FILES[2])];
    let before = snapshot(&w, &runs);
    let plan = success(pages(&w, &p, &files, &[], None));
    assert_eq!(plan["segments"][0]["runtime_id"], AG);
    for (step, created) in [
        (3, 1796351970001_i64),
        (4, 1796351970000),
        (99, 1796351970000),
    ] {
        p["bindings"][0]["steps"][0] = json!({"position":step,"created_at_ms":created});
        let error = rejection(pages(&w, &p, &files, &[], None));
        assert_eq!(error["ordinal"], 3);
        assert_eq!(error["code"], "invalid_planner_evidence");
    }
    assert_eq!(snapshot(&w, &runs), before);
}

#[test]
fn only_verified_consecutive_sessions_share_a_target() {
    let w = Workspace::new("pages-split");
    let mut log = codex_log(1);
    fs::write(w.tree.join(FILES[3]), codex_log(3)).unwrap();
    for line in codex_log(3).lines().skip(1) {
        let mut row: Value = serde_json::from_str(
            &line
                .replace("private-session-3", "private-session-1")
                .replace("gpt-5.4", "gpt-5.5"),
        )
        .unwrap();
        row["ordinal"] = json!(row["ordinal"].as_u64().unwrap() + 4);
        log.push_str(&format!("{row}\n"));
    }
    fs::write(w.tree.join(FILES[0]), log).unwrap();
    let files = [("a", FILES[0]), ("b", FILES[3])];
    let i = item(1, "codex", "assistant_message", "msg_private-codex-0001");
    let j = item(2, "codex", "assistant_message", "msg_private-codex-0003");
    let header = |n: usize| json!({"ordinal":n,"runId":host(n),"status":"completed","providerInstanceId":"codex"});
    let mut p = json!({"schema_version":1,"fromOrdinal":1,"toOrdinal":2,
        "pages":[{"thread":{"threadId":ROOT,"runCount":4},"recentRuns":[header(2),header(1),header(4)],"items":[i,j]}],
        "bindings":[{"ordinal":1,"source":"a","itemId":i["itemId"]},{"ordinal":2,"source":"a","itemId":j["itemId"]}]});
    let plan = |p: &Value| success(pages(&w, p, &files, &[], None));
    assert_eq!(plan(&p)["required_runs"], 1);
    p["bindings"][1]["source"] = json!("b");
    assert_eq!(plan(&p)["required_runs"], 2);
    p["bindings"][1]["source"] = json!("a");
    p["pages"][0]["recentRuns"][0]["providerInstanceId"] = json!("private-instance");
    p["bindings"][1]["driverKind"] = json!("codex");
    assert_eq!(plan(&p)["required_runs"], 2);
    p["pages"][0]["recentRuns"][0] = header(3);
    p["pages"][0]["items"][1]["runId"] = json!(host(3));
    p["bindings"][1] = json!({"ordinal":3,"source":"a","itemId":j["itemId"]});
    p["toOrdinal"] = json!(3);
    assert_eq!(plan(&p)["required_runs"], 2);
    assert_eq!(
        plan(&p)["gaps"],
        json!([{"ordinal":2,"reason":"missing_launch"}])
    );
    p["pages"][0]["recentRuns"]
        .as_array_mut()
        .unwrap()
        .push(header(2));
    assert_eq!(plan(&p)["required_runs"], 2);
    assert_eq!(
        plan(&p)["gaps"],
        json!([{"ordinal":2,"reason":"missing_source"}])
    );
}

#[test]
fn repairing_a_missing_launch_reuses_the_measured_owners_in_the_bound_preview() {
    let (w, runs, _) = fixture("page-repair");
    let targets = [runs[0].clone(), runs[3].clone()];
    let files = [("cx", FILES[0])];
    let mut log = codex_log(1);
    let mut input = json!({"schema_version":1,"fromOrdinal":1,"toOrdinal":3,
        "pages":[{"thread":{"threadId":ROOT,"runCount":3},"recentRuns":[],"items":[]}],
        "bindings":[]});
    for n in 1..=3 {
        if n > 1 {
            for line in codex_log(n).lines().skip(1) {
                let mut row: Value = serde_json::from_str(
                    &line.replace(&format!("private-session-{n}"), "private-session-1"),
                )
                .unwrap();
                row["ordinal"] = json!(log.lines().count());
                log.push_str(&format!("{row}\n"));
            }
        }
        let anchor = item(
            n,
            "codex",
            "assistant_message",
            &format!("msg_private-codex-{n:04}"),
        );
        input["pages"][0]["recentRuns"].as_array_mut().unwrap().push(
            json!({"ordinal":n,"runId":host(n),"status":"completed","providerInstanceId":"codex"})
        );
        input["bindings"]
            .as_array_mut()
            .unwrap()
            .push(json!({"ordinal":n,"source":"cx","itemId":anchor["itemId"]}));
        input["pages"][0]["items"]
            .as_array_mut()
            .unwrap()
            .push(anchor);
    }
    fs::write(w.tree.join(FILES[0]), log).unwrap();
    let mut sparse = input.clone();
    sparse["pages"][0]["recentRuns"]
        .as_array_mut()
        .unwrap()
        .remove(1);
    sparse["bindings"].as_array_mut().unwrap().remove(1);
    let dry = success(pages(&w, &sparse, &files, &targets, None));
    assert!(dry["turns"][1]["run_id"].is_null());
    assert_eq!(dry["turns"][1]["requests"], 0);
    success(pages(
        &w,
        &sparse,
        &files,
        &targets,
        dry["selection"].as_str(),
    ));
    assert_eq!(
        success(pages(&w, &input, &files, &[], None))["required_runs"],
        1
    );
    let repaired = success(pages(&w, &input, &files, &targets, None));
    assert_eq!(repaired["required_runs"], 2);
    assert_eq!(repaired["segments"][0]["to_ordinal"], 2);
    assert_eq!(repaired["turns"][1]["run_id"], targets[0]);
    assert_eq!(repaired["turns"][2]["run_id"], targets[1]);
    assert_eq!(repaired["gaps"], json!([]));
    success(pages(
        &w,
        &input,
        &files,
        &targets,
        repaired["selection"].as_str(),
    ));
    success(command(&w, &["validate"]));
}

#[test]
fn lost_launch_headers_and_out_of_scope_items_never_supply_activity() {
    let w = Workspace::new("pages-gaps");
    let mut p = sample();
    p["pages"][0]["recentRuns"] = json!([]);
    p["bindings"] = json!([]);
    let plan = success(pages(&w, &p, &[], &[], None));
    assert_eq!(plan["required_runs"], 1);
    assert!(plan["segments"][0]["runtime_id"].is_null());
    assert_eq!(
        plan["gaps"],
        json!([{"ordinal":2,"reason":"missing_launch"}])
    );
    let mut p = sample();
    p["pages"][0]["items"][0]["runId"] = json!("run:thread:demo:ordinal:1");
    reject(
        pages(&w, &p, &[("cx", "private-missing")], &[], None),
        "unverified_t3_item",
    );
    let mut p = sample();
    p["pages"][0]["thread"]["runCount"] = json!(10002);
    p["toOrdinal"] = json!(10002);
    reject(
        pages(&w, &p, &[("cx", "private-missing")], &[], None),
        "evidence_range_mismatch",
    );
    reject(
        pages(
            &w,
            &sample(),
            &[("cx", "private-a"), ("cx", "private-b")],
            &[],
            None,
        ),
        "evidence_range_mismatch",
    );
}

#[test]
fn contradictions_and_untrusted_input_are_located_without_echoing_private_data() {
    let w = Workspace::new("pages-reject");
    fs::write(w.tree.join("private-cx"), LOG).unwrap();
    let input = sample();
    let base = &input["pages"][0];
    let fail = |p: &Value| rejection(pages(&w, p, &[("cx", "private-cx")], &[], None));
    for (pointer, value, code) in [
        (
            "/bindings/0/driverKind",
            json!("claudeAgent"),
            "unverified_t3_item",
        ),
        (
            "/bindings/0/sessionId",
            json!("private-wrong"),
            "evidence_session_mismatch",
        ),
        (
            "/bindings/0/source",
            json!("private-cx"),
            "evidence_range_mismatch",
        ),
        ("/bindings/0/ordinal", json!(1), "evidence_range_mismatch"),
        (
            "/pages/0/recentRuns/0/runId",
            json!("private-run"),
            "unverified_t3_item",
        ),
        (
            "/pages/0/recentRuns/0/status",
            json!("running"),
            "unverified_t3_item",
        ),
        ("/pages/0/thread/runCount", json!(1), "unverified_t3_item"),
        ("/fromOrdinal", json!(0), "evidence_range_mismatch"),
        ("/schema_version", json!(2), "unsupported_evidence_version"),
    ] {
        let mut p = input.clone();
        *p.pointer_mut(pointer).unwrap() = value;
        assert_eq!(fail(&p)["code"], code, "{pointer}");
    }
    for visibility in ["synthetic", "inherited"] {
        let mut p = input.clone();
        p["pages"][0]["items"][0]["visibility"] = json!(visibility);
        assert_eq!(fail(&p)["code"], "unverified_t3_item");
    }
    let mut p = input.clone();
    p["bindings"][0]
        .as_object_mut()
        .unwrap()
        .remove("driverKind");
    p["pages"][0]["recentRuns"][0]["model"] = json!("gpt-5.4");
    assert_eq!(fail(&p)["code"], "evidence_runtime_mismatch");
    let mut p = input.clone();
    p["pages"][0]["items"][0]["text"] = json!("private-text");
    assert_eq!(fail(&p)["code"], "invalid_evidence_format");
    let mut p = input.clone();
    p["pages"].as_array_mut().unwrap().push(base.clone());
    p["pages"][1]["thread"]["threadId"] = json!("private-thread");
    assert_eq!(fail(&p)["code"], "evidence_thread_mismatch");
    p["pages"][1] = base.clone();
    p["pages"][1]["recentRuns"][0]["providerInstanceId"] = json!("private-provider");
    assert_eq!(fail(&p)["code"], "conflicting_evidence");
    p["pages"][1] = base.clone();
    p["pages"][1]["items"][0]["type"] = json!("dynamic_tool");
    assert_eq!(fail(&p)["ordinal"], 2);
    fs::write(
        w.tree.join("private-cx"),
        LOG.replace("msg_example0000000002", "msg_private0000000002"),
    )
    .unwrap();
    let err = fail(&input);
    assert_eq!(err["code"], "unverified_t3_item");
    assert_eq!(err["ordinal"], 2);
}
