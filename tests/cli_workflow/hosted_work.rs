//! Only synthetic logs, scoped decisions and temporary Git repositories.
use super::super::{ANTI, T3, ag, cx};
use super::members::{baseline, change, edit, ingest_child, report, rows, write};
use super::*;

fn proof(row: &Value, label: &str, claim: Value) -> Value {
    json!({"source":"work_result","dataset":"demo","task_id":work_item("one"),
        "evidence_id":format!("private-evidence-{label}"),"occurred_at_ms":1796352970000_i64,
        "output_id":"private-patch-A","records":[row["record_id"]],"claim":claim})
}
fn endpoint(row: &Value) -> Value {
    json!({"run_id":row["storing_run"],"record_id":row["record_id"]})
}
fn accept(row: &Value) -> Value {
    json!({"kind":"acceptance","reviewer":endpoint(row),"verdict":"pass","independent":true})
}
fn phase(row: &Value, name: &str) -> Value {
    edit(row, "phase", json!({"axis":"phase","phase":name}))
}
fn start(w: &Workspace, runtime: &str, role: &str) -> String {
    success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            T3,
            "--runtime",
            runtime,
            "--role",
            role,
            "--task",
            &work_item("one"),
            "--year-month",
            MONTH,
        ],
    ))["run_id"]
        .as_str()
        .unwrap()
        .into()
}

pub(super) fn gemini() -> Value {
    json!({"source":"gemini_generate_content",
        "binding":{"instance_id":"private-google","session_id":"private-transcript","step_index":3,"response_id":"private-provider-id"},
        "response":{"responseId":"private-provider-id","modelVersion":"gemini-4-neon"}})
}

fn handoff_pair(label: &str) -> (Workspace, String, String, Value, Value) {
    pair_with_reviewer(label, CODEX)
}

fn pair_with_reviewer(label: &str, reviewer: &str) -> (Workspace, String, String, Value, Value) {
    pair_with_links(label, reviewer, false)
}

fn start_review(label: &str) -> (Workspace, String, String) {
    let w = Workspace::new(label);
    w.declare(&w.tree);
    let a = start(&w, AG, "implementation");
    let mut launch = ag(&a);
    launch.as_object_mut().unwrap().remove("delegation");
    launch["agent_ref"] = json!("root");
    fs::write(w.tree.join("ag.jsonl"), ANTI.replace("500", "100")).unwrap();
    ingest_child(&w, &a, "root", launch);
    close(&w);
    let b = start(&w, CX, "review");
    (w, a, b)
}

fn pair_with_links(
    label: &str,
    reviewer: &str,
    shared: bool,
) -> (Workspace, String, String, Value, Value) {
    let (w, a, b) = start_review(label);
    fs::write(w.tree.join("cx.json"), cx(&b).to_string()).unwrap();
    fs::write(w.tree.join("cx.jsonl"), reviewer).unwrap();
    ingest(&w, &b, CX);
    finish_pair(w, a, b, shared, false)
}

fn delegated_pair(
    shared: bool,
    pending: bool,
    pooled: bool,
) -> (Workspace, String, String, Value, Value) {
    let w = Workspace::new("delegated-ag");
    w.declare(&w.tree);
    let a = start(&w, CX, "implementation");
    fs::write(w.tree.join("cx.json"), cx(&a).to_string()).unwrap();
    fs::write(w.tree.join("cx.jsonl"), CODEX.replace("300", "100")).unwrap();
    ingest(&w, &a, CX);
    close(&w);
    let b = start(&w, AG, "review");
    let mut launch = ag(&b);
    launch["to"] = json!(4);
    launch["requests"]
        .as_array_mut()
        .unwrap()
        .push(json!({"position":4,"created_at_ms":1796351971000_i64}));
    let repair = ANTI.replace("500", "200");
    let review = ANTI
        .replace("500", "300")
        .replace("\"step_index\":3", "\"step_index\":4")
        .replace("02:39:30", "02:39:31");
    fs::write(w.tree.join("ag.jsonl"), format!("{repair}{review}")).unwrap();
    if pending {
        launch.as_object_mut().unwrap().remove("delegation");
        launch["root_host_thread_id"] = json!(super::super::ROOT);
        launch["agent_ref"] = json!("unassigned");
        ingest_child(&w, &b, "unassigned", launch);
    } else {
        ingest_child(&w, &b, "child-1", launch);
    }
    finish_pair(w, a, b, shared, pooled)
}

fn finish_pair(
    w: Workspace,
    a: String,
    b: String,
    shared: bool,
    pooled: bool,
) -> (Workspace, String, String, Value, Value) {
    if shared {
        success(w.run(
            &w.tree,
            &[
                "link-task",
                "--run",
                &b,
                "--year-month",
                MONTH,
                "--task",
                &work_item("two"),
            ],
        ));
    }
    close(&w);
    if shared {
        let fixed = rows(&w)
            .into_iter()
            .filter(|r| r["storing_run"] == b && (!pooled || r["usage"]["tokens"] == 400))
            .map(|r| {
                edit(
                    &r,
                    "tasks",
                    json!({"axis":"tasks","tasks":[work_item("one")],"shared":false}),
                )
            })
            .collect();
        write(&w, &b, &change("fixed", "correct", fixed));
    }
    let mut data = rows(&w);
    data.sort_by_key(|m| m["record_id"].to_string());
    let first = data.iter().find(|m| m["storing_run"] == a).unwrap().clone();
    let second = data
        .into_iter()
        .rev()
        .find(|m| m["storing_run"] == b)
        .unwrap();
    (w, a, b, first, second)
}

#[test]
fn joint_return_to_the_first_engine_keeps_two_edges_and_three_distinct_requests() {
    let (w, a, b, first, second) = handoff_pair("work-return");
    let c = start(&w, AG, "implementation");
    let mut proof_c = ag(&c);
    proof_c.as_object_mut().unwrap().remove("delegation");
    proof_c["agent_ref"] = json!("root");
    proof_c["from"] = json!(4);
    proof_c["to"] = json!(4);
    proof_c["requests"][0]["position"] = json!(4);
    let original = ANTI.replace("500", "100");
    let next = ANTI.replace("\"step_index\":3", "\"step_index\":4");
    fs::write(w.tree.join("ag.jsonl"), format!("{original}{next}")).unwrap();
    ingest_child(&w, &c, "root", proof_c);
    close(&w);
    let data = rows(&w);
    let last = data.iter().find(|x| x["storing_run"] == c).unwrap();
    for (owner, from, to, name) in [
        (&a, &first, &second, "forward"),
        (&b, &second, last, "return"),
    ] {
        let mut transfer = proof(from, name, json!({"kind":"handoff","next":endpoint(to)}));
        if owner == &b {
            // The review has its own output. The previous patch's immutable
            // scope cannot be reused to designate the reviewer's work.
            reject(
                evidence(&w, owner, &transfer, None),
                "conflicting_work_scope",
            );
            transfer["output_id"] = json!("private-review-B");
        }
        write(&w, owner, &transfer);
    }
    write(
        &w,
        &c,
        &change("repair", "bind", vec![phase(last, "repair")]),
    );
    rebuild(&w);
    let r = task(&w);
    let m = &r["member_work"];
    assert_eq!(r["total_tokens"], 1200);
    assert_eq!(r["request_coverage"]["observed_request_count"], 3);
    assert!(r["request_coverage"]["exact_request_count"].is_null());
    assert_eq!(m["by_runtime"][AG]["tokens"], 800);
    assert_eq!(m["by_runtime"][CX]["tokens"], 400);
    let edges = m["analysis"]["handoffs"].as_array().unwrap();
    assert_eq!(edges.len(), 2);
    for (from, to) in [(&a, &b), (&b, &c)] {
        assert!(
            edges
                .iter()
                .any(|edge| edge["from_run"] == *from && edge["to_agent"] == format!("{to}:root"))
        );
    }
}

