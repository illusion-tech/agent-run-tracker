//! A single synthetic T3 task crosses three providers, then starts a second
//! Codex session. Both Codex files deliberately use the same ordinal window.
use super::*;

#[path = "checkpoint.rs"]
mod checkpoint;

#[path = "hosted_delegates.rs"]
mod delegates;
#[path = "hosted_pages.rs"]
pub(super) mod pages;
#[path = "hosted_reconciliation.rs"]
mod reconciliation;

const CC: &str = "anthropic/claude-code";
pub(super) const FILES: [&str; 4] = [
    "first.jsonl",
    "cc.jsonl",
    "brain/private-ag/.system_generated/logs/transcript.jsonl",
    "last.jsonl",
];

pub(super) fn host(n: usize) -> String {
    format!("run:thread:{ROOT}:ordinal:{n}")
}

pub(super) fn item(n: usize, engine: &str, kind: &str, native: &str) -> Value {
    json!({"runId":host(n), "type":kind, "visibility":"local",
        "itemId":format!("turn-item:provider:{engine}:native-item:{native}")})
}

fn projection(run: &str) -> Value {
    let launches: Vec<_> = ["codex", "claudeAgent", "antigravity", "codex"]
        .into_iter()
        .enumerate()
        .map(|(i, engine)| {
            json!({
                "ordinal":i+1, "runId":host(i+1), "status":"completed",
                "providerInstanceId":engine, "fileIndex":i
            })
        })
        .collect();
    json!({
        "schema_version":5, "run_id":run,
        "thread":{"threadId":ROOT, "activeRunId":null, "runCount":4},
        "fromOrdinal":1, "toOrdinal":4, "recentRuns":launches,
        "items":[
            item(1, "codex", "assistant_message", "msg_private-codex-0001"),
            item(2, "claudeAgent", "assistant_message", "msg_private-claude%3Atext%3A0"),
            item(2, "claudeAgent", "dynamic_tool", "toolu_private-claude"),
            item(3, "antigravity", "dynamic_tool",
                 "provider-instance%3Aantigravity%3Aprivate-ag%3Atool%3Aprivate-ag-tool"),
            item(4, "codex", "assistant_message", "msg_private-codex-0004")
        ]
    })
}

pub(super) fn codex_log(n: usize) -> String {
    let session = format!("private-session-{n}");
    let turn = format!("private-turn-{n}");
    let event = |ordinal: u64, kind: &str| {
        json!({"ordinal":ordinal, "type":"event_msg", "payload":{
            "type":kind, "thread_id":session, "turn_id":turn, "root_turn_id":turn
        }})
    };
    let mut usage: Value = serde_json::from_str(CODEX.lines().nth(1).unwrap()).unwrap();
    usage["ordinal"] = json!(2);
    for field in ["session_id", "thread_id"] {
        usage["payload"][field] = json!(session);
    }
    for field in ["turn_id", "root_turn_id"] {
        usage["payload"][field] = json!(turn);
    }
    usage["payload"]["response_id"] = json!(format!("private-response-{n}"));
    let mut message = event(3, "item_completed");
    message["payload"]["item"] = json!({"type":"AgentMessage",
        "id":format!("msg_private-codex-{n:04}"), "content":"private-reply"});
    [
        json!({"ordinal":0, "type":"session_meta", "payload":{
            "session_id":session, "id":session, "source":"vscode",
            "thread_source":"user", "cli_version":"0.180.0"
        }}),
        event(1, "task_started"),
        usage,
        message,
        event(4, "task_complete"),
    ]
    .into_iter()
    .map(|row| format!("{row}\n"))
    .collect()
}

pub(super) fn snapshot(w: &Workspace, runs: &[String]) -> Vec<String> {
    runs.iter()
        .map(|id| fs::read_to_string(w.runs().join(format!("{id}.jsonl"))).unwrap())
        .collect()
}

pub(super) fn fixture(label: &str) -> (Workspace, Vec<String>, Value) {
    fixture_with_last(label, CX)
}

fn fixture_with_last(label: &str, last: &str) -> (Workspace, Vec<String>, Value) {
    let (w, first) = started(label);
    let mut runs = vec![first];
    for runtime in [CC, AG, last] {
        success(w.run(&w.tree, &["end", "--status", "succeeded"]));
        let row = success(w.run(
            &w.tree,
            &[
                "start",
                "--harness",
                T3,
                "--runtime",
                runtime,
                "--year-month",
                MONTH,
                "--task",
                &work_item("one"),
            ],
        ));
        runs.push(row["run_id"].as_str().unwrap().to_owned());
    }
    for n in [1, 4] {
        fs::write(w.tree.join(FILES[n - 1]), codex_log(n)).unwrap();
    }
    let cc = |block: usize, content: Value| {
        json!({
            "type":"assistant", "uuid":format!("private-block-{block}"),
            "parentUuid":null, "sessionId":"private-cc", "version":"2.1.358",
            "timestamp":"2026-12-04T02:39:30Z",
            "message":{"id":"msg_private-claude","role":"assistant","model":"claude-opus-4-6",
                "content":[content],"stop_reason":"tool_use",
                "usage":{"input_tokens":20, "cache_read_input_tokens":40,
                         "cache_creation_input_tokens":40, "output_tokens":50}}
        })
    };
    let text = cc(1, json!({"type":"text","text":"private-text"}));
    let call = cc(
        2,
        json!({"type":"tool_use","id":"toolu_private-claude",
        "name":"Read","input":{"file_path":"private-file"}}),
    );
    let result = json!({"type":"user","uuid":"private-reply","parentUuid":"private-block-2",
        "sessionId":"private-cc","message":{"content":[{"type":"tool_result",
            "tool_use_id":"toolu_private-claude","content":"private-output"}]}});
    let mut unrelated = cc(3, json!({"type":"text","text":"private-unrelated"}));
    unrelated["message"]["id"] = json!("msg_private-other");
    unrelated["message"]["usage"]["input_tokens"] = json!(9000);
    let end = json!({"type":"system","sessionId":"private-cc","subtype":"turn_duration"});
    fs::write(
        w.tree.join(FILES[1]),
        format!("{text}\n{call}\n{result}\n{unrelated}\n{end}\n"),
    )
    .unwrap();

    let path = w.tree.join(FILES[2]);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut planner: Value = serde_json::from_str(ANTI).unwrap();
    planner["tool_calls"] =
        json!([{"id":"private-ag-tool","name":"read_file","args":"private-args"}]);
    let tool = json!({"step_index":4,"type":"GENERIC","status":"DONE","tool_call_id":"private-ag-tool",
        "created_at":"2026-12-04T02:39:31Z","content":"private-tool-output"});
    let mut neighbor: Value = serde_json::from_str(ANTI).unwrap();
    neighbor["step_index"] = json!(5);
    neighbor["input_tokens"] = json!(9000);
    fs::write(path, format!("{planner}\n{tool}\n{neighbor}\n")).unwrap();
    let proof = projection(&runs[0]);
    (w, runs, proof)
}

