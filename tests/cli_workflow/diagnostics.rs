//! JSON protocol snapshots. Preserve the old localized-text-independent
//! fields and assert the additional machine decisions without matching prose.
use super::{art_bin, declare_datasets, init_empty_repo, run_art, temp_dir};
use agent_run_tracker::config::ActiveRunLock;
use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Output},
};

/// Apply the description as a consumer would, then check the actual
/// receipt without requiring its additional fields to be enumerated.
#[track_caller]
pub(crate) fn check_receipt(path: &[&str], present: &[&str], receipt: &Value) {
    let out = Command::new(art_bin())
        .args(["--json", "describe"])
        .args(path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let description: Value = serde_json::from_slice(&out.stdout).unwrap();
    let result = &description["result"];
    let has = |id: &Value| present.contains(&id.as_str().unwrap());
    let mut fields = result["fields"].as_object().unwrap().clone();
    if let Some(optional) = result["optional_fields"].as_object() {
        for (name, ty) in optional {
            if receipt.get(name).is_some() {
                fields.insert(name.clone(), ty.clone());
            }
        }
    }
    for variant in result["variants"].as_array().into_iter().flatten() {
        if variant.get("if_present").is_some_and(|id| !has(id))
            || variant.get("if_absent").is_some_and(has)
            || variant["if_none_present"]
                .as_array()
                .is_some_and(|ids| ids.iter().any(has))
        {
            continue;
        }
        fields.extend(variant["fields"].as_object().unwrap().clone());
    }
    assert!(!fields.is_empty(), "{path:?} {present:?}");
    for (key, ty) in fields {
        assert!(
            receipt.get(&key).is_some(),
            "{path:?} {present:?} missing {key}"
        );
        let v = &receipt[&key];
        let valid = match ty.as_str().unwrap() {
            "array" => v.is_array(),
            "boolean" => v.is_boolean(),
            "integer" => v.is_i64() || v.is_u64(),
            "object" => v.is_object(),
            "nullable_object" => v.is_object() || v.is_null(),
            "object_or_array" => v.is_object() || v.is_array(),
            "string" => v.is_string(),
            _ => false,
        };
        assert!(valid, "{path:?} {present:?} expected {key} to be {ty}");
    }
}

#[track_caller]
fn snapshot(out: Output, exit: i32, phase: &str, code: &str, retry: &str) -> Value {
    assert_eq!(out.status.code(), Some(exit), "{out:?}");
    let value: Value = serde_json::from_slice(&out.stderr).unwrap();
    let mut expected = json!({
        "diagnostic_version":1, "ok":false, "phase":phase, "outcome":"failed", "steps":{},
        "kind":if exit == 1 {"runtime"} else {"validation"}, "code":code, "retry":retry
    });
    if code == "validation_failed" {
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(report["ok"], false);
        assert!(report["errors"].as_array().is_some_and(|v| !v.is_empty()));
        expected["violation_codes"] = json!(["invalid_datasets"]);
        expected["stdout"] = json!("receipt");
    } else {
        assert!(out.stdout.is_empty(), "{out:?}");
    }
    assert!(value["error"].as_str().is_some_and(|s| !s.is_empty()));
    expected["error"] = value["error"].clone();
    assert_eq!(value, expected);
    value
}

#[test]
fn both_languages_agree_on_parse_validation_locks_and_idle_worktrees() {
    let root = temp_dir("diagnostic-v1");
    init_empty_repo(&root);
    let data = root.join("data");
    declare_datasets(&data);
    let call = |lang, args: &[&str]| {
        let mut all = vec![
            "--lang",
            lang,
            "--json",
            "--repo",
            "demo",
            "--data-repo",
            "data",
        ];
        all.extend_from_slice(args);
        run_art(&root, &root.join("config"), &all)
    };
    let both = |args: &[&str], exit, phase, code, retry| {
        let run = |lang| snapshot(call(lang, args), exit, phase, code, retry);
        assert_eq!(run("en"), run("zh-CN"));
    };
    let end = ["run", "end", "--status", "succeeded"];
    for args in [
        &["report", "breakdown", "bad-work-item"][..],
        &[
            "report",
            "runs",
            "gh:illusion-tech/demo#1",
            "--run",
            "bad-id",
        ],
    ] {
        both(args, 2, "parse", "invalid_value", "never");
    }
    both(
        &["report", "summary", "--pretty"],
        2,
        "parse",
        "argument_conflict",
        "never",
    );
    both(
        &[&end[..], &["--run", "bad-id"]].concat(),
        2,
        "execute",
        "invalid_run_id",
        "never",
    );
    both(
        &[
            &end[..],
            &[
                "--run",
                "run_00000000000000000000000000",
                "--year-month",
                "bad",
            ],
        ]
        .concat(),
        2,
        "execute",
        "invalid_year_month",
        "never",
    );
    both(&["run", "end"], 2, "parse", "missing_argument", "never");
    both(
        &["run", "end", "--status", "invalid"],
        2,
        "parse",
        "invalid_value",
        "never",
    );
    both(&end, 1, "execute", "no_active_run", "verify_target");
    both(
        &["run", "link-task", "--task", "gh:illusion-tech/demo#1"],
        1,
        "execute",
        "no_active_run",
        "verify_target",
    );
    both(
        &[&end[..], &["--expect-run", "bad-id"]].concat(),
        2,
        "execute",
        "invalid_expected_run",
        "never",
    );
    let guarded = [
        &end[..],
        &["--expect-run", "run_00000000000000000000000000"],
    ]
    .concat();
    both(&guarded, 1, "execute", "no_active_run", "verify_target");
    let start = call("en", &["run", "start", "--harness", "openai/codex/cli"]);
    assert!(start.status.success(), "{start:?}");
    let receipt: Value = serde_json::from_slice(&start.stdout).unwrap();
    let file = receipt["jsonl_path"].as_str().unwrap();
    let before = fs::read(file).unwrap();
    both(
        &guarded,
        1,
        "execute",
        "active_run_mismatch",
        "verify_target",
    );
    both(
        &["run", "clear-ended", receipt["run_id"].as_str().unwrap()],
        1,
        "execute",
        "run_not_ended",
        "verify_target",
    );
    both(&end, 2, "execute", "run_without_work_item", "never");
    {
        let _lock = ActiveRunLock::acquire(&root).unwrap();
        both(&end, 1, "execute", "lock_held", "wait");
    }
    assert_eq!(fs::read(file).unwrap(), before);
    fs::write(data.join("data/v1/datasets.json"), b"{").unwrap();
    both(&["validate"], 2, "execute", "validation_failed", "never");
    fs::remove_dir_all(root).unwrap();
}

fn option<'a>(desc: &'a Value, id: &str) -> &'a Value {
    desc["arguments"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["id"] == id)
        .unwrap_or_else(|| panic!("missing {id} on {}", desc["path"]))
}

