use std::fs;
use std::path::Path;
use std::process::Output;

use serde_json::{Value, json};

use super::{run_art, run_git, temp_dir};

fn command(root: &Path, args: &[&str]) -> Output {
    command_in(root, "demo", args)
}

fn command_in(root: &Path, repo: &str, args: &[&str]) -> Output {
    let mut opts = vec!["--data-repo", ".", "--repo", repo];
    opts.extend_from_slice(args);
    run_art(root, &root.join("config.json"), &opts)
}

fn json_in(root: &Path, repo: &str, args: &[&str]) -> Value {
    let out = command_in(root, repo, args);
    assert!(out.status.success(), "{repo} {args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn art(root: &Path, args: &[&str]) -> String {
    let output = command(root, args);
    assert!(output.status.success(), "art {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

/// A Git repository that is also a data repository, which declares every
/// dataset that the tests write to as recording work items of
/// `gh:illusion-tech/demo`.
fn init_git(root: &Path) {
    for key in [
        "demo",
        "org",
        "org/demo",
        "Org/Demo",
        "org/runs",
        "org/prs",
        "org/tasks",
        "org/roads",
        "org/PRS",
        "org/RUNS",
        "org/TASKS",
        "LaneFlow",
        "laneflow",
        "core",
        "org/core",
        "mobile",
        "other",
    ] {
        super::support::declare(root, key);
    }
    run_git(root, &["init", "--template=", "-b", "main"]);
    run_git(root, &["config", "user.name", "Test Agent"]);
    run_git(root, &["config", "user.email", "test@example.com"]);
    run_git(root, &["commit", "--allow-empty", "-m", "base"]);
}

const SYNC_PR: &[&str] = &[
    "--json",
    "sync",
    "pr",
    "--pr-range",
    "HEAD..HEAD",
    "--main-range",
    "HEAD..HEAD",
    "--pr",
];

#[path = "pr_ownership.rs"]
mod ownership;

#[test]
fn sync_and_reports_distinguish_unknown_zero_and_positive_rework() {
    let root = temp_dir("pr-rework");
    init_git(&root);
    let sync = |pr: &str, flags: &[&str]| {
        let mut args = SYNC_PR.to_vec();
        args.push(pr);
        args.extend_from_slice(flags);
        let result: Value = serde_json::from_str(&art(&root, &args)).unwrap();
        let bytes = fs::read(root.join(result["path"].as_str().unwrap())).unwrap();
        let record: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            result.get("review_rework_rounds"),
            record.get("review_rework_rounds")
        );
        record
    };

    let unknown = sync("1", &["--task", "gh:illusion-tech/demo#1"]);
    assert_eq!(unknown.get("review_rework_rounds"), Some(&Value::Null));
    assert_eq!(unknown.get("first_review_passed"), Some(&Value::Null));
    let task = art(
        &root,
        &["report", "task", "gh:illusion-tech/demo#1", "--compact"],
    );
    assert!(task.contains("observed_rounds=n/a"), "{task}");
    let zero = sync(
        "2",
        &["--task", "gh:illusion-tech/demo#1", "--rework-rounds", "0"],
    );
    assert_eq!(zero["review_rework_rounds"], 0);
    assert_eq!(zero.get("first_review_passed"), Some(&Value::Null));
    let reworked = sync(
        "3",
        &["--rework-rounds", "2", "--first-review-passed", "false"],
    );
    assert_eq!(reworked["review_rework_rounds"], 2);
    assert_eq!(reworked["first_review_passed"], false);
    let validated: Value = serde_json::from_str(&art(&root, &["--json", "validate"])).unwrap();
    assert_eq!(validated["files_checked"], 3);

    let summary: Value =
        serde_json::from_str(&art(&root, &["--json", "report", "summary"])).unwrap();
    assert_eq!(summary["total_tasks"], 1);
    assert_eq!(
        summary["pr_rework"],
        json!({
            "zero_round_prs": 1, "reworked_prs": 1, "unknown_prs": 1, "observed_rounds": 2
        })
    );
    let task: Value = serde_json::from_str(&art(
        &root,
        &["--json", "report", "task", "gh:illusion-tech/demo#1"],
    ))
    .unwrap();
    assert_eq!(
        task["pr_rework"],
        json!({
            "zero_round_prs": 1, "reworked_prs": 0, "unknown_prs": 1, "observed_rounds": 0
        })
    );
    let doctor: Value = serde_json::from_str(&art(&root, &["--json", "report", "doctor"])).unwrap();
    assert_eq!(
        doctor["missing_rework_rounds"],
        json!([
            {"repo": "demo", "pr_number": 1, "task_id": "gh:illusion-tech/demo#1"}
        ])
    );
    let gaps = art(&root, &["report", "doctor", "--compact"]);
    assert!(
        gaps.contains("demo#1") && gaps.contains("review_rework_rounds"),
        "{gaps}"
    );
    let counts = art(&root, &["report", "summary", "--compact"]);
    assert!(
        counts.contains("zero_round_prs=1") && counts.contains("unknown_prs=1"),
        "{counts}"
    );
    sync(
        "1",
        &["--task", "gh:illusion-tech/demo#2", "--rework-rounds", "2"],
    );
    let summary: Value =
        serde_json::from_str(&art(&root, &["--json", "report", "summary"])).unwrap();
    assert_eq!(summary["total_tasks"], 2);
    assert_eq!(summary["pr_rework"]["unknown_prs"], 0);
    let doctor: Value = serde_json::from_str(&art(&root, &["--json", "report", "doctor"])).unwrap();
    assert_eq!(doctor["missing_rework_rounds"], json!([]));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn resync_preserves_private_permissions_and_refuses_readonly_records() {
    let root = temp_dir("pr-permissions");
    init_git(&root);
    let mut args = SYNC_PR.to_vec();
    args.push("13");
    art(&root, &args);
    let path = root.join("data/v1/repos/demo/prs/0000-0999/pr-13.json");
    let original = fs::metadata(&path).unwrap().permissions();
    args.extend(["--rework-rounds", "2"]);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for mode in [0o600, 0o660] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            art(&root, &args);
            assert_eq!(
                fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                mode
            );
        }
        // 组写入位已设置，文件所有者仍可能没有写权限。
        fs::set_permissions(&path, fs::Permissions::from_mode(0o460)).unwrap();
        if fs::OpenOptions::new().write(true).open(&path).is_err() {
            let out = command(&root, &args);
            assert_eq!(out.status.code(), Some(1), "{out:?}");
        }
    }
    let mut readonly = original.clone();
    readonly.set_readonly(true);
    fs::set_permissions(&path, readonly).unwrap();
    let before = fs::read(&path).unwrap();
    *args.last_mut().unwrap() = "3";
    let out = command(&root, &args);
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert_eq!(fs::read(&path).unwrap(), before);
    assert!(fs::metadata(&path).unwrap().permissions().readonly());
    fs::set_permissions(&path, original).unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn resync_preserves_the_access_acl_even_with_a_different_directory_default() {
    use rustix::fs::{XattrFlags, getxattr, getxattr_query, setxattr};
    use rustix::io::Errno;
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let root = temp_dir("pr-acl");
    init_git(&root);
    let mut args = SYNC_PR.to_vec();
    args.push("13");
    art(&root, &args);
    let path = root.join("data/v1/repos/demo/prs/0000-0999/pr-13.json");
    args.extend(["--rework-rounds", "2"]);
    const ACCESS: &str = "system.posix_acl_access";
    let meta = fs::metadata(&path).unwrap();
    if getxattr_query(&path, ACCESS) == Err(Errno::OPNOTSUPP) {
        art(&root, &args);
        let updated = fs::metadata(&path).unwrap();
        assert_eq!((updated.uid(), updated.gid()), (meta.uid(), meta.gid()));
        assert_eq!(updated.permissions(), meta.permissions());
        assert_eq!(getxattr_query(&path, ACCESS), Err(Errno::OPNOTSUPP));
        let record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(record["review_rework_rounds"], 2);
        fs::remove_dir_all(root).unwrap();
        return;
    }
    // Linux POSIX ACL xattr v2。mask 允许读，所属组没有权限。
    let mut acl = 2u32.to_le_bytes().to_vec();
    for (tag, perm, id) in [
        (1u16, 6u16, u32::MAX), // user::
        (2, 4, meta.uid()),     // 使用在当前用户命名空间内已映射的 UID
        (4, 0, u32::MAX),       // group::
        (16, 4, u32::MAX),      // mask::
        (32, 0, u32::MAX),      // other::
    ] {
        acl.extend(tag.to_le_bytes());
        acl.extend(perm.to_le_bytes());
        acl.extend(id.to_le_bytes());
    }
    setxattr(&path, ACCESS, &acl, XattrFlags::empty()).unwrap();
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    art(&root, &args);
    let mut actual = vec![0; acl.len()];
    assert_eq!(getxattr(&path, ACCESS, &mut actual[..]), Ok(acl.len()));
    assert_eq!(actual, acl);

    // 没有扩展 ACL 的记录也不能继承目录后来新增的命名用户。
    rustix::fs::removexattr(&path, ACCESS).unwrap();
    setxattr(
        path.parent().unwrap(),
        "system.posix_acl_default",
        &acl,
        XattrFlags::empty(),
    )
    .unwrap();
    art(&root, &args);
    assert_eq!(getxattr(&path, ACCESS, &mut actual[..]), Err(Errno::NODATA));
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o640
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn conflicting_pr_sources_cannot_hide_a_rework_gap() {
    let root = temp_dir("pr-conflict");
    let dir = root.join("data/v1/repos/demo/prs/0000-0999");
    fs::create_dir_all(&dir).unwrap();
    let mut record = json!({
        "schema_version": 1, "repo": "demo", "pr_number": 13, "task_id": null,
        "merged": true, "review_rework_rounds": null, "commit_mappings": []
    });
    fs::write(dir.join("pr-13.json"), record.to_string()).unwrap();
    let repo = root.join("data/v1/repos/demo");
    let mut db = agent_run_tracker::store::TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&repo).unwrap();
    record["review_rework_rounds"] = json!(3);
    fs::write(dir.join("pr-14.json"), record.to_string()).unwrap();
    for args in [
        &["validate"][..],
        &["sync", "rebuild"],
        &["report", "summary"],
        &["report", "doctor"],
    ] {
        let out = command(&root, args);
        assert!(!out.status.success(), "{args:?}: {out:?}");
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(
            message.contains("pr-13.json") && message.contains("pr-14.json"),
            "{message}"
        );
    }
    // 批次中合法路径的更新也必须回滚。
    fs::write(dir.join("pr-13.json"), record.to_string()).unwrap();
    assert!(db.load_repo_dir(&repo).is_err());
    assert_eq!(db.global_summary().unwrap().pr_rework.unknown_prs, 1);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn pr_sources_must_match_the_repository_and_thousand_bucket() {
    let root = temp_dir("pr-path");
    super::support::declare(&root, "demo");
    let dir = root.join("data/v1/repos/demo/prs/1000-1999");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pr-1000.json");
    let mut record = json!({
        "schema_version": 1, "repo": "other", "pr_number": 1000,
        "merged": true, "review_rework_rounds": 0, "commit_mappings": []
    });
    fs::write(&path, record.to_string()).unwrap();
    let assert_conflict = |expected: &str| {
        for args in [&["validate"][..], &["report", "doctor"]] {
            let out = command(&root, args);
            assert!(!out.status.success(), "{out:?}");
            let message = String::from_utf8_lossy(&out.stderr);
            assert!(
                message.contains(expected) && message.contains("pr-1000.json"),
                "{message}"
            );
        }
    };
    assert_conflict("other");
    record["repo"] = json!("demo");
    fs::write(&path, record.to_string()).unwrap();
    art(&root, &["validate"]);
    fs::rename(&dir, dir.with_file_name("0000-0999")).unwrap();
    assert_conflict("1000-1999");
    fs::rename(dir.with_file_name("0000-0999"), &dir).unwrap();
    // 放错目录且丢失 pr_number 的 JSON 也必须进入校验结果。
    fs::write(root.join("data/v1/repos/demo/pr-2.json"), "{}").unwrap();
    let out = command(&root, &["validate"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("pr-2.json"));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn namespaced_keys_read_legacy_prs_and_round_trip_tasks_and_runs() {
    let root = temp_dir("pr-namespaced");
    init_git(&root);
    let dir = root.join("data/v1/repos/org/demo/prs/0000-0999");
    fs::create_dir_all(&dir).unwrap();
    let record = json!({
        "schema_version": 1, "repo": "org/demo", "pr_number": 13, "task_id": "gh:illusion-tech/demo#7",
        "merged": true, "review_rework_rounds": 3, "commit_mappings": []
    });
    fs::write(dir.join("pr-13.json"), record.to_string()).unwrap();
    let run = |args: &[&str]| json_in(&root, "org/demo", args);
    assert_eq!(
        run(&["--json", "report", "summary"])["pr_rework"]["observed_rounds"],
        3
    );
    let mut args = SYNC_PR.to_vec();
    args.push("13");
    run(&args);
    run(&[
        "--json",
        "sync",
        "task",
        "--issue",
        "7",
        "--task",
        "gh:illusion-tech/demo#7",
    ]);
    run(&[
        "--json",
        "run",
        "start",
        "--harness",
        "openai/codex/cli",
        "--task",
        "gh:illusion-tech/demo#7",
    ]);
    run(&["--json", "run", "end", "--status", "succeeded"]);
    assert_eq!(run(&["--json", "validate"])["files_checked"], 3);
    run(&["--json", "sync", "rebuild"]);
    let doctor = run(&["--json", "report", "doctor"]);
    assert_eq!(doctor["missing_rework_rounds"][0]["repo"], "org/demo");
    let other = json_in(&root, "org", &["--json", "report", "summary"]);
    assert_eq!(other["pr_rework"]["unknown_prs"], 0);
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_repository_named_runs_keeps_its_events_out_of_the_parent_index() {
    let root = temp_dir("repo-named-runs");
    init_git(&root);
    let mut args = SYNC_PR.to_vec();
    args.extend(["13", "--task", "gh:illusion-tech/demo#13"]);
    json_in(&root, "org", &args);
    json_in(
        &root,
        "org/runs",
        &[
            "--json",
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            "gh:illusion-tech/demo#3",
        ],
    );
    json_in(
        &root,
        "org/runs",
        &["--json", "run", "end", "--status", "succeeded"],
    );
    let validation = json_in(&root, "org", &["--json", "validate"]);
    assert_eq!(validation["files_checked"], 2);
    assert_eq!(validation["events_checked"], 3);
    for (key, runs, prs) in [("org", 0, 1), ("org/runs", 1, 0)] {
        let summary = json_in(&root, key, &["--json", "report", "summary"]);
        assert_eq!(summary["total_runs"], runs, "{key}: {summary}");
        assert_eq!(summary["total_tasks"], 1);
        assert_eq!(summary["pr_rework"]["unknown_prs"], prs);
        let rebuilt = json_in(&root, key, &["--json", "sync", "rebuild"]);
        // A Run holds its start, its work item link and its end.
        assert_eq!(rebuilt["events_ingested"], runs * 3);
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn section_links_to_a_data_repo_archive_survive_reads_and_backfill() {
    use std::os::unix::fs::symlink;

    let root = temp_dir("archive-sections");
    init_git(&root);
    let repo = root.join("data/v1/repos/demo");
    fs::create_dir_all(&repo).unwrap();
    for (entry, target) in [("prs", "prs"), ("RUNS", "history"), ("tasks", "tasks")] {
        fs::create_dir_all(root.join("archive").join(target)).unwrap();
        symlink(format!("../../../../archive/{target}"), repo.join(entry)).unwrap();
    }
    if !repo.join("runs").exists() {
        symlink("RUNS", repo.join("runs")).unwrap();
    }
    let mut sync = SYNC_PR.to_vec();
    sync.extend(["13", "--task", "gh:illusion-tech/demo#13"]);
    let result = json_in(&root, "demo", &sync);
    let file = root.join(result["path"].as_str().unwrap());
    assert_eq!(file, repo.join("prs/0000-0999/pr-13.json"));
    assert_eq!(
        fs::canonicalize(&file).unwrap(),
        fs::canonicalize(root.join("archive/prs/0000-0999/pr-13.json")).unwrap()
    );
    art(
        &root,
        &[
            "sync",
            "task",
            "--task",
            "gh:illusion-tech/demo#13",
            "--issue",
            "13",
        ],
    );
    art(
        &root,
        &[
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            "gh:illusion-tech/demo#13",
        ],
    );
    art(&root, &["run", "end", "--status", "succeeded"]);
    // run_started, task_linked and run_ended.
    let validation = json_in(&root, "demo", &["--json", "validate"]);
    assert_eq!(validation["files_checked"], 3);
    assert_eq!(validation["events_checked"], 3);
    assert_eq!(
        json_in(&root, "demo", &["--json", "sync", "rebuild"])["events_ingested"],
        3
    );
    let summary = json_in(&root, "demo", &["--json", "report", "summary"]);
    assert_eq!(summary["total_runs"], 1);
    assert_eq!(summary["pr_rework"]["unknown_prs"], 1);
    sync.extend(["--rework-rounds", "3"]);
    art(&root, &sync);
    let task = json_in(
        &root,
        "demo",
        &["--json", "report", "task", "gh:illusion-tech/demo#13"],
    );
    assert_eq!(task["pr_rework"]["observed_rounds"], 3);
    assert!(repo.join("prs").is_symlink());
    assert!(repo.join("RUNS").is_symlink());
    assert!(repo.join("tasks").is_symlink());
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn unsafe_or_competing_section_links_are_refused_before_writes() {
    use std::os::unix::fs::symlink;

    let root = temp_dir("archive-conflict");
    init_git(&root);
    let repo = root.join("data/v1/repos/demo");
    fs::create_dir_all(&repo).unwrap();
    let link = repo.join("prs");
    let mut sync = SYNC_PR.to_vec();
    sync.push("13");
    let outside = temp_dir("outside-data-repo");
    for target in [
        outside.as_path(),
        Path::new("missing"),
        Path::new("."),
        Path::new("../../../../.git/HEAD"),
    ] {
        symlink(target, &link).unwrap();
        for args in [sync.as_slice(), &["validate"], &["report", "summary"]] {
            let out = command(&root, args);
            assert!(!out.status.success(), "{target:?} {args:?}: {out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("prs"));
        }
        fs::remove_file(&link).unwrap();
    }
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    assert!(!repo.join("0000-0999").exists());

    let archive = root.join("archive");
    fs::create_dir(&archive).unwrap();
    symlink(&archive, &link).unwrap();
    let bucket = archive.join("0000-0999");
    symlink(&outside, &bucket).unwrap();
    assert!(!command(&root, &sync).status.success());
    assert_eq!(fs::read_dir(&outside).unwrap().count(), 0);
    fs::remove_file(&bucket).unwrap();
    fs::remove_dir(outside).unwrap();
    art(&root, &sync);
    let file = archive.join("0000-0999/pr-13.json");
    let original = fs::read(&file).unwrap();
    let other_repo = root.join("data/v1/repos/other");
    fs::create_dir(&other_repo).unwrap();
    symlink(&archive, other_repo.join("prs")).unwrap();
    let out = command_in(&root, "other", &sync);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success() && err.contains("demo/prs") && err.contains("other/prs"),
        "{err}"
    );
    assert_eq!(fs::read(&file).unwrap(), original);
    assert!(!command(&root, &["validate"]).status.success());
    fs::remove_file(other_repo.join("prs")).unwrap();
    art(&root, &["validate"]);
    if !repo.join("PRS").exists() {
        let other = repo.join("PRS/0000-0999/pr-13.json");
        fs::create_dir_all(other.parent().unwrap()).unwrap();
        fs::write(&other, &original).unwrap();
        sync.extend(["--rework-rounds", "2"]);
        let out = command(&root, &sync);
        assert_eq!(out.status.code(), Some(1));
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("/prs/") && err.contains("/PRS/"), "{err}");
        assert_eq!(fs::read(&file).unwrap(), original);
        assert_eq!(fs::read(&other).unwrap(), original);
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn overlapping_archives_refuse_backfill_in_both_directions() {
    use std::os::unix::fs::symlink;

    let root = temp_dir("nested-pr-archives");
    init_git(&root);
    let repos = root.join("data/v1/repos");
    let archive = root.join("archive/reviews");
    // 名称有共同前缀但不是父子目录，两个仓库都能写入同号 PR。
    let sibling = root.join("archive/reviews-mobile");
    let mut sync = SYNC_PR.to_vec();
    sync.push("13");
    let record = "0000-0999/pr-13.json";
    for (key, target) in [("core", &archive), ("mobile", &sibling)] {
        fs::create_dir_all(repos.join(key)).unwrap();
        fs::create_dir_all(target).unwrap();
        symlink(target, repos.join(key).join("prs")).unwrap();
        json_in(&root, key, &sync);
    }
    assert_eq!(
        json_in(&root, "core", &["--json", "validate"])["files_checked"],
        2
    );
    let original = fs::read(archive.join(record)).unwrap();
    let other = fs::read(sibling.join(record)).unwrap();
    let child = archive.join("mobile");
    fs::rename(&sibling, &child).unwrap();
    // 经另一条符号链接到达子目录，也必须按最终目标比较。
    symlink("reviews/mobile", &sibling).unwrap();
    sync.extend(["--rework-rounds", "2"]);
    for key in ["core", "mobile"] {
        let out = command_in(&root, key, &sync);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("core/prs") && err.contains("mobile/prs"),
            "{err}"
        );
        assert_eq!(fs::read(archive.join(record)).unwrap(), original);
        assert_eq!(fs::read(child.join(record)).unwrap(), other);
    }
    let out = command(&root, &["--json", "validate"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let err = report["errors"].to_string();
    assert!(
        err.contains("core/prs") && err.contains("mobile/prs"),
        "{err}"
    );
    assert_eq!(report["files_checked"], 0);
    assert_eq!(report["events_checked"], 0);

    fs::remove_file(&sibling).unwrap();
    fs::rename(&child, &sibling).unwrap();
    json_in(&root, "mobile", &sync);
    assert_eq!(fs::read(archive.join(record)).unwrap(), original);
    assert_eq!(
        json_in(&root, "core", &["--json", "validate"])["files_checked"],
        2
    );
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn empty_overlapping_run_and_task_archives_refuse_creation() {
    use std::os::unix::fs::symlink;

    let root = temp_dir("nested-section-archives");
    init_git(&root);
    let repo = root.join("data/v1/repos/demo");
    let parent = root.join("archive/history");
    let child = parent.join("issues");
    fs::create_dir_all(&repo).unwrap();
    fs::create_dir_all(&child).unwrap();
    symlink(&child, repo.join("tasks")).unwrap();
    symlink(&parent, repo.join("runs")).unwrap();
    for args in [
        &["run", "start", "--harness", "openai/codex/cli"][..],
        &[
            "sync",
            "task",
            "--task",
            "gh:illusion-tech/demo#13",
            "--issue",
            "13",
        ],
        &["validate"],
        &["report", "summary"],
    ] {
        let out = command(&root, args);
        assert!(!out.status.success(), "{args:?} {out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("demo/runs") && err.contains("demo/tasks"),
            "{err}"
        );
    }
    assert!(json_in(&root, "demo", &["--json", "run", "status"])["active"].is_null());
    assert_eq!(fs::read_dir(&parent).unwrap().count(), 1);
    assert_eq!(fs::read_dir(&child).unwrap().count(), 0);
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn selected_archive_reports_do_not_require_access_to_other_repositories() {
    use std::os::unix::fs::{PermissionsExt, symlink};

    let root = temp_dir("scoped-archive");
    init_git(&root);
    let repos = root.join("data/v1/repos");
    let repo = repos.join("core");
    fs::create_dir_all(&repo).unwrap();
    for name in ["prs", "runs"] {
        let target = root.join("archive").join(name);
        fs::create_dir_all(&target).unwrap();
        symlink(&target, repo.join(name)).unwrap();
    }
    let mut sync = SYNC_PR.to_vec();
    sync.extend(["13", "--task", "gh:illusion-tech/demo#13"]);
    json_in(&root, "core", &sync);
    json_in(
        &root,
        "core",
        &[
            "--json",
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            "gh:illusion-tech/demo#13",
        ],
    );
    json_in(
        &root,
        "core",
        &["--json", "run", "end", "--status", "succeeded"],
    );
    let queries: &[&[&str]] = &[
        &["--json", "report", "summary"],
        &["--json", "report", "task", "gh:illusion-tech/demo#13"],
        &["--json", "report", "doctor"],
        &["--json", "run", "list"],
        &["--json", "sync", "rebuild"],
    ];
    let expected: Vec<_> = queries
        .iter()
        .map(|args| json_in(&root, "core", args))
        .collect();
    assert_eq!(expected[0]["pr_rework"]["unknown_prs"], 1);
    assert_eq!(expected[0]["total_runs"], 1);
    let restricted = repos.join("other/runs/2026-12");
    fs::create_dir_all(&restricted).unwrap();
    let permissions = fs::metadata(&restricted).unwrap().permissions();
    fs::set_permissions(&restricted, fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = fs::read_dir(&restricted).is_err();
    let results: Vec<_> = queries
        .iter()
        .map(|args| command_in(&root, "core", args))
        .collect();
    let validation = command(&root, &["--json", "validate"]);
    let write = command_in(&root, "core", &sync);
    fs::set_permissions(&restricted, permissions).unwrap();
    for (out, before) in results.into_iter().zip(expected) {
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
            before
        );
    }
    if unreadable {
        for out in [validation, write] {
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert!(String::from_utf8_lossy(&out.stderr).contains("other/runs/2026-12"));
        }
    } else {
        assert!(validation.status.success() && write.status.success());
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn section_aliases_preserve_the_parent_and_child_records() {
    let root = temp_dir("section-alias");
    init_git(&root);
    let parent = root.join("data/v1/repos/org");
    let mut args = SYNC_PR.to_vec();
    args.push("13");
    for name in ["PRS", "RUNS", "TASKS"] {
        json_in(&root, &format!("org/{name}"), &args);
        let lower = parent.join(name.to_ascii_lowercase());
        #[cfg(unix)]
        if !lower.exists() {
            std::os::unix::fs::symlink(name, &lower).unwrap();
        }
        assert!(lower.is_dir());
    }

    args.extend(["--task", "gh:illusion-tech/demo#13", "--rework-rounds", "2"]);
    json_in(&root, "org", &args);
    json_in(
        &root,
        "org",
        &[
            "--json",
            "sync",
            "task",
            "--issue",
            "7",
            "--task",
            "gh:illusion-tech/demo#13",
        ],
    );
    json_in(
        &root,
        "org",
        &[
            "--json",
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            "gh:illusion-tech/demo#13",
        ],
    );
    json_in(
        &root,
        "org",
        &["--json", "run", "end", "--status", "succeeded"],
    );

    let check = || {
        let summary = json_in(&root, "org", &["--json", "report", "summary"]);
        assert_eq!(summary["pr_rework"]["reworked_prs"], 1, "{summary}");
        assert_eq!(summary["pr_rework"]["unknown_prs"], 0);
        assert_eq!(summary["total_runs"], 1);
        assert_eq!(summary["total_tasks"], 1);
        let rebuilt = json_in(&root, "org", &["--json", "sync", "rebuild"]);
        assert_eq!(rebuilt["events_ingested"], 3);
        for key in ["org/PRS", "org/RUNS", "org/TASKS"] {
            let doctor = json_in(&root, key, &["--json", "report", "doctor"]);
            assert_eq!(
                doctor["missing_rework_rounds"],
                json!([
                    {"repo": key, "pr_number": 13, "task_id": null}
                ])
            );
        }
        let validation = json_in(&root, "org", &["--json", "validate"]);
        assert_eq!(validation["files_checked"], 6);
        assert_eq!(validation["events_checked"], 3);
    };
    check();

    // 从不区分大小写的系统检出后可能只剩大写的实际目录。
    if parent.join("prs").is_symlink() {
        for section in ["prs", "runs", "tasks"] {
            fs::remove_file(parent.join(section)).unwrap();
        }
        json_in(&root, "org", &args);
        check();
        assert!(!parent.join("prs").exists());
    }
    fs::remove_dir_all(root).unwrap();
}

#[cfg(unix)]
#[test]
fn distinct_child_keys_cannot_hide_conflicting_parent_section_files() {
    let root = temp_dir("section-conflict");
    init_git(&root);
    let mut args = SYNC_PR.to_vec();
    args.push("13");
    json_in(&root, "org/PRS", &args);
    let parent = root.join("data/v1/repos/org");
    if parent.join("prs").exists() {
        // 该卷将这两种拼写视为同一目录，上一项测试覆盖了这种布局。
        fs::remove_dir_all(root).unwrap();
        return;
    }
    // 没有小写路径，也没有本仓记录可以确定拼写，拒绝擅自选择或新建目录。
    fs::create_dir(parent.join("Prs")).unwrap();
    let out = command_in(&root, "org", &args);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("org/Prs") && err.contains("org/PRS"), "{err}");
    assert!(!parent.join("prs").exists());
    fs::remove_dir(parent.join("Prs")).unwrap();
    json_in(&root, "org/prs", &args);
    json_in(&root, "org", &args);
    let doctor = &["--json", "report", "doctor"];
    for key in ["org", "org/PRS", "org/prs"] {
        assert_eq!(
            json_in(&root, key, doctor)["missing_rework_rounds"],
            json!([
                {"repo": key, "pr_number": 13, "task_id": null}
            ])
        );
    }
    assert_eq!(
        json_in(&root, "org", &["--json", "validate"])["files_checked"],
        3
    );
    let lower = parent.join("prs/0000-0999/pr-13.json");
    let upper = parent.join("PRS/0000-0999/pr-13.json");
    let original = fs::read(&lower).unwrap();
    fs::create_dir_all(upper.parent().unwrap()).unwrap();
    fs::write(&upper, &original).unwrap();
    args.extend(["--rework-rounds", "2"]);
    for cmd in [args.as_slice(), doctor, &["sync", "rebuild"], &["validate"]] {
        let out = command_in(&root, "org", cmd);
        assert!(!out.status.success(), "{cmd:?}: {out:?}");
        let message = String::from_utf8_lossy(&out.stderr);
        assert!(
            message.contains("org/PRS") && message.contains("org/prs"),
            "{message}"
        );
    }
    assert_eq!(fs::read(&lower).unwrap(), original);
    assert_eq!(fs::read(&upper).unwrap(), original);
    // 消除冲突后沿用唯一有父仓记录的目录，即使小写的子仓仍存在。
    fs::remove_file(&lower).unwrap();
    json_in(&root, "org", &args);
    assert!(!lower.exists());
    assert_eq!(
        json_in(&root, "org", &["--json", "validate"])["files_checked"],
        3
    );
    assert_eq!(
        json_in(&root, "org", doctor)["missing_rework_rounds"],
        json!([])
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn misplaced_and_malformed_child_prs_only_block_their_own_reports() {
    let root = temp_dir("child-pr-errors");
    init_git(&root);
    let mut args = SYNC_PR.to_vec();
    args.push("13");
    json_in(&root, "org", &args);
    let doctor = &["--json", "report", "doctor"];
    let parent = json_in(&root, "org", doctor);
    assert_eq!(parent["missing_rework_rounds"][0]["repo"], "org");
    for key in ["org/roads", "org/prs", "org/tasks", "org/runs"] {
        let child = json_in(&root, key, &args);
        let source = root.join(child["path"].as_str().unwrap());
        let misplaced = root
            .join("data/v1/repos")
            .join(key)
            .join("tasks/0000-0999/task-9.json");
        fs::create_dir_all(misplaced.parent().unwrap()).unwrap();
        fs::rename(&source, &misplaced).unwrap();
        assert_eq!(json_in(&root, "org", doctor), parent);
        let out = command_in(&root, key, &["report", "doctor"]);
        assert_eq!(out.status.code(), Some(1), "{key}: {out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains("task-9.json") && err.contains("pr-13.json"),
            "{err}"
        );
        fs::write(&misplaced, "{").unwrap();
        assert_eq!(json_in(&root, "org", doctor), parent);
        assert_eq!(command_in(&root, key, doctor).status.code(), Some(1));
    }
    assert_eq!(command(&root, &["validate"]).status.code(), Some(2));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn case_aliases_of_the_same_directory_use_its_actual_name() {
    let root = temp_dir("pr-case");
    init_git(&root);
    let mut args = SYNC_PR.to_vec();
    args.push("13");
    json_in(&root, "LaneFlow", &args);
    let repos = root.join("data/v1/repos");
    #[cfg(unix)]
    if !repos.join("laneflow").exists() {
        std::os::unix::fs::symlink("LaneFlow", repos.join("laneflow")).unwrap();
    }
    assert!(repos.join("laneflow").is_dir());
    *args.last_mut().unwrap() = "14";
    let result = json_in(&root, "laneflow", &args);
    let path = root.join(result["path"].as_str().unwrap());
    let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(record["repo"], "LaneFlow");
    // 历史文件可能保留调用方的大小写。
    record["repo"] = json!("laneflow");
    fs::write(&path, record.to_string()).unwrap();
    for key in ["LaneFlow", "laneflow"] {
        let report = json_in(&root, key, &["--json", "report", "doctor"]);
        assert_eq!(report["missing_rework_rounds"].as_array().unwrap().len(), 2);
        assert_eq!(report["missing_rework_rounds"][1]["repo"], "LaneFlow");
    }
    let result = json_in(&root, "LaneFlow", &["--json", "validate"]);
    assert_eq!(result["files_checked"], 2);
    #[cfg(unix)]
    if repos.join("laneflow").is_symlink() {
        // 独立目录不能仅因拼写大小写不同就合并。
        record["repo"] = json!("LaneFlow");
        fs::write(&path, record.to_string()).unwrap();
        fs::remove_file(repos.join("laneflow")).unwrap();
        json_in(&root, "laneflow", &args);
        for (name, count) in [("LaneFlow", 2), ("laneflow", 1)] {
            assert_eq!(
                json_in(&root, name, &["--json", "report", "summary"])["pr_rework"]["unknown_prs"],
                count
            );
        }
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cloned_records_can_use_a_unique_historical_spelling() {
    let root = temp_dir("cloned-repo-case");
    init_git(&root);
    let mut args = SYNC_PR.to_vec();
    args.push("13");
    json_in(&root, "LaneFlow", &args);
    *args.last_mut().unwrap() = "14";
    let pr = json_in(&root, "LaneFlow", &args);
    let task = json_in(
        &root,
        "Org/Demo",
        &[
            "--json",
            "sync",
            "task",
            "--issue",
            "7",
            "--task",
            "gh:illusion-tech/demo#7",
        ],
    );
    // 旧版在不区分大小写的文件系统上保留了调用方的拼写。Git 只跟踪实际目录。
    for (sync, key) in [(pr, "laneflow"), (task, "org/demo")] {
        let path = root.join(sync["path"].as_str().unwrap());
        let mut record: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        record["repo"] = json!(key);
        fs::write(path, record.to_string()).unwrap();
    }
    run_git(&root, &["add", "data"]);
    run_git(&root, &["commit", "-m", "legacy records"]);
    run_git(&root, &["clone", "--quiet", "--template=", ".", "clone"]);
    let clone = root.join("clone");
    let validation = json_in(&clone, "LaneFlow", &["--json", "validate"]);
    assert_eq!(validation["files_checked"], 3);
    let doctor = &["--json", "report", "doctor"];
    let records = json_in(&clone, "LaneFlow", doctor);
    assert_eq!(
        records["missing_rework_rounds"],
        json!([
            {"repo": "LaneFlow", "pr_number": 13, "task_id": null},
            {"repo": "LaneFlow", "pr_number": 14, "task_id": null}
        ])
    );
    assert_eq!(json_in(&clone, "laneflow", doctor), records);
    assert_eq!(run_git(&clone, &["status", "--porcelain"]), "");

    let repos = clone.join("data/v1/repos");
    if !repos.join("laneflow").exists() {
        // 真实存在的独立目录有自己的身份。第三种拼写也不能随意选一个。
        fs::create_dir(repos.join("laneflow")).unwrap();
        assert_eq!(command(&clone, &["validate"]).status.code(), Some(2));
        assert_eq!(
            command_in(&clone, "LaneFlow", doctor).status.code(),
            Some(1)
        );
        assert_eq!(
            command_in(&clone, "LANEFLOW", doctor).status.code(),
            Some(1)
        );
        assert_eq!(
            json_in(&clone, "laneflow", doctor)["missing_rework_rounds"],
            json!([])
        );
        // 第二个实际目录存在时，不能通过回填强行认领另一仓的记录。
        let path = repos.join("LaneFlow/prs/0000-0999/pr-14.json");
        let original = fs::read(&path).unwrap();
        assert_eq!(command_in(&clone, "LaneFlow", &args).status.code(), Some(1));
        assert_eq!(fs::read(&path).unwrap(), original);
        fs::remove_dir(repos.join("laneflow")).unwrap();
    }
    args.extend(["--rework-rounds", "3"]);
    json_in(&clone, "LaneFlow", &args);
    json_in(&clone, "LaneFlow", &["--json", "validate"]);
    assert_eq!(
        json_in(&clone, "LaneFlow", doctor)["missing_rework_rounds"],
        json!([{"repo": "LaneFlow", "pr_number": 13, "task_id": null}])
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn invalid_repo_components_are_rejected_before_writes() {
    let root = temp_dir("invalid-repo");
    init_git(&root);
    let mut pr = SYNC_PR.to_vec();
    pr.push("13");
    for key in [
        "org//demo",
        "org/../demo",
        "org/./demo",
        "org\\demo",
        "C:demo",
    ] {
        for args in [
            pr.as_slice(),
            &[
                "sync",
                "task",
                "--issue",
                "1",
                "--task",
                "gh:illusion-tech/demo#1",
            ],
            &["run", "start", "--harness", "openai/codex/cli"],
        ] {
            let out = command_in(&root, key, args);
            assert!(!out.status.success(), "{key} {args:?}: {out:?}");
        }
    }
    assert!(!root.join("data/v1/repos").exists());
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn misplaced_prs_stop_validation_rebuild_and_doctor() {
    let root = temp_dir("pr-misplaced");
    init_git(&root);
    let mut args = SYNC_PR.to_vec();
    args.push("13");
    let result = json_in(&root, "demo", &args);
    let pr_path = root.join(result["path"].as_str().unwrap());
    for misplaced in [
        "tasks/0000-0999/task-9.json",
        "prs/0000-0999/extra/task-9.json",
    ] {
        let misplaced = root.join("data/v1/repos/demo").join(misplaced);
        fs::create_dir_all(misplaced.parent().unwrap()).unwrap();
        fs::rename(&pr_path, &misplaced).unwrap();
        for args in [
            &["validate"][..],
            &["sync", "rebuild"],
            &["report", "doctor"],
        ] {
            let out = command(&root, args);
            assert!(!out.status.success(), "{args:?}: {out:?}");
            let message = String::from_utf8_lossy(&out.stderr);
            assert!(
                message.contains("pr-13.json") && message.contains("task-9.json"),
                "{message}"
            );
        }
        fs::rename(&misplaced, &pr_path).unwrap();
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn v1_validation_requires_a_count_or_explicit_null() {
    let root = temp_dir("validate-rework");
    super::support::declare(&root, "demo");
    let dir = root.join("data/v1/repos/demo/prs/0000-0999");
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("pr-1.json");
    let mut record = json!({
        "schema_version": 1, "repo": "demo", "pr_number": 1, "task_id": null,
        "merged": true, "first_review_passed": true, "commit_mappings": []
    });
    let validate = |record: &Value| {
        fs::write(&path, record.to_string()).unwrap();
        run_art(&root, &root.join("config.json"), &["validate", "."])
            .status
            .code()
    };
    assert_eq!(validate(&record), Some(2), "missing key");
    for invalid in [json!(-1), json!(1.5), json!("0"), json!(4_294_967_296_u64)] {
        record["review_rework_rounds"] = invalid;
        assert_eq!(validate(&record), Some(2), "{record}");
    }
    record["review_rework_rounds"] = json!(u32::MAX);
    assert_eq!(validate(&record), Some(0));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sync_pr_replay_recovers_a_hunk_already_on_main() {
    let root = temp_dir("pr-replay");
    init_git(&root);
    fs::write(root.join("doc.md"), "Date: OLD\n").unwrap();
    run_git(&root, &["add", "doc.md"]);
    run_git(&root, &["commit", "-m", "chore: doc"]);
    let base_oid = run_git(&root, &["rev-parse", "HEAD"]);

    // 先合入的另一个 PR 把同一行改成相同的值
    run_git(&root, &["checkout", "-b", "other"]);
    fs::write(root.join("doc.md"), "Date: NEW\n").unwrap();
    run_git(&root, &["add", "doc.md"]);
    run_git(&root, &["commit", "-m", "docs: bump date"]);
    run_git(&root, &["checkout", "main"]);
    run_git(&root, &["merge", "--ff-only", "other"]);
    let main_tip = run_git(&root, &["rev-parse", "HEAD"]);

    // 本 PR：同一行改成相同值，并新增一个文件
    run_git(&root, &["checkout", "-b", "pr-orig", &base_oid]);
    fs::write(root.join("doc.md"), "Date: NEW\n").unwrap();
    fs::write(root.join("y.txt"), "y\n").unwrap();
    run_git(&root, &["add", "doc.md", "y.txt"]);
    run_git(&root, &["commit", "-m", "feat: our change"]);
    run_git(&root, &["checkout", "-b", "pr-rebased", "pr-orig"]);
    run_git(&root, &["rebase", "main"]);
    let landed = run_git(&root, &["rev-parse", "pr-rebased"]);

    let pr_range = format!("{base_oid}..pr-orig");
    let main_range = format!("{main_tip}..pr-rebased");
    let args = [
        "--json",
        "sync",
        "pr",
        "--pr",
        "117",
        "--pr-range",
        pr_range.as_str(),
        "--main-range",
        main_range.as_str(),
        "--task",
        "gh:illusion-tech/demo#117",
    ];
    let result = json_in(&root, "demo", &args);
    assert_eq!(result["total_commits"], 1);

    let record: Value =
        serde_json::from_slice(&fs::read(root.join(result["path"].as_str().unwrap())).unwrap())
            .unwrap();
    let mapping = &record["commit_mappings"][0];

    if result["replay"]["supported"] == Value::Bool(true) {
        assert_eq!(result["resolved"], 1);
        assert_eq!(result["replay"]["attempted"], 1);
        assert_eq!(result["replay"]["matched"], 1);
        assert_eq!(result["replay"]["unavailable"], 0);
        assert_eq!(mapping["main_oid"], landed);
        assert!(mapping["unresolved_reason"].is_null());
    } else {
        // Git 能力不足：退回 patch-id 判定并写明原因，不静默当作已解析
        assert_eq!(result["resolved"], 0);
        assert_eq!(result["replay"]["unavailable"], 1);
        assert!(mapping["main_oid"].is_null());
        let reason = mapping["unresolved_reason"].as_str().unwrap();
        assert!(reason.contains("patch_id_mismatch"), "{reason}");
        assert!(reason.contains("replay unavailable"), "{reason}");
    }
    fs::remove_dir_all(root).unwrap();
}

/// 让 `git merge-tree --write-tree` 真实失败：先算出复放结果树，再把该松散对象换成
/// 同名目录，git 再次复放即以非 0/1 退出码结束，错误文本含本机对象库路径。
/// 返回是否成功制造；复放仍能完成时返回 false，由调用方跳过。
fn break_result_tree_object(
    repo: &Path,
    original: &str,
    original_parent: &str,
    landed_parent: &str,
) -> bool {
    let merge_tree = || {
        std::process::Command::new("git")
            .current_dir(repo)
            .arg("merge-tree")
            .arg("--write-tree")
            .arg(format!("--merge-base={original_parent}"))
            .arg(landed_parent)
            .arg(original)
            .output()
            .expect("spawn git merge-tree")
    };
    let first = merge_tree();
    if first.status.code() != Some(0) {
        return false;
    }
    let tree = String::from_utf8_lossy(&first.stdout);
    let tree = tree.lines().next().unwrap_or_default().trim().to_string();
    if tree.len() < 3 {
        return false;
    }
    let (fanout, rest) = tree.split_at(2);
    let object = repo.join(".git/objects").join(fanout).join(rest);
    if object.is_file() {
        fs::remove_file(&object).unwrap();
    }
    fs::create_dir_all(&object).unwrap();
    !matches!(merge_tree().status.code(), Some(0) | Some(1))
}

/// 对象库故障使 `git merge-tree` 真实失败：公共 PR 记录只写稳定分类与退出码，
/// Git 原始错误文本（含本机绝对路径）只写本地诊断；`replay.unavailable` 计入该失败。
#[test]
fn sync_pr_replay_runtime_failure_counts_unavailable_and_keeps_paths_local() {
    let root = temp_dir("pr-replay-broken-object");
    init_git(&root);
    run_git(&root, &["config", "gc.auto", "0"]);
    fs::write(root.join("doc.md"), "Date: OLD\n").unwrap();
    run_git(&root, &["add", "doc.md"]);
    run_git(&root, &["commit", "-m", "chore: doc"]);
    let base_oid = run_git(&root, &["rev-parse", "HEAD"]);

    // 先合入的另一个 PR 吸收同一行改动，并多带一个文件
    run_git(&root, &["checkout", "-b", "other"]);
    fs::write(root.join("doc.md"), "Date: NEW\n").unwrap();
    fs::write(root.join("m.txt"), "m\n").unwrap();
    run_git(&root, &["add", "doc.md", "m.txt"]);
    run_git(&root, &["commit", "-m", "docs: bump date"]);
    run_git(&root, &["checkout", "main"]);
    run_git(&root, &["merge", "--ff-only", "other"]);
    let main_tip = run_git(&root, &["rev-parse", "HEAD"]);

    // 原提交：同一行改成相同值，并新增一个文件
    run_git(&root, &["checkout", "-b", "pr-orig", &base_oid]);
    fs::write(root.join("doc.md"), "Date: NEW\n").unwrap();
    fs::write(root.join("y.txt"), "y\n").unwrap();
    run_git(&root, &["add", "doc.md", "y.txt"]);
    run_git(&root, &["commit", "-m", "feat: our change"]);

    // 落地提交：少了已被吸收的那一处，多一个文件。复放结果树不在对象库中，
    // `git merge-tree --write-tree` 必须写入新对象。
    run_git(&root, &["checkout", "-b", "pr-landed", &main_tip]);
    fs::write(root.join("y.txt"), "y\n").unwrap();
    fs::write(root.join("z.txt"), "z\n").unwrap();
    run_git(&root, &["add", "y.txt", "z.txt"]);
    run_git(&root, &["commit", "-m", "feat: our change"]);

    let original = run_git(&root, &["rev-parse", "pr-orig"]);
    let landed = run_git(&root, &["rev-parse", "pr-landed"]);
    let original_parent = run_git(&root, &["rev-parse", &format!("{original}^")]);
    let landed_parent = run_git(&root, &["rev-parse", &format!("{landed}^")]);

    if !break_result_tree_object(&root, &original, &original_parent, &landed_parent) {
        fs::remove_dir_all(&root).unwrap();
        eprintln!("skip: git still completed the replay after the object store was broken");
        return;
    }

    let pr_range = format!("{base_oid}..pr-orig");
    let main_range = format!("{main_tip}..pr-landed");
    let json_args = [
        "--json",
        "sync",
        "pr",
        "--pr",
        "118",
        "--pr-range",
        pr_range.as_str(),
        "--main-range",
        main_range.as_str(),
        "--task",
        "gh:illusion-tech/demo#118",
    ];
    let out = command_in(&root, "demo", &json_args);
    assert!(out.status.success(), "{out:?}");
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();

    if result["replay"]["supported"] != Value::Bool(true) {
        fs::remove_dir_all(&root).unwrap();
        eprintln!("skip: git merge-tree lacks --write-tree/--merge-base");
        return;
    }

    // 运行期失败必须计入 unavailable，且与“复放完成但结果不匹配”可区分
    assert_eq!(result["total_commits"], 1);
    assert_eq!(result["resolved"], 0);
    assert_eq!(result["replay"]["attempted"], 1);
    assert_eq!(result["replay"]["matched"], 0);
    assert_eq!(result["replay"]["unavailable"], 1);

    let record_text = fs::read_to_string(root.join(result["path"].as_str().unwrap())).unwrap();
    let record: Value = serde_json::from_str(&record_text).unwrap();
    let mapping = &record["commit_mappings"][0];
    assert!(mapping["main_oid"].is_null());
    let reason = mapping["unresolved_reason"].as_str().unwrap();
    assert!(reason.starts_with("patch_id_mismatch"), "{reason}");
    assert!(
        reason.contains("replay unavailable: git merge-tree failed with exit code"),
        "{reason}"
    );

    // 公共记录不得含本机绝对路径或 Git 原始错误文本
    let root_path = root.to_string_lossy().to_string();
    let mappings_text = record["commit_mappings"].to_string();
    for text in [reason, mappings_text.as_str()] {
        assert!(!text.contains(&root_path), "公共记录含本机路径: {text}");
        assert!(!text.contains("objects"), "公共记录含对象库路径: {text}");
        assert!(
            !text.contains("fatal"),
            "公共记录含 Git 原始错误文本: {text}"
        );
    }

    // JSON warnings carry a stable code, without raw Git text or paths.
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stderr).unwrap(),
        serde_json::json!({"diagnostic_version":1,"warning":"replay_unavailable"})
    );

    // 文本分支不得把运行期失败解释成 Git 版本不支持
    let text_args = [
        "sync",
        "pr",
        "--pr",
        "118",
        "--pr-range",
        pr_range.as_str(),
        "--main-range",
        main_range.as_str(),
        "--task",
        "gh:illusion-tech/demo#118",
    ];
    let text_out = command_in(&root, "demo", &text_args);
    assert!(text_out.status.success(), "{text_out:?}");
    let stderr = String::from_utf8_lossy(&text_out.stderr);
    assert!(stderr.contains("could not be completed"), "{stderr}");
    let stdout = String::from_utf8_lossy(&text_out.stdout);
    assert!(
        stdout.contains("Replay could not be completed for 1 commits"),
        "{stdout}"
    );
    assert!(
        !stdout.contains("lacks --write-tree"),
        "运行期失败不得被解释为 Git 版本不支持: {stdout}"
    );

    fs::remove_dir_all(&root).unwrap();
}
