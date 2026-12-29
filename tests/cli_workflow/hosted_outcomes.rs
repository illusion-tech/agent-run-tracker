//! All private inputs are synthetic. Cross the CLI, committed event format,
//! warm reader, and cold rebuild boundary for outcome evidence.
use super::super::{ANTI, ag};
use super::*;

pub(super) fn planner(
    w: &Workspace,
    run: &str,
    status: Option<&str>,
    count: usize,
    results: &[Value],
    ordered: bool,
) {
    let mut proof = ag(run);
    proof["schema_version"] = json!(2);
    proof["ordered_tool_results"] = json!(ordered);
    fs::write(w.tree.join("ag.json"), proof.to_string()).unwrap();
    let mut step: Value = serde_json::from_str(ANTI).unwrap();
    if let Some(status) = status {
        step["status"] = json!(status);
    } else {
        step.as_object_mut().unwrap().remove("status");
    }
    step["tool_calls"] = json!(
        (0..count)
            .map(|i| json!({"name":"private-shell","id":format!("private-{i}")}))
            .collect::<Vec<_>>()
    );
    let mut file = step.to_string();
    for (i, result) in results.iter().enumerate() {
        let mut item = result.clone();
        item["type"] = json!("GENERIC");
        item["step_index"] = json!(i + 4);
        item["source"] = json!("TOOL");
        file.push('\n');
        file.push_str(&item.to_string());
    }
    fs::write(w.tree.join("ag.jsonl"), file).unwrap();
}

pub(super) fn generic(status: &str) -> Value {
    json!({"status":status,"created_at":"2026-12-04T02:39:31Z","completed_at":"2026-12-04T02:39:31.010Z","content":"private-output"})
}

pub(super) fn submit(w: &Workspace, run: &str, observation: &Value, n: usize) {
    let dry = success(evidence(w, run, observation, None));
    let sel = dry["selection"].as_str().unwrap();
    let wrote = success(evidence(w, run, observation, Some(sel)));
    assert_eq!(wrote["events_written"], n, "{wrote}");
    assert_eq!(dry["projected_run"], wrote["projected_run"]);
    let again = success(evidence(w, run, observation, Some(sel)));
    assert_eq!(again["events_written"], 0);
    assert_eq!(again["projected_run"], dry["projected_run"]);
}

pub(super) fn partial_end(w: &Workspace) {
    let status = w.run(&w.tree, &["end", "--status", "succeeded"]);
    assert!(
        String::from_utf8_lossy(&status.stdout).contains("unresolved_tools_at_end")
            || String::from_utf8_lossy(&status.stderr).contains("unresolved_tools_at_end"),
        "{status:?}"
    );
    reject_other(status, "unresolved_tools_at_end");
    success(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--completeness",
            "partial",
            "--gap-reason",
            "unresolved_tool_results",
        ],
    ));
}

fn terminal(status: &str) -> Value {
    receipt(json!({"object":"response","id":"private-response","status":status}))
}

pub(super) fn tool(
    call: &str,
    attempt: &str,
    previous: Option<&str>,
    status: Option<&str>,
) -> Value {
    let result = status.map(|s| json!({"status":s,"started_at_ms":100,"ended_at_ms":110}));
    json!({"source":"codex_tool","instance_id":"private-openai","session_id":SESSION,"thread_id":SESSION,
        "tool":{"call_id":call,"attempt_id":attempt,"previous_attempt_id":previous,"result":result}})
}

fn retry(previous: Value, next: Value) -> Value {
    json!({"source":"request_retry","previous":previous,"next":next,"reason":"provider_error"})
}

