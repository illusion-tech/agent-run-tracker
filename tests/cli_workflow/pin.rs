//! The data repository's pinned release (#138): `art report doctor`,
//! `art run start` and `art publish` compare this build with
//! `art-version.json` and only report what differs.
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::{Value, json};

use super::{missing_objects, partial_clone, run_art, run_git, temp_dir};

const COMMIT: &str = "0fc14f4f08566b9cb2ec466fd1ae0a1020ec7a9541f0098b4c5b471e6783f98f";

fn art(cwd: &Path, args: &[&str]) -> Output {
    let mut all = vec!["--data-repo", ".", "--repo", "demo"];
    all.extend_from_slice(args);
    run_art(cwd, &cwd.join(".art-config.json"), &all)
}

fn json(cwd: &Path, args: &[&str]) -> Value {
    let mut all = vec!["--json"];
    all.extend_from_slice(args);
    let out = art(cwd, &all);
    assert!(out.status.success(), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn pin(version: &str, commit: &str) -> String {
    format!(
        "{{\n  \"schema_version\": 1,\n  \"version\": \"{version}\",\n  \"commit\": \"{commit}\"\n}}\n"
    )
}

/// A data repository with one commit, pushed to a bare remote that
/// `origin/HEAD` names.
fn data_repo(label: &str, declaration: Option<&str>) -> (PathBuf, String) {
    let root = temp_dir(label);
    let remote = root.join("remote.git");
    let bare = remote.to_str().unwrap();
    run_git(&root, &["init", "--quiet", "--bare", "-b", "main", bare]);
    let data = root.join("data");
    fs::create_dir(&data).unwrap();
    run_git(&data, &["init", "--quiet", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Test Agent"),
        ("user.email", "agent@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        run_git(&data, &["config", key, value]);
    }
    fs::write(data.join(".gitignore"), ".art-config.json\n").unwrap();
    super::declare_datasets(&data);
    if let Some(text) = declaration {
        fs::write(data.join("art-version.json"), text).unwrap();
    }
    run_git(&data, &["add", "-A"]);
    run_git(&data, &["commit", "--quiet", "-m", "base"]);
    run_git(&data, &["remote", "add", "origin", bare]);
    run_git(&data, &["push", "--quiet", "origin", "main"]);
    run_git(&data, &["remote", "set-head", "origin", "main"]);
    let head = run_git(&data, &["rev-parse", "HEAD"]);
    (data, head)
}

fn doctor_pin(data: &Path) -> Value {
    json(data, &["report", "doctor"])["art_pin"].clone()
}

#[test]
fn pin_checks_describe_git_reads_even_without_a_db_in_a_partial_clone() {
    let (source, head) = data_repo("pin-partial", Some(&pin("0.0.1", COMMIT)));
    let root = source.parent().unwrap();
    let blob = run_git(&source, &["rev-parse", "HEAD:art-version.json"]);
    for path in [["run", "start"], ["report", "doctor"]] {
        let data = root.join(path[1]);
        partial_clone(&source, &data);
        super::declare_datasets(&data);
        let desc = json(&data, &["describe", path[0], path[1]]);
        super::diagnostics::assert_git_fetch(&desc);
        assert!(desc["effects"].get("writes_if").is_none());
        assert!(missing_objects(&data).contains(&blob));
        let check = if path[1] == "doctor" {
            assert_eq!(
                desc["effects"]["without_db"],
                json!({"writes":["local_state", "git_objects"]})
            );
            doctor_pin(&data)
        } else {
            let start = json(
                &data,
                &[
                    "run",
                    "start",
                    "--harness",
                    "openai/codex/cli",
                    "--task",
                    "gh:illusion-tech/demo#1",
                ],
            );
            json(&data, &["run", "end", "--status", "succeeded"]);
            start["art_pin"].clone()
        };
        assert_eq!(check["revision"], head);
        assert_eq!(check["status"], "mismatched");
        assert!(!missing_objects(&data).contains(&blob));
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn preflight_uses_only_existing_pin_objects_and_reports_the_local_revision() {
    use agent_run_tracker::pin::{LocalBuild, PinStatus, check_remote_head_local};
    let (source, head) = data_repo("preflight-pin", Some(&pin("0.0.1", COMMIT)));
    let root = source.parent().unwrap();
    let args = [
        "preflight",
        "--task",
        "gh:illusion-tech/demo#203",
        "--harness",
        "openai/codex/desktop",
    ];
    let data = root.join("partial");
    partial_clone(&source, &data);
    super::declare_datasets(&data);
    let before = missing_objects(&data);
    let oid = run_git(&source, &["rev-parse", "HEAD:art-version.json"]);
    assert!(before.contains(&oid));
    // The business checkout has the blob. Its Git variables must neither
    // supply the missing pin nor cause a fetch in the data checkout.
    let trace = root.join("git-trace.jsonl");
    let output = std::process::Command::new(super::art_bin())
        .current_dir(&source)
        .env("GIT_DIR", source.join(".git"))
        .env("GIT_WORK_TREE", &source)
        .env("ART_CONFIG", root.join("config.json"))
        .env("GIT_TRACE2_EVENT", &trace)
        .args(["--json", "--repo", "demo", "--data-repo"])
        .arg(&data)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    let names: Vec<String> = fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .filter(|entry| entry["event"] == "cmd_name")
        .map(|entry| entry["name"].as_str().unwrap().to_owned())
        .collect();
    assert!(names.iter().any(|name| name == "cat-file"), "{names:?}");
    assert!(
        names.iter().all(|name| matches!(
            name.as_str(),
            "rev-parse" | "remote" | "cat-file" | "ls-tree"
        )),
        "{names:?}"
    );
    assert_eq!(report["art_pin"]["status"], "unconfirmed", "{report}");
    assert_eq!(report["art_pin"]["revision"], head);
    assert_eq!(report["art_pin"]["reason"], "pin_unavailable");
    assert!(report["art_pin"]["version_match"].is_null());
    assert_eq!(report["decision"], "stop");
    assert_eq!(missing_objects(&data), before);
    fs::write(source.join("art-version.json"), "broken").unwrap();
    let report = json(&source, &args);
    assert_eq!(report["art_pin"]["status"], "mismatched", "{report}");
    assert_eq!(report["art_pin"]["version_match"], false);
    assert_eq!(report["art_pin"]["reason"], "version");
    assert_eq!(report["art_pin"]["revision"], head);
    assert_eq!(report["checks"]["pin"], "failed");
    let mut build = LocalBuild {
        version: "0.0.1".into(),
        source: "unknown".into(),
        commit: None,
        dirty: None,
    };
    let unknown = check_remote_head_local(&source, &build);
    assert_eq!(unknown.status, PinStatus::Unconfirmed);
    assert_eq!(unknown.reason.as_deref(), Some("source_unknown"));
    assert_eq!(unknown.pinned.unwrap().version, build.version);
    build.source = "crates_io".into();
    assert_eq!(
        check_remote_head_local(&source, &build).status,
        PinStatus::Matched
    );
    run_git(&source, &["remote", "set-head", "origin", "--delete"]);
    let missing = json(&source, &args);
    assert_eq!(missing["art_pin"]["reason"], "no_remote_head");
    assert_eq!(missing["checks"]["pin"], "unavailable");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn publication_preview_does_not_populate_a_partial_clone() {
    let (source, _) = data_repo("preview-partial", Some(&pin("0.0.1", COMMIT)));
    let root = source.parent().unwrap();
    let task = "gh:illusion-tech/demo#1";
    let record = ["sync", "task", "--task", task, "--issue", "1"];
    let preview = ["publish", "--task", task, "--via", "push", "--dry-run"];
    let data = root.join("preview");
    partial_clone(&source, &data);
    super::declare_datasets(&data);
    json(&data, &record);
    let missing = missing_objects(&data);
    assert!(missing.contains(&run_git(&source, &["rev-parse", "HEAD:art-version.json"])));
    let report = json(&data, &preview);
    assert_eq!(report["art_pin"]["status"], "unconfirmed");
    assert_eq!(report["art_pin"]["reason"], "pin_unavailable");
    assert_eq!(missing_objects(&data), missing);

    // A pin is advisory. A baseline record is required for comparison.
    json(&source, &record);
    super::validate_base::commit(&source, "published task");
    let data = root.join("compare");
    partial_clone(&source, &data);
    super::declare_datasets(&data);
    json(&data, &record);
    let missing = missing_objects(&data);
    let path = "HEAD:data/v1/repos/demo/tasks/0000-0999/task-1.json";
    let task_blob = run_git(&source, &["rev-parse", path]);
    assert!(missing.contains(&task_blob));
    let out = art(&data, &preview);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(missing_objects(&data), missing);

    // Once the caller supplies just that blob, the same preview can run.
    run_git(&data, &["cat-file", "blob", path]);
    let mut expected = missing;
    expected.remove(&task_blob);
    assert_eq!(json(&data, &preview)["dry_run"], true);
    assert_eq!(missing_objects(&data), expected);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn start_publish_and_doctor_report_a_pin_this_build_does_not_match() {
    let (data, head) = data_repo("pin-mismatch", Some(&pin("0.0.1", COMMIT)));
    let install = "cargo install agent-run-tracker --version 0.0.1 --locked";
    let expected = |check: &Value| {
        assert_eq!(check["status"], "mismatched", "{check}");
        assert_eq!(check["reason"], "version");
        assert_eq!(check["revision"], head.as_str());
        assert_eq!(
            check["pinned"],
            json!({"version": "0.0.1", "commit": COMMIT})
        );
        assert_eq!(check["local"]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(check["install"], install);
    };

    let task = "gh:illusion-tech/demo#1";
    let start = json(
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
    assert!(start["run_id"].is_string());
    expected(&start["art_pin"]);
    json(&data, &["run", "end", "--status", "succeeded"]);

    let preview = json(
        &data,
        &["publish", "--task", task, "--via", "push", "--dry-run"],
    );
    assert_eq!(preview["base"], head.as_str());
    expected(&preview["art_pin"]);
    expected(&doctor_pin(&data));

    // Text output warns on stderr and keeps stdout as it was.
    let args = ["publish", "--task", task, "--via", "push", "--dry-run"];
    let out = art(&data, &args);
    assert!(out.status.success(), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Note: This art is") && stderr.contains(install),
        "{stderr}"
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("0.0.1"));
    let mut zh = vec!["--lang", "zh-CN"];
    zh.extend_from_slice(&args);
    let out = art(&data, &zh);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("注意：当前 art 为") && stderr.contains(install),
        "{stderr}"
    );
    let mut quiet = vec!["--quiet"];
    quiet.extend_from_slice(&args);
    assert!(art(&data, &quiet).stderr.is_empty());

    let compact = String::from_utf8(art(&data, &["report", "doctor", "--compact"]).stdout).unwrap();
    let row = compact
        .lines()
        .find(|line| line.starts_with("Pin "))
        .unwrap();
    assert!(
        row.contains("status=mismatched reason=version")
            && row.contains("pinned=0.0.1")
            && row.contains(&format!("revision={}", &head[..12])),
        "{row}"
    );

    // A real publication checks before its push and reports the result too.
    let pushed = json(
        &data,
        &[
            "publish",
            "--task",
            task,
            "--via",
            "push",
            "--expect-scope",
            preview["selection"].as_str().unwrap(),
        ],
    );
    assert_eq!(pushed["published"], true);
    expected(&pushed["art_pin"]);
}

#[test]
fn the_pin_comes_from_origin_head_not_from_the_working_tree() {
    let (data, head) = data_repo("pin-remote-head", Some(&pin("0.0.1", COMMIT)));
    // An unpushed or unapproved change in the checkout does not count.
    fs::write(data.join("art-version.json"), pin("9.9.9", COMMIT)).unwrap();
    let check = doctor_pin(&data);
    assert_eq!(check["pinned"]["version"], "0.0.1");
    assert_eq!(check["revision"], head.as_str());

    // A commit that origin/HEAD does not name does not count either.
    run_git(&data, &["commit", "--quiet", "-am", "local"]);
    assert_eq!(doctor_pin(&data)["pinned"]["version"], "0.0.1");
}

/// The shared remote need not be named `origin`: the only remote stands
/// for it. Several remotes without `origin` cannot be told apart, which is
/// reported; no branch is guessed.
#[test]
fn the_only_remote_is_read_whatever_its_name() {
    let (data, _) = data_repo("pin-upstream", Some(&pin("0.0.1", COMMIT)));
    let bare = run_git(&data, &["remote", "get-url", "origin"]);
    run_git(&data, &["remote", "rename", "origin", "upstream"]);
    let check = doctor_pin(&data);
    assert_eq!(check["remote"], "upstream", "{check}");
    assert_eq!(check["pinned"]["version"], "0.0.1", "{check}");

    // Its upstream/HEAD missing: told, with the command for this remote.
    run_git(&data, &["remote", "set-head", "upstream", "--delete"]);
    let check = doctor_pin(&data);
    assert_eq!(
        (check["status"].as_str(), check["reason"].as_str()),
        (Some("unconfirmed"), Some("no_remote_head"))
    );
    assert_eq!(check["remote"], "upstream");
    let out = art(&data, &["report", "doctor"]);
    let pretty = String::from_utf8_lossy(&out.stdout);
    assert!(
        pretty.contains("git remote set-head upstream --auto"),
        "{pretty}"
    );
    run_git(&data, &["remote", "set-head", "upstream", "main"]);

    // A second remote, and neither is origin: not known which to read.
    run_git(&data, &["remote", "add", "mirror", bare.trim()]);
    let check = doctor_pin(&data);
    assert_eq!(
        (check["status"].as_str(), check["reason"].as_str()),
        (Some("unconfirmed"), Some("ambiguous_remote"))
    );
    assert!(check.get("remote").is_none() && check.get("pinned").is_none());
    let start = json(&data, &["run", "start", "--harness", "openai/codex/cli"]);
    assert_eq!(start["art_pin"]["reason"], "ambiguous_remote", "{start}");

    // With origin among them, origin is read.
    run_git(&data, &["remote", "rename", "mirror", "origin"]);
    run_git(&data, &["fetch", "--quiet", "origin"]);
    run_git(&data, &["remote", "set-head", "origin", "main"]);
    let check = doctor_pin(&data);
    assert_eq!(check["remote"], "origin", "{check}");
    assert_eq!(check["pinned"]["version"], "0.0.1", "{check}");
}

#[test]
fn a_missing_or_broken_pin_is_reported_without_failing() {
    // origin without origin/HEAD: the pin cannot be found, which is told,
    // with the fix; a guessed branch or the working tree never stands in.
    let (data, _) = data_repo("pin-no-head", Some(&pin("0.0.1", COMMIT)));
    run_git(&data, &["remote", "set-head", "origin", "--delete"]);
    let check = doctor_pin(&data);
    assert_eq!(check["status"], "unconfirmed");
    assert_eq!(check["reason"], "no_remote_head");
    assert!(check.get("revision").is_none() && check.get("pinned").is_none());
    let start = json(&data, &["run", "start", "--harness", "openai/codex/cli"]);
    assert_eq!(start["art_pin"]["reason"], "no_remote_head", "{start}");
    let out = art(&data, &["report", "doctor", "--compact"]);
    let compact = String::from_utf8_lossy(&out.stdout);
    assert!(
        compact.contains("status=unconfirmed reason=no_remote_head"),
        "{compact}"
    );

    // No origin at all: a local data directory has nothing to check.
    let (data, _) = data_repo("pin-no-remote", Some(&pin("0.0.1", COMMIT)));
    run_git(&data, &["remote", "remove", "origin"]);
    let check = doctor_pin(&data);
    assert_eq!(
        (check["status"].as_str(), check["reason"].as_str()),
        (Some("absent"), Some("no_remote"))
    );
    let start = json(&data, &["run", "start", "--harness", "openai/codex/cli"]);
    assert!(start.get("art_pin").is_none(), "{start}");

    let (data, head) = data_repo("pin-no-file", None);
    let check = doctor_pin(&data);
    assert_eq!(
        (check["status"].as_str(), check["reason"].as_str()),
        (Some("absent"), Some("no_file"))
    );
    assert_eq!(check["revision"], head.as_str());
    assert!(check.get("pinned").is_none() && check.get("install").is_none());

    let duplicate = pin("0.0.1", COMMIT).replace("\n}", ",\n  \"version\": \"0.0.2\"\n}");
    let (data, _) = data_repo("pin-invalid", Some(&duplicate));
    let check = doctor_pin(&data);
    assert_eq!(check["status"], "invalid");
    assert!(
        check["reason"]
            .as_str()
            .unwrap()
            .contains("duplicate field"),
        "{check}"
    );
    let start = json(&data, &["run", "start", "--harness", "openai/codex/cli"]);
    assert_eq!(start["art_pin"]["status"], "invalid");
}

#[test]
fn the_pinned_release_itself_matches() {
    let commit = env!("ART_BUILD_COMMIT");
    if commit.is_empty() {
        eprintln!("skipped: this build does not know its commit");
        return;
    }
    let (data, _) = data_repo("pin-match", Some(&pin(env!("CARGO_PKG_VERSION"), commit)));
    let check = doctor_pin(&data);
    // A build with uncommitted input changes is not the pinned release.
    let expected = match env!("ART_BUILD_DIRTY") {
        "false" => ("matched", None),
        _ => ("mismatched", Some("dirty")),
    };
    assert_eq!(
        (check["status"].as_str().unwrap(), check["reason"].as_str()),
        expected,
        "{check}"
    );
    let start = json(&data, &["run", "start", "--harness", "openai/codex/cli"]);
    assert_eq!(start.get("art_pin").is_some(), expected.0 != "matched");
}
