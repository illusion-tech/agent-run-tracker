//! `art publish`: what a unit selects, that the working tree of the data
//! repository never changes, that published records are never rewritten,
//! and how the commit reaches the remote. A bare repository stands in for
//! the remote and a forge that records its calls stands in for `gh`.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use agent_run_tracker::publish::{
    FileKind, FileStatus, Forge, MergeMethod, PullRequest, Report, Request, Unit, Via, publish,
};
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    PrSyncRecord, Provenance, RunStatus, TaskClosureRecord,
};
use agent_run_tracker::write::{WriteError, write_pr_sync_file, write_task_closure_file};
use support::{append, linked, message, run, run_file, started, task};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap()
}

fn ended(run: &str) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: format!("art_cli:{run}:run_ended"),
        native_event_id: None,
        run_id: run.to_owned(),
        recorded_at_ms: Some(9),
        payload: EventPayload::RunEnded {
            status: RunStatus::Succeeded,
            ended_at_ms: 9,
            run_wall_time_ms: 8,
            known_wait_time_ms: None,
            removed: Default::default(),
            provenance: Provenance {
                source: "art_cli".to_owned(),
                producer_instance_id: run.to_owned(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: MetricScope::RunSelf,
                completeness: Completeness::Complete,
                gap_reason: None,
                adapter_version: "test".to_owned(),
            },
        },
    }
}

/// A data repository with an `origin` that is a bare repository.
struct Repo {
    dir: PathBuf,
    remote: PathBuf,
    data: PathBuf,
}

impl Repo {
    fn new(label: &str) -> Self {
        let dir = support::temp(label);
        let remote = dir.join("remote.git");
        git(
            &dir,
            &[
                "init",
                "--quiet",
                "--bare",
                "-b",
                "main",
                remote.to_str().unwrap(),
            ],
        );
        let data = dir.join("data");
        fs::create_dir(&data).unwrap();
        git(&data, &["init", "--quiet", "-b", "main"]);
        for (key, value) in [
            ("user.name", "Test Agent"),
            ("user.email", "agent@example.com"),
            ("commit.gpgsign", "false"),
            ("core.autocrlf", "false"),
        ] {
            git(&data, &["config", key, value]);
        }
        support::declare(&data, "demo");
        git(&data, &["add", "-A"]);
        git(&data, &["commit", "--quiet", "-m", "base"]);
        git(
            &data,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        git(&data, &["push", "--quiet", "origin", "main"]);
        Self { dir, remote, data }
    }

    fn request(&self, unit: Unit, via: Via) -> Request<'_> {
        Request {
            root: &self.data,
            dataset: "demo",
            unit,
            via,
            auto_merge: false,
            merge_method: None,
            remote: "origin",
            base_branch: None,
            dry_run: false,
        }
    }

    /// An ended Run that links `tasks`.
    fn ended_run(&self, n: u8, tasks: &[u32]) -> String {
        let id = run(n);
        let mut events = vec![started(&id)];
        events.extend(tasks.iter().map(|t| linked(&id, &task(*t))));
        events.push(ended(&id));
        append(&self.data, "demo", &id, &events).unwrap();
        id
    }

    fn pr_record(&self, number: u64, t: u32) {
        write_pr_sync_file(
            &self.data,
            "demo",
            &PrSyncRecord {
                schema_version: 1,
                repo: "demo".to_owned(),
                pr_number: number,
                task_id: Some(task(t)),
                merged: true,
                review_rework_rounds: Some(0),
                first_review_passed: Some(true),
                commit_mappings: Vec::new(),
            },
        )
        .unwrap();
    }

    fn task_record(&self, t: u32) {
        write_task_closure_file(
            &self.data,
            "demo",
            u64::from(t),
            &TaskClosureRecord {
                schema_version: 1,
                repo: "demo".to_owned(),
                task_id: task(t),
                status: "closed".to_owned(),
                note: None,
                recorded_at_ms: 1,
            },
        )
        .unwrap();
    }

    /// Everything of the local repository that publishing must not
    /// change: its branch and commit, index, files and worktrees.
    fn local_state(&self) -> String {
        [
            &["symbolic-ref", "HEAD"][..],
            &["rev-parse", "HEAD"],
            &["ls-files", "--stage"],
            &["status", "--porcelain", "--untracked-files=all"],
            &["worktree", "list", "--porcelain"],
        ]
        .iter()
        .map(|args| git(&self.data, args))
        .collect()
    }

    /// The refs of the remote.
    fn remote_refs(&self) -> String {
        git(
            &self.remote,
            &["for-each-ref", "--format=%(refname) %(objectname)"],
        )
    }

