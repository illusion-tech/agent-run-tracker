//! #198. Synthetic T3 threads whose names need URI escapes, delegated
//! Claude Code work in its own Run and adjacent compaction logs.
use super::*;

const TASK_THREAD: &str = "thread:delegated-task:command%3Aprivate-1";
const MSG: &str = "private-main.jsonl";
const LOG: &str = "private-calls.jsonl";

/// Keep the expected encodings literal, independent of the implementation.
const THREADS: [(&str, &str); 5] = [
    ("demo", "demo"),
    ("child:demo", "child%3Ademo"),
    ("child:demo%2F1", "child%3Ademo%252F1"),
    ("half%", "half%25"),
    (
        TASK_THREAD,
        "thread%3Adelegated-task%3Acommand%253Aprivate-1",
    ),
];

fn rethread(proof: &Value, raw: &str, encoded: &str) -> Value {
    let text = proof.to_string().replace(
        &format!("run:thread:{ROOT}:"),
        &format!("run:thread:{encoded}:"),
    );
    let mut p: Value = serde_json::from_str(&text).unwrap();
    p["thread"]["threadId"] = json!(raw);
    p
}

fn child_run(w: &Workspace, parent: Option<&str>) -> String {
    child_in(w, &w.tree, parent)
}

fn child_in(w: &Workspace, tree: &std::path::Path, parent: Option<&str>) -> String {
    let id = start_child(w, tree, parent);
    success(w.run(tree, &["end", "--status", "succeeded"]));
    id
}

