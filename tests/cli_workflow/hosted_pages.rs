//! Synthetic host pages only. Compare the public result with the v5 reader.
use super::*;
use crate::diagnostics::check_receipt;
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
    pages_in_scope(w, input, sources, runs, key, None)
}

fn pages_in_scope(
    w: &Workspace,
    input: &Value,
    sources: &[(&str, &str)],
    runs: &[String],
    key: Option<&str>,
    checkpoint: Option<(&str, &str)>,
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
    if let Some((first, last)) = checkpoint {
        cmd.args(["--checkpoint", first, last]);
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

// Each invocation closes during the following turn. An independent final
// turn has no incoming result and no invocation of its own.
fn consecutive_commands(nested: bool, independent: bool) -> (Value, String) {
    let calls = if nested { 1 } else { 2 };
    let count = calls + 1 + usize::from(independent);
    let mut input = sample();
    input["toOrdinal"] = json!(count + 1);
    input["pages"][0]["thread"]["runCount"] = json!(count + 1);
    let sample: Vec<Value> = LOG
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    let mut rows = vec![sample[0].clone()];
    let mut late = None;
    for i in 0..count {
        let ordinal = i + 2;
        let run = format!("run:thread:demo:ordinal:{ordinal}");
        let message = format!("msg_example{ordinal:010}");
        let item = format!("turn-item:provider:codex:native-item:{message}");
        if i > 0 {
            let page = &mut input["pages"][0];
            page["recentRuns"].as_array_mut().unwrap().push(json!({
                "ordinal":ordinal,"runId":run,"providerInstanceId":"studio","status":"completed"
            }));
            page["items"].as_array_mut().unwrap().push(json!({
                "runId":run,"itemId":item,"type":"assistant_message"
            }));
            input["bindings"].as_array_mut().unwrap().push(json!({
                "ordinal":ordinal,"driverKind":"codex","source":"cx",
                "sessionId":"example-session","itemId":item
            }));
        }
        let mut turn = sample[1..].to_vec();
        for row in &mut turn {
            row["payload"]["turn_id"] = json!(format!("turn-{i}"));
            row["payload"]["root_turn_id"] = row["payload"]["turn_id"].clone();
        }
        turn[1]["payload"]["response_id"] = json!(format!("resp_private-{i}"));
        turn[1]["payload"]["usage"] = json!({"input_tokens":30+i,"output_tokens":5+i});
        turn[2]["payload"]["item"]["id"] = json!(message);
        rows.extend_from_slice(&turn[..2]);
        rows.extend(late.take());
        if i < calls {
            let command = format!("exec-private-command-{i:04}");
            let mut completion = turn[2].clone();
            completion["payload"]["item"] =
                json!({"type":"CommandExecution","id":command,"exit_code":0});
            let call = if nested {
                input["pages"][0]["items"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!({
                        "runId":run,"type":"command_execution",
                        "itemId":format!("turn-item:provider:codex:native-item:{command}")
                    }));
                completion["payload"]
                    .as_object_mut()
                    .unwrap()
                    .remove("root_turn_id");
                completion["payload"]["item"]["source"] = json!("unified_exec_startup");
                completion["payload"]["item"]["process_id"] = json!("12345");
                json!({"type":"custom_tool_call","name":"exec","id":"ctc_private-script",
                    "status":"completed","call_id":"call_private-script","input":"private-input"})
            } else {
                json!({"type":"function_call","name":"shell_command","call_id":command,"arguments":"{}"})
            };
            rows.push(json!({"type":"response_item","payload":call}));
            late = Some(completion);
        }
        rows.extend_from_slice(&turn[2..]);
    }
    let mut log = String::new();
    for (n, row) in rows.iter_mut().enumerate() {
        row["ordinal"] = json!(n);
        log.push_str(&format!("{row}\n"));
    }
    (input, log)
}

fn check_consecutive_commands(nested: bool) {
    let (w, id) = started("pages-consecutive-commands");
    let runs = [id];
    let sources = [("cx", "t3-codex.jsonl")];
    let (input, log) = consecutive_commands(nested, false);
    fs::write(w.tree.join(sources[0].1), &log).unwrap();
    let before = snapshot(&w, &runs);
    let plan = success(pages(&w, &input, &sources, &[], None));
    assert_eq!(plan["required_runs"], 1);
    assert_eq!(plan["gaps"], json!([]));
    let dry = success(pages(&w, &input, &sources, &runs, None));
    let key = Some(dry["selection"].as_str().unwrap());
    let turns = dry["turns"].as_array().unwrap();
    let bounds = if nested {
        vec![(1, 5), (6, 10)]
    } else {
        vec![(1, 5), (6, 11), (12, 16)]
    };
    assert_eq!(turns.len(), bounds.len());
    for (i, (turn, (from, to))) in turns.iter().zip(bounds).enumerate() {
        assert_eq!(turn["ordinal"], i + 2);
        assert_eq!(
            turn["codex_turn"],
            json!({"from":from,"to":to,"active_prefix":false})
        );
        assert_eq!(turn["requests"], 1);
        assert_eq!(turn["observed_usage"]["input_tokens"], 30 + i);
        assert_eq!(turn["observed_usage"]["output_tokens"], 5 + i);
        let attempts = usize::from(i + 1 < turns.len());
        let pending = usize::from(nested && i == 0);
        assert_eq!(
            turn["native_tools"],
            json!({"attempts":attempts,"pending":pending,
            "confirmed":attempts-pending,"unknown":0,"conflicts":0})
        );
        assert_eq!(
            turn["unlinked_command_completions"].as_u64(),
            (nested && i == 0).then_some(1)
        );
    }
    if nested {
        // A later selection cannot borrow an activity without its owner's binding.
        let mut missing = input.clone();
        missing["bindings"].as_array_mut().unwrap().remove(0);
        reject(
            pages(&w, &missing, &sources, &[], None),
            "unverified_codex_turn",
        );
        reject(
            pages(&w, &missing, &sources, &runs, key),
            "unverified_codex_turn",
        );
        let mut other = input.clone();
        other["bindings"][1]["source"] = json!("copy");
        fs::write(w.tree.join("copy.jsonl"), &log).unwrap();
        let snapshots = [sources[0], ("copy", "copy.jsonl")];
        for targets in [&[][..], &runs[..]] {
            reject(
                pages(&w, &other, &snapshots, targets, None),
                "unverified_codex_turn",
            );
        }
        let mut foreign = input.clone();
        foreign["pages"][0]["recentRuns"][1]["providerInstanceId"] = json!("other");
        reject(
            pages(&w, &foreign, &sources, &[], None),
            "unverified_codex_turn",
        );
    } else {
        // With only C selected, B is still a valid owner. Neither a forged
        // completion from A nor a hole between A and its result can prove B.
        let mut last = input.clone();
        last["fromOrdinal"] = json!(4);
        last["bindings"].as_array_mut().unwrap().drain(..2);
        success(pages(&w, &last, &sources, &[], None));
        let lines: Vec<Value> = log
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        for hole in [false, true] {
            let mut bad = lines.clone();
            if hole {
                bad.remove(7);
            } else {
                bad[8]["payload"]["thread_id"] = json!("another");
            }
            fs::write(
                w.tree.join(sources[0].1),
                bad.iter().map(|r| format!("{r}\n")).collect::<String>(),
            )
            .unwrap();
            reject(
                pages(&w, &last, &sources, &[], None),
                "unverified_codex_turn",
            );
        }
        fs::write(w.tree.join(sources[0].1), log).unwrap();
    }
    assert_eq!(snapshot(&w, &runs), before);
    let collect = || success(pages(&w, &input, &sources, &runs, key));
    assert_eq!(collect()["turns"], dry["turns"]);
    assert_eq!(collect()["events_written"], 0);
    assert!(!snapshot(&w, &runs)[0].contains("private-"));
}

#[test]
fn a_verified_nested_completion_during_the_next_turn_stays_with_its_owner() {
    check_consecutive_commands(true);
}

#[test]
fn consecutive_late_completions_leave_each_historical_owner_verifiable() {
    check_consecutive_commands(false);
}

// A's nested completion arrives during B. C is a separate complete root.
pub(in super::super) fn independent_c() -> (Value, Value, String) {
    let (mut ab, log) = consecutive_commands(true, true);
    let mut c = ab.clone();
    c["fromOrdinal"] = json!(4);
    c["bindings"].as_array_mut().unwrap().drain(..2);
    ab["toOrdinal"] = json!(3);
    ab["bindings"].as_array_mut().unwrap().pop();
    (ab, c, log)
}

fn assert_independent_c(dry: &Value) {
    let turns = dry["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 1);
    let c = &turns[0];
    assert_eq!(c["ordinal"], 4);
    assert_eq!(
        c["codex_turn"],
        json!({"from":11,"to":14,"active_prefix":false})
    );
    assert_eq!(c["requests"], 1);
    assert_eq!(c["observed_usage"]["input_tokens"], 32);
    assert_eq!(c["observed_usage"]["output_tokens"], 7);
    assert_eq!(c["native_tools"]["attempts"], 0);
    assert!(c.get("unlinked_command_completions").is_none());
}

#[test]
fn independent_c_pages_need_no_unselected_nested_proof() {
    let (w, id) = started("independent-c-pages");
    let runs = [id];
    let (_, c, log) = independent_c();
    let sources = [("cx", "cx.jsonl")];
    fs::write(w.tree.join("cx.jsonl"), log).unwrap();
    let before = snapshot(&w, &runs);
    let plan = success(pages(&w, &c, &sources, &[], None));
    assert_eq!(plan["required_runs"], 1);
    assert_eq!(plan["gaps"], json!([]));
    let import = |key| success(pages(&w, &c, &sources, &runs, key));
    let dry = import(None);
    assert_independent_c(&dry);
    assert_eq!(snapshot(&w, &runs), before);
    let key = dry["selection"].as_str().unwrap();
    assert_eq!(import(Some(key))["turns"], dry["turns"]);
    assert_eq!(import(Some(key))["events_written"], 0);
}

#[test]
fn independent_c_cannot_rely_on_an_unverified_intervening_root() {
    let (w, id) = started("unverified-history");
    let runs = [id];
    let (_, c, nested) = independent_c();
    let rows = |log: &str| {
        log.lines()
            .map(|l| serde_json::from_str::<Value>(l).unwrap())
            .collect::<Vec<_>>()
    };
    let history = rows(&nested);
    let before = snapshot(&w, &runs);
    let rejects = |log: &[Value]| {
        fs::write(
            w.tree.join("cx.jsonl"),
            log.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        for targets in [&[][..], &runs[..]] {
            reject(
                pages(&w, &c, &[("cx", "cx.jsonl")], targets, None),
                "unverified_codex_turn",
            );
        }
    };

    // B's own late command now lands in C. Without A's local activity
    // the B window cannot establish ownership of this second completion.
    let mut chained = rows(&consecutive_commands(false, false).1);
    for i in [3, 8] {
        chained[i] = history[i].clone();
    }
    rejects(&chained);

    // B must also be independently verified to isolate a disconnect (#194).
    let mut interrupted = history.clone();
    let mut lost = history[6].clone();
    lost["payload"]["turn_id"] = json!("private-lost");
    lost["payload"]["root_turn_id"] = json!("private-lost");
    interrupted.insert(6, lost);
    for (n, row) in interrupted.iter_mut().enumerate() {
        row["ordinal"] = json!(n);
    }
    rejects(&interrupted);

    // Continue to reject conflicting identity and missing ordinals.
    let mut wrong_thread = history.clone();
    wrong_thread[8]["payload"]["thread_id"] = json!("other");
    rejects(&wrong_thread);
    let mut claims_c = history.clone();
    claims_c[8]["payload"]["root_turn_id"] = json!("turn-2");
    rejects(&claims_c);
    let mut hole = history;
    hole.remove(7);
    rejects(&hole);
    assert_eq!(snapshot(&w, &runs), before);
}

#[test]
fn independent_c_checkpoint_keeps_the_original_nested_attempt_pending() {
    let (w, id) = started("independent-c-checkpoint");
    let runs = [id];
    let (ab, c, log) = independent_c();
    let source = w.tree.join("cx.jsonl");
    let import = |input: &Value, key: Option<&str>| {
        success(pages_in_scope(
            &w,
            input,
            &[("cx", "cx.jsonl")],
            &runs,
            key,
            Some(("2", "4")),
        ))
    };
    fs::write(
        &source,
        log.split_inclusive('\n').take(11).collect::<String>(),
    )
    .unwrap();
    let first = import(&ab, None);
    assert_eq!(first["turns"][0]["native_tools"]["pending"], 1);
    assert_eq!(first["turns"][0]["unlinked_command_completions"], 1);
    import(&ab, first["selection"].as_str());
    assert_eq!(
        checkpoint::progress(&w, &runs[0])["unconfirmed"],
        json!([{"first":4,"last":4}])
    );
    let prefix = snapshot(&w, &runs);
    fs::write(&source, log).unwrap();
    let dry = import(&c, None);
    assert_independent_c(&dry);
    assert_eq!(snapshot(&w, &runs), prefix);
    let key = dry["selection"].as_str().unwrap();
    assert_eq!(import(&c, Some(key))["turns"], dry["turns"]);
    let saved = snapshot(&w, &runs);
    let added = saved[0].strip_prefix(&prefix[0]).unwrap();
    let new_requests = added
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|event| event["event_type"] == "request_completed")
        .count();
    assert_eq!(new_requests, 1);
    for input in [&ab, &c] {
        let replay = import(input, None);
        assert_eq!(
            import(input, replay["selection"].as_str())["events_written"],
            0
        );
    }
    assert_eq!(snapshot(&w, &runs), saved);
    let report = success(command(&w, &["report", "task", &work_item("one")]));
    assert_eq!(report["tool_total_attempts"], 1);
    assert_eq!(report["outcomes"]["tools"]["results"], json!({"pending":1}));
    assert_eq!(report["request_coverage"]["observed_request_count"], 3);
}

#[test]
fn command_completion_on_either_side_of_task_complete_keeps_the_shipped_turn() {
    for late in [true, false] {
        let (w, id) = started("pages-command");
        let mut rows: Vec<Value> = LOG
            .lines()
            .map(|s| serde_json::from_str(s).unwrap())
            .collect();
        let call = "exec-example0000000001";
        rows.insert(
            3,
            json!({"type":"response_item","payload":{
                "type":"function_call","name":"shell_command","call_id":call,"arguments":"{}"
            }}),
        );
        rows.insert(
            if late { 6 } else { 5 },
            json!({"type":"event_msg","payload":{
                "type":"item_completed","thread_id":"example-session","turn_id":"turn-A",
                "root_turn_id":"turn-A","item":{"type":"CommandExecution","id":call}
            }}),
        );
        for (n, row) in rows.iter_mut().enumerate() {
            row["ordinal"] = json!(n);
        }
        let source = [("cx", "t3-codex.jsonl")];
        fs::write(
            w.tree.join(source[0].1),
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
        let input = sample();
        let runs = [id];
        let before = snapshot(&w, &runs);
        let plan = success(pages(&w, &input, &source, &[], None));
        assert_eq!(plan["required_runs"], 1);
        assert_eq!(plan["gaps"], json!([]));
        let collect = |key| pages(&w, &input, &source, &runs, key);
        let dry = success(collect(None));
        assert_eq!(snapshot(&w, &runs), before);
        let turn = &dry["turns"][0];
        assert_eq!(turn["codex_turn"]["to"], if late { 5 } else { 6 });
        assert_eq!(turn["requests"], 1);
        assert_eq!(turn["observed_usage"]["input_tokens"], 30);
        assert_eq!(turn["observed_usage"]["output_tokens"], 5);
        assert_eq!(
            turn["native_tools"],
            json!({
                "attempts":1,"confirmed":0,"unknown":1,"pending":0,"conflicts":0
            })
        );
        let key = Some(dry["selection"].as_str().unwrap());
        assert_eq!(success(collect(key))["turns"], dry["turns"]);
        assert_eq!(success(collect(key))["events_written"], 0);
        assert!(!snapshot(&w, &runs)[0].contains(call));
    }
}

#[test]
fn a_late_nested_command_needs_its_local_activity_and_cannot_settle_a_script() {
    let (w, id) = started("pages-nested-command");
    let runs = [id];
    let mut input = sample();
    let page = &mut input["pages"][0];
    let native = "exec-private-nested-0001";
    let item = json!({"type":"command_execution","runId":page["recentRuns"][0]["runId"],
        "itemId":format!("turn-item:provider:codex:native-item:{native}")});
    page["items"].as_array_mut().unwrap().push(item);
    let files = [("cx", "t3-codex.jsonl")];
    let mut rows: Vec<Value> = LOG
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    rows.insert(
        3,
        json!({"type":"response_item","payload":{
            "type":"custom_tool_call","id":"ctc_private-script","name":"exec",
            "status":"completed","call_id":"call_private-script","input":"private-input"
        }}),
    );
    rows.push(json!({"type":"event_msg","payload":{
        "type":"item_completed","thread_id":"example-session","turn_id":"turn-A",
        "item":{"type":"CommandExecution","id":native,"source":"unified_exec_startup",
                "process_id":"12345","status":"completed","exit_code":0}
    }}));
    let write = |rows: &[Value]| {
        let mut log = String::new();
        for (n, mut row) in rows.iter().cloned().enumerate() {
            row["ordinal"] = json!(n);
            log.push_str(&format!("{row}\n"));
        }
        fs::write(w.tree.join(files[0].1), log).unwrap();
    };
    write(&rows);
    let before = snapshot(&w, &runs);
    let plan = |p: &Value| pages(&w, p, &files, &[], None);
    let collect = |key| pages(&w, &input, &files, &runs, key);
    assert_eq!(success(plan(&input))["required_runs"], 1);
    let dry = success(collect(None));
    let turn = &dry["turns"][0];
    assert_eq!(turn["unlinked_command_completions"], 1);
    assert_eq!(turn["requests"], 1);
    assert_eq!(turn["observed_usage"]["input_tokens"], 30);
    assert_eq!(turn["observed_usage"]["output_tokens"], 5);
    assert_eq!(turn["codex_turn"]["to"], 5);
    assert_eq!(
        turn["native_tools"],
        json!({
            "attempts":1,"pending":1,"confirmed":0,"unknown":0,"conflicts":0
        })
    );
    let key = Some(dry["selection"].as_str().unwrap());
    reject(plan(&sample()), "unverified_codex_turn");
    for (field, other) in [
        ("visibility", "inherited"),
        ("type", "dynamic_tool"),
        ("runId", "run:thread:demo:ordinal:1"),
    ] {
        let mut wrong = input.clone();
        wrong["pages"][0]["items"][1][field] = json!(other);
        reject(plan(&wrong), "unverified_codex_turn");
    }
    for (field, other) in [
        ("source", "other"),
        ("process_id", ""),
        ("call_id", "call_private-script"),
    ] {
        let mut wrong = rows.clone();
        wrong[6]["payload"]["item"][field] = json!(other);
        write(&wrong);
        reject(plan(&input), "unverified_codex_turn");
    }
    let mut wrong = rows.clone();
    wrong[3]["payload"]["turn_id"] = json!("turn-B");
    write(&wrong);
    reject(plan(&input), "unverified_codex_turn");
    let mut changed = rows.clone();
    changed[6]["payload"]["item"]["exit_code"] = json!(1);
    write(&changed);
    reject(collect(key), "stale_selection");
    write(&rows);
    assert_eq!(snapshot(&w, &runs), before);
    assert_eq!(success(collect(key))["turns"], dry["turns"]);
    assert_eq!(success(collect(key))["events_written"], 0);
    assert!(!snapshot(&w, &runs)[0].contains("private-"));
}

#[test]
fn shipped_sample_plans_without_a_repository_and_cannot_confirm() {
    let w = Workspace::new("pages-sample");
    fs::write(w.tree.join("t3-codex.jsonl"), LOG).unwrap();
    let input = sample();
    let files = [("cx", "t3-codex.jsonl")];
    let plan = success(pages(&w, &input, &files, &[], None));
    check_receipt(&["ingest", "t3"], &["pages", "plan"], &plan);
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
    let out = w
        .command(&w.tree)
        .args(["ingest", "private-path", "--source", "cx", "private-log"])
        .output()
        .unwrap();
    assert!(!String::from_utf8_lossy(&out.stderr).contains("private-"));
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
    check_receipt(&["ingest", "t3"], &["pages"], &dry);
    check_receipt(&["ingest", "t3"], &["evidence_file"], &existing);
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
    let lock =
        agent_run_tracker::write::acquire_run_write_lock(&w.data, "demo", MONTH, &runs[1]).unwrap();
    let out = pages(&w, &input, &sources, &runs, key);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    // acquire_run_write_lock has no ingest guard to prove its owner.
    assert_eq!(diag["code"], "lock_unverified", "{diag}");
    assert_eq!(diag["outcome"], "partial");
    assert_eq!(diag["retry"], "verify_target");
    assert_eq!(
        diag["steps"]["targets"],
        json!({"completed":1,"failed_index":1,"not_started":2})
    );
    assert!(!diag.to_string().contains(&runs[1]));
    let after = snapshot(&w, &runs);
    assert_ne!(after[0], before[0]);
    assert_eq!(&after[1..], &before[1..]);
    drop(lock);
    let written = success(pages(&w, &input, &sources, &runs, key));
    check_receipt(&["ingest", "t3"], &["pages", "expect_selection"], &written);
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
    let path = w.tree.join(FILES[2]);
    let original = fs::read_to_string(&path).unwrap();
    let mut rows: Vec<Value> = original
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let write = |rows: &[Value]| {
        fs::write(
            &path,
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
    };
    rows[0]["source"] = json!("USER");
    write(&rows);
    reject(pages(&w, &p, &files, &[], None), "invalid_planner_evidence");
    rows[0]["source"] = json!("MODEL");
    rows[0]["response_id"] = json!("private-duplicate");
    rows[2]["response_id"] = json!("private-duplicate");
    write(&rows);
    for index in [0, 2] {
        p["bindings"][0]["steps"][0]["position"] = rows[index]["step_index"].clone();
        let err = rejection(pages(&w, &p, &files, &[], None));
        assert_eq!(err["code"], "conflicting_response_binding");
        assert_eq!(err["ordinal"], 3);
    }
    fs::write(&path, original).unwrap();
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
fn planner_requests_belong_to_the_native_session_across_named_instances() {
    let (w, runs, v5) = fixture_with_last("pages-ag-claim", AG);
    let sources = [("ag", FILES[2])];
    let mut p = json!({"schema_version":1,"fromOrdinal":3,"toOrdinal":4,
        "pages":[{"thread":v5["thread"],"recentRuns":[],"items":[]}],"bindings":[]});
    for (n, instance) in [(3, "private-blue"), (4, "private-green")] {
        p["pages"][0]["recentRuns"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "ordinal":n,"runId":host(n),"status":"completed","providerInstanceId":instance
            }));
        p["pages"][0]["items"].as_array_mut().unwrap().push(item(
            n,
            "antigravity",
            "dynamic_tool",
            &format!("provider-instance%3A{instance}%3Aprivate-ag%3Atool%3Aprivate-ag-tool"),
        ));
        p["bindings"].as_array_mut().unwrap().push(json!({
            "ordinal":n,"driverKind":"antigravity","source":"ag"
        }));
    }
    let before = snapshot(&w, &runs);
    reject(
        pages(&w, &p, &sources, &runs[2..], None),
        "conflicting_host_claim",
    );
    let err = rejection(pages(&w, &p, &sources, &[], None));
    assert_eq!(err["code"], "conflicting_host_claim");
    assert_eq!(err["ordinal"], 4);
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
fn page_local_evidence_must_agree_before_filtering_or_confirming() {
    let (w, id) = started("pages-conflict");
    let runs = [id];
    fs::write(w.tree.join("private-cx"), LOG).unwrap();
    let files = [("cx", "private-cx")];
    let mut p = sample();
    p["pages"][0]["thread"]["runCount"] = json!(3);
    let before = snapshot(&w, &runs);
    let preview = success(pages(&w, &p, &files, &runs, None));
    let key = preview["selection"].as_str();
    let mut old = sample()["pages"][0].take();
    old["items"][0]["visibility"] = json!("local");
    p["pages"].as_array_mut().unwrap().push(old);
    assert_eq!(success(pages(&w, &p, &files, &runs, None)), preview);
    let invalid = |input: &Value| {
        for out in [
            pages(&w, input, &files, &[], None),
            pages(&w, input, &files, &runs, key),
        ] {
            let err = rejection(out);
            assert_eq!(err["code"], "unverified_t3_item");
            assert_eq!(err["ordinal"], 2);
        }
        assert_eq!(snapshot(&w, &runs), before);
    };
    for visibility in ["inherited", "synthetic"] {
        let mut conflict = p.clone();
        conflict["pages"][0]["items"][0]["visibility"] = json!(visibility);
        invalid(&conflict);
    }
    let mut unassigned = p.clone();
    unassigned["pages"][0]["items"][0]["runId"] = Value::Null;
    invalid(&unassigned);
    let mut active = p.clone();
    active["pages"][1]["thread"]["activeRunId"] =
        active["pages"][1]["recentRuns"][0]["runId"].clone();
    invalid(&active);
    p["pages"][0]["items"] = json!([]);
    p["pages"][1]["recentRuns"] = json!([]);
    p["pages"][1]["thread"]["runCount"] = json!(1);
    invalid(&p);
}

#[test]
fn a_second_claude_message_cannot_disappear_under_an_invalid_launch_id() {
    let (w, runs, v5) = fixture("pages-claude-id");
    let mut header = v5["recentRuns"][1].clone();
    header.as_object_mut().unwrap().remove("fileIndex");
    let second = item(
        2,
        "claudeAgent",
        "assistant_message",
        "msg_private-other%3Atext%3A0",
    );
    let mut p = json!({"schema_version":1,"fromOrdinal":2,"toOrdinal":2,
        "pages":[{"thread":v5["thread"],"recentRuns":[header],"items":[v5["items"][1],second]}],
        "bindings":[{"ordinal":2,"source":"cc"}]});
    let sources = [("cc", FILES[1])];
    let before = snapshot(&w, &runs);
    let preview = success(pages(&w, &p, &sources, &runs[1..2], None));
    assert_eq!(preview["turns"][0]["requests"], 2);
    for invalid in [
        host(2).replace(ROOT, "other"),
        host(2).replace("private", "priv%61te"),
        host(5),
    ] {
        p["pages"][0]["items"][1]["runId"] = json!(invalid);
        reject(pages(&w, &p, &sources, &[], None), "unverified_t3_item");
        reject(
            pages(&w, &p, &sources, &runs[1..2], None),
            "unverified_t3_item",
        );
    }
    assert_eq!(snapshot(&w, &runs), before);
}

#[test]
fn older_headers_are_checked_before_dropping_open_launches() {
    let w = Workspace::new("pages-old");
    fs::write(w.tree.join("private-cx"), LOG).unwrap();
    let files = [("cx", "private-cx")];
    let mut p = sample();
    p["fromOrdinal"] = json!(1);
    let id = "run:thread:demo:ordinal:1";
    p["pages"].as_array_mut().unwrap().push(json!({
        "thread":{"threadId":"demo","runCount":1,"activeRunId":id},
        "recentRuns":[{"ordinal":1,"runId":id,"providerInstanceId":"studio","status":"running"}]
    }));
    let plan = success(pages(&w, &p, &files, &[], None));
    assert_eq!(
        plan["gaps"],
        json!([{"ordinal":1,"reason":"missing_launch"}])
    );
    for (field, value) in [("status", "unknown"), ("providerInstanceId", "")] {
        let mut bad = p.clone();
        bad["pages"][1]["recentRuns"][0][field] = json!(value);
        let err = rejection(pages(&w, &bad, &files, &[], None));
        assert_eq!(err["code"], "unverified_t3_item");
        assert_eq!(err["ordinal"], 1);
    }
}

#[test]
fn unmeasured_launches_share_only_the_verified_driver_of_the_same_instance() {
    let (w, id) = started("pages-driver");
    fs::write(w.tree.join("private-cx"), LOG).unwrap();
    let files = [("cx", "private-cx")];
    let mut p = sample();
    p["fromOrdinal"] = json!(1);
    p["toOrdinal"] = json!(3);
    p["pages"][0]["thread"]["runCount"] = json!(3);
    for n in [1, 3] {
        p["pages"][0]["recentRuns"]
            .as_array_mut()
            .unwrap()
            .push(json!({
                "ordinal":n,"runId":format!("run:thread:demo:ordinal:{n}"),
                "providerInstanceId":"studio","status":"completed"
            }));
    }
    let plan = success(pages(&w, &p, &files, &[], None));
    assert_eq!(plan["required_runs"], 1);
    assert_eq!(plan["segments"][0]["runtime_id"], CX);
    assert_eq!(
        plan["gaps"],
        json!([{"ordinal":1,"reason":"missing_source"},{"ordinal":3,"reason":"missing_source"}])
    );
    let preview = success(pages(&w, &p, &files, &[id], None));
    assert_eq!(preview["gaps"], plan["gaps"]);
    for i in [0, 2] {
        assert!(preview["turns"][i]["runtime_id"].is_null());
        assert_eq!(preview["turns"][i]["requests"], 0);
    }
    p["pages"][0]["recentRuns"][1]["providerInstanceId"] = json!("private-other");
    let split = success(pages(&w, &p, &files, &[], None));
    assert_eq!(split["required_runs"], 2);
    assert!(split["segments"][0]["runtime_id"].is_null());
}

#[test]
fn typed_target_errors_do_not_echo_private_ids_or_months() {
    let (w, id) = started("pages-invalid-target");
    for (run, month) in [("private-run", MONTH), (id.as_str(), "private-month")] {
        let out = w
            .command(&w.tree)
            .args(["--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .args([
                "ingest",
                "t3",
                "--pages",
                "--run",
                run,
                "--year-month",
                month,
            ])
            .output()
            .unwrap();
        assert!(out.stdout.is_empty());
        assert!(!String::from_utf8_lossy(&out.stderr).contains("private-"));
        reject(out, "invalid_stored_evidence");
    }
}

#[test]
fn read_lock_and_write_failures_are_distinct_without_exposing_paths() {
    let (w, id) = started("pages-lock");
    let lock = w.runs().join(format!(".{id}.jsonl.lock"));
    let runs = [id];
    fs::write(w.tree.join("private-cx"), LOG).unwrap();
    let files = [("cx", "private-cx")];
    let before = snapshot(&w, &runs);
    let error = |out: Output| {
        assert_eq!(out.status.code(), Some(1));
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["kind"], "runtime");
        assert!(!err.to_string().contains(&runs[0]));
        assert!(
            !err.to_string()
                .contains(w.root.file_name().unwrap().to_str().unwrap())
        );
        assert_eq!(snapshot(&w, &runs), before);
        err
    };
    let missing = error(pages(
        &w,
        &sample(),
        &[("cx", "private-missing")],
        &runs,
        None,
    ));
    assert_eq!(missing["code"], "host_input_unreadable");
    assert_eq!(missing["phase"], "execute");
    assert!(
        missing["error"]
            .as_str()
            .unwrap()
            .ends_with("(host_input_unreadable)")
    );
    let preview = success(pages(&w, &sample(), &files, &runs, None));
    let confirm = || {
        error(pages(
            &w,
            &sample(),
            &files,
            &runs,
            preview["selection"].as_str(),
        ))
    };
    fs::write(&lock, "private-owner").unwrap();
    let locked = confirm();
    assert_eq!(locked["code"], "lock_unverified");
    assert_eq!(locked["retry"], "verify_target");
    assert_eq!(locked["outcome"], "failed");
    assert_eq!(fs::read_to_string(&lock).unwrap(), "private-owner");
    fs::remove_file(lock).unwrap();
    // A directory where the writer needs a file forces an I/O failure
    // even on systems where the test user can override read-only bits.
    let guard = w.data.join(".art/ingest.lock");
    fs::remove_file(&guard).unwrap();
    fs::create_dir(guard).unwrap();
    assert_eq!(confirm()["code"], "host_write_failed");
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
