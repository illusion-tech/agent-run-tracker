//! `art publish`: what a unit selects, that the working tree of the data
//! repository never changes, that published records are never rewritten,
//! and how the commit reaches the remote. A bare repository stands in for
//! the remote and a forge that records its calls stands in for `gh`; the
//! CLI test in `cli_workflow/publish.rs` runs a `gh` that answers only REST.

mod support;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use agent_run_tracker::pin::{LocalBuild, PinCheck, PinStatus};
use agent_run_tracker::publish::{
    FileKind, FileStatus, Forge, MergeMethod, MergeState, PinWatch, Progress, PublishError,
    PullRequest, Report, Request, Step, Unit, Via, publish_scoped, publish_with_progress,
};
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    PrSyncRecord, Provenance, RunStatus, TaskClosureRecord,
};
use agent_run_tracker::validate::validate_data_repo;
use agent_run_tracker::write::{WriteError, write_pr_sync_file, write_task_closure_file};
use support::{append, linked, message, run, run_file, started, task};

// Exercise the complete preview / confirm flow in the existing forge,
// validation and race tests. Only the confirmation receives the pin watch.
fn publish(request: &Request<'_>, forge: &mut dyn Forge) -> Result<Report, PublishError> {
    publish_watched(request, forge, None)
}

fn publish_watched(
    request: &Request<'_>,
    forge: &mut dyn Forge,
    watch: Option<PinWatch<'_>>,
) -> Result<Report, PublishError> {
    if request.dry_run {
        return agent_run_tracker::publish::publish_watched(request, forge, watch);
    }
    let preview = Request {
        dry_run: true,
        ..request.clone()
    };
    let review = agent_run_tracker::publish::publish(&preview, forge)?;
    publish_scoped(request, forge, watch, Some(&review.selection))
}

fn confirm_with_progress(
    request: &Request<'_>,
    forge: &mut dyn Forge,
    progress: &mut Progress,
) -> Result<Report, PublishError> {
    let preview = Request {
        dry_run: true,
        ..request.clone()
    };
    let review = agent_run_tracker::publish::publish(&preview, forge)?;
    publish_with_progress(request, forge, None, Some(&review.selection), progress)
}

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
            tool_gaps: Vec::new(),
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

    /// Another working copy can publish directly to the same remote, without ART.
    fn collaborator(&self) -> PathBuf {
        let path = self.dir.join("collaborator");
        git(
            &self.data,
            &[
                "worktree",
                "add",
                "--detach",
                path.to_str().unwrap(),
                "main",
            ],
        );
        path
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
                commit_rewrites: Vec::new(),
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

/// How the fake forge fails to open a pull request.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CreateFailure {
    /// It opens the pull request, but the answer is lost.
    Lost,
    /// It opens nothing.
    Refused,
}

/// An open pull request from the branch of the unit into another base.
struct OtherBase {
    base: &'static str,
    pr: PullRequest,
    auto_merge: bool,
    in_merge_queue: bool,
}

/// A forge that records its calls and holds at most one open pull request
/// into the baseline branch.
#[derive(Default)]
struct FakeForge {
    calls: Vec<String>,
    open: Option<PullRequest>,
    /// The base and the branch `open` is from.
    open_branches: Option<(String, String)>,
    /// Open pull requests from the same branch into other bases.
    other_bases: Vec<OtherBase>,
    /// The head that lookups report for the open pull request, when it is
    /// not the commit pushed.
    stale_head: Option<String>,
    auto_merge: bool,
    unusable: bool,
    /// The login may read the repository but not push to it.
    read_only: bool,
    create_failure: Option<CreateFailure>,
    /// Lookups fail once an attempt to open a pull request failed.
    lookups_fail_after_create: bool,
    lookup_fails: bool,
    auto_merge_fails: bool,
    /// Only the REST API answers: auto-merge cannot be turned on and the
    /// merge queue cannot be read.
    rest_only: bool,
    /// Runs when the publication checks the forge: after it read its files
    /// and before it pushes.
    on_check: Option<Box<dyn FnMut()>>,
}

impl Forge for FakeForge {
    fn check(&mut self, _: &str, write: bool) -> Result<(), String> {
        self.calls
            .push(if write { "check" } else { "check read" }.to_owned());
        if let Some(hook) = self.on_check.as_mut() {
            hook();
        }
        if self.unusable {
            return Err("gh is not logged in".to_owned());
        }
        if write && self.read_only {
            return Err("cannot push".to_owned());
        }
        Ok(())
    }

    fn check_auto_merge(&mut self, _: &str) -> Result<(), String> {
        self.calls.push("check auto-merge".to_owned());
        if self.rest_only {
            return Err("GraphQL is closed".to_owned());
        }
        Ok(())
    }

    fn list_open_from(
        &mut self,
        _: &str,
        head: &str,
    ) -> Result<Vec<(String, PullRequest)>, String> {
        self.calls.push(format!("list {head}"));
        let own = match (&self.open, &self.open_branches) {
            (Some(pr), Some((base, from))) if from == head => Some((base.clone(), pr.clone())),
            _ => None,
        };
        Ok(own
            .into_iter()
            .chain(
                self.other_bases
                    .iter()
                    .map(|other| (other.base.to_owned(), other.pr.clone())),
            )
            .collect())
    }

    fn find_open(
        &mut self,
        _: &str,
        base: &str,
        head: &str,
        head_oid: Option<&str>,
    ) -> Result<Option<PullRequest>, String> {
        self.calls.push(format!("find {base} {head}"));
        if self.lookup_fails
            || (self.lookups_fail_after_create
                && self.calls.iter().any(|c| c.starts_with("create")))
        {
            return Err("the lookup timed out".to_owned());
        }
        let head_sha = self
            .stale_head
            .clone()
            .or_else(|| head_oid.map(str::to_owned));
        Ok(self.open.clone().map(|pr| PullRequest { head_sha, ..pr }))
    }

