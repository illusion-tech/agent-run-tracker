use std::fs;
use std::path::Path;
use std::process::Output;

use serde_json::{Value, json};

use super::{run_art, run_git, temp_dir};

fn command(root: &Path, args: &[&str]) -> Output {
    let mut opts = vec!["--data-repo", ".", "--repo", "demo"];
    opts.extend_from_slice(args);
    run_art(root, &root.join("config.json"), &opts)
}

fn art(root: &Path, args: &[&str]) -> String {
    let output = command(root, args);
    assert!(output.status.success(), "art {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn init_git(root: &Path) {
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

    let unknown = sync("1", &["--task", "issue#1"]);
    assert_eq!(unknown.get("review_rework_rounds"), Some(&Value::Null));
    assert_eq!(unknown.get("first_review_passed"), Some(&Value::Null));
    let task = art(&root, &["report", "task", "issue#1"]);
    assert!(task.contains("observed_rounds=n/a"), "{task}");
    let zero = sync("2", &["--task", "issue#1", "--rework-rounds", "0"]);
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
    let task: Value =
        serde_json::from_str(&art(&root, &["--json", "report", "task", "issue#1"])).unwrap();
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
            {"repo": "demo", "pr_number": 1, "task_id": "issue#1"}
        ])
    );
    let gaps = art(&root, &["report", "doctor"]);
    assert!(
        gaps.contains("demo#1") && gaps.contains("review_rework_rounds"),
        "{gaps}"
    );
    let counts = art(&root, &["report", "summary"]);
    assert!(
        counts.contains("zero_round_prs=1") && counts.contains("unknown_prs=1"),
        "{counts}"
    );
    sync("1", &["--task", "issue#2", "--rework-rounds", "2"]);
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
fn v1_validation_requires_a_count_or_explicit_null() {
    let root = temp_dir("validate-rework");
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
