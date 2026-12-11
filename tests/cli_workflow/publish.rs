//! `art publish` through the CLI: the JSON of a dry run and of a push to a
//! bare repository that stands in for the remote.
use std::path::Path;
use std::process::Output;

use serde_json::Value;

use super::{run_art, run_git, temp_dir};

fn art(cwd: &Path, args: &[&str]) -> Output {
    let mut all = vec!["--json", "--data-repo", ".", "--repo", "demo"];
    all.extend_from_slice(args);
    run_art(cwd, &cwd.join(".art-config.json"), &all)
}

fn json(cwd: &Path, args: &[&str]) -> Value {
    let out = art(cwd, args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn publish_reports_what_it_pushes() {
    let root = temp_dir("publish-cli");
    let remote = root.join("remote.git");
    run_git(
        &root,
        &[
            "init",
            "--quiet",
            "--bare",
            "-b",
            "main",
            remote.to_str().unwrap(),
        ],
    );
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    run_git(&data, &["init", "--quiet", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Test Agent"),
        ("user.email", "agent@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        run_git(&data, &["config", key, value]);
    }
    std::fs::write(data.join(".gitignore"), ".art-config.json\n").unwrap();
    super::declare_datasets(&data);
    run_git(&data, &["add", "-A"]);
    run_git(&data, &["commit", "--quiet", "-m", "base"]);
    run_git(
        &data,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    run_git(&data, &["push", "--quiet", "origin", "main"]);

    let task = "gh:illusion-tech/demo#1";
    json(
        &data,
        &[
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            task,
        ],
    );
    json(&data, &["run", "end", "--status", "succeeded"]);

    let publish = ["publish", "--task", task, "--via", "push"];
    let mut dry = publish.to_vec();
    dry.push("--dry-run");
    let preview = json(&data, &dry);
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["published"], false);
    assert_eq!(preview["base_current"], true);
    assert_eq!(preview["files"][0]["kind"], "run");
    assert_eq!(preview["files"][0]["status"], "added");
    assert!(preview.get("commit").is_none());

    let pushed = json(&data, &publish);
    assert_eq!(pushed["published"], true);
    assert_eq!(pushed["task"], task);
    assert_eq!(pushed["base_branch"], "main");
    assert_eq!(
        pushed["commit"].as_str().unwrap(),
        run_git(&remote, &["rev-parse", "main"]).trim()
    );
    let again = json(&data, &publish);
    assert_eq!(again["published"], false);
    assert_eq!(again["files"][0]["status"], "unchanged");

    // A merge method needs auto-merge, and auto-merge needs a pull request.
    let out = art(
        &data,
        &[
            "publish",
            "--task",
            task,
            "--via",
            "pr",
            "--merge-method",
            "rebase",
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let out = art(
        &data,
        &["publish", "--task", task, "--via", "push", "--auto-merge"],
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["kind"], "validation");
    let _ = std::fs::remove_dir_all(root);
}