#[test]
fn a06_pending_late_failure_and_conflict_are_one_timed_attempt() {
    let (w, run) = started("late-ag");
    planner(
        &w,
        &run,
        Some("IN_PROGRESS"),
        1,
        &[generic("IN_PROGRESS")],
        false,
    );
    ingest(&w, &run, AG);
    let before = task(&w);
    assert_eq!(
        before["outcomes"]["tools"]["results"],
        json!({"pending":1}),
        "{before}"
    );
    assert_eq!(before["outcomes"]["success_rate"]["pending"], 1);
    partial_end(&w);
    let old = preview(&w, &run, AG);
    planner(&w, &run, Some("DONE"), 1, &[generic("ERROR")], false);
    reject(collect(&w, &run, AG, Some(&old)), "stale_selection");
    ingest(&w, &run, AG);
    ingest(&w, &run, AG);
    rebuild(&w);
    let after = task(&w);
    assert_eq!(after["tool_total_attempts"], 1, "{after}");
    assert_eq!(after["tool_logical_calls"], 1);
    assert_eq!(after["tool_cumulative_time_ms"], 10);
    assert_eq!(after["outcomes"]["tools"]["results"], json!({"failed":1}));
    assert_eq!(
        after["runs"][0]["end_declaration"]["tool_gaps"],
        json!({"pending_tool_result":1})
    );
    assert!(
        !after["runs"][0]["gap_reason"]
            .to_string()
            .contains("unresolved_tool_results")
    );
    assert_eq!(after["metric_coverage"]["tool_results"]["state"], "exact");
    assert_eq!(
        after["metric_coverage"]["requests_with_latency"]["measured"],
        1
    );
    assert_eq!(after["outcomes"]["planner_latency_ms"], 1000);
    assert_eq!(
        after["metric_coverage"]["request_latency_sum_ms"]["value"],
        1000
    );
    assert_eq!(
        after["metric_coverage"]["requests_with_latency"]["value"],
        1
    );
    assert_eq!(after["total_tokens"], 600);
    planner(&w, &run, Some("DONE"), 1, &[generic("DONE")], false);
    ingest(&w, &run, AG);
    let changed = task(&w);
    assert_eq!(
        changed["outcomes"]["tools"]["results"],
        json!({"conflict":1})
    );
    assert_eq!(changed["tool_cumulative_time_ms"], 10);
    assert_eq!(
        changed["metric_coverage"]["tool_results"]["reasons"],
        json!({"conflicting_tool_results":1})
    );
    assert_eq!(
        changed["runs"][0]["end_declaration"],
        after["runs"][0]["end_declaration"]
    );
    assert_eq!(
        changed["metric_coverage"]["total_tokens"],
        after["metric_coverage"]["total_tokens"]
    );
    let file = fs::read_to_string(w.runs().join(format!("{run}.jsonl"))).unwrap();
    assert!(!file.contains("private-"));
}

#[test]
fn a12_late_response_changes_only_the_partition_of_observed_work() {
    let (w, run) = started("late-request");
    planner(&w, &run, Some("DONE"), 0, &[], false);
    close(&w);
    ingest(&w, &run, CX);
    ingest(&w, &run, AG);
    append(&w, &run, &inventory(&w, &run, vec![root(), child()]));
    let first = task(&w);
    assert_eq!(
        first["outcomes"]["requests"]["unknown"]["tokens"], 400,
        "{first}"
    );
    assert_eq!(first["outcomes"]["success_rate"]["sample_only"], true);
    assert!(first["outcomes"]["retries"]["request_retries"].is_null());
    append(&w, &run, &retry(root(), child()));
    append(&w, &run, &terminal("failed"));
    let report = task(&w);
    assert_eq!(report["total_tokens"], 1000);
    let r = &report["outcomes"];
    assert_eq!(r["requests"]["succeeded"]["tokens"], 600);
    assert_eq!(r["requests"]["failed"]["tokens"], 400);
    assert_eq!(r["success_rate"]["denominator"], 2);
    assert_eq!(r["success_rate"]["rate"], 0.5);
    let included = compare(&w);
    assert_eq!(included["tokens"], 1000);
    assert_eq!(included["model_quality"]["observed_requests"], 2);
    assert_eq!(included["model_quality"]["eligible_requests"], 0);
    assert_eq!(
        included["model_quality"]["excluded"],
        json!({"missing_provider_model":2})
    );
    // A client label does not identify the provider model. A verified
    // failure belongs to that model's quality sample and its investment.
    append(&w, &run, &model("gpt-6.2-astra"));
    let labeled = compare(&w);
    assert_eq!(labeled["tokens"], 1000);
    assert_eq!(labeled["model_quality"]["eligible_requests"], 1);
    assert_eq!(labeled["model_quality"]["unattributed_requests"], 1);
    assert_eq!(
        labeled["model_quality"]["by_model"]["openai/gpt-6.2-astra"],
        json!({"requests":1,"confirmed":1,"succeeded":0})
    );
    assert_eq!(r["success_rate"]["sample_only"], false);
    assert_eq!(r["retries"]["request_tokens"], 600);
    assert_eq!(r["retries"]["request_retries"], 1);
    assert!(r["retries"]["union_tokens"].is_null());
    append(&w, &run, &terminal("completed"));
    rebuild(&w);
    let conflict = task(&w);
    assert_eq!(conflict["outcomes"]["success_rate"]["conflicts"], 1);
    assert_eq!(conflict["outcomes"]["requests"]["conflict"]["tokens"], 400);
    let included = compare(&w);
    assert_eq!(included["tokens"], 1000);
    assert_eq!(included["model_quality"]["eligible_requests"], 0);
    assert_eq!(
        included["model_quality"]["excluded"],
        json!({"conflicting_request_results":1,"missing_provider_model":1})
    );
    assert_eq!(conflict["total_tokens"], 1000);
}

