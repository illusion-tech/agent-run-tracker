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
        let held = IngestLock::acquire(&self.ingest_lock(), Duration::from_secs(5)).unwrap();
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
            // On takeover the mark can still name the killed process. Only
            // the OS guard proves that a writer has the worktree again.
            if text.ends_with('\n')
                && text.contains("run_id") == noted
                && let Ok(guard) = fs::File::open(self.pointer_lock().with_extension("lock.guard"))
                && matches!(guard.try_lock_shared(), Err(fs::TryLockError::WouldBlock))
            {
                break Some(text);
            }
            if Instant::now() > deadline || child.try_wait().unwrap().is_some() {
                break None;
            }
            std::thread::sleep(Duration::from_millis(2));
        };
        // Seeing the lock file alone could catch a short-lived lookup.
        // A competing writer must stay excluded while the data lock is held.
        let contender = ActiveRunLock::acquire(&self.root);
        child.kill().unwrap();
        child.wait().unwrap();
        drop(held);
        let left = left.expect("art did not take the lock of the worktree");
        let err = contender.unwrap_err();
        assert!(err.ends_with("(lock_held)"), "{err}");
        assert_eq!(fs::read_to_string(self.pointer_lock()).unwrap(), left);
        left
    }
}

impl Cli {
    fn ingest_lock(&self) -> PathBuf {
        self.root.join("data/.art/ingest.lock")
    }

    /// Run `art` for a person, in the language `lang`; its messages.
    fn text(&self, lang: &str, args: &[&str]) -> (Output, String) {
        let out = Command::new(art_bin())
            .current_dir(&self.root)
            .env("ART_CONFIG", self.root.join("config.json"))
            .env("ART_LANG", lang)
            .args(["--data-repo", "data", "--repo", "demo", "--quiet"])
            .args(args)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stderr).into_owned();
        (out, text)
    }
}

