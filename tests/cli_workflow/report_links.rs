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
    let d = fixture();
    put(&d, IMPL, &sample(IMPL));
    put(&d, REVIEW, &sample(REVIEW));
    write(
        &d,
        PR,
        &json!({"schema_version":1,"repo":"demo","pr_number":7,"task_id":TASK,"merged":true,
        "review_rework_rounds":1,"first_review_passed":false,"commit_mappings":[]}),
    );
    d
}

fn prepare_requests(d: &Path) -> Vec<String> {
    read(
        d,
        &[
            "run",
            "restore",
            "--run",
            B,
            "--year-month",
            "2026-12",
            "--task",
            TASK,
            "--role",
            "implementation",
            "--harness",
            "minimax/minimax-code/desktop",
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
    write(
        d,
        "manifest.json",
        &json!({"schemaVersion":1,"sessionId":format!("mvs_{}","2".repeat(32))}),
    );
    let mut rows = String::new();
    for (i, n) in [200, 150, 250].into_iter().enumerate() {
        let row = json!({"message_id":format!("msg_fixture_{i:04}"),"turn_id":format!("turn_fixture_{i}"),
            "message":{"role":"assistant","api":"anthropic-messages","provider":"minimax","model":"MiniMax-M4",
            "responseId":format!("resp_fixture_{i:04}"),"stopReason":"stop","timestamp":1797242450000_u64+13000*(i as u64+1),
            "usage":{"input":n*4/5,"output":n/5,"cacheRead":0,"cacheWrite":0,"totalTokens":n},"content":[]}});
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
    let link = read(&d, &["report", "links", TASK])["links"][0].clone();
    fs::write(&path, &changed).unwrap();
    let stale = read(&d, &["report", "breakdown", TASK]);
    assert_eq!(stale["rework_retry_evidence"], "stale_selection");
    assert!(stale["linked"]["union"]["tokens"].is_null());
    assert!(!cli(&d, &["validate", "."]).status.success());
    reject(&d, &v, "stale_selection");
    let mut fix = batch(json!([]));
    fix["revocations"] = json!([{"link_id":"101","binding":link["binding"]}]);
    sync(&d, &fix, &[]);
    assert_eq!(
        read(&d, &["report", "links", TASK])["links"][0]["status"],
        "revoked"
    );
    assert_eq!(read(&d, &["validate", "."])["ok"], true);
}