pub(super) fn ingest(
    w: &Workspace,
    runs: &[String],
    proof: &Value,
    files: &[&str],
    selection: Option<&str>,
) -> Output {
    ingest_in(w, runs, proof, files, selection, "en")
}

fn ingest_in(
    w: &Workspace,
    runs: &[String],
    proof: &Value,
    files: &[&str],
    selection: Option<&str>,
    lang: &str,
) -> Output {
    fs::write(w.tree.join("t3.json"), proof.to_string()).unwrap();
    let mut args = vec![
        "--lang",
        lang,
        "ingest",
        "t3",
        "--year-month",
        MONTH,
        "--evidence-file",
        "t3.json",
    ];
    for id in runs {
        args.extend(["--run", id.as_str()]);
    }
    for path in files {
        args.extend(["--file", *path]);
    }
    if let Some(token) = selection {
        args.extend(["--expect-selection", token]);
    }
    command(w, &args)
}

fn observed(w: &Workspace, runs: &[String], requests: usize, input: u64, output: u64) -> String {
    success(command(w, &["validate"]));
    success(command(w, &["sync", "rebuild"]));
    let task = success(command(w, &["report", "task", &work_item("one")]));
    let rows = task["runs"].as_array().unwrap();
    assert_eq!(rows.len(), runs.len());
    for (id, runtime) in runs.iter().zip([CX, CC, AG, CX]) {
        let entry = rows
            .iter()
            .find(|r| r["run_id"] == id.as_str())
            .expect("task owns each segment");
        assert_eq!(entry["declared_root_runtime"]["runtime_id"], runtime);
    }
    assert_eq!(
        task["request_coverage"]["observed_request_count"], requests,
        "{task}"
    );
    assert!(task["request_coverage"]["exact_request_count"].is_null());
    assert!(task["total_tokens"].is_null(), "{task}");
    assert!(task["member_work"]["total_tokens"].is_null());
    assert!(task["member_work"]["assigned"]["tokens"].is_null());
    assert_eq!(
        task["member_work"]["assigned"]["observed_tokens"],
        input + output
    );
    assert_eq!(task["observed_input_tokens"], input, "{task}");
    assert_eq!(task["observed_output_tokens"], output, "{task}");
    success(command(
        w,
        &["report", "runs", &work_item("one"), "--run", &runs[1]],
    ))
    .to_string()
}

#[test]
fn diagnostics_distinguish_a_stale_preview_from_a_later_locked_target() {
    let (w, runs, proof) = fixture("timeline-diagnostics");
    let before = snapshot(&w, &runs);
    for lang in ["en", "zh-CN"] {
        let out = ingest_in(
            &w,
            &runs,
            &proof,
            &FILES,
            Some("private-old-selection"),
            lang,
        );
        assert!(out.stdout.is_empty());
        let diag = rejection(out);
        assert_eq!(
            diag,
            json!({
                "diagnostic_version":1,"ok":false,"kind":"validation","phase":"execute",
                "code":"stale_selection","error":"执行证据校验失败 (stale_selection)",
                "retry":"preview","outcome":"failed","steps":{}
            })
        );
    }
    assert_eq!(snapshot(&w, &runs), before);
    let dry = success(ingest(&w, &runs, &proof, &FILES, None));
    let lock =
        agent_run_tracker::write::acquire_run_write_lock(&w.data, "demo", MONTH, &runs[1]).unwrap();
    let out = ingest(&w, &runs, &proof, &FILES, dry["selection"].as_str());
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty());
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["outcome"], "partial", "{diag}");
    assert_eq!(diag["retry"], "verify_target");
    assert_eq!(
        diag["steps"]["targets"],
        json!({"completed":1,"failed_index":1,"not_started":2})
    );
    let after = snapshot(&w, &runs);
    assert_eq!(&after[1..], &before[1..]);
    let added = after[0].lines().count() - before[0].lines().count();
    assert!(added > 0);
    assert_eq!(diag["events_written"], added);
    drop(lock);
    let again = success(ingest(&w, &runs, &proof, &FILES, None));
    success(ingest(
        &w,
        &runs,
        &proof,
        &FILES,
        again["selection"].as_str(),
    ));
    assert_eq!(snapshot(&w, &runs)[0], after[0]);
}

