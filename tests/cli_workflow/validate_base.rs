//! `art validate --base`: Run files only grow and records stay in place
//! against a Git baseline, in SHA-1 and SHA-256 repositories.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use agent_run_tracker::schema::{EVENT_SCHEMA_VERSION, EventEnvelope};
use agent_run_tracker::write::{DataRepo, RunOpen, RunRef};
use serde_json::{Value, json};

use super::{art_bin, run_git, temp_dir};

const FORMATS: [&str; 2] = ["sha1", "sha256"];
const RUN: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8s9";
const SHORT: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8s8";
const GONE: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8s7";
const MOVED: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8s6";
const NEW: &str = "run_01k6z8f7q2w9x4m3n5p6q7r8s5";

/// An empty repository in the given object format.
fn repo(label: &str, format: &str) -> PathBuf {
    let root = temp_dir(&format!("validate-base-{label}-{format}"));
    run_git(
        &root,
        &[
            "init",
            "-q",
            "-b",
            "main",
            &format!("--object-format={format}"),
        ],
    );
    root
}

/// Commit everything in the working tree and return the commit.
pub(super) fn commit(root: &Path, message: &str) -> String {
    run_git(root, &["add", "-A"]);
    run_git(
        root,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            message,
        ],
    );
    run_git(root, &["rev-parse", "HEAD"])
}

fn line(id: &str, commit: char) -> String {
    let oid = commit.to_string().repeat(40);
    let event = json!({
        "schema_version": EVENT_SCHEMA_VERSION,
        "run_id": id,
        "ingest_event_id": format!("art_cli:{id}:commit:{oid}"),
        "event_type": "commit_linked",
        "original_oid": oid,
        "link_role": "primary_author",
    });
    format!("{event}\n")
}

/// The path of a Run file of dataset `demo`, which this declares.
fn run_path(data: &Path, month: &str, id: &str) -> PathBuf {
    super::support::declare(data, "demo");
    data.join(format!("data/v1/repos/demo/runs/{month}/{id}.jsonl"))
}

/// A Run file linking one commit per character.
fn write_run(data: &Path, month: &str, id: &str, commits: &str) -> PathBuf {
    let path = run_path(data, month, id);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let text: String = commits.chars().map(|c| line(id, c)).collect();
    fs::write(&path, text).unwrap();
    path
}

/// Add records as ART does, through its writer: the bytes already in the
/// file stay, and each new record ends in LF.
fn append_with_writer(data: &Path, month: &str, id: &str, commits: &str) -> PathBuf {
    super::support::declare(data, "demo");
    let events: Vec<EventEnvelope> = commits
        .chars()
        .map(|c| serde_json::from_str(line(id, c).trim_end()).unwrap())
        .collect();
    let repo = DataRepo::new(data);
    let target = RunRef {
        repo: "demo",
        month,
        run_id: id,
    };
    let mut txn = repo.begin(target, RunOpen::CreateOrAppend).unwrap();
    txn.stage(&events).unwrap();
    drop(txn.commit().unwrap());
    run_path(data, month, id)
}

fn pr_path(data: &Path) -> PathBuf {
    super::support::declare(data, "demo");
    data.join("data/v1/repos/demo/prs/0000-0999/pr-13.json")
}

fn write_pr(data: &Path, rounds: Option<u32>) {
    let path = pr_path(data);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let record = json!({
        "schema_version": 1, "repo": "demo", "pr_number": 13, "task_id": null,
        "merged": true, "review_rework_rounds": rounds, "commit_mappings": []
    });
    fs::write(path, record.to_string()).unwrap();
}

fn task_path(data: &Path) -> PathBuf {
    super::support::declare(data, "demo");
    data.join("data/v1/repos/demo/tasks/0000-0999/task-42.json")
}

fn write_task(data: &Path, status: &str) {
    let path = task_path(data);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let record = json!({
        "schema_version": 1, "repo": "demo", "task_id": "gh:illusion-tech/demo#42",
        "status": status, "recorded_at_ms": 1
    });
    fs::write(path, record.to_string()).unwrap();
}