#[test]
fn pending_or_ambiguous_native_result_needs_a_tool_gap_until_confirmed() {
    let (w, id) = started("hosted-close");
    ingest(&w, &id, CX);
    let call = |state| tool("private-call", "private-attempt", None, state);
    append(&w, &id, &call(None));
    reject_other(
        w.run(
            &w.tree,
            &[
                "end",
                "--status",
                "succeeded",
                "--completeness",
                "partial",
                "--gap-reason",
                "missing_response_records",
            ],
        ),
        "unresolved_tools_at_end",
    );
    submit(&w, &id, &call(Some("other")), 1);
    reject_other(
        w.run(&w.tree, &["end", "--status", "succeeded"]),
        "unresolved_tools_at_end",
    );
    submit(&w, &id, &call(Some("success")), 1);
    close(&w);
    rebuild(&w);
    assert_eq!(
        task(&w)["outcomes"]["tools"]["results"],
        json!({"succeeded":1})
    );
}

#[test]
fn a19_stable_native_tool_ids_survive_rollback_without_request_inference() {
    let (w, run) = started("tool-id");
    ingest(&w, &run, CX);
    let mut first = tool("private-left", "a", None, None);
    first["tool"]["ordinal"] = json!(7);
    append(&w, &run, &first);
    let mut late = tool("private-left", "a", None, Some("success"));
    late["tool"]["ordinal"] = json!(7);
    submit(&w, &run, &late, 1);
    let mut different = tool("private-right", "a", None, Some("failed"));
    different["tool"]["ordinal"] = json!(7);
    submit(&w, &run, &different, 2);
    late["tool"]["ordinal"] = json!(99);
    submit(&w, &run, &late, 0);
    close(&w);
    rebuild(&w);
    let report = task(&w);
    assert_eq!(report["tool_logical_calls"], 2);
    assert_eq!(report["tool_total_attempts"], 2);
    assert_eq!(report["tool_cumulative_time_ms"], 20);
    assert_eq!(report["tool_active_time_ms"], 10);
    assert_eq!(report["outcomes"]["tools"]["unlinked_attempts"], 2);
    assert_eq!(
        report["outcomes"]["tools"]["results"],
        json!({"succeeded":1,"failed":1})
    );
    assert_eq!(report["total_tokens"], 400);
    assert_eq!(report["outcomes"]["success_rate"]["denominator"], 0);
    assert!(report["outcomes"]["success_rate"]["rate"].is_null());
    assert_eq!(
        success(command(&w, &["report", "summary"]))["total_tool_calls"],
        2
    );
}

fn finalize(w: &Workspace, run: &str) {
    let cmd = |selection: Option<&str>| {
        let mut args = vec!["ingest"];
        if selection.is_none() {
            args.push("inspect");
        }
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
            "--run",
            run,
            "--year-month",
            MONTH,
            "--runtime",
            AG,
            "--finalize",
        ]);
        if let Some(s) = selection {
            args.extend(["--expect-selection", s]);
        } else {
            args.extend(["--harness", super::super::T3]);
        }
        command(w, &args)
    };
    let dry = success(cmd(None));
    success(cmd(Some(dry["selection"].as_str().unwrap())));
}

#[test]
fn a20_finalize_then_fill_second_generic_beyond_the_end_once() {
    let (w, run) = started("two-tools");
    planner(&w, &run, None, 2, &[generic("DONE")], true);
    ingest(&w, &run, AG);
    assert_eq!(
        task(&w)["outcomes"]["tools"]["results"],
        json!({"succeeded":1,"pending":1})
    );
    partial_end(&w);
    finalize(&w, &run);
    let after = task(&w);
    assert_eq!(
        after["outcomes"]["tools"]["results"],
        json!({"succeeded":1,"unknown":1})
    );
    assert_eq!(after["outcomes"]["requests"]["unknown"]["tokens"], 600);
    planner(
        &w,
        &run,
        None,
        2,
        &[generic("DONE"), generic("TIMEOUT")],
        true,
    );
    finalize(&w, &run);
    finalize(&w, &run);
    rebuild(&w);
    let report = task(&w);
    assert_eq!(
        report["outcomes"]["tools"]["results"],
        json!({"succeeded":1,"timed_out":1})
    );
    assert_eq!(report["tool_cumulative_time_ms"], 20);
    assert_eq!(report["tool_logical_calls"], 2);
    assert_eq!(report["tool_total_attempts"], 2);
    assert_eq!(report["total_tokens"], 600);
    assert_eq!(report["request_coverage"]["observed_request_count"], 1);
}

