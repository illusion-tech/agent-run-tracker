//! Commands after one that was killed while it held its locks: `art` is
//! killed for real where the test can hold it still, and the files that a
//! kill leaves at other points are put back from what a killed process wrote.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use agent_run_tracker::config::ActiveRunLock;
use agent_run_tracker::fs_atomic::{IngestLock, SingleWriterLock};
use serde_json::{Value, json};

use super::claude_range::{Cli, T, unanswered};
use super::{art_bin, run_git};

impl Cli {
    fn pointer(&self) -> PathBuf {
        self.root.join(".git/art/active-run.json")
    }

    fn pointer_lock(&self) -> PathBuf {
        self.root.join(".git/art/active-run.json.lock")
    }

    /// Start `art` and kill it while it waits for the data repository with
    /// the lock of the worktree taken. Returns the lock file it left.
    fn kill_waiting(&self, args: &[&str], noted: bool) -> String {
        let ingest = self.root.join("data/.art/ingest.lock");
        let held = IngestLock::acquire(&ingest, Duration::from_secs(5)).unwrap();
        let mut child = Command::new(art_bin())
            .current_dir(&self.root)
            .env("ART_CONFIG", self.root.join("config.json"))
            .args(["--data-repo", "data", "--repo", "demo", "--json"])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let left = loop {
            let text = fs::read_to_string(self.pointer_lock()).unwrap_or_default();
            if text.ends_with('\n') && text.contains("run_id") == noted {
                break Some(text);
            }
            if Instant::now() > deadline || child.try_wait().unwrap().is_some() {
                break None;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        child.kill().unwrap();
        child.wait().unwrap();
        drop(held);
        let left = left.expect("art did not take the lock of the worktree");
        assert_eq!(fs::read_to_string(self.pointer_lock()).unwrap(), left);
        left
    }
}

fn run_lock(run_file: &Path) -> PathBuf {
    let name = run_file.file_name().unwrap().to_str().unwrap();
    run_file.with_file_name(format!(".{name}.lock"))
}

fn start_args() -> [&'static str; 6] {
    [
        "run",
        "start",
        "--task",
        "gh:illusion-tech/demo#1",
        "--harness",
        "anthropic/claude-code/desktop",
    ]
}

fn error(out: &Output, status: i32) -> String {
    assert_eq!(out.status.code(), Some(status), "{out:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    error["error"].as_str().unwrap().to_owned()
}

/// Lock files and unfinished writes below `dir`.
fn leftovers(dir: &Path) -> Vec<PathBuf> {
    super::walk(dir)
        .into_iter()
        .filter(|path| {
            let name = path.file_name().unwrap().to_string_lossy();
            name.ends_with(".lock") || name.ends_with(".new") || name.starts_with(".art-tmp-")
        })
        .collect()
}

#[test]
fn killed_commands_are_repeated_without_deleting_a_lock() {
    let cli = Cli::new();
    // Another worktree of the repository has a Run of its own.
    run_git(
        &cli.root,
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
    run_git(&cli.root, &["worktree", "add", "-q", "linked"]);
    let mut other = vec!["--data-repo", "../data", "--repo", "demo", "--json"];
    other.extend(start_args());
    let linked = super::run_art(
        &cli.root.join("linked"),
        &cli.root.join("config.json"),
        &other,
    );
    assert!(linked.status.success(), "{linked:?}");
    let linked: Value = serde_json::from_slice(&linked.stdout).unwrap();
    let linked_file = PathBuf::from(linked["jsonl_path"].as_str().unwrap());
    let linked_pointer = cli.root.join(".git/worktrees/linked/art/active-run.json");
    let others = (
        fs::read(&linked_pointer).unwrap(),
        fs::read(&linked_file).unwrap(),
    );

    // Start.
    cli.kill_waiting(&start_args(), true);
    let (run, run_file) = cli.start();
    let file = cli.write(&unanswered());

    // Import: the kill left the Run lock, with a mark like any other.
    let mark = cli.kill_waiting(&["run", "end", "--status", "succeeded"], false);
    let before = fs::read(&run_file).unwrap();
    // A Run whose start was killed left one too, and nobody writes it again.
    // Only a lock without a mark stays, because it can have a holder.
    let abandoned = run_file.with_file_name(".run_01m9t077rddcfmcdtb0r000009.jsonl.lock");
    let foreign = run_file.with_file_name(".run_01m9t077rddcfmcdtb0r000008.jsonl.lock");
    fs::write(run_lock(&run_file), &mark).unwrap();
    fs::write(&abandoned, &mark).unwrap();
    fs::write(&foreign, "pid=1\n").unwrap();
    cli.ingest(&file, None);
    assert!(fs::read(&run_file).unwrap().starts_with(&before));
    assert!(!abandoned.exists() && foreign.exists());
    fs::remove_file(&foreign).unwrap();

    // Deferral, killed before it saved its record, then after it.
    let pending = cli.pending_record(&run);
    let saved = (
        fs::read(cli.pointer()).unwrap(),
        fs::read(&pending).unwrap(),
        fs::read(&run_file).unwrap(),
    );
    let until = (T + 2_500).to_string();
    let defer = ["--until-ms", until.as_str()];
    let mut args = vec!["run", "defer", "--status", "succeeded"];
    args.extend(defer);
    let mark = cli.kill_waiting(&args, false);
    assert_eq!(fs::read(cli.pointer()).unwrap(), saved.0);
    assert_eq!(fs::read(&run_file).unwrap(), saved.2);
    let first = cli.defer(&defer);
    assert!(first.status.success(), "{first:?}");
    let record = fs::read(cli.deferred_record(&run)).unwrap();
    fs::write(cli.pointer(), &saved.0).unwrap();
    fs::write(&pending, &saved.1).unwrap();
    fs::write(cli.pointer_lock(), &mark).unwrap();
    fs::write(run_lock(&run_file), &mark).unwrap();
    let again = cli.defer(&[]);
    assert!(again.status.success(), "{again:?}");
    let out: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(out["until_ms"], json!(T + 2_500));
    assert_eq!(fs::read(cli.deferred_record(&run)).unwrap(), record);
    assert_eq!(fs::read(&run_file).unwrap(), saved.2);
    assert!(!cli.pointer().exists());

    // Finalize, killed inside its write.
    fs::write(run_lock(&run_file), &mark).unwrap();
    let closed = cli.json(&["run", "finalize", "--run", &run, "--allow-partial"]);
    assert_eq!(closed["already_ended"], json!(false));

    // End, killed before and after it wrote the end.
    let (_, run_file) = cli.start();
    let pointer = fs::read(cli.pointer()).unwrap();
    let end = ["run", "end", "--status", "succeeded"];
    let mark = cli.kill_waiting(&end, false);
    assert_eq!(cli.json(&end)["already_ended"], json!(false));
    let ended = fs::read(&run_file).unwrap();
    fs::write(cli.pointer(), pointer).unwrap();
    fs::write(cli.pointer_lock(), &mark).unwrap();
    fs::write(run_lock(&run_file), &mark).unwrap();
    assert_eq!(cli.json(&end)["already_ended"], json!(true));
    assert_eq!(fs::read(&run_file).unwrap(), ended);

    assert_eq!(
        others,
        (
            fs::read(&linked_pointer).unwrap(),
            fs::read(&linked_file).unwrap()
        )
    );
    // What stays is local, and nothing there stops an earlier release.
    assert_eq!(leftovers(&cli.root.join("data/data")), [] as [PathBuf; 0]);
    assert!(!cli.pointer_lock().exists());
}

#[test]
fn a_lock_with_a_live_holder_is_never_taken_over() {
    let cli = Cli::new();
    let (_, run_file) = cli.start();
    let file = cli.write(&unanswered());
    let before = fs::read(&run_file).unwrap();
    let end = ["run", "end", "--status", "succeeded"];
    {
        let _held = ActiveRunLock::acquire(&cli.root).unwrap();
        let lock = fs::read(cli.pointer_lock()).unwrap();
        assert!(error(&cli.art(&end), 1).ends_with("(lock_held)"));
        assert_eq!(fs::read(cli.pointer_lock()).unwrap(), lock);
    }
    let config = cli.root.join(".art-config.lock");
    {
        let _held = SingleWriterLock::acquire(&config).unwrap();
        let ingest = cli.art(&["ingest", "claude-code", "--file", &file]);
        assert!(error(&ingest, 1).ends_with("(lock_held)"));
        assert!(config.exists());
    }
    assert_eq!(fs::read(&run_file).unwrap(), before);
    cli.json(&end);
    let (run, _) = cli.start();
    cli.ingest(&file, None);
    assert!(!config.exists() && cli.pending_record(&run).exists());
}

#[test]
fn a_lock_file_without_a_mark_of_this_system_is_kept() {
    let cli = Cli::new();
    let (_, run_file) = cli.start();
    let file = cli.write(&unanswered());
    let before = fs::read(&run_file).unwrap();
    let ingest = ["ingest", "claude-code", "--file", file.as_str()];
    let end = ["run", "end", "--status", "succeeded"];
    let foreign = [
        String::new(),
        "pid=1\n".to_owned(),
        format!("{}\n", json!({"art_lock": 1, "os": "plan9", "pid": 1})),
        format!(
            "{}\n",
            json!({"art_lock": 2, "os": std::env::consts::OS, "pid": 1})
        ),
    ];
    for (lock, args) in [
        (cli.pointer_lock(), &end[..]),
        (run_lock(&run_file), &ingest[..]),
        (cli.root.join(".art-config.lock"), &ingest[..]),
    ] {
        for text in &foreign {
            fs::write(&lock, text).unwrap();
            let refused = error(&cli.art(args), 1);
            assert!(refused.ends_with("(lock_unverified)"), "{refused}");
            assert_eq!(&fs::read_to_string(&lock).unwrap(), text);
        }
        for (lang, says) in [("en", "delete the file"), ("zh-CN", "删除该文件")] {
            let out = Command::new(art_bin())
                .current_dir(&cli.root)
                .env("ART_CONFIG", cli.root.join("config.json"))
                .env("ART_LANG", lang)
                .args(["--data-repo", "data", "--repo", "demo"])
                .args(args)
                .output()
                .unwrap();
            let text = String::from_utf8_lossy(&out.stderr).into_owned();
            let name = lock.file_name().unwrap().to_str().unwrap();
            assert!(text.contains(name) && text.contains(says), "{text}");
        }
        fs::remove_file(&lock).unwrap();
        assert_eq!(fs::read(&run_file).unwrap(), before);
    }
    cli.json(&ingest);
}

/// `run start` writes the Run before the pointer. A kill in between leaves a
/// Run that nothing in the worktree names, so the next command names it.
#[test]
fn a_run_that_an_interrupted_start_left_is_reported() {
    let cli = Cli::new();
    // Killed before the Run was written: there is nothing to report.
    let left = cli.kill_waiting(&start_args(), true);
    let mut mark: Value = serde_json::from_str(&left).unwrap();
    let started = cli.json(&start_args());
    assert_eq!(started.get("interrupted_start"), None);
    let id = started["run_id"].as_str().unwrap().to_owned();
    let run_file = PathBuf::from(started["jsonl_path"].as_str().unwrap());

    // Killed after it.
    let pointer: Value = serde_json::from_slice(&fs::read(cli.pointer()).unwrap()).unwrap();
    assert_eq!(
        mark["note"].as_object().unwrap().keys().collect::<Vec<_>>(),
        pointer.as_object().unwrap().keys().collect::<Vec<_>>()
    );
    mark["note"] = pointer.clone();
    let interrupt = || {
        let _ = fs::remove_file(cli.pointer());
        fs::write(cli.pointer_lock(), format!("{mark}\n")).unwrap();
    };
    let before = fs::read(&run_file).unwrap();
    // The command that takes the lock over reports it, also when it fails.
    let mut elsewhere = start_args();
    elsewhere[3] = "gh:illusion-tech/other#1";
    for (args, status) in [
        (&["run", "end", "--status", "succeeded"][..], 1),
        (&elsewhere[..], 2),
    ] {
        interrupt();
        for reported in [true, false] {
            let out = cli.art(args);
            error(&out, status);
            let value: Value = serde_json::from_slice(&out.stderr).unwrap();
            let expected = if reported { json!(id) } else { Value::Null };
            assert_eq!(value["interrupted_start"]["run_id"], expected, "{value}");
        }
    }
    for (lang, says) in [("en", "was interrupted"), ("zh-CN", "被中断")] {
        interrupt();
        let out = Command::new(art_bin())
            .current_dir(&cli.root)
            .env("ART_CONFIG", cli.root.join("config.json"))
            .env("ART_LANG", lang)
            .args(["--data-repo", "data", "--repo", "demo", "--quiet"])
            .args(start_args())
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(text.contains(&id) && text.contains(says), "{text}");
        cli.json(&["run", "end", "--status", "cancelled"]);
    }
    interrupt();
    let next = cli.json(&start_args());
    let found = &next["interrupted_start"];
    assert_eq!(found["run_id"], json!(id));
    assert_eq!(
        fs::canonicalize(found["jsonl_path"].as_str().unwrap()).unwrap(),
        fs::canonicalize(&run_file).unwrap()
    );
    assert_eq!(fs::read(&run_file).unwrap(), before);
    cli.json(&["run", "end", "--status", "succeeded"]);

    // The command that the report names ends the Run, and then it is no
    // longer reported.
    let month = found["year_month"].as_str().unwrap();
    cli.json(&[
        "run",
        "end",
        "--run",
        &id,
        "--year-month",
        month,
        "--status",
        "cancelled",
    ]);
    interrupt();
    assert_eq!(cli.json(&start_args()).get("interrupted_start"), None);
}
