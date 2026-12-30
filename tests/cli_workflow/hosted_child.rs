//! A03 with a copied, numbered parent history. All identities are synthetic.
use super::*;
use agent_run_tracker::{
    observations::planner::PlannerUsage,
    schema::{EventEnvelope, EventPayload, ExecutionFact},
    store::TelemetryDb,
    usage,
};

fn request(thread: &str, id: &str, input: u64, output: u64) -> Value {
    json!({"type":"token_usage_record","payload":{
        "session_id":SESSION,"thread_id":thread,"response_id":id,
        "model":"gpt-5.4","usage":{"input_tokens":input,"output_tokens":output}
    }})
}

fn counter(input: u64, output: u64) -> Value {
    json!({"type":"event_msg","payload":{"type":"token_count",
        "info":{"total_token_usage":{"input_tokens":input,"output_tokens":output}}}})
}

fn tool(call: &str, result: bool) -> Value {
    let kind = if result {
        "function_call_output"
    } else {
        "function_call"
    };
    json!({"type":"response_item","payload":{"type":kind,"call_id":call,"success":true}})
}

fn parent() -> Vec<Value> {
    vec![
        json!({"type":"session_meta","payload":{"id":SESSION,"session_id":SESSION,
            "cli_version":"0.180.0","thread_source":"user"}}),
        request(SESSION, "private-response", 300, 100),
        tool("private-parent-tool", false),
        tool("private-parent-tool", true),
        counter(300, 100),
    ]
}

pub(super) fn child(run: &str, alias: &str) -> (Vec<Value>, Value) {
    let thread = format!("private-{alias}");
    let mut log = vec![json!({"type":"session_meta","payload":{
        "id":thread,"session_id":SESSION,"parent_thread_id":SESSION,"forked_from_id":SESSION,
        "source":{"subagent":{"thread_spawn":{"parent_thread_id":SESSION,"depth":1}}},
        "thread_source":"subagent","cli_version":"0.180.0","subagent_history_start_ordinal":8
    }})];
    log.extend(parent());
    log.push(json!({"type":"compacted","payload":{"compaction_response_id":"private-parent-gap"}}));
    log.push(request(SESSION, "private-before", 7, 2));
    log.push(request(&thread, "private-at", 30, 10));
    log.push(counter(30, 10));
    log.push(tool("private-own-tool", false));
    log.push(request(&thread, "private-after", 5, 1));
    log.push(tool("private-own-tool", true));
    let mut proof = cx(run);
    proof["agent_ref"] = json!(alias);
    proof["thread_id"] = json!(thread);
    proof["native_delegation"] = json!({"parent_thread_id":SESSION,"child_thread_id":thread,
        "delegation_id":format!("private-spawn-{alias}")});
    proof["from"] = json!(8);
    proof["to"] = json!(11);
    proof["requests"] = json!([{"position":8,"response_id":"private-at"},
        {"position":11,"response_id":"private-after"}]);
    (log, proof)
}

pub(super) fn put(w: &Workspace, rows: &[Value], proof: &Value) {
    let mut body = String::new();
    for (n, mut row) in rows.iter().cloned().enumerate() {
        if row.get("ordinal").is_none() {
            row["ordinal"] = json!(n);
        }
        body.push_str(&row.to_string());
        body.push('\n');
    }
    fs::write(w.tree.join("cx.jsonl"), body).unwrap();
    fs::write(w.tree.join("cx.json"), proof.to_string()).unwrap();
}

fn take(w: &Workspace, proof: &Value, token: Option<&str>) -> Output {
    let agent = proof["agent_ref"].as_str().filter(|s| *s != "root");
    collect_bounds(
        w,
        proof["run_id"].as_str().unwrap(),
        CX,
        token,
        agent,
        (&proof["from"].to_string(), &proof["to"].to_string()),
    )
}

fn import(w: &Workspace, rows: &[Value], proof: &Value) -> Value {
    put(w, rows, proof);
    let dry = success(take(w, proof, None));
    let token = dry["selection"].as_str();
    let written = success(take(w, proof, token));
    assert_eq!(written["binding"], dry["binding"]);
    assert_eq!(written["request_coverage"], dry["request_coverage"]);
    assert_eq!(success(take(w, proof, token))["events_written"], 0);
    dry
}

