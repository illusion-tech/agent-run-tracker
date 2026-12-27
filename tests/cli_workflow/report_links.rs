//! All inputs are generated locally. Exercise the public CLI, including refusal paths.
use super::{DIR, IMPL, REVIEW, TASK, cli, fixture, output, put, sample};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
};

const B: &str = "run_01m9t077rddcfmcdtb0r000003";
const FILE: &str = "data/v1/repos/demo/tasks/0000-0999/links-42.json";
const PR: &str = "data/v1/repos/demo/prs/0000-0999/pr-7.json";

fn read(d: &Path, args: &[&str]) -> Value {
    let mut cmd = vec!["--json"];
    cmd.extend_from_slice(args);
    serde_json::from_str(&output(d, &cmd)).unwrap()
}

fn write(d: &Path, name: &str, v: &Value) {
    let path = d.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, v.to_string()).unwrap();
}

fn setup() -> PathBuf {
    let d = pr_fixture();
    put(&d, IMPL, &sample(IMPL));
    put(&d, REVIEW, &sample(REVIEW));
    d
}

fn pr_fixture() -> PathBuf {
    let d = fixture();
    write(
        &d,
        PR,
        &json!({"schema_version":1,"repo":"demo","pr_number":7,"task_id":TASK,"merged":true,
        "review_rework_rounds":1,"first_review_passed":false,"commit_mappings":[]}),
    );
    d
}

fn restore(d: &Path, task: &str, run: &str) {
    restore_as(d, task, run, "minimax/minimax-code/desktop");
}

fn restore_as(d: &Path, task: &str, run: &str, harness: &str) {
    read(
        d,
        &[
            "run",
            "restore",
            "--run",
            run,
            "--year-month",
            "2026-12",
            "--task",
            task,
            "--role",
            "implementation",
            "--harness",
            harness,
            "--harness-version",
            "example",
            "--started-at-ms",
            "1797242450000",
            "--ended-at-ms",
            "1797242510000",
            "--status",
            "succeeded",
        ],
    );
}

fn import_requests(d: &Path, usage: &[(u64, u64, u64)]) {
    restore(d, TASK, B);
    write(
        d,
        "manifest.json",
        &json!({"schemaVersion":1,"sessionId":format!("mvs_{}","2".repeat(32))}),
    );
    let mut rows = String::new();
    for (i, &(input, output, read)) in usage.iter().enumerate() {
        let row = json!({"message_id":format!("msg_fixture_{i:04}"),"turn_id":format!("turn_fixture_{i}"),
            "message":{"role":"assistant","api":"anthropic-messages","provider":"minimax","model":"MiniMax-M4",
            "responseId":format!("resp_fixture_{i:04}"),"stopReason":"stop","timestamp":1797242450000_u64+13000*(i as u64+1),
            "usage":{"input":input,"output":output,"cacheRead":read,"cacheWrite":0,"totalTokens":input+read+output},"content":[]}});
        rows.push_str(&format!("{row}\n"));
    }
    fs::write(d.join("messages.jsonl"), rows).unwrap();
    read(
        d,
        &[
            "ingest",
            "mcode",
            "--file",
            "messages.jsonl",
            "--producer-id",
            "prod_01m9t077mgftpd8f0vn49n2v94",
            "--year-month",
            "2026-12",
            "--run",
            B,
        ],
    );
}

