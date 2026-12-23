//! A Run can predate the final PR tip by several rebases (#177).
use super::{TASK, Workspace, run_git};
use serde_json::Value;
use std::fs;

fn sync(w: &Workspace, tip: &str, args: &[&str]) -> Value {
    let range = format!("{tip}^..{tip}");
    let mut flags = vec![
        "sync",
        "pr",
        "--pr",
        "175",
        "--task",
        TASK,
        "--pr-range",
        &range,
        "--main-range",
        "landing^..landing",
    ];
    flags.extend_from_slice(args);
    w.json(&w.work, &flags)
}

fn land(w: &Workspace, tip: &str) -> String {
    run_git(&w.work, &["checkout", "-qb", "landing", &format!("{tip}^")]);
    w.commit("landing-base", "another change");
    run_git(&w.work, &["cherry-pick", tip]);
    run_git(&w.work, &["rev-parse", "HEAD"])
}

fn unresolved(w: &Workspace) -> Vec<Value> {
    w.json(&w.work, &["report", "doctor"])["unresolved_commits"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn rewrite_chain_resolves_one_run_once_and_survives_a_cold_rebuild() {
    let w = Workspace::new("rewrite-chain", "sha256");
    let (run, file) = w.start();
    let old = w.commit("feature", "implementation");
    assert!(w.link(&w.work, &run, &old).status.success());
    run_git(&w.work, &["checkout", "-qb", "second", "HEAD^"]);
    w.commit("base1", "first update");
    run_git(&w.work, &["cherry-pick", &old]);
    let middle = run_git(&w.work, &["rev-parse", "HEAD"]);
    assert!(w.link(&w.work, &run, &middle).status.success());
    run_git(&w.work, &["checkout", "-qb", "final", "HEAD^"]);
    w.commit("base2", "second update");
    run_git(&w.work, &["cherry-pick", &middle]);
    let tip = run_git(&w.work, &["rev-parse", "HEAD"]);
    assert!(w.link(&w.work, &run, &tip).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let before = fs::read(&file).unwrap();
    let landed = land(&w, &tip);
    assert_eq!(sync(&w, &tip, &[])["resolved"], 1);
    let gaps = unresolved(&w);
    assert_eq!(gaps.len(), 2);
    assert!(gaps.iter().any(|item| item["original_oid"] == old));
    assert!(gaps.iter().all(|item| {
        item["unresolved_reason"]
            .as_str()
            .unwrap()
            .contains("--rewrite")
    }));
    let chain = format!("{run}:{old}:{middle}:{tip}");
    for _ in 0..2 {
        let result = sync(&w, &tip, &["--rewrite", &chain, "--rewrite", &chain]);
        assert_eq!(result["run_links"]["total"], 1);
        assert_eq!(result["resolved"], 1);
        assert_eq!(result["run_links"]["resolved"], 1);
        assert!(unresolved(&w).is_empty());
        let task = w.json(&w.work, &["report", "task", TASK]);
        assert_eq!(task["runs"][0]["commit_count"], 1);
        let mut db = agent_run_tracker::store::TelemetryDb::open_in_memory().unwrap();
        db.rebuild_repo_dir(&w.data.join("data/v1/repos/demo"))
            .unwrap();
        assert_eq!(
            db.commit_link_main_oid(&run, &old).unwrap(),
            (Some(landed.clone()), None)
        );
        assert_eq!(fs::read(&file).unwrap(), before);
    }
}

fn conflict_case(tamper: bool) -> (Workspace, String, String, String) {
    let w = Workspace::new("rewrite-conflict", "sha1");
    w.commit("guide", "old example");
    let (run, _) = w.start();
    fs::write(w.work.join("guide"), "note on old example").unwrap();
    run_git(&w.work, &["add", "guide"]);
    let old = w.commit("source", "fix coverage");
    assert!(w.link(&w.work, &run, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    run_git(&w.work, &["checkout", "-qb", "updated", "HEAD^"]);
    w.commit("guide", "entirely new example");
    fs::write(
        w.work.join("source"),
        if tamper {
            "unexpected change"
        } else {
            "fix coverage"
        },
    )
    .unwrap();
    run_git(&w.work, &["add", "source"]);
    run_git(&w.work, &["commit", "-C", &old]);
    let tip = run_git(&w.work, &["rev-parse", "HEAD"]);
    land(&w, &tip);
    (w, run, old, tip)
}

#[test]
fn conflicted_rewrite_requires_explicit_evidence_and_exact_surviving_changes() {
    for tamper in [false, true] {
        let (w, run, old, tip) = conflict_case(tamper);
        let chain = format!("{run}:{old}:{tip}");
        let given = &["--rewrite", chain.as_str()];
        let result = sync(&w, &tip, given);
        assert_eq!(result["resolved"], 1);
        assert_eq!(result["run_links"]["resolved"], 0);
        assert_eq!(unresolved(&w)[0]["unresolved_reason"], "rewrite_conflict");
        let result = sync(&w, &tip, &["--rewrite", &chain, "--keep-base", &old]);
        if tamper {
            assert_eq!(result["run_links"]["resolved"], 0);
            assert_eq!(
                unresolved(&w)[0]["unresolved_reason"],
                "rewrite_tree_mismatch"
            );
        } else {
            assert_eq!(result["run_links"]["resolved"], 1);
            assert!(unresolved(&w).is_empty());
            let record = fs::read_to_string(result["path"].as_str().unwrap()).unwrap();
            assert!(!record.contains("guide"));
            let json: Value = serde_json::from_str(&record).unwrap();
            assert_eq!(json["commit_rewrites"][0]["kept_base"][0], old);
            assert!(
                w.json(&w.work, &["validate", w.data.to_str().unwrap()])["ok"]
                    .as_bool()
                    .unwrap()
            );
        }
    }
}

#[test]
fn rewrite_does_not_claim_another_run_or_an_explicitly_different_pr() {
    let w = Workspace::new("rewrite-owners", "sha1");
    let (run, _) = w.start();
    let old = w.commit("file", "change");
    assert!(w.link(&w.work, &run, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let (other, _) = w.start();
    w.json(
        &w.work,
        &["run", "link-commit", "--oid", &old, "--pr", "176"],
    );
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    run_git(&w.work, &["checkout", "-qb", "updated", "HEAD^"]);
    w.commit("base", "new base");
    run_git(&w.work, &["cherry-pick", &old]);
    let tip = run_git(&w.work, &["rev-parse", "HEAD"]);
    land(&w, &tip);
    let chain = format!("{run}:{old}:{tip}");
    let second = format!("{other}:{old}:{tip}");
    let result = sync(&w, &tip, &["--rewrite", &chain]);
    assert_eq!(result["run_links"]["resolved"], 1);
    let gaps = unresolved(&w);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["run_id"], other);
    assert_eq!(gaps[0]["pr_number"], 176);
    let result = sync(&w, &tip, &["--rewrite", &chain, "--rewrite", &second]);
    assert_eq!(result["run_links"]["resolved"], 1);
    let gaps = unresolved(&w);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["pr_number"], 176);
    assert_eq!(gaps[0]["unresolved_reason"], "rewrite_owner_conflict");
}

#[test]
fn missing_objects_ambiguous_chains_and_identical_patches_do_not_guess_a_link() {
    let w = Workspace::new("rewrite-ambiguous", "sha1");
    let (run, _) = w.start();
    let old = w.commit("file", "same patch");
    assert!(w.link(&w.work, &run, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    run_git(&w.work, &["checkout", "-qb", "updated", "HEAD^"]);
    w.commit("base", "new base");
    run_git(&w.work, &["cherry-pick", &old]);
    run_git(&w.work, &["commit", "--amend", "-m", "different message"]);
    let tip = run_git(&w.work, &["rev-parse", "HEAD"]);
    land(&w, &tip);
    let chain = format!("{run}:{old}:{tip}");
    let missing = format!("{run}:{old}:{}:{tip}", "e".repeat(40));
    sync(&w, &tip, &["--rewrite", &missing]);
    assert_eq!(
        unresolved(&w)[0]["unresolved_reason"],
        "rewrite_object_missing"
    );
    sync(&w, &tip, &["--rewrite", &chain]);
    assert_eq!(
        unresolved(&w)[0]["unresolved_reason"],
        "rewrite_metadata_mismatch"
    );
    let result = sync(&w, &tip, &["--rewrite", &chain, "--rewrite", &missing]);
    assert_eq!(result["run_links"]["total"], 1);
    assert_eq!(result["run_links"]["resolved"], 0);
    assert_eq!(unresolved(&w)[0]["unresolved_reason"], "rewrite_ambiguous");
    let path = result["path"].as_str().unwrap();
    let before = fs::read(path).unwrap();
    for extra in [vec![], vec!["--rewrite", "not-an-oid"]] {
        let mut args = vec![
            "sync",
            "pr",
            "--task",
            TASK,
            "--pr",
            "175",
            "--pr-range",
            "updated^..updated",
            "--main-range",
            "landing^..landing",
        ];
        args.extend(extra);
        assert!(!w.art(&w.work, &args).status.success());
        assert_eq!(fs::read(path).unwrap(), before);
    }
}

#[test]
fn a_different_primary_run_on_the_final_commit_blocks_the_rewrite() {
    let w = Workspace::new("rewrite-primary", "sha1");
    let (run, _) = w.start();
    let old = w.commit("file", "implementation");
    assert!(w.link(&w.work, &run, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    run_git(&w.work, &["checkout", "-qb", "updated", "HEAD^"]);
    w.commit("base", "new base");
    run_git(&w.work, &["cherry-pick", &old]);
    let tip = run_git(&w.work, &["rev-parse", "HEAD"]);
    let (other, _) = w.start();
    assert!(w.link(&w.work, &other, &tip).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    land(&w, &tip);
    let result = sync(&w, &tip, &["--rewrite", &format!("{run}:{old}:{tip}")]);
    assert_eq!(result["resolved"], 1);
    assert_eq!(result["run_links"]["resolved"], 0);
    let gaps = unresolved(&w);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["run_id"], run);
    assert_eq!(gaps[0]["unresolved_reason"], "rewrite_owner_conflict");
}

#[test]
fn a_missing_original_object_does_not_hide_the_final_pr_mapping() {
    let w = Workspace::new("rewrite-absent", "sha1");
    let (run, file) = w.start();
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let old = "a".repeat(40);
    assert!(w.link(&w.outside, &run, &old).status.success());
    let before = fs::read(file.as_path()).unwrap();
    let tip = w.commit("file", "implementation");
    land(&w, &tip);
    let result = sync(&w, &tip, &["--rewrite", &format!("{run}:{old}:{tip}")]);
    assert_eq!(result["resolved"], 1);
    assert_eq!(result["run_links"]["resolved"], 0);
    assert_eq!(
        result["run_links"]["unresolved"][0],
        "rewrite_object_missing"
    );
    assert_eq!(
        unresolved(&w)[0]["unresolved_reason"],
        "rewrite_object_missing"
    );
    assert_eq!(fs::read(file).unwrap(), before);
}