#[test]
fn a03_inherited_prefix_never_counts_as_child_work_in_either_order() {
    for parent_first in [false, true] {
        let (w, id) = started("child-order");
        let mut root = cx(&id);
        root["to"] = json!(4);
        if parent_first {
            import(&w, &parent(), &root);
        }
        for alias in ["child-1", "child-2"] {
            let (log, proof) = child(&id, alias);
            let dry = import(&w, &log, &proof);
            assert_eq!(dry["requests"], 2);
            assert_eq!(dry["binding"]["members"], 2);
            assert_eq!(dry["binding"]["agent_ref"], alias);
            assert_eq!(dry["binding"]["observed_usage"]["input_tokens"], 35);
            assert_eq!(dry["binding"]["observed_usage"]["output_tokens"], 11);
            assert_eq!(dry["binding"]["native_tools"]["confirmed"], 1);
            assert!(!dry["gap_reasons"].to_string().contains("compaction"));
        }
        if !parent_first {
            import(&w, &parent(), &root);
        }
        success(w.run(&w.tree, &["end", "--status", "succeeded"]));
        success(command(&w, &["validate"]));
        success(command(&w, &["sync", "rebuild"]));
        let report = success(command(
            &w,
            &["report", "task", &work_item("one"), "--members"],
        ));
        assert_eq!(report["request_coverage"]["observed_request_count"], 5);
        assert_eq!(report["observed_input_tokens"], 370);
        assert_eq!(report["observed_output_tokens"], 122);
        assert_eq!(report["tool_total_attempts"], 3);
        assert_eq!(report["total_tokens"], 492);
        for alias in ["root", "child-1", "child-2"] {
            assert_eq!(
                report["member_work"]["by_agent"][format!("{id}:{alias}")]["tool_attempts"],
                1
            );
        }
        let file = fs::read_to_string(w.runs().join(format!("{id}.jsonl"))).unwrap();
        assert!(!file.contains("private-") && !file.contains("desktop_usage"));
    }
}

#[test]
fn a03_copied_context_without_receipts_still_binds_the_preview() {
    let (w, id) = started("child-context");
    let (mut rows, mut proof) = child(&id, "child-1");
    rows[2] = json!({"type":"turn_context","payload":{"model":"gpt-5.2","effort":"high"}});
    rows[3] = tool("private-own-tool", false);
    rows[4] = tool("private-own-tool", true);
    rows[7] = counter(400, 200);
    rows.insert(8, json!({"type":"thread_settings_applied","payload":{}}));
    proof["requests"][0]["position"] = json!(9);
    proof["requests"][1]["position"] = json!(12);
    proof["to"] = json!(13);
    put(&w, &rows, &proof);
    let dry = success(take(&w, &proof, None));
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    rows[7] = counter(401, 200);
    put(&w, &rows, &proof);
    rejection(take(&w, &proof, dry["selection"].as_str()));
    assert_eq!(fs::read(&file).unwrap(), before);

    let retry = import(&w, &rows, &proof);
    assert_ne!(dry["selection"], retry["selection"]);
    assert_eq!(dry["binding"], retry["binding"]);
    let binding = &retry["binding"];
    assert_eq!(binding["members"], 2);
    assert_eq!(binding["observed_usage"]["input_tokens"], 35);
    assert_eq!(binding["observed_usage"]["output_tokens"], 11);
    assert_eq!(binding["native_tools"]["attempts"], 1);
    assert!(!binding["sampling"].to_string().contains("gpt-5.2"));
    let observations = binding["outcome_observations"].as_array().unwrap();
    let history = observations
        .iter()
        .find(|o| o["observation"] == "codex_child_history")
        .unwrap();
    assert_eq!(history["first"], 8);
    assert_eq!(history["inherited"], json!([]));
    assert_eq!(history["compactions"], json!([]));
}

