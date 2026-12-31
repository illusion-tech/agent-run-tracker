//! Synthetic projections of t3_thread_read. No live thread or workstation state.
use super::super::T3;
use super::*;
use std::{io::Write, process::Stdio};

#[path = "hosted_turn_commands.rs"]
mod commands;

const ITEM: &str = "msg_private-unique-0001";
const TURN: &str = "private-turn";

fn proof(run: &str, closed: bool) -> Value {
    let id = format!("run:thread:{ROOT}:ordinal:7");
    json!({
        "schema_version":4,"run_id":run,
        "thread":{"threadId":ROOT,"activeRunId":(!closed).then_some(&id)},
        "run":{"runId":id,"ordinal":7,"providerInstanceId":"private-openai",
               "status":if closed {"completed"}else{"running"}},
        "item":{"runId":id,"type":"assistant_message",
                "itemId":format!("turn-item:provider:codex:native-item:{ITEM}")}
    })
}
fn event(n: u64, kind: &str, turn: &str) -> Value {
    json!({"ordinal":n,"type":"event_msg","payload":{"type":kind,
        "thread_id":SESSION,"turn_id":turn,"root_turn_id":turn}})
}
fn message(n: u64, id: &str) -> Value {
    let mut v = event(n, "item_completed", TURN);
    v["payload"]["item"] = json!({"type":"AgentMessage","id":id,"content":"private-content"});
    v
}
fn usage(n: u64, turn: &str, id: &str) -> Value {
    let mut r: Value = serde_json::from_str(CODEX.lines().nth(1).unwrap()).unwrap();
    r["ordinal"] = json!(n);
    r["payload"]["turn_id"] = json!(turn);
    r["payload"]["root_turn_id"] = json!(turn);
    r["payload"]["response_id"] = json!(id);
    r
}
fn rows() -> Vec<Value> {
    vec![
        json!({"ordinal":0,"type":"session_meta","payload":{
            "session_id":SESSION,"id":SESSION,"source":"vscode","thread_source":"user","cli_version":"0.180.0"}}),
        event(1, "task_started", "prior"),
        usage(2, "prior", "private-old"),
        event(3, "task_complete", "prior"),
        event(4, "task_started", TURN),
        usage(5, TURN, "private-first"),
        message(6, ITEM),
        usage(7, TURN, "private-second"),
        event(8, "task_complete", TURN),
        event(9, "task_started", "next"),
        usage(10, "next", "private-next"),
        event(11, "task_complete", "next"),
    ]
}
fn source(w: &Workspace, lines: &[Value]) {
    let log = lines.iter().map(|r| format!("{r}\n")).collect::<String>();
    fs::write(w.tree.join("cx.jsonl"), log).unwrap()
}
fn read(w: &Workspace, run: &str, p: &Value, token: Option<&str>, extra: &[&str]) -> Output {
    let mut args = vec!["ingest"];
    if token.is_none() {
        args.push("inspect");
    }
    args.extend([
        "codex",
        "--runtime",
        CX,
        "--file",
        "cx.jsonl",
        "--evidence-file",
        "-",
        "--year-month",
        MONTH,
        "--run",
        run,
    ]);
    if let Some(sel) = token {
        args.extend(["--expect-selection", sel]);
    } else {
        args.extend(["--harness", T3]);
    }
    let mut child = w
        .command(&w.tree)
        .args(["--repo", "demo", "--data-repo"])
        .arg(&w.data)
        .args(&args)
        .args(extra)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(p.to_string().as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    for bytes in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(bytes).contains("private-"));
    }
    output
}

#[test]
fn independent_c_v4_needs_no_unselected_nested_proof() {
    let (w, id) = started("independent-c-v4");
    let (_, c, log) = super::super::timeline::pages::independent_c();
    fs::write(w.tree.join("cx.jsonl"), log).unwrap();
    let page = &c["pages"][0];
    let item = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["itemId"] == c["bindings"][0]["itemId"])
        .unwrap();
    let p = json!({"schema_version":4,"run_id":id,
        "thread":{"threadId":page["thread"]["threadId"],"activeRunId":null},
        "run":page["recentRuns"][2],"item":item});
    let import = |key| success(read(&w, &id, &p, key, &[]));
    let dry = import(None);
    assert_eq!(dry["requests"], 1);
    assert_eq!(
        dry["binding"]["codex_turn"],
        json!({"from":11,"to":14,"active_prefix":false})
    );
    assert_eq!(dry["binding"]["observed_usage"]["input_tokens"], 32);
    assert_eq!(dry["binding"]["observed_usage"]["output_tokens"], 7);
    assert_eq!(dry["binding"]["native_tools"]["attempts"], 0);
    let key = dry["selection"].as_str().unwrap();
    import(Some(key));
    assert_eq!(import(Some(key))["events_written"], 0);
    close(&w);
    rebuild(&w);
    assert_eq!(task(&w)["total_tokens"], 39);
}

#[test]
fn a_single_turn_cannot_select_a_t3_delegate_as_root() {
    let (w, id) = started("turn-delegate");
    source(&w, &rows());
    let mut p = proof(&id, true);
    let launch = "run:thread:thread%3Adelegated-task%3Acommand%253Aprivate-1:ordinal:7";
    p["thread"]["threadId"] = json!("thread:delegated-task:command%3Aprivate-1");
    p["run"]["runId"] = json!(launch);
    p["item"]["runId"] = json!(launch);
    reject(read(&w, &id, &p, None, &[]), "invalid_delegation");
}

#[test]
fn a_single_turn_matches_the_encoded_launch_of_its_thread() {
    let (w, id) = started("turn-encoded");
    source(&w, &rows());
    let spelled = |encoded: &str| {
        let text = proof(&id, true).to_string().replace(
            &format!("run:thread:{ROOT}:"),
            &format!("run:thread:{encoded}:"),
        );
        let mut p: Value = serde_json::from_str(&text).unwrap();
        p["thread"]["threadId"] = json!("child:demo%2F1");
        p
    };
    let good = spelled("child%3Ademo%252F1");
    let dry = success(read(&w, &id, &good, None, &[]));
    assert_eq!(dry["requests"], 2);
    let token = dry["selection"].as_str();
    success(read(&w, &id, &good, token, &[]));
    assert_eq!(
        success(read(&w, &id, &good, token, &[]))["events_written"],
        0
    );
    for wrong in [
        "child:demo%2F1",
        "child%3Ademo%2F1",
        "child%253Ademo%25252F1",
    ] {
        reject(
            read(&w, &id, &spelled(wrong), None, &[]),
            "unverified_t3_item",
        );
    }
}

