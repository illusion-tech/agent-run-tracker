//! A failed chain explains unresolved links without proving any of its steps.
use super::{TASK, Workspace, conflict_case, land, run_git, sync, unresolved};
use agent_run_tracker::store::TelemetryDb;
use serde_json::{Value, json};
use std::fs;

#[test]
fn first_conflict_explains_even_the_unchecked_suffix_until_keep_base_verifies_it() {
    // The fixture's landing is a clean replay of the middle version.
    // Use it as the final PR tip and create a fresh landing for that tip.
    let (w, run, old, middle) = conflict_case(false);
    run_git(&w.work, &["branch", "-m", "final"]);
    let tip = run_git(&w.work, &["rev-parse", "HEAD"]);
    for oid in [&middle, &tip] {
        assert!(w.link(&w.work, &run, oid).status.success());
    }
    run_git(&w.work, &["checkout", "-qb", "landing", "final^"]);
    w.commit("other-base", "another update");
    run_git(&w.work, &["cherry-pick", &tip]);
    let chain = format!("{run}:{old}:{middle}:{tip}");
    let failed = sync(&w, "final", &["--rewrite", &chain]);
    assert_eq!(failed["run_links"]["resolved"], 0);
    let gaps = unresolved(&w);
    assert_eq!(gaps.len(), 2);
    let suffix = gaps.iter().find(|g| g["original_oid"] == middle).unwrap();
    assert_eq!(
        suffix["rewrite_candidates"],
        json!([{
            "pr_number": 175, "first_oid": old, "final_oid": tip, "chain_reason": "rewrite_conflict"
        }])
    );
    let verified = sync(&w, "final", &["--rewrite", &chain, "--keep-base", &old]);
    assert_eq!(verified["run_links"]["resolved"], 1);
    assert!(unresolved(&w).is_empty());
    let task = w.json(&w.work, &["report", "task", TASK]);
    assert_eq!(task["runs"][0]["commit_count"], 1);
}

#[test]
fn later_conflict_explains_the_whole_chain_without_landing_or_folding_it() {
    for format in ["sha1", "sha256"] {
        let w = Workspace::new("rewrite-later-conflict", format);
        w.commit("note", "base");
        let (run, file) = w.start();
        fs::write(w.work.join("note"), "feature").unwrap();
        run_git(&w.work, &["add", "note"]);
        let old = w.commit("file", "implementation");
        run_git(&w.work, &["checkout", "-qb", "second", "HEAD^"]);
        w.commit("unrelated", "new base");
        run_git(&w.work, &["cherry-pick", &old]);
        let middle = run_git(&w.work, &["rev-parse", "HEAD"]);
        run_git(&w.work, &["checkout", "-qb", "final", "HEAD^"]);
        w.commit("note", "upstream");
        fs::write(w.work.join("note"), "manual edit").unwrap();
        run_git(&w.work, &["add", "note"]);
        run_git(&w.work, &["checkout", &middle, "--", "file"]);
        run_git(&w.work, &["commit", "-C", &middle]);
        let tip = run_git(&w.work, &["rev-parse", "HEAD"]);
        for oid in [&old, &middle, &tip] {
            assert!(w.link(&w.work, &run, oid).status.success());
        }
        w.json(&w.work, &["run", "end", "--status", "succeeded"]);
        let before = fs::read(&file).unwrap();
        let landed = land(&w, &tip);
        let chain = format!("{run}:{old}:{middle}:{tip}");
        let mut previous = None;
        for _ in 0..2 {
            let result = sync(&w, "final", &["--rewrite", &chain]);
            assert_eq!(result["resolved"], 1);
            assert_eq!(
                result["run_links"],
                json!({
                    "total": 1, "resolved": 0, "unresolved": ["rewrite_conflict"]
                })
            );
            let gaps = unresolved(&w);
            assert_eq!(gaps.len(), 2);
            let mut db = TelemetryDb::open_in_memory().unwrap();
            db.rebuild_repo_dir(&w.data.join("data/v1/repos/demo"))
                .unwrap();
            for oid in [&middle, &old] {
                let gap = gaps.iter().find(|g| g["original_oid"] == *oid).unwrap();
                assert_eq!(gap["unresolved_reason"], "rewrite_conflict", "{gap}");
                assert!(gap["pr_number"].is_null());
                assert_eq!(
                    gap["rewrite_candidates"],
                    json!([{
                        "pr_number": 175, "first_oid": old, "final_oid": tip,
                        "chain_reason": "rewrite_conflict"
                    }])
                );
                assert_eq!(db.commit_link_main_oid(&run, oid).unwrap().0, None);
            }
            assert_eq!(
                db.commit_link_main_oid(&run, &tip).unwrap(),
                (Some(landed.clone()), None)
            );
            let task = w.json(&w.work, &["report", "task", TASK]);
            assert_eq!(task["runs"][0]["commit_count"], 3);
            if let Some(earlier) = previous.replace(gaps.clone()) {
                assert_eq!(earlier, gaps);
            }
        }
        let failed = sync(&w, "final", &["--rewrite", &chain, "--keep-base", &middle]);
        assert_eq!(
            failed["run_links"]["unresolved"],
            json!(["rewrite_tree_mismatch"])
        );
        for gap in unresolved(&w) {
            assert_eq!(
                gap["rewrite_candidates"][0]["chain_reason"],
                "rewrite_tree_mismatch"
            );
        }
        assert_eq!(fs::read(file).unwrap(), before);
    }
}