#[test]
fn a03_only_an_admitted_child_receipt_settles_its_compaction() {
    let (w, id) = started("child-compaction");
    let (mut log, mut proof) = child(&id, "child-1");
    let routes = workflow(
        &w.tree,
        T3,
        &["--runtime", CX],
        "compaction",
        "codex_desktop_jsonl",
    );
    let route = routes
        .iter()
        .find(|r| r["via"] == "launch" && r["schema_version"] == 1)
        .unwrap();
    let limits = route["limits"].as_array().unwrap();
    assert!(limits.contains(&json!("inherited_marker_gap")), "{route}");
    let marker = json!({"type":"compacted","payload":{"compaction_response_id":"private-later",
        "latest_token_usage_record":log[11]["payload"]}});
    log.extend([marker.clone(), marker]);
    proof["to"] = json!(14);
    let dry = import(&w, &log, &proof);
    assert!(
        dry["gap_reasons"]
            .to_string()
            .contains("missing_compaction_response")
    );
    let report = || success(command(&w, &["report", "task", &work_item("one")]));
    let before = report();
    assert_eq!(before["request_coverage"]["observed_request_count"], 2);
    assert_eq!(before["observed_input_tokens"], 35);
    assert!(before["total_tokens"].is_null());
    assert_eq!(
        before["metric_coverage"]["requests"]["reasons"]["missing_compaction_response"],
        1
    );
    log.push(request("private-child-1", "private-later", 3, 1));
    proof["from"] = json!(15);
    proof["to"] = json!(15);
    proof["requests"] = json!([{"position":15,"response_id":"private-later"}]);
    import(&w, &log, &proof);
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
    let after = report();
    assert_eq!(after["total_tokens"], 50);
    assert!(!after.to_string().contains("missing_compaction_response"));
}

#[test]
fn a03_conflicting_or_unproven_history_leaves_the_run_unchanged() {
    let (w, id) = started("child-reject");
    let (rows, proof) = child(&id, "child-1");
    let routes = workflow(
        &w.tree,
        T3,
        &["--runtime", CX],
        "inherited-history",
        "codex_desktop_jsonl",
    );
    assert_eq!(routes.len(), 1);
    assert_eq!(routes[0]["schema_version"], proof["schema_version"]);
    assert_eq!(routes[0]["status"], "requires_evidence");
    assert!(
        routes[0]["requires"]
            .as_array()
            .unwrap()
            .contains(&json!("subagent_history_start_ordinal"))
    );
    let direct = workflow(
        &w.tree,
        "openai/codex/desktop",
        &[],
        "inherited-history",
        "codex_desktop_jsonl",
    );
    assert_eq!(direct[0]["status"], "unsupported");
    put(&w, &rows, &proof);
    let dry = success(take(&w, &proof, None));
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let refuse = |rows: &[Value], proof: &Value| {
        put(&w, rows, proof);
        for token in [None, dry["selection"].as_str()] {
            rejection(take(&w, proof, token));
            assert_eq!(fs::read(&file).unwrap(), before);
        }
    };
    for (index, field, value) in [
        (0, "forked_from_id", json!("private-other")),
        (0, "parent_thread_id", json!("private-other")),
        (0, "session_id", json!("private-other")),
        (0, "thread_source", json!("user")),
        (
            0,
            "source/subagent/thread_spawn/parent_thread_id",
            json!("private-other"),
        ),
        (0, "subagent_history_start_ordinal", Value::Null),
        (0, "subagent_history_start_ordinal", json!(7)),
        (0, "subagent_history_start_ordinal", json!(9)),
        (1, "id", json!("private-other")),
        (1, "session_id", json!("private-other")),
        (7, "thread_id", json!("private-child-1")),
        (8, "thread_id", json!(SESSION)),
        (8, "response_id", json!("private-before")),
    ] {
        let mut changed = rows.clone();
        *changed[index]
            .pointer_mut(&format!("/payload/{field}"))
            .unwrap() = value;
        refuse(&changed, &proof);
    }
    let mut changed = rows.clone();
    changed[2]["ordinal"] = Value::Null;
    refuse(&changed, &proof);
    for index in [0, 1] {
        let mut changed = rows.clone();
        changed[index]["payload"]["thread_id"] = json!("private-other");
        refuse(&changed, &proof);
    }
    for extra in [
        json!({"type":"unknown","payload":{}}),
        json!({"type":"session_meta","payload":{"id":SESSION,"session_id":SESSION,
            "forked_from_id":"private-other"}}),
    ] {
        let mut changed = rows.clone();
        changed[1] = extra;
        refuse(&changed, &proof);
    }
    let mut changed = rows.clone();
    changed[2] = request(SESSION, "private-before", 77, 2);
    refuse(&changed, &proof);
    let mut changed = rows.clone();
    changed[6]["missing_initial_baseline"] = json!(true);
    refuse(&changed, &proof);
    let mut changed = rows.clone();
    changed[0]["payload"]["forked_from_ordinal_exclusive"] = json!(8);
    refuse(&changed, &proof);
    for extra in [
        rows[1].clone(),
        request("private-child-1", "private-at", 31, 10),
        request(SESSION, "private-tail", 1, 1),
        json!({"type":"event_msg","payload":{"type":"thread_rolled_back"}}),
    ] {
        let mut changed = rows.clone();
        changed.push(extra);
        refuse(&changed, &proof);
    }
    let mut earlier = proof.clone();
    earlier["from"] = json!(7);
    refuse(&rows, &earlier);
    let mut unbound = proof.clone();
    unbound.as_object_mut().unwrap().remove("native_delegation");
    refuse(&rows, &unbound);
    unbound["agent_ref"] = json!("root");
    refuse(&rows, &unbound);
    rejection(command(
        &w,
        &["ingest", "inspect", "codex", "--file", "cx.jsonl"],
    ));
    assert_eq!(fs::read(&file).unwrap(), before);
}