    fn create(
        &mut self,
        _: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<PullRequest, String> {
        assert!(body.contains("- `"), "{body}");
        self.calls.push(format!("create {base} {head} {title}"));
        let pr = PullRequest {
            number: 1,
            url: "https://github.com/example/data/pull/1".to_owned(),
            head_sha: None,
        };
        if self.create_failure != Some(CreateFailure::Refused) {
            self.open_branches = Some((base.to_owned(), head.to_owned()));
        }
        match self.create_failure {
            Some(CreateFailure::Refused) => Err("the forge refused".to_owned()),
            Some(CreateFailure::Lost) => {
                self.open = Some(pr);
                Err("the answer was lost".to_owned())
            }
            None => {
                self.open = Some(pr.clone());
                Ok(pr)
            }
        }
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
        if self.auto_merge_fails {
            return Err("no merge method".to_owned());
        }
        self.auto_merge = true;
        Ok(())
    }

    fn merge_state(&mut self, _: &str, pr: &PullRequest) -> Result<MergeState, String> {
        self.calls.push(format!("state {}", pr.number));
        let other = self.other_bases.iter().find(|other| &other.pr == pr);
        Ok(MergeState {
            auto_merge: other.map_or(self.auto_merge, |other| other.auto_merge),
            in_merge_queue: (!self.rest_only)
                .then_some(other.is_some_and(|other| other.in_merge_queue)),
            merge_queue_unknown: self.rest_only.then(|| "GraphQL is closed".to_owned()),
        })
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

/// The message of a validation error before anything was pushed.
fn validation(result: Result<Report, PublishError>) -> String {
    match result {
        Err(PublishError {
            error: WriteError::Validation(message),
            report: None,
        }) => message,
        other => panic!("expected a validation error, got {other:?}"),
    }
}

/// The message and report of a runtime error after the push.
fn failed_after_push(result: Result<Report, PublishError>) -> (String, Report) {
    match result {
        Err(PublishError {
            error: WriteError::Runtime(message),
            report: Some(report),
        }) => (message, *report),
        other => panic!("expected a runtime error with a report, got {other:?}"),
    }
}

#[test]
fn every_changed_publication_needs_the_reviewed_files_and_destination() {
    use agent_run_tracker::publish::publish as unconfirmed;
    let repo = Repo::new("publish-selection");
    let id = repo.ended_run(1, &[1, 2]);
    let run = repo.request(Unit::Run(id.clone()), Via::Push);
    let shared = repo.request(Unit::Task(task(1)), Via::Push);
    let pr = Request {
        via: Via::Pr,
        ..shared.clone()
    };
    let auto = Request {
        auto_merge: true,
        ..pr.clone()
    };
    let preview = |request: &Request<'_>| {
        let dry = Request {
            dry_run: true,
            ..request.clone()
        };
        let review = unconfirmed(&dry, &mut FakeForge::default()).unwrap();
        assert!(review.member_scope.is_none());
        assert!(review.selection.starts_with("sel_"));
        review.selection
    };
    let refuse = |request: &Request<'_>, selection: &str| {
        let mut forge = FakeForge::default();
        let before = repo.remote_refs();
        let err = validation(publish_scoped(request, &mut forge, None, Some(selection)));
        assert!(err.contains("publication_scope_changed"), "{err}");
        assert!(forge.calls.is_empty());
        assert_eq!(before, repo.remote_refs());
    };
    assert!(
        validation(unconfirmed(&run, &mut FakeForge::default()))
            .contains("publication_scope_changed")
    );
    let first = preview(&run);
    let task_scope = preview(&shared);
    refuse(&shared, &first);
    refuse(&pr, &task_scope);
    refuse(&auto, &preview(&pr));
    refuse(
        &Request {
            merge_method: Some(MergeMethod::Rebase),
            ..auto.clone()
        },
        &preview(&auto),
    );
    git(&repo.remote, &["branch", "other", "main"]);
    refuse(
        &Request {
            base_branch: Some("other"),
            ..run.clone()
        },
        &first,
    );

    // An identical clone at the identical base, under the same remote name.
    let other = repo.dir.join("other.git");
    git(
        &repo.dir,
        &[
            "clone",
            "--bare",
            repo.remote.to_str().unwrap(),
            other.to_str().unwrap(),
        ],
    );
    let refs = git(&other, &["for-each-ref"]);
    let redirect = |dest: &Path| {
        git(
            &repo.data,
            &["remote", "set-url", "origin", dest.to_str().unwrap()],
        );
    };
    redirect(&other);
    refuse(&run, &first);
    redirect(&repo.remote);
    git(
        &repo.data,
        &["config", "remote.origin.pushurl", other.to_str().unwrap()],
    );
    assert!(
        validation(publish_scoped(
            &run,
            &mut FakeForge::default(),
            None,
            Some(&first)
        ))
        .contains("destination_mismatch")
    );
    git(&repo.data, &["config", "--unset", "remote.origin.pushurl"]);
    assert_eq!(refs, git(&other, &["for-each-ref"]));

    // Even after a successful scope check a remote can be reconfigured
    // while checking forge permissions or validating the candidate.
    let approved = preview(&pr);
    let old_refs = repo.remote_refs();
    let data = repo.data.clone();
    let replacement = other.clone();
    let mut forge = FakeForge {
        on_check: Some(Box::new(move || {
            git(
                &data,
                &["remote", "set-url", "origin", replacement.to_str().unwrap()],
            );
        })),
        ..FakeForge::default()
    };
    let err = validation(publish_scoped(&pr, &mut forge, None, Some(&approved)));
    assert!(err.contains("publication_scope_changed"), "{err}");
    assert_eq!(old_refs, repo.remote_refs());
    assert_eq!(refs, git(&other, &["for-each-ref"]));
    redirect(&repo.remote);

    repo.task_record(1);
    refuse(&shared, &task_scope);
    let before = preview(&shared);
    append(
        &repo.data,
        "demo",
        &id,
        &[message("late", 5, 3, 2).request(&id)],
    )
    .unwrap();
    refuse(&run, &first);
    refuse(&shared, &before);
    let scope = preview(&run);
    git(&repo.data, &["commit", "--allow-empty", "-m", "new base"]);
    git(&repo.data, &["push", "origin", "main"]);
    refuse(&run, &scope);
    let before_branch = preview(&pr);
    git(&repo.remote, &["branch", "art/demo/task-1", "main"]);
    refuse(&pr, &before_branch);
    let current = preview(&pr);
    let mut forge = FakeForge::default();
    let send = |forge: &mut FakeForge| publish_scoped(&pr, forge, None, Some(&current)).unwrap();
    let sent = send(&mut forge);
    assert!(sent.published);
    let again = send(&mut forge);
    assert!(!again.published);
    assert_eq!(sent.commit, again.commit);
    assert_eq!(sent.selection, again.selection);
    refuse(&auto, &current);
}

#[test]
fn task_links_publish_with_their_evidence_and_cannot_be_rewritten() {
    let repo = Repo::new("publish-links");
    let previous = repo.ended_run(1, &[1]);
    let target = repo.ended_run(2, &[1]);
    let mut batch = serde_json::json!({"schema_version":1,"repo":"demo","task_id":task(1),"links":[
        {"id":"1","kind":"retry","source":{"kind":"local_record","id":"50"},
        "run":target,"previous_run":previous,"scope":{"kind":"run"}}]});
    let apply = |v: &serde_json::Value| {
        agent_run_tracker::store::links::sync_links(
            &repo.data,
            "demo",
            v.to_string().as_bytes(),
            false,
            None,
        )
        .unwrap();
    };
    apply(&batch);
    let mut forge = FakeForge::default();
    let mut request = repo.request(Unit::Run(target.to_owned()), Via::Push);
    request.dry_run = true;
    assert!(
        publish(&request, &mut forge)
            .unwrap()
            .files
            .iter()
            .all(|f| f.kind == FileKind::Run)
    );
    request.unit = Unit::Task(task(1));
    let preview = publish(&request, &mut forge).unwrap();
    assert!(
        preview
            .files
            .iter()
            .any(|f| f.kind == FileKind::Links && f.status == FileStatus::Added)
    );
    request.dry_run = false;
    let initial = publish(&request, &mut forge).unwrap().commit.unwrap();
    let file = repo
        .data
        .join("data/v1/repos/demo/tasks/0000-0999/links-1.json");
    let saved = fs::read(&file).unwrap();
    batch["decisions"] = serde_json::json!([{"link_id":"1","source":{"kind":"check_run","id":"91"},"result":"accepted"}]);
    apply(&batch);
    git(&repo.data, &["add", "data"]);
    assert!(
        agent_run_tracker::baseline::check_against_base(&repo.data, &initial)
            .unwrap()
            .violations
            .is_empty()
    );
    let next = publish(&request, &mut forge).unwrap().commit.unwrap();
    fs::write(&file, saved).unwrap();
    git(&repo.data, &["add", "data"]);
    let check = agent_run_tracker::baseline::check_against_base(&repo.data, &next).unwrap();
    assert!(
        check
            .violations
            .iter()
            .any(|v| v.contains("link_record_rewritten"))
    );
    assert!(validation(publish(&request, &mut forge)).contains("link_record_rewritten"));
    assert_eq!(git(&repo.remote, &["rev-parse", "main"]).trim(), next);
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
    assert_eq!((pr.created, pr.auto_merge), (Some(true), Some(true)));
    assert_eq!(
        forge.calls,
        [
            "check".to_owned(),
            "check auto-merge".to_owned(),
            "find main art/demo/task-1".to_owned(),
            format!("create main art/demo/task-1 data(demo): record {}", task(1)),
            format!("auto-merge 1 {commit} Some(Rebase)"),
            "state 1".to_owned(),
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
    assert!(second.published);
    assert_eq!(second.pull_request.as_ref().unwrap().created, Some(false));
    // The open pull requests of the branch are checked before the push;
    // --auto-merge authorizes the auto-merge that is on.
    assert_eq!(
        forge.calls,
        [
            "check".to_owned(),
            "check auto-merge".to_owned(),
            "list art/demo/task-1".to_owned(),
            "state 1".to_owned(),
            "find main art/demo/task-1".to_owned(),
            format!("auto-merge 1 {commit} Some(Rebase)"),
            "state 1".to_owned(),
        ]
    );

    // The same files again: the branch already holds them, so nothing is
    // pushed, and the pull request is reused as it is.
    let refs = repo.remote_refs();
    forge.calls.clear();
    let third = publish(&request, &mut forge).unwrap();
    assert!(!third.published);
    assert_eq!(third.commit.as_deref(), Some(commit.as_str()));
    assert_eq!(repo.remote_refs(), refs);
    assert_eq!(
        forge.calls,
        [
            "check".to_owned(),
            "check auto-merge".to_owned(),
            "find main art/demo/task-1".to_owned(),
            format!("auto-merge 1 {commit} Some(Rebase)"),
            "state 1".to_owned(),
        ]
    );

    // New records without --auto-merge: the pull request would merge them
    // on its own, so the branch is not updated.
    append(
        &repo.data,
        "demo",
        &id,
        &[message("later", 6, 3, 2).request(&id)],
    )
    .unwrap();
    forge.calls.clear();
    let refs = repo.remote_refs();
    let plain = repo.request(Unit::Task(task(1)), Via::Pr);
    let mut steps = Progress::default();
    let result = confirm_with_progress(&plain, &mut forge, &mut steps);
    assert_eq!(steps.code, Some("merge_authorization_required"));
    assert_eq!(steps.push, Step::NotStarted);
    assert!(
        matches!(&result, Err(PublishError { error: WriteError::Runtime(message), report: None })
            if message.contains("https://github.com/example/data/pull/1 (base main): auto_merge")),
        "{result:?}"
    );
    assert_eq!(repo.remote_refs(), refs);
    assert_eq!(forge.calls, ["check", "list art/demo/task-1", "state 1"]);
    // With auto-merge turned off on the forge, the same publication goes
    // through and leaves it off.
    forge.auto_merge = false;
    let fourth = publish(&plain, &mut forge).unwrap();
    assert!(fourth.published);
    assert_eq!(
        fourth.pull_request.as_ref().unwrap().auto_merge,
        Some(false)
    );
    assert!(
        !forge
            .calls
            .iter()
            .any(|call| call.starts_with("auto-merge"))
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

#[test]
fn a_local_draft_never_enters_the_publish_candidate() {
    let repo = Repo::new("publish-draft");
    let art = |args: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_art"))
            .current_dir(&repo.data)
            .env("ART_CONFIG", repo.dir.join("config.json"))
            .args(["--json", "--repo", "demo", "--data-repo"])
            .arg(&repo.data)
            .arg("run")
            .args(args)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        serde_json::from_slice::<serde_json::Value>(&result.stdout).unwrap()
    };
    let start = art(&["start", "--harness", "openai/codex/desktop"]);
    let id = start["run_id"].as_str().unwrap();
    let args = ["shelve", "--expect-run", id];
    let preview = art(&args);
    art(&[
        &args[..],
        &["--expect-selection", preview["selection"].as_str().unwrap()],
    ]
    .concat());
    let mut forge = FakeForge::default();
    let remote_before = repo.remote_refs();
    let error = validation(publish(
        &repo.request(Unit::Run(id.into()), Via::Push),
        &mut forge,
    ));
    assert_eq!(error, "run_is_draft");
    assert_eq!(repo.remote_refs(), remote_before);

    // Reproduce interruption after the task link and pointer were written,
    // before the private receipt was removed. The draft now matches the
    // very task we publish, so a plain task filter would select it.
    let receipt = repo.data.join(format!(".art/drafts/{id}.json"));
    let mut intent: serde_json::Value =
        serde_json::from_slice(&fs::read(&receipt).unwrap()).unwrap();
    let item = task(1);
    let resume = ["resume", "--run", id, "--task", &item];
    let next = art(&resume);
    intent["resume_task"] = next["resume_task"].clone();
    intent["selection"] = next["selection"].clone();
    art(&[
        &resume[..],
        &["--expect-selection", next["selection"].as_str().unwrap()],
    ]
    .concat());
    fs::write(&receipt, serde_json::to_vec(&intent).unwrap()).unwrap();
    let status = art(&["status"]);
    assert_eq!(status["pointer_state"], "draft_pending");
    assert_eq!(status["task_ids"][0], item);

    // Exercise the real publish path against a local bare remote.
    let public = repo.ended_run(1, &[1]);
    let report = publish(&repo.request(Unit::Task(task(1)), Via::Push), &mut forge).unwrap();
    assert_eq!(report.files.len(), 1);
    assert!(report.files[0].path.contains(&public));
    let tree = git(&repo.remote, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(tree.contains(&public));
    assert!(!tree.contains(id) && !tree.contains(".art/"), "{tree}");
    assert_eq!(art(&["drafts"])["drafts"][0]["run_id"], id);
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
        matches!(&result, Err(PublishError { error: WriteError::Runtime(message), report: None }) if message.contains("not logged in")),
        "{result:?}"
    );
    assert_eq!(repo.remote_refs(), refs);
    assert!(
        !git(&repo.data, &["worktree", "list"]).contains("art-publish"),
        "the temporary worktree is removed"
    );
}

/// Where only REST answers, a pull request is still opened and reused, the
/// merge queue is reported as unknown rather than `false`, and auto-merge
/// and new records on the branch of an open pull request stop before
/// anything is pushed.
#[test]
fn a_rest_only_forge_opens_pull_requests_and_refuses_auto_merge_before_the_push() {
    let repo = Repo::new("publish-rest-only");
    let id = repo.ended_run(1, &[1]);
    repo.ended_run(2, &[2]);
    let mut forge = FakeForge {
        rest_only: true,
        ..FakeForge::default()
    };

    let first = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    assert!(first.published);
    let pr = first.pull_request.as_ref().unwrap();
    assert_eq!(
        (pr.number, pr.url.as_str(), pr.created),
        (1, "https://github.com/example/data/pull/1", Some(true))
    );
    assert_eq!((pr.auto_merge, pr.in_merge_queue), (Some(false), None));
    assert_eq!(pr.merge_queue_unknown.as_deref(), Some("GraphQL is closed"));
    assert_eq!(
        forge.calls,
        [
            "check".to_owned(),
            "find main art/demo/task-1".to_owned(),
            format!("create main art/demo/task-1 data(demo): record {}", task(1)),
            "state 1".to_owned(),
        ]
    );

    // Published again: the open pull request is found and reused.
    forge.calls.clear();
    let again = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    assert!(!again.published);
    let pr = again.pull_request.as_ref().unwrap();
    assert_eq!((pr.number, pr.created), (1, Some(false)));
    assert_eq!(pr.in_merge_queue, None);

    // New records for the branch of that pull request: whether it is in
    // the merge queue cannot be read, so the branch is not updated.
    append(
        &repo.data,
        "demo",
        &id,
        &[message("late", 5, 3, 2).request(&id)],
    )
    .unwrap();
    let refs = repo.remote_refs();
    forge.calls.clear();
    let result = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge);
    assert!(
        matches!(&result, Err(PublishError { error: WriteError::Runtime(message), report: None })
            if message.contains("pull/1 (base main): in_merge_queue unknown (GraphQL is closed)")),
        "{result:?}"
    );
    assert_eq!(repo.remote_refs(), refs);
    assert_eq!(forge.calls, ["check", "list art/demo/task-1", "state 1"]);

    // Auto-merge needs GraphQL: nothing is pushed and no pull request is
    // looked up or opened.
    let refs = repo.remote_refs();
    forge.calls.clear();
    let request = Request {
        auto_merge: true,
        merge_method: Some(MergeMethod::Rebase),
        ..repo.request(Unit::Task(task(2)), Via::Pr)
    };
    let result = publish(&request, &mut forge);
    assert!(
        matches!(&result, Err(PublishError { error: WriteError::Runtime(message), report: None }) if message.contains("GraphQL is closed")),
        "{result:?}"
    );
    assert_eq!(repo.remote_refs(), refs);
    assert_eq!(forge.calls, ["check", "check auto-merge"]);
}

/// A push to the branch of the unit changes every open pull request from
/// it, whatever its base: one into another base that will merge on its own
/// stops the update, and the pull request lookup for the report still
/// names the one into the baseline.
#[test]
fn every_open_pull_request_of_the_branch_is_checked_before_an_update() {
    let repo = Repo::new("publish-other-base");
    let id = repo.ended_run(1, &[1]);
    let other = PullRequest {
        number: 2,
        url: "https://github.com/example/data/pull/2".to_owned(),
        head_sha: None,
    };
    let mut forge = FakeForge::default();
    publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    forge.other_bases.push(OtherBase {
        base: "release",
        pr: other,
        auto_merge: true,
        in_merge_queue: false,
    });

    append(
        &repo.data,
        "demo",
        &id,
        &[message("late", 5, 3, 2).request(&id)],
    )
    .unwrap();
    let refs = repo.remote_refs();
    forge.calls.clear();
    let mut steps = Progress::default();
    let result = confirm_with_progress(
        &repo.request(Unit::Task(task(1)), Via::Pr),
        &mut forge,
        &mut steps,
    );
    assert_eq!(steps.code, Some("other_base_merge_pending"));
    assert!(
        matches!(&result, Err(PublishError { error: WriteError::Runtime(message), report: None })
            if message.contains("pull/2 (base release): auto_merge") && !message.contains("pull/1")),
        "{result:?}"
    );
    assert_eq!(repo.remote_refs(), refs);
    assert_eq!(
        forge.calls,
        ["check", "list art/demo/task-1", "state 1", "state 2"]
    );

    // `--auto-merge` covers only the pull request into the baseline: one
    // into another base that has auto-merge on or is in the merge queue
    // still stops the update.
    let request = Request {
        auto_merge: true,
        merge_method: Some(MergeMethod::Rebase),
        ..repo.request(Unit::Task(task(1)), Via::Pr)
    };
    forge.auto_merge = true;
    for queued in [false, true] {
        forge.other_bases[0].in_merge_queue = queued;
        forge.calls.clear();
        let mut steps = Progress::default();
        let result = confirm_with_progress(&request, &mut forge, &mut steps);
        assert_eq!(steps.code, Some("other_base_merge_pending"));
        assert_eq!(steps.local_commit, Step::NotStarted);
        assert_eq!(steps.push, Step::NotStarted);
        let reason = if queued {
            "pull/2 (base release): in_merge_queue"
        } else {
            "pull/2 (base release): auto_merge"
        };
        assert!(
            matches!(&result, Err(PublishError { error: WriteError::Runtime(message), report: None })
                if message.contains(reason) && !message.contains("pull/1")),
            "{result:?}"
        );
        assert_eq!(repo.remote_refs(), refs);
        assert_eq!(
            forge.calls,
            [
                "check",
                "check auto-merge",
                "list art/demo/task-1",
                "state 1",
                "state 2"
            ]
        );
    }

    // Once the other one will not merge on its own, the update goes
    // through: with `--auto-merge` the pull request into the baseline may
    // have auto-merge on, and keeps it.
    forge.other_bases[0].auto_merge = false;
    forge.other_bases[0].in_merge_queue = false;
    let report = publish(&request, &mut forge).unwrap();
    assert!(report.published);
    assert_ne!(repo.remote_refs(), refs);
    let pr = report.pull_request.unwrap();
    assert_eq!((pr.number, pr.auto_merge), (1, Some(true)));
}

/// Both copies pass validation separately. The remote baseline already owns
/// the same request in a different Run when we review the publication.
#[test]
fn pr_retry_validates_ownership_even_when_a_collaborator_pushed_the_same_file() {
    let repo = Repo::new("publish-retry-owner");
    let other = repo.collaborator();
    for (root, n) in [(&repo.data, 1), (&other, 2)] {
        let id = run(n);
        append(
            root,
            "demo",
            &id,
            &[
                started(&id),
                linked(&id, &task(n.into())),
                message("shared", 5, 3, 2).request(&id),
                ended(&id),
            ],
        )
        .unwrap();
        assert!(validate_data_repo(root).unwrap().errors.is_empty());
    }
    git(&other, &["add", "--", "data/v1/repos"]);
    git(&other, &["commit", "-m", "record the other Run"]);
    git(&other, &["push", "origin", "HEAD:refs/heads/main"]);

    let request = Request {
        auto_merge: true,
        merge_method: Some(MergeMethod::Rebase),
        ..repo.request(Unit::Task(task(1)), Via::Pr)
    };
    let preview = Request {
        dry_run: true,
        ..request.clone()
    };
    let mut forge = FakeForge::default();
    let review = publish(&preview, &mut forge).unwrap();
    let send =
        |forge: &mut FakeForge| publish_scoped(&request, forge, None, Some(&review.selection));
    let error = validation(send(&mut forge));
    assert!(error.contains("record_owned_by_other_run"), "{error}");

    // A collaborator copies the selected file onto the very same baseline.
    let path = &review.files[0].git_path;
    fs::copy(repo.data.join(path), other.join(path)).unwrap();
    git(&other, &["add", "--", path]);
    git(&other, &["commit", "-m", "copy the selected Run"]);
    git(
        &other,
        &["push", "origin", "HEAD:refs/heads/art/demo/task-1"],
    );
    let refs = repo.remote_refs();
    let before = repo.local_state();
    forge.calls.clear();
    let error = validation(send(&mut forge));
    assert!(error.contains("record_owned_by_other_run"), "{error}");
    assert!(forge.calls.is_empty());
    assert_eq!(repo.remote_refs(), refs);
    assert_eq!(repo.local_state(), before);
}

#[test]
fn pr_retry_compares_the_tree_even_when_the_blob_is_identical() {
    let repo = Repo::new("publish-retry-tree");
    let id = repo.ended_run(1, &[1]);
    let request = repo.request(Unit::Task(task(1)), Via::Pr);
    let preview = Request {
        dry_run: true,
        ..request.clone()
    };
    let mut forge = FakeForge::default();
    let review = publish(&preview, &mut forge).unwrap();
    let send =
        |forge: &mut FakeForge| publish_scoped(&request, forge, None, Some(&review.selection));
    let other = repo.collaborator();
    let path = rel(&repo, &run_file(&repo.data, "demo", &id));
    fs::create_dir_all(other.join(&path).parent().unwrap()).unwrap();
    fs::copy(repo.data.join(&path), other.join(&path)).unwrap();
    git(&other, &["add", "--", &path]);
    let push = || {
        git(&other, &["commit", "-m", "collaborator"]);
        git(
            &other,
            &["push", "origin", "HEAD:refs/heads/art/demo/task-1"],
        );
    };
    push();
    // An independent commit of precisely the reviewed tree is reusable.
    let refs = repo.remote_refs();
    let report = send(&mut forge).unwrap();
    assert!(!report.published);
    assert_eq!(
        report.commit.unwrap(),
        git(&other, &["rev-parse", "HEAD"]).trim()
    );
    assert_eq!(report.pull_request.unwrap().created, Some(true));
    assert_eq!(repo.remote_refs(), refs);

    // Only the mode or type changes. No symlink support is required on disk.
    let oid = git(&other, &["rev-parse", &format!("HEAD:{path}")]);
    for (mode, expected) in [
        ("100755", "unit_branch_tree_mismatch"),
        // The earlier blob check already rejects non-regular entries.
        ("120000", "不是普通文件"),
    ] {
        git(
            &other,
            &[
                "update-index",
                "--cacheinfo",
                &format!("{mode},{},{path}", oid.trim()),
            ],
        );
        push();
        let refs = repo.remote_refs();
        forge.calls.clear();
        let error = validation(send(&mut forge));
        assert!(error.contains(expected), "{error}");
        assert!(forge.calls.is_empty());
        assert_eq!(repo.remote_refs(), refs);
    }
}

#[test]
fn pr_retry_checks_paths_outside_the_selection_and_the_branch_diff() {
    let repo = Repo::new("publish-retry-path");
    repo.ended_run(1, &[1]);
    let request = repo.request(Unit::Task(task(1)), Via::Pr);
    let mut forge = FakeForge::default();
    publish(&request, &mut forge).unwrap();

    // The unit branch still has the selected Run, but lacks a new base file.
    fs::write(repo.data.join("README"), "new baseline").unwrap();
    git(&repo.data, &["add", "README"]);
    git(&repo.data, &["commit", "-m", "add unrelated file"]);
    git(&repo.data, &["push", "origin", "main"]);
    let refs = repo.remote_refs();
    forge.calls.clear();
    let mut steps = Progress::default();
    let error = validation(confirm_with_progress(&request, &mut forge, &mut steps));
    assert!(error.contains("unit_branch_tree_mismatch"), "{error}");
    assert_eq!(steps.code, Some("unit_branch_tree_mismatch"));
    assert_eq!(steps.local_commit, Step::NotStarted);
    assert_eq!(steps.push, Step::NotStarted);
    assert!(forge.calls.is_empty());
    assert_eq!(repo.remote_refs(), refs);
}

#[test]
fn pr_retry_rechecks_the_validated_head_after_forge_preflight() {
    let repo = Repo::new("publish-retry-race");
    repo.ended_run(1, &[1]);
    let request = repo.request(Unit::Task(task(1)), Via::Pr);
    publish(&request, &mut FakeForge::default()).unwrap();
    let remote = repo.remote.clone();
    let mut forge = FakeForge {
        on_check: Some(Box::new(move || {
            git(&remote, &["branch", "-f", "art/demo/task-1", "main"]);
        })),
        ..FakeForge::default()
    };
    let mut steps = Progress::default();
    let error = validation(confirm_with_progress(&request, &mut forge, &mut steps));
    assert!(error.contains("publication_scope_changed"), "{error}");
    assert_eq!(steps.code, Some("publication_scope_changed"));
    assert_eq!(steps.push, Step::NotStarted);
    assert_eq!(forge.calls, ["check read"]);
}

/// A retry that pushes nothing only reads back the pull request of the
/// branch: it needs no push access. Turning auto-merge on, and a push of new
/// records, still do.
#[test]
fn a_retry_that_pushes_nothing_needs_no_push_access() {
    let repo = Repo::new("publish-read-only");
    let id = repo.ended_run(1, &[1]);
    let mut forge = FakeForge::default();
    publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    forge.read_only = true;

    forge.calls.clear();
    let again = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    assert!(!again.published);
    assert_eq!(again.pull_request.unwrap().number, 1);
    assert_eq!(
        forge.calls,
        ["check read", "find main art/demo/task-1", "state 1"]
    );

    let refused = |forge: &mut FakeForge, request: &Request<'_>| {
        forge.calls.clear();
        let refs = repo.remote_refs();
        let result = publish(request, forge);
        assert!(
            matches!(&result, Err(PublishError { error: WriteError::Runtime(message), report: None })
                if message.contains("cannot push")),
            "{result:?}"
        );
        assert_eq!(repo.remote_refs(), refs);
        assert_eq!(forge.calls, ["check"]);
    };
    let auto = Request {
        auto_merge: true,
        merge_method: Some(MergeMethod::Rebase),
        ..repo.request(Unit::Task(task(1)), Via::Pr)
    };
    refused(&mut forge, &auto);
    append(
        &repo.data,
        "demo",
        &id,
        &[message("late", 5, 3, 2).request(&id)],
    )
    .unwrap();
    refused(&mut forge, &repo.request(Unit::Task(task(1)), Via::Pr));
}

/// The pull request found by its branch must show the commit pushed: one
/// that shows another head fails after the push, with auto-merge left off,
/// and publishing again checks it once more without pushing again.
#[test]
fn a_reused_pull_request_must_show_the_pushed_commit() {
    let repo = Repo::new("publish-stale-head");
    let id = repo.ended_run(1, &[1]);
    let mut forge = FakeForge::default();
    publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    append(
        &repo.data,
        "demo",
        &id,
        &[message("late", 5, 3, 2).request(&id)],
    )
    .unwrap();
    forge.stale_head = Some("0".repeat(64));
    forge.calls.clear();
    let request = Request {
        auto_merge: true,
        merge_method: Some(MergeMethod::Rebase),
        ..repo.request(Unit::Task(task(1)), Via::Pr)
    };
    let (error, report) = failed_after_push(publish(&request, &mut forge));
    let commit = git(&repo.remote, &["rev-parse", "art/demo/task-1"]);
    assert!(error.contains(&"0".repeat(64)), "{error}");
    assert!(report.published);
    assert_eq!(report.commit.as_deref(), Some(commit.trim()));
    let pr = report.pull_request.unwrap();
    assert_eq!(
        (pr.number, pr.created, pr.auto_merge),
        (1, Some(false), None)
    );
    assert!(
        !forge
            .calls
            .iter()
            .any(|call| call.starts_with("auto-merge"))
    );

    forge.stale_head = None;
    let again = publish(&request, &mut forge).unwrap();
    assert!(!again.published);
    assert_eq!(again.pull_request.unwrap().auto_merge, Some(true));
}

/// `--via pr` asks the forge about the repository of the fetch URL, so Git
/// must push there and nowhere else: a push URL of another repository stops
/// the publication before anything is fetched or pushed.
#[test]
fn a_push_url_of_another_repository_stops_a_pull_request() {
    let repo = Repo::new("publish-push-url");
    repo.ended_run(1, &[1]);
    let other = repo.dir.join("other.git");
    git(
        &repo.dir,
        &[
            "init",
            "--quiet",
            "--bare",
            "-b",
            "main",
            other.to_str().unwrap(),
        ],
    );
    let refs = repo.remote_refs();
    let remote = repo.remote.to_str().unwrap();
    let set_push_urls = |urls: &[&str]| {
        // Exit code 5: there was none to unset.
        Command::new("git")
            .current_dir(&repo.data)
            .args(["config", "--unset-all", "remote.origin.pushurl"])
            .output()
            .unwrap();
        for url in urls {
            git(
                &repo.data,
                &["config", "--add", "remote.origin.pushurl", url],
            );
        }
    };
    for push_urls in [
        vec![other.to_str().unwrap()],
        // Every push URL counts.
        vec![remote, other.to_str().unwrap()],
    ] {
        set_push_urls(&push_urls);
        let mut forge = FakeForge::default();
        let result = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge);
        assert!(
            matches!(&result, Err(PublishError { error: WriteError::Runtime(message), report: None })
                if message.contains("other.git")),
            "{result:?}"
        );
        assert!(forge.calls.is_empty(), "{:?}", forge.calls);
        assert_eq!(repo.remote_refs(), refs);
        assert_eq!(
            git(&other, &["for-each-ref", "--format=%(refname)"]),
            "",
            "nothing reaches the other repository"
        );
    }
    // A push URL that names the same repository is fine.
    set_push_urls(&[remote]);
    let report = publish(
        &repo.request(Unit::Task(task(1)), Via::Pr),
        &mut FakeForge::default(),
    )
    .unwrap();
    assert!(report.published);
}

/// A publication that lands on the branch of the unit after another one
/// read its files is never replaced by the older files: the lease was
/// fixed before the read, so the older push fails, and publishing again
/// reads the newer files.
#[test]
fn a_concurrent_publication_is_never_replaced_by_older_files() {
    let repo = Repo::new("publish-race");
    let id = repo.ended_run(1, &[1]);
    let mut forge = FakeForge::default();
    publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();

    // A imports more and reads its files; before A pushes, B imports into
    // the same Run and publishes.
    append(
        &repo.data,
        "demo",
        &id,
        &[message("a-late", 5, 3, 2).request(&id)],
    )
    .unwrap();
    let data = repo.data.clone();
    let b_run = id.clone();
    let mut a_forge = FakeForge {
        on_check: Some(Box::new(move || {
            append(
                &data,
                "demo",
                &b_run,
                &[message("b-late", 6, 3, 2).request(&b_run)],
            )
            .unwrap();
            let b = Request {
                root: &data,
                dataset: "demo",
                unit: Unit::Task(task(1)),
                via: Via::Pr,
                auto_merge: false,
                merge_method: None,
                remote: "origin",
                base_branch: None,
                dry_run: false,
            };
            assert!(publish(&b, &mut FakeForge::default()).unwrap().published);
        })),
        ..FakeForge::default()
    };
    let result = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut a_forge);
    assert!(
        matches!(&result, Err(PublishError { error: WriteError::Runtime(message), report: None }) if message.contains("art/demo/task-1")),
        "{result:?}"
    );
    let path = rel(&repo, &run_file(&repo.data, "demo", &id));
    let local = fs::read(repo.data.join(&path)).unwrap();
    let branch = repo.remote_file("art/demo/task-1", &path).unwrap();
    assert_eq!(branch, local, "B's records are on the branch");