fn prepare_requests(d: &Path) -> Vec<String> {
    import_requests(d, &[(160, 40, 0), (120, 30, 0), (200, 50, 0)]);
    let data = read(d, &["report", "links", TASK, "--run", B]);
    let rows = data["candidates"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    [200, 150, 250]
        .iter()
        .map(|n| {
            let s = rows.iter().find(|r| r["tokens"] == *n).unwrap()["reference"]
                .as_str()
                .unwrap();
            assert!(s.starts_with("q_") && s.len() == 66);
            s.to_owned()
        })
        .collect()
}

fn batch(links: Value) -> Value {
    json!({"schema_version":1,"repo":"demo","task_id":TASK,"links":links})
}
fn repair(run: &str) -> Value {
    json!({"id":"101","run":run,"kind":"repair","scope":{"kind":"run"},"source":{"kind":"github_review","pr":7,"round":1,"id":"7001"}})
}
fn retry(run: &str, previous: &str) -> Value {
    json!({"id":"102","kind":"retry","run":run,"scope":{"kind":"run"},"previous_run":previous,"source":{"kind":"local_record","id":"1002"}})
}
fn sync(d: &Path, v: &Value, extra: &[&str]) -> Value {
    write(d, "batch.json", v);
    let mut args = vec!["sync", "links", "--file", "batch.json"];
    args.extend_from_slice(extra);
    read(d, &args)
}
fn reject(d: &Path, v: &Value, expected: &str) {
    let before = fs::read(d.join(FILE)).ok();
    write(d, "batch.json", v);
    let out = cli(d, &["--json", "sync", "links", "--file", "batch.json"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty());
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["error"], expected, "{diag}");
    assert!(!diag.to_string().contains("PRIVATE"));
    assert_eq!(before, fs::read(d.join(FILE)).ok());
}

fn revoke(d: &Path, task: &str) {
    let report = read(d, &["report", "links", task]);
    let mut fix = batch(json!([]));
    fix["task_id"] = json!(task);
    fix["revocations"] = json!([{"link_id":"101","binding":report["links"][0]["binding"]}]);
    sync(d, &fix, &[]);
}

fn base_failure(d: &Path, base: &str, code: &str) {
    assert_eq!(read(d, &["validate", "."])["ok"], true);
    let out = cli(d, &["--json", "validate", ".", "--base", base]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(result["errors"].to_string().contains(code), "{result}");
}

fn check_link_baseline(d: &Path) -> String {
    let mut claim = batch(json!([repair(IMPL)]));
    claim["decisions"] =
        json!([{"link_id":"101","result":"accepted","source":{"kind":"check_run","id":"8001"}}]);
    sync(d, &claim, &[]);
    let path = d.join(FILE);
    let saved = fs::read(&path).unwrap();
    let unrelated = d.join("misc/0000-0999/links-42.json");
    fs::create_dir_all(unrelated.parent().unwrap()).unwrap();
    fs::write(&unrelated, &saved).unwrap();
    let base = crate::validate_base::commit(d, "review accepted");
    fs::remove_file(unrelated).unwrap();
    claim["decisions"][0]["source"]["id"] = json!("8002");
    sync(d, &claim, &[]);
    assert_eq!(read(d, &["validate", ".", "--base", &base])["ok"], true);
    let mut record: Value = serde_json::from_slice(&saved).unwrap();
    record["decisions"] = json!([]);
    write(d, FILE, &record);
    base_failure(d, &base, "link_record_rewritten");
    fs::remove_file(&path).unwrap();
    base_failure(d, &base, "record_file_removed");
    fs::write(path, saved).unwrap();
    base
}

#[test]
fn baseline_preserves_link_decisions() {
    let d = setup();
    crate::run_git(&d, &["init", "-q"]);
    check_link_baseline(&d);
}

#[cfg(unix)]
#[test]
fn baseline_preserves_archived_links_even_if_the_entry_moves_or_disappears() {
    use std::os::unix::fs::symlink;
    let root = crate::temp_dir("archived-links");
    crate::run_git(&root, &["init", "-q"]);
    let d = root.join("nested ledger");
    fs::rename(setup(), &d).unwrap();
    let entry = d.join("data/v1/repos/demo/tasks");
    let archive = d.join("archive/reviews");
    fs::create_dir_all(&archive).unwrap();
    symlink("../../../../archive/reviews", &entry).unwrap();
    let base = check_link_baseline(&d);

    // An entry removed only from the index will vanish on checkout.
    crate::run_git(&d, &["rm", "--cached", "data/v1/repos/demo/tasks"]);
    base_failure(&d, &base, "record_file_removed");
    crate::run_git(&d, &["add", "data/v1/repos/demo/tasks"]);

    // Redirecting the logical path must not hide the old, still tracked file.
    fs::remove_file(&entry).unwrap();
    fs::create_dir_all(d.join("archive/next")).unwrap();
    symlink("../../../../archive/next", &entry).unwrap();
    base_failure(&d, &base, "record_file_removed");
    fs::remove_file(&entry).unwrap();
    fs::rename(archive, &entry).unwrap();
    crate::validate_base::commit(&d, "move links back");
    base_failure(&d, &base, "record_file_removed");
}

#[cfg(unix)]
#[test]
fn archived_links_are_held_through_a_chain_of_entries() {
    use std::os::unix::fs::symlink;
    let d = setup();
    crate::run_git(&d, &["init", "-q"]);
    fs::create_dir_all(d.join("archive/reviews")).unwrap();
    symlink("reviews", d.join("archive/current")).unwrap();
    symlink(
        "../../../../archive/current",
        d.join("data/v1/repos/demo/tasks"),
    )
    .unwrap();
    let base = check_link_baseline(&d);
    crate::run_git(&d, &["rm", "--cached", "archive/current"]);
    base_failure(&d, &base, "record_file_removed");
}

#[test]
fn review_round_can_only_change_after_revoking_the_old_binding() {
    let d = setup();
    let mut pr: Value = serde_json::from_slice(&fs::read(d.join(PR)).unwrap()).unwrap();
    pr["review_rework_rounds"] = json!(2);
    write(&d, PR, &pr);
    sync(&d, &batch(json!([repair(IMPL)])), &[]);
    let old = read(&d, &["report", "links", TASK]);
    let mut change = batch(json!([repair(IMPL)]));
    change["links"][0]["id"] = json!("103");
    change["links"][0]["source"]["round"] = json!(2);
    reject(&d, &change, "review_conflict");
    change["revocations"] = json!([{"link_id":"101","binding":old["links"][0]["binding"]}]);
    assert_eq!(sync(&d, &change, &[])["added"], 2);
    assert_eq!(read(&d, &["validate", "."])["ok"], true);
}

fn review_task(d: &Path, task: &str, run: &str, number: u64) -> Value {
    restore(d, task, run);
    let mut pr: Value = serde_json::from_slice(&fs::read(d.join(PR)).unwrap()).unwrap();
    pr["task_id"] = json!(task);
    pr["pr_number"] = json!(number);
    write(d, &PR.replace("pr-7", &format!("pr-{number}")), &pr);
    let mut v = batch(json!([repair(run)]));
    v["task_id"] = json!(task);
    v["links"][0]["source"]["pr"] = json!(number);
    v
}

#[test]
fn review_bindings_span_tasks_and_revocation_allows_correction() {
    let d = setup();
    let other = "gh:example/widget#43";
    let second = review_task(&d, other, B, 8);
    sync(&d, &batch(json!([repair(IMPL)])), &[]);
    let original = fs::read(d.join(FILE)).unwrap();
    let other_file = d.join(FILE.replace("links-42", "links-43"));
    reject(&d, &second, "review_conflict");
    let preview = cli(
        &d,
        &[
            "--json",
            "sync",
            "links",
            "--file",
            "batch.json",
            "--dry-run",
        ],
    );
    assert_eq!(preview.status.code(), Some(2));
    assert_eq!(
        serde_json::from_slice::<Value>(&preview.stderr).unwrap()["error"],
        "review_conflict"
    );
    assert!(!other_file.exists());

    // Independently valid files can meet through Git, bypassing the writer.
    fs::remove_file(d.join(FILE)).unwrap();
    sync(&d, &second, &[]);
    let saved = fs::read(&other_file).unwrap();
    fs::remove_file(&other_file).unwrap();
    let third = "gh:example/widget#44";
    let claim = review_task(&d, third, "run_01m9t077rddcfmcdtb0r000004", 9);
    sync(&d, &claim, &[]);
    fs::write(other_file, saved).unwrap();
    fs::write(d.join(FILE), original).unwrap();
    let invalid = cli(&d, &["--json", "validate", "."]);
    assert_eq!(invalid.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&invalid.stdout).contains("review_conflict"));
    let rebuild = cli(&d, &["sync", "rebuild", "--db", "proof.db"]);
    assert!(!rebuild.status.success());
    assert!(String::from_utf8_lossy(&rebuild.stderr).contains("review_conflict"));

    // One task per batch. A correction must be possible even when the
    // two remaining claims still conflict and block new assertions.
    revoke(&d, third);
    assert_eq!(cli(&d, &["validate", "."]).status.code(), Some(2));
    reject(&d, &second, "review_conflict");
    revoke(&d, TASK);
    assert_eq!(sync(&d, &second, &[])["duplicates"], 1);
    assert_eq!(read(&d, &["validate", "."])["ok"], true);
    output(&d, &["sync", "rebuild", "--db", "proof.db"]);
    for (task, status) in [(TASK, "revoked"), (other, "active")] {
        assert_eq!(
            read(&d, &["report", "links", task])["links"][0]["status"],
            status
        );
    }
}

#[test]
fn compare_points_to_link_status_even_when_all_links_were_revoked() {
    use super::compare::{cohort, member};
    let d = setup();
    let args = ["report", "compare", "--cohort", "cohort.json"];
    write(
        &d,
        "cohort.json",
        &cohort(&["A"], vec![member(42, "A", 240)]),
    );
    assert_eq!(
        read(&d, &args)["rework_retry_evidence"],
        "no_links_in_run_details"
    );
    sync(&d, &batch(json!([repair(IMPL)])), &[]);
    revoke(&d, TASK);
    assert_eq!(
        read(&d, &["report", "links", TASK])["links"][0]["status"],
        "revoked"
    );
    assert_eq!(
        read(&d, &["report", "breakdown", TASK])["rework_retry_evidence"],
        "no_active_links"
    );
    let report = read(&d, &args);
    assert_eq!(report["rework_retry_evidence"], "task_links_not_aggregated");
    assert!(report["repair_tokens"].is_null() && report["retry_tokens"].is_null());
    let pretty = output(&d, &args);
    assert!(
        pretty.contains("report links") && !pretty.contains("linked subtotals"),
        "{pretty}"
    );
}

#[test]
fn overlapping_requests_are_counted_once_and_partial_time_is_unknown() {
    let d = setup();
    let ids = prepare_requests(&d);
    let original = read(&d, &["report", "breakdown", TASK]);
    assert!(original.get("linked").is_none());
    let mut repair = repair(B);
    repair["scope"] = json!({"kind":"requests","refs":[ids[0],ids[1],ids[1]]});
    let mut retry = retry(B, IMPL);
    retry["scope"] = json!({"kind":"requests","refs":[ids[1],ids[2]]});
    let mut batch = batch(json!([repair, retry]));
    batch["decisions"] =
        json!([{"link_id":"102","result":"accepted","source":{"kind":"check_run","id":"8012"}}]);
    let preview = sync(&d, &batch, &["--dry-run"]);
    assert!(!d.join(FILE).exists());
    let result = sync(
        &d,
        &batch,
        &["--expect", preview["preview"].as_str().unwrap()],
    );
    assert_eq!(result["added"], 3);
    assert_eq!(result["linked"], preview["linked"]);
    let bytes = fs::read(d.join(FILE)).unwrap();
    batch["links"].as_array_mut().unwrap().reverse();
    assert_eq!(sync(&d, &batch, &[])["duplicates"], 3);
    assert_eq!(fs::read(d.join(FILE)).unwrap(), bytes);
    let detail = read(&d, &["report", "links", TASK]);
    assert_eq!(detail["links"][1]["verdict"], "accepted");
    assert!(!detail.to_string().contains("q_"));
    let report = read(&d, &["report", "breakdown", TASK, "--db", "proof.db"]);
    assert_eq!(report["observed_tokens"], original["observed_tokens"]);
    assert_eq!(report["pr_rework"], original["pr_rework"]);
    assert!(report["retry_tokens"].is_null());
    assert_eq!(report["linked"], detail["linked"]);
    for (name, n) in [
        ("repair", 350),
        ("retry", 400),
        ("both", 150),
        ("union", 600),
    ] {
        assert_eq!(report["linked"][name]["tokens"], n);
        assert!(report["linked"][name]["wall_ms"].is_null());
    }
    assert_eq!(report, read(&d, &["report", "breakdown", TASK, "--minify"]));
    for flag in ["--pretty", "--compact"] {
        let s = output(&d, &["report", "breakdown", TASK, flag]);
        for token in ["350", "400", "150", "600", "partial_scope"] {
            assert!(s.contains(token), "{s}");
        }
        assert!(!s.contains("q_"));
        let s = output(&d, &["report", "links", TASK, "--run", B, flag]);
        assert!(s.contains(&ids[1]) && s.contains("accepted"));
    }
    assert_eq!(read(&d, &["validate", "."])["ok"], true);
}

#[test]
fn entire_incomplete_run_and_absent_measurement_preserve_bounds() {
    let d = setup();
    prepare_requests(&d);
    let mut second = repair(B);
    second["id"] = json!("103");
    second["source"] = json!({"kind":"independent_review","id":"900","run":REVIEW});
    let v = batch(json!([repair(B), second, retry(B, IMPL)]));
    let result = sync(&d, &v, &[]);
    for name in ["repair", "retry", "both", "union"] {
        let t = &result["linked"][name];
        assert!(t["tokens"].is_null());
        assert_eq!(t["observed_tokens"], 600);
        assert_eq!(t["wall_ms"], 60000);
    }
    let mut other = repair(IMPL);
    other["id"] = json!("104");
    other["scope"] = json!({"kind":"unmeasured"});
    let result = sync(&d, &batch(json!([other])), &[]);
    assert_eq!(result["linked"]["unmeasured_links"], 1);
    assert_eq!(result["linked"]["union"]["observed_wall_ms"], 60000);
    assert!(result["linked"]["union"]["wall_ms"].is_null());
}

#[test]
fn wall_bound_without_tokens_is_still_a_linked_subtotal() {
    let d = setup();
    restore(&d, TASK, B);
    let mut other = repair(IMPL);
    other["id"] = json!("103");
    other["scope"] = json!({"kind":"unmeasured"});
    sync(&d, &batch(json!([repair(B), other])), &[]);
    let report = read(&d, &["report", "breakdown", TASK]);
    let union = &report["linked"]["union"];
    for field in ["tokens", "observed_tokens", "wall_ms"] {
        assert_eq!(union[field], Value::Null);
    }
    assert_eq!(union["observed_wall_ms"], 60000);
    assert_eq!(report["rework_retry_evidence"], "linked_subtotals");
}

#[test]
fn link_read_and_write_share_private_dataset_diagnostics() {
    let d = setup();
    let path = d.join("data/v1/datasets.json");
    let v = batch(json!([repair(IMPL)]));
    for (data, code) in [
        (Some("PRIVATE"), "invalid_dataset"),
        (None, "wrong_task"),
        (
            Some(r#"{"schema_version":1,"datasets":{"other":{"work_items":"gh:example/widget"}}}"#),
            "wrong_task",
        ),
        (
            Some(r#"{"schema_version":1,"datasets":{"demo":{"work_items":"gh:example/PRIVATE"}}}"#),
            "wrong_task",
        ),
    ] {
        if let Some(data) = data {
            fs::write(&path, data).unwrap();
        } else {
            fs::remove_file(&path).unwrap();
        }
        reject(&d, &v, code);
        let out = cli(&d, &["--json", "report", "links", TASK, "--db", "proof.db"]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty());
        let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diag["error"], code);
        assert!(!diag.to_string().contains("PRIVATE"));
        assert!(!d.join("proof.db").exists());
    }
}

#[test]
fn malformed_duplicate_and_cross_batch_cycle_rejected_without_echo() {
    let d = setup();
    let initial = batch(json!([retry(IMPL, REVIEW)]));
    sync(&d, &initial, &[]);
    let mut reverse = retry(REVIEW, IMPL);
    reverse["id"] = json!("103");
    reject(&d, &batch(json!([reverse])), "retry_cycle");
    reject(&d, &batch(json!([retry(REVIEW, IMPL)])), "id_conflict");
    reject(&d, &batch(json!([retry(IMPL, IMPL)])), "self_retry");
    reject(&d, &batch(json!([repair(B)])), "missing_run");
    let mut v = batch(json!([repair(IMPL)]));
    v["links"][0]["source"]["round"] = json!(2);
    reject(&d, &v, "invalid_round");
    v["links"][0]["source"]["id"] = json!("../PRIVATE");
    reject(&d, &v, "invalid_source");
    v["links"][0]["scope"]["prompt"] = json!("PRIVATE");
    reject(&d, &v, "invalid_links");
    let query = read(&d, &["report", "links", TASK, "--run", IMPL]);
    assert!(query["candidates"][0]["reference"].is_null());
    let mut v = batch(json!([repair(IMPL)]));
    v["links"][0]["scope"] = json!({"kind":"requests","refs":[format!("q_{}","a".repeat(64))]});
    reject(&d, &v, "unbound_request");
    let fail = cli(
        &d,
        &["--json", "sync", "links", "--file", "PRIVATE", "--PRIVATE"],
    );
    assert!(!fail.status.success() && !String::from_utf8_lossy(&fail.stderr).contains("PRIVATE"));
}

#[test]
fn validation_protects_placement_immutable_decisions_and_pr_rounds() {
    let d = setup();
    let mut claim = batch(json!([repair(IMPL)]));
    claim["decisions"] =
        json!([{"link_id":"101","result":"accepted","source":{"kind":"check_run","id":"1"}}]);
    sync(&d, &claim, &[]);
    claim["decisions"][0]["result"] = json!("rejected");
    reject(&d, &claim, "decision_conflict");
    claim["decisions"][0]["source"]["id"] = json!("2");
    sync(&d, &claim, &[]);
    let links = read(&d, &["report", "links", TASK]);
    assert_eq!(links["links"][0]["verdict"], "conflict");
    let original = fs::read(d.join(PR)).unwrap();
    let mut pr: agent_run_tracker::schema::PrSyncRecord =
        serde_json::from_slice(&original).unwrap();
    pr.review_rework_rounds = Some(0);
    assert!(
        agent_run_tracker::write::write_pr_sync_file(&d, "demo", &pr)
            .unwrap_err()
            .contains("linked_review_conflict")
    );
    assert_eq!(original, fs::read(d.join(PR)).unwrap());
    let moved = d.join(FILE).with_file_name("task-42.json");
    fs::rename(d.join(FILE), moved).unwrap();
    assert!(!cli(&d, &["validate", "."]).status.success());
    assert!(!cli(&d, &["sync", "rebuild"]).status.success());
}

// Use bindings from the public sync links of the indicated baseline.
// Using the current writer for both ends would hide an upgrade break.
fn check_v1_binding(d: &Path, link: Value, binding: &str, field: &str, tokens: u64) {
    let claim = batch(json!([link]));
    let mut saved = claim.clone();
    saved["links"][0]["binding"] = json!(binding);
    write(d, FILE, &saved);
    let before = fs::read(d.join(FILE)).unwrap();
    let report = read(d, &["report", "links", TASK]);
    assert_eq!(report["links"][0]["status"], "active");
    assert_eq!(report["links"][0]["subtotal"][field], tokens);
    assert_eq!(read(d, &["validate", "."])["ok"], true);
    output(d, &["sync", "rebuild", "--db", "proof.db"]);
    assert_eq!(
        read(d, &["report", "links", TASK, "--db", "proof.db"]),
        report
    );
    assert_eq!(sync(d, &claim, &[])["duplicates"], 1);
    assert_eq!(fs::read(d.join(FILE)).unwrap(), before);
}

fn ingest_counter(d: &Path) {
    read(
        d,
        &[
            "ingest",
            "codex",
            "--file",
            "counter.jsonl",
            "--producer-id",
            "prod_01m9t077mgftpd8f0vn49n2v94",
            "--execution-id",
            "exec-114",
            "--year-month",
            "2026-12",
            "--run",
            B,
        ],
    );
}

#[test]
fn unmetered_items_do_not_change_resumed_output_or_invalidate_old_links() {
    // The same two counter observations have ordinals 2/4 or 2/10.
    // The v1 bindings come from dd9661d, before the output deduction.
    for (items, binding) in [
        (
            0,
            "3158b11bf88ae1ac3e0aa9711b24e4eb0a8ff73d80e6e6078d897bd2e42845fd",
        ),
        (
            6,
            "c52fa9b4a03628c51d1f3204d96f8a546f9378772a3c2d786454e364e879deb7",
        ),
    ] {
        let d = pr_fixture();
        restore_as(&d, TASK, B, "openai/codex/cli");
        let mut lines = String::from("{\"type\":\"thread.started\",\"thread_id\":\"S\"}\n");
        for (index, output) in [1, 3].into_iter().enumerate() {
            lines.push_str("{\"type\":\"turn.started\"}\n");
            if index == 1 {
                for i in 0..items {
                    lines.push_str(&format!(
                        "{}\n",
                        json!({"type":"item.completed",
                        "item":{"type":"reasoning","id":format!("item-{i}"),"text":"sample"}})
                    ));
                }
            }
            lines.push_str(&format!(
                "{}\n",
                json!({"type":"turn.completed","model":"m",
                "missing_initial_baseline":index == 0,
                "usage":{"input_tokens":6,"cached_input_tokens":3,"cache_write_input_tokens":1,
                         "output_tokens":output,"reasoning_output_tokens":1}})
            ));
        }
        fs::write(d.join("counter.jsonl"), lines).unwrap();
        ingest_counter(&d);
        let task = read(&d, &["report", "task", TASK]);
        assert_eq!(task["observed_output_tokens"], 2);
        assert!(task["output_tokens"].is_null());
        assert!(task["reasoning_output_tokens"].is_null());
        assert!(task["total_tokens"].is_null());
        check_v1_binding(&d, repair(B), binding, "observed_tokens", 2);
    }
}

#[test]
fn repeated_output_without_reasoning_preserves_the_first_growth_after_rebuild() {
    let d = pr_fixture();
    restore_as(&d, TASK, B, "openai/codex/cli");
    fs::write(
        d.join("counter.jsonl"),
        r#"{"type":"thread.started","thread_id":"S"}
{"type":"turn.started"}
{"type":"turn.completed","model":"m","missing_initial_baseline":true,"usage":{"input_tokens":6,"cached_input_tokens":3,"cache_write_input_tokens":1,"output_tokens":1,"reasoning_output_tokens":1}}
{"type":"turn.started"}
{"type":"turn.completed","model":"m","missing_initial_baseline":true,"usage":{"input_tokens":6,"cached_input_tokens":3,"cache_write_input_tokens":1,"output_tokens":1}}
{"type":"turn.started"}
{"type":"turn.completed","model":"m","missing_initial_baseline":false,"usage":{"input_tokens":6,"cached_input_tokens":3,"cache_write_input_tokens":1,"output_tokens":3,"reasoning_output_tokens":1}}
"#,
    ).unwrap();
    ingest_counter(&d);
    let task = read(&d, &["report", "task", TASK]);
    assert_eq!(task["observed_output_tokens"], 2);
    assert!(task["output_tokens"].is_null());
    assert!(task["total_tokens"].is_null());
    assert!(task["reasoning_output_tokens"].is_null());
    let runs = read(&d, &["report", "runs", TASK, "--run", B]);
    let observed = &runs["runs"][0]["direct"]["tokens"]["observed"];
    assert_eq!(observed["output_tokens"], 2);
    assert_eq!(observed["total_tokens"], 2);
    assert_eq!(observed["reasoning_output_tokens"], 0);
    // dd9661d bound the original three readings. This also rebuilds proof.db.
    check_v1_binding(
        &d,
        repair(B),
        "55705f2de0d7433fee700c857609350ac66c9f12b4c8db7aede805a0b2f0fb35",
        "observed_tokens",
        2,
    );
    // check_v1_binding added a repair link over cumulative counters.
    // It is valid at its original scope and cannot be split into requests.
    let mut with_link = task;
    assert_eq!(with_link["member_work"]["analysis"]["unallocated_links"], 0);
    with_link["member_work"]["analysis"]["unallocated_links"] = json!(1);
    assert_eq!(read(&d, &["report", "task", TASK]), with_link);
    assert_eq!(
        read(&d, &["report", "task", TASK, "--db", "proof.db"]),
        with_link
    );
    assert_eq!(
        read(
            &d,
            &["report", "runs", TASK, "--run", B, "--db", "proof.db"]
        ),
        runs
    );
}

#[test]
fn v1_binding_survives_withholding_the_unproven_counter_prefix() {
    let d = pr_fixture();
    restore_as(&d, TASK, B, "openai/codex/cli");
    fs::write(
        d.join("counter.jsonl"),
        r#"{"type":"thread.started","thread_id":"S"}
{"type":"turn.completed","timestamp_ms":1797242463000,"model":"m","missing_initial_baseline":true,"usage":{"input_tokens":6,"cached_input_tokens":3,"cache_write_input_tokens":1,"output_tokens":1,"reasoning_output_tokens":1}}
{"type":"turn.completed","timestamp_ms":1797242464000,"model":"m","usage":{"input_tokens":6,"cached_input_tokens":3,"cache_write_input_tokens":1,"output_tokens":3,"reasoning_output_tokens":1}}
"#,
    ).unwrap();
    ingest_counter(&d);
    // 37adcd0 bound the same readings with only a lower bound of nine.
    check_v1_binding(
        &d,
        repair(B),
        "1635c5e47a7e5cae1af6fafa2ad766cc74c6395b6b78089b41c8b0071d6b79cf",
        "observed_tokens",
        2,
    );
    let report = read(&d, &["report", "links", TASK, "--run", B]);
    let candidates = report["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 2);
    assert!(
        candidates
            .iter()
            .any(|c| c["tokens"].is_null() && c["observed_tokens"] == 0)
    );
    assert!(candidates.iter().any(|c| c["tokens"] == 2));
    assert!(
        candidates
            .iter()
            .all(|c| c["reason"] == "indivisible_counter")
    );
}

// The next two cases use the bindings produced by d0aa4df.
#[test]
fn v1_bindings_survive_zero_output_for_whole_runs_and_selected_requests() {
    let d = pr_fixture();
    import_requests(&d, &[(10, 0, 0)]);
    let candidates = read(&d, &["report", "links", TASK, "--run", B]);
    let mut selected = repair(B);
    selected["scope"] =
        json!({"kind":"requests","refs":[candidates["candidates"][0]["reference"]]});
    let changed = pr_fixture();
    // Reclassify one input as cached. The total, output and request ID stay fixed.
    import_requests(&changed, &[(9, 0, 1)]);
    let path = Path::new(DIR).join(format!("{B}.jsonl"));
    let original = fs::read(d.join(&path)).unwrap();
    for (claim, field, binding) in [
        (
            repair(B),
            "observed_tokens",
            "95cfe3338a3ce6e6195f7a57754a8edfe7eebc31b43223c12cac7650da1ee2b4",
        ),
        (
            selected,
            "tokens",
            "3ce649638967ea5e708e16038a4edd8d08afb01fbb798e4df96cb7880354c6b9",
        ),
    ] {
        fs::write(d.join(&path), &original).unwrap();
        check_v1_binding(&d, claim.clone(), binding, field, 10);
        fs::copy(changed.join(&path), d.join(&path)).unwrap();
        let stale = read(&d, &["report", "links", TASK]);
        assert_eq!(stale["links"][0]["status"], "stale_selection");
        assert!(stale["links"][0]["subtotal"].is_null());
        reject(&d, &batch(json!([claim])), "stale_selection");
    }
}

#[test]
fn v1_bindings_distinguish_disclosed_and_inferred_reasoning_zeros() {
    let d = pr_fixture();
    let set_reading = |reasoning: Value| {
        let mut rows = String::new();
        for line in sample(IMPL).lines() {
            let mut e: Value = serde_json::from_str(line).unwrap();
            if e["event_type"] == "request_completed" {
                for key in ["usage", "raw_usage"] {
                    e[key]["output_tokens"] = json!(0);
                    e[key]["reasoning_output_tokens"] = reasoning.clone();
                }
            }
            rows.push_str(&format!("{e}\n"));
        }
        put(&d, IMPL, &rows);
    };
    for (value, replacement, binding) in [
        (
            Value::Null,
            json!(0),
            "3bd680646cded0732e97e9fae62a4b17396e65c9d51174ba7cf1139d3d38ab53",
        ),
        (
            json!(0),
            Value::Null,
            "6dc3529404d2e14e99d69330e342bd4dbb6c3cb74ee958eea8aab03551691d29",
        ),
    ] {
        set_reading(value);
        check_v1_binding(&d, repair(IMPL), binding, "observed_tokens", 0);
        assert_eq!(
            read(&d, &["report", "runs", TASK, "--run", IMPL])["runs"][0]["direct"]["tokens"]["observed"]
                ["reasoning_output_tokens"],
            0
        );
        set_reading(replacement);
        assert_eq!(
            read(&d, &["report", "links", TASK])["links"][0]["status"],
            "stale_selection"
        );
        let validation = cli(&d, &["--json", "validate", "."]);
        assert_eq!(validation.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&validation.stdout).contains("stale_selection"));
        let rebuild = cli(&d, &["sync", "rebuild", "--db", "proof.db"]);
        assert_eq!(rebuild.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&rebuild.stderr).contains("stale_selection"));
    }
}

#[test]
fn partial_binding_ignores_other_requests_but_rejects_a_lost_selected_fact() {
    let d = setup();
    let refs = prepare_requests(&d);
    let mut link = repair(B);
    link["scope"] = json!({"kind":"requests","refs":[refs[1]]});
    sync(&d, &batch(json!([link])), &[]);
    let path = d.join(DIR).join(format!("{B}.jsonl"));
    let original = fs::read_to_string(&path).unwrap();
    let without = |n: &str| {
        original
            .lines()
            .filter(|line| !line.contains(n))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n"
    };
    fs::write(&path, without("resp_fixture_0000")).unwrap();
    assert_ne!(fs::read_to_string(&path).unwrap(), original);
    let db_path = d.join("test.db");
    let mut db = agent_run_tracker::store::TelemetryDb::open(&db_path).unwrap();
    let dir = d.join("data/v1/repos/demo");
    db.rebuild_repo_dir(&dir).unwrap();
    let amount = |db: &agent_run_tracker::store::TelemetryDb| {
        db.report_links(TASK, None, false)
            .unwrap()
            .linked
            .unwrap()
            .repair
            .amount
            .tokens
    };
    assert_eq!(amount(&db), Some(150));
    fs::write(&path, without("resp_fixture_0001")).unwrap();
    assert!(db.rebuild_repo_dir(&dir).is_err());
    assert_eq!(amount(&db), Some(150), "failed rebuild must roll back");
    let report = read(&d, &["report", "breakdown", TASK]);
    assert_eq!(report["linked"]["stale"], json!(["101"]));
    assert!(!cli(&d, &["sync", "rebuild"]).status.success());
}

#[test]
fn stale_bindings_fail_validation_and_require_explicit_revocation() {
    let d = setup();
    let v = batch(json!([repair(IMPL)]));
    let preview = sync(&d, &v, &["--dry-run"]);
    let path = d.join(DIR).join(format!("{IMPL}.jsonl"));
    let raw = fs::read_to_string(&path).unwrap();
    let changed = raw.replace("\"run_wall_time_ms\":1719", "\"run_wall_time_ms\":1718");
    assert_ne!(raw, changed);
    fs::write(&path, &changed).unwrap();
    let out = cli(
        &d,
        &[
            "--json",
            "sync",
            "links",
            "--file",
            "batch.json",
            "--expect",
            preview["preview"].as_str().unwrap(),
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(!d.join(FILE).exists());
    fs::write(&path, &raw).unwrap();
    sync(&d, &v, &[]);
    fs::write(&path, &changed).unwrap();
    let stale = read(&d, &["report", "breakdown", TASK]);
    assert_eq!(stale["rework_retry_evidence"], "stale_selection");
    assert!(stale["linked"]["union"]["tokens"].is_null());
    assert!(!cli(&d, &["validate", "."]).status.success());
    reject(&d, &v, "stale_selection");
    revoke(&d, TASK);
    assert_eq!(
        read(&d, &["report", "links", TASK])["links"][0]["status"],
        "revoked"
    );
    assert_eq!(read(&d, &["validate", "."])["ok"], true);
}

/// Links and PR updates share one lock per dataset. A writer that was killed
/// blocks no later one; a lock file that an earlier release may hold does.
#[test]
fn the_metadata_lock_of_a_killed_writer_is_taken_over() {
    let d = setup();
    let lock = d.join("data/v1/repos/demo/.art-metadata.lock");
    let pr: agent_run_tracker::schema::PrSyncRecord =
        serde_json::from_slice(&fs::read(d.join(PR)).unwrap()).unwrap();
    let update = || agent_run_tracker::write::write_pr_sync_file(&d, "demo", &pr);
    let claim = batch(json!([repair(IMPL)]));
    fs::write(&lock, "pid=1\n").unwrap();
    assert!(update().unwrap_err().ends_with("(lock_unverified)"));
    write(&d, "batch.json", &claim);
    let sync_links = ["--json", "sync", "links", "--file", "batch.json"];
    let out = cli(&d, &sync_links);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["error"], "lock_unverified");
    assert_eq!(fs::read_to_string(&lock).unwrap(), "pid=1\n");
    fs::remove_file(&lock).unwrap();
    let guard = d.join(".art/metadata.lock");
    let hold = || {
        let wait = std::time::Duration::from_secs(5);
        agent_run_tracker::fs_atomic::SingleWriterLock::with_guard(&lock, &guard, wait).unwrap()
    };
    let held = hold();
    let mark = fs::read(&lock).unwrap();
    // A live writer is waited for, and after a while reported.
    std::thread::scope(|scope| {
        let json = scope.spawn(|| cli(&d, &sync_links));
        let text = scope.spawn(|| cli(&d, &sync_links[1..]));
        let (json, text) = (json.join().unwrap(), text.join().unwrap());
        assert_eq!((json.status.code(), text.status.code()), (Some(1), Some(1)));
        let diag: Value = serde_json::from_slice(&json.stderr).unwrap();
        assert_eq!(
            (&diag["error"], &diag["kind"]),
            (&json!("lock_held"), &json!("runtime"))
        );
        let text = String::from_utf8_lossy(&text.stderr).into_owned();
        assert!(text.contains("Another art process"), "{text}");
    });
    assert_eq!(fs::read(&lock).unwrap(), mark);
    std::thread::scope(|scope| {
        let waiting = scope.spawn(update);
        std::thread::sleep(std::time::Duration::from_millis(300));
        drop(held);
        waiting.join().unwrap().unwrap();
    });
    fs::write(&lock, &mark).unwrap();
    update().unwrap();
    assert!(!lock.exists());
    fs::write(&lock, &mark).unwrap();
    sync(&d, &claim, &[]);
    assert!(!lock.exists());
    assert_eq!(
        fs::read_to_string(d.join(".art/.gitignore")).unwrap(),
        "*\n"
    );
}