#[test]
fn a03_replay_and_copied_responses_must_agree_with_stored_evidence() {
    let (w, id) = started("child-conflict");
    let (rows, proof) = child(&id, "child-1");
    let dry = import(&w, &rows, &proof);
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    for i in [2, 8] {
        let mut different = rows.clone();
        different[i]["payload"]["usage"]["input_tokens"] = json!(500);
        put(&w, &different, &proof);
        for token in [None, dry["selection"].as_str()] {
            rejection(take(&w, &proof, token));
        }
    }
    let mut root = parent();
    root[1]["payload"]["usage"]["input_tokens"] = json!(500);
    put(&w, &root, &cx(&id));
    rejection(take(&w, &cx(&id), None));
    assert_eq!(fs::read(&file).unwrap(), before);

    // Once the parent is bound, replays can emit a native usage
    // observation instead of replacing the original request envelope.
    let parent_proof = cx(&id);
    let parent_dry = import(&w, &parent(), &parent_proof);
    let bound = fs::read(&file).unwrap();
    put(&w, &root, &parent_proof);
    for token in [None, parent_dry["selection"].as_str()] {
        rejection(take(&w, &parent_proof, token));
        assert_eq!(fs::read(&file).unwrap(), bound);
    }

    // Disclosing a previously unknown subset need not revise any count.
    let mut supplemented = parent();
    supplemented[1]["payload"]["usage"]["cached_input_tokens"] = json!(60);
    import(&w, &supplemented, &parent_proof);
    success(command(&w, &["validate"]));
    let report = success(command(&w, &["report", "task", &work_item("one")]));
    assert_eq!(report["observed_input_tokens"], 335);
    assert_eq!(report["total_tokens"], 446);
}

#[test]
fn a03_late_history_checks_all_native_readings_of_the_parent() {
    let (w, id) = started("child-after-parent-update");
    let proof = cx(&id);
    import(&w, &parent(), &proof);
    let mut changed = parent();
    changed[1]["payload"]["usage"]["input_tokens"] = json!(500);
    // The root alone can retain competing readings as a usage gap.
    import(&w, &changed, &proof);
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let (rows, proof) = child(&id, "child-1");
    put(&w, &rows, &proof);
    rejection(take(&w, &proof, None));
    assert_eq!(fs::read(&file).unwrap(), before);
    success(command(&w, &["validate"]));
}