    // Publishing again reads B's records too: the branch already holds them.
    let again = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    assert!(!again.published);
    assert_eq!(
        again.commit.as_deref(),
        Some(git(&repo.remote, &["rev-parse", "art/demo/task-1"]).trim())
    );
}

/// Records that the branch of the unit holds and the data repository does
/// not, pushed from another clone, stop the publication instead of being
/// dropped from the branch.
#[test]
fn records_only_on_the_branch_of_the_unit_stop_the_publication() {
    let repo = Repo::new("publish-branch-ahead");
    let id = repo.ended_run(1, &[1]);
    let mut forge = FakeForge::default();
    publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    let path = rel(&repo, &run_file(&repo.data, "demo", &id));
    let published = fs::read(repo.data.join(&path)).unwrap();

    // Another clone appends a record to the Run on the branch.
    append(
        &repo.data,
        "demo",
        &id,
        &[message("elsewhere", 5, 3, 2).request(&id)],
    )
    .unwrap();
    let longer = fs::read(repo.data.join(&path)).unwrap();
    fs::write(repo.data.join(&path), &published).unwrap();
    let clone = repo.dir.join("clone");
    git(
        &repo.dir,
        &[
            "clone",
            "--quiet",
            "--branch",
            "art/demo/task-1",
            repo.remote.to_str().unwrap(),
            clone.to_str().unwrap(),
        ],
    );
    let commit_in_clone = |file: &str, bytes: &[u8]| {
        let dest = clone.join(file);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(dest, bytes).unwrap();
        git(&clone, &["add", "--", file]);
        git(
            &clone,
            &[
                "-c",
                "user.name=x",
                "-c",
                "user.email=x@example.com",
                "commit",
                "--quiet",
                "-m",
                "elsewhere",
            ],
        );
        git(&clone, &["push", "--quiet", "origin", "HEAD"]);
    };
    commit_in_clone(&path, &longer);
    let refs = repo.remote_refs();
    for unit in [Unit::Task(task(1)), Unit::Run(id.clone())] {
        let via_task = matches!(unit, Unit::Task(_));
        let result = publish(&repo.request(unit, Via::Pr), &mut FakeForge::default());
        if via_task {
            let error = validation(result);
            assert!(error.contains("(unit_branch_ahead)"), "{error}");
        } else {
            // The Run has a branch of its own, which holds nothing yet.
            assert!(result.unwrap().published);
        }
    }
    assert_eq!(
        repo.remote_file("art/demo/task-1", &path),
        Some(longer.clone())
    );

    // With those records in the data repository, the branch holds them all.
    fs::write(repo.data.join(&path), &longer).unwrap();
    let current = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    assert!(!current.published);
    assert!(refs.contains(current.commit.as_deref().unwrap()));

    // A Run file that only the branch holds stops it too.
    let other = run(9);
    commit_in_clone(
        &format!("data/v1/repos/demo/runs/2026-12/{other}.jsonl"),
        b"{}\n",
    );
    let error = validation(publish(
        &repo.request(Unit::Task(task(1)), Via::Pr),
        &mut forge,
    ));
    assert!(
        error.contains(&format!("{other}.jsonl")) && error.contains("(unit_branch_ahead)"),
        "{error}"
    );
}

