use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Barrier;
use std::thread;

use agent_run_tracker::config::{
    ActiveRunLock, clear_active_run, load_active_run, save_active_run,
};
use agent_run_tracker::work_item::DATASETS_FILE;
use serde_json::Value;

use super::{art_bin, run_git, temp_dir};

#[path = "drafts.rs"]
mod drafts;
#[path = "expected_run.rs"]
mod expected_run;
#[path = "hosted.rs"]
mod hosted;
#[path = "registration.rs"]
mod registration;

const MONTH: &str = "2026-12";

fn with_readonly<T>(file: &Path, f: impl FnOnce() -> T) -> T {
    let saved = fs::metadata(file).unwrap().permissions();
    let mut readonly = saved.clone();
    readonly.set_readonly(true);
    fs::set_permissions(file, readonly).unwrap();
    let result = f();
    fs::set_permissions(file, saved).unwrap();
    result
}

struct Workspace {
    root: PathBuf,
    tree: PathBuf,
    data: PathBuf,
}

impl Workspace {
    fn new(label: &str) -> Self {
        let root = temp_dir(label);
        let tree = root.join("work");
        fs::create_dir(&tree).unwrap();
        run_git(&tree, &["init", "--template=", "-b", "main"]);
        let data = root.join("data");
        Self { root, tree, data }
    }

    fn command(&self, cwd: &Path) -> Command {
        let mut cmd = Command::new(art_bin());
        cmd.current_dir(cwd)
            .env("ART_CONFIG", self.root.join("config.json"))
            .env("GIT_CEILING_DIRECTORIES", self.root.parent().unwrap())
            .arg("--json");
        cmd
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        self.command(cwd)
            .args(["--repo", "demo", "--data-repo"])
            .arg(&self.data)
            .arg("run")
            .args(args)
            .output()
            .expect("spawn art")
    }

    fn start(&self, cwd: &Path, task: &str) -> Output {
        self.declare(cwd);
        self.start_declared(cwd, task)
    }

    /// Start a Run in a data root that already declares its datasets. Starts
    /// that run at the same time need this: [`Self::declare`] rewrites the
    /// file that the others read.
    fn start_declared(&self, cwd: &Path, task: &str) -> Output {
        let task = work_item(task);
        self.run(
            cwd,
            &[
                "start",
                "--harness",
                "openai/codex/cli",
                "--task",
                &task,
                "--year-month",
                MONTH,
            ],
        )
    }

    /// Declare the work items of dataset `demo` in the data root that `art`
    /// resolves from `cwd`. A root that cannot hold the declaration, or one
    /// relative to another drive, is left for `art` to refuse.
    fn declare(&self, cwd: &Path) {
        if !self.data.is_absolute()
            && matches!(self.data.components().next(), Some(Component::Prefix(_)))
        {
            return;
        }
        let root = cwd.join(&self.data);
        let _ = fs::create_dir_all(root.join("data/v1")).and_then(|()| {
            fs::write(
                root.join(DATASETS_FILE),
                r#"{"schema_version":1,"datasets":{"demo":{"work_items":"gh:example/demo"}}}"#,
            )
        });
    }

    fn pointer(&self) -> PathBuf {
        self.tree.join(".git/art/active-run.json")
    }

    /// The OID of a new commit of the worktree, for a link that must name a
    /// commit the repository holds.
    fn commit(&self) -> String {
        run_git(
            &self.tree,
            &[
                "-c",
                "user.name=Test Agent",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-q",
                "-m",
                "work",
            ],
        );
        run_git(&self.tree, &["rev-parse", "HEAD"])
    }