#[test]
fn workflow_turn_versions_match_the_numbered_reader() {
    let (w, id) = started("turn-capabilities");
    let p = proof(&id, true);
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let mut log = rows();
    for (version, allowed) in [
        ("0.179.0", false),
        ("1.0.0", false),
        ("0.180.0", true),
        ("0.181.0", true),
    ] {
        let routes = crate::registry::workflow(
            &w.tree,
            T3,
            &["--runtime", CX, "--native-version", version],
            "incremental-replay",
            "codex_desktop_jsonl",
        );
        let turn = routes.iter().find(|r| r["via"] == "turn").unwrap();
        assert_eq!(turn["schema_version"], p["schema_version"]);
        log[0]["payload"]["cli_version"] = json!(version);
        source(&w, &log);
        let out = read(&w, &id, &p, None, &[]);
        if allowed {
            assert_eq!(turn["status"], "requires_evidence");
            assert_eq!(success(out)["requests"], 2);
        } else {
            assert_eq!(turn["status"], "unsupported");
            reject(out, "unsupported_evidence_version");
        }
        assert_eq!(fs::read(&file).unwrap(), before);
    }
}

#[test]
fn t3_native_item_selects_only_its_turn_and_replays_after_close() {
    let (w, id) = started("turn-join");
    let p = proof(&id, true);
    source(&w, &rows());
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let dry = success(read(&w, &id, &p, None, &[]));
    assert_eq!(dry["binding"]["basis"], "t3_native_item_and_turn");
    assert_eq!(
        dry["binding"]["codex_turn"],
        json!({"from":4,"to":8,"active_prefix":false})
    );
    assert_eq!(dry["requests"], 2);
    assert_eq!(dry["binding"]["observed_usage"]["input_tokens"], 600);
    assert_eq!(dry["binding"]["observed_usage"]["output_tokens"], 200);
    assert_eq!(fs::read(&file).unwrap(), before);
    reject(
        read(
            &w,
            &id,
            &p,
            None,
            &["--from-ordinal", "5", "--to-ordinal", "8"],
        ),
        "evidence_range_mismatch",
    );
    let token = dry["selection"].as_str();
    let first = success(read(&w, &id, &p, token, &[]));
    assert_eq!(dry["binding"], first["binding"]);
    assert_eq!(success(read(&w, &id, &p, token, &[]))["events_written"], 0);
    close(&w);
    rebuild(&w);
    let r = task(&w);
    assert_eq!(r["total_tokens"], 800);
    assert_eq!(r["request_coverage"]["observed_request_count"], 2);
    assert!(!fs::read_to_string(&file).unwrap().contains("private-"));
    // A saved private projection uses the same guarded path.
    fs::write(w.tree.join("cx.json"), p.to_string()).unwrap();
    let out = success(command(
        &w,
        &[
            "ingest",
            "inspect",
            "codex",
            "--runtime",
            CX,
            "--harness",
            T3,
            "--run",
            &id,
            "--year-month",
            MONTH,
            "--file",
            "cx.jsonl",
            "--evidence-file",
            "cx.json",
        ],
    ));
    assert_eq!(out["requests"], 2);
}

#[test]
fn active_prefix_stays_fixed_while_growing_and_closed_turn_adds_the_tail_once() {
    let (w, id) = started("turn-prefix");
    let rows = rows();
    source(&w, &rows[..7]);
    let active = proof(&id, false);
    let dry = success(read(&w, &id, &active, None, &[]));
    assert_eq!(
        dry["binding"]["codex_turn"],
        json!({"from":4,"to":6,"active_prefix":true})
    );
    assert_eq!(dry["requests"], 1);
    assert_eq!(dry["binding"]["observed_usage"]["input_tokens"], 300);
    reject(
        read(&w, &id, &active, None, &["--finalize"]),
        "unverified_codex_turn",
    );
    source(&w, &rows[..8]);
    let key = dry["selection"].as_str();
    success(read(&w, &id, &active, key, &[]));
    let partial = task(&w);
    assert!(partial["total_tokens"].is_null());
    assert!(partial["member_work"]["total_tokens"].is_null());
    assert_eq!(partial["member_work"]["assigned"]["observed_tokens"], 400);
    assert_eq!(partial["observed_input_tokens"], 300);
    assert_eq!(partial["observed_output_tokens"], 100);
    let report = success(command(
        &w,
        &["report", "runs", &work_item("one"), "--run", &id],
    ));
    assert!(report.to_string().contains("uncollected_tail"), "{report}");
    source(&w, &rows);
    reject(read(&w, &id, &active, key, &[]), "unverified_codex_turn");
    let done = proof(&id, true);
    let final_preview = success(read(&w, &id, &done, None, &[]));
    reject(read(&w, &id, &done, key, &[]), "stale_selection");
    let token = final_preview["selection"].as_str();
    success(read(&w, &id, &done, token, &[]));
    assert_eq!(
        success(read(&w, &id, &done, token, &[]))["events_written"],
        0
    );
    close(&w);
    rebuild(&w);
    assert_eq!(task(&w)["total_tokens"], 800);
    assert!(
        !success(command(
            &w,
            &["report", "runs", &work_item("one"), "--run", &id]
        ))
        .to_string()
        .contains("uncollected_tail")
    );
}

#[test]
fn an_active_prefix_can_end_as_readiness_suggests() {
    let (w, id) = started("turn-ready");
    source(&w, &rows()[..7]);
    let active = proof(&id, false);
    let dry = success(read(&w, &id, &active, None, &[]));
    success(read(&w, &id, &active, dry["selection"].as_str(), &[]));
    end_an_active_prefix_as_suggested(&w, &id);
}

