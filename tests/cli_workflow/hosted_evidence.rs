//! Private upstream references are synthetic. Only opaque joins leave the reader.
use super::{
    AG, CODEX, CX, MONTH, ROOT, SESSION, Workspace, collect, command, preview, reject,
    reject_other, started, success, work_item,
};
use serde_json::{Value, json};
use std::{fs, process::Output};

#[path = "hosted_codex_tools.rs"]
mod codex_tools;
#[path = "hosted_history.rs"]
mod history;
#[path = "hosted_members.rs"]
pub(super) mod members;
#[path = "hosted_outcomes.rs"]
mod outcomes;
#[path = "hosted_revisions.rs"]
mod revisions;
#[path = "hosted_turn.rs"]
mod turn;
#[path = "hosted_work.rs"]
mod work;

pub(super) fn evidence(
    w: &Workspace,
    run: &str,
    observation: &Value,
    selection: Option<&str>,
) -> Output {
    let document = json!({"schema_version":1,"run_id":run,"observation":observation});
    fs::write(w.tree.join("proof.json"), document.to_string()).unwrap();
    let mut args = vec![
        "ingest",
        "evidence",
        "--run",
        run,
        "--year-month",
        MONTH,
        "--evidence-file",
        "proof.json",
    ];
    if let Some(token) = selection {
        args.extend(["--expect-selection", token]);
    }
    command(w, &args)
}

pub(super) fn append(w: &Workspace, run: &str, observation: &Value) {
    let path = w.runs().join(format!("{run}.jsonl"));
    let before = fs::read(&path).unwrap();
    let dry = success(evidence(w, run, observation, None));
    assert_eq!(dry["dry_run"], true);
    assert_eq!(fs::read(&path).unwrap(), before);
    let token = dry["selection"].as_str().unwrap();
    let first = success(evidence(w, run, observation, Some(token)));
    assert_eq!(first["events_written"], 1);
    assert_eq!(dry["projected_run"], first["projected_run"]);
    let replay = success(evidence(w, run, observation, Some(token)));
    assert_eq!(dry["projected_run"], replay["projected_run"]);
    assert_eq!(replay["events_written"], 0);
    assert_eq!(
        replay["events_skipped_duplicate"],
        first["events_skipped_duplicate"].as_u64().unwrap() + 1
    );
    let published = fs::read_to_string(path).unwrap();
    assert!(!published.contains("private-") && !published.contains("sel_"));
}

// For single-event supplements, rebuild the pre-append preview from the
// unchanged lines and the one appended event. Keep the full diagnostic
// here as an independent reference for the narrower production query.
#[track_caller]
pub(super) fn assert_single_run_preview(w: &Workspace, run: &str, preview: &Value) {
    use agent_run_tracker::{layout::repos_dir, schema::EventEnvelope, store::TelemetryDb};
    use sha2::{Digest, Sha256};

    let text = fs::read_to_string(w.runs().join(format!("{run}.jsonl"))).unwrap();
    let lines: Vec<_> = text.lines().collect();
    let events: Vec<EventEnvelope> = lines
        .iter()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut db = TelemetryDb::preview_in(&repos_dir(&w.data)).unwrap();
    db.ingest_events(&events).unwrap();
    let report = db.doctor_report().unwrap();
    let coverage = report.request_coverage;
    let models = report.model_evidence;
    let impact = json!({
        "outcomes": db.run_outcomes(run, coverage.request_count_known).unwrap(),
        "request_coverage": coverage,
        "bound_requests": models.bound_requests,
        "routing_differences": models.routing_differences,
        "provider_conflicts": models.provider_reported.get("conflicting").map_or(0, |v| v.requests),
        "usage_conflicts": models.usage_conflicts,
    });
    assert_eq!(preview["projected_run"], impact);

    let raw = fs::read(w.tree.join("proof.json")).unwrap();
    let bound = serde_json::to_vec(&(
        "art-supplement-v2",
        "demo",
        MONTH,
        run,
        format!("{:x}", Sha256::digest(raw)),
        [&events.last().unwrap().payload],
        &lines[..lines.len() - 1],
    ))
    .unwrap();
    let key = serde_json::to_vec(&(bound, impact)).unwrap();
    assert_eq!(
        preview["selection"],
        format!("sel_{:x}", Sha256::digest(key))
    );
}