fn validate(data: &Path, args: &[&str]) -> Output {
    Command::new(art_bin())
        .current_dir(data)
        .env("ART_CONFIG", data.join("config.json"))
        .env_remove("ART_DATA_REPO")
        .env_remove("ART_REPO")
        .arg("--json")
        .arg("validate")
        .arg(data)
        .args(args)
        .output()
        .expect("spawn art binary")
}

fn passes(out: Output, base: &str) -> Value {
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["ok"], true, "{report}");
    assert_eq!(report["base"], base, "{report}");
    report
}

/// Each expected violation is a file name and a code; nothing else fails.
fn fails(out: Output, expected: &[(&str, &str)]) -> Vec<String> {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["ok"], false);
    let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(diag["code"], "validation_failed");
    let codes = diag["violation_codes"].as_array().unwrap();
    let errors: Vec<String> = report["errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e.as_str().unwrap().to_owned())
        .collect();
    for (file, code) in expected {
        assert!(codes.contains(&json!(code)), "{code} not in {codes:?}");
        assert!(
            errors
                .iter()
                .any(|e| e.contains(file) && e.ends_with(&format!("({code})"))),
            "{file} ({code}) not in {errors:#?}"
        );
    }
    assert_eq!(errors.len(), expected.len(), "{errors:#?}");
    errors
}

fn runtime_error(out: Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["kind"], "runtime");
    error["error"].as_str().unwrap().to_owned()
}

#[test]
fn root_declarations_are_atomic_and_immutable_across_a_git_baseline() {
    use super::support::{append, linked, reading, started, task};
    use agent_run_tracker::schema::{EventPayload, ExecutionFact, RootRuntime};
    let declaration = |run: &str, runtime: &str| {
        ExecutionFact::RootRuntimeDeclared(RootRuntime {
            runtime_id: runtime.into(),
            runtime_version: None,
        })
        .event(run, 1)
    };

    for format in FORMATS {
        let root = repo("root-runtime", format);
        let month = "2026-12";
        let host_only = [started(SHORT), linked(SHORT, &task(1))];
        append(&root, "demo", SHORT, &host_only).unwrap();
        let base = commit(&root, "host only");
        let err = append(&root, "demo", SHORT, &[declaration(SHORT, "openai/codex")]).unwrap_err();
        assert!(err.contains("late_root_declaration"), "{err}");
        let existing = run_path(&root, month, SHORT);
        let host_bytes = fs::read_to_string(&existing).unwrap();
        let late = serde_json::to_string(&declaration(SHORT, "openai/codex")).unwrap();
        fs::write(&existing, format!("{host_bytes}{late}\n")).unwrap();
        fails(
            validate(&root, &["--base", &base]),
            &[(SHORT, "late_root_declaration")],
        );
        fs::write(&existing, host_bytes).unwrap();
        let mut start = started(RUN);
        if let EventPayload::RunStarted { harness_id, .. } = &mut start.payload {
            *harness_id = "t3tools/t3code/desktop".into();
        }
        let records = [
            start,
            declaration(RUN, "openai/codex"),
            linked(RUN, &task(2)),
        ];
        assert_eq!(append(&root, "demo", RUN, &records).unwrap().written, 3);
        let replay = append(&root, "demo", RUN, &records).unwrap();
        assert_eq!((replay.written, replay.skipped_duplicates), (0, 3));
        passes(validate(&root, &["--base", &base]), &base);
        let pinned = commit(&root, "record root declaration");
        let path = run_path(&root, month, RUN);
        let original = fs::read_to_string(&path).unwrap();
        let unbound = [linked(RUN, &task(3)), reading(RUN, "one", 5, 100, 10)];
        let err = append(&root, "demo", RUN, &unbound).unwrap_err();
        assert!(err.contains("unverified_host_selection"), "{err}");
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        // A self-consistent replacement still rewrites an immutable fact.
        let replaced = original.replace(
            &serde_json::to_string(&records[1]).unwrap(),
            &serde_json::to_string(&declaration(RUN, "google/antigravity")).unwrap(),
        );
        assert_ne!(replaced, original);
        fs::write(&path, replaced).unwrap();
        assert!(validate(&root, &[]).status.success());
        fails(
            validate(&root, &["--base", &pinned]),
            &[(RUN, "run_record_rewritten")],
        );
    }
}