#[test]
fn a_missing_compaction_is_a_gap_beside_the_turn_not_an_extra_request() {
    let (w, id) = started("turn-missing-compact");
    let mut log = rows();
    log[7] = json!({"ordinal":7,"type":"compacted","payload":{
        "compaction_response_id":"private-missing","latest_token_usage_record":log[5]["payload"]}});
    source(&w, &log);
    let done = proof(&id, true);
    let dry = success(read(&w, &id, &done, None, &[]));
    assert_eq!(dry["requests"], 1);
    assert!(
        dry["gap_reasons"]
            .to_string()
            .contains("missing_compaction_response")
    );
    success(read(&w, &id, &done, dry["selection"].as_str(), &[]));
    close(&w);
    rebuild(&w);
    let mut present = root();
    present["response_id"] = json!("private-first");
    append(&w, &id, &inventory(&w, &id, vec![present]));
    append(
        &w,
        &id,
        &receipt(json!({"object":"response","id":"private-first","status":"completed"})),
    );
    let report = task(&w);
    assert_eq!(report["request_coverage"]["observed_request_count"], 1);
    assert!(report["request_coverage"]["exact_request_count"].is_null());
    assert_eq!(report["outcomes"]["success_rate"]["sample_only"], true);
    assert!(report["total_tokens"].is_null());
    assert!(report["member_work"]["total_tokens"].is_null());
    let comparison = super::work::declared(
        &w,
        json!([{"role":"implementation","runtime_id":CX,"harness":T3}]),
    );
    for row in [&comparison["groups"][0], &comparison["all"]] {
        assert!(row["member_work"]["total_tokens"].is_null());
        assert_eq!(row["per_accepted"]["lower_bound"], true, "{row}");
        assert_eq!(row["per_accepted"]["numerator"], 400);
    }
    assert_eq!(report["observed_input_tokens"], 300);
    assert_eq!(report["observed_output_tokens"], 100);
    assert!(
        success(command(
            &w,
            &["report", "runs", &work_item("one"), "--run", &id]
        ))
        .to_string()
        .contains("missing_compaction_response")
    );
}

#[test]
fn no_turn_write_for_an_ambiguous_item_wrong_attempt_or_cross_turn_response() {
    let (w, id) = started("turn-invalid");
    let p = proof(&id, true);
    let log = rows();
    source(&w, &log);
    let dry = success(read(&w, &id, &p, None, &[]));
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    for (path, v) in [
        ("/run/ordinal", json!(8)),
        ("/item/runId", json!("private-mismatch")),
        ("/item/type", json!("user_message")),
        ("/thread/threadId", json!("private-elsewhere")),
        ("/run/providerInstanceId", json!("")),
        ("/run/status", json!("rolled_back")),
    ] {
        let mut bad = p.clone();
        *bad.pointer_mut(path).unwrap() = v;
        reject(read(&w, &id, &bad, None, &[]), "unverified_t3_item");
    }
    let mut extra = p.clone();
    extra["item"]["text"] = json!("private-body");
    reject(read(&w, &id, &extra, None, &[]), "invalid_evidence_format");
    for (i, bad, reason) in [
        (6, message(6, "private-other"), "unverified_t3_item"),
        (10, message(10, ITEM), "unverified_t3_item"),
        (
            10,
            usage(10, "next", "private-first"),
            "evidence_response_mismatch",
        ),
        (
            3,
            event(3, "task_complete", "wrong"),
            "unverified_codex_turn",
        ),
        (
            7,
            usage(7, "next", "private-second"),
            "unverified_codex_turn",
        ),
        (
            7,
            {
                let mut contradictory = usage(7, TURN, "private-first");
                contradictory["payload"]["usage"]["input_tokens"] = json!(999);
                contradictory
            },
            "invalid_native_input",
        ),
        (
            4,
            event(4, "task_started", "private-other"),
            "unverified_codex_turn",
        ),
        (8, event(8, "turn_aborted", TURN), "unverified_codex_turn"),
    ] {
        let mut changed = log.clone();
        changed[i] = bad;
        source(&w, &changed);
        for key in [None, dry["selection"].as_str()] {
            reject(read(&w, &id, &p, key, &[]), reason);
        }
    }
    let mut changed = log;
    changed[7]["payload"]["usage"]["input_tokens"] = json!(301);
    source(&w, &changed);
    reject(
        read(&w, &id, &p, dry["selection"].as_str(), &[]),
        "stale_selection",
    );
    assert_eq!(fs::read(&file).unwrap(), before);
}

fn code(log: &mut Vec<Value>, wait: Option<&str>, status: &str) {
    let n = log.len() as u64;
    let (kind, prefix, name) = match wait {
        None => ("custom_tool_call", "ctc", "exec"),
        Some(_) => ("function_call", "fc", "wait"),
    };
    let call = format!("call_private-{n}");
    log.push(
        json!({"ordinal":n,"timestamp_ms":n*10,"type":"response_item","payload":{
        "type":kind,"id":format!("{prefix}_private-{n}"),"call_id":call,"name":name,
        "status":"completed","input":"private-input",
        "arguments":json!({"cell_id":wait}).to_string()}}),
    );
    let head = format!("Script {status}\nWall time 0.1 seconds\nOutput:\n");
    log.push(json!({"ordinal":n+1,"timestamp_ms":(n+1)*10,"type":"response_item","payload":{
        "type":format!("{kind}_output"),"id":format!("{prefix}o_private-{n}"),"call_id":call,
        "output":[{"type":"input_text","text":head},{"type":"input_text","text":"private-body\nScript failed"}]}}));
}
fn finish(log: &mut Vec<Value>) {
    let n = log.len() as u64;
    log.push(message(n, ITEM));
    log.push(usage(n + 1, TURN, "private-final"));
    log.push(event(n + 2, "task_complete", TURN));
}

