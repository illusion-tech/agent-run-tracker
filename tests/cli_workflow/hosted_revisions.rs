//! Native observations are append-only. The first measurement is never rewritten.
use super::super::{ANTI, ag};
use super::*;

fn snapshot(w: &Workspace, id: &str, input: Option<u64>, output: Option<u64>, revision: Value) {
    let mut proof = ag(id);
    proof["schema_version"] = json!(2);
    proof["requests"][0]["usage_revision"] = revision;
    let mut step: Value = serde_json::from_str(ANTI).unwrap();
    step["input_tokens"] = json!(input);
    step["output_tokens"] = json!(output);
    fs::write(w.tree.join("ag.json"), proof.to_string()).unwrap();
    fs::write(w.tree.join("ag.jsonl"), step.to_string()).unwrap();
}

fn update(w: &Workspace, id: &str) -> Value {
    let inspect = success(collect(w, id, AG, None));
    let token = inspect["selection"].as_str();
    let result = success(collect(w, id, AG, token));
    assert_eq!(result["events_written"], 1, "{result}");
    assert_eq!(success(collect(w, id, AG, token))["events_written"], 0);
    let u = &inspect["binding"]["usage_observations"][0];
    assert!(u["id"].is_string(), "{inspect}");
    u["id"].clone()
}

#[test]
fn a21_native_partial_fields_merge_in_both_orders_and_revisions_retire_only_their_target() {
    for reverse in [false, true] {
        let (w, id) = started("hosted-usage");
        let partial = (Some(300), None);
        let rest = (None, Some(100));
        let (first, second) = if reverse {
            (rest, partial)
        } else {
            (partial, rest)
        };
        snapshot(&w, &id, first.0, first.1, Value::Null);
        ingest(&w, &id, AG);
        close(&w);
        append(&w, &id, &inventory(&w, &id, vec![child()]));
        let path = w.runs().join(format!("{id}.jsonl"));
        append(&w, &id, &super::work::gemini());
        let frozen = fs::read(&path).unwrap();
        let initial = task(&w);
        assert_eq!(initial["request_coverage"]["exact_request_count"], 1);
        assert!(initial["total_tokens"].is_null());
        if !reverse {
            assert_eq!(initial["observed_input_tokens"], 300);
        }
        snapshot(&w, &id, second.0, second.1, Value::Null);
        update(&w, &id);
        let full = task(&w);
        assert_eq!(full["total_tokens"], 400, "{full}");
        assert!(!full.to_string().contains("missing_usage"), "{full}");
        let mut keys = vec![];
        for n in [0, 120] {
            snapshot(&w, &id, Some(300), Some(n), Value::Null);
            keys.push(update(&w, &id));
            let disputed = task(&w);
            assert_eq!(disputed["input_tokens"], 300);
            assert!(disputed["output_tokens"].is_null());
            assert_eq!(
                disputed["model_evidence"]["usage_conflicts"]["output_tokens"],
                1
            );
        }
        for (i, key) in keys.iter().enumerate() {
            snapshot(
                &w,
                &id,
                Some(300),
                Some(100),
                json!({"sequence":i+1,"replaces":{"observation":key}}),
            );
            update(&w, &id);
            if i == 0 {
                assert!(task(&w)["total_tokens"].is_null());
            }
        }
        rebuild(&w);
        let recovered = task(&w);
        assert_eq!(recovered["request_coverage"], full["request_coverage"]);
        assert_eq!(recovered["total_tokens"], 400);
        assert_eq!(recovered["model_evidence"], full["model_evidence"]);
        assert_eq!(recovered["member_work"]["assigned"]["tokens"], 400);
        assert_eq!(
            recovered["member_work"]["assigned"],
            full["member_work"]["assigned"]
        );
        assert_eq!(
            recovered["member_work"]["analysis"]["by_reported_model"]["google/gemini-4-neon"]["tokens"],
            400
        );
        let all = fs::read_to_string(path).unwrap();
        assert!(all.as_bytes().starts_with(&frozen));
        assert!(!all.contains("private-") && !all.contains("sel_"));
    }
}