#[test]
fn only_validation_with_a_base_fetches_in_a_partial_clone() {
    let source = repo("partial", "sha1");
    let run = write_run(&source, "2026-11", RUN, "a");
    let base = commit(&source, "seed");
    let blob = run_git(&source, &["hash-object", run.to_str().unwrap()]);
    write_run(&source, "2026-11", RUN, "ab");
    commit(&source, "append");
    let data = temp_dir("validate-base-partial-copy");
    super::partial_clone(&source, &data);
    // Populate the index and working files without fetching either version.
    run_git(&data, &["read-tree", "HEAD"]);
    write_run(&data, "2026-11", RUN, "ab");
    let missing = super::missing_objects(&data);
    assert!(missing.contains(&blob));

    let out = super::run_art(
        &data,
        &data.join("config"),
        &["--json", "describe", "validate"],
    );
    let desc: Value = serde_json::from_slice(&out.stdout).unwrap();
    super::diagnostics::assert_git_fetch(&desc);
    assert_eq!(
        desc["effects"]["without_base"],
        json!({"reads":["config","records"], "writes":[], "network":"none"})
    );
    assert!(validate(&data, &[]).status.success());
    assert_eq!(super::missing_objects(&data), missing);
    passes(validate(&data, &["--base", &base]), &base);
    assert!(!super::missing_objects(&data).contains(&blob));
    fs::remove_dir_all(data).unwrap();
    fs::remove_dir_all(source).unwrap();
}