#[test]
fn code_mode_distinguishes_returned_polls_and_closes_only_the_matching_script() {
    let (w, id) = started("cx-cell");
    let mut log = rows()[..6].to_vec();
    code(&mut log, None, "completed");
    code(&mut log, None, "failed");
    code(&mut log, None, "running with cell ID g1:17");
    code(&mut log, None, "running with cell ID g2:17");
    code(&mut log, Some("g1:17"), "running with cell ID g1:17");
    log.push(message(16, "msg_private-checkpoint-01"));
    source(&w, &log);
    let mut live = proof(&id, false);
    live["item"]["itemId"] =
        json!("turn-item:provider:codex:native-item:msg_private-checkpoint-01");
    let dry = success(read(&w, &id, &live, None, &[]));
    assert_eq!(
        dry["binding"]["native_tools"],
        json!({"attempts":5,"confirmed":2,"nonterminal_polls":1,"pending":2,"unknown":0,"conflicts":0})
    );
    success(read(&w, &id, &live, dry["selection"].as_str(), &[]));
    code(&mut log, Some("g2:17"), "terminated");
    code(&mut log, Some("g1:17"), "completed");
    log[20]["payload"]["output"] = json!(
        "Script completed\nWall time 0.125 seconds (code-mode 0.126 seconds; overhead -0.001 seconds)\nOutput:\n"
    );
    finish(&mut log);
    source(&w, &log);
    let done = proof(&id, true);
    let closed = success(read(&w, &id, &done, None, &[]));
    assert_eq!(
        closed["binding"]["native_tools"],
        json!({"attempts":7,"confirmed":6,"nonterminal_polls":1,"pending":0,"unknown":0,"conflicts":0})
    );
    let key = closed["selection"].as_str();
    success(read(&w, &id, &done, key, &[]));
    assert_eq!(success(read(&w, &id, &done, key, &[]))["events_written"], 0);
    close(&w);
    rebuild(&w);
    let report = task(&w);
    let tools = &report["outcomes"]["tools"];
    assert_eq!(
        tools["results"],
        json!({"succeeded":3,"failed":1,"nonterminal_poll":1,"cancelled":2})
    );
    assert_eq!(tools["unresolved_results"], 0);
    assert_eq!(tools["timed_attempts"], 4);
    assert_eq!(tools["cumulative_ms"], 40);
    assert_eq!(report["total_tokens"], 800);
    let file = fs::read_to_string(w.runs().join(format!("{id}.jsonl"))).unwrap();
    for v in [
        "private-",
        "g1:17",
        "Script completed",
        "Wall time",
        "call_private",
    ] {
        assert!(!file.contains(v));
    }
}

#[test]
fn code_mode_ignores_body_spoofs_unrelated_tools_and_wrong_cell_generations() {
    let (w, id) = started("cx-cell-limits");
    let p = proof(&id, true);
    let mut log = rows()[..6].to_vec();
    code(&mut log, None, "completed");
    log[7]["payload"]["output"][0]["text"] =
        json!("Script completed\nWall time 0.1 seconds\nOutput:\nprivate-extra");
    code(&mut log, None, "completed");
    log[8]["payload"]["name"] = json!("private-exec");
    code(&mut log, None, "completed");
    log[11]["payload"]["output"][0]["text"] = json!("private-body");
    log[11]["payload"]["output"][1]["text"] =
        json!("Script completed\nWall time 0.1 seconds\nOutput:\n");
    code(&mut log, None, "completed");
    log[13]["payload"]["output"][0]["text"] = json!(
        "Script completed\nWall time 0.123 seconds (code-mode 0.123 seconds; overhead --0.000 seconds)\nOutput:\n"
    );
    code(&mut log, None, "running with cell ID g1:3");
    code(&mut log, Some("g2:3"), "completed");
    code(&mut log, Some("g1:3"), "completed");
    log[18]["payload"]["namespace"] = json!("private-namespace");
    finish(&mut log);
    code(&mut log, Some("g1:3"), "completed");
    source(&w, &log);
    let dry = success(read(&w, &id, &p, None, &[]));
    assert_eq!(
        dry["binding"]["native_tools"],
        json!({"attempts":7,"confirmed":1,"pending":1,"unknown":5,"conflicts":0})
    );
    for version in ["0.180.1", "0.181.0"] {
        log[0]["payload"]["cli_version"] = json!(version);
        source(&w, &log);
        let newer = success(read(&w, &id, &p, None, &[]));
        assert_eq!(newer["requests"], dry["requests"]);
        assert_eq!(newer["binding"]["sampling"], json!([]));
        assert_eq!(newer["binding"]["native_tools"]["confirmed"], 0);
    }
    log[0]["payload"]["cli_version"] = json!("0.180.0-preview");
    source(&w, &log);
    reject(read(&w, &id, &p, None, &[]), "unsupported_evidence_version");
}

#[test]
fn code_mode_conflicting_headers_and_ambiguous_cells_cannot_be_written() {
    let (w, id) = started("cx-cell-conflict");
    let p = proof(&id, true);
    let mut log = rows()[..6].to_vec();
    code(&mut log, None, "running with cell ID 3");
    code(&mut log, None, "running with cell ID 4");
    code(&mut log, Some("3"), "completed");
    finish(&mut log);
    source(&w, &log);
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let dry = success(read(&w, &id, &p, None, &[]));
    for (i, key, v) in [
        (11, "success", json!(false)),
        (11, "status", json!("pending")),
        (
            9,
            "output",
            json!("Script running with cell ID 3\nWall time 0.1 seconds\nOutput:\n"),
        ),
        (
            11,
            "output",
            json!("Script running with cell ID 4\nWall time 0.1 seconds\nOutput:\n"),
        ),
    ] {
        let mut bad = log.clone();
        bad[i]["payload"][key] = v;
        source(&w, &bad);
        for token in [None, dry["selection"].as_str()] {
            reject(read(&w, &id, &p, token, &[]), "invalid_native_input");
        }
    }
    assert_eq!(before, fs::read(file).unwrap());
}