#[test]
fn ambiguous_pairing_and_completion_time_alone_never_infer_success() {
    let (w, run) = started("pairing");
    planner(
        &w,
        &run,
        Some("UNFAMILIAR"),
        2,
        &[generic("DONE"), generic("ERROR")],
        false,
    );
    ingest(&w, &run, AG);
    let unresolved = task(&w);
    assert_eq!(
        unresolved["outcomes"]["tools"]["results"],
        json!({"pending":2})
    );
    assert_eq!(unresolved["outcomes"]["success_rate"]["unknown"], 1);
    let mut second = generic("CANCELLED");
    second["tool_call_id"] = json!("private-1");
    let mut first = generic("UNRECOGNIZED");
    first["tool_call_id"] = json!("private-0");
    planner(&w, &run, Some("INCOMPLETE"), 2, &[second, first], false);
    ingest(&w, &run, AG);
    let r = task(&w);
    assert_eq!(
        r["outcomes"]["tools"]["results"],
        json!({"unknown":1,"cancelled":1})
    );
    assert_eq!(r["outcomes"]["requests"]["incomplete"]["tokens"], 600);
    assert_eq!(r["outcomes"]["success_rate"]["rate"], 0.0);
}

#[test]
fn a16_retry_layers_do_not_add_the_same_request_twice() {
    let (w, previous) = started("overlap");
    close(&w);
    let id = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            super::super::T3,
            "--runtime",
            CX,
            "--year-month",
            MONTH,
            "--task",
            &work_item("one"),
        ],
    ));
    let run = id["run_id"].as_str().unwrap();
    fs::write(w.tree.join("cx.json"), super::super::cx(run).to_string()).unwrap();
    fs::write(w.tree.join("cx.jsonl"), CODEX.replace("300", "100")).unwrap();
    planner(&w, run, Some("DONE"), 0, &[], false);
    ingest(&w, run, CX);
    ingest(&w, run, AG);
    close(&w);
    append(&w, run, &terminal("failed"));
    append(&w, run, &retry(root(), child()));
    submit(
        &w,
        run,
        &tool("private-call", "first", None, Some("failed")),
        2,
    );
    submit(
        &w,
        run,
        &tool("private-call", "second", Some("first"), Some("success")),
        3,
    );
    let early = task(&w);
    assert!(early["outcomes"]["retries"]["run_redos"].is_null());
    let link = |prev: &str| {
        let data = json!({"schema_version":1,"repo":"demo","task_id":work_item("one"),"links":[{"id":"102","kind":"retry","run":run,"scope":{"kind":"run"},"previous_run":prev,"source":{"kind":"local_record","id":"1002"}}]});
        fs::write(w.tree.join("batch.json"), data.to_string()).unwrap();
        command(&w, &["sync", "links", "--file", "batch.json"])
    };
    let invalid = link(run);
    assert!(
        String::from_utf8_lossy(&invalid.stderr).contains("self_retry"),
        "{invalid:?}"
    );
    success(link(&previous));
    rebuild(&w);
    let report = task(&w);
    let r = &report["outcomes"]["retries"];
    assert_eq!(r["tool_retries"], 1, "{report}");
    assert_eq!(r["request_retries"], 1);
    assert_eq!(r["run_redos"], 1);
    assert_eq!(r["redo_tokens"], 800, "{r}");
    assert_eq!(r["request_tokens"], 600);
    assert_eq!(r["intersection_tokens"], 600, "{r}");
    assert_eq!(r["union_tokens"], 800);
    let split = &report["member_work"]["analysis"]["by_agent"];
    let child = &split[format!("{run}:child-1")];
    assert_eq!(child["requests"]["succeeded"]["tokens"], 600);
    assert_eq!(child["request_retries"]["tokens"], 600);
    assert_eq!(child["run_redos"]["tokens"], 600);
    assert_eq!(child["retry_intersection"]["tokens"], 600);
    assert_eq!(child["retry_union"]["tokens"], 600);
    assert_eq!(split["unknown"]["tool_retries"], 1);
    assert_eq!(
        split[format!("{run}:root")]["requests"]["failed"]["tokens"],
        200
    );
    assert_eq!(report["tool_logical_calls"], 1);
    assert_eq!(report["tool_total_attempts"], 2);
    // A second reference to the same redo with unresolved membership
    // cannot prove an intersection or add an extra redo.
    let gap = json!({"schema_version":1,"repo":"demo","task_id":work_item("one"),"links":[{
        "id":"103","kind":"retry","run":run,"scope":{"kind":"unmeasured"},
        "previous_run":previous,"source":{"kind":"local_record","id":"1003"}}]});
    fs::write(w.tree.join("batch.json"), gap.to_string()).unwrap();
    success(command(&w, &["sync", "links", "--file", "batch.json"]));
    let partial = task(&w);
    let retries = &partial["outcomes"]["retries"];
    assert_eq!(retries["run_redos"], 1);
    assert_eq!(retries["request_tokens"], 600);
    assert_eq!(retries["tool_retries"], 1);
    assert!(retries["intersection_tokens"].is_null());
    assert!(retries["union_tokens"].is_null());
    assert_eq!(partial["member_work"]["analysis"]["unallocated_links"], 1);
    assert!(
        partial["member_work"]["analysis"]["by_agent"][format!("{run}:child-1")]["retry_union"]
            .is_null()
    );
}

