//! Offline control for the comparison query. No model calls or real ledgers.
use super::{IMPL, REVIEW, TASK, cli, fixture, output, put, runs::rejected, sample};
use crate::support::{Message, linked, message, started, started_under, thread_reading};
use serde_json::{Value, json};
use std::{fs, path::Path};

const MIN: u64 = 60_000;
const BASE: u64 = 1_797_242_400_000;
const FILE: &str = "cohort.json";

fn observed_only(n: usize) -> Value {
    json!({"observed_request_count":n,"exact_request_count":null,
        "request_count_known":false,"gaps":["missing_manifest"]})
}

fn task(n: usize) -> String {
    format!("gh:example/widget#{n}")
}

pub(super) fn member(n: usize, group: &str, minutes: u64) -> Value {
    json!({
        "task_id":task(n), "group":group, "entry_ms":BASE, "start_ms":BASE,
        "outcome":"accepted","outcome_ms":BASE + minutes * MIN,"decision_ref":format!("d{n}"),
        "first":"pass","first_at_ms":BASE + minutes * MIN,"first_ref":format!("f{n}")
    })
}

pub(super) fn cohort(groups: &[&str], members: Vec<Value>) -> Value {
    let plans: Vec<_> = groups
        .iter()
        .map(|id| {
            json!({
                "id":id,"token_basis":"tokens-v1","acceptance_rule":"suite-v1",
                "strategy":[{"role":"implementation"},{"role":"review"}]
            })
        })
        .collect();
    json!({
        "schema_version":1,
        "scope":{"dataset":"demo","study":"widget","snapshot":"test","task_family":"fix",
            "difficulty":"M","clock":"utc","start_ms":BASE,"end_exclusive_ms":BASE+60*MIN,
            "cutoff_ms":BASE+720*MIN},
        "groups":plans,"members":members
    })
}

fn read(d: &Path, c: &Value) -> Value {
    fs::write(d.join(FILE), c.to_string()).unwrap();
    let line = output(
        d,
        &[
            "--json", "report", "compare", "--minify", "--cohort", FILE, "--db", "test.db",
        ],
    );
    assert_eq!(line.lines().count(), 1);
    serde_json::from_str(&line).unwrap()
}

pub(super) fn emit(d: &Path, n: usize, items: &[usize], tokens: u64, status: &str) {
    let id = format!("run_01m9t077rddcfmcdtb0r{n:06}");
    let mut start = json!(started(&id));
    start["harness_id"] = json!("openai/codex/desktop");
    start["role"] = json!(if items.len() > 1 {
        "review"
    } else {
        "implementation"
    });
    start["started_at_ms"] = json!(BASE);
    start["recorded_at_ms"] = json!(BASE);
    let mut events = vec![start.to_string()];
    for t in items {
        events.push(json!(linked(&id, &task(*t))).to_string());
    }
    let mut record = thread_reading(
        &id,
        &id,
        &id,
        (BASE + 10) as i64,
        tokens / 5 * 4,
        tokens / 5,
    );
    crate::support::cover_reading(&mut record, 1);
    events.push(json!(record).to_string());
    if status != "open" {
        let line = sample(IMPL).replace(IMPL, &id);
        let mut end: Value = serde_json::from_str(line.lines().last().unwrap()).unwrap();
        end["status"] = json!(status);
        end["ended_at_ms"] = json!(BASE + 20);
        end["recorded_at_ms"] = json!(BASE + 20);
        end["run_wall_time_ms"] = json!(20);
        events.push(end.to_string());
    }
    put(d, &id, &events.join("\n"));
}

fn pr(d: &Path, n: usize, item: usize, rounds: Option<u32>) {
    let dir = d.join("data/v1/repos/demo/prs/0000-0999");
    fs::create_dir_all(&dir).unwrap();
    let record = json!({"schema_version":1,"repo":"demo","pr_number":n,"task_id":task(item),
        "merged":true,"review_rework_rounds":rounds,"first_review_passed":null,"commit_mappings":[]});
    fs::write(dir.join(format!("pr-{n}.json")), record.to_string()).unwrap();
}

fn base(d: &Path) -> Value {
    let mut members = Vec::new();
    for (k, group, scale, times) in [
        (100, "A", 100, [240, 360, 480]),
        (200, "B", 120, [180, 240, 300]),
        (300, "C", 85, [300, 420, 540]),
    ] {
        for (i, minutes) in times.into_iter().enumerate() {
            let n = k + i + 1;
            let mut item = member(n, group, minutes);
            let changed = i == 1 || n == 301;
            if changed {
                item["first"] = json!("changes");
                item["first_at_ms"] = json!(BASE + 170 * MIN);
            }
            members.push(item);
            pr(d, n, n, Some(u32::from(changed)));
        }
        let mut dropped = member(k + 4, group, 600);
        dropped["outcome"] = json!("abandoned");
        dropped["first"] = json!("not_submitted");
        dropped["first_at_ms"] = Value::Null;
        members.push(dropped);
        let first = if k == 300 { 30 } else { 40 };
        emit(d, k + 1, &[k + 1], first * scale, "succeeded");
        emit(d, k + 2, &[k + 1, k + 2], 5 * scale, "succeeded");
        emit(d, k + 3, &[k + 2], 30 * scale, "succeeded");
        emit(d, k + 4, &[k + 2], 15 * scale, "succeeded");
        emit(d, k + 5, &[k + 3], 20 * scale, "failed");
        emit(d, k + 6, &[k + 3], 30 * scale, "succeeded");
        emit(d, k + 7, &[k + 4], 40 * scale, "failed");
        if k == 300 {
            emit(d, k + 8, &[k + 1], 10 * scale, "succeeded");
        }
    }
    cohort(&["A", "B", "C"], members)
}