fn receipt(response: Value) -> Value {
    json!({"source":"openai_responses","instance_id":"private-openai","session_id":SESSION,
        "thread_id":SESSION,"response":response})
}
fn model(name: &str) -> Value {
    receipt(json!({"object":"response","id":"private-response","model":name}))
}
fn amount(output: u64) -> Value {
    receipt(json!({"object":"response","id":"private-response","usage":{"output_tokens":output}}))
}
fn root() -> Value {
    json!({"runtime_id":CX,"instance_id":"private-openai","session_id":SESSION,
        "thread_id":SESSION,"response_id":"private-response"})
}
fn child() -> Value {
    json!({"runtime_id":AG,"instance_id":"private-google","session_id":"private-transcript","step_index":3})
}

fn inventory(w: &Workspace, run: &str, entries: Vec<Value>) -> Value {
    let text = fs::read_to_string(w.runs().join(format!("{run}.jsonl"))).unwrap();
    let events: Vec<Value> = text
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    let time = |key: &str| {
        events
            .iter()
            .filter(|e| matches!(e["event_type"].as_str(), Some("run_started" | "run_ended")))
            .find_map(|e| e[key].as_i64())
            .unwrap()
    };
    json!({"source":"upstream_run_inventory","root_host_thread_id":ROOT,"inventory_id":"private-book",
        "started_at_ms":time("started_at_ms"),"ended_at_ms":time("ended_at_ms"),
        "scope":"all_agents_and_compactions_without_auxiliary","exhausted":true,
        "total_requests":entries.len(),"entries":entries})
}

fn task(w: &Workspace) -> Value {
    success(command(w, &["report", "task", &work_item("one")]))
}

fn ingest(w: &Workspace, run: &str, engine: &str) {
    let token = preview(w, run, engine);
    success(collect(w, run, engine, Some(&token)));
}

/// A guarded import records no pending units in the worktree, so the end
/// cannot prove the tail that the report derives. The suggestion must still
/// be one that the strict end accepts.
pub(super) fn end_an_active_prefix_as_suggested(w: &Workspace, run: &str) {
    let ready = success(w.run(&w.tree, &["readiness"]));
    assert_eq!(ready["pending"]["recorded"], false);
    let derived = ready["coverage"]["gap_reason"].as_str().unwrap();
    assert!(derived.contains("uncollected_tail"), "{ready}");
    let suggested = &ready["suggested_declaration"];
    assert_eq!(suggested["completeness"], "partial");
    let reason = suggested["gap_reason"].as_str().unwrap();
    assert!(reason.contains("missing_response_records"), "{ready}");
    assert!(!reason.contains("uncollected_tail"), "{ready}");
    let strict = |reason: &str| {
        w.run(
            &w.tree,
            &[
                "end",
                "--status",
                "succeeded",
                "--require-ready",
                "--completeness",
                "partial",
                "--gap-reason",
                reason,
            ],
        )
    };
    let unproven = strict("uncollected_tail");
    assert_eq!(unproven.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&unproven.stderr).contains("uncollected_tail_unrecorded"));
    let ended = success(strict(reason));
    assert_eq!(ended["declaration"]["gap_reason"], reason);
    assert_eq!(ended["coverage"]["total_tokens"]["state"], "lower_bound");
    let report = success(command(
        w,
        &["report", "runs", &work_item("one"), "--run", run],
    ));
    assert!(report.to_string().contains("uncollected_tail"), "{report}");
}

fn close(w: &Workspace) {
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
}
fn rebuild(w: &Workspace) {
    success(command(w, &["validate"]));
    success(command(w, &["sync", "rebuild"]));
}

fn compare(w: &Workspace) -> Value {
    let cohort = json!({"schema_version":1,"scope":{"dataset":"demo","study":"requests","snapshot":"toy","task_family":"fix","difficulty":"M","clock":"utc","start_ms":1,"end_exclusive_ms":100,"cutoff_ms":4102444800000_i64},
        "groups":[{"id":"A","token_basis":"tokens-v1","acceptance_rule":"suite-v1","strategy":[{"role":"implementation"}]}],
        "members":[{"task_id":work_item("one"),"group":"A","entry_ms":1,"outcome":"unknown","first":"unknown"}]});
    fs::write(w.tree.join("cohort.json"), cohort.to_string()).unwrap();
    success(command(
        w,
        &["report", "compare", "--cohort", "cohort.json"],
    ))["all"]["included"]
        .clone()
}

