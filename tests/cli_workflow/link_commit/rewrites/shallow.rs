//! The old PR tip may have been recovered separately at depth one.
use super::{Workspace, land, run_git, sync, unresolved};
use std::{fs, process::Command};

struct Shallow {
    w: Workspace,
    tip: String,
    chain: String,
}

fn clone_for_replay(w: &Workspace, branch: &str) {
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
    run_git(&w.outside, &["fetch", "origin", branch]);
}

fn shallow(label: &str, include_parent: bool) -> Shallow {
    let w = Workspace::new(label, "sha1");
    let parent = w.commit("base", "old base");
    let (run, _) = w.start();
    let old = w.commit("feature", "implementation");
    assert!(w.link(&w.work, &run, &old).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    // Make the original parent reachable from the new history only in
    // the second case. Fetching the original tip never deepens it.
    let fork = if include_parent { "HEAD^" } else { "HEAD~2" };
    run_git(&w.work, &["checkout", "-qb", "updated", fork]);
    w.commit("base", "new base");
    run_git(&w.work, &["cherry-pick", &old]);
    let tip = run_git(&w.work, &["rev-parse", "HEAD"]);
    land(&w, &tip);
    clone_for_replay(&w, "updated");
    run_git(&w.outside, &["fetch", "--depth=1", "origin", &old]);
    assert_eq!(
        run_git(&w.outside, &["show", "-s", "--format=%P", &old]),
        ""
    );
    assert!(
        run_git(&w.outside, &["cat-file", "commit", &old])
            .lines()
            .any(|l| l == format!("parent {parent}"))
    );
    let available = Command::new("git")
        .current_dir(&w.outside)
        .args(["cat-file", "-e", &parent])
        .output()
        .unwrap()
        .status
        .success();
    assert_eq!(available, include_parent);
    let chain = format!("{run}:{old}:{tip}");
    Shallow { w, tip, chain }
}

#[test]
fn missing_shallow_parent_is_recoverable_only_for_a_verified_chain() {
    let Shallow { w, tip, chain } = shallow("shallow-missing", false);
    let args = [
        "--git-repo",
        w.outside.to_str().unwrap(),
        "--rewrite",
        &chain,
    ];
    let first = sync(&w, &tip, &args);
    assert_eq!(first["run_links"]["resolved"], 0);
    assert_eq!(
        first["run_links"]["unresolved"][0],
        "rewrite_object_missing"
    );
    assert_eq!(
        unresolved(&w)[0]["unresolved_reason"],
        "rewrite_object_missing"
    );

    let full = sync(&w, &tip, &["--rewrite", &chain]);
    assert_eq!(full["run_links"]["resolved"], 1);
    let path = full["path"].as_str().unwrap();
    let before = fs::read(path).unwrap();
    let repeated = sync(&w, &tip, &args);
    assert_eq!(repeated["run_links"]["resolved"], 1);
    assert_eq!(fs::read(path).unwrap(), before);
    assert!(unresolved(&w).is_empty());
}

#[test]
fn a_shallow_tip_can_be_replayed_when_its_parent_is_already_local() {
    let Shallow { w, tip, chain } = shallow("shallow-local", true);
    let result = sync(
        &w,
        &tip,
        &[
            "--git-repo",
            w.outside.to_str().unwrap(),
            "--rewrite",
            &chain,
        ],
    );
    assert_eq!(result["run_links"]["resolved"], 1, "{result}");
    assert!(unresolved(&w).is_empty());
}

#[test]
fn real_roots_and_merges_are_invalid_even_with_parent_lines_in_the_message() {
    let w = Workspace::new("rewrite-parents", "sha256");
    let base = run_git(&w.work, &["rev-parse", "HEAD"]);
    let first = w.commit("base", "parent");
    let tree = run_git(&w.work, &["rev-parse", "HEAD^{tree}"]);
    let message = format!("subject\n\nparent {base}");
    let root = run_git(&w.work, &["commit-tree", &tree, "-m", &message]);
    let merge = run_git(
        &w.work,
        &[
            "commit-tree",
            &tree,
            "-p",
            &base,
            "-p",
            &first,
            "-m",
            &message,
        ],
    );
    let (run, _) = w.start();
    for oid in [&root, &merge] {
        assert!(w.link(&w.work, &run, oid).status.success());
    }
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let tip = w.commit("feature", &message);
    land(&w, &tip);
    run_git(&w.work, &["branch", "old-root", &root]);
    run_git(&w.work, &["branch", "old-merge", &merge]);
    clone_for_replay(&w, "main");
    run_git(
        &w.outside,
        &["fetch", "--depth=1", "origin", "old-root", "old-merge"],
    );
    for oid in [&root, &merge] {
        assert_eq!(run_git(&w.outside, &["show", "-s", "--format=%P", oid]), "");
        let result = sync(
            &w,
            &tip,
            &[
                "--git-repo",
                w.outside.to_str().unwrap(),
                "--rewrite",
                &format!("{run}:{oid}:{tip}"),
            ],
        );
        assert_eq!(
            result["run_links"]["unresolved"][0],
            "rewrite_invalid_commit"
        );
    }
}