#[test]
fn joint_tool_results_cross_engine_handoff_without_moving_work_or_granting_a_pass() {
    let w = Workspace::new("joint-tools");
    w.declare(&w.tree);
    let a = start(&w, AG, "implementation");
    let ag_snapshot = |status: &str| {
        super::outcomes::planner(
            &w,
            &a,
            Some("DONE"),
            1,
            &[super::outcomes::generic(status)],
            false,
        );
        let mut proof = ag(&a);
        proof.as_object_mut().unwrap().remove("delegation");
        proof["agent_ref"] = json!("root");
        proof["schema_version"] = json!(2);
        ingest_child(&w, &a, "root", proof);
    };
    ag_snapshot("IN_PROGRESS");
    super::outcomes::partial_end(&w);
    let b = start(&w, CX, "review");
    fs::write(w.tree.join("cx.json"), cx(&b).to_string()).unwrap();
    fs::write(w.tree.join("cx.jsonl"), CODEX).unwrap();
    ingest(&w, &b, CX);
    let call = |status| super::outcomes::tool("private-joint", "private-attempt", None, status);
    append(&w, &b, &call(None));
    super::outcomes::partial_end(&w);
    let data = rows(&w);
    let member = |n| data.iter().find(|r| r["usage"]["tokens"] == n).unwrap();
    let first = member(600);
    let second = member(400);
    write(
        &w,
        &a,
        &proof(
            first,
            "handoff",
            json!({"kind":"handoff","next":endpoint(second)}),
        ),
    );
    write(&w, &a, &proof(first, "review", accept(second)));
    let before = task(&w);
    assert_eq!(before["outcomes"]["tools"]["results"], json!({"pending":2}));
    assert_eq!(before["request_coverage"]["observed_request_count"], 2);
    assert_eq!(before["total_tokens"], 1000);
    assert!(before["request_coverage"]["exact_request_count"].is_null());
    let path = |r: &str| w.runs().join(format!("{r}.jsonl"));
    let original = fs::read(path(&b)).unwrap();
    ag_snapshot("ERROR");
    ag_snapshot("ERROR");
    assert_eq!(fs::read(path(&b)).unwrap(), original);
    let half = task(&w);
    assert_eq!(
        half["outcomes"]["tools"]["results"],
        json!({"pending":1,"failed":1})
    );
    assert_eq!(half["total_tokens"], 1000);
    super::outcomes::submit(&w, &b, &call(Some("success")), 1);
    rebuild(&w);
    let after = task(&w);
    assert_eq!(
        after["outcomes"]["tools"]["results"],
        json!({"succeeded":1,"failed":1})
    );
    assert_eq!(after["tool_total_attempts"], 2);
    assert_eq!(after["tool_cumulative_time_ms"], 20);
    assert_eq!(after["request_coverage"], before["request_coverage"]);
    assert_eq!(after["total_tokens"], 1000);
    assert_eq!(after["member_work"]["by_runtime"][CX]["tokens"], 400);
    assert_eq!(after["member_work"]["by_runtime"][AG]["tokens"], 600);
    let analysis = &after["member_work"]["analysis"];
    assert_eq!(analysis["handoffs"][0]["from_run"], a);
    assert_eq!(analysis["handoffs"][0]["to_agent"], format!("{b}:root"));
    assert_eq!(analysis["outputs"][0]["independent_acceptance"], "unknown");
    write(
        &w,
        &b,
        &change("reviewer", "bind", vec![phase(second, "review")]),
    );
    rebuild(&w);
    assert_eq!(
        task(&w)["member_work"]["analysis"]["outputs"][0]["independent_acceptance"],
        "pass"
    );
}

