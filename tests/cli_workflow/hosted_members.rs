//! Synthetic parent and delegate records. No transcript or network access.
use super::super::{
    AG, CHILD, CX, MONTH, ROOT, T3, Workspace, command, reject, reject_other, rejection, started,
    success, work_item,
};
use super::{close, evidence, ingest, rebuild};
use serde_json::{Value, json};
use std::fs;

pub(super) fn report(w: &Workspace, task: &str) -> Value {
    success(command(
        w,
        &["report", "task", &work_item(task), "--members"],
    ))
}

pub(super) fn rows(w: &Workspace) -> Vec<Value> {
    report(w, "one")["member_work"]["members"]
        .as_array()
        .unwrap()
        .clone()
}

pub(super) fn edit(row: &Value, axis: &str, after: Value) -> Value {
    json!({"record_id":row["record_id"],"before":row[axis],"after":after})
}

fn work(list: &[&str], shared: bool) -> Value {
    let tasks: Vec<_> = list.iter().map(|t| work_item(t)).collect();
    json!({"axis":"tasks","tasks":tasks,"shared":shared})
}

pub(super) fn change(id: &str, reason: &str, edits: Vec<Value>) -> Value {
    json!({"source":"member_change","dataset":"demo","reason":reason,
        "evidence_id":format!("private-proof-{id}"),"edits":edits})
}

pub(super) fn write(w: &Workspace, owner: &str, fact: &Value) -> Value {
    let file = w.runs().join(format!("{owner}.jsonl"));
    let original = fs::read(&file).unwrap();
    let dry = success(evidence(w, owner, fact, None));
    let digest = dry["selection"].as_str().unwrap();
    assert_eq!(original, fs::read(&file).unwrap());
    let result = success(evidence(w, owner, fact, Some(digest)));
    assert_eq!(result["events_written"], 1);
    assert_eq!(result["projected_run"], dry["projected_run"]);
    let bytes = fs::read(&file).unwrap();
    assert!(bytes.starts_with(&original));
    let published = std::str::from_utf8(&bytes).unwrap();
    assert!(!published.contains("private-") && !published.contains("sel_"));
    let replay = success(evidence(w, owner, fact, Some(digest)));
    assert_eq!(replay["events_written"], 0);
    assert_eq!(replay["events_skipped_duplicate"], 1);
    assert_eq!(bytes, fs::read(file).unwrap());
    dry
}

fn register(w: &Workspace, parent: &str) -> String {
    register_for(w, parent, AG)
}

pub(super) fn register_for(w: &Workspace, parent: &str, runtime: &str) -> String {
    let started = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            T3,
            "--runtime",
            runtime,
            "--parent",
            parent,
            "--role",
            "review",
            "--year-month",
            MONTH,
            "--task",
            &work_item("one"),
        ],
    ));
    close(w);
    started["run_id"].as_str().unwrap().to_owned()
}

pub(super) fn transfer(row: &Value, child: &str, basis: &str) -> Value {
    let mut fact = change(
        basis,
        "correct",
        vec![edit(
            row,
            "agent",
            json!({"axis":"agent","agent":format!("{child}:root")}),
        )],
    );
    fact["delegation"] = json!({"target_run":child,"parent_thread_id":ROOT,"child_thread_id":CHILD,
        "delegation_id":"private-delegation","first":3,"last":3});
    fact
}

#[test]
fn a22_closed_run_corrects_only_one_member_and_preserves_old_links() {
    let (w, p) = started("post-end");
    ingest(&w, &p, CX);
    ingest(&w, &p, AG);
    close(&w);
    let row = rows(&w).into_iter().find(|r| r["runtime"] == CX).unwrap();
    let y = work(&["two"], false);
    let update = edit(&row, "tasks", y);
    reject(
        evidence(&w, &p, &change("bad", "bind", vec![update.clone()]), None),
        "unlinked_member_task",
    );
    let correction = change("y", "correct", vec![update]);
    let receipt = write(&w, &p, &correction);
    assert_eq!(
        receipt["projected_run"]["publication"]["affected_tasks"],
        json!([work_item("one"), work_item("two")])
    );
    rebuild(&w);
    let x = report(&w, "one");
    let y = report(&w, "two");
    assert_eq!(x["total_tokens"], 1000);
    assert_eq!(x["member_work"]["assigned"]["tokens"], 600);
    assert_eq!(y["total_runs"], 0);
    assert_eq!(y["member_work"]["assigned"]["tokens"], 400);
    let target = &y["member_work"]["members"][0];
    assert_eq!(target["record_id"], row["record_id"]);
    let undo = change(
        "undo",
        "withdraw",
        vec![edit(target, "tasks", work(&[], false))],
    );
    let undo_preview = write(&w, &p, &undo);
    let projected = undo_preview["projected_run"]["after"].as_array().unwrap();
    assert_eq!(projected.len(), 2);
    for row in projected {
        assert_eq!(row["unassigned"]["tokens"], 400);
    }
    rebuild(&w);
    for t in ["one", "two"] {
        let detailed = report(&w, t);
        let plain = success(command(&w, &["report", "task", &work_item(t)]));
        let grouped = success(command(
            &w,
            &["report", "breakdown", &work_item(t), "--by", "runtime"],
        ));
        for view in [&plain, &grouped, &detailed] {
            assert_eq!(view["member_work"]["unassigned"]["tokens"], 400);
            assert_eq!(view["member_work"]["gaps"]["unallocated_members"], 1);
        }
    }
    let old = success(evidence(&w, &p, &correction, receipt["selection"].as_str()));
    assert_eq!(old["events_written"], 0);
    assert_eq!(report(&w, "two")["member_work"]["assigned"]["tokens"], 0);

    // Give the corrected recipient its own accepted work. Its rate
    // remains a lower bound until the outstanding member is reassigned.
    let extra = success(w.run(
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
            &work_item("two"),
        ],
    ));
    let extra = extra["run_id"].as_str().unwrap();
    let distinct = |raw: &str| {
        raw.replace(super::super::SESSION, "private-other")
            .replace("private-response", "private-second")
            .replace(ROOT, "private-other-root")
    };
    fs::write(
        w.tree.join("cx.json"),
        distinct(&super::super::cx(extra).to_string()),
    )
    .unwrap();
    fs::write(
        w.tree.join("cx.jsonl"),
        distinct(super::super::CODEX).replace("300", "100"),
    )
    .unwrap();
    ingest(&w, extra, CX);
    close(&w);
    super::work::declared(&w, json!([{"role":"implementation"}]));
    let file = w.tree.join("plan.json");
    let mut plan: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    plan["members"][0]["task_id"] = json!(work_item("two"));
    fs::write(file, plan.to_string()).unwrap();
    let rate = || {
        success(command(&w, &["report", "compare", "--cohort", "plan.json"]))["all"]["per_accepted"]
            .clone()
    };
    assert_eq!(
        rate(),
        json!({"numerator":200,"denominator":1,"lower_bound":true})
    );
    let pending = rows(&w)
        .into_iter()
        .find(|m| m["record_id"] == row["record_id"])
        .unwrap();
    write(
        &w,
        &p,
        &change(
            "reassigned",
            "correct",
            vec![edit(&pending, "tasks", work(&["three"], false))],
        ),
    );
    rebuild(&w);
    assert_eq!(
        rate(),
        json!({"numerator":200,"denominator":1,"lower_bound":false})
    );
    assert_eq!(report(&w, "two")["member_work"]["unassigned"]["tokens"], 0);
}