#[test]
fn switches_across_three_engines_use_four_runs_and_count_each_message_once() {
    let (w, runs, proof) = fixture("timeline-mixed");
    for (runtime, source) in [
        (CX, "codex_desktop_jsonl"),
        (CC, "claude_code_transcript"),
        (AG, "antigravity_transcript"),
    ] {
        let routes = workflow(
            &w.tree,
            T3,
            &["--runtime", runtime],
            "engine-switch",
            source,
        );
        assert_eq!(routes[0]["via"], "timeline");
        assert_eq!(routes[0]["schema_version"], proof["schema_version"]);
        assert_eq!(routes[0]["status"], "requires_evidence");
    }
    let before = snapshot(&w, &runs);
    let dry = success(ingest(&w, &runs, &proof, &FILES, None));
    assert_eq!(dry["dry_run"], true);
    assert_eq!(snapshot(&w, &runs), before);
    let turns = dry["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 4);
    assert_eq!(turns[1]["observed_usage"]["input_tokens"], 100);
    assert_eq!(turns[1]["observed_usage"]["output_tokens"], 50);
    for (i, (runtime, coverage)) in [(CX, "turn"), (CC, "partial"), (AG, "partial"), (CX, "turn")]
        .into_iter()
        .enumerate()
    {
        assert_eq!(turns[i]["ordinal"], i + 1);
        assert_eq!(turns[i]["runtime_id"], runtime);
        assert_eq!(turns[i]["requests"], 1);
        assert_eq!(turns[i]["coverage"], coverage);
    }
    let selection = Some(dry["selection"].as_str().unwrap());
    let written = success(ingest(&w, &runs, &proof, &FILES, selection));
    assert_eq!(written["turns"], dry["turns"]);
    let saved = snapshot(&w, &runs);
    let appended: usize = before
        .iter()
        .zip(&saved)
        .map(|(old, new)| new.lines().count() - old.lines().count())
        .sum();
    assert_eq!(written["events_written"], appended);
    for (old, new) in before.iter().zip(&saved) {
        assert!(new.len() > old.len());
        assert!(!new.contains("private-") && !new.contains("sel_"));
    }
    assert_eq!(
        success(ingest(&w, &runs, &proof, &FILES, selection))["events_written"],
        0
    );
    assert_eq!(snapshot(&w, &runs), saved);

    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let gaps = observed(&w, &runs, 4, 1200, 350);
    assert!(
        gaps.contains("partial_t3_turn") && !gaps.contains("missing_t3_turn"),
        "{gaps}"
    );
    let agents: Vec<_> = runs.iter().map(|id| format!("{id}:root")).collect();
    for (dim, expected) in [
        (
            "runtime",
            vec![(CX, 800, 2, true), (CC, 150, 1, false), (AG, 600, 1, false)],
        ),
        (
            "agent",
            vec![
                (agents[0].as_str(), 400, 1, true),
                (agents[1].as_str(), 150, 1, false),
                (agents[2].as_str(), 600, 1, false),
                (agents[3].as_str(), 400, 1, true),
            ],
        ),
    ] {
        let report = success(command(
            &w,
            &["report", "breakdown", &work_item("one"), "--by", dim],
        ));
        let by = &report["by"][dim];
        assert!(by["attributed_tokens"].is_null(), "{report}");
        assert_eq!(by["observed_attributed_tokens"], 1550, "{report}");
        let groups = by["groups"].as_array().unwrap();
        assert_eq!(groups.len(), expected.len(), "{by}");
        for (key, amount, count, exact) in expected {
            let group = groups.iter().find(|g| g["key"] == key).unwrap();
            assert_eq!(group["records"], count);
            let field = if exact { "tokens" } else { "observed_tokens" };
            assert_eq!(group[field], amount, "{group}");
        }
    }
}

#[test]
fn workflow_claude_native_child_allows_only_the_native_preview() {
    let (w, runs, mut proof) = fixture("native-child-capabilities");
    let before = snapshot(&w, &runs);
    let routes = workflow(
        &w.tree,
        T3,
        &["--runtime", CC],
        "native-child",
        "claude_code_transcript",
    );
    assert_eq!(routes[0]["status"], "preview_only");
    assert_eq!(routes[0]["preview_adapter"], "claude-code");

    // The same message ID is selectable on the main chain only.
    proof["run_id"] = json!(runs[1]);
    proof["fromOrdinal"] = json!(2);
    proof["toOrdinal"] = json!(2);
    proof["recentRuns"] = json!([proof["recentRuns"][1]]);
    proof["recentRuns"][0]["fileIndex"] = json!(0);
    proof["items"] = json!([proof["items"][1]]);
    let targets = &runs[1..2];
    let files = &FILES[1..2];
    let dry = success(ingest(&w, targets, &proof, files, None));
    assert_eq!(dry["turns"][0]["requests"], 1);
    let file = w.tree.join(FILES[1]);
    let child: String = fs::read_to_string(&file)
        .unwrap()
        .lines()
        .map(|line| {
            let mut row: Value = serde_json::from_str(line).unwrap();
            row["isSidechain"] = json!(true);
            row["agentId"] = json!("private-child");
            format!("{row}\n")
        })
        .collect();
    fs::write(file, child).unwrap();
    let preview = success(command(
        &w,
        &[
            "ingest",
            "inspect",
            "claude-code",
            "--harness",
            T3,
            "--runtime",
            CC,
            "--file",
            FILES[1],
        ],
    ));
    assert!(preview["requests"].as_u64().unwrap() > 0);
    reject_other(
        command(
            &w,
            &[
                "ingest",
                "claude-code",
                "--file",
                FILES[1],
                "--run",
                &runs[1],
                "--year-month",
                MONTH,
            ],
        ),
        "unverified_host_selection",
    );
    for token in [None, dry["selection"].as_str()] {
        reject(
            ingest(&w, targets, &proof, files, token),
            "unverified_t3_item",
        );
    }
    assert_eq!(snapshot(&w, &runs), before);
}

#[test]
fn missing_middle_turn_remains_visible_until_native_backfill_after_close() {
    let (w, runs, full) = fixture("timeline-backfill");
    let mut partial = full.clone();
    let launches = partial["recentRuns"].as_array_mut().unwrap();
    launches[1].as_object_mut().unwrap().remove("fileIndex");
    launches[2]["fileIndex"] = json!(1);
    launches[3]["fileIndex"] = json!(2);
    let files = [FILES[0], FILES[2], FILES[3]];
    let dry = success(ingest(&w, &runs, &partial, &files, None));
    assert_eq!(dry["turns"][1]["coverage"], "missing");
    assert_eq!(dry["turns"][1]["requests"], 0);
    assert!(dry["turns"][1]["observed_usage"].is_null());
    let token = Some(dry["selection"].as_str().unwrap());
    success(ingest(&w, &runs, &partial, &files, token));
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let gaps = observed(&w, &runs, 3, 1100, 300);
    assert!(gaps.contains("missing_t3_turn"), "{gaps}");

    let before = snapshot(&w, &runs);
    reject(ingest(&w, &runs, &full, &FILES, token), "stale_selection");
    assert_eq!(snapshot(&w, &runs), before);
    let dry = success(ingest(&w, &runs, &full, &FILES, None));
    let selection = Some(dry["selection"].as_str().unwrap());
    success(ingest(&w, &runs, &full, &FILES, selection));
    assert_eq!(
        success(ingest(&w, &runs, &full, &FILES, selection))["events_written"],
        0
    );
    let after = observed(&w, &runs, 4, 1200, 350);
    assert!(
        after.contains("partial_t3_turn") && !after.contains("missing_t3_turn"),
        "{after}"
    );
}

#[test]
fn conflicting_activity_or_changed_native_evidence_never_writes_a_prefix() {
    let (w, runs, proof) = fixture("timeline-reject");
    let before = snapshot(&w, &runs);
    let dry = success(ingest(&w, &runs, &proof, &FILES, None));
    let token = Some(dry["selection"].as_str().unwrap());
    for (path, value) in [
        ("/recentRuns/1/runId", json!(host(1))),
        ("/recentRuns/3/fileIndex", json!(0)),
        ("/items/2/runId", json!(host(99))),
        (
            "/items/3/itemId",
            json!(
                "turn-item:provider:antigravity:native-item:provider-instance%3Aantigravity%3Aprivate-wrong%3Atool%3Aprivate-ag-tool"
            ),
        ),
    ] {
        let mut bad = proof.clone();
        *bad.pointer_mut(path).unwrap() = value;
        rejection(ingest(&w, &runs, &bad, &FILES, None));
        rejection(ingest(&w, &runs, &bad, &FILES, token));
        assert_eq!(snapshot(&w, &runs), before);
    }
    let mut extra = proof.clone();
    extra["items"][1]["text"] = json!("private-content");
    reject(
        ingest(&w, &runs, &extra, &FILES, None),
        "invalid_evidence_format",
    );
    let cc = w.tree.join(FILES[1]);
    let old = fs::read_to_string(&cc).unwrap();
    let changed = old.replace("\"output_tokens\":50", "\"output_tokens\":51");
    assert_ne!(old, changed);
    fs::write(cc, changed).unwrap();
    reject(ingest(&w, &runs, &proof, &FILES, token), "stale_selection");
    assert_eq!(snapshot(&w, &runs), before);
}

#[test]
fn a_direct_transcript_and_t3_cannot_charge_the_same_claude_message_in_either_order() {
    for hosted_first in [true, false] {
        let (w, runs, proof) = fixture("timeline-claims");
        success(w.run(&w.tree, &["end", "--status", "succeeded"]));
        let other = success(w.run(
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
        ));
        let dry = success(ingest(&w, &runs, &proof, &FILES, None));
        let hosted = || ingest(&w, &runs, &proof, &FILES, dry["selection"].as_str());
        let direct = || {
            w.command(&w.tree)
                .args(["--repo", "demo", "--data-repo"])
                .arg(&w.data)
                .args(["ingest", "claude-code", "--file", FILES[1]])
                .output()
                .unwrap()
        };
        if hosted_first {
            success(hosted());
            let path = w
                .runs()
                .join(format!("{}.jsonl", other["run_id"].as_str().unwrap()));
            let before = fs::read(&path).unwrap();
            rejection(direct());
            assert_eq!(fs::read(path).unwrap(), before);
        } else {
            success(direct());
            let before = snapshot(&w, &runs);
            reject(hosted(), "conflicting_host_claim");
            reject(
                ingest(&w, &runs, &proof, &FILES, None),
                "conflicting_host_claim",
            );
            assert_eq!(snapshot(&w, &runs), before);
        }
        success(command(&w, &["validate"]));
    }
}

#[test]
fn a_target_is_required_once_for_each_contiguous_provider_segment() {
    let (w, runs, proof) = fixture("timeline-targets");
    let before = snapshot(&w, &runs);
    let dry = success(ingest(&w, &runs, &proof, &FILES, None));
    let mut duplicate = runs.clone();
    duplicate[3] = runs[0].clone();
    for bad in [&runs[..1], duplicate.as_slice()] {
        for token in [None, dry["selection"].as_str()] {
            reject(
                ingest(&w, bad, &proof, &FILES, token),
                "t3_segment_mismatch",
            );
            assert_eq!(snapshot(&w, &runs), before);
        }
    }
}

#[test]
fn same_codex_provider_with_a_model_change_stays_in_one_run() {
    let (w, run) = started("timeline-model");
    let mut raw = codex_log(1);
    for line in codex_log(2).lines().skip(1) {
        let line = line
            .replace("private-session-2", "private-session-1")
            .replace("gpt-5.4", "gpt-5.5");
        let mut row: Value = serde_json::from_str(&line).unwrap();
        row["ordinal"] = json!(row["ordinal"].as_u64().unwrap() + 4);
        raw.push_str(&format!("{row}\n"));
    }
    fs::write(w.tree.join(FILES[0]), raw).unwrap();
    let mut proof = projection(&run);
    proof["thread"]["runCount"] = json!(2);
    proof["toOrdinal"] = json!(2);
    proof["recentRuns"].as_array_mut().unwrap().truncate(2);
    proof["recentRuns"][1]["providerInstanceId"] = json!("codex");
    proof["recentRuns"][1]["fileIndex"] = json!(0);
    proof["items"].as_array_mut().unwrap().truncate(2);
    proof["items"][1] = item(2, "codex", "assistant_message", "msg_private-codex-0002");
    let runs = [run];
    // The driver is unchanged. An instance switch still needs a new Run.
    let mut switched = proof.clone();
    switched["recentRuns"][1]["providerInstanceId"] = json!("private-other-codex");
    switched["recentRuns"][1]["driverKind"] = json!("codex");
    reject(
        ingest(&w, &runs, &switched, &FILES[..1], None),
        "t3_segment_mismatch",
    );
    let dry = success(ingest(&w, &runs, &proof, &FILES[..1], None));
    assert_eq!(dry["turns"].as_array().unwrap().len(), 2);
    success(ingest(
        &w,
        &runs,
        &proof,
        &FILES[..1],
        dry["selection"].as_str(),
    ));
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    success(command(&w, &["sync", "rebuild"]));
    let report = success(command(&w, &["report", "task", &work_item("one")]));
    assert_eq!(report["runs"].as_array().unwrap().len(), 1);
    assert_eq!(report["total_tokens"], 800, "{report}");
    assert_eq!(report["request_coverage"]["observed_request_count"], 2);
}

#[test]
fn reporting_detects_an_omitted_provider_even_between_independent_imports() {
    let (w, runs, full) = fixture("timeline-unseen");
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    // Neither Codex import knows the middle provider or even the task span.
    for (i, item) in [(0, 0), (3, 4)] {
        let n = i + 1;
        let mut p = full.clone();
        p["run_id"] = json!(runs[i]);
        p["fromOrdinal"] = json!(n);
        p["toOrdinal"] = json!(n);
        p["recentRuns"] = json!([full["recentRuns"][i]]);
        p["recentRuns"][0]["fileIndex"] = json!(0);
        p["items"] = json!([full["items"][item]]);
        let one = &runs[i..=i];
        let files = &FILES[i..=i];
        let dry = success(ingest(&w, one, &p, files, None));
        success(ingest(&w, one, &p, files, dry["selection"].as_str()));
    }
    success(command(&w, &["sync", "rebuild"]));
    let task = success(command(&w, &["report", "task", &work_item("one")]));
    assert!(
        task["total_tokens"].is_null() && task.to_string().contains("missing_t3_turn"),
        "{task}"
    );
    let dry = success(ingest(&w, &runs, &full, &FILES, None));
    success(ingest(&w, &runs, &full, &FILES, dry["selection"].as_str()));
    let gaps = observed(&w, &runs, 4, 1200, 350);
    assert!(!gaps.contains("missing_t3_turn"));
    for (i, run) in runs.iter().enumerate() {
        let report = success(command(
            &w,
            &["report", "runs", &work_item("one"), "--run", run],
        ));
        let record = &report["runs"][0];
        let turns = record["t3_turns"].as_array().unwrap();
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0]["ordinal"], i + 1);
        assert_eq!(turns[0]["requests"], 1);
        assert_eq!(
            turns[0]["observed_usage"]["input_tokens"],
            [300, 100, 500, 300][i]
        );
        assert_eq!(
            turns[0]["coverage"],
            ["turn", "partial", "partial", "turn"][i]
        );
    }
}