#[test]
fn same_population_all_four_formats_and_failure_monotonicity() {
    let d = fixture();
    let c = base(&d);
    let r = read(&d, &c);
    for (g, tokens, first, minutes, rounds) in [
        (0, 18000, 2, 360, 1),
        (1, 21600, 2, 240, 1),
        (2, 15300, 1, 420, 2),
    ] {
        let row = &r["groups"][g];
        assert_eq!(
            row["per_accepted"],
            json!({"numerator":tokens,"denominator":3,"lower_bound":false})
        );
        assert_eq!(row["first_passed"], first);
        assert_eq!(row["first_known"], 3);
        assert_eq!(row["p50_ms"], minutes * MIN);
        assert_eq!(row["pr_rework"]["observed_rounds"], rounds);
    }
    let a = &r["all"];
    let mut included = a["included"].clone();
    let metrics = included
        .as_object_mut()
        .unwrap()
        .remove("metric_coverage")
        .unwrap();
    let sample = included
        .as_object_mut()
        .unwrap()
        .remove("model_quality")
        .unwrap();
    assert_eq!(
        metrics["total_tokens"],
        json!({"state":"exact","value":54900,"eligible":22,"measured":22,"reasons":{}})
    );
    assert_eq!(sample["observed_requests"], 0, "summaries are not requests");
    assert_eq!(
        included,
        json!({"runs":22,"tokens":54900,"observed_tokens":null,"request_coverage":observed_only(0)})
    );
    assert_eq!(a["failed_or_cancelled"]["tokens"], 18300);
    assert_eq!(a["abandoned_only"]["tokens"], 12200);
    assert_eq!(a["no_commit_reviews"]["tokens"], 1525);
    assert_eq!(a["p50_ms"], 300 * MIN);
    assert_eq!(a["p90_ms"], 540 * MIN);
    let view = |opts: &[&str]| {
        output(
            &d,
            &[&["report", "compare", "--cohort", FILE][..], opts].concat(),
        )
    };
    let pretty = view(&[]);
    assert_eq!(pretty, view(&["--pretty"]));
    assert!(pretty.contains("54,900") && pretty.contains("6,100") && pretty.contains("300m"));
    let compact = view(&["--compact"]);
    assert!(compact.contains("accepted=9/12 tokens=54900 per_accepted=6100"));
    assert_eq!(
        r,
        serde_json::from_str::<Value>(&view(&["--json"])).unwrap()
    );
    emit(&d, 109, &[104], 3600, "cancelled");
    let more = read(&d, &c);
    assert_eq!(
        more["groups"][0]["per_accepted"],
        json!({"numerator":21600,"denominator":3,"lower_bound":false})
    );
    assert_eq!(more["all"]["failed_or_cancelled"]["tokens"], 21900);
}

#[test]
fn unknowns_and_independent_first_decisions_have_separate_denominators() {
    let d = fixture();
    let mut c = base(&d);
    c["members"][3]["first"] = json!("changes");
    c["members"][3]["first_at_ms"] = json!(BASE + MIN);
    let a = &read(&d, &c)["groups"][0];
    assert_eq!(a["first_known"], 4);
    assert_eq!(a["first_passed"], 2);
    assert_eq!(a["accepted"], 3);
    c["members"][1]["first"] = json!("unknown");
    c["members"][1]["first_ref"] = Value::Null;
    c["members"][1]["first_at_ms"] = Value::Null;
    c["members"][2]["start_ms"] = Value::Null;
    let a = &read(&d, &c)["groups"][0];
    assert_eq!(a["first_unknown"], 1);
    assert_eq!(a["first_known"], 3);
    assert!(a["p50_ms"].is_null());
    assert_eq!(a["delivery_ms"].as_array().unwrap().len(), 2);
    assert_eq!(a["per_accepted"]["numerator"], 18000);
    for item in c["members"].as_array_mut().unwrap() {
        item["outcome"] = json!("unknown");
        item["first"] = json!("unknown");
        for key in ["first_at_ms", "first_ref", "outcome_ms", "decision_ref"] {
            item[key] = Value::Null;
        }
    }
    let all = &read(&d, &c)["all"];
    assert_eq!(all["unknown"], 12);
    assert_eq!(all["first_unknown"], 12);
    assert_eq!(all["included"]["tokens"], 54900);
    assert!(all["p50_ms"].is_null() && all["per_accepted"].is_null());
    assert_eq!(all["pr_rework"]["observed_rounds"], 4);
    for m in c["members"].as_array_mut().unwrap() {
        m["outcome"] = json!("abandoned");
        m["decision_ref"] = json!("manual");
        m["outcome_ms"] = json!(BASE + 600 * MIN);
    }
    let all = &read(&d, &c)["all"];
    assert_eq!(all["unknown"], 0);
    assert!(all["per_accepted"].is_null());
    assert_eq!(all["abandoned"], 12);
}