#[test]
fn a14_shared_and_group_only_members_have_distinct_union_rules() {
    let (w, p) = started("fixed-members");
    fs::write(
        w.tree.join("ag.jsonl"),
        super::super::ANTI.replace("500", "300"),
    )
    .unwrap();
    ingest(&w, &p, CX);
    ingest(&w, &p, AG);
    let row = rows(&w).into_iter().find(|r| r["runtime"] == AG).unwrap();
    write(
        &w,
        &p,
        &change(
            "fixed",
            "bind",
            vec![edit(&row, "tasks", work(&["one"], false))],
        ),
    );
    success(w.run(
        &w.tree,
        &[
            "link-task",
            "--task",
            &work_item("two"),
            "--run",
            &p,
            "--year-month",
            MONTH,
        ],
    ));
    assert_eq!(report(&w, "two")["member_work"]["assigned"]["tokens"], 0);
    let parent = rows(&w).into_iter().find(|r| r["runtime"] == CX).unwrap();
    write(
        &w,
        &p,
        &change(
            "share",
            "bind",
            vec![edit(&parent, "tasks", work(&["one", "two"], true))],
        ),
    );
    close(&w);
    let union = || {
        success(command(
            &w,
            &[
                "report",
                "task",
                &work_item("one"),
                "--include-task",
                &work_item("two"),
            ],
        ))
    };
    for (task, amount) in [("one", 800), ("two", 400)] {
        let obj = report(&w, task);
        assert_eq!(obj["member_work"]["assigned"]["tokens"], amount);
        assert_eq!(obj["member_work"]["shared"]["tokens"], 400);
        assert_eq!(obj["total_tokens"], 800);
    }
    assert_eq!(union()["member_work"]["assigned"]["tokens"], 800);
    let child = rows(&w).into_iter().find(|r| r["runtime"] == AG).unwrap();
    write(
        &w,
        &p,
        &change(
            "pool",
            "correct",
            vec![edit(&child, "tasks", work(&["one", "two"], false))],
        ),
    );
    rebuild(&w);
    for t in ["one", "two"] {
        let summary = report(&w, t);
        assert_eq!(summary["member_work"]["assigned"]["tokens"], 400);
        assert_eq!(summary["member_work"]["pooled"]["tokens"], 400);
    }
    assert_eq!(union()["member_work"]["assigned"]["tokens"], 800);
}

#[test]
fn a10_a15_a18_delegation_revision_does_not_move_the_charge_or_role() {
    let (w, p) = started("custody");
    ingest(&w, &p, CX);
    ingest(&w, &p, AG);
    close(&w);
    let c1 = register(&w, &p);
    let c2 = register(&w, &p);
    let child = || rows(&w).into_iter().find(|r| r["runtime"] == AG).unwrap();
    let id = child()["record_id"].clone();
    let mut first = transfer(&child(), &c1, "wrong");
    first["edits"].as_array_mut().unwrap().push(edit(
        &child(),
        "phase",
        json!({"axis":"phase","phase":"review"}),
    ));
    write(&w, &p, &first);
    let check = |agent: &str| {
        let r = report(&w, "one");
        let m = &r["member_work"];
        // Neither of the two registered delegates reports its own usage.
        crate::assert_uncovered_total(&r, 800, 200, 2);
        assert_eq!(m["assigned"]["tokens"], 1000);
        assert_eq!(m["by_agent"][agent]["tokens"], 600, "{r}");
        assert_eq!(m["by_phase"]["review"]["tokens"], 600);
        assert_eq!(m["by_runtime"][CX]["tokens"], 400);
        assert_eq!(m["by_runtime"][AG]["tokens"], 600);
        assert_eq!(child()["record_id"], id);
    };
    check(&format!("{c1}:root"));
    let revoke = change(
        "revoke",
        "withdraw",
        vec![edit(
            &child(),
            "agent",
            json!({"axis":"agent","agent":null}),
        )],
    );
    write(&w, &p, &revoke);
    check("unknown");
    write(&w, &p, &transfer(&child(), &c2, "independent"));
    rebuild(&w);
    check(&format!("{c2}:root"));
    assert_eq!(child()["declared_role"], "review");
    assert_eq!(child()["storing_run"], p);
    assert_eq!(
        report(&w, "one")["member_work"]["by_agent"]
            .as_object()
            .unwrap()
            .len(),
        2
    );
    let phase = change(
        "revoke-phase",
        "withdraw",
        vec![edit(
            &child(),
            "phase",
            json!({"axis":"phase","phase":null}),
        )],
    );
    write(&w, &p, &phase);
    assert_eq!(child()["agent"]["value"]["agent"], format!("{c2}:root"));
    assert_eq!(
        report(&w, "one")["member_work"]["by_phase"]["unknown"]["tokens"],
        1000
    );
}

