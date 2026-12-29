//! Guarded Codex tool joins use only synthetic numbered records.
use super::super::{T3, cx};
use super::outcomes::{partial_end, submit, tool};
use super::*;

#[path = "hosted_codex_replay.rs"]
mod replay;

fn request(n: u64, id: &str) -> Value {
    let mut r: Value = serde_json::from_str(CODEX.lines().nth(1).unwrap()).unwrap();
    r["ordinal"] = json!(n);
    r["payload"]["response_id"] = json!(id);
    r
}
fn call(n: u64, id: &str, kind: &str) -> Value {
    json!({"ordinal":n,"timestamp_ms":100,"type":"response_item","payload":{
        "type":kind,"call_id":id,"name":"private-name","status":"completed",
        "arguments":"private-arguments","input":"private-input"}})
}
fn result(n: u64, id: &str, kind: &str, success: Option<bool>) -> Value {
    json!({"ordinal":n,"timestamp_ms":110,"type":"response_item","payload":{
        "type":format!("{kind}_output"),"call_id":id,"success":success,
        "output":"private-succeeded"}})
}
fn source(w: &Workspace, extra: &[Value]) {
    let mut log = CODEX.replace("0.179.0", "0.180.0");
    for row in extra {
        log.push_str(&format!("{row}\n"));
    }
    fs::write(w.tree.join("cx.jsonl"), log).unwrap();
}
fn proof(w: &Workspace, run: &str, from: u64, to: u64, responses: &[(u64, &str)]) {
    let mut p = cx(run);
    p["from"] = json!(from);
    p["to"] = json!(to);
    p["requests"] = responses
        .iter()
        .map(|(n, id)| json!({"position":n,"response_id":id}))
        .collect();
    fs::write(w.tree.join("cx.json"), p.to_string()).unwrap();
}
fn read(
    w: &Workspace,
    run: &str,
    from: &str,
    to: &str,
    token: Option<&str>,
    finalize: bool,
) -> Output {
    let mut args = vec!["ingest"];
    if token.is_none() {
        args.push("inspect");
    }
    args.extend([
        "codex",
        "--file",
        "cx.jsonl",
        "--evidence-file",
        "cx.json",
        "--from-ordinal",
        from,
        "--to-ordinal",
        to,
        "--run",
        run,
        "--year-month",
        MONTH,
        "--runtime",
        CX,
    ]);
    if let Some(token) = token {
        args.extend(["--expect-selection", token]);
    } else {
        args.extend(["--harness", T3]);
    }
    if finalize {
        args.push("--finalize");
    }
    command(w, &args)
}

const CALL: &str = "function_call";
const CUSTOM: &str = "custom_tool_call";

#[test]
fn native_calls_are_observed_without_assuming_success_or_a_neighboring_request() {
    let (w, run) = started("cx-tool-join");
    proof(
        &w,
        &run,
        1,
        6,
        &[(1, "private-response"), (6, "private-second")],
    );
    let mut lines = vec![
        call(2, "private-a", CALL),
        call(3, "private-b", CUSTOM),
        result(4, "private-b", CUSTOM, None),
        call(5, "private-c", CALL),
        request(6, "private-second"),
        result(7, "private-c", CALL, Some(true)),
    ];
    source(&w, &lines);
    let collect = |token: Option<&str>| read(&w, &run, "1", "6", token, false);
    let file = w.runs().join(format!("{run}.jsonl"));
    let start = fs::read(&file).unwrap();
    let dry = success(collect(None));
    assert_eq!(dry["requests"], 2);
    assert_eq!(dry["tools"], 3);
    assert_eq!(dry["pending_tools"], 1);
    assert_eq!(
        dry["binding"]["native_tools"],
        json!({"attempts":3,"confirmed":1,"pending":1,"unknown":1,"conflicts":0})
    );
    assert_eq!(dry["binding"]["members"], 2);
    assert_eq!(dry["request_coverage"]["observed_request_count"], 2);
    assert_eq!(fs::read(&file).unwrap(), start);
    let token = dry["selection"].as_str();
    let first = success(collect(token));
    assert_eq!(first["binding"], dry["binding"]);
    assert_eq!(success(collect(token))["events_written"], 0);
    let published = fs::read_to_string(&file).unwrap();
    for private in ["private-", "sel_", "tool_call_completed"] {
        assert!(!published.contains(private));
    }
    let warm = task(&w);
    assert_eq!(warm["total_tokens"], 800);
    assert_eq!(warm["outcomes"]["tools"]["unlinked_attempts"], 3);
    assert_eq!(
        warm["outcomes"]["tools"]["results"],
        json!({"unknown":1,"succeeded":1,"pending":1})
    );
    assert_eq!(warm["outcomes"]["requests"]["unknown"]["tokens"], 800);
    partial_end(&w);
    rebuild(&w);
    assert_eq!(task(&w)["outcomes"]["tools"], warm["outcomes"]["tools"]);
    let members = members::report(&w, "one");
    assert_eq!(
        members["member_work"]["by_agent"][format!("{run}:root")]["tool_attempts"],
        3,
        "{members}"
    );
    // The unrelated tail can grow. A result of a selected call invalidates
    // the old preview even though it lies beyond the upper bound.
    let refreshed = success(collect(None));
    let expected = refreshed["selection"].as_str();
    lines.push(call(8, "private-outside", CALL));
    source(&w, &lines);
    assert_eq!(success(collect(expected))["events_written"], 0);
    lines.push(
        json!({"ordinal":9,"type":"event_msg","timestamp_ms":110,"payload":{
        "type":"mcp_tool_call_end","call_id":"private-a","result":{"Ok":{"isError":true}}}}),
    );
    source(&w, &lines);
    let baseline = fs::read(&file).unwrap();
    reject(collect(expected), "stale_selection");
    assert_eq!(fs::read(&file).unwrap(), baseline);
    let second = success(collect(None));
    assert_eq!(
        success(collect(second["selection"].as_str()))["events_written"],
        1
    );
    submit(
        &w,
        &run,
        &tool("private-b", "native", None, Some("cancelled")),
        1,
    );
    rebuild(&w);
    let r = task(&w);
    assert_eq!(r["tool_total_attempts"], 3);
    assert_eq!(r["tool_logical_calls"], 3);
    assert_eq!(r["tool_cumulative_time_ms"], 30);
    assert_eq!(r["tool_active_time_ms"], 10);
    assert_eq!(
        r["outcomes"]["tools"]["results"],
        json!({"failed":1,"cancelled":1,"succeeded":1})
    );
    assert_eq!(r["total_tokens"], 800);
    assert_eq!(r["request_coverage"]["observed_request_count"], 2);
}