#[test]
fn an_independent_inventory_can_arrive_first_and_never_creates_a_request() {
    let (w, run) = started("proof-first");
    close(&w);
    let full = inventory(&w, &run, vec![root(), child()]);
    let dry = success(evidence(&w, &run, &full, None));
    assert_eq!(
        dry["projected_run"]["request_coverage"]["gaps"],
        json!(["missing_members"])
    );
    append(&w, &run, &full);
    assert_single_run_preview(&w, &run, &dry);
    crate::diagnostics::check_receipt(&["ingest", "evidence"], &[], &dry);
    let replay = success(evidence(&w, &run, &full, dry["selection"].as_str()));
    crate::diagnostics::check_receipt(&["ingest", "evidence"], &["expect_selection"], &replay);
    let counts = |n: usize, gap: &str, affected: usize| {
        let report = task(&w);
        let c = &report["request_coverage"];
        assert_eq!(
            report["metric_coverage"]["requests"]["reasons"][gap],
            affected
        );
        if gap == "missing_members" {
            let breakdown = success(command(&w, &["report", "breakdown", &work_item("one")]));
            let rows = success(command(
                &w,
                &["report", "runs", &work_item("one"), "--run", &run],
            ));
            let doctor = success(command(&w, &["report", "doctor"]));
            let comparison = compare(&w);
            for view in [&report, &rows["runs"][0], &breakdown, &doctor, &comparison] {
                let metrics = &view["metric_coverage"];
                assert_eq!(metrics["requests"]["reasons"][gap], affected);
                for field in ["total_tokens", "estimated_cost_usd"] {
                    assert_eq!(
                        metrics[field]["reasons"]["unmeasured_requests"], affected,
                        "{field}"
                    );
                }
            }
        }
        assert_eq!(c["observed_request_count"], n, "{c}");
        assert!(c["exact_request_count"].is_null(), "{c}");
        assert_eq!(c["gaps"], json!([gap]));
        assert_eq!(task(&w)["request_count_known"], false);
    };
    counts(0, "missing_members", 2);
    assert!(task(&w)["member_work"]["total_tokens"].is_null());
    ingest(&w, &run, AG);
    counts(1, "missing_members", 1);
    assert!(task(&w)["total_tokens"].is_null());
    assert!(task(&w)["member_work"]["total_tokens"].is_null());
    ingest(&w, &run, CX);
    rebuild(&w);
    let report = task(&w);
    assert_eq!(report["total_tokens"], 1000);
    assert!(
        report["metric_coverage"]["total_tokens"]["reasons"]
            .get("unmeasured_requests")
            .is_none()
    );
    let coverage = &report["request_coverage"];
    assert_eq!(report["request_count_known"], true);
    assert_eq!(coverage["exact_request_count"], 2, "{report}");
    assert_eq!(report["metric_coverage"]["requests"]["reasons"], json!({}));
    let breakdown = success(command(
        &w,
        &["report", "breakdown", &work_item("one"), "--by", "all"],
    ));
    let runs = success(command(
        &w,
        &["report", "runs", &work_item("one"), "--run", &run],
    ));
    let doctor = success(command(&w, &["report", "doctor"]));
    let comparison = compare(&w);
    for view in [&breakdown, &runs["runs"][0], &doctor, &comparison] {
        assert_eq!(view["metric_coverage"], report["metric_coverage"]);
        assert_eq!(&view["request_coverage"], coverage, "{view}");
        assert_eq!(view["model_evidence"], report["model_evidence"], "{view}");
    }
    assert_eq!(
        report["model_evidence"]["provider_reported"]["unknown"]["tokens"],
        1000
    );
    // Matching evidence cannot hide an independent, incompatible enumeration.
    let mut other = inventory(&w, &run, vec![child()]);
    other["inventory_id"] = json!("private-different-ledger");
    append(&w, &run, &other);
    counts(2, "conflicting_manifests", 1);
    rebuild(&w);
    counts(2, "conflicting_manifests", 1);
    assert_eq!(task(&w)["total_tokens"], 1000);
}