// All Git refs in these tests belong to an isolated, disposable local directory.
pub(crate) fn baseline(w: &Workspace) -> std::path::PathBuf {
    use crate::run_git;
    let remote = w.root.join("baseline.git");
    run_git(
        &w.root,
        &[
            "init",
            "--quiet",
            "--bare",
            "-b",
            "main",
            remote.to_str().unwrap(),
        ],
    );
    run_git(&w.data, &["init", "--quiet", "-b", "main"]);
    for (key, v) in [
        ("user.name", "Fixture"),
        ("user.email", "tester@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        run_git(&w.data, &["config", key, v]);
    }
    run_git(&w.data, &["add", "data/v1/datasets.json"]);
    run_git(&w.data, &["commit", "-qm", "declaration"]);
    run_git(
        &w.data,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    run_git(&w.data, &["push", "-q", "origin", "main"]);
    remote
}

#[test]
fn a22_publication_confirms_whole_files_from_both_ends_and_rejects_stale_approval() {
    let (w, p) = started("member-publication");
    let remote = baseline(&w);
    let head = || crate::run_git(&remote, &["rev-parse", "main"]);
    let original = head();
    ingest(&w, &p, CX);
    ingest(&w, &p, AG);
    close(&w);
    let row = rows(&w).into_iter().find(|v| v["runtime"] == CX).unwrap();
    write(
        &w,
        &p,
        &change(
            "move",
            "correct",
            vec![edit(&row, "tasks", work(&["two"], false))],
        ),
    );
    let publish = |task: &str, preview: bool, approved: Option<&str>| {
        let t = work_item(task);
        let mut args = vec!["publish", "--via", "push", "--task", &t];
        if preview {
            args.push("--dry-run");
        }
        if let Some(token) = approved {
            args.extend(["--expect-scope", token]);
        }
        command(&w, &args)
    };
    let x = success(publish("one", true, None));
    let y = success(publish("two", true, None));
    assert_eq!(x["selection"], x["member_scope"]["selection"]);
    assert_eq!(y["selection"], y["member_scope"]["selection"]);
    assert_eq!(x["files"], y["files"]);
    assert_eq!(y["files"].as_array().unwrap().len(), 1);
    assert_eq!(
        y["member_scope"]["affected_tasks"],
        json!([work_item("one"), work_item("two")])
    );
    reject_other(publish("two", false, None), "member_scope_changed");
    reject_other(
        publish("two", false, x["member_scope"]["selection"].as_str()),
        "member_scope_changed",
    );
    // A branch pointing at the same commit still needs its own review.
    crate::run_git(&w.data, &["push", "-q", "origin", "main:other"]);
    reject_other(
        command(
            &w,
            &[
                "publish",
                "--via",
                "push",
                "--task",
                &work_item("two"),
                "--base-branch",
                "other",
                "--expect-scope",
                y["member_scope"]["selection"].as_str().unwrap(),
            ],
        ),
        "member_scope_changed",
    );
    assert_eq!(crate::run_git(&remote, &["rev-parse", "other"]), original);
    crate::run_git(
        &w.data,
        &[
            "config",
            "remote.origin.pushurl",
            "another-local-repository",
        ],
    );
    let mismatch = rejection(publish("two", true, None));
    assert_eq!(mismatch["code"], "member_destination_mismatch");
    assert_eq!(mismatch["error"], "member_destination_mismatch");
    assert_eq!(mismatch["retry"], "verify_target");
    assert_eq!(mismatch["steps"]["push"], "not_started");
    crate::run_git(&w.data, &["config", "--unset", "remote.origin.pushurl"]);
    let declaration = w.data.join("data/v1/datasets.json");
    let saved = fs::read(&declaration).unwrap();
    fs::write(
        &declaration,
        br#"{"schema_version":1,"datasets":{"demo":{"work_items":"gh:example/other"}}}"#,
    )
    .unwrap();
    let changed = rejection(command(
        &w,
        &["publish", "--run", &p, "--via", "push", "--dry-run"],
    ));
    assert_eq!(changed["code"], "member_dataset_changed");
    assert_eq!(changed["retry"], "verify_target");
    assert_eq!(changed["steps"]["push"], "not_started");
    fs::write(declaration, saved).unwrap();
    assert_eq!(head(), original);
    let another = change(
        "phase",
        "bind",
        vec![edit(
            &row,
            "phase",
            json!({"axis":"phase","phase":"review"}),
        )],
    );
    write(&w, &p, &another);
    reject_other(
        publish("two", false, y["member_scope"]["selection"].as_str()),
        "member_scope_changed",
    );
    assert_eq!(head(), original);
    let reviewed = success(publish("two", true, None));
    let sent = success(publish(
        "two",
        false,
        reviewed["member_scope"]["selection"].as_str(),
    ));
    assert_eq!(sent["published"], true);
    assert_ne!(head(), original);
    let moved = report(&w, "two")["member_work"]["members"][0].clone();
    write(
        &w,
        &p,
        &change(
            "撤销",
            "withdraw",
            vec![edit(&moved, "tasks", work(&[], false))],
        ),
    );
    let dry = success(publish("two", true, None));
    assert_eq!(dry["files"][0]["status"], "appended");
}

#[test]
fn a15_two_copies_cannot_choose_different_successors_even_after_a_cold_rebuild() {
    let (w, p) = started("member-fork");
    baseline(&w);
    ingest(&w, &p, CX);
    close(&w);
    let row = &rows(&w)[0];
    let first = change(
        "first",
        "correct",
        vec![edit(row, "tasks", work(&["two"], false))],
    );
    let other = change(
        "other",
        "correct",
        vec![edit(row, "tasks", work(&["three"], false))],
    );
    let file = w.runs().join(format!("{p}.jsonl"));
    let base = fs::read_to_string(&file).unwrap();
    let stale = success(evidence(&w, &p, &other, None));
    write(&w, &p, &first);
    let a = fs::read_to_string(&file).unwrap();
    reject(
        evidence(&w, &p, &other, stale["selection"].as_str()),
        "stale_member_binding",
    );
    assert_eq!(a, fs::read_to_string(&file).unwrap());
    fs::write(&file, &base).unwrap();
    write(&w, &p, &other);
    let b = fs::read_to_string(&file).unwrap();
    for (prefix, tail) in [(&a, &b), (&b, &a)] {
        fs::write(
            &file,
            format!("{prefix}{}", tail.strip_prefix(&base).unwrap()),
        )
        .unwrap();
        for args in [
            vec!["validate"],
            vec!["validate", "--base", "main"],
            vec![
                "publish",
                "--task",
                "gh:example/demo#2",
                "--via",
                "push",
                "--dry-run",
            ],
        ] {
            reject_other(command(&w, &args), "stale_member_binding");
        }
        assert!(!command(&w, &["sync", "rebuild"]).status.success());
    }
}

#[test]
fn a15_batch_rejects_bad_digest_duplicates_unverified_members_and_wrong_repositories() {
    let (w, p) = started("member-invalid");
    ingest(&w, &p, CX);
    ingest(&w, &p, AG);
    close(&w);
    let all = rows(&w);
    let x = edit(&all[0], "tasks", work(&["two"], false));
    let y = edit(&all[1], "tasks", work(&["three"], false));
    let valid = change("all", "correct", vec![x.clone(), y]);
    let file = w.runs().join(format!("{p}.jsonl"));
    let base = fs::read(&file).unwrap();
    let mut invalid = vec![];
    for (path, bad, reason) in [
        (
            "/edits/1/before/digest",
            x["before"]["digest"].clone(),
            "stale_member_binding",
        ),
        (
            "/edits/1/record_id",
            x["record_id"].clone(),
            "stale_member_binding",
        ),
        (
            "/edits/1/after",
            work(&["gh:other/repo#2"], false),
            "invalid_member_task",
        ),
        (
            "/edits/1/after",
            work(&["three", "three"], true),
            "invalid_execution_evidence",
        ),
        (
            "/edits/1/after",
            work(&["three"], true),
            "invalid_execution_evidence",
        ),
        ("/edits/1", x, "stale_member_binding"),
        ("/dataset", json!("unrelated"), "evidence_dataset_mismatch"),
    ] {
        let mut c = valid.clone();
        *c.pointer_mut(path).unwrap() = bad;
        invalid.push((c, reason));
    }
    let mut raw = valid.clone();
    raw["edits"][1]["after"]["text"] = json!("private-text");
    invalid.push((raw, "invalid_evidence_format"));
    for (c, reason) in invalid {
        reject(evidence(&w, &p, &c, None), reason);
        assert_eq!(fs::read(&file).unwrap(), base);
    }
    let preview = success(evidence(&w, &p, &valid, None));
    let mut changed = valid.clone();
    changed["evidence_id"] = json!("private-swapped");
    reject(
        evidence(&w, &p, &changed, preview["selection"].as_str()),
        "stale_selection",
    );
    assert_eq!(fs::read(&file).unwrap(), base);
    write(&w, &p, &valid);
    assert_eq!(report(&w, "one")["member_work"]["assigned"]["tokens"], 0);
}

#[test]
fn a18_delegation_checks_direction_range_thread_and_publication_dependencies() {
    let (w, p) = started("member-endpoint");
    baseline(&w);
    ingest(&w, &p, AG);
    close(&w);
    let child = register(&w, &p);
    let wrong = register(&w, &child);
    let row = &rows(&w)[0];
    let good = transfer(row, &child, "valid");
    for (field, bad, reason) in [
        (
            "parent_thread_id",
            json!(CHILD),
            "invalid_execution_evidence",
        ),
        (
            "child_thread_id",
            json!("private-other"),
            "invalid_delegation",
        ),
        (
            "delegation_id",
            json!("private-handoff"),
            "invalid_delegation",
        ),
        ("first", json!(4), "invalid_execution_evidence"),
        ("last", json!(2), "invalid_execution_evidence"),
    ] {
        let mut c = good.clone();
        c["delegation"][field] = bad;
        reject(evidence(&w, &p, &c, None), reason);
    }
    reject(
        evidence(&w, &p, &transfer(row, &wrong, "other"), None),
        "invalid_member_endpoint",
    );
    reject(
        evidence(&w, &p, &transfer(row, &p, "self"), None),
        "invalid_delegation",
    );
    let mut absent = good.clone();
    absent.as_object_mut().unwrap().remove("delegation");
    reject(evidence(&w, &p, &absent, None), "missing_delegation");
    write(&w, &p, &good);
    let only_parent = ["publish", "--run", &p, "--via", "push", "--dry-run"];
    let missing = command(&w, &only_parent);
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("missing_member_endpoint")
            || String::from_utf8_lossy(&missing.stdout).contains("missing_member_endpoint"),
        "{missing:?}"
    );
    let missing = rejection(missing);
    assert_eq!(missing["code"], "missing_member_endpoint");
    assert_eq!(missing["retry"], "verify_target");
    assert_eq!(missing["steps"]["push"], "not_started");
    let all = success(command(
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
    assert_eq!(all["member_scope"]["required_runs"], json!([child]));
    let child_args = ["publish", "--run", &child, "--via", "push"];
    let review = success(command(&w, &[&child_args[..], &["--dry-run"]].concat()));
    success(command(
        &w,
        &[
            &child_args[..],
            &["--expect-scope", review["selection"].as_str().unwrap()],
        ]
        .concat(),
    ));
    success(command(&w, &only_parent));
    let path = w.runs().join(format!("{child}.jsonl"));
    let stored = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        stored.replace("\"role\":\"review\"", "\"role\":\"triage\""),
    )
    .unwrap();
    reject_other(command(&w, &["validate"]), "invalid_member_endpoint");
    assert!(!command(&w, &["sync", "rebuild"]).status.success());
}

#[test]
fn simultaneous_successors_of_one_cursor_have_one_winner() {
    let (w, p) = started("member-concurrency");
    ingest(&w, &p, CX);
    close(&w);
    let row = &rows(&w)[0];
    let candidates = ["two", "three"].map(|task| {
        let input = change(
            task,
            "correct",
            vec![edit(row, "tasks", work(&[task], false))],
        );
        let preview = success(evidence(&w, &p, &input, None));
        let file = format!("{task}.json");
        fs::copy(w.tree.join("proof.json"), w.tree.join(&file)).unwrap();
        (file, preview["selection"].as_str().unwrap().to_owned())
    });
    let barrier = std::sync::Barrier::new(2);
    let mut results = std::thread::scope(|s| {
        let attempt = |i: usize| {
            let (path, selection) = &candidates[i];
            barrier.wait();
            let out = command(
                &w,
                &[
                    "ingest",
                    "evidence",
                    "--run",
                    &p,
                    "--year-month",
                    MONTH,
                    "--evidence-file",
                    path,
                    "--expect-selection",
                    selection,
                ],
            );
            out.status.code().unwrap()
        };
        let first = s.spawn(move || attempt(0));
        [attempt(1), first.join().unwrap()]
    });
    results.sort();
    assert_eq!(results, [0, 2]);
    rebuild(&w);
    let amounts = ["one", "two", "three"].map(|id| {
        report(&w, id)["member_work"]["assigned"]["tokens"]
            .as_u64()
            .unwrap()
    });
    assert_eq!(amounts[0], 0);
    assert_eq!(amounts.into_iter().sum::<u64>(), 400);
}

#[test]
fn tool_member_assignment_survives_late_completion_without_moving_the_request() {
    let (w, p) = started("member-tool");
    ingest(&w, &p, CX);
    close(&w);
    let mut attempt = json!({"source":"codex_tool","instance_id":"private-openai",
        "session_id":super::SESSION,"thread_id":super::SESSION,
        "tool":{"call_id":"private-call","attempt_id":"private-attempt"}});
    super::append(&w, &p, &attempt);
    let tool = rows(&w).into_iter().find(|v| v["is_tool"] == true).unwrap();
    write(
        &w,
        &p,
        &change(
            "tool",
            "correct",
            vec![edit(&tool, "tasks", work(&["two"], false))],
        ),
    );
    attempt["tool"]["result"] = json!({"status":"success","started_at_ms":1,"ended_at_ms":11});
    let dry = success(evidence(&w, &p, &attempt, None));
    success(evidence(&w, &p, &attempt, dry["selection"].as_str()));
    rebuild(&w);
    let x = report(&w, "one");
    let y = report(&w, "two");
    assert_eq!(x["member_work"]["assigned"]["tokens"], 400);
    assert_eq!(x["member_work"]["assigned"]["tool_attempts"], 0);
    assert_eq!(y["member_work"]["assigned"]["tool_attempts"], 1);
    assert_eq!(y["member_work"]["assigned"]["requests"], 0);
    assert_eq!(y["member_work"]["assigned"]["tokens"], 0);
    assert_eq!(x["outcomes"]["tools"]["results"]["succeeded"], 1);
}

pub(super) fn ingest_child(w: &Workspace, run: &str, actor: &str, proof: Value) {
    fs::write(w.tree.join("ag.json"), proof.to_string()).unwrap();
    let from = proof["from"].to_string();
    let to = proof["to"].to_string();
    let args = [
        "antigravity",
        "--file",
        "ag.jsonl",
        "--evidence-file",
        "ag.json",
        "--from-step",
        &from,
        "--to-step",
        &to,
        "--agent-ref",
        actor,
        "--source-anchor",
        "private-transcript",
        "--run",
        run,
        "--year-month",
        MONTH,
        "--runtime",
        AG,
    ];
    let dry = success(command(
        w,
        &[&["ingest", "inspect"][..], &args, &["--harness", T3]].concat(),
    ));
    let commit = || {
        success(command(
            w,
            &[
                &["ingest"][..],
                &args,
                &["--expect-selection", dry["selection"].as_str().unwrap()],
            ]
            .concat(),
        ))
    };
    commit();
    assert_eq!(commit()["events_written"], 0);
}

#[test]
fn a10_register_first_or_late_and_leave_unproven_agents_out_of_the_root() {
    for mode in ["registered", "pending", "delegated"] {
        let (w, p) = started(mode);
        fs::write(
            w.tree.join("ag.jsonl"),
            super::super::ANTI.replace("500", "300"),
        )
        .unwrap();
        ingest(&w, &p, CX);
        close(&w);
        let mut proof = super::super::ag(&p);
        proof.as_object_mut().unwrap().remove("delegation");
        let child = if mode == "registered" {
            let c = register(&w, &p);
            proof["run_id"] = json!(c);
            proof["agent_ref"] = json!("root");
            ingest_child(&w, &c, "root", proof);
            c
        } else {
            if mode == "pending" {
                proof["root_host_thread_id"] = json!(ROOT);
                proof["agent_ref"] = json!("unassigned");
                ingest_child(&w, &p, "unassigned", proof);
                let before = report(&w, "one");
                assert_eq!(before["member_work"]["by_agent"]["unknown"]["tokens"], 400);
                assert_eq!(before["member_work"]["by_runtime"][AG]["tokens"], 400);
                assert_eq!(
                    before["member_work"]["by_agent"][format!("{p}:root")]["tokens"],
                    400
                );
            } else {
                ingest(&w, &p, AG);
            }
            let c = register(&w, &p);
            let r = rows(&w).into_iter().find(|r| r["runtime"] == AG).unwrap();
            write(&w, &p, &transfer(&r, &c, "delegate"));
            c
        };
        rebuild(&w);
        let m = report(&w, "one")["member_work"].clone();
        assert_eq!(m["assigned"]["tokens"], 800);
        for (actor, role) in [(&p, "implementation"), (&child, "review")] {
            let name = format!("{actor}:root");
            assert_eq!(m["by_agent"][&name]["tokens"], 400);
            let row = m["members"]
                .as_array()
                .unwrap()
                .iter()
                .find(|r| r["agent"]["value"]["agent"] == name)
                .unwrap();
            assert_eq!(row["declared_role"], role);
            assert!(row["phase"]["value"]["phase"].is_null());
        }
        let split = success(command(
            &w,
            &["report", "breakdown", &work_item("one"), "--by", "agent"],
        ));
        assert_eq!(split["member_work"], m);
        assert!(
            split["by"]["agent"]["groups"]
                .as_array()
                .unwrap()
                .iter()
                .any(|g| g["key"] == format!("{child}:root") && g["tokens"] == 400)
        );
    }
}

#[test]
fn a10_reassignment_preserves_v1_request_bindings_and_frozen_group_totals() {
    let (w, prior) = started("member-links");
    close(&w);
    let started = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            T3,
            "--runtime",
            CX,
            "--task",
            &work_item("one"),
            "--year-month",
            MONTH,
        ],
    ));
    let p = started["run_id"].as_str().unwrap();
    fs::write(w.tree.join("ag.json"), super::super::ag(p).to_string()).unwrap();
    fs::write(w.tree.join("cx.json"), super::super::cx(p).to_string()).unwrap();
    ingest(&w, p, CX);
    ingest(&w, p, AG);
    close(&w);
    let c = register(&w, p);
    let task = work_item("one");
    let links = || success(command(&w, &["report", "links", &task, "--run", p]));
    let original = links();
    let id = &original["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["tokens"] == 600)
        .unwrap()["reference"];
    let batch = json!({"schema_version":1,"repo":"demo","task_id":task,"links":[{
        "id":"101","kind":"retry","run":p,"previous_run":prior,"source":{"kind":"local_record","id":"91"},
        "scope":{"kind":"requests","refs":[id]}}]});
    fs::write(w.tree.join("links.json"), batch.to_string()).unwrap();
    success(command(&w, &["sync", "links", "--file", "links.json"]));
    let frozen = links();
    let child = rows(&w).into_iter().find(|r| r["runtime"] == AG).unwrap();
    let preview = write(&w, p, &transfer(&child, &c, "link"));
    let bindings = &preview["projected_run"]["unchanged_link_bindings"];
    assert_eq!(bindings.as_array().unwrap().len(), 1);
    assert_eq!(bindings[0]["binding"], frozen["links"][0]["binding"]);
    assert_eq!(bindings[0]["id"], "101");
    write(
        &w,
        p,
        &change(
            "reassign",
            "correct",
            vec![edit(&child, "tasks", work(&["two"], false))],
        ),
    );
    rebuild(&w);
    assert_eq!(links(), frozen);
    super::compare(&w);
    let compared = success(command(
        &w,
        &["report", "compare", "--cohort", "cohort.json"],
    ));
    assert_eq!(compared["all"]["member_work"]["assigned"]["tokens"], 400);
    assert_eq!(
        compared["groups"][0]["member_work"]["assigned"]["tokens"],
        400
    );
    assert_eq!(compared["all"]["member_work"]["observed_request_count"], 1);
    assert_eq!(compared["all"]["member_work"]["request_count_known"], false);
    let filtered = success(command(
        &w,
        &["report", "runs", &work_item("two"), "--run", p],
    ));
    assert_eq!(filtered["matched_runs"], 0);
    assert_eq!(
        filtered["member_work"]["members"][0]["agent"]["value"]["agent"],
        format!("{c}:root")
    );
}