#[test]
fn finalization_and_conflicting_native_results_never_invent_success() {
    let (w, id) = started("cx-tool-conflict");
    proof(&w, &id, 1, 2, &[(1, "private-response")]);
    let mut log = vec![call(2, "private-a", CALL)];
    source(&w, &log);
    let dry = success(read(&w, &id, "1", "2", None, true));
    assert_eq!(dry["binding"]["native_tools"]["unknown"], 1);
    success(read(&w, &id, "1", "2", dry["selection"].as_str(), true));
    log.extend([
        result(3, "private-a", CALL, Some(false)),
        result(4, "private-a", CALL, Some(true)),
    ]);
    source(&w, &log);
    let dry = success(read(&w, &id, "1", "2", None, false));
    assert_eq!(dry["binding"]["native_tools"]["conflicts"], 1);
    success(read(&w, &id, "1", "2", dry["selection"].as_str(), false));
    partial_end(&w);
    rebuild(&w);
    let report = task(&w);
    assert_eq!(
        report["outcomes"]["tools"]["results"],
        json!({"conflict":1})
    );
    assert_eq!(report["total_tokens"], 400);
    assert_eq!(report["tool_total_attempts"], 1);
    assert_eq!(report["tool_cumulative_time_ms"], 10);
}

#[test]
fn concurrent_replay_and_moved_native_position_keep_one_attempt() {
    let (w, id) = started("cx-tool-concurrent");
    proof(&w, &id, 1, 2, &[(1, "private-response")]);
    source(
        &w,
        &[
            call(2, "private-a", CUSTOM),
            result(3, "private-a", CUSTOM, Some(true)),
        ],
    );
    let out = success(read(&w, &id, "1", "2", None, false));
    let barrier = std::sync::Barrier::new(2);
    let mut writes = std::thread::scope(|s| {
        let run = || {
            barrier.wait();
            success(read(&w, &id, "1", "2", out["selection"].as_str(), false))["events_written"]
                .as_u64()
                .unwrap()
        };
        let other = s.spawn(run);
        [run(), other.join().unwrap()]
    });
    writes.sort();
    // The client selection is a distinct fact on 0.180.0, never an extra request.
    assert_eq!(writes, [0, 6]);
    let held = fs::read_to_string(w.runs().join(format!("{id}.jsonl"))).unwrap();
    assert_eq!(held.matches(r#""kind":"codex_sampling""#).count(), 1);
    proof(&w, &id, 1, 4, &[(1, "private-response")]);
    source(
        &w,
        &[
            call(4, "private-a", CUSTOM),
            result(5, "private-a", CUSTOM, Some(true)),
        ],
    );
    let dry = success(read(&w, &id, "1", "4", None, false));
    assert_eq!(
        success(read(&w, &id, "1", "4", dry["selection"].as_str(), false))["events_written"],
        1
    );
    reject(
        evidence(&w, &id, &tool("private-a", "other", None, None), None),
        "invalid_tool_attempt",
    );
    close(&w);
    rebuild(&w);
    let r = task(&w);
    assert_eq!(r["tool_logical_calls"], 1);
    assert_eq!(r["tool_total_attempts"], 1);
    assert_eq!(r["total_tokens"], 400);
    assert_eq!(r["tool_cumulative_time_ms"], 10);
}

#[test]
fn an_output_in_the_next_range_does_not_transfer_the_call() {
    let (w, id) = started("cx-tool-next");
    // A call can precede the first token_usage_record of a turn. The
    // initiation bound determines ownership even with identical responses.
    source(
        &w,
        &[
            call(2, "private-call", CALL),
            result(3, "private-call", CALL, Some(false)),
            request(4, "private-next"),
        ],
    );
    for (from, tools) in [(2, 1), (3, 0)] {
        proof(&w, &id, from, 4, &[(4, "private-next")]);
        let dry = success(read(&w, &id, &from.to_string(), "4", None, false));
        assert_eq!(dry["requests"], 1);
        assert_eq!(dry["tools"], tools);
    }
    proof(&w, &id, 1, 2, &[(1, "private-response")]);
    source(&w, &[call(2, "private-call", CALL)]);
    let dry = success(read(&w, &id, "1", "2", None, false));
    success(read(&w, &id, "1", "2", dry["selection"].as_str(), false));
    partial_end(&w);
    let next = success(w.run(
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
    ));
    let other = next["run_id"].as_str().unwrap();
    proof(&w, other, 3, 4, &[(4, "private-next")]);
    source(
        &w,
        &[
            call(2, "private-call", CALL),
            result(3, "private-call", CALL, Some(false)),
            request(4, "private-next"),
        ],
    );
    let dry = success(read(&w, other, "3", "4", None, false));
    assert_eq!(dry["tools"], 0);
    success(read(&w, other, "3", "4", dry["selection"].as_str(), false));
    close(&w);
    assert_eq!(
        task(&w)["outcomes"]["tools"]["results"],
        json!({"pending":1})
    );
    proof(&w, &id, 1, 2, &[(1, "private-response")]);
    let dry = success(read(&w, &id, "1", "2", None, false));
    success(read(&w, &id, "1", "2", dry["selection"].as_str(), false));
    rebuild(&w);
    let r = task(&w);
    assert_eq!(r["outcomes"]["tools"]["results"], json!({"failed":1}));
    assert_eq!(r["total_tokens"], 800);
    proof(&w, other, 4, 5, &[(4, "private-next")]);
    source(
        &w,
        &[request(4, "private-next"), call(5, "private-call", CALL)],
    );
    for token in [None, dry["selection"].as_str()] {
        reject(
            read(&w, other, "4", "5", token, false),
            if token.is_some() {
                "stale_selection"
            } else {
                "conflicting_host_claim"
            },
        );
    }
}

#[test]
fn legacy_and_scoped_tool_imports_cannot_both_own_the_same_position() {
    for hosted_first in [true, false] {
        let (w, id) = started("cx-tool-legacy");
        proof(&w, &id, 1, 2, &[(1, "private-response")]);
        let mut c = call(2, "private-call", CALL);
        c["payload"]["name"] = json!("exec");
        source(&w, &[c, result(3, "private-call", CALL, Some(true))]);
        let dry = success(read(&w, &id, "1", "2", None, false));
        close(&w);
        success(w.start_declared(&w.tree, "one"));
        let direct = || {
            command(
                &w,
                &[
                    "ingest",
                    "codex",
                    "--file",
                    "cx.jsonl",
                    "--from-ordinal",
                    "2",
                    "--to-ordinal",
                    "2",
                ],
            )
        };
        let hosted = || read(&w, &id, "1", "2", dry["selection"].as_str(), false);
        if hosted_first {
            success(hosted());
            reject_other(direct(), "record_owned_by_other_run");
        } else {
            success(direct());
            reject(
                read(&w, &id, "1", "2", None, false),
                "conflicting_host_claim",
            );
            reject(hosted(), "conflicting_host_claim");
        }
        rebuild(&w);
        assert_eq!(task(&w)["tool_total_attempts"], 1);
    }
}

#[test]
fn a_guarded_tool_and_a_direct_tool_cannot_share_an_incremental_position() {
    let (host, id) = started("cx-position-host");
    let direct = Workspace::new("cx-position-direct");
    let ordinary = success(direct.start(&direct.tree, "one"));
    let ordinary = ordinary["run_id"].as_str().unwrap();
    let mut tool = call(2, "private-call", CALL);
    tool["payload"]["name"] = json!("exec");
    let rows = [tool, result(3, "private-call", CALL, Some(true))];
    source(&host, &rows);
    source(&direct, &rows);
    proof(&host, &id, 1, 2, &[(1, "private-response")]);
    let dry = success(read(&host, &id, "1", "2", None, false));
    success(read(&host, &id, "1", "2", dry["selection"].as_str(), false));
    success(command(
        &direct,
        &[
            "ingest",
            "codex",
            "--file",
            "cx.jsonl",
            "--from-ordinal",
            "2",
            "--to-ordinal",
            "2",
        ],
    ));
    reject_tool_pair(&host, &id, &direct, ordinary);
}

fn reject_tool_pair(left: &Workspace, a: &str, right: &Workspace, b: &str) {
    use agent_run_tracker::{
        outcomes::{Fact, fact},
        schema::EventEnvelope,
        store::TelemetryDb,
        write::{DataRepo, RunRef},
    };
    let events = |w: &Workspace, run: &str| {
        success(command(w, &["validate"]));
        fs::read_to_string(w.runs().join(format!("{run}.jsonl")))
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str::<EventEnvelope>(s).unwrap())
            .collect::<Vec<_>>()
    };
    let a = events(left, a);
    let b = events(right, b);
    let item = work_item("one");
    for (w, first, second) in [(left, &a, &b), (right, &b, &a)] {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        let batch = first.iter().chain(second).cloned().collect::<Vec<_>>();
        let merged = db.ingest_events(&batch);
        assert_eq!(db.global_summary().unwrap().total_runs, 0, "{merged:?}");
        assert!(merged.unwrap_err().contains("conflicting_desktop_tool"));
        assert_eq!(db.ingest_events(first).unwrap(), first.len());
        // Even a standalone attempt or result references its original
        // owner. Do not rely on a position occurring in the same batch.
        if first
            .iter()
            .any(|e| matches!(fact(e), Some(Fact::ToolAttempt { .. })))
        {
            for e in second.iter().filter(|e| {
                matches!(
                    fact(e),
                    Some(
                        Fact::ToolAttempt { .. }
                            | Fact::ToolResult { .. }
                            | Fact::CodexToolPosition { .. }
                    )
                )
            }) {
                assert!(
                    db.ingest_events(std::slice::from_ref(e))
                        .unwrap_err()
                        .contains("conflicting_desktop_tool")
                );
            }
        }
        for rebuild in [false, true] {
            let path = w.root.join(format!("incremental-{rebuild}.sqlite"));
            let mut db = TelemetryDb::open(&path).unwrap();
            if rebuild {
                db.load_repo_dir(&w.data.join("data/v1/repos/demo"))
                    .unwrap();
            } else {
                db.ingest_events(first).unwrap();
            }
            let single = db.task_summary(&item).unwrap();
            assert_eq!(single.outcomes.tools.confirmed, 1);
            assert_eq!(single.tool_total_attempts, 1);
            assert_eq!(single.tool_cumulative_time_ms, 10);
            assert_eq!(single.tool_active_time_ms, 10);
            drop(db);
            let mut db = TelemetryDb::open(&path).unwrap();
            assert!(
                db.ingest_events(second)
                    .unwrap_err()
                    .contains("conflicting_desktop_tool")
            );
            assert_eq!(db.ingest_events(first).unwrap(), 0);
            assert_eq!(db.task_summary(&item).unwrap(), single);
        }
        let other = w.runs().join(format!("{}.jsonl", second[0].run_id));
        let target = RunRef {
            repo: "demo",
            month: MONTH,
            run_id: &second[0].run_id,
        };
        let err = DataRepo::new(&w.data).append(target, second).unwrap_err();
        assert!(
            err.to_string().contains("record_owned_by_other_run"),
            "{err}"
        );
        assert!(!other.exists());
        fs::write(
            &other,
            second
                .iter()
                .map(|e| format!("{}\n", serde_json::to_string(e).unwrap()))
                .collect::<String>(),
        )
        .unwrap();
        assert!(!command(w, &["validate"]).status.success());
        let mut cold = TelemetryDb::open_in_memory().unwrap();
        assert!(
            cold.load_repo_dir(&w.data.join("data/v1/repos/demo"))
                .is_err()
        );
        assert_eq!(cold.global_summary().unwrap().total_runs, 0);
    }
}

fn suffix(w: &Workspace, id: &str, log: &str, complete: bool) {
    snapshot(w, id, log, true, 4, complete);
}

fn snapshot(w: &Workspace, id: &str, log: &str, reverted: bool, to: u64, complete: bool) {
    let mut launch = cx(id);
    launch["from"] = json!(3);
    launch["to"] = json!(to);
    launch["requests"] = json!([{"position":3,"response_id":log}]);
    let mut meta: Value = serde_json::from_str(CODEX.lines().next().unwrap()).unwrap();
    if reverted {
        let base = json!({"thread_id":SESSION,"end_ordinal_exclusive":2,"end_byte_offset":120});
        launch["schema_version"] = json!(3);
        launch["history"] = json!({"rollout_id":log,"base":base});
        meta["payload"]["history_base"] = base;
        meta["ordinal"] = json!(2);
    }
    meta["payload"]["cli_version"] = json!("0.180.0");
    let n = to.max(4);
    let mut tool = call(n, "private-call", CALL);
    tool["payload"]["name"] = json!("exec");
    let mut rows = vec![meta, request(3, log)];
    if n == 5 {
        rows.push(json!({"ordinal":4,"type":"response_item","payload":{"type":"message"}}));
    }
    rows.push(tool);
    if complete {
        rows.push(result(n + 1, "private-call", CALL, Some(true)));
    }
    fs::write(w.tree.join("cx.json"), launch.to_string()).unwrap();
    fs::write(
        w.tree.join("cx.jsonl"),
        rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
}

fn direct_suffix(w: &Workspace) -> Output {
    command(
        w,
        &[
            "ingest",
            "codex",
            "--file",
            "cx.jsonl",
            "--from-ordinal",
            "4",
            "--to-ordinal",
            "4",
        ],
    )
}

#[test]
fn moved_tools_cannot_switch_between_direct_and_guarded_owners() {
    for reverted in [false, true] {
        for (hosted_first, pending) in [(false, false), (false, true), (true, false)] {
            let (w, id) = started("cx-moved-owner");
            snapshot(&w, &id, "private-next", reverted, 5, true);
            let dry = success(read(&w, &id, "3", "5", None, false));
            let hosted = || read(&w, &id, "3", "5", dry["selection"].as_str(), false);
            close(&w);
            success(w.start_declared(&w.tree, "one"));
            if hosted_first {
                success(hosted());
                snapshot(&w, &id, "private-next", reverted, 4, true);
                assert!(!direct_suffix(&w).status.success());
            } else {
                snapshot(&w, &id, "private-next", reverted, 4, !pending);
                success(direct_suffix(&w));
                let file = w.runs().join(format!("{id}.jsonl"));
                let before = fs::read(&file).unwrap();
                snapshot(&w, &id, "private-next", reverted, 5, true);
                reject(
                    read(&w, &id, "3", "5", None, false),
                    "conflicting_host_claim",
                );
                reject(hosted(), "conflicting_host_claim");
                assert_eq!(fs::read(file).unwrap(), before);
                snapshot(&w, &id, "private-next", reverted, 4, true);
                success(direct_suffix(&w));
            }
            rebuild(&w);
            let r = task(&w);
            assert_eq!(r["tool_total_attempts"], 1);
            assert_eq!(r["outcomes"]["tools"]["confirmed"], 1);
            assert_eq!(r["tool_cumulative_time_ms"], 10);
        }
    }
}

#[test]
fn moved_tools_cannot_be_double_charged_by_offline_merge_or_incremental_batches() {
    use agent_run_tracker::write::{DataRepo, RunRef};
    for reverted in [false, true] {
        let (host, id) = started("cx-moved-host");
        snapshot(&host, &id, "private-next", reverted, 5, true);
        let dry = success(read(&host, &id, "3", "5", None, false));
        success(read(&host, &id, "3", "5", dry["selection"].as_str(), false));
        let direct = Workspace::new("cx-moved-direct");
        let ordinary = success(direct.start(&direct.tree, "one"));
        snapshot(&direct, &id, "private-next", reverted, 4, true);
        success(direct_suffix(&direct));
        // Version 19 saw the position but did not index its call. Keep
        // the file fingerprint so the upgrade must refresh the catalog.
        let target = RunRef {
            repo: "demo",
            month: MONTH,
            run_id: &id,
        };
        DataRepo::new(&host.data).append(target, &[]).unwrap();
        let db = rusqlite::Connection::open(host.data.join(".art/catalog.sqlite")).unwrap();
        assert_eq!(
            db.execute(
                "DELETE FROM claims WHERE key LIKE 'id:guarded-desktop-call:%'",
                []
            )
            .unwrap(),
            1
        );
        db.pragma_update(None, "user_version", 19).unwrap();
        drop(db);
        reject_tool_pair(&host, &id, &direct, ordinary["run_id"].as_str().unwrap());
    }
}

#[test]
fn replay_of_a_legacy_locator_adds_one_digest_without_rewriting_or_recounting() {
    use agent_run_tracker::{
        identity::PublicAnchor,
        outcomes::Fact,
        schema::{EventEnvelope, EventPayload, ExecutionFact},
        store::TelemetryDb,
    };
    let (w, id) = started("cx-legacy-locator");
    snapshot(&w, &id, "private-next", false, 5, true);
    let import = || {
        let dry = success(read(&w, &id, "3", "5", None, false));
        success(read(&w, &id, "3", "5", dry["selection"].as_str(), false))
    };
    import();
    let file = w.runs().join(format!("{id}.jsonl"));
    let mut rows: Vec<EventEnvelope> = fs::read_to_string(&file)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut changed = None;
    for e in &mut rows {
        if let EventPayload::ExecutionEvidence {
            fact: ExecutionFact::Outcome(f),
        } = &e.payload
            && let Fact::CodexToolPosition {
                desktop_call: Some(_),
                ..
            } = f.as_ref()
        {
            let with_digest = |digest| {
                let mut fact = f.clone();
                if let Fact::CodexToolPosition { desktop_call, .. } = fact.as_mut() {
                    *desktop_call = digest;
                }
                ExecutionFact::Outcome(fact).event(&id, e.recorded_at_ms.unwrap())
            };
            changed = Some(with_digest(Some(PublicAnchor::derive(
                "test",
                "another-call",
            ))));
            *e = with_digest(None);
        }
    }
    let original = rows
        .iter()
        .map(|e| format!("{}\n", serde_json::to_string(e).unwrap()))
        .collect::<String>();
    assert!(!original.contains("desktop_call"));
    fs::write(&file, &original).unwrap();
    rebuild(&w);
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&w.data.join("data/v1/repos/demo"))
        .unwrap();
    let old = db.task_summary(&work_item("one")).unwrap();
    assert_eq!(import()["events_written"], 1);
    assert_eq!(import()["events_written"], 0);
    let new = fs::read_to_string(&file).unwrap();
    assert!(new.starts_with(&original));
    assert_eq!(new.matches("desktop_call").count(), 1);
    assert!(!new.contains("private-"));
    rebuild(&w);
    assert_eq!(task(&w)["tool_total_attempts"], 1);
    let extra = serde_json::from_str(new.lines().last().unwrap()).unwrap();
    assert_eq!(db.ingest_events(&[extra]).unwrap(), 1);
    assert!(
        db.ingest_events(&[changed.unwrap()])
            .unwrap_err()
            .contains("conflicting_desktop_tool")
    );
    assert_eq!(db.task_summary(&work_item("one")).unwrap(), old);
    close(&w);
    success(w.start_declared(&w.tree, "one"));
    snapshot(&w, &id, "private-next", false, 4, true);
    reject_other(direct_suffix(&w), "record_owned_by_other_run");
    // Different native calls remain independent on the same thread.
    let path = w.tree.join("cx.jsonl");
    let other = fs::read_to_string(&path)
        .unwrap()
        .replace("private-call", "private-other");
    fs::write(path, other).unwrap();
    success(direct_suffix(&w));
    rebuild(&w);
    assert_eq!(task(&w)["tool_total_attempts"], 2);
}

#[test]
fn a_bound_reverted_request_allows_only_consistent_late_tool_results() {
    for closed in [false, true] {
        let (w, id) = started("cx-reverted-result");
        close(&w);
        let direct = success(w.start_declared(&w.tree, "one"));
        let run = direct["run_id"].as_str().unwrap();
        snapshot(&w, &id, "private-next", true, 3, false);
        success(direct_suffix(&w));
        if closed {
            partial_end(&w);
        }
        let dry = success(read(&w, &id, "3", "3", None, false));
        success(read(&w, &id, "3", "3", dry["selection"].as_str(), false));
        rebuild(&w);
        let before = task(&w);
        assert_eq!(before["outcomes"]["tools"]["results"]["pending"], 1);
        crate::assert_uncovered_total(&before, 300, 100, 1);
        let held = |key: &str| fs::read(w.runs().join(format!("{key}.jsonl"))).unwrap();
        let original = held(run);
        let other = held(&id);
        let late = || {
            command(
                &w,
                &[
                    "ingest",
                    "codex",
                    "--file",
                    "cx.jsonl",
                    "--from-ordinal",
                    "4",
                    "--to-ordinal",
                    "4",
                    "--run",
                    run,
                    "--year-month",
                    MONTH,
                ],
            )
        };
        snapshot(&w, &id, "private-next", true, 3, true);
        let path = w.tree.join("cx.jsonl");
        let good = fs::read_to_string(&path).unwrap();
        for bad in [
            good.replace("private-next", "private-changed"),
            good.replace("300", "301"),
            good.replace("120", "121"),
            good.replace("0.180.0", "0.181.0"),
        ] {
            assert_ne!(bad, good);
            fs::write(&path, bad).unwrap();
            reject_other(late(), "ambiguous_usage_overlap");
            assert_eq!(held(run), original);
        }
        fs::write(&path, good).unwrap();
        assert_eq!(success(late())["events_written"], 1);
        assert_eq!(success(late())["events_written"], 0);
        assert_eq!(held(&id), other);
        assert!(held(run).starts_with(&original));
        rebuild(&w);
        let r = task(&w);
        assert_eq!(r["tool_total_attempts"], 1);
        assert_eq!(r["outcomes"]["tools"]["results"], json!({"succeeded":1}));
        assert_eq!(r["tool_cumulative_time_ms"], 10);
        crate::assert_uncovered_total(&r, 300, 100, 1);
    }
}

#[test]
fn a_reverted_tool_cannot_be_charged_once_directly_and_again_through_t3() {
    for (hosted_first, pending) in [(false, false), (false, true), (true, false)] {
        let (w, id) = started("cx-revert-owner");
        suffix(&w, &id, "private-next", true);
        let dry = success(read(&w, &id, "3", "4", None, false));
        let hosted = || read(&w, &id, "3", "4", dry["selection"].as_str(), false);
        close(&w);
        success(w.start_declared(&w.tree, "one"));
        if hosted_first {
            success(hosted());
            assert!(!direct_suffix(&w).status.success());
        } else {
            suffix(&w, &id, "private-next", !pending);
            success(direct_suffix(&w));
            suffix(&w, &id, "private-next", true);
            reject(
                read(&w, &id, "3", "4", None, false),
                "conflicting_host_claim",
            );
            reject(hosted(), "conflicting_host_claim");
            // The original owner remains able to finish a pending call.
            success(direct_suffix(&w));
        }
        rebuild(&w);
        let report = task(&w);
        assert_eq!(report["tool_total_attempts"], 1);
        assert_eq!(report["outcomes"]["tools"]["confirmed"], 1);
        assert_eq!(report["tool_cumulative_time_ms"], 10);
    }
}

#[test]
fn offline_reverted_tools_keep_one_owner_even_without_a_common_log_key() {
    use agent_run_tracker::write::{DataRepo, RunRef};
    let (host, id) = started("cx-revert-host");
    suffix(&host, &id, "private-next", true);
    let dry = success(read(&host, &id, "3", "4", None, false));
    success(read(&host, &id, "3", "4", dry["selection"].as_str(), false));
    let direct = Workspace::new("cx-revert-direct");
    let ordinary = success(direct.start(&direct.tree, "one"));
    suffix(&direct, &id, "private-next", true);
    success(direct_suffix(&direct));
    let ordinary = ordinary["run_id"].as_str().unwrap();
    // Emulate a version 18 writer that saw both files before the upgrade
    // but did not index the alias. Neither file's fingerprint changes.
    for (w, run_id) in [(&host, id.as_str()), (&direct, ordinary)] {
        let target = RunRef {
            repo: "demo",
            month: MONTH,
            run_id,
        };
        DataRepo::new(&w.data).append(target, &[]).unwrap();
        let catalog = rusqlite::Connection::open(w.data.join(".art/catalog.sqlite")).unwrap();
        assert!(catalog.execute("DELETE FROM claims WHERE key LIKE 'id:direct-tool:%' OR key LIKE 'id:bound-suffix:%'", []).unwrap() > 0);
        catalog.pragma_update(None, "user_version", 18).unwrap();
    }
    reject_tool_pair(&host, &id, &direct, ordinary);
}

#[test]
fn a_guarded_call_cannot_move_to_another_run_by_changing_position_or_log() {
    for branch in [false, true] {
        let (left, a) = started("cx-guarded-left");
        if branch {
            suffix(&left, &a, "private-first", true);
        } else {
            proof(&left, &a, 1, 2, &[(1, "private-response")]);
            source(
                &left,
                &[
                    call(2, "private-call", CALL),
                    result(3, "private-call", CALL, Some(true)),
                ],
            );
        }
        let (right, b) = started("cx-guarded-right");
        suffix(&right, &b, "private-next", true);
        if !branch {
            proof(&right, &b, 3, 4, &[(3, "private-next")]);
            source(
                &right,
                &[
                    request(3, "private-next"),
                    call(4, "private-call", CALL),
                    result(5, "private-call", CALL, Some(true)),
                ],
            );
        }
        let range = if branch { ("3", "4") } else { ("1", "2") };
        for (w, run, (from, to)) in [(&left, &a, range), (&right, &b, ("3", "4"))] {
            let dry = success(read(w, run, from, to, None, false));
            success(read(w, run, from, to, dry["selection"].as_str(), false));
        }
        reject_tool_pair(&left, &a, &right, &b);
    }
}

#[test]
fn ambiguous_tools_fail_closed_without_discarding_parts_of_a_batch() {
    let (w, id) = started("cx-tool-unknown");
    let old = preview(&w, &id, CX);
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    proof(&w, &id, 1, 2, &[(1, "private-response")]);
    for (raw, reason) in [
        (
            vec![
                json!({"ordinal":2,"type":"response_item","payload":{"type":"web_search_call","status":"completed"}}),
            ],
            "unsupported_hosted_tools",
        ),
        (vec![call(2, " ", CALL)], "unsupported_hosted_tools"),
        (vec![call(2, "", CUSTOM)], "unsupported_hosted_tools"),
        (
            vec![
                call(2, "private-x", CALL),
                json!({"ordinal":3,"type":"response_item","payload":{
                    "type":"web_search_call","id":"private-x","status":"completed"}}),
            ],
            "unsupported_hosted_tools",
        ),
        (
            vec![
                json!({"ordinal":2,"type":"response_item","payload":{
                    "type":"web_search_call","id":"private-x","status":"queued"}}),
                json!({"ordinal":3,"type":"response_item","payload":{
                    "type":"web_search_call","id":"private-x","status":"searching","success":true}}),
            ],
            "invalid_native_input",
        ),
        (
            vec![
                call(2, "private-x", CALL),
                json!({"ordinal":3,"type":"response_item","payload":{
                   "type":"function_call_output","call_id":"private-x","status":"in_progress","success":true}}),
            ],
            "invalid_native_input",
        ),
        (
            vec![call(2, "private-x", CALL), call(3, "private-x", CUSTOM)],
            "invalid_native_input",
        ),
        (
            vec![
                call(2, "private-x", CUSTOM),
                result(3, "private-x", CALL, Some(true)),
            ],
            "invalid_native_input",
        ),
    ] {
        source(&w, &raw);
        for token in [None, Some(old.as_str())] {
            reject(read(&w, &id, "1", "2", token, false), reason);
        }
        assert_eq!(fs::read(&file).unwrap(), before);
    }
}

#[test]
fn tool_positions_respect_reverted_logs_and_reject_ambiguous_call_reuse() {
    use agent_run_tracker::store::TelemetryDb;
    let (w, id) = started("cx-revert");
    proof(&w, &id, 1, 4, &[(1, "private-response")]);
    source(
        &w,
        &[
            call(4, "private-original", CALL),
            result(5, "private-original", CALL, Some(true)),
        ],
    );
    let dry = success(read(&w, &id, "1", "4", None, false));
    success(read(&w, &id, "1", "4", dry["selection"].as_str(), false));
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&w.data.join("data/v1/repos/demo"))
        .unwrap();
    let mut launch = cx(&id);
    let base = json!({"thread_id":SESSION,"end_ordinal_exclusive":2,"end_byte_offset":120});
    launch["schema_version"] = json!(3);
    launch["history"] = json!({"rollout_id":"private-suffix","base":base});
    launch["from"] = json!(3);
    launch["to"] = json!(4);
    launch["requests"] = json!([{"position":3,"response_id":"private-next"}]);
    let mut meta: Value = serde_json::from_str(CODEX.lines().next().unwrap()).unwrap();
    meta["payload"]["history_base"] = base;
    meta["ordinal"] = json!(2);
    // An independent snapshot of this very same suffix names a request
    // at ordinal 4 instead of the tool. Each snapshot is valid alone.
    let file = w.runs().join(format!("{id}.jsonl"));
    let records = || {
        fs::read_to_string(&file)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect::<Vec<_>>()
    };
    let prefix = fs::read(&file).unwrap();
    let mut other = launch.clone();
    other["requests"]
        .as_array_mut()
        .unwrap()
        .push(json!({"position":4,"response_id":"private-extra"}));
    fs::write(w.tree.join("cx.json"), other.to_string()).unwrap();
    fs::write(
        w.tree.join("cx.jsonl"),
        format!(
            "{meta}\n{}\n{}\n",
            request(3, "private-next"),
            request(4, "private-extra")
        ),
    )
    .unwrap();
    let dry = success(read(&w, &id, "3", "4", None, false));
    success(read(&w, &id, "3", "4", dry["selection"].as_str(), false));
    success(command(&w, &["validate"]));
    let alternative = records();
    fs::write(&file, prefix).unwrap();
    fs::write(w.tree.join("cx.json"), launch.to_string()).unwrap();
    let set = |key: &str| {
        let rows = [
            meta.clone(),
            request(3, "private-next"),
            call(4, key, CALL),
            result(5, key, CALL, Some(false)),
        ];
        fs::write(
            w.tree.join("cx.jsonl"),
            rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
        )
        .unwrap();
    };
    set("private-original");
    reject(
        read(&w, &id, "3", "4", None, false),
        "conflicting_tool_call",
    );
    set("private-new-call");
    let dry = success(read(&w, &id, "3", "4", None, false));
    success(read(&w, &id, "3", "4", dry["selection"].as_str(), false));
    // Both tools have ordinal 4. The verified history gives the second
    // one a distinct log, including when appended to a rebuilt projection.
    let history = records();
    assert!(db.ingest_events(&history).unwrap() > 0);
    assert!(
        db.ingest_events(&alternative)
            .unwrap_err()
            .contains("conflicting_desktop_tool")
    );
    let mut reverse = TelemetryDb::open_in_memory().unwrap();
    reverse.ingest_events(&alternative).unwrap();
    assert!(
        reverse
            .ingest_events(&history)
            .unwrap_err()
            .contains("conflicting_desktop_tool")
    );
    assert_eq!(db.ingest_events(&history).unwrap(), 0);
    assert_eq!(
        db.task_summary(&work_item("one"))
            .unwrap()
            .tool_total_attempts,
        2
    );
    close(&w);
    rebuild(&w);
    let r = task(&w);
    assert_eq!(r["tool_total_attempts"], 2);
    assert_eq!(r["tool_cumulative_time_ms"], 20);
    assert_eq!(
        r["outcomes"]["tools"]["results"],
        json!({"succeeded":1,"failed":1})
    );
    assert_eq!(r["total_tokens"], 800);
}