fn events(w: &Workspace, id: &str) -> Vec<EventEnvelope> {
    fs::read_to_string(w.runs().join(format!("{id}.jsonl")))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

fn reject_replay(db: &mut TelemetryDb, batch: &[EventEnvelope]) {
    let task = work_item("one");
    let before = db.task_summary(&task).unwrap();
    let error = db.ingest_events(batch).unwrap_err();
    assert!(error.contains("conflicting_history"), "{error}");
    assert_eq!(db.task_summary(&task).unwrap(), before);
}

#[test]
fn a03_replayed_requests_must_match_the_inherited_history() {
    let (w, id) = started("child-request-replay");
    let mut rows = parent();
    rows.push(request(SESSION, "private-uncopied", 23, 4));
    let mut proof = cx(&id);
    proof["to"] = json!(5);
    proof["requests"].as_array_mut().unwrap().push(json!({
        "position":5, "response_id":"private-uncopied"
    }));
    import(&w, &rows, &proof);
    let root = events(&w, &id);
    let (rows, proof) = child(&id, "child-1");
    import(&w, &rows, &proof);
    let all = events(&w, &id);
    let request_with = |input| {
        all.iter().find(|e| matches!(&e.payload,
            EventPayload::RequestCompleted { usage, .. } if usage.input_tokens == Some(input)
        )).unwrap().clone()
    };

    // A compatible cache disclosure is a separate reading, not a rewrite
    // of the original request. Use it to check rollback and retry.
    let mut more = parent();
    more[1]["payload"]["usage"]["cached_input_tokens"] = json!(60);
    import(&w, &more, &cx(&id));
    let cache = events(&w, &id)
        .into_iter()
        .find(|e| {
            matches!(
                e.payload,
                EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::PlannerUsage(_)
                }
            )
        })
        .unwrap();

    let path = w.root.join("request-replay.db");
    let mut db = TelemetryDb::open(&path).unwrap();
    db.ingest_events(&all).unwrap();
    drop(db);
    let mut db = TelemetryDb::open(&path).unwrap();
    let task = work_item("one");
    let before = db.task_summary(&task).unwrap();
    assert_eq!(db.ingest_events(&all).unwrap(), 0);
    for input in [300, 30, 23] {
        let mut replay = request_with(input);
        let EventPayload::RequestCompleted { provenance, .. } = &mut replay.payload else {
            unreachable!()
        };
        provenance.producer_instance_id = "another-producer".into();
        assert_eq!(db.ingest_events(std::slice::from_ref(&replay)).unwrap(), 0);
        let EventPayload::RequestCompleted { usage, .. } = &mut replay.payload else {
            unreachable!()
        };
        usage.input_tokens = Some(500);
        if input == 23 {
            // Same Run and same parent, but this response was never copied.
            assert_eq!(db.ingest_events(&[replay]).unwrap(), 0);
            assert_eq!(db.task_summary(&task).unwrap(), before);
            continue;
        }

        reject_replay(&mut db, std::slice::from_ref(&replay));
        reject_replay(&mut db, &[cache.clone(), replay.clone()]);
        reject_replay(
            &mut db,
            &[replay.clone(), request_with(input), cache.clone()],
        );

        // Exercise both orders with an empty database and with only the
        // parent committed. The history itself can arrive after the replay.
        for committed in [0, root.len()] {
            for first in [false, true] {
                let mut fresh = TelemetryDb::open_in_memory().unwrap();
                fresh.ingest_events(&all[..committed]).unwrap();
                let mut batch = all[committed..].to_vec();
                batch.insert(if first { 0 } else { batch.len() }, replay.clone());
                reject_replay(&mut fresh, &batch);
                if committed > 0 && input == 300 {
                    // The rejected batch must not leave a history behind.
                    assert_eq!(
                        fresh.ingest_events(std::slice::from_ref(&replay)).unwrap(),
                        0
                    );
                }
                assert_eq!(fresh.ingest_events(&all).unwrap(), all.len() - committed);
            }
        }
    }
    assert_eq!(db.ingest_events(std::slice::from_ref(&cache)).unwrap(), 1);
    assert_eq!(db.ingest_events(&[cache]).unwrap(), 0);
    assert_eq!(db.ingest_events(&all).unwrap(), 0);
    assert_eq!(db.task_summary(&task).unwrap().total_tokens, Some(473));
}