#[test]
fn missing_run_metadata_never_becomes_an_exact_total() {
    let (w, run) = started("timeline-truncated");
    fs::write(w.tree.join(FILES[0]), codex_log(1)).unwrap();
    let mut p = projection(&run);
    p["recentRuns"].as_array_mut().unwrap().truncate(1);
    p["items"].as_array_mut().unwrap().truncate(1);
    let targets = [run];
    let dry = success(ingest(&w, &targets, &p, &FILES[..1], None));
    assert_eq!(dry["turns"][3]["coverage"], "missing");
    assert!(dry["turns"][3]["run_id"].is_null());
    success(ingest(
        &w,
        &targets,
        &p,
        &FILES[..1],
        dry["selection"].as_str(),
    ));
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    success(command(&w, &["sync", "rebuild"]));
    let report = success(command(&w, &["report", "task", &work_item("one")]));
    assert!(report["total_tokens"].is_null(), "{report}");
    assert_eq!(report["observed_input_tokens"], 300);
    assert_eq!(report["observed_output_tokens"], 100);
    assert!(report.to_string().contains("missing_t3_turn"));
}

#[test]
fn acp_message_can_bind_a_session_but_needs_an_independent_step_witness() {
    let (w, runs, mut p) = fixture("timeline-steps");
    p["items"][3] = item(
        3,
        "antigravity",
        "assistant_message",
        "provider-instance%3Aantigravity%3Aprivate-ag%3Aturn%3A1%3Aassistant%3Amessage%3Asynthetic",
    );
    reject(ingest(&w, &runs, &p, &FILES, None), "unverified_t3_item");
    p["recentRuns"][2]["steps"] = json!([{"position":3,"created_at_ms":1796351970000_i64}]);
    let dry = success(ingest(&w, &runs, &p, &FILES, None));
    assert_eq!(dry["turns"][2]["observed_usage"]["input_tokens"], 500);
    p["recentRuns"][2]["steps"][0]["created_at_ms"] = json!(1796351970001_i64);
    reject(
        ingest(&w, &runs, &p, &FILES, dry["selection"].as_str()),
        "invalid_planner_evidence",
    );
}