#[test]
fn appends_new_files_and_record_updates_pass() {
    for format in FORMATS {
        let root = repo("pass", format);
        write_run(&root, "2026-11", RUN, "a");
        write_pr(&root, None);
        write_task(&root, "open");
        let base = commit(&root, "seed");

        // Nothing changed: the report names the full baseline commit, and
        // an abbreviated name resolves to it.
        passes(validate(&root, &["--base", &base[..12]]), &base);

        // Committed: an appended record and a new Run file.
        write_run(&root, "2026-11", RUN, "ab");
        write_run(&root, "2026-12", NEW, "c");
        commit(&root, "append");
        // Uncommitted: records updated in place and another append.
        write_run(&root, "2026-11", RUN, "abd");
        write_pr(&root, Some(0));
        write_task(&root, "closed");
        let report = passes(validate(&root, &["--base", &base]), &base);
        assert_eq!(report["files_checked"], 4);

        // Without a baseline the report is unchanged.
        let out = validate(&root, &[]);
        assert_eq!(out.status.code(), Some(0), "{out:?}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(report.get("base").is_none(), "{report}");
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn rewritten_or_removed_records_fail_and_name_the_file() {
    for format in FORMATS {
        let root = repo("fail", format);
        write_run(&root, "2026-11", RUN, "ab");
        write_run(&root, "2026-11", SHORT, "ab");
        write_run(&root, "2026-11", GONE, "a");
        write_run(&root, "2026-11", MOVED, "a");
        write_pr(&root, None);
        write_task(&root, "open");
        let base = commit(&root, "seed");

        // Committed: a moved Run file and a removed task record.
        fs::create_dir_all(root.join("data/v1/repos/demo/runs/2026-12")).unwrap();
        run_git(
            &root,
            &[
                "mv",
                &format!("data/v1/repos/demo/runs/2026-11/{MOVED}.jsonl"),
                &format!("data/v1/repos/demo/runs/2026-12/{MOVED}.jsonl"),
            ],
        );
        fs::remove_file(task_path(&root)).unwrap();
        commit(&root, "move and remove");
        // Uncommitted: a changed line, a removed last line, a removed Run
        // file and a removed PR record.
        write_run(&root, "2026-11", RUN, "cb");
        write_run(&root, "2026-11", SHORT, "a");
        fs::remove_file(run_path(&root, "2026-11", GONE)).unwrap();
        fs::remove_file(pr_path(&root)).unwrap();

        let errors = fails(
            validate(&root, &["--base", &base]),
            &[
                (RUN, "run_record_rewritten"),
                (SHORT, "run_record_rewritten"),
                (GONE, "run_file_removed"),
                (MOVED, "run_file_removed"),
                ("pr-13.json", "record_file_removed"),
                ("task-42.json", "record_file_removed"),
            ],
        );
        // The moved file is reported at its baseline path.
        assert!(
            errors
                .iter()
                .any(|e| e.contains(&format!("2026-11/{MOVED}.jsonl"))),
            "{errors:#?}"
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_record_left_on_disk_but_untracked_is_removed() {
    for format in FORMATS {
        let root = repo("untracked", format);
        write_run(&root, "2026-11", RUN, "a");
        write_pr(&root, None);
        let base = commit(&root, "seed");
        run_git(&root, &["rm", "-q", "--cached", "-r", "data/v1/repos"]);

        let errors = fails(
            validate(&root, &["--base", &base]),
            &[
                (RUN, "run_file_removed"),
                ("pr-13.json", "record_file_removed"),
            ],
        );
        assert!(
            errors.iter().all(|e| e.contains("未被 Git 跟踪")),
            "{errors:#?}"
        );
        fs::remove_dir_all(root).unwrap();
    }
}

/// The declaration of the datasets decides what the data repository
/// accepts: added, edited or removed, it is no appended data. Writing the
/// same bytes again changes nothing.
#[test]
fn a_changed_declaration_is_no_appended_data() {
    for format in FORMATS {
        let root = repo("declaration", format);
        write_run(&root, "2026-11", RUN, "a");
        let declaration = root.join("data/v1/datasets.json");
        let original = fs::read(&declaration).unwrap();
        fs::remove_file(&declaration).unwrap();
        let undeclared = commit(&root, "undeclared");
        fs::write(&declaration, &original).unwrap();
        // As a commit would hold it: Git compares the files it tracks.
        run_git(&root, &["add", "-A"]);
        fails(
            validate(&root, &["--base", &undeclared]),
            &[("datasets.json", "datasets_changed")],
        );

        let base = commit(&root, "seed");
        fs::write(&declaration, &original).unwrap();
        passes(validate(&root, &["--base", &base]), &base);
        super::support::declare(&root, "other");
        fails(
            validate(&root, &["--base", &base]),
            &[("datasets.json", "datasets_changed")],
        );
        fs::remove_file(&declaration).unwrap();
        fails(
            validate(&root, &["--base", &base]),
            &[
                ("datasets.json", "datasets_changed"),
                ("datasets.json", "dataset_undeclared"),
            ],
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_data_root_below_the_top_holds_only_its_own_files() {
    for format in FORMATS {
        let root = repo("prefix", format);
        let data = root.join("telemetry");
        write_run(&data, "2026-11", RUN, "ab");
        // Outside the data root, and outside `data/v1` within it.
        write_run(&root.join("elsewhere"), "2026-11", RUN, "a");
        fs::write(data.join("data/notes.json"), "{}").unwrap();
        let base = commit(&root, "seed");

        fs::remove_dir_all(root.join("elsewhere")).unwrap();
        fs::remove_file(data.join("data/notes.json")).unwrap();
        passes(validate(&data, &["--base", &base]), &base);

        write_run(&data, "2026-11", RUN, "a");
        let errors = fails(
            validate(&data, &["--base", &base]),
            &[(RUN, "run_record_rewritten")],
        );
        let shown = run_path(&data, "2026-11", RUN);
        let shown = shown.strip_prefix(&data).unwrap();
        assert!(
            errors[0].contains(&*shown.to_string_lossy().replace('\\', "/")),
            "{errors:#?}"
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn line_endings_converted_on_checkout_are_not_rewrites() {
    for format in FORMATS {
        let root = repo("eol", format);
        run_git(&root, &["config", "core.autocrlf", "true"]);
        let path = write_run(&root, "2026-11", RUN, "a");
        let base = commit(&root, "seed");
        // Checked out again, the file ends its lines with CRLF while the
        // baseline stores LF.
        fs::remove_file(&path).unwrap();
        run_git(&root, &["checkout", "--", "data"]);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.ends_with("\r\n"), "{text:?}");
        passes(validate(&root, &["--base", &base]), &base);

        let appended = text.clone() + &line(RUN, 'b').replace('\n', "\r\n");
        fs::write(&path, appended).unwrap();
        passes(validate(&root, &["--base", &base]), &base);

        fs::write(&path, line(RUN, 'c').replace('\n', "\r\n")).unwrap();
        fails(
            validate(&root, &["--base", &base]),
            &[(RUN, "run_record_rewritten")],
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn records_the_writer_adds_with_lf_extend_converted_line_ends() {
    for format in FORMATS {
        let root = repo("writer-eol", format);
        run_git(&root, &["config", "core.autocrlf", "true"]);

        // The writer creates the file with LF; after a commit it adds more.
        // The commit leaves the LF on disk, while a checkout would write CRLF.
        let path = append_with_writer(&root, "2026-11", RUN, "a");
        let created = commit(&root, "create");
        append_with_writer(&root, "2026-11", RUN, "b");
        assert!(!fs::read(&path).unwrap().contains(&b'\r'));
        passes(validate(&root, &["--base", &created]), &created);
        commit(&root, "extend");

        // Checked out with CRLF, the writer adds LF records, the file is
        // committed and the writer adds another.
        fs::remove_file(&path).unwrap();
        run_git(&root, &["checkout", "--", "data"]);
        assert!(fs::read_to_string(&path).unwrap().ends_with("\r\n"));
        append_with_writer(&root, "2026-11", RUN, "c");
        let mixed = commit(&root, "extend a CRLF checkout");
        append_with_writer(&root, "2026-11", RUN, "d");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\r\n") && text.ends_with("}\n"), "{text:?}");
        for base in [&created, &mixed] {
            passes(validate(&root, &["--base", base]), base);
        }

        // A changed or removed record still fails, in either line end.
        let crlf = |commits: &str| -> String {
            commits
                .chars()
                .map(|c| line(RUN, c).replace('\n', "\r\n"))
                .collect()
        };
        for text in [
            crlf("aec"),
            crlf("ab"),
            "abe".chars().map(|c| line(RUN, c)).collect(),
        ] {
            fs::write(&path, text).unwrap();
            fails(
                validate(&root, &["--base", &mixed]),
                &[(RUN, "run_record_rewritten")],
            );
        }
        fs::remove_dir_all(root).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn a_run_file_replaced_by_a_link_is_removed() {
    use std::os::unix::fs::symlink;

    for format in FORMATS {
        let root = repo("link", format);
        let path = write_run(&root, "2026-11", RUN, "a");
        let base = commit(&root, "seed");
        let copy = root.join("copy.jsonl");
        fs::rename(&path, &copy).unwrap();
        symlink(&copy, &path).unwrap();

        let out = validate(&root, &["--base", &base]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        let errors = report["errors"].as_array().unwrap();
        assert!(
            errors.iter().any(|e| {
                let e = e.as_str().unwrap();
                e.contains(RUN) && e.ends_with("(run_file_removed)")
            }),
            "{report}"
        );
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn unusable_baselines_and_roots_fail_without_passing() {
    for format in FORMATS {
        let root = repo("runtime", format);
        write_run(&root, "2026-11", RUN, "a");
        commit(&root, "seed");

        for rev in ["missing", "HEAD^{tree}", "HEAD:data", "-h"] {
            let message = runtime_error(validate(&root, &[&format!("--base={rev}")]));
            assert!(message.contains(rev), "{message}");
        }
        fs::remove_dir_all(root).unwrap();
    }

    // A data root in no working tree, and one inside Git metadata.
    let outside = temp_dir("validate-base-outside");
    write_run(&outside, "2026-11", RUN, "a");
    let parent = outside.parent().unwrap().to_owned();
    let out = Command::new(art_bin())
        .current_dir(&outside)
        .env("ART_CONFIG", outside.join("config.json"))
        .env("GIT_CEILING_DIRECTORIES", &parent)
        .args(["--json", "validate", ".", "--base", "HEAD"])
        .output()
        .unwrap();
    let message = runtime_error(out);
    assert!(message.contains("Git 工作树"), "{message}");
    fs::remove_dir_all(outside).unwrap();

    let root = repo("metadata", "sha1");
    commit(&root, "seed");
    let message = runtime_error(validate(&root.join(".git"), &["--base", "HEAD"]));
    assert!(message.contains("Git 工作树"), "{message}");
    fs::remove_dir_all(root).unwrap();
}