    /// The file at `path` in `rev` of the remote, if it holds one.
    fn remote_file(&self, rev: &str, path: &str) -> Option<Vec<u8>> {
        let output = Command::new("git")
            .current_dir(&self.remote)
            .args(["show", &format!("{rev}:{path}")])
            .output()
            .unwrap();
        output.status.success().then_some(output.stdout)
    }
}

impl Drop for Repo {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// A forge that records its calls and holds at most one open pull request.
#[derive(Default)]
struct FakeForge {
    calls: Vec<String>,
    open: Option<PullRequest>,
    unusable: bool,
}

impl Forge for FakeForge {
    fn check(&mut self, _: &str) -> Result<(), String> {
        self.calls.push("check".to_owned());
        if self.unusable {
            return Err("gh is not logged in".to_owned());
        }
        Ok(())
    }

    fn find_open(
        &mut self,
        _: &str,
        base: &str,
        head: &str,
    ) -> Result<Option<PullRequest>, String> {
        self.calls.push(format!("find {base} {head}"));
        Ok(self.open.clone())
    }

    fn create(
        &mut self,
        _: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<PullRequest, String> {
        assert!(body.contains("`data/v1/repos/demo/"), "{body}");
        self.calls.push(format!("create {base} {head} {title}"));
        let pr = PullRequest {
            number: 1,
            url: "https://github.com/example/data/pull/1".to_owned(),
        };
        self.open = Some(pr.clone());
        Ok(pr)
    }

    fn enable_auto_merge(
        &mut self,
        _: &str,
        pr: &PullRequest,
        head_oid: &str,
        method: Option<MergeMethod>,
    ) -> Result<(), String> {
        self.calls
            .push(format!("auto-merge {} {head_oid} {method:?}", pr.number));
        Ok(())
    }
}

fn files(report: &Report) -> Vec<(String, FileKind, FileStatus)> {
    report
        .files
        .iter()
        .map(|f| (f.path.clone(), f.kind, f.status))
        .collect()
}

fn rel(repo: &Repo, path: &Path) -> String {
    path.strip_prefix(&repo.data)
        .unwrap()
        .to_str()
        .unwrap()
        .replace('\\', "/")
}

fn validation(result: Result<Report, WriteError>) -> String {
    match result {
        Err(WriteError::Validation(message)) => message,
        other => panic!("expected a validation error, got {other:?}"),
    }
}

/// A work item publishes every Run that links it, shared Runs included,
/// with its PR and task records and nothing else; the working tree stays as
/// it was, and publishing the same files again publishes nothing.
#[test]
fn a_work_item_publishes_its_runs_and_records_and_leaves_the_working_tree() {
    let repo = Repo::new("publish-task");
    let only = repo.ended_run(1, &[1]);
    let shared = repo.ended_run(2, &[1, 2]);
    let other = repo.ended_run(3, &[2]);
    repo.pr_record(7, 1);
    repo.pr_record(8, 2);
    repo.task_record(1);
    let before = repo.local_state();
    let mut forge = FakeForge::default();

    let report = publish(&repo.request(Unit::Task(task(1)), Via::Push), &mut forge).unwrap();
    let run_path = |id: &str| rel(&repo, &run_file(&repo.data, "demo", id));
    let mut expected = vec![
        (run_path(&only), FileKind::Run, FileStatus::Added),
        (run_path(&shared), FileKind::Run, FileStatus::Added),
        (
            "data/v1/repos/demo/prs/0000-0999/pr-7.json".to_owned(),
            FileKind::Pr,
            FileStatus::Added,
        ),
        (
            "data/v1/repos/demo/tasks/0000-0999/task-1.json".to_owned(),
            FileKind::Task,
            FileStatus::Added,
        ),
    ];
    expected.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(files(&report), expected);
    assert!(report.published && report.pull_request.is_none());
    assert!(forge.calls.is_empty(), "{:?}", forge.calls);
    let commit = report.commit.clone().unwrap();
    assert_eq!(git(&repo.remote, &["rev-parse", "main"]).trim(), commit);
    assert_eq!(
        git(&repo.remote, &["log", "-1", "--format=%s", "main"]).trim(),
        format!("data(demo): record {}", task(1))
    );
    for (path, ..) in &expected {
        let local = fs::read(repo.data.join(path)).unwrap();
        assert_eq!(repo.remote_file("main", path), Some(local), "{path}");
    }
    assert_eq!(repo.remote_file("main", &run_path(&other)), None);
    assert_eq!(
        repo.remote_file("main", "data/v1/repos/demo/prs/0000-0999/pr-8.json"),
        None
    );
    assert_eq!(repo.local_state(), before);

    // The same files again: nothing to publish.
    let again = publish(&repo.request(Unit::Task(task(1)), Via::Push), &mut forge).unwrap();
    assert!(!again.published && !again.has_changes());
    assert!(
        again
            .files
            .iter()
            .all(|f| f.status == FileStatus::Unchanged)
    );
    assert_eq!(git(&repo.remote, &["rev-parse", "main"]).trim(), commit);

    // Records added to a published Run are appended.
    append(
        &repo.data,
        "demo",
        &only,
        &[message("late", 5, 3, 2).request(&only)],
    )
    .unwrap();
    let report = publish(
        &repo.request(Unit::Run(only.clone()), Via::Push),
        &mut forge,
    )
    .unwrap();
    assert_eq!(
        files(&report),
        [(run_path(&only), FileKind::Run, FileStatus::Appended)]
    );
    assert_eq!(repo.local_state(), before);
}

/// `--via pr` pushes the branch of the unit and opens one pull request,
/// whose auto-merge is bound to the commit that was pushed; publishing again
/// replaces the branch and reuses the pull request.
#[test]
fn a_pull_request_is_opened_once_and_bound_to_the_pushed_commit() {
    let repo = Repo::new("publish-pr");
    let id = repo.ended_run(1, &[1]);
    let main = git(&repo.remote, &["rev-parse", "main"]);
    let mut forge = FakeForge::default();
    let request = Request {
        auto_merge: true,
        merge_method: Some(MergeMethod::Rebase),
        ..repo.request(Unit::Task(task(1)), Via::Pr)
    };

    let first = publish(&request, &mut forge).unwrap();
    let commit = first.commit.clone().unwrap();
    assert_eq!(first.branch.as_deref(), Some("art/demo/task-1"));
    assert_eq!(
        git(&repo.remote, &["rev-parse", "art/demo/task-1"]).trim(),
        commit
    );
    assert_eq!(git(&repo.remote, &["rev-parse", "main"]), main);
    let pr = first.pull_request.as_ref().unwrap();
    assert!(pr.created && pr.auto_merge);
    assert_eq!(
        forge.calls,
        [
            "check".to_owned(),
            "find main art/demo/task-1".to_owned(),
            format!("create main art/demo/task-1 data(demo): record {}", task(1)),
            format!("auto-merge 1 {commit} Some(Rebase)"),
        ]
    );

    // A later import into the Run, published again.
    append(
        &repo.data,
        "demo",
        &id,
        &[message("late", 5, 3, 2).request(&id)],
    )
    .unwrap();
    forge.calls.clear();
    let second = publish(&request, &mut forge).unwrap();
    let commit = second.commit.clone().unwrap();
    assert_eq!(
        git(&repo.remote, &["rev-parse", "art/demo/task-1"]).trim(),
        commit
    );
    assert!(!second.pull_request.as_ref().unwrap().created);
    assert_eq!(
        forge.calls,
        [
            "check".to_owned(),
            "find main art/demo/task-1".to_owned(),
            format!("auto-merge 1 {commit} Some(Rebase)"),
        ]
    );
    // A Run is published on a branch of its own.
    let run_branch = publish(&repo.request(Unit::Run(id.clone()), Via::Pr), &mut forge)
        .unwrap()
        .branch;
    assert_eq!(run_branch, Some(format!("art/demo/{id}")));
}

/// A change that rewrites a published record is refused before anything is
/// pushed, through either way of publishing.
#[test]
fn published_records_are_never_rewritten() {
    let repo = Repo::new("publish-rewrite");
    let id = repo.ended_run(1, &[1]);
    publish(
        &repo.request(Unit::Run(id.clone()), Via::Push),
        &mut FakeForge::default(),
    )
    .unwrap();
    let refs = repo.remote_refs();

    let path = run_file(&repo.data, "demo", &id);
    let text = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        text.replacen("\"recorded_at_ms\":1", "\"recorded_at_ms\":2", 1),
    )
    .unwrap();
    for via in [Via::Push, Via::Pr] {
        let mut forge = FakeForge::default();
        let error = validation(publish(&repo.request(Unit::Task(task(1)), via), &mut forge));
        assert!(error.contains("(run_record_rewritten)"), "{error}");
        assert!(forge.calls.is_empty());
        assert_eq!(repo.remote_refs(), refs);
    }
}

/// Only an ended Run that links a work item is published, and a unit that
/// selects nothing, or a work item of another repository, is refused.
#[test]
fn only_ended_runs_with_work_items_are_published() {
    let repo = Repo::new("publish-refused");
    let open = run(1);
    append(
        &repo.data,
        "demo",
        &open,
        &[started(&open), linked(&open, &task(1))],
    )
    .unwrap();
    let mut forge = FakeForge::default();
    let error = validation(publish(
        &repo.request(Unit::Task(task(1)), Via::Push),
        &mut forge,
    ));
    assert!(error.contains("(run_not_ended)"), "{error}");

    // A file that no writer would end: started and ended, never linked.
    let unlinked = run(2);
    let path = run_file(&repo.data, "demo", &unlinked);
    let lines: Vec<String> = [started(&unlinked), ended(&unlinked)]
        .iter()
        .map(|event| serde_json::to_string(event).unwrap())
        .collect();
    fs::write(&path, lines.join("\n") + "\n").unwrap();
    let error = validation(publish(
        &repo.request(Unit::Run(unlinked), Via::Push),
        &mut forge,
    ));
    assert!(error.contains("(run_without_work_item)"), "{error}");

    let error = validation(publish(
        &repo.request(Unit::Task(task(9)), Via::Push),
        &mut forge,
    ));
    assert!(error.contains("没有关联工作项"), "{error}");
    let error = validation(publish(
        &repo.request(Unit::Task("gh:illusion-tech/other#1".to_owned()), Via::Push),
        &mut forge,
    ));
    assert!(error.contains("(work_item_elsewhere)"), "{error}");
    let error = validation(publish(
        &repo.request(Unit::Run("run_nope".to_owned()), Via::Push),
        &mut forge,
    ));
    assert!(error.contains("run_"), "{error}");
    let error = validation(publish(
        &Request {
            auto_merge: true,
            ..repo.request(Unit::Task(task(1)), Via::Push)
        },
        &mut forge,
    ));
    assert!(error.contains("--via pr"), "{error}");
    assert!(forge.calls.is_empty());
    assert_eq!(
        git(&repo.remote, &["for-each-ref", "--count=9", "refs/heads"])
            .lines()
            .count(),
        1
    );
}

/// A dry run lists the files and how they differ from the remote-tracking
/// branch, and writes nothing, locally or on the remote.
#[test]
fn a_dry_run_writes_nothing() {
    let repo = Repo::new("publish-dry-run");
    let id = repo.ended_run(1, &[1]);
    let before = (
        repo.local_state(),
        git(&repo.data, &["for-each-ref"]),
        repo.remote_refs(),
    );
    let mut forge = FakeForge::default();
    let request = Request {
        dry_run: true,
        auto_merge: true,
        ..repo.request(Unit::Task(task(1)), Via::Pr)
    };
    let report = publish(&request, &mut forge).unwrap();
    assert_eq!(
        files(&report),
        [(
            rel(&repo, &run_file(&repo.data, "demo", &id)),
            FileKind::Run,
            FileStatus::Added
        )]
    );
    assert!(report.dry_run && !report.published && report.commit.is_none());
    assert_eq!(report.base_current, Some(true));
    assert!(forge.calls.is_empty());
    let after = (
        repo.local_state(),
        git(&repo.data, &["for-each-ref"]),
        repo.remote_refs(),
    );
    assert_eq!(after, before);

    // The remote moved since the last fetch: the report says so.
    let clone = repo.dir.join("clone");
    git(
        &repo.dir,
        &[
            "clone",
            "--quiet",
            repo.remote.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    git(
        &clone,
        &[
            "-c",
            "user.name=x",
            "-c",
            "user.email=x@example.com",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "moved",
        ],
    );
    git(&clone, &["push", "--quiet", "origin", "main"]);
    let report = publish(&request, &mut forge).unwrap();
    assert_eq!(report.base_current, Some(false));
}

/// When the forge cannot be used, nothing is pushed.
#[test]
fn an_unusable_forge_stops_before_the_push() {
    let repo = Repo::new("publish-forge");
    repo.ended_run(1, &[1]);
    let refs = repo.remote_refs();
    let mut forge = FakeForge {
        unusable: true,
        ..FakeForge::default()
    };
    let result = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge);
    assert!(
        matches!(&result, Err(WriteError::Runtime(message)) if message.contains("not logged in")),
        "{result:?}"
    );
    assert_eq!(repo.remote_refs(), refs);
    assert!(
        !git(&repo.data, &["worktree", "list"]).contains("art-publish"),
        "the temporary worktree is removed"
    );
}