#[test]
fn an_existing_delegation_refuses_the_entire_incompatible_timeline_before_writing() {
    use super::super::timeline::{FILES, fixture, ingest as timeline, snapshot};
    let (w, mut runs, projection) = fixture("delegation-preflight");
    close(&w);
    let parent = &runs[0];
    ingest(&w, parent, AG);
    let child = register(&w, parent);
    let member = &rows(&w)[0];
    write(&w, parent, &transfer(member, &child, "prior"));
    // The third target has already accepted work on a different host
    // thread. All earlier targets must remain unchanged on this error.
    runs[2] = child;
    let before = snapshot(&w, &runs);
    for selection in [None, Some("sel_unrelated")] {
        reject(
            timeline(&w, &runs, &projection, &FILES, selection),
            "invalid_member_endpoint",
        );
        assert_eq!(snapshot(&w, &runs), before);
    }
}

/// Synthetic two-request launch. The client label differs from the
/// independently reported provider model on both outcomes.
fn labeled_pair(w: &Workspace, run: &str, inputs: [u64; 2]) {
    use super::super::{CODEX, collect_range, cx};
    let mut launch = cx(run);
    let mut log = CODEX.lines().next().unwrap().to_owned();
    launch["requests"] = json!([]);
    launch["to"] = json!(2);
    for (position, id, input, output) in [
        (1, "private-ok", inputs[0], 3),
        (2, "private-failed", inputs[1], 5),
    ] {
        let mut request: Value = serde_json::from_str(CODEX.lines().nth(1).unwrap()).unwrap();
        request["ordinal"] = json!(position);
        request["payload"]["response_id"] = json!(id);
        request["timestamp_ms"] = json!(1797900000000_i64 + position);
        request["payload"]["usage"] = json!({"input_tokens":input,"output_tokens":output,
            "cached_input_tokens":0,"cache_write_input_tokens":0});
        log.push('\n');
        log.push_str(&request.to_string());
        launch["requests"]
            .as_array_mut()
            .unwrap()
            .push(json!({"position":position,"response_id":id}));
    }
    fs::write(w.tree.join("cx.json"), launch.to_string()).unwrap();
    fs::write(w.tree.join("cx.jsonl"), log).unwrap();
    let batch = |selection| collect_range(w, run, CX, selection, None, "2");
    let inspected = success(batch(None));
    success(batch(inspected["selection"].as_str()));
    for (id, status) in [("private-ok", "completed"), ("private-failed", "failed")] {
        super::outcomes::submit(
            w,
            run,
            &super::receipt(json!({
                "object":"response","id":id,"model":"gpt-6.2-astra","status":status
            })),
            2,
        );
    }
}

