//! T3 v4 and v5 must bind late native command results to the same attempt.
use super::super::super::timeline;
use super::super::outcomes::partial_end;
use super::*;

const CALL: &str = "exec-private-command-0001";

fn invocation(n: u64) -> Value {
    json!({"ordinal":n,"type":"response_item","timestamp_ms":100,"payload":{
        "type":"function_call","name":"shell_command","call_id":CALL,
        "arguments":"private-input","status":"completed"
    }})
}

fn done(n: u64) -> Value {
    let mut v = event(n, "item_completed", TURN);
    v["timestamp_ms"] = json!(5000);
    v["payload"]["item"] = json!({"type":"CommandExecution","id":CALL,"output":"private-success"});
    v
}

fn log() -> Vec<Value> {
    let mut log = rows();
    log[7] = invocation(7);
    log
}

fn import(w: &Workspace, id: &str, v5: bool, key: Option<&str>) -> Output {
    let p = proof(id, true);
    if !v5 {
        return read(w, id, &p, key, &[]);
    }
    let mut launch = p["run"].clone();
    launch["driverKind"] = json!("codex");
    launch["fileIndex"] = json!(0);
    let evidence = json!({
        "schema_version":5,"run_id":id,
        "thread":{"threadId":ROOT,"activeRunId":null,"runCount":7},
        "fromOrdinal":7,"toOrdinal":7,"recentRuns":[launch],"items":[p["item"]]
    });
    timeline::ingest(w, &[id.to_owned()], &evidence, &["cx.jsonl"], key)
}

fn check(dry: &Value, v5: bool, pending: u64, unknown: u64, conflicts: u64) {
    let turn = if v5 {
        &dry["turns"][0]
    } else {
        &dry["binding"]
    };
    assert_eq!(
        if v5 {
            &turn["requests"]
        } else {
            &dry["requests"]
        },
        1
    );
    assert_eq!(
        turn["codex_turn"],
        json!({"from":4,"to":8,"active_prefix":false})
    );
    assert_eq!(turn["observed_usage"]["input_tokens"], 300);
    assert_eq!(turn["observed_usage"]["output_tokens"], 100);
    assert_eq!(
        turn["native_tools"],
        json!({
            "attempts":1,"pending":pending,"unknown":unknown,"conflicts":conflicts,
            "confirmed":1-pending-unknown-conflicts
        })
    );
}

#[test]
fn late_command_replay_preserves_requests_owner_and_original_end_declaration() {
    for v5 in [false, true] {
        let (w, id) = started("turn-late-command");
        let collect = |key| import(&w, &id, v5, key);
        let mut log = log();
        source(&w, &log[..9]);
        let initial = success(collect(None));
        check(&initial, v5, 1, 0, 0);
        success(collect(initial["selection"].as_str()));
        partial_end(&w);
        let declaration = || {
            success(command(
                &w,
                &["report", "runs", &work_item("one"), "--run", &id],
            ))["runs"][0]["end_declaration"]
                .clone()
        };
        let original = declaration();
        assert_eq!(original["tool_gaps"], json!({"pending_tool_result":1}));
        let file = w.runs().join(format!("{id}.jsonl"));
        let before = fs::read_to_string(&file).unwrap();
        let previous = success(collect(None));
        log.push(done(12));
        source(&w, &log);
        reject(collect(previous["selection"].as_str()), "stale_selection");
        let preview = success(collect(None));
        check(&preview, v5, 0, 1, 0);
        assert_eq!(fs::read_to_string(&file).unwrap(), before);
        let key = Some(preview["selection"].as_str().unwrap());
        assert_eq!(success(collect(key))["events_written"], 1);
        assert_eq!(success(collect(key))["events_written"], 0);
        rebuild(&w);
        assert_eq!(
            task(&w)["outcomes"]["tools"]["results"],
            json!({"unknown":1})
        );
        assert_eq!(declaration(), original);

        // A stronger, independently joined result can arrive even later.
        log.push(
            json!({"ordinal":13,"type":"response_item","timestamp_ms":110,
            "payload":{"type":"function_call_output","call_id":CALL,"success":false}}),
        );
        source(&w, &log);
        reject(collect(key), "stale_selection");
        let next = success(collect(None));
        check(&next, v5, 0, 0, 0);
        let key = Some(next["selection"].as_str().unwrap());
        assert_eq!(success(collect(key))["events_written"], 1);
        assert_eq!(success(collect(key))["events_written"], 0);
        rebuild(&w);
        let report = task(&w);
        assert_eq!(report["outcomes"]["tools"]["results"], json!({"failed":1}));
        assert_eq!(report["tool_total_attempts"], 1);
        assert_eq!(report["tool_cumulative_time_ms"], 10);
        assert_eq!(report["request_coverage"]["observed_request_count"], 1);
        assert_eq!(report["total_tokens"], 400);
        assert_eq!(declaration(), original);
        let after = fs::read_to_string(&file).unwrap();
        assert!(after.starts_with(&before));
        assert!(!after.contains("private-"));
    }
}