/// What a process leaves in the lock file at `lock` when it is killed.
fn mark(lock: &Path, guard: &Path) -> String {
    let held = SingleWriterLock::with_guard(lock, guard, Duration::from_secs(5)).unwrap();
    let text = fs::read_to_string(held.path()).unwrap();
    drop(held);
    text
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
    cli.kill_waiting(&["run", "end", "--status", "succeeded"], false);
    let run_mark = mark(&run_lock(&run_file), &cli.ingest_lock());
    let before = fs::read(&run_file).unwrap();
    // A Run whose start was killed left one too, and nobody writes it again.
    // Only a lock without a mark stays, because it can have a holder.
    let abandoned = run_file.with_file_name(".run_01m9t077rddcfmcdtb0r000009.jsonl.lock");
    let foreign = run_file.with_file_name(".run_01m9t077rddcfmcdtb0r000008.jsonl.lock");
    fs::write(run_lock(&run_file), &run_mark).unwrap();
    fs::write(&abandoned, &run_mark).unwrap();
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
    let pointer_mark = cli.kill_waiting(&args, false);
    assert_eq!(fs::read(cli.pointer()).unwrap(), saved.0);
    assert_eq!(fs::read(&run_file).unwrap(), saved.2);
    let first = cli.defer(&defer);
    assert!(first.status.success(), "{first:?}");
    let record = fs::read(cli.deferred_record(&run)).unwrap();
    fs::write(cli.pointer(), &saved.0).unwrap();
    fs::write(&pending, &saved.1).unwrap();
    fs::write(cli.pointer_lock(), &pointer_mark).unwrap();
    fs::write(run_lock(&run_file), &run_mark).unwrap();
    let again = cli.defer(&[]);
    assert!(again.status.success(), "{again:?}");
    let out: Value = serde_json::from_slice(&again.stdout).unwrap();
    assert_eq!(out["until_ms"], json!(T + 2_500));
    assert_eq!(fs::read(cli.deferred_record(&run)).unwrap(), record);
    assert_eq!(fs::read(&run_file).unwrap(), saved.2);
    assert!(!cli.pointer().exists());

    // Finalize, killed inside its write.
    fs::write(run_lock(&run_file), &run_mark).unwrap();
    let closed = cli.json(&["run", "finalize", "--run", &run, "--allow-partial"]);
    assert_eq!(closed["already_ended"], json!(false));

    // End, killed before and after it wrote the end.
    let (_, run_file) = cli.start();
    let pointer = fs::read(cli.pointer()).unwrap();
    let end = ["run", "end", "--status", "succeeded"];
    let pointer_mark = cli.kill_waiting(&end, false);
    assert_eq!(cli.json(&end)["already_ended"], json!(false));
    let ended = fs::read(&run_file).unwrap();
    fs::write(cli.pointer(), pointer).unwrap();
    fs::write(cli.pointer_lock(), &pointer_mark).unwrap();
    fs::write(run_lock(&run_file), &run_mark).unwrap();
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
fn expected_appends_hold_the_pointer_while_waiting_for_the_write_transaction() {
    let cli = Cli::new();
    let (id, run_file) = cli.start();
    let log = cli.write(&unanswered());
    let pointer = fs::read(cli.pointer()).unwrap();
    let before = fs::read(&run_file).unwrap();
    let task = ["run", "link-task", "--task", "gh:illusion-tech/demo#2"];
    let import = ["ingest", "claude-code", "--file", &log];
    for args in [task, import] {
        let args = [&args[..], &["--expect-run", &id]].concat();
        // The data lock prevents any commit. A lock-free lookup or a guard
        // dropped at resolution would leave no worktree lock to recover.
        cli.kill_waiting(&args, false);
        assert_eq!(fs::read(cli.pointer()).unwrap(), pointer);
        assert_eq!(fs::read(&run_file).unwrap(), before);
        assert!(!cli.pending_record(&id).exists());
        assert!(!cli.root.join("producers.json").exists());
    }
    let retry = [&import[..], &["--expect-run", &id]].concat();
    assert_eq!(cli.json(&retry)["run_id"], id);
    assert!(!cli.pointer_lock().exists());
    assert!(cli.pending_record(&id).exists());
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
    let config = cli.root.join(".art-config.lock");
    for (lock, guard, args) in [
        (
            cli.pointer_lock(),
            cli.root.join(".git/art/active-run.json.lock.guard"),
            &end[..],
        ),
        (run_lock(&run_file), cli.ingest_lock(), &ingest[..]),
        (
            config.clone(),
            cli.root.join(".art-config.lock.guard"),
            &ingest[..],
        ),
    ] {
        let own: Value = serde_json::from_str(&mark(&lock, &guard)).unwrap();
        let mut foreign = vec![String::new(), "pid=1\n".to_owned()];
        for (key, value) in [
            ("os", json!("plan9")),
            ("guard", json!("00")),
            ("guard", Value::Null),
            ("art_lock", json!(2)),
        ] {
            let mut other = own.clone();
            other[key] = value;
            foreign.push(format!("{other}\n"));
        }
        for text in &foreign {
            fs::write(&lock, text).unwrap();
            let refused = error(&cli.art(args), 1);
            assert!(refused.ends_with("(lock_unverified)"), "{refused}");
            assert_eq!(&fs::read_to_string(&lock).unwrap(), text);
        }
        for (lang, says) in [("en", "delete the file"), ("zh-CN", "删除该文件")] {
            let (_, text) = cli.text(lang, args);
            let name = lock.file_name().unwrap().to_str().unwrap();
            assert!(text.contains(name) && text.contains(says), "{text}");
        }
        fs::remove_file(&lock).unwrap();
        assert_eq!(fs::read(&run_file).unwrap(), before);
    }
    cli.json(&ingest);
}

#[test]
fn a_draft_retry_reports_an_interrupted_successor_before_reactivating() {
    let cli = Cli::new();
    let draft = cli.json(&["run", "start", "--harness", "openai/codex/desktop"]);
    let id = draft["run_id"].as_str().unwrap();
    let release = ["run", "shelve", "--expect-run", id];
    let key = cli.json(&release)["selection"].as_str().unwrap().to_owned();
    let confirm = [&release[..], &["--expect-selection", &key]].concat();
    cli.json(&confirm);
    let resume = [
        "run",
        "resume",
        "--run",
        id,
        "--task",
        "gh:illusion-tech/demo#1",
    ];
    let next = cli.json(&resume)["selection"].as_str().unwrap().to_owned();
    let restore = [&resume[..], &["--expect-selection", &next]].concat();

    // A different start wrote its record but never published the pointer.
    let mut mark: Value = serde_json::from_str(&cli.kill_waiting(&start_args(), true)).unwrap();
    let (other, other_file) = cli.start();
    let preserved = fs::read(&other_file).unwrap();
    mark["note"] = serde_json::from_slice(&fs::read(cli.pointer()).unwrap()).unwrap();
    fs::remove_file(cli.pointer()).unwrap();
    for args in [&confirm, &restore] {
        fs::write(cli.pointer_lock(), format!("{mark}\n")).unwrap();
        let out = cli.art(args);
        assert_eq!(error(&out, 1), "interrupted_start");
        let body: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(body["interrupted_start"]["run_id"], other);
        assert!(!cli.pointer().exists());
        assert_eq!(cli.json(&["run", "drafts"])["drafts"][0]["selection"], key);
        assert_eq!(fs::read(&other_file).unwrap(), preserved);
    }
    assert_eq!(cli.json(&restore)["resumed"], true);
    assert_eq!(cli.json(&["run", "status"])["active"]["run_id"], id);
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
        (&["run", "link-commit", "--expect-run", &id][..], 1),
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
        let (out, text) = cli.text(lang, &start_args());
        assert!(out.status.success(), "{out:?}");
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

/// The lock file is the only trace of such a Run. If its record cannot be read
/// at that moment, the report says so instead of dropping the Run.
#[test]
fn an_interrupted_start_is_reported_even_if_its_record_cannot_be_read() {
    let cli = Cli::new();
    let mut mark: Value = serde_json::from_str(&cli.kill_waiting(&start_args(), true)).unwrap();
    let (id, run_file) = cli.start();
    mark["note"] = serde_json::from_slice(&fs::read(cli.pointer()).unwrap()).unwrap();
    let before = fs::read(&run_file).unwrap();
    let interrupt = || {
        let _ = fs::remove_file(cli.pointer());
        fs::write(cli.pointer_lock(), format!("{mark}\n")).unwrap();
    };
    let end = ["run", "end", "--status", "succeeded"];
    let reported = || {
        interrupt();
        let out = cli.art(&end);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let value: Value = serde_json::from_slice(&out.stderr).unwrap();
        value["interrupted_start"].clone()
    };
    assert_eq!(reported().get("unverified"), None);

    // The file is there and cannot be read.
    let away = cli.root.join("away");
    fs::rename(&run_file, &away).unwrap();
    fs::create_dir(&run_file).unwrap();
    let found = reported();
    assert_eq!(found["run_id"], json!(id));
    assert!(found["unverified"].is_string(), "{found}");
    for (lang, says) in [("en", "cannot be read"), ("zh-CN", "暂时读不到")] {
        interrupt();
        let (_, text) = cli.text(lang, &end);
        assert!(text.contains(&id) && text.contains(says), "{text}");
    }
    fs::remove_dir(&run_file).unwrap();
    // It is not there: the start was killed before it wrote the Run.
    assert_eq!(reported(), Value::Null);
    fs::rename(&away, &run_file).unwrap();

    // The whole data repository is not there. The mount point of an unmounted
    // disk is an empty directory, or holds something else.
    let data = cli.root.join("data");
    fs::rename(&data, &away).unwrap();
    let unavailable = || {
        let found = reported();
        assert_eq!(found["run_id"], json!(id));
        let reason = found["unverified"].as_str().unwrap();
        assert!(reason.ends_with("(data_repo_unavailable)"), "{found}");
    };
    unavailable();
    fs::create_dir(&data).unwrap();
    unavailable();
    for (lang, says) in [("en", "disk is mounted"), ("zh-CN", "磁盘是否已挂载")] {
        interrupt();
        let (_, text) = cli.text(lang, &end);
        assert!(text.contains(&id) && text.contains(says), "{text}");
    }
    fs::create_dir_all(data.join("data/v1")).unwrap();
    let declaration = data.join("data/v1/datasets.json");
    let other =
        r#"{"schema_version":1,"datasets":{"other":{"work_items":"gh:illusion-tech/other"}}}"#;
    fs::write(&declaration, other).unwrap();
    unavailable();
    fs::write(&declaration, "{").unwrap();
    assert!(reported()["unverified"].is_string());
    fs::remove_dir_all(&data).unwrap();
    fs::rename(&away, &data).unwrap();

    assert_eq!(reported().get("unverified"), None);
    assert_eq!(fs::read(&run_file).unwrap(), before);
}

/// `outer/data/v1/repos` leads to the records of the data repository
/// `outer/actual`. Both are valid data repositories, with an ingest lock and a
/// metadata lock each, and they write the same files.
#[cfg(unix)]
#[test]
fn two_data_repositories_with_one_record_directory_keep_each_other_out() {
    use agent_run_tracker::schema::PrSyncRecord;
    use agent_run_tracker::write::{DataRepo, RunOpen, RunRef, write_pr_sync_file};

    let cli = Cli::new();
    let outer = cli.root.join("outer");
    let actual = outer.join("actual");
    super::declare_datasets(&actual);
    super::declare_datasets(&outer);
    fs::create_dir_all(actual.join("data/v1/repos")).unwrap();
    std::os::unix::fs::symlink(actual.join("data/v1/repos"), outer.join("data/v1/repos")).unwrap();
    let art = |root: &Path, args: &[&str]| {
        let mut all = vec![
            "--data-repo",
            root.to_str().unwrap(),
            "--repo",
            "demo",
            "--json",
        ];
        all.extend_from_slice(args);
        super::run_art(&cli.root, &cli.root.join("config.json"), &all)
    };
    let json = |out: Output| -> Value {
        assert!(out.status.success(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    };
    let started = json(art(&actual, &start_args()));
    let id = started["run_id"].as_str().unwrap();
    let run_file = PathBuf::from(started["jsonl_path"].as_str().unwrap());
    let month = run_file
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap();
    let lock = run_lock(&run_file);
    let link = |root: &Path, digit: &str| {
        let commit = digit.repeat(40);
        let args = ["run", "link-commit", "--run", id, "--year-month", month];
        art(root, &[&args[..], &["--oid", &commit]].concat())
    };
    let before = fs::read(&run_file).unwrap();
    let left = {
        let repo = DataRepo::new(&actual);
        let target = RunRef {
            repo: "demo",
            month,
            run_id: id,
        };
        let _live = repo.begin(target, RunOpen::Existing).unwrap();
        let mark = fs::read(&lock).unwrap();
        assert!(error(&link(&outer, "b"), 1).ends_with("(lock_unverified)"));
        // A write to another Run in the directory leaves the lock alone.
        fs::remove_file(cli.pointer()).unwrap();
        json(art(&outer, &start_args()));
        assert_eq!(fs::read(&lock).unwrap(), mark);
        assert_eq!(fs::read(&run_file).unwrap(), before);
        mark
    };
    json(link(&outer, "c"));

    // Left by a killed process, it is taken over from its own side only.
    fs::write(&lock, left).unwrap();
    assert!(error(&link(&outer, "d"), 1).ends_with("(lock_unverified)"));
    json(link(&actual, "e"));
    json(link(&outer, "f"));

    let pr: PrSyncRecord = serde_json::from_value(json!({
        "schema_version": 1, "repo": "demo", "pr_number": 7,
        "task_id": "gh:illusion-tech/demo#1", "merged": true,
        "review_rework_rounds": 1, "first_review_passed": false, "commit_mappings": []
    }))
    .unwrap();
    write_pr_sync_file(&actual, "demo", &pr).unwrap();
    let lock = actual.join("data/v1/repos/demo/.art-metadata.lock");
    let guard = actual.join(".art/metadata.lock");
    {
        let _live = SingleWriterLock::with_guard(&lock, &guard, Duration::from_secs(5)).unwrap();
        let refused = write_pr_sync_file(&outer, "demo", &pr).unwrap_err();
        assert!(refused.ends_with("(lock_unverified)"), "{refused}");
        assert!(lock.exists());
    }
    write_pr_sync_file(&outer, "demo", &pr).unwrap();
    fs::write(&lock, mark(&lock, &guard)).unwrap();
    assert!(write_pr_sync_file(&outer, "demo", &pr).is_err());
    write_pr_sync_file(&actual, "demo", &pr).unwrap();
    assert!(!lock.exists());
}