#[test]
fn retry_requires_independent_valid_endpoints_and_cannot_rebind_calls() {
    let (w, run) = started("retry-edges");
    ingest(&w, &run, CX);
    reject(
        evidence(&w, &run, &retry(root(), root()), None),
        "invalid_execution_evidence",
    );
    reject(
        evidence(&w, &run, &retry(root(), child()), None),
        "invalid_request_retry",
    );
    ingest(&w, &run, AG);
    append(&w, &run, &retry(root(), child()));
    reject(
        evidence(&w, &run, &retry(child(), root()), None),
        "retry_cycle",
    );
    let call = tool("private-work", "1", None, None);
    append(&w, &run, &call);
    let path = w.runs().join(format!("{run}.jsonl"));
    let before = fs::read(&path).unwrap();
    for (other, reason) in [
        (
            tool("private-work", "3", Some("2"), None),
            "invalid_tool_retry",
        ),
        (
            tool("private-other", "3", Some("1"), None),
            "invalid_tool_retry",
        ),
        (
            tool("private-work", "1", Some("1"), None),
            "invalid_execution_evidence",
        ),
    ] {
        reject(evidence(&w, &run, &other, None), reason);
    }
    let mut wrong = call.clone();
    wrong["thread_id"] = json!("private-other");
    reject(evidence(&w, &run, &wrong, None), "invalid_tool_scope");
    let mut wrong = call;
    wrong["tool"]["response_id"] = json!("private-absent");
    reject(evidence(&w, &run, &wrong, None), "invalid_tool_attempt");
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn late_result_cannot_change_the_previewed_receipt_or_expose_raw_values() {
    let (w, run) = started("receipt-preview");
    ingest(&w, &run, CX);
    let dry = success(evidence(&w, &run, &terminal("completed"), None));
    reject(
        evidence(&w, &run, &terminal("failed"), dry["selection"].as_str()),
        "stale_selection",
    );
    let combined = receipt(
        json!({"object":"response","id":"private-response","status":"incomplete","usage":{"input_tokens":300,"output_tokens":100}}),
    );
    submit(&w, &run, &combined, 2);
    let mut foreign = tool("private-foreign", "1", None, Some("success"));
    foreign["tool"]["result"]["output"] = json!("private-output");
    reject(
        evidence(&w, &run, &foreign, None),
        "invalid_evidence_format",
    );
    let report = task(&w);
    assert_eq!(report["outcomes"]["requests"]["incomplete"]["tokens"], 400);
    assert_eq!(report["total_tokens"], 400);
    assert!(
        !fs::read_to_string(w.runs().join(format!("{run}.jsonl")))
            .unwrap()
            .contains("private-")
    );
}

#[test]
fn a16_late_retry_evidence_counts_existing_attempts_and_rejects_cycles() {
    let (w, run) = started("late-edge");
    ingest(&w, &run, CX);
    submit(
        &w,
        &run,
        &tool("private-call", "a", None, Some("failed")),
        2,
    );
    submit(
        &w,
        &run,
        &tool("private-call", "b", None, Some("success")),
        2,
    );
    let before = task(&w);
    assert_eq!(before["tool_logical_calls"], 1);
    assert_eq!(before["tool_total_attempts"], 2);
    assert!(before["outcomes"]["retries"]["tool_retries"].is_null());
    submit(
        &w,
        &run,
        &tool("private-call", "b", Some("a"), Some("success")),
        1,
    );
    reject(
        evidence(&w, &run, &tool("private-call", "a", Some("b"), None), None),
        "retry_cycle",
    );
    rebuild(&w);
    let after = task(&w);
    assert_eq!(after["outcomes"]["retries"]["tool_retries"], 1);
    assert!(after["outcomes"]["retries"]["request_retries"].is_null());
    assert_eq!(after["tool_cumulative_time_ms"], 20);
    assert_eq!(after["outcomes"]["tools"], before["outcomes"]["tools"]);
    assert_eq!(after["total_tokens"], 400);
}

#[test]
fn a06_command_exit_needs_a_command_and_does_not_overrule_a_conflicting_terminal() {
    let (w, run) = started("command-exit");
    let mut header = generic("OTHER");
    header["content"] = json!(
        "Created At: 2026-12-04T02:39:31Z\nCompleted At: 2026-12-04T02:39:31.010Z\nCommand exited with code 0."
    );
    let mut nonzero = generic("DONE");
    nonzero["exit_code"] = json!(1);
    let mut conflict = generic("SUCCEEDED");
    conflict["exit_code"] = json!(1);
    planner(
        &w,
        &run,
        Some("CANCELLED"),
        4,
        &[header.clone(), header, nonzero, conflict],
        true,
    );
    let path = w.tree.join("ag.jsonl");
    let raw = fs::read_to_string(&path)
        .unwrap()
        .replacen("private-shell", "run_command", 1);
    fs::write(&path, raw).unwrap();
    ingest(&w, &run, AG);
    rebuild(&w);
    let report = task(&w);
    let t = &report["outcomes"]["tools"];
    assert_eq!(
        t["results"],
        json!({"succeeded":1,"unknown":1,"failed":1,"conflict":1}),
        "{t}"
    );
    assert_eq!(t["unresolved_results"], 2);
    assert_eq!(report["outcomes"]["requests"]["cancelled"]["tokens"], 600);
    assert_eq!(report["tool_cumulative_time_ms"], 40);
}

#[test]
fn changing_a_private_input_invalidates_the_preview_and_replacing_a_slot_is_rejected() {
    let (w, run) = started("ag-stale");
    planner(&w, &run, Some("DONE"), 1, &[generic("IN_PROGRESS")], false);
    let path = w.tree.join("ag.jsonl");
    let raw = fs::read_to_string(&path).unwrap();
    let selection = preview(&w, &run, AG);
    let changed = raw.replace("private-shell", "private-other");
    fs::write(&path, &changed).unwrap();
    reject(collect(&w, &run, AG, Some(&selection)), "stale_selection");
    assert_eq!(task(&w)["request_coverage"]["observed_request_count"], 0);
    ingest(&w, &run, AG);
    fs::write(&path, changed.replace("private-0", "private-replacement")).unwrap();
    reject(collect(&w, &run, AG, None), "conflicting_tool_call");
    let report = task(&w);
    assert_eq!(report["tool_logical_calls"], 1);
    assert_eq!(report["tool_total_attempts"], 1);
    assert_eq!(report["outcomes"]["tools"]["results"], json!({"pending":1}));
}

#[test]
fn disputed_clock_withdraws_only_the_time_and_cannot_add_usage() {
    let (w, run) = started("disputed-time");
    ingest(&w, &run, CX);
    let mut observed = tool("private-source", "1", None, Some("completed"));
    observed["tool"]["response_id"] = json!("private-response");
    submit(&w, &run, &observed, 2);
    observed["tool"]["result"]["ended_at_ms"] = json!(120);
    submit(&w, &run, &observed, 1);
    let report = task(&w);
    let t = &report["outcomes"]["tools"];
    assert_eq!(t["results"], json!({"succeeded":1}));
    assert_eq!(t["timing_conflicts"], 1);
    assert!(t["cumulative_ms"].is_null());
    assert_eq!(t["unlinked_attempts"], 0);
    assert_eq!(report["total_tokens"], 400);
    assert_eq!(report["outcomes"]["success_rate"]["unknown"], 1);
}

#[test]
fn a06_keyed_status_revisions_in_an_appended_tail_are_one_attempt() {
    let (w, run) = started("keyed-updates");
    let revision = |state: &str| {
        let mut row = generic(state);
        row["tool_call_id"] = json!("private-0");
        row
    };
    let mut rows = vec![revision("RUNNING")];
    planner(&w, &run, Some("DONE"), 1, &rows, false);
    ingest(&w, &run, AG);
    partial_end(&w);
    rows.extend([revision("ERROR"), revision("ERROR")]);
    planner(&w, &run, Some("DONE"), 1, &rows, false);
    ingest(&w, &run, AG);
    let updated = task(&w);
    assert_eq!(updated["outcomes"]["tools"]["results"], json!({"failed":1}));
    rows.push(revision("SUCCEEDED"));
    planner(&w, &run, Some("DONE"), 1, &rows, false);
    ingest(&w, &run, AG);
    ingest(&w, &run, AG);
    rebuild(&w);
    let final_state = task(&w);
    assert_eq!(
        final_state["outcomes"]["tools"]["results"],
        json!({"conflict":1})
    );
    assert_eq!(final_state["tool_total_attempts"], 1);
    assert_eq!(final_state["tool_cumulative_time_ms"], 10);
    assert_eq!(final_state["total_tokens"], 600);
}

use agent_run_tracker::{
    outcomes::{Fact, fact},
    schema::{EventEnvelope, EventPayload, ExecutionFact},
    store::TelemetryDb,
};

fn scoped_events(label: &str) -> (Workspace, String, Vec<EventEnvelope>) {
    let (w, id) = started(label);
    ingest(&w, &id, CX);
    let call = |state| tool("scoped-call", "scoped-attempt", None, state);
    append(&w, &id, &call(None));
    partial_end(&w);
    submit(&w, &id, &call(Some("success")), 1);
    let rows = fs::read_to_string(w.runs().join(format!("{id}.jsonl")))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    (w, id, rows)
}

#[test]
fn scoped_tool_results_require_their_source_in_incremental_batches() {
    let (w, _, mut rows) = scoped_events("incremental-tool-owner");
    let result = rows.pop().unwrap();
    assert!(matches!(fact(&result), Some(Fact::ToolResult { .. })));
    let result = std::slice::from_ref(&result);
    let db_path = w.root.join("partial.db");
    let task = work_item("one");
    let mut db = TelemetryDb::open(&db_path).unwrap();
    for (skip_request, skip_host) in [(true, true), (false, true), (true, false)] {
        let partial: Vec<_> = rows
            .iter()
            .filter(|e| match &e.payload {
                EventPayload::RequestCompleted { .. } => !skip_request,
                EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::HostedMember(_),
                } => !skip_host,
                _ => true,
            })
            .cloned()
            .collect();
        assert!(db.ingest_events(&partial).is_err());
        assert_eq!(db.task_summary(&task).unwrap().total_runs, 0);
        assert!(db.ingest_events(result).is_err());
    }
    rows.reverse();
    assert_eq!(db.ingest_events(&rows).unwrap(), rows.len());
    assert_eq!(
        db.task_summary(&task)
            .unwrap()
            .metric_coverage
            .tool_results
            .sample
            .measured,
        0
    );
    drop(db);
    let mut db = TelemetryDb::open(&db_path).unwrap();
    assert_eq!(db.ingest_events(result).unwrap(), 1);
    assert_eq!(db.ingest_events(result).unwrap(), 0);
    let mut cold = TelemetryDb::open_in_memory().unwrap();
    cold.load_repo_dir(&w.data.join("data/v1/repos/demo"))
        .unwrap();
    let after = db.task_summary(&task).unwrap();
    assert_eq!(after.metric_coverage.tool_results.sample.measured, 1);
    assert_eq!(after, cold.task_summary(&task).unwrap());
}