    fn runs(&self) -> PathBuf {
        self.data.join("data/v1/repos/demo/runs").join(MONTH)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The work item that a test label names; any other text stays as given.
fn work_item(label: &str) -> String {
    let number = match label {
        "one" => 1,
        "two" => 2,
        "three" => 3,
        "four" => 4,
        "task" => 5,
        "original" => 6,
        "next" => 7,
        "safe" => 8,
        _ => return label.to_owned(),
    };
    format!("gh:example/demo#{number}")
}

fn success(out: Output) -> Value {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn start_refused(out: Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty());
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(err["ok"], false);
    assert_eq!(err["kind"], "runtime");
    let msg = err["error"].as_str().unwrap();
    assert!(msg.contains("art run status"), "{msg}");
    msg.to_owned()
}

#[test]
fn root_runtime_round_trips_without_turning_a_declaration_into_usage() {
    let w = Workspace::new("root-runtime");
    w.declare(&w.tree);
    let task = work_item("one");
    let start = |extra: &[&str]| {
        w.run(
            &w.tree,
            &[
                &[
                    "start",
                    "--harness",
                    "t3tools/t3code/desktop",
                    "--year-month",
                    MONTH,
                    "--task",
                    &task,
                ][..],
                extra,
            ]
            .concat(),
        )
    };
    for extra in [
        &["--runtime", "Codex"][..],
        &["--runtime-version", "1.2.3"],
        &[
            "--runtime",
            "openai/codex",
            "--runtime-version",
            "1.2.3-private",
        ],
    ] {
        let rejected = start(extra);
        assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
        assert!(!w.pointer().exists());
    }
    let run = success(start(&[
        "--runtime",
        "openai/codex",
        "--runtime-version",
        "0.151.2",
    ]));
    let declared = serde_json::json!({"runtime_id":"openai/codex","runtime_version":"0.151.2"});
    assert_eq!(run["declared_root_runtime"], declared);
    let status = success(w.run(&w.tree, &["status"]));
    assert_eq!(status["active"]["declared_root_runtime"], declared);
    let file = w
        .runs()
        .join(format!("{}.jsonl", run["run_id"].as_str().unwrap()));
    let original = fs::read_to_string(&file).unwrap();
    let rows: Vec<Value> = original
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["event_type"], "run_started");
    assert!(rows[0].get("runtime_id").is_none());
    assert_eq!(rows[1]["event_type"], "execution_evidence");
    assert_eq!(rows[1]["fact"]["kind"], "root_runtime_declared");
    assert_eq!(rows[1]["fact"]["runtime_id"], "openai/codex");
    let command = |args: &[&str]| {
        w.command(&w.tree)
            .args(["--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .args(args)
            .output()
            .unwrap()
    };
    let rejected = command(&["ingest", "codex", "--file", "must-not-open.jsonl"]);
    assert_eq!(rejected.status.code(), Some(2), "{rejected:?}");
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("unverified_host_selection"));
    assert_eq!(
        serde_json::from_slice::<Value>(&rejected.stderr).unwrap()["code"],
        "unverified_host_selection"
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), original);
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let ended = fs::read_to_string(&file).unwrap();
    assert_eq!(success(command(&["validate"]))["events_checked"], 4);
    for _ in 0..2 {
        assert_eq!(success(command(&["sync", "rebuild"]))["events_ingested"], 4);
        let task_report = success(command(&["report", "task", &task]));
        assert_eq!(task_report["runs"][0]["declared_root_runtime"], declared);
        assert_eq!(task_report["request_coverage"]["observed_request_count"], 0);
        assert_eq!(
            task_report["request_coverage"]["gaps"],
            serde_json::json!(["missing_manifest"])
        );
        assert_eq!(
            task_report["request_coverage"]["request_count_known"],
            false
        );
        assert!(task_report["total_tokens"].is_null());
    }
    // Even a second valid ID cannot replace the original digest-bound declaration.
    for corrupt in [
        ended.replace("openai/codex", "google/antigravity"),
        ended.replace("0.151.2", "0.151.2-local"),
        ended.replace("\"fact\":{", "\"fact\":{\"prompt\":\"not public\","),
    ] {
        assert_ne!(corrupt, ended);
        fs::write(&file, corrupt).unwrap();
        let bad = command(&["validate"]);
        assert_eq!(bad.status.code(), Some(2), "{bad:?}");
    }
    fs::write(&file, ended).unwrap();
    let only_host = success(start(&[]));
    assert!(only_host.get("declared_root_runtime").is_none());
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    success(command(&["validate"]));
}

#[test]
fn invalid_months_are_rejected_before_creating_or_changing_a_run() {
    let w = Workspace::new("invalid-month");
    let rejected = |out: Output| {
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["kind"], "validation");
        assert!(err["error"].as_str().unwrap().contains("YYYY-MM"));
    };
    for month in [
        "2026/12",
        "2026\\12",
        "../2026-12",
        "2026-1",
        "2026-00",
        "2026-13",
        "0000-01",
        "26-12",
        "２０２６-12",
        "",
    ] {
        rejected(w.run(
            &w.tree,
            &[
                "start",
                "--harness",
                "openai/codex/cli",
                "--year-month",
                month,
            ],
        ));
        assert!(!w.pointer().exists() && !w.data.exists());
    }
    let run = success(w.start(&w.tree, "task"));
    let id = run["run_id"].as_str().unwrap();
    let file = w.runs().join(format!("{id}.jsonl"));
    assert!(
        agent_run_tracker::write::acquire_run_write_lock(&w.data, "demo", "2026/12", id).is_err()
    );
    let before = fs::read(&file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    for action in [&["link-commit"][..], &["end", "--status", "succeeded"]] {
        let mut args = action.to_vec();
        args.extend(["--year-month", "2026/12"]);
        rejected(w.run(&w.tree, &args));
        args.extend(["--run", id]);
        rejected(w.run(&w.tree, &args));
    }
    for adapter in ["codex", "claude-code", "antigravity"] {
        rejected(
            w.command(&w.tree)
                .args(["--repo", "demo", "--data-repo"])
                .arg(&w.data)
                .args([
                    "ingest",
                    adapter,
                    "--run",
                    id,
                    "--year-month",
                    "2026/12",
                    "--file",
                    "unused",
                ])
                .output()
                .unwrap(),
        );
    }
    assert_eq!(fs::read(file).unwrap(), before);
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    assert!(!w.runs().with_file_name("2026").exists());
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
}

#[test]
fn noncanonical_run_months_are_diagnosed_instead_of_disappearing() {
    let w = Workspace::new("legacy-month");
    let run = success(w.start(&w.tree, "task"));
    let id = run["run_id"].as_str().unwrap();
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let command = |args: &[&str]| {
        w.command(&w.tree)
            .args(["--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .args(args)
            .output()
            .unwrap()
    };
    let file = w.runs().join(format!("{id}.jsonl"));
    for month in ["2026/12", "2026-13", "extra/2026-12", ""] {
        let misplaced = w
            .runs()
            .parent()
            .unwrap()
            .join(month)
            .join(file.file_name().unwrap());
        fs::create_dir_all(misplaced.parent().unwrap()).unwrap();
        fs::rename(&file, &misplaced).unwrap();
        for args in [
            &["validate"][..],
            &["sync", "rebuild"],
            &["report", "summary"],
            &["report", "doctor"],
        ] {
            let out = command(args);
            let message = if args[0] == "validate" {
                assert_eq!(out.status.code(), Some(2), "{out:?}");
                let v: Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(v["events_checked"], 3);
                v["errors"][0].as_str().unwrap().to_owned()
            } else {
                assert_eq!(out.status.code(), Some(1), "{out:?}");
                let err: Value = serde_json::from_slice(&out.stderr).unwrap();
                err["error"].as_str().unwrap().to_owned()
            };
            assert!(
                message.contains(id) && message.contains("YYYY-MM"),
                "{message}"
            );
        }
        fs::rename(misplaced, &file).unwrap();
    }
    assert_eq!(success(command(&["validate"]))["events_checked"], 3);
    assert_eq!(success(command(&["sync", "rebuild"]))["events_ingested"], 3);
    assert_eq!(success(command(&["report", "summary"]))["total_runs"], 1);
}

#[test]
fn migrated_split_month_pointer_requires_the_unique_closed_original_run() {
    let w = Workspace::new("migrated-pointer");
    let run = success(w.start(&w.tree, "original"));
    let id = run["run_id"].as_str().unwrap();
    let file = w.runs().join(format!("{id}.jsonl"));
    let old = w
        .runs()
        .parent()
        .unwrap()
        .join("2026/12")
        .join(file.file_name().unwrap());
    let mut pointer = load_active_run(&w.tree).unwrap().unwrap();
    pointer.year_month = "2026/12".into();
    let bytes = serde_json::to_vec(&pointer).unwrap();
    fs::write(w.pointer(), &bytes).unwrap();
    let clear = ["clear-ended", id];
    let refused = || {
        assert!(!w.run(&w.tree, &clear).status.success());
        assert_eq!(fs::read(w.pointer()).unwrap(), bytes);
    };
    // 即使文件已移动，也不能清理仍未结束的运行或隐式写入新月份。
    refused();
    assert!(
        !w.run(&w.tree, &["end", "--status", "succeeded"])
            .status
            .success()
    );
    success(w.run(
        &w.tree,
        &[
            "end",
            "--run",
            id,
            "--year-month",
            MONTH,
            "--status",
            "succeeded",
        ],
    ));
    let closed = fs::read(&file).unwrap();
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    fs::write(&old, &closed).unwrap();
    refused();
    assert_eq!(fs::read(&old).unwrap(), closed);
    fs::remove_file(&old).unwrap();
    fs::write(
        &file,
        String::from_utf8(closed.clone())
            .unwrap()
            .replace(r#""role":"implementation""#, r#""role":"review""#),
    )
    .unwrap();
    refused();
    fs::write(&file, &closed).unwrap();
    let cleared = success(w.run(&w.tree, &clear));
    assert_eq!(cleared["already_ended"], true);
    assert_eq!(fs::read(&file).unwrap(), closed);
    assert!(!w.pointer().exists());
    success(w.start(&w.tree, "next"));
}

#[test]
fn duplicate_start_preserves_both_files_until_normal_end() {
    let w = Workspace::new("duplicate");
    let first = success(w.start(&w.tree, "gh:example/demo#1"));
    let id = first["run_id"].as_str().unwrap();
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();

    let status = success(w.run(&w.tree, &["status"]));
    assert_eq!(first["year_month"], MONTH);
    assert!(first["registered_at_ms"].is_i64());
    assert_eq!(first["registered_at_ms"], status["active"]["started_at_ms"]);
    assert_eq!(status["pointer_state"], "active");
    let subdir = w.tree.join("subdir");
    fs::create_dir(&subdir).unwrap();
    let msg = start_refused(w.start(&subdir, "gh:example/demo#2"));
    assert!(msg.contains(id));
    let active = load_active_run(&w.tree).unwrap().unwrap();
    assert!(save_active_run(&w.tree, &active).is_err());
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(fs::read_dir(w.runs()).unwrap().count(), 1);

    assert_eq!(
        success(w.run(&w.tree, &["end", "--status", "cancelled"]))["run_id"],
        id
    );
    assert!(success(w.run(&w.tree, &["status"]))["active"].is_null());
    let next = success(w.start(&w.tree, "gh:example/demo#2"));
    assert_ne!(next["run_id"], id);
    assert_eq!(
        success(w.run(&w.tree, &["status"]))["active"]["run_id"],
        next["run_id"]
    );
}

#[test]
fn malformed_pointer_is_preserved_and_no_run_is_started() {
    let w = Workspace::new("malformed");
    let pointer = w.pointer();
    fs::create_dir_all(pointer.parent().unwrap()).unwrap();
    fs::write(&pointer, b"{broken").unwrap();
    start_refused(w.start(&w.tree, "task"));
    assert_eq!(
        w.run(&w.tree, &["end", "--status", "cancelled"])
            .status
            .code(),
        Some(1)
    );
    assert!(clear_active_run(&w.tree).is_err());
    assert_eq!(fs::read(&pointer).unwrap(), b"{broken");
    assert!(!w.data.join("data/v1/repos").exists());
}

#[test]
fn start_without_a_git_directory_fails_before_writing_data() {
    let w = Workspace::new("outside");
    let out = w.start(&w.root, "one");
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(err["kind"], "runtime");
    assert!(!w.data.join("data/v1/repos").exists());
}

#[test]
fn start_requires_a_worktree_not_a_bare_repo_or_git_metadata_directory() {
    let w = Workspace::new("bare");
    let bare = w.root.join("bare.git");
    run_git(&w.root, &["init", "--bare", "--template=", "bare.git"]);
    for dir in [bare, w.tree.join(".git")] {
        let out = w.start(&dir, "one");
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["kind"], "runtime");
        assert!(err["error"].as_str().unwrap().contains("工作树"));
        assert!(!dir.join("art").exists());
        assert!(!w.data.join("data/v1/repos").exists());
    }
}

#[test]
fn unusable_pointer_directory_prevents_start_and_allows_retry_after_repair() {
    let w = Workspace::new("blocked");
    let blocker = w.tree.join(".git/art");
    fs::write(&blocker, b"fixture").unwrap();
    start_refused(w.start(&w.tree, "task"));
    assert_eq!(fs::read(&blocker).unwrap(), b"fixture");
    assert!(!w.data.join("data/v1/repos").exists());
    fs::remove_file(blocker).unwrap();
    let started = success(w.start(&w.tree, "task"));
    assert_eq!(
        success(w.run(&w.tree, &["status"]))["active"]["run_id"],
        started["run_id"]
    );
}

#[test]
fn late_activation_failure_rolls_back_the_new_record() {
    // 在初始空闲检查之后，让创建 Run 目录的步骤占用指针路径。
    // 无需依赖操作系统权限或调度时序即可触发发布失败。
    // The data root holds its declaration before the start, so it cannot be
    // the pointer path itself. The Git directory lies in the data repository
    // instead, and the dataset key leads through it to the pointer path.
    let w = Workspace::new("publish");
    let git_dir = w.data.join("data/v1/repos/git");
    fs::create_dir_all(git_dir.parent().unwrap()).unwrap();
    fs::remove_dir_all(w.tree.join(".git")).unwrap();
    run_git(
        &w.tree,
        &[
            "init",
            "--template=",
            "-b",
            "main",
            "--separate-git-dir",
            git_dir.to_str().unwrap(),
        ],
    );
    let key = "git/art/active-run.json";
    let pointer = git_dir.join("art/active-run.json");
    fs::write(
        w.data.join(DATASETS_FILE),
        format!(
            r#"{{"schema_version":1,"datasets":{{"{key}":{{"work_items":"gh:example/demo"}}}}}}"#
        ),
    )
    .unwrap();
    let out = w
        .command(&w.tree)
        .args(["--repo", key, "--data-repo"])
        .arg(&w.data)
        .args([
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            "gh:example/demo#1",
            "--year-month",
            MONTH,
        ])
        .output()
        .unwrap();
    let msg = start_refused(out);
    assert!(msg.contains("已撤回"), "{msg}");
    assert!(pointer.is_dir());
    assert_eq!(
        fs::read_dir(pointer.join("runs").join(MONTH))
            .unwrap()
            .count(),
        0
    );
    assert!(!pointer.with_extension("json.lock").exists());
}

#[test]
fn rejected_start_releases_the_worktree_without_publishing_a_pointer() {
    let w = Workspace::new("rejected");
    let rejected = w.start(&w.tree, "/home/fixture/task");
    assert_eq!(rejected.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&rejected.stderr).unwrap();
    assert_eq!(err["kind"], "validation");
    assert!(!w.pointer().exists());
    success(w.start(&w.tree, "safe"));
    assert_eq!(fs::read_dir(w.runs()).unwrap().count(), 1);
}

#[test]
fn held_worktree_lock_refuses_start_and_implicit_end_without_writing() {
    let w = Workspace::new("held");
    {
        let _lock = ActiveRunLock::acquire(&w.tree).unwrap();
        start_refused(w.start(&w.tree, "one"));
        assert!(!w.pointer().exists());
        assert!(!w.data.join("data/v1/repos").exists());
    }
    let started = success(w.start(&w.tree, "one"));
    let file = started["jsonl_path"].as_str().unwrap();
    let record = fs::read(file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    let end = ["end", "--status", "cancelled"];
    {
        let lock = ActiveRunLock::acquire(&w.tree).unwrap();
        let mut different = lock.load().unwrap().unwrap();
        different.harness_version.push_str("-different");
        assert!(lock.clear(&different).is_err());
        assert_eq!(w.run(&w.tree, &end).status.code(), Some(1));
        assert!(clear_active_run(&w.tree).is_err());
        assert_eq!(fs::read(file).unwrap(), record);
        assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    }
    success(w.run(&w.tree, &end));
    assert!(!w.pointer().exists());
}

#[test]
fn competing_starts_in_one_worktree_create_only_the_winning_run() {
    let w = Workspace::new("competing");
    w.declare(&w.tree);
    let tasks = ["one", "two", "three", "four"];
    let barrier = Barrier::new(tasks.len());
    let results = thread::scope(|scope| {
        let handles: Vec<_> = tasks
            .iter()
            .map(|task| {
                scope.spawn(|| {
                    barrier.wait();
                    w.start_declared(&w.tree, task)
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap())
            .collect::<Vec<_>>()
    });
    let mut winners = Vec::new();
    for result in results {
        if result.status.success() {
            winners.push(success(result));
        } else {
            start_refused(result);
        }
    }
    assert_eq!(winners.len(), 1);
    let winner = &winners[0];
    let active = success(w.run(&w.tree, &["status"]));
    assert_eq!(active["active"]["run_id"], winner["run_id"]);
    assert_eq!(active["task_ids"], winner["task_ids"]);
    assert_eq!(fs::read_dir(w.runs()).unwrap().count(), 1);
    let text = fs::read_to_string(winner["jsonl_path"].as_str().unwrap()).unwrap();
    let event: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(event["event_type"], "run_started");
    assert_eq!(event["run_id"], winner["run_id"]);
}

#[test]
fn linked_worktrees_and_explicit_run_targets_keep_independent_pointers() {
    let w = Workspace::new("linked");
    run_git(
        &w.tree,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--allow-empty",
            "-m",
            "init",
        ],
    );
    let other = w.root.join("linked");
    run_git(
        &w.tree,
        &["worktree", "add", "--detach", other.to_str().unwrap()],
    );
    w.declare(&w.tree);
    let (first, second) = thread::scope(|scope| {
        let a = scope.spawn(|| success(w.start_declared(&w.tree, "one")));
        let b = scope.spawn(|| success(w.start_declared(&other, "two")));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(first["run_id"], second["run_id"]);
    let first_state = success(w.run(&w.tree, &["status"]));
    assert_eq!(first_state["active"]["run_id"], first["run_id"]);
    let other_state = success(w.run(&other, &["status"]));
    assert_eq!(other_state["active"]["run_id"], second["run_id"]);
    let id = first["run_id"].as_str().unwrap();
    {
        let _held = ActiveRunLock::acquire(&w.tree).unwrap();
        let other_id = second["run_id"].as_str().unwrap();
        let linked = success(w.run(&other, &["link-commit", "--expect-run", other_id]));
        assert_eq!(linked["run_id"], other_id);
    }
    success(w.run(&other, &["link-commit", "--run", id, "--year-month", MONTH]));
    let ended = success(w.run(
        &other,
        &[
            "end",
            "--status",
            "cancelled",
            "--run",
            id,
            "--year-month",
            MONTH,
        ],
    ));
    assert_eq!(success(w.run(&other, &["status"])), other_state);

    let started_at_ms = first_state["active"]["started_at_ms"].as_i64().unwrap();
    assert_eq!(
        ended["wall_time_ms"],
        ended["ended_at_ms"].as_i64().unwrap() - started_at_ms
    );
    let file = first["jsonl_path"].as_str().unwrap();
    let original = fs::read(file).unwrap();
    start_refused(w.start(&w.tree, "three"));
    let cleanup = success(w.run(&w.tree, &["end", "--status", "cancelled"]));
    assert_eq!(cleanup["already_ended"], true);
    assert_eq!(cleanup["run_id"], id);
    assert_eq!(cleanup["wall_time_ms"], ended["wall_time_ms"]);
    assert!(!w.pointer().exists());
    assert_ne!(success(w.start(&w.tree, "three"))["run_id"], id);
    assert_eq!(fs::read(file).unwrap(), original);
    assert_eq!(success(w.run(&other, &["status"])), other_state);
}

#[test]
fn local_explicit_end_can_be_reconciled_without_rewriting_the_terminal_event() {
    let w = Workspace::new("closed");
    let first = success(w.start(&w.tree, "one"));
    let id = first["run_id"].as_str().unwrap();
    success(w.run(
        &w.tree,
        &[
            "end",
            "--run",
            id,
            "--year-month",
            MONTH,
            "--status",
            "succeeded",
            "--completeness",
            "partial",
            "--gap-reason",
            "missing_usage",
        ],
    ));
    assert!(w.pointer().exists());
    let file = first["jsonl_path"].as_str().unwrap();
    let original = fs::read(file).unwrap();
    let end: Value =
        serde_json::from_slice(original.split(|b| *b == b'\n').nth(2).unwrap()).unwrap();
    let cleanup = success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    assert_eq!(cleanup["already_ended"], true);
    assert_eq!(cleanup["status"], end["status"]);
    assert_eq!(cleanup["ended_at_ms"], end["ended_at_ms"]);
    assert_eq!(cleanup["wall_time_ms"], end["run_wall_time_ms"]);
    assert_eq!(fs::read(file).unwrap(), original);
    assert!(success(w.run(&w.tree, &["status"]))["active"].is_null());
}

#[test]
fn interrupted_end_can_clear_only_the_expected_closed_run_under_both_locks() {
    let w = Workspace::new("interrupted");
    let first = success(w.start(&w.tree, "one"));
    let id = first["run_id"].as_str().unwrap();
    let file = first["jsonl_path"].as_str().unwrap();
    let clear = ["clear-ended", id];
    let pointer = fs::read(w.pointer()).unwrap();
    let open = fs::read(file).unwrap();
    assert_eq!(w.run(&w.tree, &clear).status.code(), Some(1));
    assert_eq!(fs::read(file).unwrap(), open);
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);

    // 在隔离工作树中还原隐式 end 已落盘、指针尚未删除时的文件状态。
    let ended = success(w.run(&w.tree, &["end", "--status", "failed"]));
    let closed = fs::read(file).unwrap();
    fs::write(w.pointer(), &pointer).unwrap();
    {
        let _held = ActiveRunLock::acquire(&w.tree).unwrap();
        assert_eq!(w.run(&w.tree, &clear).status.code(), Some(1));
    }
    {
        let _held =
            agent_run_tracker::write::acquire_run_write_lock(&w.data, "demo", MONTH, id).unwrap();
        assert_eq!(w.run(&w.tree, &clear).status.code(), Some(1));
    }
    assert_eq!(
        w.run(&w.tree, &["end", "--status", "succeeded"])
            .status
            .code(),
        Some(1)
    );
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    let cleanup = success(w.run(&w.tree, &clear));
    assert_eq!(cleanup["already_ended"], true);
    assert_eq!(cleanup["status"], "failed");
    assert_eq!(cleanup["ended_at_ms"], ended["ended_at_ms"]);
    assert_eq!(fs::read(file).unwrap(), closed);
    assert!(!w.pointer().exists());

    let next = success(w.start(&w.tree, "two"));
    assert_eq!(w.run(&w.tree, &clear).status.code(), Some(1));
    assert_eq!(
        success(w.run(&w.tree, &["status"]))["active"]["run_id"],
        next["run_id"]
    );
}

#[test]
fn invalid_or_ambiguous_records_never_release_the_pointer() {
    let w = Workspace::new("invalid-end");
    let first = success(w.start(&w.tree, "one"));
    let id = first["run_id"].as_str().unwrap();
    let file = first["jsonl_path"].as_str().unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    success(w.run(
        &w.tree,
        &[
            "end",
            "--run",
            id,
            "--year-month",
            MONTH,
            "--status",
            "succeeded",
        ],
    ));
    let original = fs::read_to_string(file).unwrap();
    let [start, link, end] = original.lines().collect::<Vec<_>>()[..] else {
        panic!("{original}");
    };
    let alter = |line: &str, field: &str, value: Value| {
        let mut event: Value = serde_json::from_str(line).unwrap();
        event[field] = value;
        event.to_string()
    };
    let mut invalid = vec![
        end.to_owned(),
        format!("{start}\n{original}"),
        format!("{original}{end}\n"),
        format!("{original}{{broken"),
        format!("{start}\n{link}\n{}", alter(end, "run_id", "other".into())),
        format!(
            "{start}\n{link}\n{}",
            alter(end, "ingest_event_id", "other".into())
        ),
    ];
    let early = alter(end, "ended_at_ms", 0.into());
    invalid.push(format!(
        "{start}\n{link}\n{}",
        alter(&early, "recorded_at_ms", 0.into())
    ));
    for (field, value) in [
        ("role", "review".into()),
        ("harness_id", "different".into()),
        ("harness_version", "different".into()),
        ("started_at_ms", 0.into()),
        ("schema_version", 1.into()),
    ] {
        invalid.push(format!("{}\n{link}\n{end}", alter(start, field, value)));
    }
    for record in invalid {
        fs::write(file, &record).unwrap();
        let retry = w.run(&w.tree, &["end", "--status", "succeeded"]);
        assert_eq!(retry.status.code(), Some(2), "{retry:?}");
        assert_eq!(fs::read_to_string(file).unwrap(), record);
        assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    }
    fs::remove_file(file).unwrap();
    let link = w.run(&w.tree, &["link-commit", "--oid", &"a".repeat(40)]);
    assert_eq!(link.status.code(), Some(1));
    assert!(!Path::new(file).exists());
    assert_eq!(
        w.run(
            &w.tree,
            &[
                "end",
                "--status",
                "succeeded",
                "--run",
                id,
                "--year-month",
                MONTH
            ]
        )
        .status
        .code(),
        Some(1)
    );
    assert!(
        !w.run(&w.tree, &["end", "--status", "succeeded"])
            .status
            .success()
    );
    assert!(!Path::new(file).exists());
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
}

#[test]
fn implicit_end_cannot_redirect_the_pointer_even_to_a_copy_of_the_same_run() {
    let mut w = Workspace::new("destination");
    w.data = PathBuf::from("records");
    let first = success(w.start(&w.tree, "one"));
    let id = first["run_id"].as_str().unwrap();
    let file = first["jsonl_path"].as_str().unwrap();
    let original = fs::read(file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    assert!(Path::new(file).is_absolute());
    let finish = ["end", "--status", "succeeded"];
    assert_eq!(
        w.run(
            &w.tree,
            &["end", "--status", "succeeded", "--year-month", "2000-01"]
        )
        .status
        .code(),
        Some(1)
    );
    w.data = w.root.join("copy");
    fs::create_dir_all(w.runs()).unwrap();
    let copy = w.runs().join(format!("{id}.jsonl"));
    fs::write(&copy, &original).unwrap();
    assert_eq!(w.run(&w.tree, &finish).status.code(), Some(1));
    assert_eq!(fs::read(copy).unwrap(), original);
    assert_eq!(fs::read(file).unwrap(), original);
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    let sub = w.tree.join("sub");
    fs::create_dir(&sub).unwrap();
    w.data = w.tree.join("records");
    assert_eq!(success(w.run(&sub, &finish))["run_id"], id);
    assert!(!w.pointer().exists());
}

#[test]
fn clock_rollback_refuses_end_without_writes_and_allows_retry() {
    let w = Workspace::new("clock");
    let run = success(w.start(&w.tree, "one"));
    let id = run["run_id"].as_str().unwrap();
    let file = Path::new(run["jsonl_path"].as_str().unwrap());
    let start = fs::read(file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    // 只移动夹具的起点，不改变系统时钟，也不依赖 sleep。
    let text = String::from_utf8(start.clone()).unwrap();
    let (first, links) = text.split_once('\n').unwrap();
    let mut event: Value = serde_json::from_str(first).unwrap();
    let mut active: Value = serde_json::from_slice(&pointer).unwrap();
    let future = active["started_at_ms"].as_i64().unwrap() + 600_000;
    active["started_at_ms"] = future.into();
    event["started_at_ms"] = future.into();
    event["recorded_at_ms"] = future.into();
    let later_start = format!("{event}\n{links}");
    let later_pointer = active.to_string();
    fs::write(file, &later_start).unwrap();
    fs::write(w.pointer(), &later_pointer).unwrap();

    let explicit = [
        "end",
        "--status",
        "succeeded",
        "--run",
        id,
        "--year-month",
        MONTH,
    ];
    let implicit = ["end", "--status", "succeeded"];
    // 显式操作即使找不到当前指针，也必须核验目标文件的起点。
    for (dir, args) in [
        (&w.tree, &explicit[..]),
        (&w.tree, &implicit[..]),
        (&w.root, &explicit[..]),
    ] {
        let out = w.run(dir, args);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stdout.is_empty());
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["kind"], "runtime");
        assert!(err["error"].as_str().unwrap().contains("时钟"));
        assert_eq!(fs::read(file).unwrap(), later_start.as_bytes());
        assert_eq!(fs::read(w.pointer()).unwrap(), later_pointer.as_bytes());
    }
    fs::write(file, &start).unwrap();
    fs::write(w.pointer(), &pointer).unwrap();
    success(w.run(&w.tree, &explicit));
    let closed = fs::read(file).unwrap();
    assert_eq!(
        success(w.run(&w.tree, &["clear-ended", id]))["already_ended"],
        true
    );
    assert_eq!(fs::read(file).unwrap(), closed);
    assert_ne!(success(w.start(&w.tree, "two"))["run_id"], id);
}

#[cfg(windows)]
fn drive_relative_records(cwd: &Path) -> String {
    use std::path::{Component, Prefix};

    let Some(Component::Prefix(prefix)) = cwd.components().next() else {
        panic!("expected a drive letter in the fixture path");
    };
    let (Prefix::Disk(drive) | Prefix::VerbatimDisk(drive)) = prefix.kind() else {
        panic!("expected a local temp directory");
    };
    format!("{}:records", char::from(drive))
}

#[cfg(windows)]
#[test]
fn drive_relative_data_root_is_rejected_before_activation() {
    let mut w = Workspace::new("drive");
    w.data = drive_relative_records(&w.tree).into();
    let out = w.start(&w.tree, "one");
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    assert!(out.stdout.is_empty());
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert!(err["error"].as_str().unwrap().contains("盘符"));
    assert!(!w.pointer().exists());
    assert!(!w.tree.join("records").exists());
}

#[test]
fn equivalent_data_roots_work_for_implicit_end_and_clear_ended() {
    let mut w = Workspace::new("equivalent");
    w.data = "../realdata".into();
    let first = success(w.start(&w.tree, "one"));
    let sub = w.tree.join("sub");
    fs::create_dir(&sub).unwrap();
    let oid = w.commit();
    let link = success(
        w.command(&sub)
            .args(["run", "link-commit", "--oid", &oid])
            .output()
            .unwrap(),
    );
    assert_eq!(link["path"], first["jsonl_path"]);
    assert!(!w.tree.join("realdata").exists());
    w.data = w.root.join("realdata");
    let ended = success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    assert_eq!(ended["run_id"], first["run_id"]);
    assert!(!w.pointer().exists());

    let next = success(w.start(&w.tree, "two"));
    let id = next["run_id"].as_str().unwrap();
    success(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--run",
            id,
            "--year-month",
            MONTH,
        ],
    ));
    let file = next["jsonl_path"].as_str().unwrap();
    let closed = fs::read(file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    w.data = w.root.join("missing");
    assert_eq!(w.run(&w.tree, &["clear-ended", id]).status.code(), Some(1));
    assert!(!w.data.exists());
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    w.data = "../realdata".into();
    assert_eq!(
        success(w.run(&w.tree, &["clear-ended", id]))["already_ended"],
        true
    );
    assert_eq!(fs::read(file).unwrap(), closed);
    assert!(!w.pointer().exists());
}

#[test]
fn bound_data_root_survives_removal_of_the_start_directory() {
    let mut w = Workspace::new("removed-dir");
    let build = w.tree.join("build");
    fs::create_dir(&build).unwrap();
    w.data = "../records".into();
    let run = success(w.start(&build, "one"));
    let id = run["run_id"].as_str().unwrap();
    w.data = w.tree.join("records");
    success(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "succeeded",
            "--run",
            id,
            "--year-month",
            MONTH,
        ],
    ));
    let file = w.runs().join(format!("{id}.jsonl"));
    let closed = fs::read(&file).unwrap();
    fs::remove_dir(&build).unwrap();
    let active = load_active_run(&w.tree).unwrap().unwrap();
    assert_eq!(active.data_repo, fs::canonicalize(&w.data).unwrap());
    assert_eq!(
        success(w.run(&w.tree, &["clear-ended", id]))["already_ended"],
        true
    );
    assert_eq!(
        fs::read(run["jsonl_path"].as_str().unwrap()).unwrap(),
        closed
    );
    assert!(!w.pointer().exists() && !build.exists());
}

#[cfg(unix)]
#[test]
fn retargeting_a_symlink_cannot_redirect_implicit_writes() {
    use std::os::unix::fs::symlink;

    let mut w = Workspace::new("retarget");
    let a = w.root.join("a");
    let b = w.root.join("b");
    fs::create_dir(&a).unwrap();
    fs::create_dir(&b).unwrap();
    let alias = w.root.join("alias");
    symlink(&a, &alias).unwrap();
    w.data = alias.join("new");
    let run = success(w.start(&w.tree, "one"));
    fs::remove_file(&alias).unwrap();
    symlink(&b, &alias).unwrap();
    fs::create_dir(b.join("new")).unwrap();
    let oid = w.commit();
    let link = ["link-commit", "--oid", &oid];
    let implicit = success(w.command(&w.tree).arg("run").args(link).output().unwrap());
    assert_eq!(implicit["path"], run["jsonl_path"]);
    // 即使调用方再次传入原别名，也不能重定向活动 Run。
    assert_eq!(w.run(&w.tree, &link).status.code(), Some(1));
    w.data = a.join("new");
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    let file = w
        .runs()
        .join(format!("{}.jsonl", run["run_id"].as_str().unwrap()));
    let events: Vec<Value> = fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 4);
    assert_eq!(events[1]["event_type"], "task_linked");
    assert_eq!(events[2]["event_type"], "commit_linked");
    assert_eq!(fs::read_dir(b.join("new")).unwrap().count(), 0);
}

#[cfg(windows)]
#[test]
fn legacy_drive_pointer_requires_the_original_directory_and_absolute_confirmation() {
    let mut w = Workspace::new("legacy-drive");
    w.data = w.tree.join("records");
    let run = success(w.start(&w.tree, "one"));
    let id = run["run_id"].as_str().unwrap();
    let file = run["jsonl_path"].as_str().unwrap();
    let mut active = load_active_run(&w.tree).unwrap().unwrap();
    active.data_repo = drive_relative_records(&w.tree).into();
    let original = serde_json::to_vec(&active).unwrap();
    fs::write(w.pointer(), &original).unwrap();
    let clear = ["clear-ended", id];
    assert_eq!(w.run(&w.tree, &clear).status.code(), Some(1));
    success(w.run(
        &w.tree,
        &[
            "end",
            "--status",
            "failed",
            "--run",
            id,
            "--year-month",
            MONTH,
        ],
    ));
    let closed = fs::read(file).unwrap();
    let sub = w.tree.join("sub");
    fs::create_dir(&sub).unwrap();
    assert_eq!(w.run(&sub, &clear).status.code(), Some(1));
    assert_eq!(
        w.command(&w.tree)
            .arg("run")
            .args(clear)
            .output()
            .unwrap()
            .status
            .code(),
        Some(1)
    );
    w.data = "records".into();
    assert_eq!(w.run(&w.tree, &clear).status.code(), Some(1));
    w.data = w.root.join("copy");
    fs::create_dir_all(w.runs()).unwrap();
    fs::write(w.runs().join(format!("{id}.jsonl")), &closed).unwrap();
    assert_eq!(w.run(&w.tree, &clear).status.code(), Some(1));
    assert_eq!(fs::read(w.pointer()).unwrap(), original);
    w.data = w.tree.join("records");
    assert_eq!(success(w.run(&w.tree, &clear))["already_ended"], true);
    assert_eq!(fs::read(file).unwrap(), closed);
    assert!(!w.pointer().exists());
    assert_ne!(success(w.start(&w.tree, "two"))["run_id"], id);
}

#[test]
fn explicit_end_accepts_another_producer_but_pointer_cleanup_requires_cli_records() {
    use agent_run_tracker::schema::EventEnvelope;
    use agent_run_tracker::validate::validate_data_repo;
    use agent_run_tracker::write::{DataRepo, RunRef};

    let w = Workspace::new("public-start");
    let run = success(w.start(&w.tree, "one"));
    let id = run["run_id"].as_str().unwrap();
    let file = run["jsonl_path"].as_str().unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    let records: Vec<EventEnvelope> = fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let [mut start, link] = <[EventEnvelope; 2]>::try_from(records).unwrap();
    // Only the CLI writes Run boundaries under its own producer instance.
    let agent_run_tracker::schema::EventPayload::RunStarted { provenance, .. } = &mut start.payload
    else {
        panic!("first record must be run_started");
    };
    provenance.producer_instance_id = "persist".into();
    fs::remove_file(file).unwrap();
    DataRepo::new(&w.data)
        .append(
            RunRef {
                repo: "demo",
                month: MONTH,
                run_id: &start.run_id,
            },
            &[start.clone(), link],
        )
        .unwrap();
    let validation = validate_data_repo(&w.data).unwrap();
    assert_eq!(validation.events_checked, 2);
    assert!(validation.errors.is_empty());
    let before = fs::read(file).unwrap();
    let end = success(w.run(
        &w.tree,
        &[
            "end",
            "--run",
            id,
            "--year-month",
            MONTH,
            "--status",
            "succeeded",
        ],
    ));
    assert_eq!(
        end["wall_time_ms"],
        end["ended_at_ms"].as_i64().unwrap() - start.recorded_at_ms.unwrap()
    );
    let closed = fs::read(file).unwrap();
    assert!(closed.starts_with(&before));
    assert_eq!(w.run(&w.tree, &["clear-ended", id]).status.code(), Some(2));
    assert_eq!(fs::read(file).unwrap(), closed);
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
}

#[test]
fn a_prepared_append_requires_the_unchanged_original_even_for_duplicates() {
    use agent_run_tracker::schema::{CommitLinkRole, EventEnvelope, EventPayload};
    use agent_run_tracker::write::{DataRepo, RunOpen, RunRef};

    let w = Workspace::new("changed-record");
    let first = success(w.start(&w.tree, "one"));
    let id = first["run_id"].as_str().unwrap();
    let file = Path::new(first["jsonl_path"].as_str().unwrap());
    let original = fs::read_to_string(file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    let start: EventEnvelope = serde_json::from_str(original.lines().next().unwrap()).unwrap();
    let link = EventEnvelope {
        ingest_event_id: agent_run_tracker::identity::RecordKey::ArtCli {
            run: id.to_owned(),
            event: agent_run_tracker::identity::ArtCliEvent::CommitLinked {
                original_oid: "a".repeat(40),
            },
        }
        .encode(),
        payload: EventPayload::CommitLinked {
            original_oid: "a".repeat(40),
            main_oid: None,
            pr_number: None,
            link_role: CommitLinkRole::PrimaryAuthor,
            unresolved_reason: None,
        },
        ..start.clone()
    };
    let other = original.replace("openai/codex/cli", "openai/codex/web");
    assert_ne!(original, other);
    assert_eq!(original.len(), other.len());
    let repo = DataRepo::new(&w.data);
    let target = RunRef {
        repo: "demo",
        month: MONTH,
        run_id: id,
    };
    for (replacement, batch) in [None, Some(&other)]
        .into_iter()
        .flat_map(|r| [(r, &link), (r, &start)])
    {
        let mut txn = repo.begin(target, RunOpen::Existing).unwrap();
        txn.stage(std::slice::from_ref(batch)).unwrap();
        fs::remove_file(file).unwrap();
        if let Some(text) = replacement {
            fs::write(file, text).unwrap();
        }
        assert!(txn.commit().is_err());
        if let Some(text) = replacement {
            assert_eq!(fs::read_to_string(file).unwrap(), *text);
        } else {
            assert!(!file.exists());
        }
        assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
        fs::write(file, &original).unwrap();
        assert_eq!(fs::read_dir(w.runs()).unwrap().count(), 1);
    }
}

#[test]
fn implicit_links_reject_empty_records_and_mismatched_starts() {
    let w = Workspace::new("wrong-start");
    let run = success(w.start(&w.tree, "one"));
    let file = run["jsonl_path"].as_str().unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    let original = fs::read_to_string(file).unwrap();
    let (first, links) = original.split_once('\n').unwrap();
    let mut other: Value = serde_json::from_str(first).unwrap();
    other["role"] = "review".into();
    let oid = w.commit();
    for text in [String::new(), format!("{other}\n{links}")] {
        fs::write(file, &text).unwrap();
        let output = w.run(&w.tree, &["link-commit", "--oid", &oid]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
        assert_eq!(fs::read_to_string(file).unwrap(), text);
        assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    }
    fs::write(file, &original).unwrap();
    success(w.run(&w.tree, &["link-commit", "--oid", &oid]));
}

#[cfg(unix)]
#[test]
fn switching_data_branches_mid_ingest_cannot_recreate_a_missing_run() {
    use std::io::Write;
    use std::process::Stdio;
    use std::sync::mpsc;
    use std::time::Duration;

    let w = Workspace::new("branch-switch");
    fs::create_dir(&w.data).unwrap();
    run_git(&w.data, &["init", "--template=", "-b", "empty"]);
    run_git(&w.data, &["config", "user.name", "Fixture"]);
    run_git(&w.data, &["config", "user.email", "test@example.invalid"]);
    run_git(
        &w.data,
        &["commit", "--no-gpg-sign", "--allow-empty", "-m", "empty"],
    );
    run_git(&w.data, &["switch", "-c", "with-run"]);
    let run = success(w.start(&w.tree, "one"));
    let file = Path::new(run["jsonl_path"].as_str().unwrap());
    let original = fs::read(file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    run_git(&w.data, &["add", "data"]);
    run_git(&w.data, &["commit", "--no-gpg-sign", "-m", "start"]);

    // FIFO 的写端只有在 CLI 已打开日志后才能打开。切分输入以锁定切分支的时机。
    let source = w.root.join("codex.jsonl");
    assert!(
        Command::new("mkfifo")
            .arg(&source)
            .status()
            .unwrap()
            .success()
    );
    let log = br#"{"timestamp_ms":1712000010000,"type":"turn.completed","model":"demo/model","usage":{"input_tokens":10,"output_tokens":1}}"#;
    let mut ingest = w.command(&w.tree);
    ingest
        .args([
            "ingest",
            "codex",
            "--source-anchor",
            "fifo-thread",
            "--execution-id",
            "fifo-exec",
            "--file",
        ])
        .arg(&source);
    let mut cli = ingest
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    let fifo = source.clone();
    thread::spawn(move || {
        let _ = tx.send(fs::OpenOptions::new().write(true).open(fifo));
    });
    let Ok(writer) = rx.recv_timeout(Duration::from_secs(15)) else {
        let _ = cli.kill();
        panic!("CLI did not open its input: {:?}", cli.wait_with_output());
    };
    let mut writer = writer.unwrap();
    writer.write_all(&log[..1]).unwrap();
    run_git(&w.data, &["switch", "empty"]);
    assert!(!file.exists());
    writer.write_all(&log[1..]).unwrap();
    drop(writer);

    let rejected = cli.wait_with_output().unwrap();
    assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
    assert!(rejected.stdout.is_empty());
    let err: Value = serde_json::from_slice(&rejected.stderr).unwrap();
    assert_eq!(err["kind"], "runtime");
    assert_eq!(fs::read(w.pointer()).unwrap(), pointer);
    assert!(!file.exists());
    assert!(!w.root.join("producers.json").exists());
    assert!(run_git(&w.data, &["status", "--porcelain"]).is_empty());

    run_git(&w.data, &["switch", "with-run"]);
    assert_eq!(fs::read(file).unwrap(), original);
    fs::remove_file(&source).unwrap();
    fs::write(&source, log).unwrap();
    assert_eq!(success(ingest.output().unwrap())["events_written"], 1);
    assert_eq!(success(ingest.output().unwrap())["events_written"], 0);
    success(w.run(&w.tree, &["end", "--status", "succeeded"]));
    assert!(!w.pointer().exists());
}

#[cfg(unix)]
mod git_dir_paths {
    use super::*;
    use agent_run_tracker::git_dir::DISCOVERY_ENV;
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    const START: &[&str] = &[
        "start",
        "--harness",
        "openai/codex/cli",
        "--task",
        "gh:example/demo#2",
        "--year-month",
        MONTH,
    ];

    fn run(w: &Workspace, tree: &Path, ask_git: bool, args: &[&str]) -> Output {
        let mut cmd = w.command(tree);
        for name in DISCOVERY_ENV {
            cmd.env_remove(name);
        }
        if ask_git {
            cmd.env("GIT_CEILING_DIRECTORIES", &w.root);
        }
        cmd.args(["--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .arg("run")
            .args(args)
            .output()
            .unwrap()
    }

    fn check_separate_dirs(ask_git: bool) {
        let w = Workspace::new("git-dir-bytes");
        w.declare(&w.tree);
        // A trimmed or lossy path would select a neighbour's active Run.
        for (name, dir) in [
            ("one", &b"metadata"[..]),
            ("two", b"metadata "),
            ("three", "metadata-\u{fffd}".as_bytes()),
            ("four", b"metadata-\xff"),
        ] {
            let tree = w.root.join(name);
            let meta = w.root.join(OsStr::from_bytes(dir));
            fs::create_dir(&tree).unwrap();
            let init = Command::new("git")
                .current_dir(&tree)
                .args([
                    "init",
                    "-q",
                    "--template=",
                    "-b",
                    "main",
                    "--separate-git-dir",
                ])
                .arg(&meta)
                .output()
                .unwrap();
            assert!(init.status.success(), "{init:?}");
            run_git(
                &tree,
                &[
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.com",
                    "commit",
                    "-q",
                    "--allow-empty",
                    "-m",
                    name,
                ],
            );
            let head = run_git(&tree, &["rev-parse", "HEAD"]);
            let start = success(run(&w, &tree, ask_git, START));
            let id = start["run_id"].as_str().unwrap();
            assert_eq!(start["base_oid"], head);
            let pointer: Value =
                serde_json::from_slice(&fs::read(meta.join("art/active-run.json")).unwrap())
                    .unwrap();
            assert_eq!(pointer["run_id"], id);
            let record = fs::read_to_string(w.runs().join(format!("{id}.jsonl"))).unwrap();
            assert!(record.contains(&head), "{record}");
            assert_eq!(
                success(run(&w, &tree, ask_git, &["status"]))["active"]["run_id"],
                id
            );
        }
    }

    #[test]
    fn separate_dirs_in_process() {
        check_separate_dirs(false);
    }

    #[test]
    fn separate_dirs_via_git() {
        check_separate_dirs(true);
    }

    #[test]
    fn git_dir_env_preserves_carriage_returns_and_newlines() {
        let w = Workspace::new("git-dir-env");
        let start = success(w.start(&w.tree, "one"));
        let mut meta = w.tree.join(".git");
        for name in [b"meta-\xff\r".as_slice(), b"meta-\xff\nnested"] {
            let next = w.root.join(OsStr::from_bytes(name));
            fs::rename(meta, &next).unwrap();
            meta = next;
            let status = w
                .command(&w.tree)
                .env("GIT_DIR", &meta)
                .env("GIT_WORK_TREE", &w.tree)
                .args(["run", "status"])
                .output()
                .unwrap();
            assert_eq!(success(status)["active"]["run_id"], start["run_id"]);
        }
    }

    #[test]
    fn renamed_metadata_keeps_the_original_run() {
        let w = Workspace::new("renamed-git-dir");
        let start = success(w.start(&w.tree, "one"));
        let id = start["run_id"].as_str().unwrap();
        let before = fs::read(w.pointer()).unwrap();
        let meta = w.root.join(OsStr::from_bytes(b"moved-\xff"));
        let dot_git = w.tree.join(".git");
        fs::rename(&dot_git, &meta).unwrap();
        fs::write(&dot_git, b"gitdir: ../moved-\xff\n").unwrap();
        for ask_git in [false, true] {
            assert_eq!(
                success(run(&w, &w.tree, ask_git, &["status"]))["active"]["run_id"],
                id
            );
            assert!(start_refused(run(&w, &w.tree, ask_git, START)).contains(id));
            assert_eq!(fs::read(meta.join("art/active-run.json")).unwrap(), before);
        }
        assert_eq!(fs::read_dir(w.runs()).unwrap().count(), 1);
    }

    #[test]
    fn missing_metadata_never_creates_a_run() {
        let w = Workspace::new("missing-git-dir");
        let tree = w.root.join("broken");
        fs::create_dir(&tree).unwrap();
        fs::write(tree.join(".git"), b"gitdir: ../missing-\xff\n").unwrap();
        w.declare(&tree);
        for ask_git in [false, true] {
            let out = run(&w, &tree, ask_git, START);
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert!(out.stdout.is_empty());
            assert!(!w.runs().exists());
            assert!(!w.root.join(OsStr::from_bytes(b"missing-\xff")).exists());
        }
    }
}