#[test]
fn matching_command_is_an_anchor_but_cannot_reassign_the_same_host_run() {
    let (w, id) = started("turn-command");
    let mut log = rows();
    let command = "exec-00000000-0000-0000-0000-000000000012";
    log[6]["payload"]["item"] = json!({"type":"CommandExecution","id":command});
    let mut p = proof(&id, true);
    p["item"]["type"] = json!("command_execution");
    p["item"]["itemId"] = json!(format!("turn-item:provider:codex:native-item:{command}"));
    p["item"]["visibility"] = json!("local");
    log[11] = message(11, ITEM);
    log[11]["payload"]["turn_id"] = json!("next");
    log[11]["payload"]["root_turn_id"] = json!("next");
    log.push(event(12, "task_complete", "next"));
    source(&w, &log);
    let dry = success(read(&w, &id, &p, None, &[]));
    success(read(&w, &id, &p, dry["selection"].as_str(), &[]));
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let mut other = proof(&id, true);
    reject(read(&w, &id, &other, None, &[]), "invalid_codex_turn");
    assert_eq!(fs::read(&file).unwrap(), before);
    let run = format!("run:thread:{ROOT}:ordinal:8");
    other["run"]["runId"] = json!(run);
    other["run"]["ordinal"] = json!(8);
    other["item"]["runId"] = json!(run);
    let next = success(read(&w, &id, &other, None, &[]));
    assert_eq!(next["requests"], 1);
    success(read(&w, &id, &other, next["selection"].as_str(), &[]));
    close(&w);
    rebuild(&w);
    assert_eq!(task(&w)["total_tokens"], 1200);
}

#[test]
fn a_late_compaction_response_settles_only_its_own_marker_even_after_run_end() {
    let (w, id) = started("turn-late-usage");
    let mut log = rows()[..6].to_vec();
    log.push(json!({"ordinal":6,"type":"compacted","payload":{
        "compaction_response_id":"private-later","latest_token_usage_record":log[5]["payload"]}}));
    log.push(message(7, ITEM));
    source(&w, &log);
    let p = proof(&id, false);
    let dry = success(read(&w, &id, &p, None, &[]));
    success(read(&w, &id, &p, dry["selection"].as_str(), &[]));
    close(&w);
    rebuild(&w);
    let gap = || {
        success(command(
            &w,
            &["report", "runs", &work_item("one"), "--run", &id],
        ))
        .to_string()
    };
    let before = gap();
    assert!(
        before.contains("uncollected_tail") && before.contains("missing_compaction_response"),
        "{before}"
    );
    assert_eq!(task(&w)["observed_input_tokens"], 300);
    log.push(usage(8, TURN, "private-later"));
    log.push(event(9, "task_complete", TURN));
    source(&w, &log);
    let done = proof(&id, true);
    let dry = success(read(&w, &id, &done, None, &[]));
    assert_eq!(dry["requests"], 2);
    assert_eq!(dry["binding"]["observed_usage"]["input_tokens"], 600);
    let key = dry["selection"].as_str();
    success(read(&w, &id, &done, key, &[]));
    assert_eq!(success(read(&w, &id, &done, key, &[]))["events_written"], 0);
    rebuild(&w);
    let after = gap();
    assert!(
        !after.contains("uncollected_tail") && !after.contains("missing_compaction_response"),
        "{after}"
    );
    assert_eq!(task(&w)["total_tokens"], 800);
}

#[test]
fn interrupted_turn_preserves_verified_usage_and_never_claims_a_total() {
    for (i, status) in ["cancelled", "failed", "interrupted"].iter().enumerate() {
        let (w, id) = started("turn-interrupted");
        let mut p = proof(&id, true);
        p["run"]["status"] = json!(status);
        let mut raw = rows();
        if i == 1 {
            raw.truncate(8);
        } else {
            raw[8] = event(8, "turn_aborted", TURN);
        }
        source(&w, &raw);
        let preview = success(read(&w, &id, &p, None, &[]));
        assert_eq!(preview["binding"]["codex_turn"]["interrupted"], true);
        assert_eq!(preview["requests"], 2);
        let token = preview["selection"].as_str();
        success(read(&w, &id, &p, token, &[]));
        assert_eq!(success(read(&w, &id, &p, token, &[]))["events_written"], 0);
        close(&w);
        rebuild(&w);
        let report = task(&w);
        assert_eq!(report["observed_input_tokens"], 600);
        assert!(report["total_tokens"].is_null());
        assert_eq!(report["member_work"]["assigned"]["observed_tokens"], 800);
    }
}

#[test]
fn numbered_turn_distinguishes_client_sampling_and_serving_model() {
    let (w, id) = started("turn-sampling");
    let mut raw = rows();
    raw[5] = json!({"ordinal":5,"type":"turn_context","payload":{"turn_id":TURN,"model":"gpt-6.2-astra"}});
    source(&w, &raw);
    let p = proof(&id, true);
    let dry = success(read(&w, &id, &p, None, &[]));
    assert_eq!(
        dry["binding"]["sampling"][0]["configured"],
        "openai/gpt-6.2-astra"
    );
    assert_eq!(dry["binding"]["sampling"][0]["requested"], "openai/gpt-5.4");
    success(read(&w, &id, &p, dry["selection"].as_str(), &[]));
    close(&w);
    rebuild(&w);
    let summary = &task(&w)["model_evidence"];
    assert_eq!(summary["configured"]["openai/gpt-6.2-astra"]["tokens"], 400);
    assert_eq!(summary["requested"]["openai/gpt-5.4"]["tokens"], 400);
    assert_eq!(summary["provider_reported"]["unknown"]["tokens"], 400);
}

#[test]
fn closed_turn_cannot_replace_a_later_response_at_a_different_position() {
    for reversed in [false, true] {
        let (w, id) = started("turn-mutual-exclusion");
        let original = rows();
        let mut replaced = original.clone();
        replaced[6] = usage(6, TURN, "private-replacement");
        replaced[7] = message(7, ITEM);
        let (first, second) = if reversed {
            (&replaced, &original)
        } else {
            (&original, &replaced)
        };
        source(&w, first);
        let done = proof(&id, true);
        let dry = success(read(&w, &id, &done, None, &[]));
        success(read(&w, &id, &done, dry["selection"].as_str(), &[]));
        source(&w, second);
        let file = w.runs().join(format!("{id}.jsonl"));
        let before = fs::read(&file).unwrap();
        reject(read(&w, &id, &done, None, &[]), "invalid_codex_turn");
        assert_eq!(before, fs::read(file).unwrap());
        close(&w);
        rebuild(&w);
        assert_eq!(task(&w)["total_tokens"], 800);
    }
}