fn start_child(w: &Workspace, tree: &std::path::Path, parent: Option<&str>) -> String {
    let task = work_item("one");
    let mut args = vec![
        "start",
        "--harness",
        T3,
        "--runtime",
        CC,
        "--role",
        "review",
        "--year-month",
        MONTH,
        "--task",
        &task,
    ];
    if let Some(id) = parent {
        args.extend(["--parent", id]);
    }
    success(w.run(tree, &args))["run_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// One completed launch with two messages around a compaction. The first
/// message has two blocks.
fn delegate(run: &str, thread: (&str, &str)) -> Value {
    let id = format!("run:thread:{}:ordinal:1", thread.1);
    let item = |kind: &str, native: &str| {
        json!({"runId":id, "type":kind,
            "itemId":format!("turn-item:provider:claudeAgent:native-item:{native}")})
    };
    json!({
        "schema_version":5, "run_id":run,
        "thread":{"threadId":thread.0, "activeRunId":null, "runCount":1},
        "fromOrdinal":1, "toOrdinal":1,
        "recentRuns":[{"ordinal":1, "runId":id, "status":"completed",
            "providerInstanceId":"claudeAgent", "fileIndex":0}],
        "items":[
            item("assistant_message", "msg_private-a%3Atext%3A0"),
            item("dynamic_tool", "toolu_private-a"),
            item("assistant_message", "msg_private-b%3Atext%3A0")
        ],
        "delegation":{"delegationId":"private-delegation", "parentThreadId":ROOT,
            "childThreadId":thread.0}
    })
}

pub(super) fn message(id: &str, second: u32, content: Value, input: u64) -> Value {
    json!({"type":"assistant", "uuid":format!("private-{id}-{second}"), "parentUuid":"private-x",
        "sessionId":"private-cc", "version":"2.1.358",
        "timestamp":format!("2026-12-04T02:00:{second:02}Z"),
        "message":{"id":id, "role":"assistant", "model":"claude-opus-4-6",
            "content":[content], "stop_reason":"end_turn",
            "usage":{"input_tokens":input, "cache_read_input_tokens":0,
                     "cache_creation_input_tokens":0, "output_tokens":10}}})
}

fn boundary(uuid: &str, second: u32) -> Value {
    json!({"type":"system", "subtype":"compact_boundary", "uuid":uuid, "parentUuid":null,
        "sessionId":"private-cc", "version":"2.1.358",
        "timestamp":format!("2026-12-04T02:00:{second:02}Z")})
}

pub(super) fn transcript() -> Vec<Value> {
    vec![
        json!({"type":"user", "uuid":"private-seg", "parentUuid":null, "sessionId":"private-cc",
            "version":"2.1.358", "timestamp":"2026-12-04T02:00:00Z",
            "message":{"content":"private-prompt"}}),
        message(
            "msg_private-a",
            10,
            json!({"type":"text","text":"private"}),
            100,
        ),
        message(
            "msg_private-a",
            11,
            json!({"type":"tool_use","id":"toolu_private-a","name":"Read","input":{}}),
            100,
        ),
        boundary("private-seg-2", 20),
        message(
            "msg_private-b",
            30,
            json!({"type":"text","text":"private"}),
            40,
        ),
    ]
}

pub(super) fn call(id: &str, root: &str, from: u32, to: u32) -> [Value; 2] {
    let row = |uuid: String, parent: Value, second: u32, body: Value| {
        let mut attachment = json!({"type":"model_call", "source":"compact"});
        attachment
            .as_object_mut()
            .unwrap()
            .extend(body.as_object().unwrap().clone());
        json!({"type":"attachment", "agentId":"model-calls", "isSidechain":true,
            "uuid":uuid, "parentUuid":parent, "sessionId":"private-cc", "version":"2.1.358",
            "timestamp":format!("2026-12-04T02:00:{second:02}Z"), "attachment":attachment})
    };
    let sent = format!("private-sent-{id}");
    [
        row(
            sent.clone(),
            Value::Null,
            from,
            json!({"sent":{"model":"claude-opus-4-6",
            "output_config":{"effort":"high"}, "from":{"runs":[{"first":root}]}}}),
        ),
        row(
            format!("private-came-{id}"),
            json!(sent),
            to,
            json!({"came":{
            "requestId":format!("req_private-{id}"), "isAnswered":true, "isAborted":false,
            "stop_reason":"end_turn", "usage":{"input_tokens":7, "output_tokens":3,
            "cache_read_input_tokens":0, "cache_creation_input_tokens":0}}}),
        ),
    ]
}

fn save(w: &Workspace, name: &str, rows: &[Value]) {
    let text: String = rows.iter().map(|r| format!("{r}\n")).collect();
    fs::write(w.tree.join(name), text).unwrap();
}

/// A parent Run on `ROOT` and a child Run that names it.
fn family(label: &str) -> (Workspace, String, [String; 1]) {
    let (w, parent) = started(label);
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let child = child_run(&w, Some(&parent));
    save(&w, MSG, &transcript());
    save(&w, LOG, &call("one", "private-seg", 12, 19));
    (w, parent, [child])
}

fn authorized(mut proof: Value) -> Value {
    proof["recentRuns"][0]["compactionFileIndex"] = json!(1);
    proof
}

#[test]
fn escaped_threads_import_every_engine_and_reject_other_encodings() {
    // One workspace per spelling would only repeat the setup. A preview
    // stores nothing, so one fixture serves all threads.
    let (w, runs, full) = fixture("delegate-encoding");
    let codex_only = {
        let mut p = full.clone();
        p["toOrdinal"] = json!(1);
        p["recentRuns"].as_array_mut().unwrap().truncate(1);
        p["items"].as_array_mut().unwrap().truncate(1);
        p
    };
    let base = success(ingest(&w, &runs, &full, &FILES, None));
    for (raw, encoded) in &THREADS[..4] {
        let p = rethread(&full, raw, encoded);
        let dry = success(ingest(&w, &runs, &p, &FILES, None));
        assert_eq!(dry["turns"], base["turns"], "{raw}");
    }
    for (raw, wrong) in [
        ("child:demo", "child:demo"),
        ("child:demo", "child%3ademo"),
        ("child:demo", "child%253Ademo"),
        ("child:demo%2F1", "child%3Ademo%2F1"),
        ("demo", "dem%6F"),
        ("demo", "child%3Ademo"),
    ] {
        for (runs, proof) in [(&runs[..], &full), (&runs[..1], &codex_only)] {
            let p = rethread(proof, raw, wrong);
            reject(ingest(&w, runs, &p, &FILES, None), "unverified_t3_item");
        }
    }
    let mut p = rethread(&full, "child:demo", "child%3Ademo");
    p["recentRuns"][1]["runId"] = json!("run:thread:child%3Ademo:ordinal:3");
    reject(ingest(&w, &runs, &p, &FILES, None), "unverified_t3_item");
    // An activity item of another thread cannot attach to the same ordinal.
    let mut p = rethread(&full, "child:demo", "child%3Ademo");
    p["items"][1]["runId"] = json!("run:thread:child%2Fdemo:ordinal:2");
    reject(ingest(&w, &runs, &p, &FILES, None), "unverified_t3_item");
}

#[test]
fn no_engine_can_select_a_t3_delegate_as_an_independent_root() {
    let (w, runs, full) = fixture("delegate-root");
    let before = snapshot(&w, &runs);
    // Isolate each engine so that a Claude launch cannot mask a missing
    // check for a Codex or Antigravity launch on the same timeline.
    for index in 0..3 {
        let mut p = full.clone();
        let launch = &full["recentRuns"][index];
        p["run_id"] = json!(runs[index]);
        p["fromOrdinal"] = launch["ordinal"].clone();
        p["toOrdinal"] = launch["ordinal"].clone();
        p["recentRuns"] = json!([launch]);
        p["recentRuns"][0]["fileIndex"] = json!(0);
        p["items"]
            .as_array_mut()
            .unwrap()
            .retain(|item| item["runId"] == launch["runId"]);
        let preview = |(raw, encoded)| {
            ingest(
                &w,
                &runs[index..=index],
                &rethread(&p, raw, encoded),
                &FILES[index..=index],
                None,
            )
        };
        success(preview(THREADS[2]));
        reject(preview(THREADS[4]), "invalid_delegation");
    }
    assert_eq!(snapshot(&w, &runs), before);
}

#[test]
fn codex_and_antigravity_delegates_still_accept_verified_launches() {
    for (engine, file) in [(CX, "cx.json"), (AG, "ag.json")] {
        let (w, run) = started("verified-delegate");
        let mut launch = if engine == CX { cx(&run) } else { ag(&run) };
        launch["host_thread_id"] = json!(TASK_THREAD);
        launch["agent_ref"] = json!("child-1");
        launch["delegation"] = json!({
            "parent_host_thread_id": ROOT, "child_host_thread_id": TASK_THREAD,
            "delegation_id": "private-delegation"
        });
        fs::write(w.tree.join(file), launch.to_string()).unwrap();
        let import = |token| collect_for(&w, &run, engine, token, Some("child-1"));
        let dry = success(import(None));
        assert_eq!(dry["binding"]["delegated"], true);
        assert_eq!(dry["binding"]["agent_ref"], "child-1");
        success(import(dry["selection"].as_str()));
        success(command(&w, &["validate"]));
    }
}

#[test]
fn escaped_threads_persist_replay_and_keep_ordinary_references() {
    let (w, runs, full) = fixture("delegate-replay");
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let p = rethread(&full, "child:demo%2F1", "child%3Ademo%252F1");
    let dry = success(ingest(&w, &runs, &p, &FILES, None));
    let token = dry["selection"].as_str();
    success(ingest(&w, &runs, &p, &FILES, token));
    let saved = snapshot(&w, &runs);
    assert_eq!(
        success(ingest(&w, &runs, &p, &FILES, token))["events_written"],
        0
    );
    assert_eq!(snapshot(&w, &runs), saved);
    // The public reference digests exactly the host identifier.
    let reference = |id: &str| {
        agent_run_tracker::identity::PublicAnchor::derive("art-t3-run-v1", id).to_string()
    };
    for (n, text) in saved.iter().enumerate() {
        let id = format!("run:thread:child%3Ademo%252F1:ordinal:{}", n + 1);
        assert!(text.contains(&reference(&id)));
    }
    observed(&w, &runs, 4, 1200, 350);

    let (w, runs, full) = fixture("delegate-ordinary");
    let dry = success(ingest(&w, &runs, &full, &FILES, None));
    success(ingest(&w, &runs, &full, &FILES, dry["selection"].as_str()));
    for (n, text) in snapshot(&w, &runs).iter().enumerate() {
        assert!(text.contains(&reference(&format!("run:thread:{ROOT}:ordinal:{}", n + 1))));
    }
}

#[test]
fn a_delegated_review_keeps_its_parent_without_joining_the_parent_thread() {
    let (w, parent, runs) = family("delegate-review");
    let p = delegate(&runs[0], THREADS[4]);
    let routes = workflow(
        &w.tree,
        T3,
        &["--runtime", CC],
        "host-delegation",
        "claude_code_transcript",
    );
    let route = &routes[0];
    assert_eq!(route["status"], "requires_evidence");
    assert_eq!(route["via"], "timeline");
    assert_eq!(route["schema_version"], p["schema_version"]);
    for field in [
        "encoded_launch_id",
        "timeline_delegation",
        "own_run_with_parent",
    ] {
        assert!(
            route["requires"]
                .as_array()
                .unwrap()
                .contains(&json!(field))
        );
    }
    assert!(
        route["limits"]
            .as_array()
            .unwrap()
            .contains(&json!("no_delegate_root"))
    );
    let files = [MSG];
    let dry = success(ingest(&w, &runs, &p, &files, None));
    let turn = &dry["turns"][0];
    assert_eq!(turn["requests"], 2);
    assert_eq!(turn["delegated"], true);
    assert_eq!(turn["observed_usage"]["input_tokens"], 140);
    // The unread log leaves a visible gap and no guessed usage.
    assert_eq!(turn["compactions"], 0);
    assert_eq!(turn["missing_compactions"], 1);
    let token = dry["selection"].as_str();
    success(ingest(&w, &runs, &p, &files, token));
    assert_eq!(
        success(ingest(&w, &runs, &p, &files, token))["events_written"],
        0
    );
    let text = snapshot(&w, &runs).remove(0);
    assert!(!text.contains("private-") && !text.contains("sel_"));
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
    let report = success(command(
        &w,
        &["report", "task", &work_item("one"), "--members"],
    ));
    assert!(report["total_tokens"].is_null());
    assert_eq!(report["observed_input_tokens"], 140);
    let members = report["member_work"]["members"].as_array().unwrap();
    assert_eq!(members.len(), 2);
    for m in members {
        assert_eq!(m["storing_run"], runs[0].as_str());
        assert_eq!(m["agent"]["value"]["agent"], format!("{}:root", runs[0]));
        assert_eq!(m["runtime"], CC);
        assert_eq!(m["declared_role"], "review");
    }
    let start: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(start["parent_run_id"], parent.as_str());
    let member = text
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|e| e["fact"]["kind"] == "hosted_member")
        .unwrap();
    let thread = |id: &str| {
        agent_run_tracker::identity::PublicAnchor::derive("art-t3-thread-v1", id).to_string()
    };
    assert_eq!(member["fact"]["root_thread"], thread(ROOT));
    assert_eq!(member["fact"]["host_thread"], thread(TASK_THREAD));
    assert!(member["fact"]["delegation"].is_string());
}

#[test]
fn draft_parent_after_delegation() {
    draft_parent(false);
}

#[test]
fn draft_parent_before_delegation() {
    draft_parent(true);
}

fn draft_parent(shelve_first: bool) {
    let w = Workspace::new("delegate-draft");
    w.declare(&w.tree);
    let oid = w.commit();
    let tree = w.root.join("review");
    crate::run_git(
        &w.tree,
        &["worktree", "add", "--detach", tree.to_str().unwrap()],
    );
    evidence::members::baseline(&w);
    let start = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            T3,
            "--runtime",
            CX,
            "--year-month",
            MONTH,
        ],
    ));
    let parent = start["run_id"].as_str().unwrap();
    success(w.run(&w.tree, &["link-commit", "--oid", &oid]));
    fs::write(w.tree.join("cx.jsonl"), CODEX).unwrap();
    fs::write(w.tree.join("cx.json"), cx(parent).to_string()).unwrap();
    let selection = preview(&w, parent, CX);
    success(collect(&w, parent, CX, Some(&selection)));
    let original = fs::read(start["jsonl_path"].as_str().unwrap()).unwrap();
    let apply = |args: &[&str]| {
        let dry = success(w.run(&w.tree, args));
        let key = dry["selection"].as_str().unwrap();
        success(w.run(&w.tree, &[args, &["--expect-selection", key]].concat()))
    };
    let shelve = ["shelve", "--expect-run", parent];
    if shelve_first {
        apply(&shelve);
    }
    let runs = [child_in(&w, &tree, Some(parent))];
    save(&w, MSG, &transcript());
    let proof = delegate(&runs[0], THREADS[4]);
    let dry = success(ingest(&w, &runs, &proof, &[MSG], None));
    success(ingest(&w, &runs, &proof, &[MSG], dry["selection"].as_str()));
    let summary = ["report", "summary", "--db", "warm.sqlite"];
    if !shelve_first {
        assert_eq!(success(command(&w, &summary))["total_runs"], 2);
        apply(&shelve);
    }
    success(command(&w, &["validate"]));
    let child = snapshot(&w, &runs).remove(0);
    let cold = success(command(&w, &["sync", "rebuild", "--db", "cold.sqlite"]));
    assert_eq!(cold["events_ingested"], child.lines().count());
    check_draft_cache(&w, parent, &oid, &runs[0], &child);
    let visible = success(command(&w, &summary));
    assert_eq!(visible["total_runs"], 1);
    assert_eq!(visible["total_requests"], 2);
    let task = work_item("one");
    let report = ["report", "task", &task, "--members", "--db", "cold.sqlite"];
    let delegated = success(command(&w, &report));
    assert_eq!(delegated["observed_input_tokens"], 140);
    assert_eq!(delegated["runs"].as_array().unwrap().len(), 1);
    assert_eq!(delegated["runs"][0]["run_id"], runs[0]);
    let publish = ["publish", "--task", &task, "--via", "push", "--dry-run"];
    reject_other(command(&w, &publish), "missing_member_endpoint");
    reject_other(
        command(
            &w,
            &["publish", "--run", parent, "--via", "push", "--dry-run"],
        ),
        "run_is_draft",
    );
    assert_eq!(
        fs::read(start["jsonl_path"].as_str().unwrap()).unwrap(),
        original
    );
    apply(&["resume", "--run", parent, "--task", &task]);
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let restored = success(command(&w, &report));
    assert_eq!(restored["runs"].as_array().unwrap().len(), 2);
    assert_eq!(restored["observed_input_tokens"], 440);
    let db = agent_run_tracker::store::TelemetryDb::open(&w.tree.join("cold.sqlite")).unwrap();
    assert!(db.member_endpoint(parent).unwrap().is_some());
    db.commit_link_main_oid(parent, &oid).unwrap();
    assert_eq!(success(command(&w, &summary))["total_requests"], 3);
    assert_eq!(snapshot(&w, &runs)[0], child);
    assert_eq!(
        success(command(&w, &publish))["member_scope"]["required_runs"],
        json!([parent])
    );
}