fn reject_source(w: &Workspace, id: &str, events: &[EventEnvelope], code: &str) {
    let file = w.runs().join(format!("{id}.jsonl"));
    let lines: String = events
        .iter()
        .map(|e| serde_json::to_string(e).unwrap() + "\n")
        .collect();
    fs::write(file, lines).unwrap();
    let mut cold = TelemetryDb::open_in_memory().unwrap();
    let err = cold
        .load_repo_dir(&w.data.join("data/v1/repos/demo"))
        .unwrap_err();
    assert!(err.contains(code), "{err}");
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let (update, before) = events.split_last().unwrap();
    for batch in [events, before] {
        let err = db.ingest_events(batch).unwrap_err();
        assert!(err.contains(code), "{err}");
        assert_eq!(db.task_summary(&work_item("one")).unwrap().total_runs, 0);
        assert!(db.ingest_events(std::slice::from_ref(update)).is_err());
    }
}

#[test]
fn a_tool_source_must_agree_with_the_declared_root_in_any_batch() {
    use agent_run_tracker::schema::RootRuntime;
    let (w, id, mut rows) = scoped_events("mismatched-root");
    let pos = rows
        .iter()
        .position(|e| {
            matches!(
                e.payload,
                EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::RootRuntimeDeclared(_)
                }
            )
        })
        .unwrap();
    let original = rows.remove(pos);
    let wrong = ExecutionFact::RootRuntimeDeclared(RootRuntime {
        runtime_id: AG.to_owned(),
        runtime_version: None,
    })
    .event(&id, original.recorded_at_ms.unwrap());
    rows.insert(pos, wrong.clone());
    reject_source(&w, &id, &rows, "root_runtime_mismatch");

    // A later declaration cannot invalidate a previously admitted source.
    rows.remove(pos);
    let result = rows.pop().unwrap();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    assert_eq!(db.ingest_events(&rows).unwrap(), rows.len());
    let err = db.ingest_events(&[wrong]).unwrap_err();
    assert!(err.contains("root_runtime_mismatch"), "{err}");
    assert_eq!(db.ingest_events(&[result, original]).unwrap(), 2);
}

