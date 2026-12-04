use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use agent_run_tracker::schema::SCHEMA_VERSION;
use serde_json::{Value, json};

use super::{art_bin, temp_dir};

const GOOD: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8s9";
const BAD: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8s8";

fn record(root: &Path, id: &str, version: u32) -> PathBuf {
    let runs = root.join("data/v1/repos/demo/runs/2026-12");
    fs::create_dir_all(&runs).unwrap();
    let event = json!({
        "schema_version": version,
        "run_id": id,
        "ingest_event_id": format!("{id}:link"),
        "event_type": "commit_linked",
        "original_oid": "a".repeat(40),
        "link_role": "primary_author",
    });
    let path = runs.join(format!("{id}.jsonl"));
    fs::write(&path, format!("{event}\n")).unwrap();
    path
}

fn command(cwd: &Path) -> Command {
    let mut cmd = Command::new(art_bin());
    cmd.current_dir(cwd)
        .env("ART_CONFIG", cwd.join("config.json"))
        .env_remove("ART_DATA_REPO")
        .arg("--json");
    cmd
}

fn report(out: Output, exit: i32, count: u64) -> Value {
    assert_eq!(out.status.code(), Some(exit), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["ok"], exit == 0);
    assert_eq!(report["files_checked"], count);
    assert_eq!(report["events_checked"], count);
    assert_eq!(report["errors"].as_array().unwrap().is_empty(), exit == 0);
    report
}

fn assert_unavailable(out: Output) {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty());
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["ok"], false);
    assert_eq!(error["kind"], "runtime");
}

#[test]
fn environment_overrides_config_and_explicit_roots_override_environment() {
    let cwd = temp_dir("validate-precedence");
    let config = cwd.join("config.json");
    fs::write(&config, r#"{"default_data_repo":"A"}"#).unwrap();
    let files = [
        config,
        record(&cwd.join("A"), GOOD, SCHEMA_VERSION),
        record(&cwd.join("B"), GOOD, SCHEMA_VERSION),
        record(&cwd.join("B"), BAD, SCHEMA_VERSION + 1),
    ];
    let before = files.each_ref().map(|path| fs::read(path).unwrap());
    let run = |args: &[&str]| {
        command(&cwd)
            .env("ART_DATA_REPO", "B")
            .args(args)
            .output()
            .unwrap()
    };
    let failed = report(run(&["validate"]), 2, 2);
    assert_eq!(failed, report(run(&["validate", "B"]), 2, 2));
    assert!(failed["errors"][0].as_str().unwrap().contains(BAD));
    for args in [
        &["validate", "A"][..],
        &["--data-repo", "A", "validate"],
        &["validate", "--data-repo", "A"],
        &["--data-repo", "B", "validate", "A"],
        &["validate", "A", "--data-repo", "B"],
    ] {
        report(run(args), 0, 1);
    }
    report(run(&["--data-repo", "A", "validate", "B"]), 2, 2);
    assert_eq!(files.each_ref().map(|path| fs::read(path).unwrap()), before);
    assert_eq!(fs::read_dir(&cwd).unwrap().count(), 3);
    fs::remove_dir_all(cwd).unwrap();
}

#[test]
fn blank_or_unset_environment_uses_config_then_current_directory() {
    let cwd = temp_dir("validate-fallback");
    let config = cwd.join("config.json");
    record(&cwd.join("A"), GOOD, SCHEMA_VERSION);
    record(&cwd, BAD, SCHEMA_VERSION + 1);
    fs::write(&config, r#"{"default_data_repo":"A"}"#).unwrap();
    let run = |env: Option<&str>| {
        let mut cmd = command(&cwd);
        if let Some(value) = env {
            cmd.env("ART_DATA_REPO", value);
        }
        cmd.arg("validate").output().unwrap()
    };
    for env in [None, Some(""), Some("  ")] {
        report(run(env), 0, 1);
    }
    fs::remove_file(&config).unwrap();
    report(run(None), 2, 1);
    report(run(Some("")), 2, 1);
    report(run(Some("A")), 0, 1);
    assert!(!config.exists());
    fs::remove_dir_all(cwd).unwrap();
}

#[test]
fn unavailable_targets_fail_without_fallback_or_creation() {
    let cwd = temp_dir("validate-unavailable");
    let config = cwd.join("config.json");
    let empty = cwd.join("empty");
    fs::create_dir(&empty).unwrap();
    fs::write(&config, r#"{"default_data_repo":"empty"}"#).unwrap();
    for (env, args) in [
        ("missing", &["validate"][..]),
        ("config.json", &["validate"]),
        ("empty", &["--data-repo", "missing", "validate"]),
        ("empty", &["--data-repo", "empty", "validate", "missing"]),
    ] {
        assert_unavailable(
            command(&cwd)
                .env("ART_DATA_REPO", env)
                .args(args)
                .output()
                .unwrap(),
        );
    }
    fs::write(&config, r#"{"default_data_repo":"missing"}"#).unwrap();
    assert_unavailable(command(&cwd).arg("validate").output().unwrap());
    report(
        command(&cwd).args(["validate", "empty"]).output().unwrap(),
        0,
        0,
    );
    assert!(!cwd.join("missing").exists());
    assert_eq!(fs::read_dir(empty).unwrap().count(), 0);
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(unix)]
#[test]
fn dangling_data_directories_are_not_empty_repositories() {
    use std::os::unix::fs::symlink;

    let cwd = temp_dir("validate-links");
    for path in ["data", "data/v1"] {
        let link = cwd.join(path);
        symlink("missing", &link).unwrap();
        assert_unavailable(command(&cwd).arg("validate").output().unwrap());
        assert!(link.is_symlink());
        fs::remove_file(&link).unwrap();
        fs::create_dir(&link).unwrap();
    }
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn a_non_utf8_environment_path_is_not_skipped() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let cwd = temp_dir("validate-os-path");
    let root = cwd.join(OsStr::from_bytes(b"data-\xff"));
    record(&root, BAD, SCHEMA_VERSION + 1);
    let out = command(&cwd)
        .env("ART_DATA_REPO", root)
        .arg("validate")
        .output()
        .unwrap();
    report(out, 2, 1);
    fs::remove_dir_all(cwd).unwrap();
}