fn check_draft_cache(w: &Workspace, parent: &str, oid: &str, id: &str, child: &str) {
    let mut db = agent_run_tracker::store::TelemetryDb::open(&w.tree.join("cold.sqlite")).unwrap();
    assert!(db.member_endpoint(parent).unwrap().is_none());
    assert!(db.commit_link_main_oid(parent, oid).is_err());
    let rows = db.list_runs(None, None).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].run_id, id);
    // Its start and measurements remain unavailable even though the
    // parent is a valid endpoint for this visible child.
    let draft = snapshot(w, &[parent.to_owned()]).remove(0);
    let events: Vec<_> = draft
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let before = db.global_summary().unwrap();
    assert_eq!(db.ingest_events(&events).unwrap_err(), "run_is_draft");
    assert_eq!(db.global_summary().unwrap(), before);
    assert!(db.member_endpoint(parent).unwrap().is_none());
    // The draft's original thread still constrains the child. A failed
    // rebuild must also roll back the private context for incremental replay.
    use agent_run_tracker::{
        identity::PublicAnchor,
        schema::{EventEnvelope, EventPayload, ExecutionFact},
    };
    let replay: Vec<EventEnvelope> = child
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut wrong = String::new();
    for mut event in replay.iter().cloned() {
        if let EventPayload::ExecutionEvidence {
            fact: ExecutionFact::HostedMember(mut member),
        } = event.payload
        {
            member.root_thread = PublicAnchor::derive("art-t3-thread-v1", "private-stranger");
            event = ExecutionFact::HostedMember(member).event(id, event.recorded_at_ms.unwrap());
        }
        wrong.push_str(&serde_json::to_string(&event).unwrap());
        wrong.push('\n');
    }
    let path = w.runs().join(format!("{id}.jsonl"));
    fs::write(&path, wrong).unwrap();
    let dir = w.data.join("data/v1/repos/demo");
    assert_eq!(
        db.rebuild_repo_dir(&dir).unwrap_err(),
        "invalid_member_endpoint"
    );
    fs::write(&path, child).unwrap();
    assert_eq!(db.ingest_events(&replay).unwrap(), 0);
}