#[test]
fn across_groups_and_outside_the_queue_have_different_totals() {
    let d = fixture();
    let mut c = base(&d);
    emit(&d, 401, &[101, 201], 900, "succeeded");
    let r = read(&d, &c);
    assert_eq!(r["cross_group"]["tokens"], 900);
    assert_eq!(
        r["cross_group"]["metric_coverage"]["total_tokens"]["value"],
        900
    );
    assert_eq!(r["all"]["included"]["tokens"], 55800);
    for (i, n) in [(0, 18000), (1, 21600)] {
        let a = &r["groups"][i];
        assert_eq!(
            a["per_accepted"],
            json!({"numerator":n,"denominator":3,"lower_bound":true})
        );
        assert_eq!(a["warnings"], json!(["cross_group_unallocated"]));
        let amount = &a["included"]["metric_coverage"]["total_tokens"];
        assert_eq!(amount["state"], "lower_bound");
        assert_eq!(amount["value"], n);
        assert_eq!(amount["reasons"]["incomplete_selection"], 1);
    }
    assert_eq!(r["groups"][2]["included"]["tokens"], 15300);
    emit(&d, 402, &[101, 999], 1200, "succeeded");
    let r = read(&d, &c);
    assert_eq!(r["outside"]["tokens"], 1200);
    assert!(r["all"]["included"]["tokens"].is_null());
    assert_eq!(r["all"]["included"]["observed_tokens"], 55800);
    c["groups"][1]["token_basis"] = json!("other");
    c["groups"][2]["acceptance_rule"] = json!("v2");
    let r = read(&d, &c);
    assert!(r["all"]["included"]["observed_tokens"].is_null());
    let total = &r["all"]["included"]["metric_coverage"]["total_tokens"];
    assert_eq!(total["state"], "unknown");
    assert!(total.get("value").is_none());
    assert_eq!(total["reasons"]["token_basis_mismatch"], 1);
    assert!(r["all"]["p50_ms"].is_null());
    assert_eq!(r["groups"][2]["included"]["tokens"], 15300);
    for opt in ["--pretty", "--compact"] {
        let text = output(&d, &["report", "compare", "--cohort", FILE, opt]);
        for code in [
            "token_basis_mismatch",
            "acceptance_rule_mismatch",
            "outside_cohort",
            "cross_group_unallocated",
        ] {
            assert!(text.contains(code), "{text}");
        }
    }
}

#[test]
fn missing_members_open_members_and_mixed_clocks_do_not_meet_the_same_gates() {
    let d = fixture();
    let mut c = cohort(&["A"], vec![member(42, "A", 300), member(43, "A", 200)]);
    put(&d, IMPL, &super::implementation_with_origin());
    let row = &read(&d, &c)["all"];
    assert_eq!(row["with_runs"], 1);
    assert_eq!(
        row["per_accepted"],
        json!({"numerator":1500,"denominator":2,"lower_bound":true})
    );
    assert_eq!(row["p50_ms"], 200 * MIN);
    c["members"][1]["outcome"] = json!("open");
    c["members"][1]["first"] = json!("not_submitted");
    c["members"][1]["first_at_ms"] = Value::Null;
    c["members"][1]["outcome_ms"] = Value::Null;
    emit(&d, 33, &[43], 1200, "open");
    let row = &read(&d, &c)["all"];
    assert_eq!(row["open"], 1);
    assert_eq!(
        row["per_accepted"],
        json!({"numerator":2700,"denominator":1,"lower_bound":true})
    );
    c["members"][1]["outcome"] = json!("unknown");
    c["members"][1]["decision_ref"] = Value::Null;
    let row = &read(&d, &c)["all"];
    assert!(row["per_accepted"].is_null() && row["p50_ms"].is_null());
    assert_eq!(row["accepted"], 1);
    assert_eq!(row["unknown"], 1);
    let d = fixture();
    let mut c = cohort(&["A"], vec![member(42, "A", 300)]);
    c["scope"]["clock"] = Value::Null;
    put(&d, IMPL, &super::implementation_with_origin());
    put(&d, REVIEW, &sample(REVIEW));
    let row = &read(&d, &c)["all"];
    assert_eq!(
        row["per_accepted"],
        json!({"numerator":1500,"denominator":1,"lower_bound":true})
    );
    assert_eq!(row["delivery_ms"], json!([]));
    assert!(row["p50_ms"].is_null());
    assert!(row["no_commit_reviews"]["tokens"].is_null());
}

