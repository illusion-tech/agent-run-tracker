//! Independent native observations at a verified host identity.
use super::*;

fn commit(w: &Workspace, runs: &[String], proof: &Value, files: &[&str]) -> Value {
    let dry = success(ingest(w, runs, proof, files, None));
    let key = dry["selection"].as_str();
    let saved = success(ingest(w, runs, proof, files, key));
    assert_eq!(dry["turns"], saved["turns"]);
    assert_eq!(
        success(ingest(w, runs, proof, files, key))["events_written"],
        0
    );
    saved
}

fn rows(w: &Workspace, i: usize) -> Vec<Value> {
    fs::read_to_string(w.tree.join(FILES[i]))
        .unwrap()
        .lines()
        .map(|row| serde_json::from_str(row).unwrap())
        .collect()
}

fn write(w: &Workspace, i: usize, rows: &[Value]) {
    fs::write(
        w.tree.join(FILES[i]),
        rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
}

#[test]
fn full_and_partial_snapshots_of_all_three_engines_commute_and_survive_rebuild() {
    for first_full in [false, true] {
        let (w, runs, proof) = fixture("timeline-late-native-usage");
        let mut cx = rows(&w, 0);
        let mut cc = rows(&w, 1);
        let mut ag = rows(&w, 2);
        for full in [first_full, !first_full] {
            cx[2]["payload"]["usage"]["output_tokens"] = json!(full.then_some(100));
            for row in &mut cc[..2] {
                row["message"]["usage"]["output_tokens"] = json!(full.then_some(50));
            }
            ag[0]["output_tokens"] = json!(full.then_some(100));
            for (i, body) in [&cx, &cc, &ag].into_iter().enumerate() {
                write(&w, i, body);
            }
            let saved = commit(&w, &runs, &proof, &FILES);
            for (i, n) in [100, 50, 100].into_iter().enumerate() {
                assert_eq!(
                    saved["turns"][i]["observed_usage"]["output_tokens"],
                    json!((first_full || full).then_some(n))
                );
            }
        }
        // A newly visible outcome must not erase counters or create
        // an invalid observation when the row has no counters at all.
        ag[0]["output_tokens"] = Value::Null;
        ag[0]["input_tokens"] = Value::Null;
        ag[0]["status"] = json!("FAILED");
        write(&w, 2, &ag);
        let saved = commit(&w, &runs, &proof, &FILES);
        assert_eq!(saved["events_written"], 1);
        assert_eq!(saved["turns"][2]["observed_usage"]["input_tokens"], 500);
        assert_eq!(saved["turns"][2]["observed_usage"]["output_tokens"], 100);
        success(w.run(&w.tree, &["end", "--status", "succeeded"]));
        observed(&w, &runs, 4, 1200, 350);
        let frozen = snapshot(&w, &runs);
        // Changing a non-measurement field is not a native usage update.
        cc[0]["message"]["model"] = json!("other-model");
        cc[1]["message"]["model"] = json!("other-model");
        write(&w, 1, &cc);
        reject(
            ingest(&w, &runs, &proof, &FILES, None),
            "conflicting_evidence",
        );
        assert_eq!(frozen, snapshot(&w, &runs));
    }
}

#[test]
fn complementary_input_parts_and_zero_are_observations_not_replacements() {
    let (w, runs, proof) = fixture("timeline-field-conflicts");
    let mut cx = rows(&w, 0);
    let mut cc = rows(&w, 1);
    for after in [false, true] {
        cx[2]["payload"]["usage"]["input_tokens"] = json!((!after).then_some(300));
        cx[2]["payload"]["usage"]["output_tokens"] = json!(after.then_some(0));
        for row in &mut cc[..2] {
            let u = &mut row["message"]["usage"];
            u["input_tokens"] = json!((!after).then_some(20));
            u["cache_read_input_tokens"] = json!(after.then_some(40));
            u["cache_creation_input_tokens"] = json!(after.then_some(40));
            u["output_tokens"] = json!(after.then_some(0));
        }
        write(&w, 0, &cx);
        write(&w, 1, &cc);
        let saved = commit(&w, &runs, &proof, &FILES);
        if after {
            assert_eq!(saved["turns"][0]["observed_usage"]["input_tokens"], 300);
            assert_eq!(saved["turns"][1]["observed_usage"]["input_tokens"], 100);
            for i in [0, 1] {
                assert_eq!(saved["turns"][i]["observed_usage"]["output_tokens"], 0);
            }
        }
    }
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    observed(&w, &runs, 4, 1200, 200);
    cx[2]["payload"]["usage"]["output_tokens"] = json!(20);
    for row in &mut cc[..2] {
        row["message"]["usage"]["output_tokens"] = json!(30);
    }
    write(&w, 0, &cx);
    write(&w, 1, &cc);
    commit(&w, &runs, &proof, &FILES);
    observed(&w, &runs, 4, 1200, 250);
    let report = success(command(&w, &["report", "task", &work_item("one")]));
    assert_eq!(
        report["model_evidence"]["usage_conflicts"]["output_tokens"],
        2
    );
}

const SEND: &str = "I0101 01:02:03.000000 1 server.go:10] Sending user message to conversation private-ag (items=1)\n";
const LOGS: [&str; 2] = [FILES[2], "acp.log"];

fn receipt(id: &str) -> String {
    format!(
        "I0101 01:02:04.000000 2 http_helpers.go:11] URL: https://test.invalid/v1internal:streamGenerateContent?alt=sse Trace: hidden ResponseID: {id}\n"
    )
}

fn prompt(index: usize) -> Value {
    json!({"type":"USER_INPUT","step_index":index})
}

fn planner(index: usize, id: &str) -> Value {
    let mut row: Value = serde_json::from_str(ANTI).unwrap();
    row["step_index"] = json!(index);
    row["response_id"] = json!(id);
    row
}

fn acp(id: &str, ordinal: usize, last: usize) -> Value {
    let key = format!(
        "provider-instance%3Aantigravity%3Aprivate-ag%3Aturn%3A{ordinal}%3Aassistant%3Amessage%3Astep-{last}"
    );
    json!({
        "schema_version":5,"run_id":id,
        "thread":{"threadId":ROOT,"activeRunId":null,"runCount":4},
        "fromOrdinal":ordinal,"toOrdinal":ordinal,
        "recentRuns":[{"ordinal":ordinal,"runId":host(ordinal),"providerInstanceId":"antigravity",
            "status":"completed","fileIndex":0,"acpLogIndex":1}],
        "items":[item(ordinal, "antigravity", "assistant_message", &key)]
    })
}

#[test]
fn acp_identity_cannot_move_between_steps_or_attach_to_another_provider_model() {
    let (w, runs, _) = fixture("acp-identity");
    let one = &runs[2..3];
    let a = "private-first";
    let b = "private-second";
    let p = acp(&runs[2], 3, 4);
    let pad = |n: usize| json!({"type":"GENERIC","step_index":n,"status":"DONE"});
    fs::write(
        w.tree.join(LOGS[1]),
        format!("{SEND}{}{}", receipt(a), receipt(b)),
    )
    .unwrap();
    write(&w, 2, &[prompt(1), planner(2, a), pad(3), planner(4, b)]);
    commit(&w, one, &p, &LOGS);
    let frozen = snapshot(&w, one);
    assert!(!frozen[0].contains("private-"));
    write(&w, 2, &[prompt(1), pad(2), planner(3, a), planner(4, b)]);
    reject(
        ingest(&w, one, &p, &LOGS, None),
        "conflicting_response_binding",
    );
    let model = |response_id: &str| {
        json!({"source":"gemini_generate_content",
         "binding":{"instance_id":"antigravity","session_id":"private-ag","step_index":2,"response_id":response_id},
         "response":{"responseId":response_id,"modelVersion":"gemini-4-neon"}})
    };
    reject(
        evidence::evidence(&w, &runs[2], &model(b), None),
        "conflicting_response_binding",
    );
    assert_eq!(frozen, snapshot(&w, one));
    evidence::append(&w, &runs[2], &model(a));
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
}

#[test]
fn acp_requires_distinct_sends_for_two_host_launches_and_agreement_with_known_tools() {
    let (w, runs, _) = fixture("acp-sends");
    let one = &runs[2..3];
    let a = "private-first";
    let b = "private-second";
    let p = acp(&runs[2], 3, 2);
    let q = acp(&runs[2], 4, 4);
    let log = w.tree.join(LOGS[1]);
    let mut first = planner(2, a);
    let mut last = planner(4, b);
    last["tool_calls"] = json!([{"id":"private-other","name":"read_file"}]);
    let save = |first: &Value| write(&w, 2, &[prompt(1), first.clone(), prompt(3), last.clone()]);
    save(&first);
    for prefix in [SEND.to_owned(), format!("{SEND}{SEND}")] {
        fs::write(&log, format!("{prefix}{}{}", receipt(a), receipt(b))).unwrap();
        for proof in [&p, &q] {
            reject(
                ingest(&w, one, proof, &LOGS, None),
                "evidence_session_mismatch",
            );
        }
    }
    let mut mixed = p.clone();
    mixed["items"].as_array_mut().unwrap().push(item(
        3,
        "antigravity",
        "dynamic_tool",
        "provider-instance%3Aantigravity%3Aprivate-ag%3Atool%3Aprivate-other",
    ));
    fs::write(&log, format!("{SEND}{}{SEND}{}", receipt(a), receipt(b))).unwrap();
    let before = snapshot(&w, &runs);
    let preview = success(ingest(&w, one, &p, &LOGS, None));
    for token in [None, Some(preview["selection"].as_str().unwrap())] {
        reject(
            ingest(&w, one, &mixed, &LOGS, token),
            "invalid_planner_evidence",
        );
        assert_eq!(before, snapshot(&w, &runs));
    }
    first["tool_calls"] = json!([{"id":"private-same","name":"read_file"}]);
    save(&first);
    mixed["items"][1]["itemId"] = json!(
        "turn-item:provider:antigravity:native-item:provider-instance%3Aantigravity%3Aprivate-ag%3Atool%3Aprivate-unknown"
    );
    commit(&w, one, &mixed, &LOGS);
    // With the first prompt omitted from this transcript, only the
    // persistent send claim can still detect reuse of the first send.
    write(&w, 2, &[prompt(3), last.clone()]);
    fs::write(&log, format!("{SEND}{}{}", receipt(a), receipt(b))).unwrap();
    reject(ingest(&w, one, &q, &LOGS, None), "invalid_t3_timeline");
    fs::write(&log, format!("{SEND}{}{SEND}{}", receipt(a), receipt(b))).unwrap();
    commit(&w, one, &q, &LOGS);
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
}

#[test]
fn a_reconnected_rollout_consumes_one_logical_witness() {
    let (w, run) = started("rollout-reconnect");
    let repeated = CODEX
        .lines()
        .nth(1)
        .unwrap()
        .replace("\"ordinal\":1", "\"ordinal\":2");
    let mut proof = cx(&run);
    proof["to"] = json!(2);
    fs::write(w.tree.join("cx.json"), proof.to_string()).unwrap();
    fs::write(w.tree.join("cx.jsonl"), format!("{CODEX}{repeated}\n")).unwrap();
    let take = |token| collect_range(&w, &run, CX, token, None, "2");
    let dry = success(take(None));
    assert_eq!(dry["binding"]["members"], 1);
    let token = dry["selection"].as_str();
    success(take(token));
    assert_eq!(success(take(token))["events_written"], 0);
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
    let report = success(command(&w, &["report", "task", &work_item("one")]));
    assert_eq!(report["total_tokens"], 400);
    let conflict = repeated.replace("\"input_tokens\":300", "\"input_tokens\":400");
    fs::write(w.tree.join("cx.jsonl"), format!("{CODEX}{conflict}\n")).unwrap();
    reject(take(None), "invalid_native_input");
}

#[test]
fn native_tools_and_user_intervals_survive_disjoint_imports() {
    for reversed in [false, true] {
        let (w, runs, full) = fixture("ag-split-proof");
        let target = &runs[2..3];
        let mut tool = acp(&runs[2], 3, 2);
        tool["recentRuns"][0]
            .as_object_mut()
            .unwrap()
            .remove("acpLogIndex");
        tool["items"] = json!([full["items"][3]]);
        let witness = acp(&runs[2], 3, 2);
        let mut first = planner(2, "private-first");
        first["tool_calls"] = json!([]);
        let mut last = planner(4, "private-second");
        last["tool_calls"] = json!([{"id":"private-ag-tool","name":"read_file"}]);
        write(&w, 2, &[prompt(1), first.clone(), prompt(3), last.clone()]);
        fs::write(
            w.tree.join(LOGS[1]),
            format!(
                "{SEND}{}{SEND}{}",
                receipt("private-first"),
                receipt("private-second")
            ),
        )
        .unwrap();
        let mut explicit = tool.clone();
        explicit["recentRuns"][0]["steps"] =
            json!([{"position":2,"created_at_ms":1796351970000_i64}]);
        reject(
            ingest(&w, target, &explicit, &LOGS[..1], None),
            "invalid_planner_evidence",
        );
        let pair = [(&tool, &LOGS[..1]), (&witness, &LOGS[..])];
        let (a, files) = pair[usize::from(reversed)];
        commit(&w, target, a, files);
        let (b, files) = pair[usize::from(!reversed)];
        reject(ingest(&w, target, b, files, None), "invalid_t3_timeline");
        let (w, runs, _) = fixture("ag-moved-call");
        tool["run_id"] = json!(runs[2]);
        let mut moved = planner(3, "private-alternate");
        moved.as_object_mut().unwrap().remove("response_id");
        let mut entries = [planner(2, "private-first"), moved];
        for e in &mut entries {
            e["tool_calls"] = json!([{"id":"private-ag-tool","name":"read_file"}]);
        }
        if reversed {
            entries.reverse();
        }
        write(&w, 2, &[prompt(1), entries[0].clone()]);
        commit(&w, &runs[2..3], &tool, &LOGS[..1]);
        write(&w, 2, &[prompt(1), entries[1].clone()]);
        reject(
            ingest(&w, &runs[2..3], &tool, &LOGS[..1], None),
            "conflicting_response_binding",
        );
        success(command(&w, &["sync", "rebuild"]));
    }
}

#[test]
fn combined_preflight_rejects_the_return_to_a_used_run_before_either_write() {
    for missing in [false, true] {
        let (w, runs, full) = fixture("combined-segments");
        let mut one = full.clone();
        one["toOrdinal"] = json!(1);
        one["recentRuns"] = json!([full["recentRuns"][0]]);
        one["items"] = json!([full["items"][0]]);
        if missing {
            one["recentRuns"][0]["fileIndex"] = Value::Null;
            one["items"] = json!([]);
        }
        commit(
            &w,
            &runs[..1],
            &one,
            if missing { &[] } else { &FILES[..1] },
        );
        let mut p = full.clone();
        p["fromOrdinal"] = json!(2);
        p["toOrdinal"] = json!(3);
        p["run_id"] = json!(runs[1]);
        p["recentRuns"] = json!([full["recentRuns"][1],{"runId":host(3),"ordinal":3,"status":"completed","providerInstanceId":"codex","fileIndex":0}]);
        p["items"] = json!([
            full["items"][1],
            full["items"][2],
            item(3, "codex", "assistant_message", "msg_private-codex-0003")
        ]);
        fs::write(
            w.tree.join(FILES[0]),
            codex_log(1)
                + &codex_log(3)
                    .replace("private-session-3", "private-session-1")
                    .lines()
                    .skip(1)
                    .map(|line| {
                        let mut x: Value = serde_json::from_str(line).unwrap();
                        if x["ordinal"] != 0 {
                            x["ordinal"] = json!(x["ordinal"].as_u64().unwrap() + 4);
                        }
                        format!("{x}\n")
                    })
                    .collect::<String>(),
        )
        .unwrap();
        let targets = [runs[1].clone(), runs[0].clone()];
        let before = snapshot(&w, &runs);
        for selection in [
            None,
            Some("sel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ] {
            reject(
                ingest(&w, &targets, &p, &FILES[..2], selection),
                "invalid_t3_timeline",
            );
            assert_eq!(before, snapshot(&w, &runs));
        }
        commit(&w, &[runs[1].clone(), runs[3].clone()], &p, &FILES[..2]);
    }
}

fn check_message_interval(explicit: bool, with_tool: bool) {
    let (w, runs, full) = fixture("ag-message-interval");
    let targets = &runs[2..3];
    let mut p = acp(&runs[2], 3, 2);
    let launch = &mut p["recentRuns"][0];
    launch.as_object_mut().unwrap().remove("acpLogIndex");
    if explicit {
        launch["steps"] = json!([{"position":4,"created_at_ms":1796351970000_i64}]);
    }
    if with_tool {
        p["items"]
            .as_array_mut()
            .unwrap()
            .push(full["items"][3].clone());
    }
    let mut anchor = planner(2, "private-anchor");
    anchor["input_tokens"] = json!(7000);
    let mut chosen = planner(4, "private-selected");
    chosen["tool_calls"] = json!([{"id":"private-ag-tool","name":"read_file"}]);
    let pad = json!({"type":"GENERIC","step_index":3,"status":"DONE"});
    let mut transcript = [prompt(1), anchor, pad.clone(), chosen];
    // The message locates the user input. Only step 4 has a request witness.
    write(&w, 2, &transcript);
    let files = &LOGS[..1];
    let before = snapshot(&w, &runs);
    let preview = success(ingest(&w, targets, &p, files, None));
    assert_eq!(preview["turns"][0]["requests"], 1);
    assert_eq!(preview["turns"][0]["observed_usage"]["input_tokens"], 500);

    // Same evidence, but a new prompt now separates the two planner steps.
    transcript[2] = prompt(3);
    write(&w, 2, &transcript);
    for token in [None, Some(preview["selection"].as_str().unwrap())] {
        reject(
            ingest(&w, targets, &p, files, token),
            "invalid_planner_evidence",
        );
        assert_eq!(before, snapshot(&w, &runs));
    }

    transcript[2] = pad;
    write(&w, 2, &transcript);
    let saved = commit(&w, targets, &p, files);
    assert_eq!(saved["turns"][0]["requests"], 1);
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
}

#[test]
fn native_tool_selection_respects_message_intervals() {
    check_message_interval(false, true);
}

#[test]
fn explicit_planner_selection_respects_message_intervals() {
    check_message_interval(true, true);
    check_message_interval(true, false);
}

fn extend_session(w: &Workspace, n: usize, session: usize, offset: u64) -> Vec<Value> {
    rows(w, n - 1)
        .into_iter()
        .skip(1)
        .map(|row| {
            let mut row: Value = serde_json::from_str(&row.to_string().replace(
                &format!("private-session-{n}"),
                &format!("private-session-{session}"),
            ))
            .unwrap();
            row["ordinal"] = json!(row["ordinal"].as_u64().unwrap() + offset);
            row
        })
        .collect()
}

#[test]
fn timelines_preflight_all_desktop_snapshots_and_replay_shorter_prefixes() {
    let (w, runs, proof) = fixture("return-prefix");
    let early = rows(&w, 0);
    let mut full = early.clone();
    full.extend(extend_session(&w, 4, 1, 4));
    write(&w, 3, &full);
    let before = snapshot(&w, &runs);
    let dry = success(ingest(&w, &runs, &proof, &FILES, None));
    for changed in [Some(json!(301)), None] {
        let mut older = early.clone();
        let usage = older[2]["payload"]["usage"].as_object_mut().unwrap();
        if let Some(n) = changed {
            usage.insert("input_tokens".into(), n);
        } else {
            usage.remove("output_tokens");
        }
        write(&w, 0, &older);
        for token in [None, Some(dry["selection"].as_str().unwrap())] {
            reject(
                ingest(&w, &runs, &proof, &FILES, token),
                "ambiguous_usage_overlap",
            );
            assert_eq!(before, snapshot(&w, &runs));
        }
    }
    write(&w, 0, &early);
    commit(&w, &runs, &proof, &FILES);
    success(command(&w, &["sync", "rebuild"]));
    assert_eq!(commit(&w, &runs, &proof, &FILES)["events_written"], 0);
}

fn one_planner(id: &str, n: usize, tool: bool) -> Value {
    let mut p = acp(id, 3, n);
    let launch = &mut p["recentRuns"][0];
    launch.as_object_mut().unwrap().remove("acpLogIndex");
    if tool {
        p["items"] = json!([item(
            3,
            "antigravity",
            "dynamic_tool",
            &format!("provider-instance%3Aantigravity%3Aprivate-ag%3Atool%3Aprivate-call-{n}")
        )]);
    } else {
        launch["steps"] = json!([{"position":n,"created_at_ms":1796351970000_i64}]);
    }
    p
}

fn callable(n: usize) -> Value {
    let mut row = planner(n, &format!("private-response-{n}"));
    row["tool_calls"] = json!([{"id":format!("private-call-{n}"),"name":"read_file"}]);
    row
}

#[test]
fn late_response_id_on_an_unselected_step_invalidates_a_second_charge() {
    for (first, second) in [(2, 3), (3, 2)] {
        let (w, runs, _) = fixture("late-planner-response");
        let target = &runs[2..3];
        let mut transcript = [prompt(1), callable(2), callable(3)];
        transcript[2].as_object_mut().unwrap().remove("response_id");
        write(&w, 2, &transcript);
        commit(&w, target, &one_planner(&runs[2], first, true), &LOGS[..1]);
        let before = snapshot(&w, &runs);
        for tool in [true, false] {
            let p = one_planner(&runs[2], second, tool);
            write(&w, 2, &transcript);
            let dry = success(ingest(&w, target, &p, &LOGS[..1], None));
            let mut repeated = transcript.clone();
            repeated[2]["response_id"] = repeated[1]["response_id"].clone();
            write(&w, 2, &repeated);
            for key in [None, Some(dry["selection"].as_str().unwrap())] {
                reject(
                    ingest(&w, target, &p, &LOGS[..1], key),
                    "conflicting_response_binding",
                );
                assert_eq!(before, snapshot(&w, &runs));
            }
        }
        transcript[2] = callable(3);
        write(&w, 2, &transcript);
        commit(
            &w,
            target,
            &one_planner(&runs[2], second, false),
            &LOGS[..1],
        );
        success(command(&w, &["sync", "rebuild"]));
    }
}

#[test]
fn a_full_transcript_rechecks_the_user_interval_of_an_earlier_partial_import() {
    for (first, second) in [(2, 4), (4, 2)] {
        let (w, runs, _) = fixture("late-planner-interval");
        let target = &runs[2..3];
        write(&w, 2, &[callable(first)]);
        commit(&w, target, &one_planner(&runs[2], first, true), &LOGS[..1]);
        let before = snapshot(&w, &runs);
        write(&w, 2, &[prompt(1), callable(2), prompt(3), callable(4)]);
        fs::write(
            w.tree.join(LOGS[1]),
            format!(
                "{SEND}{}{SEND}{}",
                receipt("private-response-2"),
                receipt("private-response-4")
            ),
        )
        .unwrap();
        for (p, files) in [
            (one_planner(&runs[2], second, true), &LOGS[..1]),
            (one_planner(&runs[2], second, false), &LOGS[..1]),
            (acp(&runs[2], 3, second), &LOGS[..]),
        ] {
            for key in [
                None,
                Some("sel_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
            ] {
                reject(ingest(&w, target, &p, files, key), "invalid_t3_timeline");
                assert_eq!(before, snapshot(&w, &runs));
            }
        }
        write(&w, 2, &[prompt(1), callable(2), callable(4)]);
        commit(
            &w,
            target,
            &one_planner(&runs[2], second, false),
            &LOGS[..1],
        );
    }
}

#[test]
fn filling_a_same_session_gap_preserves_the_two_existing_run_boundaries() {
    for missing_header in [false, true] {
        let (w, runs, mut full) = fixture("same-session-gap");
        let mut log = rows(&w, 0);
        for n in [2, 3, 4] {
            for line in codex_log(n).lines().skip(1) {
                let mut row: Value = serde_json::from_str(
                    &line.replace(&format!("private-session-{n}"), "private-session-1"),
                )
                .unwrap();
                row["ordinal"] = json!(log.len());
                log.push(row);
            }
        }
        write(&w, 0, &log);
        let targets = [runs[0].clone(), runs[3].clone()];
        full["toOrdinal"] = json!(3);
        full["thread"]["runCount"] = json!(3);
        full["recentRuns"]=json!((1..=3).map(|n|json!({"runId":host(n),"ordinal":n,"providerInstanceId":"codex","status":"completed","fileIndex":0})).collect::<Vec<_>>());
        full["items"] = json!(
            (1..=3)
                .map(|n| item(
                    n,
                    "codex",
                    "assistant_message",
                    &format!("msg_private-codex-{n:04}")
                ))
                .collect::<Vec<_>>()
        );
        let mut sparse = full.clone();
        sparse["items"].as_array_mut().unwrap().remove(1);
        if missing_header {
            sparse["recentRuns"].as_array_mut().unwrap().remove(1);
        } else {
            sparse["recentRuns"][1]["fileIndex"] = Value::Null;
        }
        commit(&w, &targets, &sparse, &FILES[..1]);
        let saved = commit(&w, &targets, &full, &FILES[..1]);
        assert_eq!(saved["turns"][2]["run_id"], targets[1]);
        success(command(&w, &["sync", "rebuild"]));
        assert_eq!(
            commit(&w, &targets, &full, &FILES[..1])["events_written"],
            0
        );
        // Filling ordinal 2 did not give A permission to resume after B.
        let mut last = full.clone();
        last["fromOrdinal"] = json!(4);
        last["toOrdinal"] = json!(4);
        last["thread"]["runCount"] = json!(4);
        last["recentRuns"] = json!([{"runId":host(4),"ordinal":4,"providerInstanceId":"codex","status":"completed","fileIndex":0}]);
        last["items"] = json!([item(
            4,
            "codex",
            "assistant_message",
            "msg_private-codex-0004"
        )]);
        let frozen = snapshot(&w, &targets);
        reject(
            ingest(&w, &targets[..1], &last, &FILES[..1], None),
            "invalid_t3_timeline",
        );
        assert_eq!(snapshot(&w, &targets), frozen);
        let report = success(command(&w, &["report", "task", &work_item("one")]));
        // The fixture also registered two other Runs with no measurements.
        crate::assert_uncovered_total(&report, 900, 300, 2);
        last["run_id"] = json!(targets[1]);
        commit(&w, &targets[1..], &last, &FILES[..1]);
        let report = success(command(&w, &["report", "task", &work_item("one")]));
        crate::assert_uncovered_total(&report, 1200, 400, 2);
    }
}

#[test]
fn every_codex_snapshot_checks_the_shared_response_identity() {
    let (w, runs, mut proof) = fixture("snapshot-identity");
    let early = rows(&w, 0);
    let mut full = early.clone();
    full.extend(extend_session(&w, 4, 1, 4));
    write(&w, 3, &full);
    let before = snapshot(&w, &runs);
    let dry = success(ingest(&w, &runs, &proof, &FILES, None));
    for reverse in [false, true] {
        let mut files = FILES;
        if reverse {
            files.swap(0, 3);
            proof["recentRuns"][0]["fileIndex"] = json!(3);
            proof["recentRuns"][3]["fileIndex"] = json!(0);
        }
        for i in [0, 3] {
            let mut changed = if i == 0 { early.clone() } else { full.clone() };
            changed[2]["payload"]["response_id"] = json!("private-distinct");
            write(&w, i, &changed);
            for key in [None, dry["selection"].as_str()] {
                reject(
                    ingest(&w, &runs, &proof, &files, key),
                    "ambiguous_usage_overlap",
                );
                assert_eq!(before, snapshot(&w, &runs));
            }
            write(&w, i, if i == 0 { &early } else { &full });
        }
        success(ingest(&w, &runs, &proof, &files, None));
    }
}

#[test]
fn one_codex_target_checks_its_own_pending_and_stored_prefixes() {
    for prior in [0, 1, 2] {
        let (w, runs, mut proof) = fixture("own-prefix");
        let targets = &runs[..1];
        let early = rows(&w, 0);
        let mut full = early.clone();
        full.extend(extend_session(&w, 4, 1, 4));
        write(&w, 3, &full);
        let files = [FILES[0], FILES[3]];
        proof["toOrdinal"] = json!(2);
        proof["thread"]["runCount"] = json!(2);
        proof["recentRuns"]=json!((1..=2).map(|n|json!({"runId":host(n),"ordinal":n,"providerInstanceId":"codex","status":"completed","fileIndex":n-1})).collect::<Vec<_>>());
        proof["items"] = json!([
            item(1, "codex", "assistant_message", "msg_private-codex-0001"),
            item(2, "codex", "assistant_message", "msg_private-codex-0004")
        ]);
        let only = |n: usize| {
            let mut p = proof.clone();
            p["fromOrdinal"] = json!(n);
            p["toOrdinal"] = json!(n);
            p["recentRuns"] = json!([proof["recentRuns"][n - 1]]);
            p["recentRuns"][0]["fileIndex"] = json!(0);
            p["items"] = json!([proof["items"][n - 1]]);
            p
        };
        let mut current = proof.clone();
        let mut selected = &files[..];
        if prior != 0 {
            commit(&w, targets, &only(prior), &files[prior - 1..prior]);
            current = only(3 - prior);
            selected = &files[2 - prior..3 - prior];
        }
        let before = snapshot(&w, targets);
        let dry = success(ingest(&w, targets, &current, selected, None));
        let (idx, original) = if prior == 2 { (0, &early) } else { (3, &full) };
        for variant in ["amount", "identity", "missing"] {
            let mut changed = original.clone();
            let payload = &mut changed[2]["payload"];
            match variant {
                "amount" => payload["usage"]["input_tokens"] = json!(301),
                "identity" => payload["response_id"] = json!("private-distinct"),
                _ => {
                    payload["usage"]
                        .as_object_mut()
                        .unwrap()
                        .remove("output_tokens");
                }
            }
            write(&w, idx, &changed);
            for key in [None, dry["selection"].as_str()] {
                reject(
                    ingest(&w, targets, &current, selected, key),
                    "ambiguous_usage_overlap",
                );
                assert_eq!(before, snapshot(&w, targets));
            }
        }
        write(&w, idx, original);
        commit(&w, targets, &current, selected);
        success(command(&w, &["sync", "rebuild"]));
        // Combining two one-turn imports also records the wider task interval.
        if prior != 0 {
            assert_eq!(commit(&w, targets, &proof, &files)["events_written"], 2);
        }
        assert_eq!(commit(&w, targets, &proof, &files)["events_written"], 0);
    }
}

fn later_planner(id: &str, step: usize) -> Value {
    let mut p = acp(id, 4, step);
    let launch = &mut p["recentRuns"][0];
    launch.as_object_mut().unwrap().remove("acpLogIndex");
    launch["steps"] = json!([{"position":step,"created_at_ms":1796351970000_i64}]);
    p
}

#[test]
fn later_unselected_planner_response_survives_sparse_imports_and_rebuild() {
    for separate in [false, true] {
        for reverse in [false, true] {
            let (w, runs, _) = fixture_with_last("late-id-fragments", AG);
            let first = &runs[2..3];
            let next = if separate { &runs[3..4] } else { first };
            let mut no_id = callable(2);
            no_id.as_object_mut().unwrap().remove("response_id");
            let early = [prompt(1), no_id];
            let middle = [prompt(1), callable(2), callable(3)];
            let late = [prompt(4), planner(5, "private-response-2")];
            let p = one_planner(&first[0], 2, true);
            let q = one_planner(&first[0], 3, false);
            let r = later_planner(&next[0], 5);
            write(&w, 2, &early);
            commit(&w, first, &p, &LOGS[..1]);
            let mut batches = [(first, &q, &middle[..]), (next, &r, &late[..])];
            if reverse {
                batches.reverse();
            }
            let [(target, plan, rows), (other, conflict, later)] = batches;
            write(&w, 2, rows);
            commit(&w, target, plan, &LOGS[..1]);
            success(command(&w, &["sync", "rebuild"]));
            let frozen = snapshot(&w, &runs);
            assert!(!frozen.join("").contains("private-"));
            write(&w, 2, later);
            reject(
                ingest(&w, other, conflict, &LOGS[..1], None),
                "conflicting_response_binding",
            );
            assert_eq!(snapshot(&w, &runs), frozen);
        }
    }
}

#[test]
fn a_later_user_boundary_splits_even_disjoint_planner_fragments() {
    for reverse in [false, true] {
        let (w, runs, _) = fixture("split-input");
        let target = &runs[2..3];
        let mut batches = [(2, vec![callable(2)]), (4, vec![prompt(3), callable(4)])];
        if reverse {
            batches.reverse();
        }
        let [(first, initial), (next, other)] = batches;
        write(&w, 2, &initial);
        commit(
            &w,
            target,
            &one_planner(&target[0], first, true),
            &LOGS[..1],
        );
        success(command(&w, &["sync", "rebuild"]));
        let before = snapshot(&w, target);
        write(&w, 2, &other);
        for tool in [true, false] {
            reject(
                ingest(
                    &w,
                    target,
                    &one_planner(&target[0], next, tool),
                    &LOGS[..1],
                    None,
                ),
                "invalid_t3_timeline",
            );
            assert_eq!(before, snapshot(&w, target));
        }
    }
}

#[test]
fn one_user_interval_cannot_be_split_when_a_later_step_was_imported_first() {
    for separate in [false, true] {
        let (w, runs, _) = fixture_with_last("shared-input", AG);
        let first = &runs[2..3];
        let next = if separate { &runs[3..4] } else { first };
        write(&w, 2, &[callable(4)]);
        commit(&w, next, &later_planner(&next[0], 4), &LOGS[..1]);
        success(command(&w, &["sync", "rebuild"]));
        let frozen = snapshot(&w, &runs);
        write(
            &w,
            2,
            &[
                prompt(1),
                callable(2),
                json!({"type":"GENERIC","step_index":3,"status":"DONE"}),
                callable(4),
            ],
        );
        for tool in [false, true] {
            reject(
                ingest(
                    &w,
                    first,
                    &one_planner(&first[0], 2, tool),
                    &LOGS[..1],
                    None,
                ),
                "invalid_t3_timeline",
            );
            assert_eq!(snapshot(&w, &runs), frozen);
        }
    }
}

#[test]
fn explicit_steps_also_check_tools_disclosed_for_an_earlier_response() {
    let (w, runs, _) = fixture("explicit-ambiguous-tool");
    let first = &runs[2..3];
    write(&w, 2, &[prompt(1), planner(2, "private-response-2")]);
    commit(&w, first, &one_planner(&first[0], 2, false), &LOGS[..1]);
    let frozen = snapshot(&w, &runs);
    let mut p = callable(3);
    p["tool_calls"] = callable(2)["tool_calls"].clone();
    write(&w, 2, &[prompt(1), callable(2), p]);
    reject(
        ingest(
            &w,
            first,
            &one_planner(&first[0], 3, false),
            &LOGS[..1],
            None,
        ),
        "conflicting_response_binding",
    );
    assert_eq!(snapshot(&w, &runs), frozen);
}

#[test]
fn offline_prefix_conflicts_fail_in_both_database_orders() {
    let (w, runs, template) = fixture("offline-t3-prefix");
    let single = |n: usize| {
        let mut p = template.clone();
        p["run_id"] = json!(runs[n - 1]);
        p["fromOrdinal"] = json!(n);
        p["toOrdinal"] = json!(n);
        p["recentRuns"] = json!([template["recentRuns"][n - 1]]);
        p["recentRuns"][0]["fileIndex"] = json!(0);
        p["items"] = json!([item(
            n,
            "codex",
            "assistant_message",
            &format!("msg_private-codex-{n:04}")
        )]);
        p
    };
    let mut full = rows(&w, 0);
    full.extend(extend_session(&w, 4, 1, 4));
    full[2]["payload"]["response_id"] = json!("private-offline-conflict");
    write(&w, 3, &full);
    let path = w.runs().join(format!("{}.jsonl", runs[0]));
    let before = fs::read(&path).unwrap();
    commit(&w, &runs[..1], &single(1), &FILES[..1]);
    let first = fs::read(&path).unwrap();
    fs::write(&path, before).unwrap();
    commit(&w, &runs[3..], &single(4), &FILES[3..]);
    success(command(&w, &["validate"]));
    fs::write(path, first).unwrap();
    reject_offline_pair(&w, &runs[0], &runs[3], "ambiguous_usage_overlap");
}

#[test]
fn an_offline_merge_cannot_reuse_a_planner_response_disclosed_in_a_fragment() {
    let (w, runs, _) = fixture_with_last("offline-t3-planner", AG);
    let path = w.runs().join(format!("{}.jsonl", runs[2]));
    let before = fs::read(&path).unwrap();
    let mut absent = callable(2);
    absent.as_object_mut().unwrap().remove("response_id");
    write(&w, 2, &[prompt(1), absent]);
    commit(&w, &runs[2..3], &one_planner(&runs[2], 2, true), &LOGS[..1]);
    write(&w, 2, &[prompt(1), callable(2), callable(3)]);
    commit(
        &w,
        &runs[2..3],
        &one_planner(&runs[2], 3, false),
        &LOGS[..1],
    );
    let first = fs::read(&path).unwrap();
    fs::write(&path, before).unwrap();
    write(&w, 2, &[prompt(4), planner(5, "private-response-2")]);
    commit(&w, &runs[3..], &later_planner(&runs[3], 5), &LOGS[..1]);
    success(command(&w, &["validate"]));
    fs::write(path, first).unwrap();
    reject_offline_pair(&w, &runs[2], &runs[3], "conflicting_response_binding");
}