#[test]
fn acp_server_receipts_bind_the_anchored_prompt_only() {
    let (w, runs, mut proof) = fixture("timeline-acp");
    let mut prompt: Value = serde_json::from_str(ANTI).unwrap();
    prompt["response_id"] = json!("private-first");
    let mut second = prompt.clone();
    second["step_index"] = json!(4);
    second["response_id"] = json!("private-second");
    let input = json!({"step_index":2,"type":"USER_INPUT"});
    let later = json!({"step_index":5,"type":"USER_INPUT"});
    fs::write(
        w.tree.join(FILES[2]),
        format!("{input}\n{prompt}\n{second}\n{later}\n"),
    )
    .unwrap();
    proof["items"][3] = item(
        3,
        "antigravity",
        "assistant_message",
        "provider-instance%3Aantigravity%3Aprivate-ag%3Aturn%3A1%3Aassistant%3Amessage%3Astep-4",
    );
    proof["recentRuns"][2]["acpLogIndex"] = json!(4);
    let files = [FILES[0], FILES[1], FILES[2], FILES[3], "acp.log"];
    let send = "I0101 01:02:03.000000 1 server.go:10] Sending user message to conversation private-ag (items=1)\n";
    let receipt = |id: &str| {
        format!(
            "I0101 01:02:04.000000 2 http_helpers.go:11] URL: https://test.invalid/v1internal:streamGenerateContent?alt=sse Trace: hidden ResponseID: {id}\n"
        )
    };
    let a = receipt("private-first");
    let b = receipt("private-second");
    let good = format!("{send}{a}{}{b}", receipt("unrelated"));
    let log = w.tree.join("acp.log");
    fs::write(&log, &good).unwrap();
    let preview = success(ingest(&w, &runs, &proof, &files, None));
    assert_eq!(preview["turns"][2]["requests"], 2);
    assert_eq!(preview["turns"][2]["observed_usage"]["input_tokens"], 1000);
    assert!(!preview.to_string().contains("private-"));
    let held = snapshot(&w, &runs);
    for bad in [
        format!("{send}{b}{a}"),
        format!("{send}{a}"),
        format!("{good}{b}"),
    ] {
        fs::write(&log, bad).unwrap();
        reject(
            ingest(&w, &runs, &proof, &files, None),
            "evidence_response_mismatch",
        );
    }
    for bad in [
        good.replace("private-ag", "another"),
        format!("{send}{a}{send}{b}"),
    ] {
        fs::write(&log, bad).unwrap();
        reject(
            ingest(&w, &runs, &proof, &files, None),
            "evidence_session_mismatch",
        );
    }
    fs::write(&log, format!("{good}extra\n")).unwrap();
    reject(
        ingest(&w, &runs, &proof, &files, preview["selection"].as_str()),
        "stale_selection",
    );
    assert_eq!(held, snapshot(&w, &runs));
    fs::write(&log, &good).unwrap();
    success(ingest(
        &w,
        &runs,
        &proof,
        &files,
        preview["selection"].as_str(),
    ));
    assert!(!snapshot(&w, &runs).join("").contains("private-first"));
}

#[test]
fn a_restart_on_the_same_codex_instance_requires_a_distinct_run() {
    let (w, runs, mut p) = fixture("timeline-restart");
    p["recentRuns"]
        .as_array_mut()
        .unwrap()
        .retain(|r| r["providerInstanceId"] == "codex");
    p["items"]
        .as_array_mut()
        .unwrap()
        .retain(|r| r["runId"] == host(1) || r["runId"] == host(4));
    p["recentRuns"][1]["ordinal"] = json!(2);
    p["recentRuns"][1]["runId"] = json!(host(2));
    p["items"][1]["runId"] = json!(host(2));
    p["toOrdinal"] = json!(2);
    let targets = [runs[0].clone(), runs[3].clone()];
    reject(
        ingest(&w, &targets[..1], &p, &FILES, None),
        "t3_segment_mismatch",
    );
    // A missing file is not an irrevocable assignment to the previous session.
    let mut incomplete = p.clone();
    incomplete["recentRuns"][1]
        .as_object_mut()
        .unwrap()
        .remove("fileIndex");
    incomplete["items"].as_array_mut().unwrap().truncate(1);
    let dry = success(ingest(&w, &targets[..1], &incomplete, &FILES[..1], None));
    success(ingest(
        &w,
        &targets[..1],
        &incomplete,
        &FILES[..1],
        dry["selection"].as_str(),
    ));
    let preview = success(ingest(&w, &targets, &p, &FILES, None));
    for (i, target) in targets.iter().enumerate() {
        assert_eq!(preview["turns"][i]["run_id"], *target);
    }
    success(ingest(
        &w,
        &targets,
        &p,
        &FILES,
        preview["selection"].as_str(),
    ));
    success(command(&w, &["validate"]));
    let report = success(command(&w, &["report", "task", &work_item("one")]));
    assert_eq!(report["request_coverage"]["observed_request_count"], 2);
    assert!(!report.to_string().contains("missing_t3_turn"));
}