#[test]
fn late_command_inside_the_next_turn_is_only_evidence_for_the_previous_attempt() {
    let (w, id) = started("command-next-turn");
    let mut rows = log();
    rows[10]["payload"]["usage"] = json!({"input_tokens":91,"output_tokens":9});
    rows[11] = done(11);
    rows[11]["payload"]["item"]["exit_code"] = json!(0);
    let next = "msg_private-unique-0002";
    let mut item = event(12, "item_completed", "next");
    item["payload"]["item"] = json!({"type":"AgentMessage","id":next});
    rows.extend([item, event(13, "task_complete", "next")]);
    source(&w, &rows);
    let p = proof(&id, true);
    let mut first = p["run"].clone();
    first["driverKind"] = json!("codex");
    first["fileIndex"] = json!(0);
    let mut second = first.clone();
    second["ordinal"] = json!(8);
    second["runId"] = json!(format!("run:thread:{ROOT}:ordinal:8"));
    let mut anchor = p["item"].clone();
    anchor["runId"] = second["runId"].clone();
    anchor["itemId"] = json!(format!("turn-item:provider:codex:native-item:{next}"));
    let evidence = json!({
        "schema_version":5,"run_id":id,
        "thread":{"threadId":ROOT,"activeRunId":null,"runCount":8},
        "fromOrdinal":7,"toOrdinal":8,"recentRuns":[first,second],"items":[p["item"],anchor]
    });
    let collect =
        |key| timeline::ingest(&w, std::slice::from_ref(&id), &evidence, &["cx.jsonl"], key);
    let dry = success(collect(None));
    check(&dry, true, 0, 0, 0);
    let neighbor = &dry["turns"][1];
    assert_eq!(
        neighbor["codex_turn"],
        json!({"from":9,"to":13,"active_prefix":false})
    );
    assert_eq!(neighbor["native_tools"]["attempts"], 0);
    assert_eq!(neighbor["requests"], 1);
    assert_eq!(neighbor["observed_usage"]["input_tokens"], 91);
    assert_eq!(neighbor["observed_usage"]["output_tokens"], 9);
    let key = Some(dry["selection"].as_str().unwrap());
    success(collect(key));
    assert_eq!(success(collect(key))["events_written"], 0);
    close(&w);
    rebuild(&w);
    let report = task(&w);
    assert_eq!(
        report["outcomes"]["tools"]["results"],
        json!({"succeeded":1})
    );
    assert_eq!(report["total_tokens"], 500);
    assert_eq!(report["tool_total_attempts"], 1);
}

#[test]
fn contradictory_command_results_remain_a_conflict_after_rebuild() {
    let (w, id) = started("turn-command-conflict");
    let mut rows = log();
    let mut completion = done(12);
    completion["payload"]["item"]["exit_code"] = json!(9);
    rows.push(completion);
    rows.push(json!({"ordinal":13,"type":"response_item",
        "payload":{"type":"function_call_output","call_id":CALL,"success":true}}));
    source(&w, &rows);
    let dry = success(import(&w, &id, false, None));
    check(&dry, false, 0, 0, 1);
    success(import(&w, &id, false, dry["selection"].as_str()));
    partial_end(&w);
    rebuild(&w);
    assert_eq!(
        task(&w)["outcomes"]["tools"]["results"],
        json!({"conflict":1})
    );
}

#[test]
fn ambiguous_late_commands_and_new_usage_fail_without_writing() {
    let (w, id) = started("turn-command-ambiguous");
    let mut valid = log();
    valid.push(done(12));
    source(&w, &valid);
    let key = success(import(&w, &id, false, None));
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let rejects = |bad: &[Value]| {
        source(&w, bad);
        reject(import(&w, &id, false, None), "unverified_codex_turn");
        reject(
            import(&w, &id, false, key["selection"].as_str()),
            "unverified_codex_turn",
        );
        assert_eq!(fs::read(&file).unwrap(), before);
    };
    for (at, field, value) in [
        (12, "thread_id", "another"),
        (12, "session_id", "another"),
        (12, "turn_id", "next"),
        (12, "root_turn_id", "next"),
        (7, "turn_id", "prior"),
        (7, "thread_id", "another"),
        (7, "call_id", "missing"),
        (7, "name", "read_file"),
        (7, "type", "custom_tool_call"),
    ] {
        let mut bad = valid.clone();
        bad[at]["payload"][field] = json!(value);
        rejects(&bad);
    }
    for tail in [
        invocation(13),
        done(13),
        usage(13, TURN, "private-new"),
        message(13, "private-other"),
    ] {
        let mut bad = valid.clone();
        bad.push(tail);
        rejects(&bad);
    }
    let mut bad = valid.clone();
    bad[12]["ordinal"] = json!(13);
    rejects(&bad);
    let mut bad = valid.clone();
    bad[12]["payload"]["item"]["call_id"] = json!("another");
    rejects(&bad);
    let mut bad = valid.clone();
    bad[12]["payload"]["item"]["status"] = json!("failed");
    bad[12]["payload"]["item"]["exit_code"] = json!(0);
    rejects(&bad);
    let mut bad = valid.clone();
    bad[12]["payload"]["turn_id"] = json!("next");
    bad[12]["payload"]["root_turn_id"] = json!("next");
    rejects(&bad);
    reject(import(&w, &id, true, None), "unverified_codex_turn");
    assert_eq!(fs::read(&file).unwrap(), before);
}