#[test]
fn explicit_empty_inventory_is_distinct_from_unobserved_and_late_work_reopens_it() {
    let (w, run) = started("proof-empty");
    close(&w);
    let empty = inventory(&w, &run, vec![]);
    assert!(task(&w)["request_coverage"]["exact_request_count"].is_null());
    assert!(task(&w)["member_work"]["total_tokens"].is_null());
    append(&w, &run, &empty);
    assert_eq!(task(&w)["member_work"]["total_tokens"], 0);
    let report = task(&w);
    assert_eq!(report["request_coverage"]["exact_request_count"], 0);
    assert_eq!(report["metric_coverage"]["requests"]["state"], "exact");
    assert_eq!(report["metric_coverage"]["requests"]["value"], 0);
    assert_eq!(
        report["metric_coverage"]["requests_with_latency"]["state"],
        "not_applicable"
    );
    assert_eq!(task(&w)["request_count_known"], true);
    assert_eq!(task(&w)["request_latency_known"], false);
    ingest(&w, &run, CX);
    let result = task(&w);
    assert_eq!(
        result["request_coverage"]["gaps"],
        json!(["unexpected_members"])
    );
    assert_eq!(result["total_tokens"], 400);

    // A second, unenumerated Run cannot erase the witnessed difference.
    success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            super::T3,
            "--runtime",
            CX,
            "--year-month",
            MONTH,
            "--task",
            &work_item("one"),
        ],
    ));
    close(&w);
    for report in [task(&w), compare(&w)] {
        // The legacy gap list describes the union. Only the per-Run metric
        // can establish an unexpected member without a complete union.
        assert_eq!(
            report["request_coverage"]["gaps"],
            json!(["missing_manifest"])
        );
        let counts = &report["metric_coverage"]["requests"];
        assert_eq!(counts["reasons"]["missing_manifest"], 1);
        assert_eq!(counts["reasons"]["unexpected_members"], 1);
        assert_eq!(counts["state"], "lower_bound");
    }
}

#[test]
fn whole_run_proof_does_not_close_either_of_two_work_items() {
    let (w, run) = started("proof-shared");
    ingest(&w, &run, CX);
    success(w.run(
        &w.tree,
        &[
            "link-task",
            "--task",
            &work_item("two"),
            "--run",
            &run,
            "--year-month",
            MONTH,
        ],
    ));
    close(&w);
    append(&w, &run, &inventory(&w, &run, vec![root()]));
    rebuild(&w);
    for label in ["one", "two"] {
        let report = success(command(&w, &["report", "task", &work_item(label)]));
        assert_eq!(report["request_count_known"], false);
        assert_eq!(report["request_coverage"]["observed_request_count"], 1);
        assert!(report["request_coverage"]["exact_request_count"].is_null());
    }
    let doctor = success(command(&w, &["report", "doctor"]));
    assert_eq!(doctor["request_coverage"]["exact_request_count"], 1);
    assert_eq!(doctor["model_evidence"]["bound_requests"], 1);
}

