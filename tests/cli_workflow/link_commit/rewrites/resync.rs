//! Persisted Git evidence and the current set of projectable links can differ.
use super::{TASK, Workspace, conflict_case, rebased, rejected, run_git, sync, unresolved};
use serde_json::Value;
use std::{fs, path::PathBuf};

struct Case {
    w: Workspace,
    run_file: PathBuf,
    old: String,
    tip: String,
    chain: String,
    pr: PathBuf,
}

fn verified(label: &str) -> Case {
    let w = Workspace::new(label, "sha1");
    let (run, run_file) = w.start();
    let old = w.commit("feature", "implementation");
    assert!(w.link(&w.work, &run, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let tip = rebased(&w, &old);
    let chain = format!("{run}:{old}:{tip}");
    let first = sync(&w, &tip, &["--rewrite", &chain]);
    assert_eq!(first["run_links"]["resolved"], 1);
    let pr = PathBuf::from(first["path"].as_str().unwrap());
    Case {
        w,
        run_file,
        old,
        tip,
        chain,
        pr,
    }
}

fn check_transient(result: &Value, reason: &str) {
    assert_eq!(result["run_links"]["total"], 1, "{result}");
    assert_eq!(result["run_links"]["resolved"], 0);
    assert_eq!(result["run_links"]["unresolved"][0], reason);
}

#[test]
fn competing_pr_cannot_erase_or_downgrade_stored_proof() {
    let Case {
        w,
        old,
        tip,
        chain,
        pr,
        ..
    } = verified("resync-overlap");
    let before = fs::read(&pr).unwrap();
    let other = w.json(
        &w.work,
        &[
            "sync",
            "pr",
            "--pr",
            "176",
            "--task",
            TASK,
            "--pr-range",
            "updated^..updated",
            "--main-range",
            "landing^..landing",
        ],
    );
    let gap = &unresolved(&w)[0];
    assert_eq!(gap["unresolved_reason"], "rewrite_ambiguous");
    assert!(gap["pr_number"].is_null());
    assert_eq!(
        gap["rewrite_candidates"],
        serde_json::json!([{
            "pr_number": 175, "first_oid": old, "final_oid": tip,
            "chain_reason": null, "projection_reason": "rewrite_ambiguous"
        }])
    );
    check_transient(&sync(&w, &tip, &[]), "rewrite_ambiguous");
    rejected(
        &w,
        &[
            "sync",
            "pr",
            "--pr",
            "175",
            "--pr-range",
            "updated^..updated",
            "--main-range",
            "landing^..landing",
        ],
        "rewrite_owner_conflict",
    );
    assert_eq!(fs::read(&pr).unwrap(), before);

    run_git(
        &w.root,
        &[
            "clone",
            "--no-local",
            "--single-branch",
            "--branch",
            "landing",
            "work",
            "outside",
        ],
    );
    run_git(
        &w.outside,
        &["fetch", "origin", "refs/heads/updated:refs/heads/updated"],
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
    let r = sync(
        &w,
        &tip,
        &[
            "--git-repo",
            w.outside.to_str().unwrap(),
            "--rewrite",
            &chain,
        ],
    );
    check_transient(&r, "rewrite_ambiguous");
    assert_eq!(fs::read(&pr).unwrap(), before);
    fs::rename(other["path"].as_str().unwrap(), w.root.join("other.json")).unwrap();
    assert!(unresolved(&w).is_empty());
    assert_eq!(sync(&w, &tip, &[])["run_links"]["resolved"], 1);
}

#[test]
fn a_missing_run_can_be_restored_without_reverification_but_cannot_authorize_a_new_chain() {
    let Case {
        w,
        run_file,
        tip,
        chain,
        pr,
        ..
    } = verified("resync-absent-run");
    let before = fs::read(&pr).unwrap();
    let absent = w.root.join("run.jsonl");
    fs::rename(&run_file, &absent).unwrap();
    for args in [vec![], vec!["--rewrite", chain.as_str()]] {
        check_transient(&sync(&w, &tip, &args), "rewrite_link_missing");
        assert_eq!(fs::read(&pr).unwrap(), before);
    }
    rejected(
        &w,
        &[
            "sync",
            "pr",
            "--pr",
            "176",
            "--task",
            TASK,
            "--pr-range",
            "updated^..updated",
            "--main-range",
            "landing^..landing",
            "--rewrite",
            &chain,
        ],
        "rewrite_link_missing",
    );
    fs::rename(absent, run_file).unwrap();
    assert!(unresolved(&w).is_empty());
    assert_eq!(sync(&w, &tip, &[])["run_links"]["resolved"], 1);
}

#[test]
fn missing_task_identifies_the_ownership_problem_and_keeps_the_file() {
    let Case { w, pr, .. } = verified("resync-no-task");
    let before = fs::read(&pr).unwrap();
    let error = rejected(
        &w,
        &[
            "sync",
            "pr",
            "--pr",
            "175",
            "--pr-range",
            "updated^..updated",
            "--main-range",
            "landing^..landing",
        ],
        "rewrite_evidence_conflict",
    );
    assert!(
        error.contains("rewrite_owner_conflict") && error.contains("--task"),
        "{error}"
    );
    assert_eq!(fs::read(pr).unwrap(), before);
}

#[test]
fn missing_blobs_only_reuse_evidence_for_the_exact_verified_chain() {
    let (w, run, old, tip) = conflict_case(false);
    let chain = format!("{run}:{old}:{tip}");
    run_git(&w.work, &["config", "uploadpack.allowFilter", "true"]);
    run_git(
        &w.work,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    run_git(
        &w.root,
        &[
            "clone",
            "--no-local",
            "--no-checkout",
            "--filter=blob:none",
            "work",
            "outside",
        ],
    );
    let guide = run_git(&w.work, &["rev-parse", &format!("{old}:guide")]);
    let missing = || {
        run_git(
            &w.outside,
            &["rev-list", "--objects", "--all", "--missing=print"],
        )
        .lines()
        .any(|s| s == format!("?{guide}"))
    };
    let args = [
        "--git-repo",
        w.outside.to_str().unwrap(),
        "--rewrite",
        &chain,
    ];
    assert!(missing());
    let first = sync(&w, &tip, &args);
    check_transient(&first, "rewrite_replay_unavailable");
    let full = sync(&w, &tip, &["--rewrite", &chain, "--keep-base", &old]);
    assert_eq!(full["run_links"]["resolved"], 1);
    let path = full["path"].as_str().unwrap();
    let before = fs::read(path).unwrap();
    let result = sync(&w, &tip, &args);
    assert_eq!(result["run_links"]["resolved"], 1);
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(missing());
}

#[test]
fn correcting_a_wrong_pr_requires_the_exact_chain_and_leaves_the_run_intact() {
    let Case {
        w,
        pr,
        chain,
        run_file,
        old,
        tip,
    } = verified("resync-drop");
    let before = fs::read(&pr).unwrap();
    let original = fs::read(&run_file).unwrap();
    let corrected = [
        "sync",
        "pr",
        "--pr",
        "175",
        "--task",
        TASK,
        "--pr-range",
        "updated~2..updated^",
        "--main-range",
        "updated~2..updated^",
    ];
    let error = rejected(&w, &corrected, "rewrite_evidence_conflict");
    assert!(
        error.contains("rewrite_target_outside_pr") && error.contains("--drop-rewrite"),
        "{error}"
    );
    let wrong = chain.replace(&old, &"a".repeat(40));
    let args = |spec: &str| {
        let mut args = corrected.to_vec();
        args.extend(["--drop-rewrite", spec]);
        w.art(&w.work, &args)
    };
    for spec in [&wrong, &chain.replace(&tip, &"f".repeat(40))] {
        let out = args(spec);
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("rewrite_drop_not_found"),
            "{out:?}"
        );
        assert_eq!(fs::read(&pr).unwrap(), before);
    }
    let out = args(&chain);
    assert!(out.status.success(), "{out:?}");
    let corrected: Value = serde_json::from_slice(&fs::read(pr).unwrap()).unwrap();
    assert!(corrected.get("commit_rewrites").is_none());
    assert_eq!(corrected["commit_mappings"].as_array().unwrap().len(), 1);
    let right = w.json(
        &w.work,
        &[
            "sync",
            "pr",
            "--pr",
            "176",
            "--task",
            TASK,
            "--pr-range",
            "updated^..updated",
            "--main-range",
            "landing^..landing",
            "--rewrite",
            &chain,
        ],
    );
    assert_eq!(right["run_links"]["resolved"], 1);
    assert!(unresolved(&w).is_empty());
    assert_eq!(fs::read(run_file).unwrap(), original);
}
