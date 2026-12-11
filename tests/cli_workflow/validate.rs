use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use agent_run_tracker::schema::EVENT_SCHEMA_VERSION;
use serde_json::{Value, json};

use super::{art_bin, temp_dir};

const GOOD: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8s9";
const BAD: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8s8";

/// Write one record of Run `id` in dataset `demo`, which this declares.
fn record(root: &Path, id: &str, version: u32) -> PathBuf {
    super::declare_datasets(root);
    let runs = root.join("data/v1/repos/demo/runs/2026-12");
    fs::create_dir_all(&runs).unwrap();
    let event = json!({
        "schema_version": version,
        "run_id": id,
        "ingest_event_id": format!("art_cli:{id}:commit:{}", "a".repeat(40)),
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
        .env_remove("ART_REPO")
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

fn assert_runtime_error(out: Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty());
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["ok"], false);
    assert_eq!(error["kind"], "runtime");
    error["error"].as_str().unwrap().to_owned()
}

#[test]
fn environment_overrides_config_and_explicit_roots_override_environment() {
    let cwd = temp_dir("validate-precedence");
    let config = cwd.join("config.json");
    fs::write(&config, r#"{"default_data_repo":"A"}"#).unwrap();
    let files = [
        config,
        record(&cwd.join("A"), GOOD, EVENT_SCHEMA_VERSION),
        record(&cwd.join("B"), GOOD, EVENT_SCHEMA_VERSION),
        record(&cwd.join("B"), BAD, EVENT_SCHEMA_VERSION + 1),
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
    record(&cwd.join("A"), GOOD, EVENT_SCHEMA_VERSION);
    record(&cwd, BAD, EVENT_SCHEMA_VERSION + 1);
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
        assert_runtime_error(
            command(&cwd)
                .env("ART_DATA_REPO", env)
                .args(args)
                .output()
                .unwrap(),
        );
    }
    fs::write(&config, r#"{"default_data_repo":"missing"}"#).unwrap();
    assert_runtime_error(command(&cwd).arg("validate").output().unwrap());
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
    for path in ["data", "data/v1", "data/v1/repos", "data/v1/repos/demo"] {
        let link = cwd.join(path);
        symlink("missing", &link).unwrap();
        assert_runtime_error(command(&cwd).arg("validate").output().unwrap());
        assert!(link.is_symlink());
        fs::remove_file(&link).unwrap();
        fs::create_dir(&link).unwrap();
    }
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(unix)]
#[test]
fn a_project_without_search_permission_cannot_pass_a_partial_scan() {
    use std::os::unix::fs::PermissionsExt;

    let cwd = temp_dir("validate-partial-scan");
    record(&cwd, GOOD, EVENT_SCHEMA_VERSION);
    let project = cwd.join("data/v1/repos/demo");
    fs::rename(&project, project.with_file_name("other")).unwrap();
    let bad = record(&cwd, BAD, EVENT_SCHEMA_VERSION + 1);
    let original = fs::read(&bad).unwrap();
    let validate = || command(&cwd).arg("validate").output().unwrap();
    let chmod = |mode| fs::set_permissions(&project, fs::Permissions::from_mode(mode)).unwrap();
    chmod(0o700);
    let full = report(validate(), 2, 2);
    assert!(full["errors"][0].as_str().unwrap().contains(BAD));

    chmod(0o400);
    let searchable = fs::metadata(project.join("runs")).is_ok();
    let restricted = validate();
    chmod(0o700);
    if searchable {
        // 特权用户仍可访问子目录时，必须检出全部记录。
        assert_eq!(report(restricted, 2, 2), full);
    } else {
        let message = assert_runtime_error(restricted);
        assert!(message.contains("repos/demo"), "{message}");
    }
    assert_eq!(report(validate(), 2, 2), full);
    assert_eq!(fs::read(bad).unwrap(), original);
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(target_os = "linux")]
fn non_utf8_name() -> std::ffi::OsString {
    use std::os::unix::ffi::OsStringExt;
    std::ffi::OsString::from_vec(b"data-\xff".to_vec())
}

#[cfg(windows)]
fn non_utf8_name() -> std::ffi::OsString {
    use std::os::windows::ffi::OsStringExt;
    std::ffi::OsString::from_wide(&[0xd800])
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn a_non_utf8_environment_path_is_not_skipped() {
    let cwd = temp_dir("validate-os-path");
    let root = cwd.join(non_utf8_name());
    record(&root, BAD, EVENT_SCHEMA_VERSION + 1);
    let out = command(&cwd)
        .env("ART_DATA_REPO", root)
        .arg("validate")
        .output()
        .unwrap();
    report(out, 2, 1);
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn writes_reject_non_utf8_targets_before_creating_records() {
    let cwd = temp_dir("write-os-path");
    let root = cwd.join(non_utf8_name());
    fs::write(
        cwd.join("config.json"),
        r#"{"default_data_repo":"default"}"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        command(&cwd)
            .env("ART_DATA_REPO", &root)
            .args(args)
            .output()
            .unwrap()
    };
    let oid = "a".repeat(40);
    let link = ["run", "link-commit", "--run", GOOD, "--oid", &oid];
    let task = [
        "sync",
        "task",
        "--issue",
        "5",
        "--task",
        "gh:illusion-tech/laneflow#5",
    ];
    super::declare_datasets(&cwd.join("selected"));
    for args in [&link, &task] {
        for _ in 0..2 {
            assert!(assert_runtime_error(run(args)).contains("UTF-8"));
            assert!(!root.exists());
            assert!(!cwd.join("default").exists());
        }
        // 没有被选中的环境路径不能阻止写入显式目标。
        let out = command(&cwd)
            .env("ART_DATA_REPO", &root)
            .args(["--data-repo", "selected"])
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let result: Value = serde_json::from_slice(&out.stdout).unwrap();
        let path = cwd.join(result["path"].as_str().unwrap());
        assert!(path.starts_with(cwd.join("selected")) && path.is_file());
    }
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn rebuild_checks_the_output_path_before_removing_a_cache() {
    let cwd = temp_dir("cache-os-path");
    let cache = cwd.join(non_utf8_name());
    fs::write(&cache, b"keep").unwrap();
    let out = command(&cwd)
        .args(["--data-repo", ".", "sync", "rebuild", "--db"])
        .arg(&cache)
        .output()
        .unwrap();
    assert!(assert_runtime_error(out).contains("UTF-8"));
    assert_eq!(fs::read(cache).unwrap(), b"keep");
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(windows)]
#[test]
fn queries_preserve_a_cache_that_the_sqlite_driver_cannot_open() {
    let cwd = temp_dir("query-cache-os-path");
    let cache = cwd.join(non_utf8_name());
    fs::write(&cache, b"keep").unwrap();
    let out = command(&cwd)
        .args(["--data-repo", ".", "report", "summary", "--db"])
        .arg(&cache)
        .output()
        .unwrap();
    assert!(assert_runtime_error(out).contains("UTF-8"));
    assert_eq!(fs::read(cache).unwrap(), b"keep");
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn run_writes_check_paths_after_resolving_the_working_directory_and_links() {
    use std::os::unix::fs::symlink;

    let cwd = temp_dir("resolved-os-path");
    let native = cwd.join(non_utf8_name());
    fs::create_dir(&native).unwrap();
    let link = command(&cwd)
        .current_dir(&native)
        .args([
            "--data-repo",
            "child",
            "run",
            "link-commit",
            "--run",
            GOOD,
            "--oid",
            &"a".repeat(40),
        ])
        .output()
        .unwrap();
    assert!(assert_runtime_error(link).contains("UTF-8"));
    assert!(!native.join("child").exists());

    super::run_git(&cwd, &["init", "--template=", "-b", "main"]);
    symlink(&native, cwd.join("records")).unwrap();
    for requested in ["records", "records/new/child"] {
        let start = command(&cwd)
            .args([
                "--data-repo",
                requested,
                "run",
                "start",
                "--harness",
                "openai/codex/cli",
            ])
            .output()
            .unwrap();
        assert!(assert_runtime_error(start).contains("UTF-8"));
        assert!(!cwd.join(".git/art/active-run.json").exists());
        assert_eq!(fs::read_dir(&native).unwrap().count(), 0);
    }
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn rebuild_accepts_a_native_source_with_a_separate_output() {
    let cwd = temp_dir("rebuild-native-source");
    let root = cwd.join(non_utf8_name());
    let source = record(&root, GOOD, EVENT_SCHEMA_VERSION);
    let bytes = fs::read(&source).unwrap();
    let mut rebuild = command(&cwd);
    rebuild
        .env("ART_DATA_REPO", &root)
        .args(["--repo", "demo", "sync", "rebuild"]);
    // 默认输出在源仓内，无法返回其 JSON 路径。显式选择另一份缓存后应成功。
    assert!(assert_runtime_error(rebuild.output().unwrap()).contains("UTF-8"));
    assert!(!root.join(".cache").exists());
    let out = rebuild.args(["--db", "cache.db"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["db"], "cache.db");
    assert_eq!(result["events_ingested"], 1);
    assert!(cwd.join("cache.db").is_file());
    assert_eq!(fs::read(source).unwrap(), bytes);
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn summary_accepts_a_native_cache_path_that_it_does_not_return() {
    let cwd = temp_dir("summary-native-cache");
    super::run_git(&cwd, &["init", "--template=", "-b", "main"]);
    super::declare_datasets(&cwd.join("records"));
    let start = command(&cwd)
        .args([
            "--data-repo",
            "records",
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
        ])
        .output()
        .unwrap();
    assert!(start.status.success(), "{start:?}");
    let cache = cwd.join(non_utf8_name());
    let out = command(&cwd)
        .args(["--data-repo", "records", "report", "summary", "--db"])
        .arg(&cache)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let result: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(result["total_runs"], 1);
    assert!(result.get("db").is_none());
    assert!(cache.is_file());
    fs::remove_dir_all(cwd).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn start_saves_the_utf8_destination_of_a_native_alias() {
    use std::os::unix::fs::symlink;

    let cwd = temp_dir("native-start-alias");
    super::run_git(&cwd, &["init", "--template=", "-b", "main"]);
    let root = cwd.join("records");
    fs::create_dir(&root).unwrap();
    let alias = cwd.join(non_utf8_name());
    symlink(&root, &alias).unwrap();

    for suffix in ["", "new/child"] {
        // A Run needs a dataset that its data repository declares.
        super::declare_datasets(&root.join(suffix));
        let requested = alias.join(suffix);
        let out = command(&cwd)
            .env("ART_DATA_REPO", &requested)
            .args([
                "run",
                "start",
                "--harness",
                "openai/codex/cli",
                "--task",
                "gh:illusion-tech/laneflow#1",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let start: Value = serde_json::from_slice(&out.stdout).unwrap();
        let file = Path::new(start["jsonl_path"].as_str().unwrap());
        let canonical = root.join(suffix).canonicalize().unwrap();
        assert!(file.starts_with(&canonical) && file.is_file());
        let pointer = cwd.join(".git/art/active-run.json");
        let active: Value = serde_json::from_slice(&fs::read(&pointer).unwrap()).unwrap();
        assert_eq!(active["data_repo"], canonical.to_str().unwrap());
        assert_eq!(active["run_id"], start["run_id"]);
        let end = command(&cwd)
            .arg("--data-repo")
            .arg(&requested)
            .args(["run", "end", "--status", "succeeded"])
            .output()
            .unwrap();
        assert!(end.status.success(), "{end:?}");
        assert!(!pointer.exists());
    }
    fs::remove_dir_all(cwd).unwrap();
}