#[test]
fn a_growing_tail_can_finish_a_search_and_out_of_order_results_keep_their_call() {
    let (w, id) = started("cx-web-search");
    proof(&w, &id, 1, 4, &[(1, "private-response")]);
    let search = |n: u64, status: &str| {
        json!({"ordinal":n,"type":"response_item","payload":{
        "type":"web_search_call","id":"private-web","status":status,"action":"private-query"}})
    };
    let mut lines = vec![
        result(2, "private-later", CUSTOM, Some(true)),
        call(3, "private-later", CUSTOM),
        search(4, "in_progress"),
    ];
    source(&w, &lines);
    let path = w.tree.join("cx.jsonl");
    let growing = fs::read_to_string(&path).unwrap() + "{\"type\":\"response_item\",";
    fs::write(&path, growing).unwrap();
    let dry = success(read(&w, &id, "1", "4", None, false));
    assert_eq!(dry["incomplete_tail"], true);
    assert_eq!(dry["pending_tools"], 1);
    reject(read(&w, &id, "1", "4", None, true), "invalid_native_input");
    let key = dry["selection"].as_str();
    success(read(&w, &id, "1", "4", key, false));
    lines.push(search(5, "completed"));
    source(&w, &lines);
    reject(read(&w, &id, "1", "4", key, false), "stale_selection");
    let after = success(read(&w, &id, "1", "4", None, false));
    assert_eq!(after["binding"]["native_tools"]["confirmed"], 2);
    success(read(&w, &id, "1", "4", after["selection"].as_str(), false));
    close(&w);
    rebuild(&w);
    let t = task(&w);
    assert_eq!(t["tool_logical_calls"], 2);
    assert_eq!(t["tool_total_attempts"], 2);
    assert_eq!(t["total_tokens"], 400);
}

