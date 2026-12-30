//! A Run can predate the final PR tip by several rebases (#177).
use super::{TASK, Workspace, run_git};
use serde_json::Value;
use std::fs;

#[path = "rewrites/diagnostics.rs"]
mod diagnostics;
#[path = "rewrites/resync.rs"]
mod resync;
#[path = "rewrites/shallow.rs"]
mod shallow;

fn rejected(w: &Workspace, args: &[&str], reason: &str) -> String {
    let out = w.art(&w.work, args);
    assert!(!out.status.success(), "expected {reason}: {out:?}");
    let message = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(message.contains(reason), "{message}");
    message
}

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
        item.get("rewrite_candidates").is_none()
            && item["unresolved_reason"]
                .as_str()
                .unwrap()
                .contains("--rewrite")
    }));
    let chain = format!("{run}:{old}:{middle}:{tip}");
    let a = format!("{run}:{old}:{tip}");
    let b = format!("{run}:{middle}:{tip}");
    let path = w.data.join("data/v1/repos/demo/prs/0000-0999/pr-175.json");
    let pr_before = fs::read(&path).unwrap();
    rejected(
        &w,
        &[
            "sync",
            "pr",
            "--pr",
            "175",
            "--task",
            TASK,
            "--pr-range",
            "final^..final",
            "--main-range",
            "landing^..landing",
            "--rewrite",
            &a,
            "--rewrite",
            &b,
        ],
        "rewrite_merge_chains",
    );
    assert_eq!(fs::read(&path).unwrap(), pr_before);
    // A verified suffix can be extended to include the original version.
    assert_eq!(
        sync(&w, &tip, &["--rewrite", &b])["run_links"]["resolved"],
        1
    );
    assert_eq!(unresolved(&w)[0]["original_oid"], old);
    assert_eq!(
        sync(&w, &tip, &["--rewrite", &chain])["run_links"]["resolved"],
        1
    );
    assert!(unresolved(&w).is_empty());
    // A previous client allowed both individually valid paths. Move from
    // that ambiguous state to a single chain without editing the Run file.
    let mut legacy: Value = serde_json::from_slice(&pr_before).unwrap();
    legacy["commit_rewrites"] = serde_json::json!([
        {"run_id":run,"oids":[old,tip],"unresolved_reason":null},
        {"run_id":run,"oids":[middle,tip],"unresolved_reason":null}
    ]);
    fs::write(&path, legacy.to_string()).unwrap();
    assert_eq!(unresolved(&w)[0]["unresolved_reason"], "rewrite_ambiguous");
    // Both paths passed Git verification. A partial replacement loses A.
    rejected(
        &w,
        &[
            "sync",
            "pr",
            "--pr",
            "175",
            "--task",
            TASK,
            "--pr-range",
            "final^..final",
            "--main-range",
            "landing^..landing",
            "--rewrite",
            &b,
        ],
        "rewrite_evidence_conflict",
    );
    assert_eq!(fs::read_to_string(&path).unwrap(), legacy.to_string());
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
        let gap = &unresolved(&w)[0];
        assert_eq!(gap["unresolved_reason"], "rewrite_conflict");
        assert_eq!(
            gap["rewrite_candidates"],
            serde_json::json!([{
                "pr_number": 175, "first_oid": old, "final_oid": tip, "chain_reason": "rewrite_conflict"
            }])
        );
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
            let repeated = sync(&w, &tip, given);
            assert_eq!(repeated["run_links"]["resolved"], 1);
            assert_eq!(
                fs::read_to_string(result["path"].as_str().unwrap()).unwrap(),
                record
            );
            assert!(unresolved(&w).is_empty());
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
    assert_eq!(gaps[0]["rewrite_candidates"][0]["pr_number"], 175);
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
    let res = sync(&w, &tip, &[]);
    assert!(res["run_links"].is_null());
    assert!(unresolved(&w)[0].get("rewrite_candidates").is_none());
    assert!(
        unresolved(&w)[0]["unresolved_reason"]
            .as_str()
            .unwrap()
            .starts_with("unmapped_commit")
    );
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

fn rebased(w: &Workspace, old: &str) -> String {
    run_git(&w.work, &["checkout", "-qb", "updated", "HEAD^"]);
    w.commit("new-base", "another change");
    run_git(&w.work, &["cherry-pick", old]);
    let tip = run_git(&w.work, &["rev-parse", "HEAD"]);
    land(w, &tip);
    tip
}