#[test]
fn tied_counters_use_the_same_joint_evidence_in_the_full_selection() {
    let d = fixture();
    let c = cohort(&["A"], vec![member(42, "A", 240)]);
    let at = (BASE + 323_000) as i64;
    for id in [IMPL, REVIEW] {
        let mut events: Vec<Value> = sample(IMPL)
            .replace(IMPL, id)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|v: &Value| {
                matches!(v["event_type"].as_str(), Some("run_started" | "run_ended"))
            })
            .collect();
        events.insert(1, json!(linked(id, TASK)));
        if id == IMPL {
            events.insert(2, json!(thread_reading(id, "tied", "zero", at - 1, 0, 0)));
        }
        events.insert(2, json!(thread_reading(id, "tied", id, at, 11, 3)));
        put(
            &d,
            id,
            &events
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    let report = |args: &[&str]| -> Value { serde_json::from_str(&output(&d, args)).unwrap() };
    let task = report(&["--json", "report", "task", TASK]);
    let breakdown = report(&["--json", "report", "breakdown", TASK, "--by", "all"]);
    let doctor = report(&["--json", "report", "doctor"]);
    let comparison = read(&d, &c);
    let totals = &task["metric_coverage"]["total_tokens"];
    assert_eq!(totals["value"], 14, "{totals}");
    for view in [
        &breakdown,
        &doctor,
        &comparison["all"]["included"],
        &comparison["groups"][0]["included"],
    ] {
        assert_eq!(&view["metric_coverage"]["total_tokens"], totals);
    }
    assert_eq!(comparison["all"]["included"]["observed_tokens"], 14);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn one_counter_stream_across_tasks_uses_projected_deltas_and_each_pr_once() {
    let d = fixture();
    let mut c = cohort(
        &["A", "B"],
        vec![member(42, "A", 240), member(43, "B", 180)],
    );
    for (n, id, input, output) in [(42, IMPL, 100, 50), (43, REVIEW, 180, 90)] {
        let mut events: Vec<Value> = sample(IMPL)
            .replace(IMPL, id)
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .filter(|v: &Value| {
                matches!(v["event_type"].as_str(), Some("run_started" | "run_ended"))
            })
            .collect();
        events.insert(1, json!(linked(id, &task(n))));
        if n == 42 {
            events.insert(
                2,
                json!(thread_reading(
                    id,
                    "stream",
                    "origin",
                    (BASE + 323_000) as i64,
                    0,
                    0
                )),
            );
        }
        events.insert(
            2,
            json!(thread_reading(
                id,
                "stream",
                id,
                (BASE + 323_000 + n as u64) as i64,
                input,
                output
            )),
        );
        put(
            &d,
            id,
            &events
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    pr(&d, 1, 42, Some(0));
    pr(&d, 2, 42, None);
    pr(&d, 3, 43, Some(2));
    pr(&d, 4, 44, Some(3));
    let r = read(&d, &c);
    assert_eq!(r["groups"][0]["included"]["observed_tokens"], 150);
    assert_eq!(r["groups"][1]["included"]["observed_tokens"], 120);
    assert_eq!(r["all"]["included"]["observed_tokens"], 270);
    assert_eq!(
        r["all"]["pr_rework"],
        json!({"zero_round_prs":1,"unknown_prs":1,"reworked_prs":1,"observed_rounds":2})
    );
    c["members"][1]["entry_ms"] = json!(BASE + 330_000);
    c["members"][1]["start_ms"] = json!(BASE + 330_000);
    let r = read(&d, &c);
    assert_eq!(r["all"]["included"]["observed_tokens"], 150);
    assert_eq!(r["outside"]["observed_tokens"], 120);
    assert_eq!(r["warnings"], json!(["different_follow_up"]));
    assert!(r["groups"][1]["per_accepted"].is_null());
}

#[test]
fn tree_requests_do_not_bind_models_to_the_parent_role() {
    let d = fixture();
    let mut c = cohort(&["A"], vec![member(42, "A", 240)]);
    c["scope"]["start_ms"] = json!(0);
    c["members"][0]["entry_ms"] = json!(0);
    let opus = "anthropic/claude-opus-5-5";
    let sonnet = "anthropic/claude-sonnet-5-5";
    let harness = "anthropic/claude-code/cli";
    c["groups"][0]["strategy"] = json!([
        {"role":"implementation", "harness":harness, "model":opus},
        {"role":"review", "harness":harness, "model":sonnet}
    ]);
    let mut parent = json!(started(IMPL));
    parent["harness_id"] = json!(harness);
    let mut child = json!(started_under(REVIEW, Some(IMPL)));
    child["harness_id"] = json!(harness);
    child["role"] = json!("review");
    let mut own = json!(message("own", 0, 8, 4).request(IMPL));
    own["raw_model_id"] = json!("claude-opus-5-5");
    let mut tree = json!(
        Message {
            sidechain: true,
            ..message("tree", 10, 4, 3)
        }
        .request(IMPL)
    );
    tree["raw_model_id"] = json!("claude-sonnet-5-5");
    let mut direct = json!(
        Message {
            session: "C",
            ..message("child", 20, 4, 3)
        }
        .request(REVIEW)
    );
    direct["raw_model_id"] = json!("claude-sonnet-5-5");
    put(
        &d,
        IMPL,
        &format!("{parent}\n{}\n{own}\n{tree}\n", json!(linked(IMPL, TASK))),
    );
    put(
        &d,
        REVIEW,
        &format!("{child}\n{}\n{direct}\n", json!(linked(REVIEW, TASK))),
    );

    let r = read(&d, &c);
    for row in [&r["all"], &r["groups"][0]] {
        assert_eq!(row["observed"].as_array().unwrap().len(), 2);
        assert_eq!(row["observed"][0]["role"], "implementation");
        assert_eq!(row["observed"][0]["model"], opus);
        assert_eq!(row["observed"][1]["role"], "review");
        assert_eq!(row["observed"][1]["model"], sonnet);
        assert_eq!(
            row["tree_observed"],
            json!([{"model":sonnet,"effort":"medium","kind":"request"}])
        );
        assert!(
            !row["warnings"]
                .as_array()
                .unwrap()
                .contains(&json!("plan_deviation"))
        );
    }
    c["groups"][0]["strategy"][0]["model"] = json!(sonnet);
    let r = read(&d, &c);
    assert!(
        r["groups"][0]["warnings"]
            .as_array()
            .unwrap()
            .contains(&json!("plan_deviation"))
    );
}

// Use the public example to synthesize a tree reading without source-level gaps.
fn tree_reading(d: &Path, id: &str, parent: Option<&str>) {
    let mut events = String::new();
    for line in sample(IMPL).replace(IMPL, id).lines() {
        let mut e: Value = serde_json::from_str(line).unwrap();
        match e["event_type"].as_str().unwrap() {
            "run_started" => {
                e["parent_run_id"] = json!(parent);
                e["harness_id"] = json!("openai/codex/desktop");
            }
            // The sample's CLI tool belongs to the original CLI source.
            // The synthetic tree below has only a Desktop reading.
            "tool_call_completed" => continue,
            "request_completed" => {
                let mut record = serde_json::from_value(e).unwrap();
                crate::support::cover_reading(&mut record, 1);
                e = json!(record);
                e["provenance"]["scope"] = json!("run_tree");
            }
            _ => {}
        }
        events.push_str(&format!("{e}\n"));
    }
    put(d, id, &events);
}

fn empty_review(d: &Path, id: &str, parent: Option<&str>, item: usize, gap: bool) {
    let mut events = String::new();
    for line in sample(REVIEW).replace(REVIEW, id).lines() {
        let mut e: Value = serde_json::from_str(line).unwrap();
        match e["event_type"].as_str().unwrap() {
            "run_started" => e["parent_run_id"] = json!(parent),
            "task_linked" => e = json!(linked(id, &task(item))),
            "run_ended" if !gap => {
                e["provenance"]["completeness"] = json!("complete");
                e["provenance"]
                    .as_object_mut()
                    .unwrap()
                    .remove("gap_reason");
            }
            _ => {}
        }
        events.push_str(&format!("{e}\n"));
    }
    put(d, id, &events);
}

#[test]
fn cyclic_parent_links_keep_the_tree_together_in_either_id_order() {
    let d = fixture();
    let c = cohort(
        &["A", "B"],
        vec![member(42, "A", 240), member(43, "B", 180)],
    );
    for (tree, child) in [(IMPL, REVIEW), (REVIEW, IMPL)] {
        tree_reading(&d, tree, Some(child));
        empty_review(&d, child, Some(tree), 43, false);
        let r = read(&d, &c);
        assert_eq!(r["cross_group"]["runs"], 2);
        assert_eq!(r["cross_group"]["tokens"], 1500);
        assert_eq!(r["all"]["included"], r["cross_group"]);
        for row in r["groups"].as_array().unwrap() {
            assert_eq!(row["included"]["runs"], 0);
            assert!(row["per_accepted"].is_null());
        }
    }
}

#[test]
fn tree_totals_distinguish_empty_children_from_missing_usage() {
    let d = fixture();
    let c = cohort(&["A"], vec![member(42, "A", 240)]);
    tree_reading(&d, IMPL, None);
    empty_review(&d, REVIEW, Some(IMPL), 42, false);
    let r = read(&d, &c);
    let b = super::breakdown::read(&d, TASK, &[]);
    assert_eq!(b["tokens"], 1500);
    assert_eq!(b["metric_coverage"]["total_tokens"]["state"], "exact");
    for row in [&r["all"], &r["groups"][0]] {
        assert_eq!(
            row["included"]["metric_coverage"]["total_tokens"],
            b["metric_coverage"]["total_tokens"]
        );
        assert_eq!(row["included"]["tokens"], b["tokens"]);
        assert_eq!(row["per_accepted"]["lower_bound"], false);
        assert_eq!(row["warnings"], json!([]));
        assert_eq!(
            row["no_commit_reviews"],
            json!({"runs":1,"tokens":null,"observed_tokens":null,"request_coverage":observed_only(0)})
        );
        assert_eq!(row["observed"][0]["role"], "implementation");
        assert_eq!(row["observed"][0]["harness"], "openai/codex/desktop");
        assert!(row["observed"][0]["model"].is_null());
        assert_eq!(row["tree_observed"][0]["model"], "openai/gpt-5.4");
    }
    // The same empty Run outside the tree, or an explicit gap inside it,
    // must still prevent an exact total.
    for (parent_id, gap) in [(None, false), (Some(IMPL), true)] {
        empty_review(&d, REVIEW, parent_id, 42, gap);
        let r = read(&d, &c);
        for row in [&r["all"], &r["groups"][0]] {
            assert!(row["included"]["tokens"].is_null());
            assert_eq!(row["included"]["observed_tokens"], 1500);
            assert_eq!(
                row["included"]["metric_coverage"]["total_tokens"]["state"],
                "lower_bound"
            );
            assert_eq!(
                row["included"]["metric_coverage"]["total_tokens"]["value"],
                1500
            );
            assert_eq!(row["per_accepted"]["lower_bound"], true);
            assert_eq!(
                row["warnings"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("partial_subtree_coverage")),
                gap
            );
        }
    }
}

#[test]
fn a_tree_snapshot_can_cover_a_child_and_proves_no_unassigned_remainder() {
    let d = fixture();
    tree_reading(&d, IMPL, None);
    let child = [
        started_under(REVIEW, Some(IMPL)),
        linked(REVIEW, TASK),
        message("child", 20, 4, 3).request(REVIEW),
    ];
    let rows = child.map(|e| json!(e).to_string()).join("\n");
    put(&d, REVIEW, &rows);
    let b = super::breakdown::read(&d, TASK, &["--by", "role"]);
    assert!(b["tokens"].is_null());
    assert_eq!(b["observed_tokens"], 1500);
    assert_eq!(b["metric_coverage"]["total_tokens"]["state"], "lower_bound");
    assert_eq!(b["metric_coverage"]["total_tokens"]["value"], 1500);
    assert_eq!(
        b["metric_coverage"]["total_tokens"]["reasons"]["partial_subtree_coverage"],
        1
    );
    let role = &b["by"]["role"];
    assert_eq!(role["reason"], "tree_overlap");
    assert_eq!(role["observed_attributed_tokens"], 7);
    assert!(role.get("observed_unattributed_tokens").is_none());
}

#[test]
fn direct_review_slice_does_not_borrow_an_ancestor_reading() {
    let d = fixture();
    let c = cohort(&["A"], vec![member(42, "A", 240), member(43, "A", 180)]);
    tree_reading(&d, IMPL, None);
    empty_review(&d, REVIEW, Some(IMPL), 42, false);
    emit(&d, 7, &[42, 43], 500, "succeeded");
    let r = read(&d, &c);
    for row in [&r["all"], &r["groups"][0]] {
        assert_eq!(row["included"]["tokens"], 2000);
        assert_eq!(
            row["no_commit_reviews"],
            json!({"runs":2,"tokens":null,"observed_tokens":500,"request_coverage":observed_only(0)})
        );
    }
}

#[test]
fn separate_subagent_and_child_deltas_keep_the_tree_allocation_boundary() {
    let d = fixture();
    let mut c = cohort(
        &["A", "B"],
        vec![member(42, "A", 240), member(43, "B", 180)],
    );
    c["scope"]["start_ms"] = json!(0);
    for m in c["members"].as_array_mut().unwrap() {
        m["entry_ms"] = json!(0);
    }
    let parent = [
        started(IMPL),
        linked(IMPL, TASK),
        message("own", 0, 8, 4).request(IMPL),
        Message {
            sidechain: true,
            ..message("tree", 10, 4, 3)
        }
        .request(IMPL),
    ];
    let child = [
        started_under(REVIEW, Some(IMPL)),
        linked(REVIEW, &task(43)),
        Message {
            session: "C",
            ..message("child", 20, 4, 3)
        }
        .request(REVIEW),
    ];
    for (id, events) in [(IMPL, &parent[..]), (REVIEW, &child[..])] {
        put(
            &d,
            id,
            &events
                .iter()
                .map(|e| json!(e).to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    let r = read(&d, &c);
    assert_eq!(r["all"]["included"]["observed_tokens"], 26);
    assert_eq!(r["all"]["included"]["request_coverage"], observed_only(3));
    assert_eq!(r["cross_group"]["request_coverage"], observed_only(3));
    assert_eq!(r["cross_group"]["observed_tokens"], 26);
    assert_eq!(r["cross_group"]["runs"], 2);
    for g in r["groups"].as_array().unwrap() {
        assert!(g["included"]["tokens"].is_null());
    }
    c["members"][1]["group"] = json!("A");
    let r = read(&d, &c);
    assert_eq!(r["groups"][0]["included"]["observed_tokens"], 26);
    assert_eq!(
        r["groups"][0]["included"]["request_coverage"],
        observed_only(3)
    );
    assert_eq!(r["cross_group"]["runs"], 0);
    assert!(
        !r["all"]["warnings"]
            .as_array()
            .unwrap()
            .contains(&json!("partial_subtree_coverage"))
    );
}

#[test]
fn undeclared_dataset_and_invalid_cohort_have_distinct_private_diagnostics() {
    let d = fixture();
    let args = [
        "report",
        "compare",
        "--cohort",
        "private-sentinel",
        "--db",
        "new.db",
    ];
    for code in ["invalid_cohort", "undeclared_dataset"] {
        let mut c = cohort(&["A"], vec![member(42, "A", 240)]);
        if code == "invalid_cohort" {
            c["schema_version"] = json!(2);
        } else {
            fs::write(
                d.join("data/v1/datasets.json"),
                r#"{"schema_version":1,"datasets":{}}"#,
            )
            .unwrap();
        }
        fs::write(d.join("private-sentinel"), c.to_string()).unwrap();
        let (en, zh) = if code == "invalid_cohort" {
            (
                "Check the cohort file and its declared snapshot.",
                "请核对队列文件及声明的快照。",
            )
        } else {
            (
                "Declare the dataset and its work item repository in datasets.json.",
                "请在 datasets.json 中声明数据集和工作项所属仓库。",
            )
        };
        for (locale, expected) in [
            ("en", format!("validation error: {code}: {en}")),
            ("zh-CN", format!("校验错误: {code}：{zh}")),
        ] {
            let plain = cli(&d, &[&["--lang", locale][..], &args].concat());
            assert_eq!(plain.status.code(), Some(2));
            assert!(plain.stdout.is_empty());
            assert_eq!(String::from_utf8(plain.stderr).unwrap().trim(), expected);
        }
        let out = cli(&d, &[&["--json"][..], &args].concat());
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap(),
            json!({
                "ok":false,"kind":"validation","error":code,
                "diagnostic_version":1,"code":code,"phase":"execute",
                "retry":"never","outcome":"failed","steps":{}
            })
        );
        assert!(!d.join("new.db").exists());
    }
}

#[test]
fn invalid_manifests_and_arguments_are_private_and_precede_cache_writes() {
    let d = fixture();
    let c = cohort(&["A"], vec![member(42, "A", 240)]);
    let args = ["report", "compare", "--cohort", FILE, "--db", "new.db"];
    for (pointer, v) in [
        ("/schema_version", json!(2)),
        ("/scope/dataset", json!("elsewhere")),
        ("/members/0/task_id", json!("gh:other/widget#42")),
        ("/members/0/task_id", json!("gh:example/widget#042")),
        ("/members/0/decision_ref", json!("../private-sentinel")),
        ("/members/0/first_ref", Value::Null),
        ("/members/0/group", json!("missing")),
        ("/members/0/entry_ms", json!(BASE + 60 * MIN)),
        ("/members/0/outcome_ms", json!(BASE + 720 * MIN)),
        ("/members/0/start_ms", json!(BASE + 241 * MIN)),
        ("/members/0/first_at_ms", json!(BASE + 241 * MIN)),
    ] {
        let mut bad = c.clone();
        *bad.pointer_mut(pointer).unwrap() = v;
        fs::write(d.join(FILE), bad.to_string()).unwrap();
        rejected(&d, &args, 2);
    }
    for key in ["members", "groups"] {
        let mut bad = c.clone();
        let item = c[key][0].clone();
        bad[key].as_array_mut().unwrap().push(item);
        fs::write(d.join(FILE), bad.to_string()).unwrap();
        rejected(&d, &args, 2);
    }
    for raw in [
        c.to_string().replacen('{', r#"{"schema_version":1,"#, 1),
        c.to_string().replacen('{', r#"{"private-sentinel":1,"#, 1),
    ] {
        fs::write(d.join(FILE), raw).unwrap();
        rejected(&d, &args, 2);
    }
    rejected(
        &d,
        &["report", "compare", "--cohort", "private-sentinel"],
        1,
    );
    rejected(
        &d,
        &[
            "report",
            "compare",
            "--cohort",
            FILE,
            "--cohort",
            "private-sentinel",
        ],
        2,
    );
    rejected(
        &d,
        &[
            "report",
            "compare",
            "--cohort",
            FILE,
            "--pretty",
            "--compact",
        ],
        2,
    );
    rejected(
        &d,
        &[
            "report",
            "compare",
            "--cohort",
            "",
            "--db",
            "private-sentinel",
        ],
        2,
    );
    let bad = cli(&d, &["report", "compare", "--cohort", FILE, "--minify"]);
    assert_eq!(bad.status.code(), Some(2));
    assert!(!d.join("new.db").exists());
}

#[test]
fn empty_cohort_is_empty_even_when_the_cache_already_contains_another_run() {
    let d = fixture();
    let mut c = cohort(&["A"], vec![member(42, "A", 240)]);
    put(&d, IMPL, &super::implementation_with_origin());
    assert_eq!(read(&d, &c)["all"]["included"]["observed_tokens"], 1500);
    c["members"] = json!([]);
    let r = read(&d, &c);
    assert_eq!(r["all"]["linked_runs"], 0);
    assert_eq!(r["all"]["observed"], json!([]));
    assert!(r["all"]["included"]["tokens"].is_null());
    assert!(r["all"]["per_accepted"].is_null());
}

#[test]
fn late_evidence_rejects_the_snapshot_and_rolls_back_the_cache() {
    let d = fixture();
    let c = cohort(&["A"], vec![member(42, "A", 240)]);
    put(&d, IMPL, &super::implementation_with_origin());
    assert_eq!(read(&d, &c)["all"]["included"]["observed_tokens"], 1500);
    put(
        &d,
        REVIEW,
        &sample(REVIEW).replace("1797242725027", &(BASE + 720 * MIN).to_string()),
    );
    rejected(
        &d,
        &["report", "compare", "--cohort", FILE, "--db", "test.db"],
        1,
    );
    let conn = rusqlite::Connection::open(d.join("test.db")).unwrap();
    assert_eq!(
        conn.query_row("SELECT count(*) FROM runs", [], |row| row.get::<_, u32>(0))
            .unwrap(),
        1
    );
}

#[test]
fn zero_exact_amount_and_fractional_bound_survive_both_text_modes() {
    let d = fixture();
    emit(&d, 1, &[42], 0, "succeeded");
    let mut c = cohort(&["A"], vec![member(42, "A", 10)]);
    let r = read(&d, &c);
    assert_eq!(
        r["all"]["per_accepted"],
        json!({"numerator":0,"denominator":1,"lower_bound":false})
    );
    assert!(r["repair_tokens"].is_null() && r["retry_tokens"].is_null());
    assert_eq!(r["rework_retry_evidence"], "no_links_in_run_details");
    emit(&d, 2, &[42], 5, "failed");
    c["members"]
        .as_array_mut()
        .unwrap()
        .push(member(43, "A", 20));
    let r = read(&d, &c);
    assert_eq!(
        r["all"]["per_accepted"],
        json!({"numerator":5,"denominator":2,"lower_bound":true})
    );
    for opt in ["--compact", "--pretty"] {
        let rendered = output(&d, &["report", "compare", "--cohort", FILE, opt]);
        assert!(
            rendered.contains("≥5/2") && rendered.contains("missing_run_evidence"),
            "{rendered}"
        );
        assert!(
            rendered.contains("no_links_in_run_details")
                || rendered.contains("no repair or retry links"),
            "{rendered}"
        );
    }
}

#[test]
fn a_tree_crossing_an_unlinked_intermediate_does_not_double_count_exposure() {
    let d = fixture();
    let mut c = cohort(&["A"], vec![member(42, "A", 240)]);
    c["scope"]["start_ms"] = json!(0);
    c["members"][0]["entry_ms"] = json!(0);
    let middle = crate::support::run(28);
    let parent = [
        started(IMPL),
        linked(IMPL, TASK),
        message("own", 0, 8, 4).request(IMPL),
        Message {
            sidechain: true,
            ..message("tree", 10, 4, 3)
        }
        .request(IMPL),
    ];
    let child = [
        started_under(REVIEW, Some(&middle)),
        linked(REVIEW, TASK),
        Message {
            session: "C",
            ..message("child", 20, 4, 3)
        }
        .request(REVIEW),
    ];
    let other = [
        started_under(&middle, Some(IMPL)),
        linked(&middle, &task(43)),
    ];
    for (id, events) in [
        (IMPL, &parent[..]),
        (REVIEW, &child[..]),
        (middle.as_str(), &other[..]),
    ] {
        put(
            &d,
            id,
            &events
                .iter()
                .map(|e| json!(e).to_string())
                .collect::<Vec<_>>()
                .join("\n"),
        );
    }
    let r = read(&d, &c);
    assert_eq!(r["outside"]["runs"], 2);
    assert_eq!(r["outside"]["observed_tokens"], 26);
    assert_eq!(r["all"]["included"]["runs"], 0);
    assert!(r["all"]["per_accepted"].is_null());
}

#[test]
fn overflowing_aggregate_is_a_redacted_failure() {
    let d = fixture();
    let c = cohort(&["A"], vec![member(42, "A", 10)]);
    for i in 1..=3 {
        emit(&d, i, &[42], 7_000_000_000_000_000_000, "succeeded");
    }
    fs::write(d.join(FILE), c.to_string()).unwrap();
    rejected(&d, &["report", "compare", "--cohort", FILE], 1);
}