#[test]
fn a_delegate_needs_matching_evidence_and_a_parent_run() {
    let (w, parent, runs) = family("delegate-evidence");
    let good = delegate(&runs[0], THREADS[4]);
    let before = snapshot(&w, &runs);
    let mut missing = good.clone();
    missing.as_object_mut().unwrap().remove("delegation");
    let mut cases = vec![missing];
    for (field, value) in [
        ("childThreadId", json!("private-other")),
        ("parentThreadId", json!(TASK_THREAD)),
        ("parentThreadId", json!("")),
        ("delegationId", json!(" ")),
    ] {
        let mut p = good.clone();
        p["delegation"][field] = value;
        cases.push(p);
    }
    let mut p = good.clone();
    p["recentRuns"][0]["providerInstanceId"] = json!("codex");
    cases.push(p);
    for p in &cases {
        reject(ingest(&w, &runs, p, &[MSG], None), "invalid_delegation");
    }
    let orphan = [child_run(&w, None)];
    let mut p = good.clone();
    p["run_id"] = json!(orphan[0]);
    reject(ingest(&w, &orphan, &p, &[MSG], None), "invalid_delegation");
    // Once the parent's own thread is known, the evidence must name it.
    fs::write(w.tree.join(FILES[0]), codex_log(1)).unwrap();
    let mut own = projection(&parent);
    own["toOrdinal"] = json!(1);
    own["thread"]["runCount"] = json!(1);
    own["recentRuns"].as_array_mut().unwrap().truncate(1);
    own["items"].as_array_mut().unwrap().truncate(1);
    let target = [parent];
    let dry = success(ingest(&w, &target, &own, &FILES[..1], None));
    success(ingest(
        &w,
        &target,
        &own,
        &FILES[..1],
        dry["selection"].as_str(),
    ));
    let mut p = good.clone();
    p["delegation"]["parentThreadId"] = json!("private-stranger");
    reject(
        ingest(&w, &runs, &p, &[MSG], None),
        "invalid_member_endpoint",
    );
    assert_eq!(snapshot(&w, &runs), before);
    let dry = success(ingest(&w, &runs, &good, &[MSG], None));
    success(ingest(&w, &runs, &good, &[MSG], dry["selection"].as_str()));
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
}