#[test]
fn an_active_timeline_prefix_can_end_as_readiness_suggests() {
    let (w, id) = started("timeline-ready");
    let log = codex_log(1);
    let open: String = log.split_inclusive('\n').take(4).collect();
    fs::write(w.tree.join(FILES[0]), open).unwrap();
    let mut p = projection(&id);
    p["thread"]["activeRunId"] = json!(host(1));
    p["thread"]["runCount"] = json!(1);
    p["toOrdinal"] = json!(1);
    p["recentRuns"].as_array_mut().unwrap().truncate(1);
    p["recentRuns"][0]["status"] = json!("running");
    p["items"].as_array_mut().unwrap().truncate(1);
    let runs = [id];
    let dry = success(ingest(&w, &runs, &p, &FILES[..1], None));
    let key = dry["selection"].as_str();
    success(ingest(&w, &runs, &p, &FILES[..1], key));
    evidence::end_an_active_prefix_as_suggested(&w, &runs[0]);
}

#[test]
fn only_a_terminal_claude_tail_is_settled_by_a_closed_host() {
    let (w, runs, mut p) = fixture("timeline-tail");
    let path = w.tree.join(FILES[1]);
    let mut last: Value =
        serde_json::from_str(fs::read_to_string(&path).unwrap().lines().next().unwrap()).unwrap();
    last["message"]["stop_reason"] = json!("end_turn");
    fs::write(&path, format!("{last}\n")).unwrap();
    let closed = success(ingest(&w, &runs, &p, &FILES, None));
    assert_eq!(closed["turns"][1]["requests"], 1);
    assert_eq!(closed["turns"][1]["pending_requests"], 0);
    p["recentRuns"][1]["status"] = json!("running");
    p["thread"]["activeRunId"] = json!(host(2));
    let live = success(ingest(&w, &runs, &p, &FILES, None));
    assert_eq!(live["turns"][1]["pending_requests"], 1);
    assert_eq!(live["turns"][1]["requests"], 0);
    p["recentRuns"][1]["status"] = json!("interrupted");
    p["thread"]["activeRunId"] = Value::Null;
    last["message"]["stop_reason"] = Value::Null;
    fs::write(&path, format!("{last}\n")).unwrap();
    let open = success(ingest(&w, &runs, &p, &FILES, None));
    assert_eq!(open["turns"][1]["pending_requests"], 1);
    assert!(open["turns"][1]["observed_usage"].is_null());
    reject(
        ingest(&w, &runs, &p, &FILES, closed["selection"].as_str()),
        "stale_selection",
    );
}

#[test]
fn desktop_totals_overlap_fails_preflight_including_a_later_target() {
    offline_overlap(DesktopCase::Summary, "ambiguous_usage_overlap");
}

#[test]
fn desktop_reconnect_cannot_hide_an_ordinal_owned_by_a_different_run() {
    offline_overlap(DesktopCase::Reconnect, "conflicting_host_claim");
}

#[test]
fn offline_revert_suffix_cannot_duplicate_an_earlier_hosted_response() {
    offline_overlap(DesktopCase::Suffix, "ambiguous_usage_overlap");
}

enum DesktopCase {
    Summary,
    Reconnect,
    Suffix,
}

fn offline_overlap(case: DesktopCase, conflict: &str) {
    let (w, runs, proof) = fixture("timeline-summary");
    let good = success(ingest(&w, &runs, &proof, &FILES, None));
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let direct = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            "openai/codex/desktop",
            "--year-month",
            MONTH,
            "--task",
            &work_item("one"),
        ],
    ));
    let key = direct["run_id"].as_str().unwrap();
    let summary = json!({"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":300,"output_tokens":100}}}});
    let native = codex_log(4);
    let short = native.lines().take(2).collect::<Vec<_>>().join("\n");
    let log = if matches!(case, DesktopCase::Suffix) {
        let mut meta: Value = serde_json::from_str(native.lines().next().unwrap()).unwrap();
        meta["ordinal"] = json!(5);
        meta["payload"]["history_base"] = json!({
            "thread_id":"private-session-4","end_ordinal_exclusive":5,"end_byte_offset":native.len()
        });
        let mut response: Value = serde_json::from_str(native.lines().nth(2).unwrap()).unwrap();
        response["ordinal"] = json!(6);
        format!("{meta}\n{response}\n")
    } else if matches!(case, DesktopCase::Reconnect) {
        let mut response: Value = serde_json::from_str(native.lines().nth(2).unwrap()).unwrap();
        let later = response.clone();
        response["payload"].as_object_mut().unwrap().remove("model");
        let mut later = later;
        later["ordinal"] = json!(3);
        later["payload"]["model"] = json!("gpt-5.4");
        format!("{short}\n{response}\n{later}\n")
    } else {
        format!("{short}\n{summary}\n")
    };
    fs::write(w.tree.join("summary.jsonl"), log).unwrap();
    let mut args = vec![
        "ingest",
        "codex",
        "--run",
        key,
        "--year-month",
        MONTH,
        "--file",
        "summary.jsonl",
    ];
    if matches!(case, DesktopCase::Suffix) {
        args.extend(["--from-ordinal", "6", "--to-ordinal", "6"]);
    }
    success(command(&w, &args));
    let held = snapshot(&w, &runs);
    for sel in [None, good["selection"].as_str()] {
        reject(ingest(&w, &runs, &proof, &FILES, sel), conflict);
        assert_eq!(held, snapshot(&w, &runs));
    }
    // Each side is valid on its own. A merge must fail even when
    // no record ID collides with a record from the other writer.
    let direct_file = w.runs().join(format!("{key}.jsonl"));
    let native = fs::read(&direct_file).unwrap();
    let other = w.data.join("offline.jsonl");
    fs::rename(&direct_file, &other).unwrap();
    let good = success(ingest(&w, &runs, &proof, &FILES, None));
    success(ingest(
        &w,
        &runs,
        &proof,
        &FILES,
        good["selection"].as_str(),
    ));
    success(command(&w, &["validate"]));
    fs::write(&direct_file, native).unwrap();
    reject_offline_pair(&w, key, &runs[3], conflict);
}