#[test]
fn a21_more_or_less_complete_native_snapshots_never_reopen_or_double_a_request() {
    for full_first in [false, true] {
        let (w, id) = started("hosted-native-superset");
        snapshot(&w, &id, Some(300), full_first.then_some(100), Value::Null);
        ingest(&w, &id, AG);
        close(&w);
        append(&w, &id, &inventory(&w, &id, vec![child()]));
        snapshot(
            &w,
            &id,
            Some(300),
            (!full_first).then_some(100),
            Value::Null,
        );
        update(&w, &id);
        rebuild(&w);
        let r = task(&w);
        assert_eq!(r["total_tokens"], 400);
        assert_eq!(r["request_coverage"]["exact_request_count"], 1);
    }
}

#[test]
fn a21_replacing_an_original_requires_a_complete_native_revision_and_the_same_step() {
    let (w, id) = started("hosted-native-revision");
    snapshot(&w, &id, Some(300), Some(0), Value::Null);
    ingest(&w, &id, AG);
    let revision = json!({"sequence":1,"replaces":"native"});
    snapshot(&w, &id, None, Some(100), revision.clone());
    reject(collect(&w, &id, AG, None), "incomplete_usage_revision");
    snapshot(&w, &id, Some(300), Some(100), revision.clone());
    fs::write(
        w.tree.join("ag.jsonl"),
        ANTI.replace("gemini-4-neon-medium", "other-model"),
    )
    .unwrap();
    reject(collect(&w, &id, AG, None), "invalid_usage_revision");
    snapshot(&w, &id, Some(300), Some(100), revision);
    let key = update(&w, &id);
    snapshot(
        &w,
        &id,
        Some(300),
        Some(120),
        json!({"sequence":1,"replaces":{"observation":key}}),
    );
    reject(collect(&w, &id, AG, None), "invalid_usage_revision");
    close(&w);
    rebuild(&w);
    assert_eq!(task(&w)["total_tokens"], 400);
}

#[test]
fn s08_zero_work_and_unexpected_members_require_an_explicit_inventory_revision() {
    for reverse in [false, true] {
        let (w, id) = started("hosted-inventory");
        fs::write(w.tree.join("cx.jsonl"), CODEX.replace("300", "100")).unwrap();
        fs::write(
            w.tree.join("ag.jsonl"),
            ANTI.replace("500", "0").replace("100", "0"),
        )
        .unwrap();
        close(&w);
        let full = inventory(&w, &id, vec![root(), child()]);
        let mut third = child();
        third["step_index"] = json!(4);
        let mut rival = inventory(&w, &id, vec![root(), third.clone()]);
        rival["inventory_id"] = json!("private-rival");
        let check = |count, exact: Value, complete: bool| {
            let r = task(&w);
            let expected = if complete { json!(200) } else { Value::Null };
            assert_eq!(r["total_tokens"], expected, "{r}");
            assert_eq!(r["member_work"]["total_tokens"], expected, "{r}");
            assert_eq!(r["request_coverage"]["observed_request_count"], count);
            assert_eq!(r["request_coverage"]["exact_request_count"], exact);
        };
        ingest(&w, &id, CX);
        check(1, Value::Null, true);
        if reverse {
            append(&w, &id, &rival);
        }
        append(&w, &id, &full);
        check(1, Value::Null, false);
        ingest(&w, &id, AG);
        check(2, if reverse { Value::Null } else { json!(2) }, !reverse);
        if !reverse {
            append(&w, &id, &rival);
        }
        rebuild(&w);
        check(2, Value::Null, false);
        assert_eq!(
            task(&w)["request_coverage"]["gaps"],
            json!(["conflicting_manifests"])
        );
        let revision = |old: &str, new: &str, mut item: Value| {
            item["supersedes"] = json!(old);
            item["inventory_id"] = json!(new);
            item
        };
        reject(
            evidence(
                &w,
                &id,
                &revision("private-none", "private-x", full.clone()),
                None,
            ),
            "unknown_inventory_predecessor",
        );
        reject(
            evidence(
                &w,
                &id,
                &revision("private-book", "private-book", full.clone()),
                None,
            ),
            "conflicting_inventory_identity",
        );
        append(
            &w,
            &id,
            &revision("private-rival", "private-fixed", full.clone()),
        );
        check(2, json!(2), true);
        let mut proof = ag(&id);
        for key in ["from", "to"] {
            proof[key] = json!(4);
        }
        proof["requests"][0]["position"] = json!(4);
        fs::write(
            w.tree.join("ag.jsonl"),
            ANTI.replace("\"step_index\":3", "\"step_index\":4")
                .replace("500", "0")
                .replace("100", "0"),
        )
        .unwrap();
        super::members::ingest_child(&w, &id, "child-1", proof);
        check(3, Value::Null, true);
        let all = inventory(&w, &id, vec![root(), child(), third]);
        append(
            &w,
            &id,
            &revision("private-book", "private-three", all.clone()),
        );
        check(3, Value::Null, true);
        append(&w, &id, &revision("private-fixed", "private-complete", all));
        rebuild(&w);
        check(3, json!(3), true);
    }
}