#[test]
fn the_first_parent_measurement_must_agree_with_an_existing_child() {
    let (w, parent, runs) = family("delegate-parent-later");
    let p = delegate(&runs[0], THREADS[4]);
    let dry = success(ingest(&w, &runs, &p, &[MSG], None));
    success(ingest(&w, &runs, &p, &[MSG], dry["selection"].as_str()));

    fs::write(w.tree.join(FILES[0]), codex_log(1)).unwrap();
    let mut own = projection(&parent);
    own["toOrdinal"] = json!(1);
    own["thread"]["runCount"] = json!(1);
    own["recentRuns"].as_array_mut().unwrap().truncate(1);
    own["items"].as_array_mut().unwrap().truncate(1);
    let target = [parent];
    let before = snapshot(&w, &target);
    let wrong = rethread(&own, "other", "other");
    reject(
        ingest(&w, &target, &wrong, &FILES[..1], None),
        "invalid_member_endpoint",
    );
    assert_eq!(snapshot(&w, &target), before);
    let dry = success(ingest(&w, &target, &own, &FILES[..1], None));
    success(ingest(
        &w,
        &target,
        &own,
        &FILES[..1],
        dry["selection"].as_str(),
    ));
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
}

#[test]
fn a_delegate_depends_on_the_registered_parent_in_the_dataset_and_at_publication() {
    let (w, parent, runs) = family("delegate-publication");
    evidence::members::baseline(&w);
    let p = delegate(&runs[0], THREADS[4]);
    let dry = success(ingest(&w, &runs, &p, &[MSG], None));
    success(ingest(&w, &runs, &p, &[MSG], dry["selection"].as_str()));
    let child_only = ["publish", "--run", &runs[0], "--via", "push", "--dry-run"];
    reject_other(command(&w, &child_only), "missing_member_endpoint");
    let full = success(command(
        &w,
        &[
            "publish",
            "--task",
            &work_item("one"),
            "--via",
            "push",
            "--dry-run",
        ],
    ));
    assert_eq!(full["member_scope"]["required_runs"], json!([parent]));
    let file = w.runs().join(format!("{parent}.jsonl"));
    fs::rename(file, w.tree.join("withheld.jsonl")).unwrap();
    reject_other(command(&w, &["validate"]), "missing_member_endpoint");
    assert!(!command(&w, &["sync", "rebuild"]).status.success());
}