#[test]
fn bounded_output_has_independent_delivery_adoption_and_review_evidence() {
    let (w, a, b, first, second) = handoff_pair("work-output");
    let observe = || task(&w)["member_work"]["analysis"].clone();
    assert_eq!(observe()["outputs"], json!([]));
    write(
        &w,
        &a,
        &proof(
            &first,
            "delivered",
            json!({"kind":"delivery","status":"partial"}),
        ),
    );
    let initial = observe();
    assert_eq!(initial["outputs"][0]["delivery"], "partial");
    assert_eq!(initial["outputs"][0]["adoption"], "unknown");
    assert_eq!(initial["outputs"][0]["independent_acceptance"], "unknown");
    write(
        &w,
        &a,
        &proof(
            &first,
            "adoption",
            json!({"kind":"adoption","status":"not_adopted"}),
        ),
    );
    write(&w, &a, &proof(&first, "acceptance", accept(&second)));
    let output = || observe()["outputs"][0].clone();
    assert_eq!(output()["acceptance"], "pass");
    assert_eq!(
        output()["independent_acceptance"],
        "unknown",
        "Run role alone"
    );
    write(
        &w,
        &b,
        &change("review", "bind", vec![phase(&second, "review")]),
    );
    assert_eq!(output()["independent_acceptance"], "pass");
    assert_eq!(output()["reviewers"], json!([format!("{b}:root")]));
    assert_eq!(output()["adoption"], "not_adopted");
    assert_eq!(output()["agents"], json!([format!("{a}:root")]));
    let original = report(&w, "one");
    rebuild(&w);
    assert_eq!(report(&w, "one")["member_work"], original["member_work"]);
    assert_eq!(original["member_work"]["assigned"]["tokens"], 600);
    assert_eq!(
        original["member_work"]["analysis"]["evidence"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    let reversed = proof(
        &first,
        "contradiction",
        json!({"kind":"delivery","status":"delivered"}),
    );
    write(&w, &a, &reversed);
    assert_eq!(output()["delivery"], "conflicting");
    assert_eq!(output()["independent_acceptance"], "pass");
    assert_eq!(observe()["gaps"]["conflicting_outputs"], 1);
    let move_review = change(
        "move-review",
        "correct",
        vec![edit(
            &second,
            "tasks",
            json!({"axis":"tasks","tasks":[work_item("two")],"shared":false}),
        )],
    );
    write(&w, &b, &move_review);
    rebuild(&w);
    assert_eq!(output()["independent_acceptance"], "unknown");
    assert_eq!(observe()["gaps"]["detached_evidence"], 1);
}

#[test]
fn handoff_has_two_endpoints_and_rejects_stale_previews_cycles_and_dangling_history() {
    let (w, a, b, first, second) = handoff_pair("work-handoff");
    let forward = proof(
        &first,
        "forward",
        json!({"kind":"handoff","next":endpoint(&second)}),
    );
    let dry = success(evidence(&w, &a, &forward, None));
    write(
        &w,
        &b,
        &change("review", "bind", vec![phase(&second, "review")]),
    );
    reject(
        evidence(&w, &a, &forward, dry["selection"].as_str()),
        "stale_selection",
    );
    write(&w, &a, &forward);
    let mut cycle = proof(
        &second,
        "reverse",
        json!({"kind":"handoff","next":endpoint(&first)}),
    );
    cycle["output_id"] = json!("private-B");
    reject(evidence(&w, &b, &cycle, None), "handoff_cycle");
    let mut same = proof(
        &first,
        "loop",
        json!({"kind":"handoff","next":endpoint(&first)}),
    );
    reject(evidence(&w, &a, &same, None), "invalid_handoff");
    same["claim"]["next"]["record_id"] = json!("not-a-record");
    reject(evidence(&w, &a, &same, None), "missing_work_endpoint");
    rebuild(&w);
    let row = &task(&w)["member_work"]["analysis"]["handoffs"][0];
    assert_eq!(row["from_run"], a);
    assert_eq!(row["to_agent"], format!("{b}:root"));
    assert_eq!(row["occurred_at_ms"], 1796352970000_i64);
    assert!(row["recorded_at_ms"].as_i64().unwrap() >= 1796352970000);
    let child = w.runs().join(format!("{b}.jsonl"));
    fs::rename(&child, w.root.join("omitted")).unwrap();
    assert!(!command(&w, &["validate"]).status.success());
    assert!(!command(&w, &["sync", "rebuild"]).status.success());
}

#[test]
fn result_claims_reject_bad_scope_future_time_cross_task_and_reused_proof() {
    let (w, run) = started("work-check");
    ingest(&w, &run, CX);
    ingest(&w, &run, AG);
    close(&w);
    let data = rows(&w);
    let row = &data[0];
    let fact = proof(row, "work", json!({"kind":"adoption","status":"adopted"}));
    for (k, v, reason) in [
        ("dataset", json!("other"), "evidence_dataset_mismatch"),
        ("task_id", json!(work_item("two")), "missing_work_endpoint"),
        ("occurred_at_ms", json!(i64::MAX), "invalid_work_scope"),
        ("records", json!([]), "invalid_execution_evidence"),
        (
            "records",
            json!([row["record_id"], row["record_id"]]),
            "invalid_execution_evidence",
        ),
        ("notes", json!("private-secret"), "invalid_evidence_format"),
    ] {
        let mut invalid = fact.clone();
        invalid[k] = v;
        reject(evidence(&w, &run, &invalid, None), reason);
    }
    write(&w, &run, &fact);
    let mut changed = fact.clone();
    changed["claim"]["status"] = json!("partial");
    reject(evidence(&w, &run, &changed, None), "conflicting_evidence");
    changed["evidence_id"] = json!("private-else");
    changed["records"] = json!([data[1]["record_id"]]);
    reject(evidence(&w, &run, &changed, None), "conflicting_work_scope");
    let other = change(
        "move",
        "correct",
        vec![edit(
            row,
            "tasks",
            json!({"axis":"tasks","tasks":[work_item("two")],"shared":false}),
        )],
    );
    write(&w, &run, &other);
    rebuild(&w);
    assert_eq!(
        task(&w)["member_work"]["analysis"]["gaps"]["detached_evidence"],
        1
    );
    assert_eq!(
        report(&w, "two")["member_work"]["analysis"]["outputs"],
        json!([])
    );
}

#[test]
fn gemini_requires_a_separate_step_join_and_does_not_reprice_a_conflict() {
    let (w, run) = started("work-gemini");
    ingest(&w, &run, AG);
    close(&w);
    let view = || task(&w)["member_work"].clone();
    assert_eq!(
        view()["analysis"]["by_reported_model"]["unknown"]["tokens"],
        600
    );
    let mut invalid = gemini();
    invalid["response"]["responseId"] = json!("private-unrelated");
    reject(
        evidence(&w, &run, &invalid, None),
        "evidence_response_mismatch",
    );
    invalid = gemini();
    invalid["binding"]["step_index"] = json!(33);
    reject(evidence(&w, &run, &invalid, None), "missing_hosted_member");
    append(&w, &run, &gemini());
    assert_eq!(
        view()["analysis"]["by_reported_model"]["google/gemini-4-neon"]["tokens"],
        600
    );
    let mut conflict = gemini();
    conflict["response"]["modelVersion"] = json!("gemini-2.5-pro");
    append(&w, &run, &conflict);
    rebuild(&w);
    assert_eq!(
        view()["analysis"]["by_reported_model"]["conflicting"]["tokens"],
        600
    );
    assert!(view()["assigned"]["observed_estimated_cost_usd"].is_null());
    let split = success(command(
        &w,
        &[
            "report",
            "breakdown",
            &work_item("one"),
            "--by",
            "reported-model",
        ],
    ));
    assert_eq!(split["by"]["reported_model"]["unattributed_tokens"], 600);
    assert_eq!(split["by"]["reported_model"]["attributed_tokens"], 0);
}

#[test]
fn work_publication_requires_the_reviewers_evidence_on_the_same_baseline() {
    let (w, a, b, first, second) = handoff_pair("work-publication");
    let _remote = baseline(&w);
    write(&w, &a, &proof(&first, "decision", accept(&second)));
    reject_other(
        command(&w, &["publish", "--run", &a, "--via", "push", "--dry-run"]),
        "missing_member_endpoint",
    );
    let args = ["publish", "--via", "push", "--task", &work_item("one")];
    let dry = success(command(&w, &[&args[..], &["--dry-run"]].concat()));
    assert_eq!(dry["member_scope"]["required_runs"], json!([b]));
    reject_other(command(&w, &args), "member_scope_changed");
    let sent = success(command(
        &w,
        &[
            &args[..],
            &[
                "--expect-scope",
                dry["member_scope"]["selection"].as_str().unwrap(),
            ],
        ]
        .concat(),
    ));
    assert_eq!(sent["published"], true);
}

pub(super) fn declared(w: &Workspace, choices: Value) -> Value {
    let cohort = json!({"schema_version":1,"scope":{"dataset":"demo","study":"work","snapshot":"frozen","task_family":"fix","difficulty":"M","clock":"utc","start_ms":1,"end_exclusive_ms":100,"cutoff_ms":4102444800000_i64},
        "groups":[{"id":"A","token_basis":"tokens-v1","acceptance_rule":"suite-v1","permissions":"local-read","strategy":choices}],
        "members":[{"task_id":work_item("one"),"group":"A","entry_ms":1,"outcome":"accepted","outcome_ms":200,"decision_ref":"first","first":"pass","first_at_ms":100,"first_ref":"review"}]});
    fs::write(w.tree.join("plan.json"), cohort.to_string()).unwrap();
    success(command(w, &["report", "compare", "--cohort", "plan.json"]))
}

#[test]
fn r01_handoff_implementation_review_and_repair_conserve_each_axis() {
    let w = Workspace::new("work-r01");
    w.declare(&w.tree);
    let a = start(&w, AG, "implementation");
    let mut launch = ag(&a);
    launch.as_object_mut().unwrap().remove("delegation");
    launch["agent_ref"] = json!("root");
    fs::write(w.tree.join("ag.jsonl"), ANTI.replace("500", "100")).unwrap();
    ingest_child(&w, &a, "root", launch);
    close(&w);
    let b = start(&w, CX, "review");
    fs::write(w.tree.join("cx.json"), cx(&b).to_string()).unwrap();
    configured(&w, true, true);
    let log = fs::read_to_string(w.tree.join("cx.jsonl"))
        .unwrap()
        .replace("\"input_tokens\":300", "\"input_tokens\":500");
    let mut second: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    second["ordinal"] = json!(3);
    second["timestamp_ms"] = json!(1796351971000_i64);
    second["payload"]["response_id"] = json!("private-fix");
    second["payload"]["usage"]["input_tokens"] = json!(300);
    second["payload"].as_object_mut().unwrap().remove("model");
    fs::write(w.tree.join("cx.jsonl"), format!("{log}{second}\n")).unwrap();
    let mut proof_b = cx(&b);
    proof_b["from"] = json!(2);
    proof_b["to"] = json!(3);
    proof_b["requests"] = json!([{"position":2,"response_id":"private-response"},{"position":3,"response_id":"private-fix"}]);
    fs::write(w.tree.join("cx.json"), proof_b.to_string()).unwrap();
    let args = [
        "codex",
        "--runtime",
        CX,
        "--run",
        &b,
        "--year-month",
        MONTH,
        "--file",
        "cx.jsonl",
        "--from-ordinal",
        "2",
        "--to-ordinal",
        "3",
        "--evidence-file",
        "cx.json",
    ];
    let dry = success(command(
        &w,
        &[&["ingest", "inspect"][..], &args, &["--harness", T3]].concat(),
    ));
    success(command(
        &w,
        &[
            &["ingest"][..],
            &args,
            &["--expect-selection", dry["selection"].as_str().unwrap()],
        ]
        .concat(),
    ));
    close(&w);
    let data = rows(&w);
    let member = |n| data.iter().find(|x| x["usage"]["tokens"] == n).unwrap();
    let (implementation, review, repair) = (member(200), member(600), member(400));
    write(
        &w,
        &a,
        &change(
            "impl",
            "bind",
            vec![phase(implementation, "implementation")],
        ),
    );
    write(
        &w,
        &b,
        &change(
            "review",
            "bind",
            vec![phase(review, "review"), phase(repair, "repair")],
        ),
    );
    write(
        &w,
        &a,
        &proof(
            implementation,
            "handoff",
            json!({"kind":"handoff","next":endpoint(review)}),
        ),
    );
    write(&w, &a, &proof(implementation, "decision", accept(review)));
    let breakdown = |axis: &str| {
        success(command(
            &w,
            &["report", "breakdown", &work_item("one"), "--by", axis],
        ))
    };
    let unverified = breakdown("reported-model");
    assert_eq!(unverified["by"]["reported_model"]["attributed_tokens"], 0);
    assert_eq!(
        unverified["by"]["reported_model"]["unattributed_tokens"],
        1200
    );
    let before = task(&w)["member_work"].clone();
    assert_eq!(
        before["analysis"]["by_reported_model"]["unknown"]["tokens"],
        1200
    );
    assert_eq!(before["analysis"]["outputs"][0]["self_checks"], 1);
    assert_eq!(
        before["analysis"]["outputs"][0]["independent_acceptance"],
        "unknown"
    );
    assert!(before["assigned"]["observed_estimated_cost_usd"].is_null());
    assert!(
        before["analysis"]["hypothetical_configured"]["observed_estimated_cost_usd"]
            .as_f64()
            .unwrap()
            > 0.
    );
    append(&w, &a, &gemini());
    append(&w, &b, &model("gpt-6.2-astra"));
    rebuild(&w);
    let current = task(&w)["member_work"].clone();
    assert_eq!(current["assigned"]["tokens"], 1200);
    let analysis = &current["analysis"];
    assert_eq!(analysis["mixed_runtime"], true);
    assert_eq!(analysis["by_verified_harness"][T3]["tokens"], 1200);
    assert_eq!(current["by_runtime"][AG]["tokens"], 200);
    assert_eq!(current["by_runtime"][CX]["tokens"], 1000);
    let reported = &analysis["by_reported_model"];
    assert_eq!(reported["google/gemini-4-neon"]["tokens"], 200);
    assert_eq!(reported["openai/gpt-6.2-astra"]["tokens"], 600);
    assert_eq!(reported["unknown"]["tokens"], 400);
    let verified = breakdown("reported-model");
    let by = &verified["by"]["reported_model"];
    assert_eq!(by["attributed_tokens"], 800);
    assert_eq!(by["unattributed_tokens"], 400);
    for model in ["google/gemini-4-neon", "openai/gpt-6.2-astra"] {
        let group = by["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["key"] == model)
            .unwrap();
        assert_eq!(group["tokens"], reported[model]["tokens"]);
    }
    assert_eq!(*by, breakdown("all")["by"]["reported_model"]);
    let stages = &analysis["by_agent"][format!("{b}:root")]["by_phase"];
    assert_eq!(stages["review"]["tokens"], 600);
    assert_eq!(stages["repair"]["tokens"], 400);
    let cmp = declared(
        &w,
        json!([
            {"role":"implementation","harness":T3,"runtime_id":AG,"model":"google/gemini-4-neon","model_layer":"provider_reported"},
            {"role":"review","runtime_id":CX,"model":"openai/gpt-6.2-astra","model_layer":"requested"},
            {"role":"repair","runtime_id":CX,"model":"openai/gpt-6.2-astra","model_layer":"configured"}
        ]),
    );
    let group = &cmp["groups"][0];
    let dims = &group["member_work"]["plan_assessment"]["dimensions"];
    assert_eq!(
        dims["strategy"]["groups"]["matches"]["tokens"], 1200,
        "{dims}"
    );
    assert_eq!(dims["runtime"]["coverage"], 1.);
    assert_eq!(dims["provider_reported"]["known"], 2);
    assert_eq!(
        dims["provider_reported"]["groups"]["unknown"]["tokens"],
        400
    );
    assert_eq!(group["per_accepted"]["numerator"], 1200);
    assert_eq!(group["first_passed"], 1);
    assert_eq!(group["member_work"]["analysis"], *analysis);
    let old = rows(&w)
        .into_iter()
        .find(|x| x["usage"]["tokens"] == 600)
        .unwrap();
    write(
        &w,
        &b,
        &change(
            "withdraw-phase",
            "withdraw",
            vec![edit(&old, "phase", json!({"axis":"phase","phase":null}))],
        ),
    );
    let revised = task(&w)["member_work"].clone();
    assert_eq!(revised["by_phase"]["unknown"]["tokens"], 600);
    assert_eq!(revised["analysis"]["by_reported_model"], *reported);
    assert_eq!(revised["by_runtime"], current["by_runtime"]);
    assert_eq!(revised["assigned"], current["assigned"]);
}

#[test]
fn independent_model_layers_do_not_use_a_configured_choice_as_a_report() {
    let (w, r) = started("work-layers");
    configured(&w, false, true);
    ingest_configured(&w, &r);
    close(&w);
    let compare = || {
        declared(
            &w,
            json!([{"role":"implementation","runtime_id":CX,"model":"openai/gpt-5.5","model_layer":"provider_reported"}]),
        )
    };
    let first = compare();
    let group = &first["groups"][0];
    assert!(
        group["warnings"]
            .as_array()
            .unwrap()
            .contains(&json!("plan_deviation"))
    );
    let dim = &group["member_work"]["plan_assessment"]["dimensions"];
    assert_eq!(dim["configured"]["groups"]["deviates"]["tokens"], 400);
    assert_eq!(dim["requested"]["groups"]["unknown"]["tokens"], 400);
    assert_eq!(dim["provider_reported"]["coverage"], 0.);
    assert_eq!(dim["strategy"]["groups"]["unknown"]["requests"], 1);
    assert!(group.get("per_accepted_cost").is_none_or(Value::is_null));
    append(&w, &r, &model("gpt-6.2-astra"));
    let known = compare();
    assert_eq!(
        known["groups"][0]["member_work"]["plan_assessment"]["dimensions"]["provider_reported"]["groups"]
            ["deviates"]["tokens"],
        400
    );
    append(&w, &r, &model("gpt-6.2-sol"));
    let disputed = compare();
    assert_eq!(
        disputed["groups"][0]["member_work"]["plan_assessment"]["dimensions"]["provider_reported"]
            ["groups"]["conflicting"]["tokens"],
        400
    );
    assert!(disputed["groups"][0]["per_accepted_cost"].is_null());
}

#[test]
fn mixed_bases_keep_usd_and_a_missing_item_prevents_exact_member_rates() {
    let (w, r) = started("work-mixed-bases");
    configured(&w, true, true);
    ingest_configured(&w, &r);
    close(&w);
    append(&w, &r, &model("gpt-6.2-astra"));
    let single = declared(&w, json!([{"role":"implementation","runtime_id":CX}]));
    let rate = &single["all"]["per_accepted_cost"];
    assert!(
        rate["numerator_usd"].as_f64().is_some_and(|u| u > 0.),
        "{rate}"
    );
    let path = w.tree.join("plan.json");
    let mut plan: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    let mut other = plan["members"][0].clone();
    other["task_id"] = json!(work_item("two"));
    plan["members"].as_array_mut().unwrap().push(other);
    let compare = |plan: &Value| {
        fs::write(&path, plan.to_string()).unwrap();
        success(command(&w, &["report", "compare", "--cohort", "plan.json"]))["all"].clone()
    };
    let incomplete = compare(&plan);
    assert_eq!(
        incomplete["per_accepted"],
        json!({"numerator":400,"denominator":2,"lower_bound":true})
    );
    assert_eq!(incomplete["per_accepted_cost"]["lower_bound"], true);
    let second = plan["groups"][0].clone();
    plan["groups"].as_array_mut().unwrap().push(second);
    plan["groups"][1]["id"] = json!("B");
    plan["groups"][1]["token_basis"] = json!("other");
    plan["members"][1]["group"] = json!("B");
    let mixed = compare(&plan);
    assert!(mixed["per_accepted"].is_null());
    assert_eq!(mixed["per_accepted_cost"], incomplete["per_accepted_cost"]);
    let work = &mixed["member_work"];
    assert!(work["assigned"]["tokens"].is_null());
    assert!(work["assigned"]["observed_tokens"].is_null());
    assert_eq!(work["by_runtime"][CX]["requests"], 1);
    assert!(work["by_runtime"][CX]["tokens"].is_null());
}

#[test]
fn one_request_cannot_combine_the_engines_and_models_of_alternative_assignments() {
    let (w, r) = started("work-alternatives");
    configured(&w, true, true);
    ingest_configured(&w, &r);
    close(&w);
    let row = &rows(&w)[0];
    write(
        &w,
        &r,
        &change("impl", "bind", vec![phase(row, "implementation")]),
    );
    let cmp = declared(
        &w,
        json!([
            {"role":"implementation","runtime_id":CX,"model":"openai/gpt-5.5","model_layer":"requested"},
            {"role":"implementation","runtime_id":AG,"model":"openai/gpt-6.2-astra","model_layer":"requested"}
        ]),
    );
    let d = &cmp["groups"][0]["member_work"]["plan_assessment"]["dimensions"];
    assert_eq!(d["runtime"]["groups"]["matches"]["requests"], 1);
    assert_eq!(d["requested"]["groups"]["matches"]["requests"], 1);
    assert_eq!(d["strategy"]["deviations"], 1);
    let other = declared(&w, json!([{"role":"review","runtime_id":CX}]));
    let d = &other["groups"][0]["member_work"]["plan_assessment"]["dimensions"];
    assert_eq!(d["role"]["deviations"], 1);
    assert_eq!(d["runtime"]["known"], 1);
    assert_eq!(d["runtime"]["deviations"], 0);
    let path = w.tree.join("plan.json");
    let mut plan: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    plan["groups"][0]["strategy"][0]["runtime_id"] = json!("other/unregistered");
    fs::write(&path, plan.to_string()).unwrap();
    reject_other(
        command(&w, &["report", "compare", "--cohort", "plan.json"]),
        "invalid_cohort",
    );
}

#[test]
fn self_verification_and_unconfirmed_independence_do_not_supply_an_independent_pass() {
    let (w, a, b, first, review) = handoff_pair("work-review");
    write(
        &w,
        &a,
        &change("self-check", "bind", vec![phase(&first, "verification")]),
    );
    write(
        &w,
        &b,
        &change("review-other", "bind", vec![phase(&review, "review")]),
    );
    write(&w, &a, &proof(&first, "self", accept(&first)));
    let mut claim = accept(&review);
    claim.as_object_mut().unwrap().remove("independent");
    write(&w, &a, &proof(&first, "unattested", claim));
    let view = || task(&w)["member_work"]["analysis"]["outputs"][0].clone();
    assert_eq!(view()["self_checks"], 1);
    assert_eq!(view()["independent_acceptance"], "unknown");
    let doctor = || success(command(&w, &["report", "doctor"]))["member_gaps"]["results"].clone();
    assert_eq!(doctor()["missing_independent_review"], 1);
    write(&w, &a, &proof(&first, "review", accept(&review)));
    assert_eq!(view()["independent_acceptance"], "pass");
    assert_eq!(doctor()["missing_independent_review"], 0);
    let mut no = accept(&review);
    no["independent"] = json!(false);
    write(&w, &a, &proof(&first, "disputed", no));
    rebuild(&w);
    assert_eq!(view()["independent_acceptance"], "conflicting");
    assert_eq!(doctor()["conflicting_outputs"], 1);
    assert_eq!(view()["acceptance"], "pass");
}

#[test]
fn a_verdict_reached_before_the_reviewers_repair_stays_independent_and_a_recheck_does_not() {
    let (w, a, b) = start_review("work-recheck");
    fs::write(w.tree.join("cx.json"), cx(&b).to_string()).unwrap();
    configured(&w, true, true);
    // The review states 1796351970000. The last record states no time.
    let mut log = fs::read_to_string(w.tree.join("cx.jsonl")).unwrap();
    let first: Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
    let mut requests = vec![json!({"position":2,"response_id":"private-response"})];
    for (ordinal, response, input, at) in [
        (3, "private-fix", 200, Some(1796351971000_i64)),
        (4, "private-verify", 150, Some(1796351972000_i64)),
        (5, "private-untimed", 50, None),
    ] {
        let mut record = first.clone();
        record["ordinal"] = json!(ordinal);
        if let Some(ms) = at {
            record["timestamp_ms"] = json!(ms);
        } else {
            record.as_object_mut().unwrap().remove("timestamp_ms");
        }
        record["payload"]["response_id"] = json!(response);
        record["payload"]["usage"]["input_tokens"] = json!(input);
        log.push_str(&format!("{record}\n"));
        requests.push(json!({"position":ordinal,"response_id":response}));
    }
    fs::write(w.tree.join("cx.jsonl"), log).unwrap();
    let mut proof_b = cx(&b);
    proof_b["from"] = json!(2);
    proof_b["to"] = json!(5);
    proof_b["requests"] = json!(requests);
    fs::write(w.tree.join("cx.json"), proof_b.to_string()).unwrap();
    let args = [
        "codex",
        "--runtime",
        CX,
        "--run",
        &b,
        "--year-month",
        MONTH,
        "--file",
        "cx.jsonl",
        "--from-ordinal",
        "2",
        "--to-ordinal",
        "5",
        "--evidence-file",
        "cx.json",
    ];
    let dry = success(command(
        &w,
        &[&["ingest", "inspect"][..], &args, &["--harness", T3]].concat(),
    ));
    success(command(
        &w,
        &[
            &["ingest"][..],
            &args,
            &["--expect-selection", dry["selection"].as_str().unwrap()],
        ]
        .concat(),
    ));
    close(&w);
    let data = rows(&w);
    let member = |n| data.iter().find(|x| x["usage"]["tokens"] == n).unwrap();
    let (patch, review, fix) = (member(200), member(400), member(300));
    let (verify, untimed) = (member(250), member(150));
    write(
        &w,
        &b,
        &change(
            "phases",
            "bind",
            vec![
                phase(review, "review"),
                phase(fix, "repair"),
                phase(verify, "verification"),
            ],
        ),
    );
    let verdict = |label: &str, reviewer: &Value, decision: &str, at: i64| {
        let mut claim = proof(patch, label, accept(reviewer));
        claim["claim"]["verdict"] = json!(decision);
        claim["occurred_at_ms"] = json!(at);
        claim
    };
    let view = || task(&w)["member_work"]["analysis"]["outputs"][0].clone();
    // One millisecond before the reviewer's first repair record.
    write(&w, &a, &verdict("first", review, "changes", 1796351970999));
    let early = view();
    assert_eq!(early["independent_acceptance"], "changes");
    assert_eq!(early["self_checks"], 0);
    assert_eq!(early["reviewers"], json!([format!("{b}:root")]));
    // A tie with that record cannot prove that the verdict came first.
    let mut self_check = verdict("tie", review, "pass", 1796351971000);
    self_check["claim"]["independent"] = json!(false);
    write(&w, &a, &self_check);
    assert_eq!(view()["self_checks"], 1);
    // The cited record follows the repair, whatever time the claim states.
    write(&w, &a, &verdict("recheck", verify, "pass", 1796351970999));
    let rechecked = view();
    assert_eq!(rechecked["self_checks"], 2);
    assert_eq!(rechecked["acceptance"], "conflicting");
    assert_eq!(rechecked["independent_acceptance"], "changes");
    // A repair record without a native time may precede the first verdict.
    write(
        &w,
        &b,
        &change("late-phase", "bind", vec![phase(untimed, "repair")]),
    );
    rebuild(&w);
    let unordered = view();
    assert_eq!(unordered["independent_acceptance"], "unknown");
    assert_eq!(unordered["self_checks"], 2);
    let gaps = success(command(&w, &["report", "doctor"]))["member_gaps"]["results"].clone();
    assert_eq!(gaps["missing_independent_review"], 1);
}

#[test]
fn both_languages_report_delivery_handoff_and_plan_coverage() {
    let (w, a, _b, first, review) = handoff_pair("work-languages");
    write(
        &w,
        &a,
        &proof(
            &first,
            "output",
            json!({"kind":"delivery","status":"not_delivered"}),
        ),
    );
    write(
        &w,
        &a,
        &proof(
            &first,
            "handoff",
            json!({"kind":"handoff","next":endpoint(&review)}),
        ),
    );
    declared(&w, json!([{"role":"implementation","runtime_id":AG}]));
    for (lang, labels) in [
        (
            "en",
            ["not delivered", "Handoff", "Independent", "Plan evidence"],
        ),
        ("zh-CN", ["未交付", "交接", "独立验收", "计划核对"]),
    ] {
        let out = std::process::Command::new(super::super::super::art_bin())
            .current_dir(&w.tree)
            .env("ART_CONFIG", w.root.join("config.json"))
            .args(["--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .args([
                "--lang",
                lang,
                "report",
                "breakdown",
                &work_item("one"),
                "--by",
                "reported-model",
                "--pretty",
            ])
            .output()
            .unwrap();
        let label = if lang == "en" {
            "PROVIDER-REPORTED MODEL"
        } else {
            "提供方实报模型"
        };
        assert!(
            out.status.success() && String::from_utf8_lossy(&out.stdout).contains(label),
            "{out:?}"
        );
        let output = std::process::Command::new(super::super::super::art_bin())
            .current_dir(&w.tree)
            .env("ART_CONFIG", w.root.join("config.json"))
            .args(["--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .args([
                "--lang",
                lang,
                "report",
                "compare",
                "--cohort",
                "plan.json",
                "--pretty",
            ])
            .output()
            .unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success() && labels.iter().all(|s| text.contains(s)),
            "{text}"
        );
        assert!(
            !text.contains("private-") && !text.contains("0/0"),
            "{text}"
        );
    }
}

#[test]
fn a17_timed_out_and_unadopted_work_is_never_removed_from_the_total() {
    let (w, p) = started("work-timeout");
    fs::write(w.tree.join("cx.jsonl"), CODEX.replace("300", "100")).unwrap();
    fs::write(
        w.tree.join("ag.jsonl"),
        ANTI.replace("500", "700").replace("DONE", "TIMEOUT"),
    )
    .unwrap();
    let mut launch = ag(&p);
    launch["schema_version"] = json!(2);
    fs::write(w.tree.join("ag.json"), launch.to_string()).unwrap();
    ingest(&w, &p, CX);
    ingest(&w, &p, AG);
    close(&w);
    let child = rows(&w).into_iter().find(|r| r["runtime"] == AG).unwrap();
    write(
        &w,
        &p,
        &proof(
            &child,
            "timeout",
            json!({"kind":"delivery","status":"not_delivered"}),
        ),
    );
    rebuild(&w);
    let report = task(&w);
    let work = &report["member_work"];
    assert_eq!(work["assigned"]["tokens"], 1000);
    let analysis = &work["analysis"];
    assert_eq!(
        analysis["by_agent"][format!("{p}:child-1")]["requests"]["timed_out"]["tokens"],
        800
    );
    assert_eq!(analysis["outputs"][0]["delivery"], "not_delivered");
    for key in ["adoption", "acceptance", "independent_acceptance"] {
        assert_eq!(analysis["outputs"][0][key], "unknown");
    }
}

#[test]
fn a_late_repair_time_invalidates_the_original_acceptance_preview() {
    let (w, a, b, patch, review) = handoff_pair("late-evidence");
    let mut tool = super::outcomes::tool("private-fix", "first", None, None);
    tool["tool"]["response_id"] = json!("private-response");
    tool["tool"]["result"] = json!({"status":"success"});
    let record = |e: &Value| {
        let dry = success(evidence(&w, &b, e, None));
        success(evidence(&w, &b, e, dry["selection"].as_str()));
    };
    record(&tool);
    let fix = rows(&w).into_iter().find(|m| m["is_tool"] == true).unwrap();
    write(
        &w,
        &b,
        &change(
            "phases",
            "bind",
            vec![phase(&review, "review"), phase(&fix, "repair")],
        ),
    );
    let mut claim = proof(&patch, "verdict", accept(&review));
    claim["occurred_at_ms"] = json!(1796351970500_i64);
    let old = success(evidence(&w, &a, &claim, None));
    tool["tool"]["result"] = json!({"status":"success","started_at_ms":1796351971000_i64,"ended_at_ms":1796351971100_i64});
    record(&tool);
    let current = success(evidence(&w, &a, &claim, None));
    assert_ne!(old["selection"], current["selection"]);
    reject(
        evidence(&w, &a, &claim, old["selection"].as_str()),
        "stale_selection",
    );
    write(&w, &a, &claim);
    rebuild(&w);
    assert_eq!(
        task(&w)["member_work"]["analysis"]["outputs"][0]["independent_acceptance"],
        "pass"
    );
}

#[test]
fn a_repair_link_precludes_independent_review_even_without_allocatable_usage() {
    for (partial, shared, requests, pooled) in [
        (false, false, false, false),
        (true, false, false, false),
        (false, true, false, false),
        (false, true, true, false),
        (false, false, true, false),
        (false, true, true, true),
    ] {
        let log = if partial {
            CODEX.replace(r#","output_tokens":100"#, "")
        } else {
            CODEX.to_string()
        };
        let (w, a, b, patch, reviewer) = if requests {
            delegated_pair(shared, false, pooled)
        } else {
            pair_with_links("repair-identity", &log, shared)
        };
        let dir = w.data.join("data/v1/repos/demo/prs/0000-0999");
        fs::create_dir_all(&dir).unwrap();
        let pr = json!({"schema_version":1,"repo":"demo","pr_number":7,"task_id":work_item("one"),
            "merged":true,"review_rework_rounds":1,"first_review_passed":false,"commit_mappings":[]});
        fs::write(dir.join("pr-7.json"), pr.to_string()).unwrap();
        write(
            &w,
            &b,
            &change("phase", "bind", vec![phase(&reviewer, "review")]),
        );
        let scope = if requests {
            let candidates = success(command(
                &w,
                &["report", "links", &work_item("one"), "--run", &b],
            ));
            // Select the earlier repair, never the 400-token reviewer.
            let reference = candidates["candidates"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["tokens"] == 300)
                .unwrap()["reference"]
                .as_str()
                .unwrap();
            json!({"kind":"requests","refs":[reference]})
        } else {
            json!({"kind":"run"})
        };
        let links = json!({"schema_version":1,"repo":"demo","task_id":work_item("one"),"links":[
            {"id":"101","run":b,"kind":"repair","scope":scope,
             "source":{"kind":"github_review","pr":7,"round":1,"id":"7001"}}]});
        fs::write(w.tree.join("links.json"), links.to_string()).unwrap();
        success(command(&w, &["sync", "links", "--file", "links.json"]));
        write(&w, &a, &proof(&patch, "review", accept(&reviewer)));
        rebuild(&w);
        let r = task(&w);
        let row = &r["member_work"]["analysis"]["outputs"][0];
        assert_eq!(row["independent_acceptance"], "unknown", "{scope} {row}");
        assert_eq!(row["self_checks"], 1, "{scope} {row}");
        if requests {
            assert_eq!(
                r["member_work"]["assigned"]["tokens"],
                if pooled { 600 } else { 900 }
            );
            if pooled {
                assert_eq!(r["member_work"]["pooled"]["tokens"], 300);
                let repair = rows(&w)
                    .into_iter()
                    .find(|m| m["storing_run"] == b && m["record_id"] != reviewer["record_id"])
                    .unwrap();
                write(
                    &w,
                    &b,
                    &change(
                        "away",
                        "correct",
                        vec![edit(
                            &repair,
                            "tasks",
                            json!({"axis":"tasks","tasks":[work_item("two")],"shared":false}),
                        )],
                    ),
                );
                rebuild(&w);
                let restored = task(&w);
                let verdict = &restored["member_work"]["analysis"]["outputs"][0];
                assert_eq!(verdict["self_checks"], 0);
                assert_eq!(verdict["independent_acceptance"], "pass");
            }
            assert_eq!(
                r["member_work"]["analysis"]["unallocated_links"],
                usize::from(shared)
            );
            let link = success(command(&w, &["report", "links", &work_item("one")]));
            assert_eq!(link["links"][0]["status"], "active");
        }
    }
}

#[derive(Clone, Copy)]
enum Reviewer {
    Native,
    Delegated,
    Root,
}

fn native_review_records(w: &Workspace, parent: &str, times: &[i64]) -> Value {
    review_records(w, parent, times, Reviewer::Native)
}

fn review_records(w: &Workspace, parent: &str, times: &[i64], actor: Reviewer) -> Value {
    let thread = match actor {
        Reviewer::Native => "private-native",
        _ => SESSION,
    };
    let mut meta: Value = serde_json::from_str(CODEX.lines().next().unwrap()).unwrap();
    meta["payload"]["id"] = json!(thread);
    let mut launch = cx(parent);
    let transfer = json!({"parent_thread_id":SESSION,"child_thread_id":thread,"delegation_id":"private-delegate"});
    match actor {
        Reviewer::Native => {
            meta["payload"]["parent_thread_id"] = json!(SESSION);
            launch["native_delegation"] = transfer.clone();
            launch["thread_id"] = json!(thread);
            launch["agent_ref"] = json!("child-1");
        }
        Reviewer::Delegated => {
            let child = ag(parent);
            for field in ["agent_ref", "host_thread_id", "delegation"] {
                launch[field] = child[field].clone();
            }
        }
        Reviewer::Root => {}
    }
    let mut log = format!("{meta}\n");
    launch["to"] = json!(times.len());
    let mut requests = Vec::new();
    for (i, time) in times.iter().enumerate() {
        let position = i + 1;
        let response = format!("private-response-{position}");
        let mut row: Value = serde_json::from_str(CODEX.lines().nth(1).unwrap()).unwrap();
        row["ordinal"] = json!(position);
        row["timestamp_ms"] = json!(time);
        row["payload"]["thread_id"] = json!(thread);
        row["payload"]["response_id"] = json!(response);
        log.push_str(&format!("{row}\n"));
        requests.push(json!({"position":position,"response_id":response}));
    }
    launch["requests"] = json!(requests);
    fs::write(w.tree.join("cx.json"), launch.to_string()).unwrap();
    fs::write(w.tree.join("cx.jsonl"), log).unwrap();
    let end = times.len().to_string();
    let child = (!matches!(actor, Reviewer::Root)).then_some("child-1");
    let take = |sel| super::super::collect_range(w, parent, CX, sel, child, &end);
    let dry = success(take(None));
    success(take(dry["selection"].as_str()));
    close(w);
    transfer
}

#[test]
fn a_native_child_keeps_its_identity_across_partial_and_split_registration() {
    let (w, parent) = started("native-review-alias");
    let transfer = native_review_records(&w, &parent, &[1_796_351_970_000, 1_796_351_971_000]);
    let mut records = rows(&w);
    records.sort_by_key(|m| m["record_id"].to_string());
    write(
        &w,
        &parent,
        &change(
            "phases",
            "bind",
            vec![
                phase(&records[0], "implementation"),
                phase(&records[1], "review"),
            ],
        ),
    );
    write(
        &w,
        &parent,
        &proof(&records[0], "review", accept(&records[1])),
    );
    for (n, record) in records.iter().enumerate() {
        let child = super::members::register_for(&w, &parent, CX);
        let mut correction = change(
            &format!("split-{n}"),
            "correct",
            vec![edit(
                record,
                "agent",
                json!({"axis":"agent","agent":format!("{child}:root")}),
            )],
        );
        correction["delegation"] = transfer.clone();
        correction["delegation"]["target_run"] = json!(child);
        correction["delegation"]["native_codex"] = json!(true);
        correction["delegation"]["first"] = json!(1);
        correction["delegation"]["last"] = json!(2);
        write(&w, &parent, &correction);
        rebuild(&w);
        let result = task(&w);
        let verdict = &result["member_work"]["analysis"]["outputs"][0];
        assert_eq!(verdict["independent_acceptance"], "unknown", "{verdict}");
        assert_eq!(verdict["self_checks"], 1);
    }
}

#[test]
fn withdrawing_a_repair_label_preserves_native_identity_and_verdict_order() {
    check_repair_withdrawal(Reviewer::Native);
}

#[test]
fn withdrawing_a_repair_label_preserves_host_identity_and_verdict_order() {
    check_repair_withdrawal(Reviewer::Delegated);
    check_repair_withdrawal(Reviewer::Root);
}

fn check_repair_withdrawal(actor: Reviewer) {
    const REPAIR: i64 = 1_796_351_971_000;
    let (w, a, b) = start_review("native-withdrawal");
    review_records(&w, &b, &[REPAIR - 1000, REPAIR, REPAIR + 1000], actor);
    let mut data = rows(&w);
    let patch = data.remove(data.iter().position(|m| m["storing_run"] == a).unwrap());
    data.sort_by_key(|m| m["record_id"].to_string());
    let [early, repair, later] = data.as_slice() else {
        panic!("expected three native requests")
    };
    write(
        &w,
        &b,
        &change(
            "roles",
            "bind",
            vec![
                phase(early, "review"),
                phase(repair, "repair"),
                phase(later, "verification"),
            ],
        ),
    );
    let verdict = |label: &str, reviewer: &Value, at: i64, decision: &str| {
        let mut claim = proof(&patch, label, accept(reviewer));
        claim["claim"]["verdict"] = json!(decision);
        claim["occurred_at_ms"] = json!(at);
        write(&w, &a, &claim);
    };
    let check = |decision: &str, count: usize| {
        let report = task(&w);
        let output = &report["member_work"]["analysis"]["outputs"][0];
        assert_eq!(output["independent_acceptance"], decision, "{output}");
        assert_eq!(output["self_checks"], count, "{output}");
    };
    verdict("after", later, REPAIR + 1000, "pass");
    check("unknown", 1);
    let withdraw = |id: &str, owner: &str, row: &Value| {
        write(
            &w,
            owner,
            &change(
                id,
                "withdraw",
                vec![edit(row, "agent", json!({"axis":"agent","agent":null}))],
            ),
        );
    };
    if matches!(actor, Reviewer::Delegated) {
        let child = super::members::register_for(&w, &b, CX);
        let mut correction = super::members::transfer(repair, &child, "register");
        correction["delegation"]["first"] = json!(2);
        correction["delegation"]["last"] = json!(2);
        write(&w, &b, &correction);
        rebuild(&w);
        check("unknown", 1);
    }
    let active = rows(&w)
        .into_iter()
        .find(|m| m["record_id"] == repair["record_id"])
        .unwrap();
    withdraw("repair-label", &b, &active);
    check("unknown", 1);
    rebuild(&w);
    let current = rows(&w)
        .into_iter()
        .find(|m| m["record_id"] == repair["record_id"])
        .unwrap();
    assert_eq!(
        current["agent"]["value"],
        json!({"axis":"agent","agent":null})
    );
    assert_eq!(current["phase"]["value"]["phase"], "repair");
    check("unknown", 1);

    // A tie is a self-check. A genuine earlier review remains independent.
    verdict("tie", early, REPAIR, "pass");
    check("unknown", 2);
    verdict("before", early, REPAIR - 1, "changes");
    rebuild(&w);
    check("changes", 2);
    withdraw("reviewer-label", &b, early);
    rebuild(&w);
    check("unknown", 2);
}

#[test]
fn withdrawing_the_output_agent_withholds_independent_acceptance() {
    let (w, a, b, patch, review) = handoff_pair("output-withdrawal");
    write(
        &w,
        &b,
        &change("role", "bind", vec![phase(&review, "review")]),
    );
    write(&w, &a, &proof(&patch, "before", accept(&review)));
    let view = || task(&w)["member_work"]["analysis"]["outputs"][0].clone();
    assert_eq!(view()["independent_acceptance"], "pass");
    write(
        &w,
        &a,
        &change(
            "output-label",
            "withdraw",
            vec![edit(&patch, "agent", json!({"axis":"agent","agent":null}))],
        ),
    );
    rebuild(&w);
    let output = view();
    assert_eq!(output["acceptance"], "pass");
    assert_eq!(output["independent_acceptance"], "unknown");
    assert_eq!(output["self_checks"], 0);
}

#[test]
fn moving_the_last_output_member_keeps_detached_evidence_in_every_report() {
    let (w, a, b, patch, reviewer) = handoff_pair("moved-output");
    write(
        &w,
        &b,
        &change("role", "bind", vec![phase(&reviewer, "review")]),
    );
    write(&w, &a, &proof(&patch, "approval", accept(&reviewer)));
    assert_eq!(
        task(&w)["member_work"]["analysis"]["outputs"][0]["independent_acceptance"],
        "pass"
    );
    let move_patch = edit(
        &patch,
        "tasks",
        json!({"axis":"tasks","tasks":[work_item("two")],"shared":false}),
    );
    write(&w, &a, &change("move-patch", "correct", vec![move_patch]));
    rebuild(&w);
    let check = |r: &Value| {
        let work = &r["member_work"];
        assert_eq!(work["assigned"]["tokens"], 400);
        let analysis = &work["analysis"];
        assert_eq!(analysis["gaps"]["detached_evidence"], 1, "{analysis}");
        assert_eq!(analysis["outputs"], json!([]));
    };
    check(&report(&w, "one"));
    check(&task(&w));
    for axis in ["agent", "runtime"] {
        let breakdown = success(command(
            &w,
            &["report", "breakdown", &work_item("one"), "--by", axis],
        ));
        check(&breakdown);
    }
    let doctor = success(command(&w, &["report", "doctor"]));
    assert_eq!(doctor["member_gaps"]["results"]["detached_evidence"], 1);
    let compare = declared(&w, json!([{"role":"review","runtime_id":CX}]));
    check(&compare["all"]);
    check(&compare["groups"][0]);
    assert_eq!(report(&w, "two")["member_work"]["assigned"]["tokens"], 200);
}

#[test]
fn a_delegated_planner_still_owns_its_repair_after_partial_registration_and_withdrawal() {
    let (w, a, b, patch, reviewer) = delegated_pair(false, false, false);
    let repair = || {
        rows(&w)
            .into_iter()
            .find(|m| m["storing_run"] == b && m["record_id"] != reviewer["record_id"])
            .unwrap()
    };
    write(
        &w,
        &b,
        &change(
            "roles",
            "bind",
            vec![phase(&repair(), "repair"), phase(&reviewer, "verification")],
        ),
    );
    write(&w, &a, &proof(&patch, "review", accept(&reviewer)));
    let check = || {
        rebuild(&w);
        let result = task(&w);
        let verdict = &result["member_work"]["analysis"]["outputs"][0];
        assert_eq!(verdict["independent_acceptance"], "unknown", "{verdict}");
        assert_eq!(verdict["self_checks"], 1);
        assert_eq!(result["member_work"]["assigned"]["tokens"], 900);
    };
    check();
    let child = super::members::register_for(&w, &b, AG);
    write(
        &w,
        &b,
        &super::members::transfer(&repair(), &child, "register"),
    );
    check();
    write(
        &w,
        &b,
        &change(
            "withdraw-label",
            "withdraw",
            vec![edit(
                &repair(),
                "agent",
                json!({"axis":"agent","agent":null}),
            )],
        ),
    );
    check();
}

#[test]
fn a_later_delegation_proves_the_executor_after_withdrawal_or_split_registration() {
    for split in [false, true] {
        let (w, a, b, patch, reviewer) = delegated_pair(false, true, false);
        let member = |review: bool| {
            rows(&w)
                .into_iter()
                .find(|m| {
                    m["storing_run"] == b && (m["record_id"] == reviewer["record_id"]) == review
                })
                .unwrap()
        };
        let child = super::members::register_for(&w, &b, AG);
        let other = if split {
            super::members::register_for(&w, &b, AG)
        } else {
            child.clone()
        };
        write(
            &w,
            &b,
            &super::members::transfer(&member(false), &child, "register-repair"),
        );
        let mut second = super::members::transfer(&member(true), &other, "register-review");
        second["delegation"]["first"] = json!(4);
        second["delegation"]["last"] = json!(4);
        write(&w, &b, &second);
        write(
            &w,
            &b,
            &change(
                "roles",
                "bind",
                vec![
                    phase(&member(false), "repair"),
                    phase(&member(true), "verification"),
                ],
            ),
        );
        write(&w, &a, &proof(&patch, "review", accept(&member(true))));
        if !split {
            write(
                &w,
                &b,
                &change(
                    "withdraw-label",
                    "withdraw",
                    vec![edit(
                        &member(false),
                        "agent",
                        json!({"axis":"agent","agent":null}),
                    )],
                ),
            );
        }
        rebuild(&w);
        let result = task(&w);
        let verdict = &result["member_work"]["analysis"]["outputs"][0];
        assert_eq!(verdict["independent_acceptance"], "unknown", "{verdict}");
        assert_eq!(verdict["self_checks"], 1);
        assert_eq!(result["member_work"]["assigned"]["tokens"], 900);
    }
}

#[test]
fn registration_publication_checks_the_predecessor_even_before_work_is_attributed() {
    let (w, a) = started("transfer-publish");
    let _remote = baseline(&w);
    let proof = json!({"schema_version":1,"evidence_id":"a-b","dataset":"demo","task_id":work_item("one"),
        "source":{"session_id":"private-a","run_id":a,"year_month":MONTH,"released":true},
        "target":{"session_id":"private-b","role":"review","harness_id":T3,"harness_version":"unknown"}});
    fs::write(w.tree.join("release.json"), proof.to_string()).unwrap();
    let mut args = vec!["handoff", "--evidence-file", "release.json"];
    let dry = success(w.run(&w.tree, &args));
    args.extend(["--expect-selection", dry["selection"].as_str().unwrap()]);
    let b = success(w.run(&w.tree, &args));
    close(&w);
    success(w.run(
        &w.tree,
        &[
            "end",
            "--run",
            &a,
            "--year-month",
            MONTH,
            "--status",
            "succeeded",
        ],
    ));
    reject_other(
        command(
            &w,
            &[
                "publish",
                "--run",
                b["run_id"].as_str().unwrap(),
                "--via",
                "push",
                "--dry-run",
            ],
        ),
        "missing_member_endpoint",
    );
    let view = success(command(
        &w,
        &[
            "publish",
            "--via",
            "push",
            "--task",
            &work_item("one"),
            "--dry-run",
        ],
    ));
    assert_eq!(view["member_scope"]["required_runs"], json!([a]));
}