#[test]
fn corrected_quality_follows_the_same_requests_as_the_comparison_amount() {
    use super::super::{CODEX, SESSION, cx};
    let (w, p) = started("corrected-quality");
    labeled_pair(&w, &p, [11, 30]);
    close(&w);
    let failed = rows(&w)
        .into_iter()
        .find(|m| m["state"] == "failed")
        .unwrap();
    write(
        &w,
        &p,
        &change(
            "move",
            "correct",
            vec![edit(&failed, "tasks", work(&["two"], false))],
        ),
    );

    // B also has its own originally linked 10-token request without
    // outcome or provider evidence. Its client label cannot fill the gap.
    let second = success(w.run(
        &w.tree,
        &[
            "start",
            "--harness",
            T3,
            "--runtime",
            CX,
            "--task",
            &work_item("two"),
            "--year-month",
            MONTH,
        ],
    ));
    let q = second["run_id"].as_str().unwrap();
    let distinct = |v: &str| {
        v.replace(SESSION, "private-second-session")
            .replace(ROOT, "private-second-thread")
            .replace("private-response", "private-extra")
    };
    fs::write(w.tree.join("cx.json"), distinct(&cx(q).to_string())).unwrap();
    fs::write(
        w.tree.join("cx.jsonl"),
        distinct(CODEX).replace("300", "8").replace("100", "2"),
    )
    .unwrap();
    ingest(&w, q, CX);
    close(&w);
    rebuild(&w);
    let comparison = two_groups(&w);
    let [a, b, all] = [
        &comparison["groups"][0],
        &comparison["groups"][1],
        &comparison["all"],
    ];
    for (row, tokens, observed, confirmed, succeeded) in
        [(a, 14, 1, 1, 1), (b, 45, 2, 1, 0), (all, 59, 3, 2, 1)]
    {
        let member = &row["member_work"];
        assert_eq!(member["assigned"]["tokens"], tokens);
        let sample = &member["analysis"]["model_quality"];
        assert_eq!(sample["observed_requests"], observed);
        assert_eq!(sample["eligible_requests"], confirmed);
        assert_eq!(sample["unattributed_requests"], observed - confirmed);
        assert_eq!(
            sample["by_model"]["openai/gpt-6.2-astra"],
            json!({"requests":confirmed,"confirmed":confirmed,"succeeded":succeeded})
        );
    }
    assert_eq!(
        b["member_work"]["analysis"]["model_quality"]["excluded"],
        json!({"missing_provider_model":1})
    );
    // The old whole-Run view remains available in JSON.
    assert_eq!(a["included"]["model_quality"]["eligible_requests"], 2);
    assert_eq!(b["included"]["model_quality"]["eligible_requests"], 0);
    let plain = comparison_text(&w, "en", false);
    assert!(
        plain.contains("id=A scope=whole_runs source=included"),
        "{plain}"
    );
    for text in [
        "id=A verified=1/1",
        "id=B verified=1/2",
        "id=all verified=2/3",
    ] {
        assert!(plain.contains(text), "{plain}");
    }
    for (lang, label, history) in [
        (
            "en",
            "Verified outcomes with a model",
            "original whole Runs",
        ),
        ("zh-CN", "模型和结果均可核实", "整次 Run"),
    ] {
        let pretty = comparison_text(&w, lang, true);
        assert!(pretty.contains(history), "{pretty}");
        for n in ["1/1", "1/2", "2/3"] {
            assert!(pretty.contains(&format!("{label} {n}")), "{pretty}");
        }
    }
}