#[test]
fn pages_preserve_escaped_delegate_ownership_and_authorized_compactions() {
    use super::pages::pages;

    let (w, parent, runs) = family("pages-delegate");
    let plain = delegate(&runs[0], THREADS[4]);
    let expected = success(ingest(
        &w,
        &runs,
        &authorized(plain.clone()),
        &[MSG, LOG],
        None,
    ));
    let mut header = plain["recentRuns"][0].clone();
    header.as_object_mut().unwrap().remove("fileIndex");
    let mut input = json!({
        "schema_version":1, "fromOrdinal":1, "toOrdinal":1,
        "pages":[{"thread":plain["thread"], "recentRuns":[header], "items":plain["items"]}],
        "bindings":[{"ordinal":1, "source":"main"}]
    });
    let files = [("main", MSG), ("record", LOG)];
    let before = snapshot(&w, &runs);
    let parent_before = snapshot(&w, std::slice::from_ref(&parent));
    reject(pages(&w, &input, &files, &[], None), "invalid_delegation");
    input["delegation"] = plain["delegation"].clone();
    let partial = success(pages(&w, &input, &files, &runs, None));
    assert_eq!(partial["turns"][0]["missing_compactions"], 1);
    input["bindings"][0]["compactionLog"] = json!("record");
    let plan = success(pages(&w, &input, &files, &[], None));
    assert_eq!(plan["required_runs"], 1);
    assert_eq!(plan["segments"][0]["runtime_id"], CC);
    let wrong = fs::read_to_string(w.tree.join(LOG))
        .unwrap()
        .replace("private-cc", "private-other");
    fs::write(w.tree.join("private-wrong.jsonl"), wrong).unwrap();
    let wrong_files = [("main", MSG), ("record", "private-wrong.jsonl")];
    let err = rejection(pages(&w, &input, &wrong_files, &[], None));
    assert_eq!(err["ordinal"], 1);
    assert_eq!(err["code"], "evidence_session_mismatch");
    let dry = success(pages(&w, &input, &files, &runs, None));
    assert_eq!(dry["turns"], expected["turns"]);
    assert_eq!(dry["turns"][0]["delegated"], true);
    assert_eq!(dry["turns"][0]["compactions"], 1);
    reject(
        pages(&w, &input, &files, &runs, partial["selection"].as_str()),
        "stale_selection",
    );
    assert_eq!(snapshot(&w, &runs), before);
    let written = success(pages(&w, &input, &files, &runs, dry["selection"].as_str()));
    assert_eq!(written["turns"], dry["turns"]);
    assert_eq!(snapshot(&w, &[parent]), parent_before);
    assert!(!snapshot(&w, &runs).join("").contains("private-"));
    success(command(&w, &["validate"]));
}

#[test]
fn checkpoint_accepts_late_compaction_evidence_for_the_same_launch() {
    let (w, parent) = started("checkpoint-late-compaction");
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let runs = [start_child(&w, &w.tree, Some(&parent))];
    save(&w, MSG, &transcript());
    save(&w, LOG, &call("one", "private-seg", 12, 19));
    let plain = delegate(&runs[0], THREADS[4]);
    let enriched = authorized(plain.clone());
    let submit = |proof: &Value, files: &[&str], key: Option<&str>| {
        checkpoint::t3(&w, &runs, proof, files, Some(("1", "1")), key)
    };
    let preview = success(submit(&plain, &[MSG], None));
    let original = preview["selection"].as_str();
    let first = success(submit(&plain, &[MSG], original));
    assert_eq!(first["turns"][0]["requests"], 2);
    assert_eq!(first["turns"][0]["missing_compactions"], 1);
    let before = snapshot(&w, &runs);
    let files = [MSG, LOG];
    let dry = success(submit(&enriched, &files, None));
    assert_ne!(preview["selection"], dry["selection"]);
    reject(submit(&enriched, &files, original), "stale_selection");
    assert_eq!(snapshot(&w, &runs), before);
    let token = dry["selection"].as_str();
    let write = success(submit(&enriched, &files, token));
    let turn = &write["turns"][0];
    assert_eq!(turn["requests"], 3);
    assert_eq!(turn["compactions"], 1);
    assert_eq!(turn["missing_compactions"], 0);
    assert_eq!(turn["observed_usage"]["input_tokens"], 147);
    assert_eq!(turn["observed_usage"]["output_tokens"], 23);
    let after = snapshot(&w, &runs);
    assert!(after[0].starts_with(&before[0]) && after != before);
    assert_eq!(
        success(submit(&enriched, &files, token))["events_written"],
        0
    );
    let state = checkpoint::progress(&w, &runs[0]);
    assert_eq!(state["sources"].as_object().unwrap().len(), 2);
    let segment = &state["confirmed"][0];
    let log_key = segment["auxiliary_sources"]["1"].as_str().unwrap();
    assert!(!state["sources"][log_key].is_null());
    assert_eq!(state["next"], "checkpoint_pending");
    assert_eq!(
        state["confirmed"][0]["gaps"][0]["reason"],
        "checkpoint_unsupported"
    );
    // The newly authorized file is subject to the same prefix check.
    for path in files {
        let path = w.tree.join(path);
        let saved = fs::read_to_string(&path).unwrap();
        fs::write(&path, format!("\n{saved}")).unwrap();
        reject(submit(&enriched, &files, None), "checkpoint_source_changed");
        fs::write(&path, saved).unwrap();
    }
    let omitted = success(submit(&plain, &[MSG], None));
    success(submit(&plain, &[MSG], omitted["selection"].as_str()));
    assert_eq!(checkpoint::progress(&w, &runs[0]), state);
    let replacement = "other-calls.jsonl";
    fs::copy(w.tree.join(LOG), w.tree.join(replacement)).unwrap();
    reject(
        submit(&enriched, &[MSG, replacement], None),
        "checkpoint_scope_changed",
    );
    assert_eq!(snapshot(&w, &runs), after);
    assert_eq!(checkpoint::progress(&w, &runs[0]), state);
    success(command(&w, &["validate"]));
}