#[test]
fn the_same_native_call_id_on_two_child_threads_keeps_two_agents() {
    let (w, id) = started("cx-tool-children");
    for (thread, agent) in [("private-alpha", "child-1"), ("private-beta", "child-2")] {
        let mut m: Value = serde_json::from_str(CODEX.lines().next().unwrap()).unwrap();
        m["payload"]["id"] = json!(thread);
        m["payload"]["parent_thread_id"] = json!(SESSION);
        let mut q = request(1, "private-response");
        q["payload"]["thread_id"] = json!(thread);
        let mut p = cx(&id);
        p["thread_id"] = json!(thread);
        p["agent_ref"] = json!(agent);
        p["to"] = json!(2);
        p["native_delegation"] = json!({"parent_thread_id":SESSION,"child_thread_id":thread,"delegation_id":format!("private-{agent}")});
        fs::write(w.tree.join("cx.json"), p.to_string()).unwrap();
        let c = call(2, "private-same", CUSTOM);
        let output = result(3, "private-same", CUSTOM, Some(true));
        fs::write(
            w.tree.join("cx.jsonl"),
            format!("{m}\n{q}\n{c}\n{output}\n"),
        )
        .unwrap();
        let take =
            |token: Option<&str>| super::super::collect_range(&w, &id, CX, token, Some(agent), "2");
        let dry = success(take(None));
        success(take(dry["selection"].as_str()));
    }
    close(&w);
    rebuild(&w);
    let r = members::report(&w, "one");
    assert_eq!(r["tool_logical_calls"], 2);
    for agent in ["child-1", "child-2"] {
        let group = &r["member_work"]["by_agent"][format!("{id}:{agent}")];
        assert_eq!(group["tool_attempts"], 1);
        assert_eq!(group["tokens"], 400);
    }
}