fn reject_offline_pair(w: &Workspace, left: &str, right: &str, conflict: &str) {
    // The incremental projection must make the same decision on a later
    // batch and roll the whole batch back, independent of owner order.
    let read_events = |id: &str| {
        fs::read_to_string(w.runs().join(format!("{id}.jsonl")))
            .unwrap()
            .lines()
            .map(|s| serde_json::from_str::<agent_run_tracker::schema::EventEnvelope>(s).unwrap())
            .collect::<Vec<_>>()
    };
    let a = read_events(left);
    let b = read_events(right);
    for (first, second) in [(&a, &b), (&b, &a)] {
        let mut db = agent_run_tracker::store::TelemetryDb::open_in_memory().unwrap();
        assert!(db.ingest_events(first).unwrap() > 0);
        assert_eq!(db.ingest_events(second).unwrap_err(), conflict);
        assert_eq!(db.ingest_events(first).unwrap(), 0);
        assert_eq!(db.global_summary().unwrap().total_runs, 1);
    }
    reject_other(command(w, &["validate"]), conflict);
    let rebuilt = command(w, &["sync", "rebuild"]);
    assert!(!rebuilt.status.success());
    assert!(
        String::from_utf8_lossy(&rebuilt.stderr).contains(conflict),
        "{rebuilt:?}"
    );
}

#[test]
fn timeline_previews_tools_and_compaction_gaps() {
    let (w, runs, proof) = fixture("timeline-compaction");
    let mut rows = codex_log(1)
        .lines()
        .map(|s| serde_json::from_str::<Value>(s).unwrap())
        .collect::<Vec<_>>();
    rows[4]["ordinal"] = json!(5);
    rows.insert(4,json!({"ordinal":4,"type":"compacted","payload":{"compaction_response_id":"private-missing"}}));
    fs::write(
        w.tree.join(FILES[0]),
        rows.iter().map(|r| format!("{r}\n")).collect::<String>(),
    )
    .unwrap();
    let preview = success(ingest(&w, &runs, &proof, &FILES, None));
    let t = &preview["turns"][0];
    assert_eq!(t["codex_turn"]["to"], 5);
    assert_eq!(t["native_tools"]["attempts"], 0);
    assert_eq!(t["sampling"][0]["requested"], "openai/gpt-5.4");
    assert!(
        t["gap_reasons"]
            .to_string()
            .contains("missing_compaction_response"),
        "{t}"
    );
    assert!(!preview.to_string().contains("private-"));
}

#[test]
fn a_measured_interleaved_task_explains_an_ordinal_without_donating_usage() {
    let (w, first) = started("timeline-interleave");
    let mut ids = vec![first];
    for task in ["two", "one"] {
        success(w.run(&w.tree, &["end", "--status", "succeeded"]));
        let run = success(w.run(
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
                &work_item(task),
            ],
        ));
        ids.push(run["run_id"].as_str().unwrap().to_owned());
    }
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let report = |task| success(command(&w, &["report", "task", &work_item(task)]));
    for n in [1, 3, 2] {
        let mut p = projection(&ids[n - 1]);
        p["fromOrdinal"] = json!(n);
        p["toOrdinal"] = json!(n);
        p["recentRuns"] = json!([{"runId":host(n),"ordinal":n,"providerInstanceId":"codex","status":"completed","fileIndex":0}]);
        p["items"] = json!([item(
            n,
            "codex",
            "assistant_message",
            &format!("msg_private-codex-{n:04}")
        )]);
        let targets = &ids[n - 1..n];
        fs::write(w.tree.join(FILES[0]), codex_log(n)).unwrap();
        let preview = success(ingest(&w, targets, &p, &FILES[..1], None));
        success(ingest(
            &w,
            targets,
            &p,
            &FILES[..1],
            preview["selection"].as_str(),
        ));
        if n == 3 {
            let before = report("one");
            assert!(before["total_tokens"].is_null());
            assert!(before["member_work"]["total_tokens"].is_null());
            assert!(before.to_string().contains("missing_t3_turn"));
        }
    }
    success(command(&w, &["sync", "rebuild"]));
    for (task, tokens) in [("one", 800), ("two", 400)] {
        let r = report(task);
        assert_eq!(r["total_tokens"], tokens, "{r}");
        assert_eq!(r["member_work"]["total_tokens"], tokens);
        assert!(!r.to_string().contains("missing_t3_turn"));
    }
}

#[test]
fn overlapping_host_windows_keep_early_turns_when_they_roll_out_of_view() {
    let (w, id) = started("timeline-windows");
    let mut raw = String::new();
    let targets = [id];
    for n in 1..=60 {
        for line in codex_log(n).lines().skip(usize::from(n > 1)) {
            let mut row: Value = serde_json::from_str(
                &line.replace(&format!("private-session-{n}"), "private-session-shared"),
            )
            .unwrap();
            row["ordinal"] = json!(row["ordinal"].as_u64().unwrap() + 4 * (n as u64 - 1));
            raw.push_str(&format!("{row}\n"));
        }
    }
    fs::write(w.tree.join(FILES[0]), raw).unwrap();
    for (first, last) in [(1, 35), (31, 60)] {
        let mut p = projection(&targets[0]);
        p["thread"]["runCount"] = json!(last);
        p["fromOrdinal"] = json!(first);
        p["toOrdinal"] = json!(last);
        p["recentRuns"]=json!((first..=last).map(|n|json!({"runId":host(n),"ordinal":n,"providerInstanceId":"codex","status":"completed","fileIndex":0})).collect::<Vec<_>>());
        p["items"] = json!(
            (first..=last)
                .map(|n| item(
                    n,
                    "codex",
                    "assistant_message",
                    &format!("msg_private-codex-{n:04}")
                ))
                .collect::<Vec<_>>()
        );
        let dry = success(ingest(&w, &targets, &p, &FILES[..1], None));
        let result = success(ingest(
            &w,
            &targets,
            &p,
            &FILES[..1],
            dry["selection"].as_str(),
        ));
        assert_eq!(result["turns"], dry["turns"]);
    }
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    success(command(&w, &["sync", "rebuild"]));
    let report = success(command(&w, &["report", "task", &work_item("one")]));
    assert_eq!(report["request_coverage"]["observed_request_count"], 60);
    assert_eq!(report["total_tokens"], 24000);
    // Growing prefixes are checked in full without storing the same
    // evidence once per later turn or once per overlapping window.
    let receipts = snapshot(&w, &targets);
    let positions: usize = receipts[0]
        .lines()
        .map(|line| {
            let e: agent_run_tracker::schema::EventEnvelope = serde_json::from_str(line).unwrap();
            match agent_run_tracker::outcomes::fact(&e) {
                Some(agent_run_tracker::outcomes::Fact::CodexTurn { prefix, .. }) => prefix.len(),
                _ => 0,
            }
        })
        .sum();
    assert_eq!(positions, 60);
}