#[test]
fn a_failed_attempt_does_not_reserve_a_target_or_require_manual_edits() {
    let w = Workspace::new("rewrite-correct", "sha1");
    let (run, _) = w.start();
    let bad = w.commit("other", "different change");
    let old = w.commit("feature", "implementation");
    for oid in [&bad, &old] {
        assert!(w.link(&w.work, &run, oid).status.success());
    }
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let tip = rebased(&w, &old);
    let wrong = format!("{run}:{bad}:{tip}");
    let right = format!("{run}:{old}:{tip}");
    let first = sync(&w, &tip, &["--rewrite", &wrong]);
    assert_eq!(
        first["run_links"]["unresolved"][0],
        "rewrite_metadata_mismatch"
    );
    let path = first["path"].as_str().unwrap();
    let mut legacy: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    legacy["commit_rewrites"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({
            "run_id":run,"oids":[old,tip],"unresolved_reason":null
        }));
    // Only eligible claims can compete for a name, including in an old file.
    let first_bytes = fs::read(path).unwrap();
    fs::write(path, legacy.to_string()).unwrap();
    let gaps = unresolved(&w);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["original_oid"], bad);
    fs::write(path, first_bytes).unwrap();
    let corrected = sync(&w, &tip, &["--rewrite", &right]);
    assert_eq!(corrected["run_links"]["resolved"], 1);
    let gaps = unresolved(&w);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["original_oid"], bad);
}