#[test]
fn a_codex_meter_cannot_establish_a_hosted_tool_at_a_different_entry() {
    use agent_run_tracker::{
        codex_meter::{self, Primary, Reading, Scope},
        identity::PublicAnchor,
    };
    let (w, id, mut rows) = scoped_events("wrong-meter-entry");
    rows.retain(|e| {
        !matches!(
            &e.payload,
            EventPayload::RequestCompleted { .. }
                | EventPayload::ExecutionEvidence {
                    fact: ExecutionFact::HostedMember(_) | ExecutionFact::CodexSampling(_)
                }
        )
    });
    let scope = Scope::root("private-openai", SESSION, Primary::Native);
    let meter = ExecutionFact::CodexMeter(Box::new(codex_meter::Fact {
        launch: scope.launch("process"),
        scope,
        reading: Reading::Rollout {
            requests: vec![codex_meter::Request {
                ordinal: 1,
                response: PublicAnchor::derive("fixture", "request"),
                fields: [Some(0); agent_run_tracker::usage::FIELDS],
                remote_compaction: false,
            }],
        },
    }))
    .event(&id, rows[0].recorded_at_ms.unwrap());
    rows.insert(3, meter);
    reject_source(&w, &id, &rows, "invalid_codex_entry");
    let EventPayload::RunStarted { harness_id, .. } = &mut rows[0].payload else {
        panic!()
    };
    *harness_id = codex_meter::HARNESS.to_owned();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    rows.reverse();
    assert_eq!(db.ingest_events(&rows).unwrap(), rows.len());
    assert_eq!(
        db.task_summary(&work_item("one"))
            .unwrap()
            .metric_coverage
            .tool_results
            .sample
            .measured,
        1
    );
}