fn link_measurement(w: &Workspace, id: &str, requests: bool) -> Value {
    let dir = w.data.join("data/v1/repos/demo/prs/0000-0999");
    fs::create_dir_all(&dir).unwrap();
    let task = work_item("one");
    let pr = json!({"schema_version":1,"repo":"demo","pr_number":7,"task_id":task,"merged":true,"review_rework_rounds":1,"first_review_passed":false,"commit_mappings":[]});
    fs::write(dir.join("pr-7.json"), pr.to_string()).unwrap();
    let scope = if requests {
        let report = success(command(w, &["report", "links", &task, "--run", id]));
        let reference = report["candidates"][0]["reference"].as_str().unwrap();
        json!({"kind":"requests","refs":[reference]})
    } else {
        json!({"kind":"run"})
    };
    let links = json!({"schema_version":1,"repo":"demo","task_id":task,"links":[
        {"id":"101","run":id,"kind":"repair","scope":scope,"source":{"kind":"github_review","pr":7,"round":1,"id":"7001"}}]});
    fs::write(w.tree.join("links.json"), links.to_string()).unwrap();
    success(command(w, &["sync", "links", "--file", "links.json"]));
    success(command(w, &["report", "links", &task]))["links"][0]["binding"].clone()
}

#[test]
fn link_amounts_follow_revisions_and_conflicts_without_rebinding() {
    for (requests, late, conflict, codex) in [
        (false, false, false, false),
        (true, false, false, false),
        (false, true, false, false),
        (false, false, true, false),
        (true, false, true, false),
        (false, false, true, true),
    ] {
        let (w, id) = started("link-revision");
        if codex {
            ingest(&w, &id, CX);
        } else {
            snapshot(&w, &id, Some(300), Some(200), Value::Null);
            ingest(&w, &id, AG);
        }
        close(&w);
        let binding = (!late).then(|| link_measurement(&w, &id, requests));
        if codex {
            append(&w, &id, &amount(200));
        } else {
            let revision = if conflict {
                Value::Null
            } else {
                json!({"sequence":1,"replaces":"native"})
            };
            snapshot(&w, &id, Some(300), Some(100), revision);
            update(&w, &id);
        }
        let binding = binding.unwrap_or_else(|| link_measurement(&w, &id, requests));
        rebuild(&w);
        let expected = if conflict { Value::Null } else { json!(400) };
        let current = task(&w);
        assert_eq!(current["total_tokens"], expected);
        let report = success(command(
            &w,
            &["report", "links", &work_item("one"), "--run", &id],
        ));
        let link = &report["links"][0];
        assert_eq!(link["status"], "active");
        assert_eq!(link["binding"], binding);
        assert!(binding.is_string());
        let split = success(command(&w, &["report", "breakdown", &work_item("one")]));
        for subtotal in [
            &link["subtotal"],
            &report["linked"]["union"],
            &split["linked"]["union"],
        ] {
            assert_eq!(subtotal["tokens"], expected, "{subtotal}");
            if conflict {
                assert_eq!(
                    subtotal["observed_tokens"],
                    current["observed_input_tokens"].as_u64().unwrap()
                        + current["observed_output_tokens"].as_u64().unwrap(),
                    "{subtotal}"
                );
            }
        }
        assert_eq!(report["candidates"][0]["tokens"], expected);
    }
}