fn single_launch(w: &Workspace, task_key: &str, ordinal: u64, open: bool) -> String {
    let id = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            T3,
            "--runtime",
            CX,
            "--task",
            &work_item(task_key),
            "--year-month",
            MONTH,
        ],
    ))["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let session = format!("private-session-{ordinal}");
    let mut log = rows();
    log[7] = message(7, "msg_private-other-00002");
    let serialized = serde_json::to_string(&log)
        .unwrap()
        .replace(SESSION, &session);
    source(w, &serde_json::from_str::<Vec<Value>>(&serialized).unwrap());
    let mut p = proof(&id, true);
    p["run"]["ordinal"] = json!(ordinal);
    p["run"]["runId"] = json!(format!("run:thread:{ROOT}:ordinal:{ordinal}"));
    p["item"]["runId"] = p["run"]["runId"].clone();
    let dry = success(read(w, &id, &p, None, &[]));
    success(read(w, &id, &p, dry["selection"].as_str(), &[]));
    if !open {
        close(w);
        let mut req = root();
        req["response_id"] = json!("private-first");
        req["session_id"] = json!(session);
        req["thread_id"] = json!(session);
        append(w, &id, &inventory(w, &id, vec![req]));
    }
    id
}

#[test]
fn corrected_contributors_preserve_launch_holes_and_unfinished_runs() {
    for open in [true, false] {
        let w = Workspace::new("corrected-spans");
        w.declare(&w.tree);
        if !open {
            single_launch(&w, "one", 1, false);
        }
        let run = single_launch(&w, "two", 3, open);
        let row = &members::report(&w, "two")["member_work"]["members"][0];
        let edit = members::edit(
            row,
            "tasks",
            json!({"axis":"tasks","tasks":[work_item("one")],"shared":false}),
        );
        members::write(&w, &run, &members::change("assign", "correct", vec![edit]));
        rebuild(&w);
        let compare = || {
            work::declared(
                &w,
                json!([{"role":"implementation","runtime_id":CX,"harness":T3}]),
            )
        };
        let c = compare();
        assert_eq!(c["all"]["per_accepted"]["lower_bound"], true, "{c}");
        if open {
            assert!(c.to_string().contains("unfinished_run"), "{c}");
            close(&w);
            assert!(!compare().to_string().contains("unfinished_run"));
        } else {
            let r = task(&w);
            assert_eq!(c["all"]["per_accepted"]["numerator"], 800);
            assert!(r["member_work"]["total_tokens"].is_null(), "{r}");
            assert!(r.to_string().contains("missing_t3_turn"));
            for name in ["doctor", "summary"] {
                let global = success(command(&w, &["report", name]));
                assert!(
                    global["request_coverage"]["exact_request_count"].is_null()
                        && global["request_coverage"]["gaps"]
                            .to_string()
                            .contains("missing_t3_turn"),
                    "{global}"
                );
            }
            single_launch(&w, "one", 2, false);
            rebuild(&w);
            assert_eq!(task(&w)["member_work"]["total_tokens"], 1200);
        }
    }
}

#[test]
fn a_missing_launch_keeps_success_sample_only_until_another_task_explains_it() {
    let w = Workspace::new("inventory-span");
    w.declare(&w.tree);
    single_launch(&w, "one", 1, false);
    single_launch(&w, "one", 3, false);
    let r = task(&w);
    assert!(r["request_coverage"]["exact_request_count"].is_null());
    assert_eq!(r["outcomes"]["success_rate"]["sample_only"], true);
    single_launch(&w, "two", 2, false);
    rebuild(&w);
    let r = task(&w);
    assert_eq!(r["request_coverage"]["exact_request_count"], 2, "{r}");
    assert_eq!(r["total_tokens"], 800);
}

#[test]
fn a_guarded_snapshot_cannot_add_an_unlisted_root_to_a_closed_turn() {
    for reverse in [false, true] {
        let (w, run) = started("closed-across-versions");
        let mut alt = rows();
        alt[6] = usage(6, TURN, "private-replacement");
        alt[7] = message(7, ITEM);
        let mut launch = super::super::cx(&run);
        launch["from"] = json!(4);
        launch["to"] = json!(8);
        launch["requests"] = json!([
            {"position":5,"response_id":"private-first"},
            {"position":6,"response_id":"private-replacement"}]);
        let done = proof(&run, true);
        let call = |guarded, sel: Option<&str>| {
            if guarded {
                source(&w, &alt);
                fs::write(w.tree.join("cx.json"), launch.to_string()).unwrap();
                let mut args = vec!["ingest"];
                if sel.is_none() {
                    args.push("inspect");
                }
                args.extend([
                    "codex",
                    "--file",
                    "cx.jsonl",
                    "--evidence-file",
                    "cx.json",
                    "--from-ordinal",
                    "4",
                    "--to-ordinal",
                    "8",
                    "--run",
                    &run,
                    "--year-month",
                    MONTH,
                    "--runtime",
                    CX,
                ]);
                if let Some(token) = sel {
                    args.extend(["--expect-selection", token]);
                } else {
                    args.extend(["--harness", T3]);
                }
                command(&w, &args)
            } else {
                source(&w, &rows());
                read(&w, &run, &done, sel, &[])
            }
        };
        let first = success(call(reverse, None));
        success(call(reverse, first["selection"].as_str()));
        reject(call(!reverse, None), "invalid_codex_turn");
        close(&w);
        rebuild(&w);
        assert_eq!(task(&w)["total_tokens"], 800);
    }
}