#[test]
fn open_tool_declarations_limit_only_the_tool_metrics() {
    use agent_run_tracker::schema::Completeness;
    let (_w, _, mut events) = scoped_events("open-start-tool");
    events.retain(|e| !matches!(e.payload, EventPayload::RunEnded { .. }));
    for (reason, code) in [
        ("pending_tool_result", "pending_tool_result"),
        ("unresolved_tool_results", "unscoped_tool_gap"),
    ] {
        let EventPayload::RunStarted { provenance, .. } = &mut events[0].payload else {
            panic!("expected the Run start");
        };
        provenance.completeness = Completeness::Partial;
        provenance.gap_reason = Some(reason.into());
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&events).unwrap();
        let summary = serde_json::to_value(db.task_summary(&work_item("one")).unwrap()).unwrap();
        for (field, value) in [
            ("tool_results", 1),
            ("tool_cumulative_time_ms", 10),
            ("tool_active_time_ms", 10),
        ] {
            let metric = &summary["metric_coverage"][field];
            assert_eq!(metric["state"], "lower_bound", "{reason} {field}: {metric}");
            assert_eq!(metric["reasons"], json!({(code):1}));
            assert_eq!(metric["value"], value);
        }
        assert_eq!(summary["total_tokens"], 400);
    }
}