#[test]
fn an_authorized_enclosed_compaction_is_one_separate_request() {
    use sha2::{Digest, Sha256};

    let (w, _, runs) = family("delegate-compaction");
    let plain = delegate(&runs[0], THREADS[4]);
    let routes = workflow(
        &w.tree,
        T3,
        &["--runtime", CC, "--native-version", "2.1.358"],
        "compaction",
        "claude_code_transcript",
    );
    let route = &routes[0];
    assert_eq!(route["via"], "timeline");
    assert_eq!(route["schema_version"], plain["schema_version"]);
    assert_eq!(route["status"], "requires_evidence");
    assert_eq!(route["native_version_match"], true);
    for field in ["compaction_file_index", "enclosed_answered_calls"] {
        assert!(
            route["requires"]
                .as_array()
                .unwrap()
                .contains(&json!(field))
        );
    }
    assert!(
        route["limits"]
            .as_array()
            .unwrap()
            .contains(&json!("missing_compactions"))
    );
    let first = success(ingest(&w, &runs, &plain, &[MSG], None));
    success(ingest(
        &w,
        &runs,
        &plain,
        &[MSG],
        first["selection"].as_str(),
    ));
    // Authorization can arrive later. The earlier requests stay unchanged.
    let p = authorized(plain);
    let files = [MSG, LOG];
    let dry = success(ingest(&w, &runs, &p, &files, None));
    let turn = &dry["turns"][0];
    assert_eq!(turn["requests"], 3);
    assert_eq!(turn["compactions"], 1);
    assert_eq!(turn["missing_compactions"], 0);
    assert_eq!(turn["observed_usage"]["input_tokens"], 147);
    assert_eq!(turn["observed_usage"]["output_tokens"], 23);
    let token = dry["selection"].as_str();
    let before = snapshot(&w, &runs);
    save(&w, LOG, &call("changed", "private-seg", 12, 19));
    reject(ingest(&w, &runs, &p, &files, token), "stale_selection");
    assert_eq!(snapshot(&w, &runs), before);
    save(&w, LOG, &call("one", "private-seg", 12, 19));
    let write = success(ingest(&w, &runs, &p, &files, token));
    assert_eq!(write["turns"], dry["turns"]);
    assert_eq!(
        success(ingest(&w, &runs, &p, &files, token))["events_written"],
        0
    );
    let text = snapshot(&w, &runs).remove(0);
    assert!(!text.contains("private-") && !text.contains("req_"));
    success(command(&w, &["validate"]));
    success(command(&w, &["sync", "rebuild"]));
    let report = success(command(
        &w,
        &["report", "task", &work_item("one"), "--members"],
    ));
    let mut ids: Vec<_> = report["member_work"]["members"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["record_id"].as_str().unwrap())
        .collect();
    ids.sort_unstable();
    assert_eq!(
        turn["request_set_sha256"],
        format!("{:x}", Sha256::digest(ids.join("\n")))
    );
    assert_ne!(
        turn["request_set_sha256"],
        first["turns"][0]["request_set_sha256"]
    );
    assert_eq!(report["request_coverage"]["observed_request_count"], 3);
    assert_eq!(report["observed_input_tokens"], 147);
    assert_eq!(report["observed_output_tokens"], 23);
    assert!(report["total_tokens"].is_null());
}

#[test]
fn an_unattributed_compaction_stays_a_gap() {
    let (w, _, runs) = family("delegate-compaction-gap");
    let p = authorized(delegate(&runs[0], THREADS[4]));
    let files = [MSG, LOG];
    let pair = |id: &str| call(id, "private-seg", 12, 19);
    let mut unanswered = pair("one");
    unanswered[1]["attachment"]["came"] =
        json!({"isAnswered":false, "isAborted":true, "requestId":null, "usage":null});
    for (label, rows) in [
        (
            "another segment",
            call("one", "private-other", 12, 19).to_vec(),
        ),
        (
            "before the launch",
            call("one", "private-seg", 5, 19).to_vec(),
        ),
        (
            "after the launch",
            call("one", "private-seg", 12, 40).to_vec(),
        ),
        (
            "after the boundary",
            call("one", "private-seg", 21, 24).to_vec(),
        ),
        ("two candidates", [pair("one"), pair("two")].concat()),
        ("no answer", unanswered.to_vec()),
        ("still running", pair("one")[..1].to_vec()),
    ] {
        save(&w, LOG, &rows);
        let dry = success(ingest(&w, &runs, &p, &files, None));
        assert_eq!(dry["turns"][0]["requests"], 2, "{label}");
        assert_eq!(dry["turns"][0]["missing_compactions"], 1, "{label}");
    }
    // Do not cross an unselected request even between two selected messages.
    save(&w, LOG, &pair("one"));
    let mut other_launch = transcript();
    other_launch.insert(3, message("msg_neighbor", 12, json!({"type":"text"}), 9000));
    save(&w, MSG, &other_launch);
    let dry = success(ingest(&w, &runs, &p, &files, None));
    assert_eq!(dry["turns"][0]["requests"], 2);
    assert_eq!(dry["turns"][0]["missing_compactions"], 1);
    // A compaction at the edge can belong to the neighboring launch.
    let mut edge = transcript();
    edge.swap(3, 4);
    save(&w, MSG, &edge);
    let dry = success(ingest(&w, &runs, &p, &files, None));
    assert_eq!(dry["turns"][0]["requests"], 2);
    assert_eq!(dry["turns"][0]["missing_compactions"], 1);
    save(&w, MSG, &transcript());
    // The wrong or a damaged file is an error, never an empty result.
    let mut other = pair("one");
    for row in &mut other {
        row["sessionId"] = json!("private-another");
    }
    save(&w, LOG, &other);
    reject(
        ingest(&w, &runs, &p, &files, None),
        "evidence_session_mismatch",
    );
    save(&w, LOG, &pair("one")[1..]);
    reject(ingest(&w, &runs, &p, &files, None), "invalid_native_input");
    let mut same = p.clone();
    same["recentRuns"][0]["compactionFileIndex"] = json!(0);
    reject(
        ingest(&w, &runs, &same, &files, None),
        "evidence_range_mismatch",
    );
}