#[test]
fn resync_without_old_objects_preserves_verified_evidence_and_refuses_a_changed_landing() {
    let w = Workspace::new("rewrite-resync", "sha1");
    let (run, _) = w.start();
    let old = w.commit("feature", "implementation");
    assert!(w.link(&w.work, &run, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let tip = rebased(&w, &old);
    let chain = format!("{run}:{old}:{tip}");
    let first = sync(&w, &tip, &["--rewrite", &chain]);
    let path = first["path"].as_str().unwrap();
    let read = || serde_json::from_slice::<Value>(&fs::read(path).unwrap()).unwrap();
    let proof = read()["commit_rewrites"].clone();
    assert_eq!(first["run_links"]["resolved"], 1);
    run_git(
        &w.outside,
        &[
            "init",
            "--template=",
            "-b",
            "scratch",
            "--object-format=sha1",
        ],
    );
    run_git(
        &w.outside,
        &[
            "fetch",
            "--no-tags",
            w.work.to_str().unwrap(),
            "refs/heads/updated:refs/heads/updated",
            "refs/heads/landing:refs/heads/landing",
        ],
    );
    assert!(
        !std::process::Command::new("git")
            .current_dir(&w.outside)
            .args(["cat-file", "-e", &old])
            .output()
            .unwrap()
            .status
            .success()
    );
    for extra in [vec!["--rewrite", chain.as_str()], vec![]] {
        let mut args = vec![
            "--git-repo",
            w.outside.to_str().unwrap(),
            "--rework-rounds",
            "2",
        ];
        args.extend(extra);
        let result = sync(&w, &tip, &args);
        assert_eq!(result["run_links"]["resolved"], 1);
        assert_eq!(read()["review_rework_rounds"], 2);
        assert_eq!(read()["commit_rewrites"], proof);
        assert!(unresolved(&w).is_empty());
    }
    let before = fs::read(path).unwrap();
    let error = rejected(
        &w,
        &[
            "sync",
            "pr",
            "--pr",
            "175",
            "--task",
            TASK,
            "--pr-range",
            "updated^..updated",
            "--main-range",
            "updated^..updated",
            "--rewrite",
            &chain,
        ],
        "rewrite_evidence_conflict",
    );
    assert!(
        error.contains("rewrite_landing_changed")
            && error.contains(&tip)
            && error.contains(&run_git(&w.work, &["rev-parse", "landing"])),
        "{error}"
    );
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn direct_mapping_still_overrides_an_earlier_unresolved_pr_or_a_mistaken_pr_hint() {
    let w = Workspace::new("rewrite-direct", "sha1");
    w.start();
    let old = w.commit("file", "feature");
    w.json(
        &w.work,
        &["run", "link-commit", "--oid", &old, "--pr", "176"],
    );
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let (run, _) = w.start();
    assert!(w.link(&w.work, &run, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    land(&w, &old);
    sync(&w, &old, &[]);
    assert!(unresolved(&w).is_empty());
    w.json(
        &w.work,
        &[
            "sync",
            "pr",
            "--pr",
            "174",
            "--task",
            TASK,
            "--pr-range",
            "main^..main",
            "--main-range",
            "landing~2..landing",
        ],
    );
    assert!(unresolved(&w).is_empty());
}

#[test]
fn trailer_identifies_the_primary_and_allows_a_contributing_run() {
    let w = Workspace::new("rewrite-trailer", "sha1");
    let (owner, _) = w.start();
    let old = w.commit("feature", &format!("implementation\n\nAgent-Run: {owner}"));
    assert!(w.link(&w.work, &owner, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let (helper, _) = w.start();
    w.json(
        &w.work,
        &[
            "run",
            "link-commit",
            "--oid",
            &old,
            "--role",
            "contributing",
        ],
    );
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let tip = rebased(&w, &old);
    let result = sync(
        &w,
        &tip,
        &[
            "--rewrite",
            &format!("{owner}:{old}:{tip}"),
            "--rewrite",
            &format!("{helper}:{old}:{tip}"),
        ],
    );
    assert_eq!(result["run_links"]["resolved"], 2);
    assert!(unresolved(&w).is_empty());
    let path = result["path"].as_str().unwrap();
    let before = fs::read(path).unwrap();
    let contributing = format!("{helper}:{old}:{tip}");
    sync(&w, &tip, &["--rewrite", &contributing]);
    rejected(
        &w,
        &[
            "sync",
            "pr",
            "--pr",
            "175",
            "--task",
            TASK,
            "--pr-range",
            "updated^..updated",
            "--main-range",
            "landing^..landing",
            "--drop-rewrite",
            &contributing,
            "--rewrite",
            &contributing,
        ],
        "rewrite_drop_conflict",
    );
    assert_eq!(fs::read(path).unwrap(), before);
    let retained = sync(&w, &tip, &["--drop-rewrite", &contributing]);
    assert_eq!(retained["run_links"]["resolved"], 1);
    let gaps = unresolved(&w);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0]["run_id"], helper);
}

#[test]
fn invalid_rewrite_identifies_the_pr_file() {
    let w = Workspace::new("rewrite-invalid", "sha1");
    let (run, _) = w.start();
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let old = w.commit("feature", "implementation");
    land(&w, &old);
    let result = sync(&w, &old, &[]);
    let path = result["path"].as_str().unwrap();
    let mut bad: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    bad["commit_rewrites"] =
        serde_json::json!([{"run_id":run,"oids":["bad",old],"unresolved_reason":null}]);
    fs::write(path, bad.to_string()).unwrap();
    for args in [["report", "doctor"], ["validate", w.data.to_str().unwrap()]] {
        rejected(&w, &args, "pr-175.json");
        rejected(&w, &args, "invalid_rewrite_chain");
    }
}

#[test]
fn keep_base_rejects_a_hidden_submodule_pointer_change() {
    let w = Workspace::new("rewrite-gitlink", "sha1");
    let stage_pointer = |oid: &str| {
        run_git(
            &w.work,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("160000,{oid},dep"),
            ],
        );
    };
    stage_pointer(&"1".repeat(40));
    w.commit(
        ".gitmodules",
        "[submodule \"dep\"]\npath = dep\nignore = all\n",
    );
    w.commit("guide", "original");
    let (run, _) = w.start();
    fs::write(w.work.join("guide"), "conflicted edit").unwrap();
    run_git(&w.work, &["add", "guide"]);
    let old = w.commit("feature", "implementation");
    assert!(w.link(&w.work, &run, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    run_git(&w.work, &["checkout", "-qb", "updated", "HEAD^"]);
    w.commit("guide", "new parent");
    run_git(&w.work, &["checkout", &old, "--", "feature"]);
    stage_pointer(&"2".repeat(40));
    run_git(&w.work, &["commit", "-C", &old]);
    let tip = run_git(&w.work, &["rev-parse", "HEAD"]);
    land(&w, &tip);
    let result = sync(
        &w,
        &tip,
        &[
            "--rewrite",
            &format!("{run}:{old}:{tip}"),
            "--keep-base",
            &old,
        ],
    );
    assert_eq!(
        result["run_links"]["unresolved"][0],
        "rewrite_tree_mismatch"
    );
    // A previous client could have certified this chain with ignore=all.
    // A fresh comparison contradicts that result. Do not silently overwrite.
    let path = result["path"].as_str().unwrap();
    let mut legacy: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    legacy["commit_rewrites"][0]["unresolved_reason"] = Value::Null;
    legacy["commit_rewrites"][0]["kept_base"] = serde_json::json!([old]);
    let before = legacy.to_string();
    fs::write(path, &before).unwrap();
    let error = rejected(
        &w,
        &[
            "sync",
            "pr",
            "--pr",
            "175",
            "--task",
            TASK,
            "--pr-range",
            "updated^..updated",
            "--main-range",
            "landing^..landing",
            "--rewrite",
            &format!("{run}:{old}:{tip}"),
        ],
        "rewrite_evidence_conflict",
    );
    assert!(error.contains("rewrite_tree_mismatch"), "{error}");
    assert_eq!(fs::read_to_string(path).unwrap(), before);
}

#[test]
fn signature_display_does_not_change_commit_identity() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let w = Workspace::new("rewrite-signature", "sha1");
    let (run, _) = w.start();
    let oid = w.commit("feature", "implementation");
    // A synthetic signature header triggers Git's display code without
    // depending on the user's keys, trust store or signing program.
    let raw = run_git(&w.work, &["cat-file", "commit", &oid]);
    let signed = raw.replacen(
        "\n\n",
        "\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n ZmFrZQ==\n -----END PGP SIGNATURE-----\n\n",
        1,
    );
    let mut hash = Command::new("git")
        .current_dir(&w.work)
        .args(["hash-object", "-t", "commit", "-w", "--stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    writeln!(hash.stdin.take().unwrap(), "{signed}").unwrap();
    let output = hash.wait_with_output().unwrap();
    assert!(output.status.success());
    let old = String::from_utf8(output.stdout).unwrap().trim().to_owned();
    assert!(w.link(&w.work, &run, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let tip = rebased(&w, &old);
    run_git(&w.work, &["config", "log.showSignature", "true"]);
    run_git(
        &w.work,
        &["config", "gpg.program", "art-test-no-such-program"],
    );
    let result = sync(&w, &tip, &["--rewrite", &format!("{run}:{old}:{tip}")]);
    assert_eq!(result["run_links"]["resolved"], 1);
}

#[test]
fn sync_pr_describes_the_objects_it_fetches_in_a_partial_clone() {
    let w = Workspace::new("sync-pr-partial", "sha1");
    w.commit("feature", "implementation");
    let blob = run_git(&w.work, &["rev-parse", "HEAD:feature"]);
    crate::partial_clone(&w.work, &w.outside);
    let desc = w.json(&w.outside, &["describe", "sync", "pr"]);
    crate::diagnostics::assert_git_fetch(&desc);
    assert!(crate::missing_objects(&w.outside).contains(&blob));
    let range = "HEAD^..HEAD";
    let result = w.json(
        &w.outside,
        &[
            "sync",
            "pr",
            "--pr",
            "175",
            "--task",
            TASK,
            "--pr-range",
            range,
            "--main-range",
            range,
        ],
    );
    assert_eq!(result["resolved"], 1);
    assert!(!crate::missing_objects(&w.outside).contains(&blob));
}

#[test]
fn landing_replay_can_fetch_promised_blobs_from_a_local_partial_clone() {
    use agent_run_tracker::git_sync::{ReplayVerdict, verify_rebased_replay};
    let w = Workspace::new("rewrite-partial", "sha1");
    let base = (0..40).map(|i| format!("line {i}\n")).collect::<String>();
    w.commit("file", &base);
    let change = w.commit("file", &base.replace("line 2\n", "first change\n"));
    run_git(&w.work, &["checkout", "-qb", "landing", "HEAD^"]);
    run_git(&w.work, &["mv", "file", "renamed"]);
    w.commit("renamed", &base.replace("line 35\n", "other change\n"));
    run_git(&w.work, &["cherry-pick", &change]);
    let main = run_git(&w.work, &["rev-parse", "HEAD"]);
    crate::partial_clone(&w.work, &w.outside);
    assert!(!crate::missing_objects(&w.outside).is_empty());
    let outcome = verify_rebased_replay(&w.outside, &change, &main);
    assert_eq!(
        outcome.verdict,
        ReplayVerdict::Matched,
        "{:?}",
        outcome.diagnostic
    );
}