/// The release that the baseline pins is compared before anything is
/// pushed, and a failure after the push still reports the result.
#[test]
fn the_pinned_release_is_checked_before_the_push() {
    let repo = Repo::new("publish-pin");
    let commit = "0fc14f4f08566b9cb2ec466fd1ae0a1020ec7a9541f0098b4c5b471e6783f98f";
    fs::write(
        repo.data.join("art-version.json"),
        format!(r#"{{"schema_version": 1, "version": "0.0.1", "commit": "{commit}"}}"#),
    )
    .unwrap();
    git(&repo.data, &["add", "art-version.json"]);
    git(&repo.data, &["commit", "--quiet", "-m", "pin"]);
    git(&repo.data, &["push", "--quiet", "origin", "main"]);
    let base = git(&repo.data, &["rev-parse", "HEAD"]).trim().to_owned();
    repo.ended_run(1, &[1]);
    repo.ended_run(2, &[2]);

    let local = |version: &str| LocalBuild {
        version: version.to_owned(),
        source: "git".to_owned(),
        commit: Some(commit.to_owned()),
        dirty: Some(false),
    };
    let seen = std::cell::RefCell::new(Vec::new());
    let notify = |check: &PinCheck| {
        let pushed = git(&repo.remote, &["branch", "--list", "art/demo/*"]);
        seen.borrow_mut()
            .push((check.status, pushed.trim().to_owned()));
    };

    // Opening the pull request fails after the push.
    let other = local("0.8.0");
    let mut forge = FakeForge {
        create_failure: Some(CreateFailure::Refused),
        ..FakeForge::default()
    };
    let watch = PinWatch {
        local: &other,
        notify: &notify,
    };
    let result = publish_watched(
        &repo.request(Unit::Task(task(1)), Via::Pr),
        &mut forge,
        Some(watch),
    );
    let (_, report) = failed_after_push(result);
    assert!(report.published);
    assert_eq!(seen.take(), [(PinStatus::Mismatched, String::new())]);
    let pin = report.art_pin.unwrap();
    assert_eq!(
        (pin.status, pin.reason.as_deref()),
        (PinStatus::Mismatched, Some("version"))
    );
    assert_eq!(pin.revision.as_deref(), Some(base.as_str()));

    // The pinned release is told to the watcher and left out of the report.
    let pinned = local("0.0.1");
    let watch = PinWatch {
        local: &pinned,
        notify: &notify,
    };
    let report = publish_watched(
        &repo.request(Unit::Task(task(2)), Via::Push),
        &mut FakeForge::default(),
        Some(watch),
    )
    .unwrap();
    assert!(report.published && report.art_pin.is_none());
    assert_eq!(seen.take().len(), 1);
}

/// A failure after the push keeps what was done: the branch, the commit
/// and, as far as known, the pull request.
#[test]
fn a_lookup_failure_distinguishes_a_real_push_from_branch_reuse() {
    let repo = Repo::new("publish-lookup-failure");
    repo.ended_run(1, &[1]);
    let mut forge = FakeForge {
        lookup_fails: true,
        ..Default::default()
    };
    let request = repo.request(Unit::Task(task(1)), Via::Pr);
    let mut steps = Progress::default();
    for pushed in [true, false] {
        let (_, report) =
            failed_after_push(confirm_with_progress(&request, &mut forge, &mut steps));
        assert_eq!(steps.code, Some("pr_lookup_failed"));
        assert_eq!(
            steps.push,
            if pushed {
                Step::Completed
            } else {
                Step::NotStarted
            }
        );
        assert_eq!(steps.pr_lookup, Step::Failed);
        assert_eq!(steps.pr_create, Step::NotStarted);
        assert_eq!(steps.auto_merge, Step::NotStarted);
        assert_eq!(report.published, pushed);
        assert!(report.pull_request_unknown);
        assert_eq!(
            report.commit.unwrap(),
            git(&repo.remote, &["rev-parse", "art/demo/task-1"]).trim()
        );
    }
}

#[test]
fn a_failure_after_the_push_reports_what_was_done() {
    let repo = Repo::new("publish-after-push");
    for n in 1..=4 {
        repo.ended_run(n as u8, &[n]);
    }

    // The forge refused to open the pull request: none is open.
    let mut forge = FakeForge {
        create_failure: Some(CreateFailure::Refused),
        ..FakeForge::default()
    };
    let (error, report) = failed_after_push(publish(
        &repo.request(Unit::Task(task(1)), Via::Pr),
        &mut forge,
    ));
    assert!(error.contains("the forge refused"), "{error}");
    let commit = git(&repo.remote, &["rev-parse", "art/demo/task-1"]);
    assert!(report.published);
    assert_eq!(report.commit.as_deref(), Some(commit.trim()));
    assert_eq!(report.branch.as_deref(), Some("art/demo/task-1"));
    assert!(report.pull_request.is_none() && !report.pull_request_unknown);
    // Publishing again opens it, without pushing again.
    let mut forge = FakeForge::default();
    let again = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    assert!(!again.published);
    assert_eq!(again.pull_request.unwrap().created, Some(true));

    // Neither the attempt nor the lookup after it answered: not known.
    let mut forge = FakeForge {
        create_failure: Some(CreateFailure::Refused),
        lookups_fail_after_create: true,
        ..FakeForge::default()
    };
    let (_, report) = failed_after_push(publish(
        &repo.request(Unit::Task(task(2)), Via::Pr),
        &mut forge,
    ));
    assert!(report.published && report.pull_request.is_none() && report.pull_request_unknown);

    // The answer was lost but the pull request was opened: found again.
    let mut forge = FakeForge {
        create_failure: Some(CreateFailure::Lost),
        ..FakeForge::default()
    };
    let report = publish(&repo.request(Unit::Task(task(3)), Via::Pr), &mut forge).unwrap();
    let pr = report.pull_request.unwrap();
    assert_eq!((pr.number, pr.created), (1, None));

    // Auto-merge could not be turned on: the pull request is reported.
    let mut forge = FakeForge {
        auto_merge_fails: true,
        ..FakeForge::default()
    };
    let request = Request {
        auto_merge: true,
        ..repo.request(Unit::Task(task(4)), Via::Pr)
    };
    let (error, report) = failed_after_push(publish(&request, &mut forge));
    assert!(error.contains("--merge-method"), "{error}");
    let pr = report.pull_request.unwrap();
    assert_eq!((pr.created, pr.auto_merge), (Some(true), None));
}

/// A section that links to an archive in the data repository publishes at
/// the path that Git tracks, and only where the baseline has the same link.
#[cfg(unix)]
#[test]
fn archived_sections_publish_at_their_tracked_paths() {
    use std::os::unix::fs::symlink;

    let repo = Repo::new("publish-archive");
    fs::create_dir_all(repo.data.join("archive/runs")).unwrap();
    fs::write(repo.data.join("archive/runs/.keep"), "").unwrap();
    fs::create_dir_all(repo.data.join("data/v1/repos/demo")).unwrap();
    symlink(
        "../../../../archive/runs",
        repo.data.join("data/v1/repos/demo/runs"),
    )
    .unwrap();
    git(&repo.data, &["add", "-A"]);
    git(&repo.data, &["commit", "--quiet", "-m", "archive runs"]);
    git(&repo.data, &["push", "--quiet", "origin", "main"]);

    let id = repo.ended_run(1, &[1]);
    let tracked = format!("archive/runs/2026-12/{id}.jsonl");
    for via in [Via::Pr, Via::Push] {
        let report = publish(
            &repo.request(Unit::Task(task(1)), via),
            &mut FakeForge::default(),
        )
        .unwrap();
        assert_eq!(report.files.len(), 1);
        let file = &report.files[0];
        assert_eq!(
            file.path,
            format!("data/v1/repos/demo/runs/2026-12/{id}.jsonl")
        );
        assert_eq!(file.git_path, tracked);
        assert_eq!(file.status, FileStatus::Added);
        assert!(report.published);
    }
    assert_eq!(
        repo.remote_file("main", &tracked),
        Some(fs::read(repo.data.join(&tracked)).unwrap())
    );
    let again = publish(
        &repo.request(Unit::Task(task(1)), Via::Push),
        &mut FakeForge::default(),
    )
    .unwrap();
    assert_eq!(again.files[0].status, FileStatus::Unchanged);
    append(
        &repo.data,
        "demo",
        &id,
        &[message("late", 5, 3, 2).request(&id)],
    )
    .unwrap();
    let appended = publish(
        &repo.request(Unit::Run(id.clone()), Via::Push),
        &mut FakeForge::default(),
    )
    .unwrap();
    assert_eq!(appended.files[0].status, FileStatus::Appended);

    // A link that the baseline does not hold: the commit would not reach
    // the file through the data root.
    fs::create_dir_all(repo.data.join("archive/tasks")).unwrap();
    symlink(
        "../../../../archive/tasks",
        repo.data.join("data/v1/repos/demo/tasks"),
    )
    .unwrap();
    repo.task_record(1);
    let error = validation(publish(
        &repo.request(Unit::Task(task(1)), Via::Push),
        &mut FakeForge::default(),
    ));
    assert!(error.contains("(layout_differs)"), "{error}");
}

/// A shared Run that reached the baseline through another work item, with
/// more records than the branch of a work item still waiting for its pull
/// request holds, makes that work item's commit again on the baseline:
/// reusing the branch would keep the older Run, which conflicts with the
/// baseline however often the work item is published.
#[test]
fn a_branch_behind_a_shared_run_is_made_again_on_the_baseline() {
    let repo = Repo::new("publish-rebuild");
    let shared = repo.ended_run(1, &[1, 2]);
    let only = repo.ended_run(2, &[1]);
    append(
        &repo.data,
        "demo",
        &shared,
        &[message("first", 5, 3, 2).request(&shared)],
    )
    .unwrap();
    let mut forge = FakeForge::default();
    publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    append(
        &repo.data,
        "demo",
        &shared,
        &[message("second", 6, 3, 2).request(&shared)],
    )
    .unwrap();
    publish(&repo.request(Unit::Task(task(2)), Via::Push), &mut forge).unwrap();

    let report = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    let path = |id: &str| rel(&repo, &run_file(&repo.data, "demo", id));
    assert_eq!(
        files(&report),
        [
            (path(&shared), FileKind::Run, FileStatus::Unchanged),
            (path(&only), FileKind::Run, FileStatus::Added),
        ]
    );
    assert!(report.published);
    assert_eq!(
        git(&repo.remote, &["rev-parse", "art/demo/task-1^"]),
        git(&repo.remote, &["rev-parse", "main"])
    );
    assert_eq!(
        repo.remote_file("art/demo/task-1", &path(&shared)),
        repo.remote_file("main", &path(&shared))
    );
    assert_eq!(
        repo.remote_file("art/demo/task-1", &path(&only)),
        Some(fs::read(repo.data.join(path(&only))).unwrap())
    );

    // Now the branch holds exactly that commit: nothing to push.
    let again = publish(&repo.request(Unit::Task(task(1)), Via::Pr), &mut forge).unwrap();
    assert!(!again.published);
    assert_eq!(again.commit, report.commit);
}