fn start_direct(w: &Workspace) -> String {
    success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            "anthropic/claude-code/desktop",
            "--task",
            &work_item("one"),
            "--year-month",
            MONTH,
        ],
    ))["run_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[test]
fn a_direct_log_and_t3_cannot_charge_the_same_compaction_in_either_order() {
    for hosted_first in [true, false] {
        let (w, _, runs) = family("delegate-claims");
        let p = authorized(delegate(&runs[0], THREADS[4]));
        let files = [MSG, LOG];
        start_direct(&w);
        let dry = success(ingest(&w, &runs, &p, &files, None));
        let hosted = || ingest(&w, &runs, &p, &files, dry["selection"].as_str());
        let direct = || command(&w, &["ingest", "claude-code", "--file", LOG]);
        if hosted_first {
            success(hosted());
            rejection(direct());
        } else {
            success(direct());
            let before = snapshot(&w, &runs);
            reject(hosted(), "conflicting_host_claim");
            assert_eq!(snapshot(&w, &runs), before);
        }
        success(command(&w, &["validate"]));
    }
}

#[test]
fn compaction_ownership_survives_rebuild_and_incremental_projection() {
    use agent_run_tracker::{schema::EventEnvelope, store::TelemetryDb};

    // Each independent data copy admits its own observation of the same call.
    let (w, parent, runs) = family("compaction-host");
    let proof = authorized(delegate(&runs[0], THREADS[4]));
    let files = [MSG, LOG];
    let dry = success(ingest(&w, &runs, &proof, &files, None));
    success(ingest(&w, &runs, &proof, &files, dry["selection"].as_str()));
    let other = Workspace::new("compaction-direct");
    other.declare(&other.tree);
    let direct = start_direct(&other);
    fs::copy(w.tree.join(LOG), other.tree.join(LOG)).unwrap();
    success(command(&other, &["ingest", "claude-code", "--file", LOG]));

    let events = |w: &Workspace, ids: &[String]| -> Vec<EventEnvelope> {
        snapshot(w, ids)
            .iter()
            .flat_map(|text| text.lines().map(|line| serde_json::from_str(line).unwrap()))
            .collect()
    };
    let hosted = events(&w, &[parent, runs[0].clone()]);
    let native = events(&other, std::slice::from_ref(&direct));
    let conflict = |err: String| assert!(err.contains("record_owned_by_other_run"), "{err}");

    let data = w.data.join("data/v1/repos/demo");
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.rebuild_repo_dir(&data).unwrap();
    let before = db.global_summary().unwrap();
    let file = format!("{direct}.jsonl");
    fs::copy(other.runs().join(&file), w.runs().join(file)).unwrap();
    conflict(db.rebuild_repo_dir(&data).unwrap_err());
    conflict(db.load_repo_dir(&data).unwrap_err());
    conflict(db.ingest_events(&native).unwrap_err());
    assert_eq!(db.global_summary().unwrap(), before);

    for (first, second) in [(&native, &hosted), (&hosted, &native)] {
        let path = w.root.join(format!("claims-{}.sqlite", first[0].run_id));
        let mut db = TelemetryDb::open(&path).unwrap();
        let both = [first.as_slice(), second.as_slice()].concat();
        conflict(db.ingest_events(&both).unwrap_err());
        assert_eq!(db.global_summary().unwrap().total_runs, 0);
        db.ingest_events(first).unwrap();
        let before = db.global_summary().unwrap();
        drop(db);
        let mut db = TelemetryDb::open(&path).unwrap();
        conflict(db.ingest_events(second).unwrap_err());
        db.ingest_events(first).unwrap();
        assert_eq!(db.global_summary().unwrap(), before);
    }

    // A 0.12.1 projection has the direct request but no compaction owners.
    let path = w.root.join("earlier.sqlite");
    let mut db = TelemetryDb::open(&path).unwrap();
    db.ingest_events(&native).unwrap();
    let before = db.global_summary().unwrap();
    drop(db);
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "DELETE FROM projection_state WHERE key = 'execution_admission'",
            [],
        )
        .unwrap();
    let mut db = TelemetryDb::open(&path).unwrap();
    conflict(db.ingest_events(&hosted).unwrap_err());
    db.ingest_events(&native).unwrap();
    assert_eq!(db.global_summary().unwrap(), before);
}