fn comparison_text(w: &Workspace, lang: &str, pretty: bool) -> String {
    cohort_text(w, lang, pretty, "two-groups.json")
}

fn cohort_text(w: &Workspace, lang: &str, pretty: bool, cohort: &str) -> String {
    let mut args = vec![
        "--lang",
        lang,
        "--data-repo",
        w.data.to_str().unwrap(),
        "--repo",
        "demo",
        "report",
        "compare",
        "--cohort",
        cohort,
    ];
    args.push(if pretty { "--pretty" } else { "--compact" });
    let out = crate::run_art(&w.tree, &w.root.join("config.json"), &args);
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

fn two_groups(w: &Workspace) -> Value {
    let cohort = json!({"schema_version":1,"scope":{"dataset":"demo","study":"members","snapshot":"toy","task_family":"fix","difficulty":"M","clock":"utc","start_ms":1,"end_exclusive_ms":100,"cutoff_ms":4102444800000_i64},
        "groups":[{"id":"A","token_basis":"tokens-v1","acceptance_rule":"suite-v1","strategy":[{"role":"implementation"}]},
                  {"id":"B","token_basis":"tokens-v1","acceptance_rule":"suite-v1","strategy":[{"role":"implementation"}]}],
        "members":[{"task_id":work_item("one"),"group":"A","entry_ms":1,"outcome":"unknown","first":"unknown"},
            {"task_id":work_item("two"),"group":"B","entry_ms":1,"outcome":"unknown","first":"unknown"}]});
    fs::write(w.tree.join("two-groups.json"), cohort.to_string()).unwrap();
    success(command(
        w,
        &["report", "compare", "--cohort", "two-groups.json"],
    ))
}

#[test]
fn splitting_a_shared_run_populates_each_groups_model_sample_once() {
    let (w, p) = started("split-quality");
    labeled_pair(&w, &p, [11, 30]);
    success(w.run(
        &w.tree,
        &[
            "link-task",
            "--task",
            &work_item("two"),
            "--run",
            &p,
            "--year-month",
            MONTH,
        ],
    ));
    let edits = rows(&w)
        .iter()
        .map(|row| {
            let task = if row["state"] == "failed" {
                "two"
            } else {
                "one"
            };
            edit(row, "tasks", work(&[task], false))
        })
        .collect();
    write(&w, &p, &change("split", "bind", edits));
    close(&w);
    let result = two_groups(&w);
    for (idx, tokens) in [(0, 14), (1, 35)] {
        let group = &result["groups"][idx];
        assert_eq!(group["included"]["runs"], 0);
        assert_eq!(group["member_work"]["assigned"]["tokens"], tokens);
        let sample = &group["member_work"]["analysis"]["model_quality"];
        assert_eq!(sample["eligible_requests"], 1);
        assert_eq!(sample["observed_requests"], 1);
    }
    assert_eq!(
        result["all"]["member_work"]["analysis"]["model_quality"]["eligible_requests"],
        2
    );
    let plain = comparison_text(&w, "en", false);
    assert!(
        plain.contains("id=A verified=1/1") && plain.contains("id=B verified=1/1"),
        "{plain}"
    );
}

#[test]
fn an_empty_failed_run_limits_the_current_member_amount_and_cost() {
    let (w, run) = started("member-empty-attempt");
    labeled_pair(&w, &run, [0, 0]);
    close(&w);
    let acceptance = || {
        super::work::declared(
            &w,
            json!([{"role":"implementation","runtime_id":CX,"harness":T3}]),
        )
    };
    let baseline = acceptance();
    assert_eq!(baseline["all"]["per_accepted"]["numerator"], 8);
    assert_eq!(
        baseline["all"]["per_accepted_cost"]["numerator_usd"],
        0.00032
    );
    for field in ["per_accepted", "per_accepted_cost"] {
        assert_eq!(baseline["all"][field]["lower_bound"], false);
    }

    success(w.run(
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
            &work_item("one"),
        ],
    ));
    success(w.run(&w.tree, &["end", "--status", "failed"]));
    let before = report(&w, "one");
    rebuild(&w);
    let after = report(&w, "one");
    assert_eq!(before, after);
    assert_eq!(
        after["metric_coverage"]["total_tokens"]["reasons"]["unmeasured_run"],
        1
    );
    let c = acceptance();
    for row in [&c["groups"][0], &c["all"]] {
        assert!(row["included"]["tokens"].is_null());
        assert_eq!(row["included"]["observed_tokens"], 8);
        assert_eq!(
            row["per_accepted"],
            json!({"denominator":1,"lower_bound":true,"numerator":8})
        );
        assert_eq!(
            row["per_accepted_cost"],
            json!({"denominator":1,"lower_bound":true,"numerator_usd":0.00032})
        );
    }
    let plain = cohort_text(&w, "en", false, "plan.json");
    for id in ["A", "all"] {
        let group = plain
            .lines()
            .find(|line| line.contains(&format!("id={id} accepted=")))
            .unwrap();
        assert!(group.contains("tokens=≥8 per_accepted=≥8"), "{group}");
        assert!(
            group.contains("total_usd=unknown observed_usd=0.00032"),
            "{group}"
        );
    }
    for parent in [&after, &c["all"], &c["groups"][0]] {
        let work = &parent["member_work"];
        assert!(work["total_tokens"].is_null());
        assert_eq!(work["assigned"]["tokens"], 8);
        assert_eq!(work["assigned"]["estimated_cost_usd"], 0.00032);
        assert_eq!(work["analysis"]["model_quality"]["observed_requests"], 2);
    }
}
