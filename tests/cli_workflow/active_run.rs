use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::Barrier;
use std::thread;

use agent_run_tracker::config::{
    ActiveRunLock, clear_active_run, load_active_run, save_active_run,
};
use serde_json::Value;

use super::{art_bin, run_git, temp_dir};

const MONTH: &str = "2026-12";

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

    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(art_bin())
            .current_dir(cwd)
            .env("ART_CONFIG", self.root.join("config.json"))
            .env("GIT_CEILING_DIRECTORIES", self.root.parent().unwrap())
            .args(["--json", "--repo", "demo", "--data-repo"])
            .arg(&self.data)
            .arg("run")
            .args(args)
            .output()
            .expect("spawn art")
    }

    fn start(&self, cwd: &Path, task: &str) -> Output {
        self.run(
            cwd,
            &[
                "start",
                "--harness",
                "demo/test/cli",
                "--task",
                task,
                "--year-month",
                MONTH,
            ],
        )
    }

    fn pointer(&self) -> PathBuf {
        self.tree.join(".git/art/active-run.json")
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
fn duplicate_start_preserves_both_files_until_normal_end() {
    let w = Workspace::new("duplicate");
    let first = success(w.start(&w.tree, "gh:example/demo#1"));
    let id = first["run_id"].as_str().unwrap();
    let file = w.runs().join(format!("{id}.jsonl"));
    let before = fs::read(&file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();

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
    assert!(!w.data.exists());
}

#[test]
fn start_without_a_git_directory_fails_before_writing_data() {
    let w = Workspace::new("outside");
    let out = w.start(&w.root, "one");
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(err["kind"], "runtime");
    assert!(!w.data.exists());
}

#[test]
fn unusable_pointer_directory_prevents_start_and_allows_retry_after_repair() {
    let w = Workspace::new("blocked");
    let blocker = w.tree.join(".git/art");
    fs::write(&blocker, b"fixture").unwrap();
    start_refused(w.start(&w.tree, "task"));
    assert_eq!(fs::read(&blocker).unwrap(), b"fixture");
    assert!(!w.data.exists());
    fs::remove_file(blocker).unwrap();
    let started = success(w.start(&w.tree, "task"));
    assert_eq!(
        success(w.run(&w.tree, &["status"]))["active"]["run_id"],
        started["run_id"]
    );
}

#[test]
fn late_activation_failure_rolls_back_the_new_record() {
    let mut w = Workspace::new("publish");
    // 在初始空闲检查之后，让创建 Run 目录的步骤占用指针路径。
    // 无需依赖操作系统权限或调度时序即可触发发布失败。
    w.data = w.pointer();
    let msg = start_refused(w.start(&w.tree, "one"));
    assert!(msg.contains("已撤回"), "{msg}");
    assert!(w.pointer().is_dir());
    assert_eq!(fs::read_dir(w.runs()).unwrap().count(), 0);
    assert!(!w.pointer().with_extension("json.lock").exists());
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
        assert!(!w.data.exists());
    }
    let started = success(w.start(&w.tree, "one"));
    let file = started["jsonl_path"].as_str().unwrap();
    let record = fs::read(file).unwrap();
    let pointer = fs::read(w.pointer()).unwrap();
    let end = ["end", "--status", "cancelled"];
    {
        let lock = ActiveRunLock::acquire(&w.tree).unwrap();
        assert!(lock.clear("different-run").is_err());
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
    let tasks = ["one", "two", "three", "four"];
    let barrier = Barrier::new(tasks.len());
    let results = thread::scope(|scope| {
        let handles: Vec<_> = tasks
            .iter()
            .map(|task| {
                scope.spawn(|| {
                    barrier.wait();
                    w.start(&w.tree, task)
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
    assert_eq!(active["active"]["task_id"], winner["task_id"]);
    assert_eq!(fs::read_dir(w.runs()).unwrap().count(), 1);
    let event: Value =
        serde_json::from_slice(&fs::read(winner["jsonl_path"].as_str().unwrap()).unwrap()).unwrap();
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
    let (first, second) = thread::scope(|scope| {
        let a = scope.spawn(|| success(w.start(&w.tree, "one")));
        let b = scope.spawn(|| success(w.start(&other, "two")));
        (a.join().unwrap(), b.join().unwrap())
    });
    assert_ne!(first["run_id"], second["run_id"]);
    assert_eq!(
        success(w.run(&w.tree, &["status"]))["active"]["run_id"],
        first["run_id"]
    );
    let other_state = success(w.run(&other, &["status"]));
    assert_eq!(other_state["active"]["run_id"], second["run_id"]);
    let id = first["run_id"].as_str().unwrap();
    success(w.run(&other, &["link-commit", "--run", id, "--year-month", MONTH]));
    success(w.run(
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
}