#[test]
fn a_receipt_preview_tracks_the_other_runs_in_the_same_thread() {
    let w = Workspace::new("cross-run-preview");
    w.declare(&w.tree);
    let run = single_launch(&w, "one", 1, false);
    let mut fact = receipt(json!({"object":"response","id":"private-first","status":"completed"}));
    for key in ["thread_id", "session_id"] {
        fact[key] = json!("private-session-1");
    }
    let inspect = |sel: Option<&str>| evidence(&w, &run, &fact, sel);
    let old = success(inspect(None));
    assert_eq!(
        old["projected_run"]["request_coverage"]["exact_request_count"],
        1
    );
    single_launch(&w, "one", 3, false);
    let now = success(inspect(None));
    assert_ne!(old["selection"], now["selection"]);
    assert!(
        now["projected_run"]["request_coverage"]
            .to_string()
            .contains("missing_t3_turn")
    );
    assert!(now["projected_run"]["request_coverage"]["exact_request_count"].is_null());
    reject(inspect(old["selection"].as_str()), "stale_selection");
    assert_eq!(
        success(inspect(now["selection"].as_str()))["projected_run"],
        now["projected_run"]
    );
    single_launch(&w, "two", 2, false);
    assert_eq!(
        success(inspect(None))["projected_run"]["request_coverage"]["exact_request_count"],
        1
    );
}

#[test]
fn member_coverage_uses_effective_recipients_in_both_directions() {
    let w = Workspace::new("explicit-member-span");
    w.declare(&w.tree);
    let first = single_launch(&w, "one", 1, false);
    let middle = single_launch(&w, "two", 2, false);
    single_launch(&w, "one", 3, false);
    let window = json!({"schema_version":5,"run_id":first,
        "thread":{"threadId":ROOT,"activeRunId":null,"runCount":3},
        "fromOrdinal":1,"toOrdinal":3,"recentRuns":[],"items":[]});
    let preview = success(super::super::timeline::ingest(
        &w,
        std::slice::from_ref(&first),
        &window,
        &[],
        None,
    ));
    success(super::super::timeline::ingest(
        &w,
        std::slice::from_ref(&first),
        &window,
        &[],
        preview["selection"].as_str(),
    ));
    for (i, (old, new)) in [("two", "one"), ("one", "two"), ("two", "one")]
        .into_iter()
        .enumerate()
    {
        let before = members::report(&w, old);
        let row = before["member_work"]["members"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["storing_run"] == middle)
            .unwrap();
        let edit = members::edit(
            row,
            "tasks",
            json!({"axis":"tasks","tasks":[work_item(new)],"shared":false}),
        );
        members::write(
            &w,
            &middle,
            &members::change(&format!("move-{i}"), "correct", vec![edit]),
        );
        rebuild(&w);
        let result = members::report(&w, "one");
        let m = &result["member_work"];
        if new == "one" {
            assert_eq!(m["total_tokens"], 1200, "{m}");
            assert_eq!(m["exact_request_count"], 3);
        } else {
            assert!(
                m["total_tokens"].is_null() && m["exact_request_count"].is_null(),
                "{m}"
            );
            assert_eq!(m["gaps"]["missing_t3_turn"], true);
        }
    }
}

#[test]
fn compaction_reasons_count_distinct_missing_responses_across_snapshots() {
    let (w, id) = started("compaction-counts");
    let mut log = rows()[..6].to_vec();
    for name in ["private-A", "private-B", "private-A"] {
        log.push(json!({"ordinal":log.len(),"type":"compacted","payload":{
            "compaction_response_id":name,"latest_token_usage_record":log[5]["payload"]}}));
    }
    log.push(message(9, ITEM));
    let second = "msg_private-unique-0002";
    for missing in (0..=2).rev() {
        let mut proof = proof(&id, missing == 0);
        if missing != 2 {
            proof["item"]["itemId"] =
                json!(format!("turn-item:provider:codex:native-item:{second}"));
            if missing == 1 {
                log.push(usage(10, TURN, "private-A"));
                log.push(message(11, second));
            } else {
                log.push(usage(12, TURN, "private-B"));
                log.push(event(13, "task_complete", TURN));
            }
        }
        source(&w, &log);
        let dry = success(read(&w, &id, &proof, None, &[]));
        let token = dry["selection"].as_str();
        success(read(&w, &id, &proof, token, &[]));
        assert_eq!(
            success(read(&w, &id, &proof, token, &[]))["events_written"],
            0
        );
        if missing == 2 {
            close(&w);
            let without_inventory = task(&w);
            assert_eq!(
                without_inventory["metric_coverage"]["requests"]["reasons"]["missing_compaction_response"],
                2
            );
            let entries = ["private-first", "private-A", "private-B"]
                .into_iter()
                .map(|name| {
                    let mut member = root();
                    member["response_id"] = json!(name);
                    member
                })
                .collect();
            append(&w, &id, &inventory(&w, &id, entries));
        }
        let before = task(&w);
        rebuild(&w);
        let report = task(&w);
        assert_eq!(before, report);
        let metrics = &report["metric_coverage"];
        let runs = success(command(
            &w,
            &["report", "runs", &work_item("one"), "--run", &id],
        ));
        let breakdown = success(command(&w, &["report", "breakdown", &work_item("one")]));
        let doctor = success(command(&w, &["report", "doctor"]));
        for view in [&runs["runs"][0], &breakdown, &compare(&w), &doctor] {
            assert_eq!(view["metric_coverage"], *metrics);
        }
        for field in ["requests", "total_tokens", "estimated_cost_usd"] {
            let count = metrics[field]["reasons"].get("missing_compaction_response");
            assert_eq!(
                count,
                (missing > 0).then(|| json!(missing)).as_ref(),
                "{field}"
            );
        }
        // Inventory and compaction both describe the same missing objects.
        // Each reason loses one count per receipt, including after rebuild.
        for (field, reason) in [
            ("requests", "missing_members"),
            ("total_tokens", "unmeasured_requests"),
        ] {
            assert_eq!(
                metrics[field]["reasons"].get(reason),
                (missing > 0).then(|| json!(missing)).as_ref(),
                "{field}: {reason}"
            );
        }
        assert_eq!(metrics["total_tokens"]["value"], (3 - missing) * 400);
        assert_eq!(
            metrics["total_tokens"]["state"],
            if missing > 0 { "lower_bound" } else { "exact" }
        );
    }
}

