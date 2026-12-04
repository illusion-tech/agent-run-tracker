use std::fs;
use std::path::Path;

use serde_json::{Value, json};

use super::{run_art, run_git, temp_dir};

fn art(root: &Path, args: &[&str]) -> String {
    let mut opts = vec!["--data-repo", ".", "--repo", "demo"];
    opts.extend_from_slice(args);
    let output = run_art(root, &root.join("config.json"), &opts);
    assert!(output.status.success(), "art {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn sync_and_reports_distinguish_unknown_zero_and_positive_rework() {
    let root = temp_dir("pr-rework");
    run_git(&root, &["init", "--template=", "-b", "main"]);
    run_git(&root, &["config", "user.name", "Test Agent"]);
    run_git(&root, &["config", "user.email", "test@example.com"]);
    run_git(&root, &["commit", "--allow-empty", "-m", "base"]);
    let sync = |pr: &str, flags: &[&str]| {
        let mut args = vec![
            "--json",
            "sync",
            "pr",
            "--pr",
            pr,
            "--pr-range",
            "HEAD..HEAD",
            "--main-range",
            "HEAD..HEAD",
        ];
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