#[test]
fn a_retry_keeps_its_native_actor_but_a_request_position_cannot_transfer_a_tool() {
    use super::super::T3;
    for with_position in [false, true] {
        let (w, id) = started("retry-actor");
        let mut meta: Value = serde_json::from_str(CODEX.lines().next().unwrap()).unwrap();
        let thread = "private-alpha";
        meta["payload"]["id"] = json!(thread);
        meta["payload"]["parent_thread_id"] = json!(SESSION);
        let mut q = request(1, "private-response");
        q["payload"]["thread_id"] = json!(thread);
        let mut p = cx(&id);
        p["thread_id"] = json!(thread);
        p["agent_ref"] = json!("child-1");
        let to = if with_position { "2" } else { "1" };
        p["to"] = json!(if with_position { 2 } else { 1 });
        let delegation = json!({"parent_thread_id":SESSION,"child_thread_id":thread,"delegation_id":"private-delegate"});
        p["native_delegation"] = delegation.clone();
        fs::write(w.tree.join("cx.json"), p.to_string()).unwrap();
        let mut log = format!("{meta}\n{q}\n");
        if with_position {
            let c = call(2, "private-abc", CUSTOM);
            let out = result(3, "private-abc", CUSTOM, Some(false));
            log += &format!("{c}\n{out}\n");
        }
        fs::write(w.tree.join("cx.jsonl"), log).unwrap();
        let import = |token: Option<&str>| {
            super::super::collect_range(&w, &id, CX, token, Some("child-1"), to)
        };
        let dry = success(import(None));
        success(import(dry["selection"].as_str()));
        close(&w);
        let mut attempt = json!({"source":"codex_tool","instance_id":"private-openai","session_id":SESSION,
           "thread_id":thread,"tool":{"call_id":"private-abc","attempt_id":"attempt-1","result":{"status":"success","started_at_ms":120,"ended_at_ms":130}}});
        if with_position {
            attempt["tool"]["previous_attempt_id"] = json!("native");
        } else {
            attempt["tool"]["ordinal"] = json!(99);
            attempt["tool"]["response_id"] = json!("private-response");
        }
        let preview = success(evidence(&w, &id, &attempt, None));
        let result = success(evidence(&w, &id, &attempt, preview["selection"].as_str()));
        assert_eq!(result["projected_run"], preview["projected_run"]);
        rebuild(&w);
        let tools = members::rows(&w)
            .into_iter()
            .filter(|row| row["is_tool"] == true)
            .collect::<Vec<_>>();
        assert_eq!(tools.len(), if with_position { 2 } else { 1 });
        for row in &tools {
            assert_eq!(row["runtime"], CX);
            assert_eq!(row["agent"]["value"]["agent"], format!("{id}:child-1"));
        }
        let child = success(w.run(
            &w.tree,
            &[
                "start",
                "--harness",
                T3,
                "--runtime",
                CX,
                "--parent",
                &id,
                "--role",
                "review",
                "--year-month",
                MONTH,
                "--task",
                &work_item("one"),
            ],
        ))["run_id"]
            .as_str()
            .unwrap()
            .to_owned();
        close(&w);
        let mut change = members::change(
            "move",
            "correct",
            vec![members::edit(
                &tools[0],
                "agent",
                json!({"axis":"agent","agent":format!("{child}:root")}),
            )],
        );
        change["delegation"] = delegation;
        change["delegation"]["target_run"] = json!(child);
        change["delegation"]["native_codex"] = json!(true);
        change["delegation"]["first"] = json!(1);
        change["delegation"]["last"] = json!(1);
        reject(evidence(&w, &id, &change, None), "invalid_delegation");
        if with_position {
            change["delegation"]["first"] = json!(2);
            change["delegation"]["last"] = json!(2);
            // Only the native attempt has an independent initiation position.
            let valid = tools
                .iter()
                .filter(|row| {
                    change["edits"][0] = members::edit(
                        row,
                        "agent",
                        json!({"axis":"agent","agent":format!("{child}:root")}),
                    );
                    evidence(&w, &id, &change, None).status.success()
                })
                .count();
            assert_eq!(valid, 1);
            for row in &tools {
                change["edits"][0] = members::edit(
                    row,
                    "agent",
                    json!({"axis":"agent","agent":format!("{child}:root")}),
                );
                if evidence(&w, &id, &change, None).status.success() {
                    members::write(&w, &id, &change);
                    break;
                }
            }
            p["to"] = json!(4);
            fs::write(w.tree.join("cx.json"), p.to_string()).unwrap();
            let moved = call(4, "private-abc", CUSTOM);
            fs::write(w.tree.join("cx.jsonl"), format!("{meta}\n{q}\n{moved}\n")).unwrap();
            let saved = w.runs().join(format!("{id}.jsonl"));
            let before = fs::read(&saved).unwrap();
            reject(
                super::super::collect_range(&w, &id, CX, None, Some("child-1"), "4"),
                "invalid_delegation",
            );
            assert_eq!(fs::read(&saved).unwrap(), before);
            rebuild(&w);
        }
    }
}