#[test]
fn describe_ignores_broken_config_git_and_log_paths_and_keeps_private_errors_private() {
    let root = temp_dir("describe-offline");
    let config = root.join("invalid.json");
    fs::write(&config, b"{").unwrap();
    let run = |lang: &str, args: &[&str]| {
        Command::new(art_bin())
            .current_dir(&root)
            .env("ART_CONFIG", &config)
            .env("ART_DATA_REPO", &config)
            .env("GIT_DIR", &config)
            .env("PATH", "")
            .env("ART_LANG", lang)
            .arg("--json")
            .args(args)
            .output()
            .unwrap()
    };
    let describe = |path: &[&str]| {
        let mut args = vec!["describe"];
        args.extend_from_slice(path);
        let en = run("en", &args);
        let zh = run("zh-CN", &args);
        assert!(en.status.success() && en.stderr.is_empty(), "{en:?}");
        assert_eq!(en, zh);
        let value: Value = serde_json::from_slice(&en.stdout).unwrap();
        assert_eq!(value["schema_version"], 1);
        assert_eq!(value["path"], json!(path));
        assert_eq!(value["diagnostic"]["diagnostic_version"], 1);
        value
    };
    assert!(
        describe(&[])["subcommands"]
            .as_array()
            .unwrap()
            .contains(&json!("describe"))
    );
    assert!(
        describe(&["run"])["subcommands"]
            .as_array()
            .unwrap()
            .contains(&json!("end"))
    );
    assert_eq!(describe(&["run", "list"])["result"]["format"], "array");
    let end = describe(&["run", "end"]);
    assert!(end["constraints"].as_array().unwrap().contains(&json!({
        "if_contains":{"gap_reason":"uncollected_tail"},"requires_value":{"completeness":"partial"}
    })));
    let watch = describe(&["copilot", "watch"]);
    assert!(watch["constraints"].as_array().unwrap().contains(&json!({
        "if_value":{"interval_ms":0},"requires_any":["once","hook"]
    })));
    let hooks = describe(&["copilot", "install-hooks"]);
    let hook_option = |id: &str| {
        hooks["arguments"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == id)
            .unwrap()
    };
    assert_eq!(hook_option("repo")["global"], true);
    assert_eq!(hook_option("data_repo")["global"], true);
    assert!(
        hook_option("events")["values"]
            .as_array()
            .unwrap()
            .contains(&json!("sessionEnd"))
    );
    for (path, resource) in [
        (["report", "doctor"], "git"),
        (["report", "compare"], "sources"),
        (["ingest", "t3"], "worktree"),
    ] {
        assert!(
            describe(&path)["effects"]["reads"]
                .as_array()
                .unwrap()
                .contains(&json!(resource))
        );
    }
    for action in ["inspect", "codex", "antigravity"] {
        let desc = describe(&["ingest", action]);
        let guard = desc["constraints"]
            .as_array()
            .unwrap()
            .iter()
            .find(|constraint| {
                constraint["if_present"] == "evidence_file"
                    && constraint["conflicts_with"].is_array()
            })
            .unwrap();
        if action != "antigravity" {
            assert_eq!(guard["if_absent"], "primary_source");
            assert_eq!(guard["requires_value"]["counter_start"], "0");
            assert!(
                guard["conflicts_with"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("execution_id"))
            );
        }
        if action != "codex" {
            for flag in ["since_ms", "until_ms"] {
                assert!(
                    guard["conflicts_with"]
                        .as_array()
                        .unwrap()
                        .contains(&json!(flag))
                );
            }
        }
    }
    assert_eq!(
        describe(&["copilot", "watch"])["streams"]["failure"]["stdout"],
        "prior_receipts"
    );
    assert_eq!(
        describe(&["validate"])["streams"]["failure"]["stdout"],
        "optional_receipt"
    );
    let timeline = describe(&["ingest", "t3"]);
    assert_eq!(
        timeline["effects"]["writes_if"]["present"],
        "expect_selection"
    );
    assert_eq!(
        timeline["effects"]["plan"],
        json!({"reads":["sources"],"writes":[],"network":"none"})
    );
    assert_eq!(
        timeline["constraints"],
        json!([{"if_absent":"plan","requires_explicit":["data_repo","repo"]}])
    );
    let source = option(&timeline, "source");
    assert_eq!(source["value_names"], json!(["NAME", "PATH"]));
    assert_eq!(source["repeatable"], true);
    assert_eq!(source["min_values"], 2);
    assert_eq!(source["max_values"], 2);
    assert_eq!(source["requires"], json!(["pages"]));
    let publish = describe(&["publish"]);
    assert!(publish["constraints"].as_array().unwrap().contains(
        &json!({"if_absent":"dry_run","if_files_changed":true,"requires_explicit":["expect_scope"]})
    ));
    assert_eq!(
        publish["effects"]["dry_run"],
        json!({"network":"read","writes":[]})
    );
    assert_eq!(
        describe(&["describe"])["effects"],
        json!({"network":"none","reads":[],"writes":[]})
    );
    for lang in ["en", "zh-CN"] {
        let out = run(lang, &["describe", "private-unregistered-command"]);
        let value = snapshot(out, 2, "execute", "unknown_command", "never");
        assert!(!value.to_string().contains("private-"));
        let out = run(
            lang,
            &["ingest", "t3", "--evidence-file", "private-evidence"],
        );
        assert!(out.stdout.is_empty());
        let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(diag["error"], "invalid_arguments");
        assert_eq!(diag["status"], "invalid_arguments");
        assert_eq!(diag["phase"], "parse");
        assert!(!diag.to_string().contains("private-"));
    }
    assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    fs::remove_dir_all(root).unwrap();
}