fn turns_after_disconnect() -> Vec<Value> {
    let mut log = rows();
    log.splice(
        1..1,
        [
            event(1, "task_started", "private-lost"),
            usage(2, "private-lost", "private-lost-response"),
        ],
    );
    for (n, row) in log.iter_mut().enumerate() {
        row["ordinal"] = json!(n);
    }
    log
}

// A historical disconnect is followed by a complete, unrelated Codex turn.
// The same target must be selected by the single-turn and timeline paths.
#[test]
fn historical_disconnect_before_a_closed_neighbor_does_not_hide_a_later_turn() {
    let (w, id) = started("historical-disconnect");
    let mut log = turns_after_disconnect();
    for row in &mut log {
        // Codex can omit thread_id on root start/end events.
        if matches!(
            row["payload"]["type"].as_str(),
            Some("task_started" | "task_complete")
        ) {
            row["payload"].as_object_mut().unwrap().remove("thread_id");
        }
    }
    source(&w, &log);
    let p = proof(&id, true);
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let dry = success(read(&w, &id, &p, None, &[]));
    assert_eq!(
        dry["binding"]["codex_turn"],
        json!({"from":6,"to":10,"active_prefix":false})
    );
    assert_eq!(dry["requests"], 2);
    let mut launch = p["run"].clone();
    launch["providerInstanceId"] = json!("codex");
    launch["fileIndex"] = json!(0);
    let evidence = json!({
        "schema_version":5,"run_id":id,
        "thread":{"threadId":ROOT,"activeRunId":null,"runCount":7},
        "fromOrdinal":7,"toOrdinal":7,"recentRuns":[launch],"items":[p["item"]]
    });
    let timeline = |key| {
        super::super::timeline::ingest(&w, std::slice::from_ref(&id), &evidence, &["cx.jsonl"], key)
    };
    let planned = success(timeline(None));
    assert_eq!(planned["turns"][0]["requests"], 2);
    assert_eq!(fs::read(&file).unwrap(), before);

    // A new reference to the interrupted turn invalidates both write paths.
    let key = Some(planned["selection"].as_str().unwrap());
    let selection = Some(dry["selection"].as_str().unwrap());
    log.push(event(14, "item_started", "private-lost"));
    source(&w, &log);
    reject(read(&w, &id, &p, selection, &[]), "unverified_codex_turn");
    reject(timeline(key), "unverified_codex_turn");
    assert_eq!(fs::read(&file).unwrap(), before);

    log.pop();
    source(&w, &log);
    success(timeline(key));
    assert_eq!(success(timeline(key))["events_written"], 0);
    assert_eq!(task(&w)["request_coverage"]["observed_request_count"], 2);
}

#[test]
fn historical_disconnect_keeps_active_prefix_and_settles_only_the_selected_turn() {
    let (w, id) = started("historical-prefix");
    let mut log = turns_after_disconnect();
    log[5] = event(5, "turn_aborted", "prior");
    source(&w, &log[..10]);
    let running = proof(&id, false);
    let dry = success(read(&w, &id, &running, None, &[]));
    assert_eq!(
        dry["binding"]["codex_turn"],
        json!({"from":6,"to":8,"active_prefix":true})
    );
    assert_eq!(dry["requests"], 1);
    let key = Some(dry["selection"].as_str().unwrap());
    success(read(&w, &id, &running, key, &[]));

    source(&w, &log);
    let closed = proof(&id, true);
    reject(read(&w, &id, &closed, key, &[]), "stale_selection");
    let full = success(read(&w, &id, &closed, None, &[]));
    let key = Some(full["selection"].as_str().unwrap());
    success(read(&w, &id, &closed, key, &[]));
    assert_eq!(
        success(read(&w, &id, &closed, key, &[]))["events_written"],
        0
    );
    close(&w);
    rebuild(&w);
    assert_eq!(task(&w)["total_tokens"], 800);
}

#[test]
fn historical_disconnect_needs_an_independent_contiguous_root() {
    let (w, id) = started("historical-identity");
    let p = proof(&id, true);
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let rejects = |log: &[Value]| {
        source(&w, log);
        reject(read(&w, &id, &p, None, &[]), "unverified_codex_turn");
    };
    for (i, field, value) in [
        (1, "root_turn_id", "another"),
        (2, "thread_id", "other"),
        (3, "thread_id", "other"),
        (4, "session_id", "other"),
        (4, "root_turn_id", "another"),
        (5, "root_turn_id", "another"),
        (11, "root_turn_id", "private-lost"),
        (12, "root_turn_id", "private-lost"),
    ] {
        let mut log = turns_after_disconnect();
        log[i]["payload"][field] = json!(value);
        rejects(&log);
    }
    let mut log = turns_after_disconnect();
    log.remove(4); // Hole between the intermediate start and terminal.
    rejects(&log);
    log.drain(3..5); // No intermediate turn at all.
    rejects(&log);
    assert_eq!(fs::read(&file).unwrap(), before);
}

#[test]
fn historical_disconnect_cannot_mask_overlap_or_duplicate_ownership() {
    let (w, id) = started("historical-overlap");
    let p = proof(&id, true);
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    for (i, row, reason) in [
        (
            5,
            usage(5, "prior", "private-late-neighbor"),
            "unverified_codex_turn",
        ),
        (
            5,
            event(5, "task_complete", "wrong"),
            "unverified_codex_turn",
        ),
        (
            4,
            usage(4, "private-lost", "private-reappears"),
            "unverified_codex_turn",
        ),
        (
            3,
            event(3, "task_started", "private-lost"),
            "unverified_codex_turn",
        ),
        (
            12,
            usage(12, "private-lost", "private-after"),
            "unverified_codex_turn",
        ),
        (
            12,
            json!({"ordinal":12,"type":"turn_context","payload":{"turn_id":"private-lost"}}),
            "unverified_codex_turn",
        ),
        (
            7,
            usage(7, TURN, "private-lost-response"),
            "evidence_response_mismatch",
        ),
    ] {
        let mut log = turns_after_disconnect();
        log[i] = row;
        source(&w, &log);
        reject(read(&w, &id, &p, None, &[]), reason);
    }
    assert_eq!(fs::read(&file).unwrap(), before);
}