#[test]
fn same_count_wrong_keys_exposes_both_gaps_and_scope_mismatch_never_writes() {
    let (w, run) = started("proof-keys");
    ingest(&w, &run, CX);
    close(&w);
    let original = inventory(&w, &run, vec![root()]);
    let path = w.runs().join(format!("{run}.jsonl"));
    let before = fs::read(&path).unwrap();
    for (key, value, reason) in [
        ("exhausted", json!(false), "invalid_inventory"),
        ("total_requests", json!(2), "invalid_inventory"),
        ("scope", json!("root_only"), "invalid_evidence_format"),
        ("ended_at_ms", json!(1), "invalid_execution_evidence"),
        ("started_at_ms", json!(0), "invalid_inventory_scope"),
        (
            "root_host_thread_id",
            json!("private-other"),
            "invalid_inventory_scope",
        ),
        (
            "content",
            json!("private-sensitive"),
            "invalid_evidence_format",
        ),
    ] {
        let mut bad = original.clone();
        bad[key] = value;
        reject(evidence(&w, &run, &bad, None), reason);
    }
    reject(
        evidence(&w, &run, &inventory(&w, &run, vec![root(), root()]), None),
        "invalid_execution_evidence",
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    append(&w, &run, &inventory(&w, &run, vec![child()]));
    assert_eq!(
        task(&w)["request_coverage"]["gaps"],
        json!(["missing_members", "unexpected_members"])
    );
}

fn configured(w: &Workspace, requested: bool, with_output: bool) {
    let mut log=CODEX
        .replace("{\"ordinal\":1,", "{\"ordinal\":1,\"type\":\"turn_context\",\"payload\":{\"turn_id\":\"t1\",\"model\":\"gpt-5.4\"}}\n{\"ordinal\":2,\"timestamp_ms\":1796351970000,")
        .replace("\"response_id\":", "\"turn_id\":\"t1\",\"response_id\":");
    if !requested {
        log = log.replace("\"model\":\"gpt-5.4\",\"usage\"", "\"usage\"");
    }
    if !with_output {
        log = log.replace(",\"output_tokens\":100", "");
    }
    fs::write(
        w.tree.join("cx.jsonl"),
        log.replace("gpt-5.4", "gpt-6.2-astra"),
    )
    .unwrap();
    let proof = w.tree.join("cx.json");
    let mut p: Value = serde_json::from_str(&fs::read_to_string(&proof).unwrap()).unwrap();
    p["from"] = json!(2);
    p["to"] = json!(2);
    p["requests"][0]["position"] = json!(2);
    fs::write(proof, p.to_string()).unwrap();
}

fn ingest_configured(w: &Workspace, run: &str) -> Value {
    import_model(w, run, "openai/gpt-6.2-astra")
}
fn import_model(w: &Workspace, run: &str, model: &str) -> Value {
    let cmd = |token: Option<&str>| {
        let mut args = vec!["ingest"];
        if token.is_none() {
            args.push("inspect");
        }
        args.extend([
            "codex",
            "--runtime",
            CX,
            "--run",
            run,
            "--year-month",
            MONTH,
            "--file",
            "cx.jsonl",
            "--from-ordinal",
            "2",
            "--to-ordinal",
            "2",
            "--evidence-file",
            "cx.json",
        ]);
        if let Some(s) = token {
            args.extend(["--expect-selection", s]);
        } else {
            args.extend(["--harness", super::T3]);
        }
        success(command(w, &args))
    };
    let inspected = cmd(None);
    assert_eq!(inspected["binding"]["sampling"][0]["position"], 2);
    assert_eq!(inspected["binding"]["sampling"][0]["configured"], model);
    cmd(inspected["selection"].as_str())
}

#[test]
fn r02_model_choice_is_not_a_provider_report_and_the_engines_remain_disjoint() {
    for with_selection in [false, true] {
        let (w, run) = started("r02-choice");
        configured(&w, with_selection, true);
        let log = super::meter::ROLLOUT;
        let log = if with_selection {
            log.to_owned()
        } else {
            log.replace(
                ",\"model\":\"gpt-6.3-astra\",\"thread_id\"",
                ",\"thread_id\"",
            )
        };
        fs::write(w.tree.join("cx.jsonl"), log).unwrap();
        import_model(&w, &run, "openai/gpt-6.3-astra");
        ingest(&w, &run, AG);
        close(&w);
        let early = task(&w);
        assert_eq!(early["total_tokens"], 1000);
        assert!(early["request_coverage"]["exact_request_count"].is_null());
        append(&w, &run, &inventory(&w, &run, vec![root(), child()]));
        rebuild(&w);
        let result = task(&w);
        let models = &result["model_evidence"];
        let key = "openai/gpt-6.3-astra";
        assert_eq!(models["configured"][key]["tokens"], 400);
        assert_eq!(
            models["requested"]["unknown"]["tokens"],
            if with_selection { 600 } else { 1000 }
        );
        assert_eq!(models["provider_reported"]["unknown"]["tokens"], 1000);
        assert_eq!(result["request_coverage"]["exact_request_count"], 2);
        assert_eq!(result["total_tokens"], 1000);
        assert_eq!(result["member_work"]["by_runtime"][CX]["tokens"], 400);
        assert_eq!(result["member_work"]["by_runtime"][AG]["tokens"], 600);
        assert!(result["observed_estimated_cost_usd"].is_null());
    }
}

#[test]
fn unverified_client_version_does_not_promote_a_label_to_a_model_choice() {
    let (w, run) = started("proof-client-version");
    fs::write(w.tree.join("cx.jsonl"), CODEX.replace("0.179.0", "0.179.1")).unwrap();
    let dry = success(collect(&w, &run, CX, None));
    assert_eq!(dry["binding"]["sampling"], json!([]));
    success(collect(&w, &run, CX, dry["selection"].as_str()));
    close(&w);
    let result = task(&w);
    for layer in ["configured", "requested", "provider_reported"] {
        assert_eq!(result["model_evidence"][layer]["unknown"]["tokens"], 400);
    }
    assert!(result["observed_estimated_cost_usd"].is_null());
}

#[test]
fn a01_late_sampling_and_same_name_confirmation_keep_one_immutable_call() {
    let (w, run) = started("proof-same-name");
    configured(&w, false, true);
    ingest_configured(&w, &run);
    close(&w);
    append(&w, &run, &inventory(&w, &run, vec![root()]));
    let path = w.runs().join(format!("{run}.jsonl"));
    let before = fs::read(&path).unwrap();
    let check = |selected: &str, reported: &str| {
        let t = task(&w);
        assert_eq!(t["request_coverage"]["exact_request_count"], 1);
        assert_eq!(t["total_tokens"], 400);
        let layers = &t["model_evidence"];
        assert_eq!(layers["configured"]["openai/gpt-6.2-astra"]["tokens"], 400);
        assert_eq!(layers["requested"][selected]["tokens"], 400);
        assert_eq!(layers["provider_reported"][reported]["tokens"], 400);
        assert_eq!(
            t["observed_estimated_cost_usd"].is_number(),
            reported == "openai/gpt-6.2-astra"
        );
        assert_eq!(layers["routing_differences"], 0);
    };
    let name = "openai/gpt-6.2-astra";
    check("unknown", "unknown");
    // A more complete source copy discloses a choice equal to the former
    // fallback. The native record and the original binding are unchanged.
    configured(&w, true, true);
    assert_eq!(ingest_configured(&w, &run)["events_written"], 1);
    assert_eq!(ingest_configured(&w, &run)["events_written"], 0);
    check(name, "unknown");
    append(&w, &run, &model("gpt-6.2-astra"));
    check(name, name);
    append(&w, &run, &model(name));
    check(name, name);
    let wrong = model("gpt-6.2-sol");
    let projected = success(evidence(&w, &run, &wrong, None));
    assert_eq!(projected["projected_run"]["provider_conflicts"], 1);
    append(&w, &run, &wrong);
    assert_single_run_preview(&w, &run, &projected);
    rebuild(&w);
    check(name, "conflicting");
    assert!(fs::read(&path).unwrap().starts_with(&before));
}

#[test]
fn a02_model_selection_fallback_reporting_and_conflict_have_separate_prices() {
    for requested in [false, true] {
        let (w, run) = started("proof-models");
        configured(&w, requested, true);
        ingest_configured(&w, &run);
        close(&w);
        let initial = task(&w);
        let labels = &initial["model_evidence"];
        assert_eq!(initial["request_count_known"], false);
        assert_eq!(labels["configured"]["openai/gpt-6.2-astra"]["tokens"], 400);
        let picked = if requested {
            "openai/gpt-6.2-astra"
        } else {
            "unknown"
        };
        assert_eq!(labels["requested"][picked]["tokens"], 400);
        assert_eq!(labels["provider_reported"]["unknown"]["tokens"], 400);
        assert!(initial["observed_estimated_cost_usd"].is_null());
        assert!(
            initial["pricing_gaps"]
                .as_array()
                .unwrap()
                .contains(&json!("missing_provider_model"))
        );
        let first = if requested {
            "gpt-6.2-sol"
        } else {
            "gpt-6.2-astra"
        };
        append(&w, &run, &model(first));
        let confirmed = task(&w);
        let by_model = success(command(
            &w,
            &["report", "breakdown", &work_item("one"), "--by", "model"],
        ));
        assert_eq!(
            by_model["by"]["model"]["groups"][0]["key"],
            format!("openai/{first}")
        );
        assert_eq!(
            confirmed["model_evidence"]["provider_reported"][format!("openai/{first}")]["tokens"],
            400
        );
        assert_eq!(
            confirmed["model_evidence"]["routing_differences"],
            usize::from(requested)
        );
        assert!(
            confirmed["observed_estimated_cost_usd"]
                .as_f64()
                .is_some_and(|v| v > 0.0),
            "{confirmed}"
        );
        append(
            &w,
            &run,
            &model(if requested {
                "gpt-6.2-astra"
            } else {
                "gpt-6.2-sol"
            }),
        );
        rebuild(&w);
        let conflict = task(&w);
        let by_model = success(command(
            &w,
            &["report", "breakdown", &work_item("one"), "--by", "model"],
        ));
        assert_eq!(by_model["by"]["model"]["unattributed_tokens"], 400);
        assert_eq!(
            conflict["model_evidence"]["provider_reported"]["conflicting"]["tokens"],
            400
        );
        assert!(conflict["observed_estimated_cost_usd"].is_null());
        assert_eq!(conflict["request_coverage"]["observed_request_count"], 1);
        assert_eq!(conflict["total_tokens"], 400);
    }
}

#[test]
fn readers_can_distinguish_the_three_model_layers_in_both_languages() {
    let (w, run) = started("proof-display");
    configured(&w, true, true);
    ingest_configured(&w, &run);
    close(&w);
    append(&w, &run, &model("gpt-6.2-sol"));
    for (lang, labels) in [
        (
            "en",
            [
                "Configured",
                "Requested",
                "Provider report",
                "Routing differences",
                "Request results",
            ],
        ),
        (
            "zh-CN",
            [
                "配置模型",
                "请求选择",
                "提供方实报",
                "路由差异笔数",
                "请求结果",
            ],
        ),
    ] {
        let out = std::process::Command::new(super::super::art_bin())
            .current_dir(&w.tree)
            .env("ART_CONFIG", w.root.join("config.json"))
            .args(["--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .args([
                "--lang",
                lang,
                "report",
                "task",
                &work_item("one"),
                "--pretty",
            ])
            .output()
            .unwrap();
        let text = String::from_utf8(out.stdout).unwrap();
        assert!(
            out.status.success() && labels.iter().all(|key| text.contains(key)),
            "{text}"
        );
        assert!(text.contains("openai/gpt-6.2-sol") && text.contains("openai/gpt-6.2-astra"));
        assert!(!text.contains("private-"));
        assert!(!text.contains("0/0"), "{text}");
    }
}

#[test]
fn supplements_fill_unknown_usage_preserve_zero_and_never_change_membership() {
    for reversed in [false, true] {
        let (w, run) = started("proof-usage");
        configured(&w, false, false);
        ingest_configured(&w, &run);
        close(&w);
        append(&w, &run, &inventory(&w, &run, vec![root()]));
        let partial = task(&w);
        assert_eq!(partial["observed_input_tokens"], 300);
        assert!(partial["output_tokens"].is_null());
        assert_eq!(partial["request_coverage"]["exact_request_count"], 1);
        let (a, b) = if reversed { (100, 0) } else { (0, 100) };
        append(&w, &run, &amount(a));
        assert_eq!(task(&w)["total_tokens"], 300 + a);
        append(&w, &run, &amount(b));
        append(&w, &run, &amount(120));
        rebuild(&w);
        let result = task(&w);
        assert_eq!(result["input_tokens"], 300);
        assert!(result["total_tokens"].is_null());
        assert_eq!(result["observed_output_tokens"], 120);
        assert_eq!(result["request_coverage"]["exact_request_count"], 1);
        assert_eq!(
            result["model_evidence"]["usage_conflicts"]["output_tokens"],
            1
        );
    }
}

#[test]
fn new_subset_evidence_can_withdraw_a_parent_total_without_losing_the_other_fields() {
    let (w, run) = started("proof-subset");
    ingest(&w, &run, CX);
    close(&w);
    let supplement = receipt(json!({"object":"response","id":"private-response",
        "usage":{"input_tokens_details":{"cached_tokens":350},"output_tokens_details":{"reasoning_tokens":70}}}));
    let dry = success(evidence(&w, &run, &supplement, None));
    assert_eq!(dry["projected_run"]["usage_conflicts"]["input_tokens"], 1);
    append(&w, &run, &supplement);
    assert_single_run_preview(&w, &run, &dry);
    rebuild(&w);
    let result = task(&w);
    assert!(result["input_tokens"].is_null());
    assert_eq!(result["observed_input_tokens"], 350);
    assert_eq!(result["output_tokens"], 100);
    assert_eq!(
        result["model_evidence"]["usage_conflicts"],
        json!({"input_tokens":1})
    );
    assert_eq!(result["request_coverage"]["observed_request_count"], 1);
}

#[test]
fn an_earlier_cutoff_keeps_the_original_snapshot_and_excludes_late_receipts() {
    let (w, run) = started("proof-cutoff");
    ingest(&w, &run, CX);
    close(&w);
    append(&w, &run, &inventory(&w, &run, vec![root()]));
    let path = w.runs().join(format!("{run}.jsonl"));
    let frozen = fs::read(&path).unwrap();
    let early = compare(&w);
    assert_eq!(
        early["model_evidence"]["provider_reported"]["unknown"]["tokens"],
        400
    );
    append(&w, &run, &model("gpt-6.2-sol"));
    let current = compare(&w);
    assert_eq!(
        current["model_evidence"]["provider_reported"]["openai/gpt-6.2-sol"]["tokens"],
        400
    );
    let late: Value =
        serde_json::from_str(fs::read_to_string(&path).unwrap().lines().last().unwrap()).unwrap();
    let file = w.tree.join("cohort.json");
    let mut cohort: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    cohort["scope"]["cutoff_ms"] = late["recorded_at_ms"].clone();
    fs::write(&file, cohort.to_string()).unwrap();
    let query = || command(&w, &["report", "compare", "--cohort", "cohort.json"]);
    assert!(!query().status.success());
    // Restore the frozen synthetic data, with no record at or beyond the cutoff.
    fs::write(&path, frozen).unwrap();
    assert_eq!(success(query())["all"]["included"], early);
}

#[test]
fn a_receipt_cannot_choose_a_member_by_timing_label_or_position() {
    let (w, run) = started("proof-target");
    let valid = model("gpt-5.4");
    reject(evidence(&w, &run, &valid, None), "missing_hosted_member");
    ingest(&w, &run, CX);
    let path = w.runs().join(format!("{run}.jsonl"));
    let before = fs::read(&path).unwrap();
    for field in ["instance_id", "thread_id", "session_id"] {
        let mut wrong = valid.clone();
        wrong[field] = json!("private-wrong");
        reject(evidence(&w, &run, &wrong, None), "missing_hosted_member");
    }
    for (bad, reason) in [
        (
            json!({"object":"response","id":"private-other","model":"gpt-5.4"}),
            "missing_hosted_member",
        ),
        (
            json!({"object":"response","id":"private-response","input":"private-secret"}),
            "invalid_evidence_format",
        ),
        (
            json!({"object":"response","id":"private-response","model":"private-path/name/here"}),
            "invalid_execution_evidence",
        ),
        (
            json!({"object":"response","id":"private-response","usage":{"input_tokens":1,"input_tokens_details":{"cached_tokens":2}}}),
            "invalid_execution_evidence",
        ),
        (
            json!({"object":"response","id":"private-response","usage":{"output_tokens":1,"output_tokens_details":{"reasoning_tokens":2}}}),
            "invalid_execution_evidence",
        ),
        (
            json!({"object":"response","id":"private-response","usage":{"input_tokens":1,"output_tokens":1,"total_tokens":1}}),
            "invalid_provider_receipt",
        ),
    ] {
        reject(evidence(&w, &run, &receipt(bad), None), reason);
    }
    let stale = success(evidence(&w, &run, &valid, None));
    reject(
        evidence(&w, &run, &amount(1), stale["selection"].as_str()),
        "stale_selection",
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    append(&w, &run, &amount(100));
    reject(
        evidence(&w, &run, &valid, stale["selection"].as_str()),
        "stale_selection",
    );
    append(&w, &run, &valid);
    let text = fs::read_to_string(&path).unwrap();
    let stripped = text
        .lines()
        .filter(|l| !l.contains("hosted_member"))
        .collect::<Vec<_>>()
        .join("\n");
    fs::write(&path, stripped).unwrap();
    reject_other(command(&w, &["validate"]), "missing_hosted_member");
    assert!(!command(&w, &["sync", "rebuild"]).status.success());
}

#[test]
fn native_tool_times_bound_cohort_entry_and_exclusive_snapshot_cutoff() {
    const END: i64 = 4_070_908_800_000;
    let (w, id) = started("native-tool-boundary");
    ingest(&w, &id, CX);
    let mut observed = outcomes::tool("private-call", "attempt", None, Some("success"));
    observed["tool"]["result"]["ended_at_ms"] = json!(END);
    outcomes::submit(&w, &id, &observed, 2);
    close(&w);
    compare(&w);
    let file = w.tree.join("cohort.json");
    let template: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    let query = |entry: i64, cutoff: i64| {
        let mut cohort = template.clone();
        cohort["scope"]["end_exclusive_ms"] = json!(200);
        cohort["scope"]["cutoff_ms"] = json!(cutoff);
        cohort["members"][0]["entry_ms"] = json!(entry);
        fs::write(&file, cohort.to_string()).unwrap();
        command(&w, &["report", "compare", "--cohort", "cohort.json"])
    };
    let within = success(query(100, END + 1));
    assert_eq!(within["all"]["member_work"]["assigned"]["tokens"], 400);
    let early = success(query(101, END + 1));
    for group in [&early["all"], &early["groups"][0]] {
        assert_eq!(group["member_work"]["boundary"]["tokens"], 400);
        assert_eq!(group["member_work"]["assigned"]["tokens"], 0);
    }
    assert_eq!(early["outside"]["tokens"], 400, "{}", early["outside"]);
    for cutoff in [END - 1, END] {
        assert!(!query(100, cutoff).status.success());
    }
}