#[test]
fn empty_host_windows_and_pending_states_never_hide_the_gap() {
    let (w, runs, full) = fixture("timeline-late-window");
    let targets = &runs[..1];
    let mut p = full.clone();
    p["toOrdinal"] = json!(1);
    p["recentRuns"] = json!([full["recentRuns"][0]]);
    p["items"] = json!([full["items"][0]]);
    let dry = success(ingest(&w, targets, &p, &FILES[..1], None));
    success(ingest(
        &w,
        targets,
        &p,
        &FILES[..1],
        dry["selection"].as_str(),
    ));
    let mut missing = projection(&targets[0]);
    missing["fromOrdinal"] = json!(2);
    missing["toOrdinal"] = json!(3);
    missing["recentRuns"] = json!([]);
    missing["items"] = json!([]);
    let dry = success(ingest(&w, targets, &missing, &[], None));
    success(ingest(
        &w,
        targets,
        &missing,
        &[],
        dry["selection"].as_str(),
    ));
    let report = success(command(&w, &["report", "task", &work_item("one")]));
    assert!(report["total_tokens"].is_null());
    assert!(report.to_string().contains("missing_t3_turn"));
    for state in ["rolled_back", "queued", "starting", "preparing"] {
        p["toOrdinal"] = json!(2);
        p["recentRuns"] = json!([full["recentRuns"][0],{"runId":host(2),"ordinal":2,"providerInstanceId":"codex","status":state}]);
        let preview = success(ingest(&w, targets, &p, &FILES[..1], None));
        assert_eq!(preview["turns"][0]["coverage"], "turn");
        assert_eq!(preview["turns"][1]["coverage"], "missing");
    }
}

#[test]
fn disjoint_imports_cannot_reuse_the_first_target_after_an_engine_switch() {
    let (w, runs, full) = fixture("split-switch");
    let part = |idx: usize, owner: usize| {
        let mut p = projection(&runs[owner]);
        p["fromOrdinal"] = json!(idx + 1);
        p["toOrdinal"] = json!(idx + 1);
        p["recentRuns"] = json!([full["recentRuns"][idx]]);
        if idx == 0 {
            p["recentRuns"][0]["fileIndex"] = Value::Null;
            p["items"] = json!([]);
        } else {
            p["recentRuns"][0]["fileIndex"] = json!(0);
            p["items"] = json!(
                full["items"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|r| r["runId"] == host(idx + 1))
                    .collect::<Vec<_>>()
            );
        }
        p
    };
    for i in [0, 1, 3] {
        let files = if i == 0 { &FILES[..0] } else { &FILES[i..=i] };
        if i == 3 {
            let prior = snapshot(&w, &runs);
            reject(
                ingest(&w, &runs[..1], &part(i, 0), files, None),
                "invalid_t3_timeline",
            );
            assert_eq!(prior, snapshot(&w, &runs));
        }
        let p = part(i, i);
        let dry = success(ingest(&w, &runs[i..=i], &p, files, None));
        success(ingest(
            &w,
            &runs[i..=i],
            &p,
            files,
            dry["selection"].as_str(),
        ));
    }
}

#[test]
fn an_unverified_middle_launch_does_not_pin_a_later_session_to_the_first_run() {
    let (w, runs, mut p) = fixture("timeline-late-switch");
    let mut raw = codex_log(1);
    for line in codex_log(3).lines().skip(1) {
        let mut row: Value =
            serde_json::from_str(&line.replace("private-session-3", "private-session-1")).unwrap();
        row["ordinal"] = json!(row["ordinal"].as_u64().unwrap() + 4);
        raw.push_str(&format!("{row}\n"));
    }
    fs::write(w.tree.join(FILES[0]), raw).unwrap();
    p["thread"]["runCount"] = json!(3);
    p["toOrdinal"] = json!(3);
    p["recentRuns"].as_array_mut().unwrap().truncate(3);
    p["recentRuns"][2]["providerInstanceId"] = json!("codex");
    p["recentRuns"][2]["fileIndex"] = json!(0);
    p["items"].as_array_mut().unwrap().truncate(3);
    p["items"].as_array_mut().unwrap().push(item(
        3,
        "codex",
        "assistant_message",
        "msg_private-codex-0003",
    ));
    let mut missing = p.clone();
    missing["recentRuns"].as_array_mut().unwrap().remove(1);
    missing["items"]
        .as_array_mut()
        .unwrap()
        .retain(|r| r["runId"] != host(2));
    let edges = [runs[0].clone(), runs[3].clone()];
    let before = snapshot(&w, &runs);
    reject(
        ingest(&w, &edges[..1], &missing, &FILES[..1], None),
        "t3_segment_mismatch",
    );
    assert_eq!(before, snapshot(&w, &runs));
    let dry = success(ingest(&w, &edges, &missing, &FILES[..1], None));
    assert_eq!(dry["turns"][1]["coverage"], "missing");
    success(ingest(
        &w,
        &edges,
        &missing,
        &FILES[..1],
        dry["selection"].as_str(),
    ));
    let targets = [edges[0].clone(), runs[1].clone(), edges[1].clone()];
    for i in 0..2 {
        let before = snapshot(&w, &runs);
        let dry = success(ingest(&w, &targets, &p, &FILES[..2], None));
        success(ingest(
            &w,
            &targets,
            &p,
            &FILES[..2],
            dry["selection"].as_str(),
        ));
        if i > 0 {
            assert_eq!(before, snapshot(&w, &runs));
        }
        success(command(&w, &["validate"]));
        success(command(&w, &["sync", "rebuild"]));
        let r = success(command(&w, &["report", "task", &work_item("one")]));
        assert_eq!(r["request_coverage"]["observed_request_count"], 3, "{r}");
        assert_eq!(r["observed_input_tokens"], 700);
        assert_eq!(r["observed_output_tokens"], 250);
        assert!(!r.to_string().contains("missing_t3_turn"), "{r}");
    }
}