#[test]
fn handoff_does_not_move_a_pending_call_or_its_late_result() {
    let (w, id) = started("handoff-pending");
    source(&w, &[call(2, "private-call", CALL)]);
    proof(&w, &id, 1, 2, &[(1, "private-response")]);
    let import = || {
        let dry = success(read(&w, &id, "1", "2", None, false));
        success(read(&w, &id, "1", "2", dry["selection"].as_str(), false))
    };
    import();
    let release = json!({"schema_version":1,"evidence_id":"a-b","dataset":"demo","task_id":work_item("one"),
        "source":{"run_id":id,"year_month":MONTH,"session_id":"private-session","range":{"first":1,"last":2},"released":true},
        "target":{"session_id":"private-b","harness_id":T3,"harness_version":"unknown","role":"review"}});
    fs::write(w.tree.join("release.json"), release.to_string()).unwrap();
    let mut args = vec!["handoff", "--evidence-file", "release.json"];
    let dry = success(w.run(&w.tree, &args));
    args.extend(["--expect-selection", dry["selection"].as_str().unwrap()]);
    let next = success(w.run(&w.tree, &args));
    assert_eq!(
        task(&w)["outcomes"]["tools"]["results"],
        json!({"pending":1})
    );
    source(
        &w,
        &[
            call(2, "private-call", CALL),
            result(3, "private-call", CALL, Some(false)),
        ],
    );
    import();
    assert_eq!(import()["events_written"], 0);
    rebuild(&w);
    assert_eq!(
        task(&w)["outcomes"]["tools"]["results"],
        json!({"failed":1})
    );
    assert_eq!(
        success(w.run(&w.tree, &["status"]))["active"]["run_id"],
        next["run_id"]
    );
    let path = agent_run_tracker::write::resolve_run_file(
        &w.data,
        "demo",
        next["year_month"].as_str().unwrap(),
        next["run_id"].as_str().unwrap(),
    )
    .unwrap();
    assert!(!fs::read_to_string(path).unwrap().contains("tool_invoked"));
}