#[test]
fn legacy_attempts_compete_only_as_diagnostics_for_matching_run_links() {
    let w = Workspace::new("rewrite-candidates", "sha1");
    let (run, file) = w.start();
    let old = w.commit("file", "feature");
    let middle = w.commit("file", "next version");
    let other = w.commit("file", "another chain");
    let direct = w.commit("file", "direct link");
    let landed = w.commit("file", "landed link");
    let merge = run_git(
        &w.work,
        &[
            "commit-tree",
            "HEAD^{tree}",
            "-p",
            &old,
            "-p",
            &middle,
            "-m",
            "removed merge",
        ],
    );
    for oid in [&old, &middle, &other, &direct, &landed, &merge] {
        assert!(w.link(&w.work, &run, oid).status.success());
    }
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let before = fs::read(&file).unwrap();
    let (another_run, _) = w.start();
    assert!(w.link(&w.work, &another_run, &middle).status.success());
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);

    // Neither PR stores a failing step. An unrelated mapping for an earlier
    // name can also block a chain before its saved Git verdict is consulted.
    let dir = w.data.join("data/v1/repos/demo");
    let bucket = dir.join("prs/0000-0999");
    fs::create_dir_all(&bucket).unwrap();
    let a = "a".repeat(40);
    let b = "b".repeat(40);
    let c = "c".repeat(40);
    let write_pr = |number, mappings: Value, chains: Value| {
        let record = json!({
            "schema_version": 1, "repo": "demo", "pr_number": number, "task_id": TASK,
            "merged": true, "review_rework_rounds": null,
            "commit_mappings": mappings, "commit_rewrites": chains
        });
        fs::write(bucket.join(format!("pr-{number}.json")), record.to_string()).unwrap();
    };
    write_pr(
        20,
        json!([{"original_oid": b, "main_oid": c}]),
        json!([{
            "run_id": run, "oids": [other, middle, b], "unresolved_reason": "rewrite_tree_mismatch"
        }]),
    );
    let attempted = json!({
        "run_id": run, "oids": [old, middle, direct, landed, a], "unresolved_reason": "rewrite_conflict"
    });
    write_pr(
        3,
        json!([{"original_oid": a, "main_oid": c}]),
        json!([attempted, attempted]),
    );
    write_pr(
        7,
        json!([
            {"original_oid": direct, "main_oid": null, "unresolved_reason": "replay_conflict"},
            {"original_oid": landed, "main_oid": c}
        ]),
        json!([]),
    );

    let gaps = unresolved(&w);
    assert_eq!(gaps.len(), 6, "{gaps:?}");
    let gap = |id: &str, oid: &str| {
        gaps.iter()
            .find(|g| g["run_id"] == id && g["original_oid"] == oid)
            .unwrap()
    };
    for g in [gap(&another_run, &middle), gap(&run, &merge)] {
        assert!(g.get("rewrite_candidates").is_none());
        assert!(g["pr_number"].is_null());
        assert!(
            g["unresolved_reason"]
                .as_str()
                .unwrap()
                .starts_with("unmapped_commit")
        );
    }
    let shared = gap(&run, &middle);
    assert!(shared["pr_number"].is_null());
    assert_eq!(shared["unresolved_reason"], "rewrite_ambiguous");
    assert_eq!(
        shared["rewrite_candidates"],
        json!([
            {"pr_number": 3, "first_oid": old, "final_oid": a, "chain_reason": "rewrite_conflict",
             "projection_reason": "rewrite_ambiguous"},
            {"pr_number": 20, "first_oid": other, "final_oid": b, "chain_reason": "rewrite_tree_mismatch"}
        ])
    );
    assert_eq!(gap(&run, &direct)["pr_number"], 7);
    assert_eq!(gap(&run, &direct)["unresolved_reason"], "replay_conflict");
    assert_eq!(gap(&run, &direct)["rewrite_candidates"][0]["pr_number"], 3);

    let cache = w.root.join("projection.db");
    TelemetryDb::open(&cache)
        .unwrap()
        .rebuild_repo_dir(&dir)
        .unwrap();
    let mut db = TelemetryDb::open(&cache).unwrap();
    assert_eq!(
        db.commit_link_main_oid(&run, &landed).unwrap(),
        (Some(c), None)
    );
    assert_eq!(
        json!(db.doctor_report().unwrap().unresolved_commits),
        json!(gaps)
    );
    // Replace the input with a pre-rewrites record and reload the same cache.
    let path = bucket.join("pr-3.json");
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    record.as_object_mut().unwrap().remove("commit_rewrites");
    fs::write(&path, record.to_string()).unwrap();
    db.rebuild_repo_dir(&dir).unwrap();
    let reloaded = db.doctor_report().unwrap();
    let remaining = reloaded
        .unresolved_commits
        .iter()
        .find(|g| g.run_id == run && g.original_oid == middle)
        .unwrap();
    assert_eq!(remaining.rewrite_candidates.len(), 1);
    assert_eq!(remaining.rewrite_candidates[0].pr_number, 20);
    assert_eq!(
        remaining.unresolved_reason.as_deref(),
        Some("rewrite_tree_mismatch")
    );
    assert_eq!(fs::read(file).unwrap(), before);
}