#[test]
fn a03_child_history_survives_incremental_projection_without_tools() {
    use agent_run_tracker::{
        identity::PublicAnchor,
        outcomes::{Fact, fact},
    };

    let (w, id) = started("child-incremental");
    let (rows, mut proof) = child(&id, "child-1");
    proof["to"] = json!(8);
    proof["requests"].as_array_mut().unwrap().truncate(1);
    import(&w, &rows, &proof);
    let first = events(&w, &id);
    let history = first
        .iter()
        .find_map(|e| match fact(e) {
            Some(Fact::CodexChildHistory(h)) => Some(h.clone()),
            _ => None,
        })
        .unwrap();
    let event = |h| ExecutionFact::Outcome(Box::new(Fact::CodexChildHistory(h))).event(&id, 0);
    let path = w.root.join("history.db");
    let mut db = TelemetryDb::open(&path).unwrap();
    assert!(db.ingest_events(&[event(history.clone())]).is_err());
    db.ingest_events(&first).unwrap();
    drop(db);
    let mut db = TelemetryDb::open(&path).unwrap();
    let before = db.task_summary(&work_item("one")).unwrap();
    let mut changed = history.clone();
    changed.first -= 1;
    assert!(
        db.ingest_events(&[event(changed)])
            .unwrap_err()
            .contains("conflicting_history")
    );
    assert_eq!(before, db.task_summary(&work_item("one")).unwrap());
    import(&w, &parent(), &cx(&id));
    let mut combined = events(&w, &id);
    db.ingest_events(&combined[first.len()..]).unwrap();
    let mut cold = TelemetryDb::open_in_memory().unwrap();
    cold.load_repo_dir(&w.data.join("data/v1/repos/demo"))
        .unwrap();
    assert_eq!(
        db.task_summary(&work_item("one")).unwrap(),
        cold.task_summary(&work_item("one")).unwrap()
    );

    // The same native reading appended to an existing projection or
    // delivered with its whole Run must fail without changing the report.
    let before = db.task_summary(&work_item("one")).unwrap();
    for agent in ["root", "child-1"] {
        let member = combined
            .iter()
            .find_map(|event| match &event.payload {
                EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::HostedMember(member),
                } if member.agent_ref == agent => Some(member),
                _ => None,
            })
            .unwrap();
        let mut fields = [None; usage::FIELDS];
        fields[usage::INPUT] = Some(500);
        let update = ExecutionFact::PlannerUsage(Box::new(PlannerUsage {
            subject: member.subject(),
            fields,
            observed: None,
            revision: None,
        }))
        .event(&id, 0);
        assert!(
            db.ingest_events(std::slice::from_ref(&update))
                .unwrap_err()
                .contains("conflicting_history")
        );
        assert_eq!(before, db.task_summary(&work_item("one")).unwrap());
        let mut batch = combined.clone();
        batch.push(update);
        let mut fresh = TelemetryDb::open_in_memory().unwrap();
        assert!(
            fresh
                .ingest_events(&batch)
                .unwrap_err()
                .contains("conflicting_history")
        );
        assert_eq!(fresh.task_summary(&work_item("one")).unwrap().total_runs, 0);
    }

    let mut changed = history;
    for (_, digest) in &mut changed.inherited {
        *digest = PublicAnchor::derive("demo", "different");
    }
    *combined
        .iter_mut()
        .find(|e| matches!(fact(e), Some(Fact::CodexChildHistory(_))))
        .unwrap() = event(changed);
    let mut invalid = TelemetryDb::open_in_memory().unwrap();
    assert!(
        invalid
            .ingest_events(&combined)
            .unwrap_err()
            .contains("conflicting_history")
    );
    assert_eq!(
        invalid.task_summary(&work_item("one")).unwrap().total_runs,
        0
    );
}
