//! Publishing the records of a work item or of a Run to the remote of the
//! data repository (`art publish`).
//!
//! The working tree of the data repository is shared: several agents may
//! write to it at once, and it holds records that are not published yet.
//! Publishing never changes its branch, index or files. The remote heads it
//! builds on are fixed first, the selected files are read once after that,
//! and the files that differ from the baseline branch are copied into a
//! temporary worktree of that branch, where the full validation and the
//! baseline check (`art validate --base`) run before anything leaves the
//! machine. A change that rewrites a published record is refused, and so is
//! one that would drop records the branch of the unit already holds.
//!
//! `git` pushes and [`Forge`] opens the pull request and turns on its
//! auto-merge; [`GhCli`] calls `gh`. Both use the credentials the user
//! already has: ART reads no token. [`GhCli`] finds and opens pull requests
//! through the REST API (`gh api`), so it works where only REST is open;
//! only auto-merge and the merge queue need GraphQL, which GitHub alone
//! offers them through.

mod members;
pub use members::MemberScope;

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::baseline::{GitObjects, check_against_base, extends, git, git_text, records};
use crate::layout::{ReadLayout, is_pr_source, report_sources, repos_dir};
use crate::pin::{self, LocalBuild, PinCheck};
use crate::run_id::validate_run_id;
use crate::validate::validate_data_repo;
use crate::work_item::{Datasets, parse_work_item, work_item_violation};
use crate::write::WriteError;

/// What `art publish` publishes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unit {
    /// Every Run file that links the work item, including Runs that link
    /// other work items too, with the PR and task records of the work item.
    Task(String),
    /// One Run file.
    Run(String),
}

/// How the commit reaches the remote.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Via {
    /// Push a branch of the unit and open a pull request.
    Pr,
    /// Push to the baseline branch.
    Push,
}

/// How an auto-merged pull request is merged where no merge queue decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMethod {
    Merge,
    Rebase,
    Squash,
}

/// One publication.
#[derive(Clone)]
pub struct Request<'a> {
    /// The data root, the directory that holds `data/v1`.
    pub root: &'a Path,
    /// The dataset key, as `repo_key` resolved it.
    pub dataset: &'a str,
    pub unit: Unit,
    pub via: Via,
    /// Turn on auto-merge for the pull request (`Via::Pr` only). Without it
    /// the auto-merge of a reused pull request stays as it is.
    pub auto_merge: bool,
    pub merge_method: Option<MergeMethod>,
    pub remote: &'a str,
    /// The baseline branch; the default branch of the remote when `None`.
    pub base_branch: Option<&'a str>,
    /// List what would be published without any Git write.
    pub dry_run: bool,
}

/// A pull request on the forge.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequest {
    pub number: u64,
    pub url: String,
    /// The commit at its head when the forge was asked, if it said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head_sha: Option<String>,
}

/// Whether a pull request will merge without anyone acting on it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MergeState {
    /// Auto-merge is on.
    pub auto_merge: bool,
    /// The pull request is in the merge queue; `None` when the forge could
    /// not tell, which is never the same as `false`.
    pub in_merge_queue: Option<bool>,
    /// Why `in_merge_queue` is not known.
    pub merge_queue_unknown: Option<String>,
}

/// Opens pull requests and turns on their auto-merge, with the login the
/// user already has.
pub trait Forge {
    /// Fails when the forge of `remote_url` cannot be used and, with
    /// `write`, when it says that the login cannot push to the repository.
    fn check(&mut self, remote_url: &str, write: bool) -> Result<(), String>;
    /// Fails when auto-merge cannot be turned on through the forge of
    /// `remote_url`. Called before anything is pushed, only when auto-merge
    /// is asked for.
    fn check_auto_merge(&mut self, remote_url: &str) -> Result<(), String>;
    /// Every open pull request from branch `head` of the repository itself,
    /// into any base, each with the name of its base branch: not one from a
    /// branch of the same name in another repository. Fails when it cannot
    /// list them all, as for a fork, whose branches can have pull requests
    /// in other repositories of its network.
    fn list_open_from(
        &mut self,
        remote_url: &str,
        head: &str,
    ) -> Result<Vec<(String, PullRequest)>, String>;
    /// The open pull request from branch `head` of the repository itself
    /// into `base` of it, if any. Just after a push of `head_oid`, the forge
    /// may wait briefly for the pull request to show that head.
    fn find_open(
        &mut self,
        remote_url: &str,
        base: &str,
        head: &str,
        head_oid: Option<&str>,
    ) -> Result<Option<PullRequest>, String>;
    /// Open a pull request from branch `head` into `base`.
    fn create(
        &mut self,
        remote_url: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<PullRequest, String>;
    /// Turn on auto-merge for `pr`, provided its head is still `head_oid`.
    fn enable_auto_merge(
        &mut self,
        remote_url: &str,
        pr: &PullRequest,
        head_oid: &str,
        method: Option<MergeMethod>,
    ) -> Result<(), String>;
    /// The merge state of `pr` as the forge reports it now.
    fn merge_state(&mut self, remote_url: &str, pr: &PullRequest) -> Result<MergeState, String>;
}

/// The kind of a published file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Run,
    Pr,
    Task,
    Links,
}

/// How a file differs from the baseline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    /// The baseline does not hold it.
    Added,
    /// A Run file that adds records to those the baseline holds.
    Appended,
    /// A PR or task record that `sync` rewrote in place.
    Updated,
    /// Equal to the baseline, line ends aside; not published again.
    Unchanged,
}

#[derive(Clone, Debug, Serialize)]
pub struct PublishedFile {
    /// The path relative to the data root, with `/` between its parts.
    pub path: String,
    /// The path that Git tracks, relative to the top of the repository. It
    /// differs from `path` where a section links to an archive.
    pub git_path: String,
    pub kind: FileKind,
    pub status: FileStatus,
}

#[derive(Clone, Debug, Serialize)]
pub struct PullRequestReport {
    pub number: u64,
    pub url: String,
    /// `true` when this publication opened it, `false` when it reused an
    /// open one, `null` when it was found open after a failed attempt to
    /// open it.
    pub created: Option<bool>,
    /// Whether auto-merge is on, as the forge reports it after this
    /// publication; `null` when that is not known.
    pub auto_merge: Option<bool>,
    /// Whether it is in the merge queue; `null` when that is not known.
    pub in_merge_queue: Option<bool>,
    /// Why the forge could not tell whether it is in the merge queue, when
    /// it read the rest of the merge state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub merge_queue_unknown: Option<String>,
}

/// What a publication did, or would do in a dry run.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    /// Pass this reviewed dry-run value to [`publish_scoped`] for any change.
    pub selection: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub member_scope: Option<MemberScope>,
    pub dataset: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    pub via: Via,
    pub dry_run: bool,
    pub remote: String,
    pub base_branch: String,
    /// The baseline commit the files were compared with.
    pub base: String,
    /// In a dry run: whether `base` is still what the remote branch names.
    /// A dry run compares with the remote-tracking branch and fetches
    /// nothing.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_current: Option<bool>,
    pub files: Vec<PublishedFile>,
    /// Whether a commit was pushed.
    pub published: bool,
    /// The branch of the unit (`Via::Pr`), or the baseline branch pushed to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    /// The commit pushed, or the head of the branch of the unit when it
    /// already held these files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<PullRequestReport>,
    /// A lookup or an attempt to open the pull request failed, so whether
    /// the branch has an open pull request is not known.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub pull_request_unknown: bool,
    /// The build compared with the release pinned at `base`, when the user
    /// should see the result ([`PinWatch`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub art_pin: Option<PinCheck>,
}

/// Compares a build with the release that the baseline pins, once the
/// baseline is fixed and before anything is pushed. It only reports.
pub struct PinWatch<'a> {
    pub local: &'a LocalBuild,
    /// Called with every result, before the publication writes anything.
    pub notify: &'a dyn Fn(&PinCheck),
}

impl Report {
    /// Whether any file differs from the baseline.
    pub fn has_changes(&self) -> bool {
        self.files
            .iter()
            .any(|file| file.status != FileStatus::Unchanged)
    }
}

/// A failed publication, with what it had done before it failed: after a
/// push, the branch, the commit and the pull request as far as known.
#[derive(Debug)]
pub struct PublishError {
    pub error: WriteError,
    pub report: Option<Box<Report>>,
}

impl From<WriteError> for PublishError {
    fn from(error: WriteError) -> Self {
        Self {
            error,
            report: None,
        }
    }
}

impl PublishError {
    fn after(error: WriteError, report: &Report) -> Self {
        Self {
            error,
            report: Some(Box::new(report.clone())),
        }
    }
}

/// A file of the unit, read once.
struct Selected {
    /// Relative to the data root, through the layout's own entries.
    rel: String,
    /// Relative to the top of the Git repository, as Git tracks it.
    git_path: String,
    kind: FileKind,
    bytes: Vec<u8>,
}

/// The Git repository that holds the data root.
struct Repo {
    top: PathBuf,
    objects: GitObjects,
    /// The data root relative to `top`, ending in `/` unless empty.
    prefix: String,
}

/// Preview a publication or check an unchanged unit. To send a changed
/// candidate, confirm the preview with [`publish_scoped`].
/// Validation errors are rule violations of the records
/// or of the request; runtime errors come from Git, the forge or the disk.
/// An error after the push carries the report of what was done.
pub fn publish(request: &Request<'_>, forge: &mut dyn Forge) -> Result<Report, PublishError> {
    publish_watched(request, forge, None)
}

/// [`publish`], comparing the build in `watch` with the release that the
/// baseline pins before anything is pushed.
pub fn publish_watched(
    request: &Request<'_>,
    forge: &mut dyn Forge,
    watch: Option<PinWatch<'_>>,
) -> Result<Report, PublishError> {
    publish_scoped(request, forge, watch, None)
}

/// Confirm the whole-file scope returned by a dry run. Every changed unit
/// requires the reviewed selection before a push or a forge operation.
pub fn publish_scoped(
    request: &Request<'_>,
    forge: &mut dyn Forge,
    watch: Option<PinWatch<'_>>,
    expect_scope: Option<&str>,
) -> Result<Report, PublishError> {
    publish_with_progress(
        request,
        forge,
        watch,
        expect_scope,
        &mut Progress::default(),
    )
}

/// State of one publication step in this invocation. A failed transport
/// cannot establish whether a remote mutation took effect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    #[default]
    NotStarted,
    Completed,
    Failed,
    Unknown,
}

/// Progress at the point where publication stopped. Keep this separate
/// from Report.published, whose bool cannot represent a lost push reply.
#[derive(Debug, Default, Serialize)]
pub struct Progress {
    pub fetch_base: Step,
    pub fetch_branch: Step,
    pub local_commit: Step,
    pub push: Step,
    pub pr_lookup: Step,
    pub pr_create: Step,
    pub auto_merge: Step,
    pub merge_state: Step,
    /// Stable reason for a failure at a specific publication boundary.
    #[serde(skip)]
    pub code: Option<&'static str>,
    /// Target to check when the push outcome is unknown.
    #[serde(skip)]
    pub attempted_push: Option<(String, String)>,
}

impl Progress {
    fn failure<E>(&mut self, code: &'static str, error: E) -> E {
        self.code = Some(code);
        error
    }
}

/// Like [`publish_scoped`], also tracking the attempted steps. The original
/// report and error types remain usable by existing library clients.
///
/// # Errors
/// Returns the same failures as [`publish_scoped`]. On failure, inspect
/// `progress` before repeating any write, including a push with no receipt.
pub fn publish_with_progress(
    request: &Request<'_>,
    forge: &mut dyn Forge,
    watch: Option<PinWatch<'_>>,
    expect_scope: Option<&str>,
    progress: &mut Progress,
) -> Result<Report, PublishError> {
    *progress = Progress::default();
    let runtime = WriteError::Runtime;
    if request.auto_merge && request.via != Via::Pr {
        return Err(progress.failure(
            "invalid_publish_options",
            WriteError::Validation("--auto-merge 只用于 --via pr".to_owned()).into(),
        ));
    }
    if request.merge_method.is_some() && !request.auto_merge {
        return Err(
            WriteError::Validation("--merge-method 只与 --auto-merge 一起使用".to_owned()).into(),
        );
    }
    check_name(request.remote, "远端")?;
    if let Some(branch) = request.base_branch {
        check_name(branch, "基线分支")?;
    }
    match &request.unit {
        Unit::Task(task) => {
            parse_work_item(task)
                .map_err(|e| progress.failure("invalid_work_item", WriteError::Validation(e)))?;
            let datasets = Datasets::load(request.root).map_err(WriteError::Validation)?;
            if let Some(violation) = work_item_violation(datasets.as_ref(), request.dataset, task) {
                return Err(WriteError::Validation(violation.to_string()).into());
            }
        }
        Unit::Run(run) => validate_run_id(run)
            .map_err(|e| progress.failure("invalid_run_id", WriteError::Validation(e)))?,
    }

    let repo = open_repo(request)?;
    let top = &repo.top;
    let destination = Destination::read(top, request, progress)?;
    let remote_url = &destination.fetch;
    let base_branch = match request.base_branch {
        Some(branch) => branch.to_owned(),
        None => default_branch(top, request.remote)
            .map_err(|e| progress.failure("base_lookup_failed", e))?,
    };
    let branch = match request.via {
        Via::Pr => {
            let name = unit_branch(request.dataset, &request.unit);
            git(top, &["check-ref-format", &format!("refs/heads/{name}")]).map_err(|_| {
                WriteError::Validation(format!("分支名 `{name}` 不是合法的 Git 分支名"))
            })?;
            name
        }
        Via::Push => base_branch.clone(),
    };

    // Fix the remote heads before reading any file: a publication that
    // lands after them makes the push below fail, instead of being
    // replaced by files read before it.
    let tracking = |name: &str| format!("refs/remotes/{}/{name}", request.remote);
    let (base, base_current) = if request.dry_run {
        // A dry run writes nothing, not even a remote-tracking branch.
        let local = repo
            .objects
            .commit(top, &tracking(&base_branch))
            .ok_or_else(|| {
                runtime(format!(
                    "本地没有 {}/{base_branch}：先 `git fetch {}`，或去掉 --dry-run",
                    request.remote, request.remote
                ))
            })?;
        let remote = remote_branch(top, request.remote, &base_branch)
            .map_err(|e| progress.failure("preview_remote_read_failed", e))?;
        let current = remote.as_deref() == Some(local.as_str());
        (local, Some(current))
    } else {
        let base = fetch(
            top,
            request.remote,
            &base_branch,
            &tracking(&base_branch),
            &mut progress.fetch_base,
        )
        .map_err(|e| progress.failure("fetch_failed", e))?;
        (base, None)
    };
    let unit_head = if request.via == Via::Pr {
        let lookup_code = if request.dry_run {
            "preview_remote_read_failed"
        } else {
            "branch_lookup_failed"
        };
        match remote_branch(top, request.remote, &branch)
            .map_err(|e| progress.failure(lookup_code, e))?
        {
            Some(_) if !request.dry_run => Some(
                fetch(
                    top,
                    request.remote,
                    &branch,
                    &tracking(&branch),
                    &mut progress.fetch_branch,
                )
                .map_err(|e| progress.failure("fetch_failed", e))?,
            ),
            head => head,
        }
    } else {
        None
    };
    // CI checks the files with the release pinned where they land.
    let art_pin = watch
        .map(|watch| {
            let check = pin::check_with(request.root, &base, watch.local, repo.objects);
            (watch.notify)(&check);
            check
        })
        .filter(PinCheck::needs_notice);

    let selected = select(
        request.root,
        &repo,
        request.dataset,
        &request.unit,
        progress,
    )?;
    let mut files = Vec::with_capacity(selected.len());
    let mut violations = Vec::new();
    for file in &selected {
        match compare(&repo, &base, file)? {
            Some(status) => files.push(PublishedFile {
                path: file.rel.clone(),
                git_path: file.git_path.clone(),
                kind: file.kind,
                status,
            }),
            None if file.kind == FileKind::Links => {
                violations.push(format!("{}: link_record_rewritten", file.rel))
            }
            None => violations.push(format!(
                "{}: 基线中的记录被改写或删除，文件不再以基线中的记录开头 (run_record_rewritten)",
                file.rel
            )),
        }
    }
    // A content match makes the branch a candidate for reuse. Its full tree
    // still has to match the independently validated publication below.
    let mut current_head = None;
    if !request.dry_run
        && violations.is_empty()
        && let Some(head) = &unit_head
    {
        let (missing, current) = check_branch(&repo, &base, head, &branch, &selected)?;
        if !missing.is_empty() {
            progress.code = Some("unit_branch_ahead");
        }
        violations.extend(missing);
        current_head = current.then(|| head.clone());
    }
    if !violations.is_empty() {
        progress.code.get_or_insert("published_record_rewritten");
        return Err(WriteError::Validation(format!(
            "发布会去掉已发布或已推送的记录，已停止：\n- {}",
            violations.join("\n- ")
        ))
        .into());
    }

    let (task, run) = match &request.unit {
        Unit::Task(task) => (Some(task.clone()), None),
        Unit::Run(run) => (None, Some(run.clone())),
    };
    // A successful PR push changes the lease itself. Try the original lease
    // only on the no-push path, which cannot fall back to replacing the head.
    let reviewed_head = if current_head.is_some() {
        expect_scope
            .and_then(|s| s.split_once('.'))
            .map(|(_, head)| head)
            .filter(|head| {
                matches!(head.len(), 40 | 64) && head.bytes().all(|b| b.is_ascii_hexdigit())
            })
    } else {
        unit_head.as_deref()
    };
    let selection = destination.selection(
        request,
        &base_branch,
        &base,
        &branch,
        reviewed_head,
        &selected,
    );
    let member_scope =
        members::review(request, &repo, &base, &selected, &selection).map_err(|err| {
            progress.code = err.code;
            err.error
        })?;
    if !request.dry_run
        && files.iter().any(|f| f.status != FileStatus::Unchanged)
        && Some(selection.as_str()) != expect_scope
    {
        return Err(scope_changed(member_scope.is_some(), progress).into());
    }
    let mut report = Report {
        selection,
        member_scope,
        dataset: request.dataset.to_owned(),
        task,
        run,
        via: request.via,
        dry_run: request.dry_run,
        remote: request.remote.to_owned(),
        base_branch: base_branch.clone(),
        base: base.clone(),
        base_current,
        files,
        published: false,
        branch: Some(branch.clone()),
        commit: None,
        pull_request: None,
        pull_request_unknown: false,
        art_pin,
    };
    if request.dry_run || !report.has_changes() {
        return Ok(report);
    }
    let candidate = || validated_candidate(&repo, &base, &selected, &report.files);
    if let Some(head) = &current_head {
        // Another writer may have pushed the same files without ever running
        // the repository-wide and baseline checks. Verify before using the forge.
        candidate()
            .map_err(|e| progress.failure("candidate_failed", e))?
            .verify_tree(head, progress)?;
    }
    if request.via == Via::Pr {
        // Push access is needed for a push and for auto-merge; a retry that
        // only reads back the pull request of a branch that already holds
        // these files needs none.
        let write = current_head.is_none() || request.auto_merge;
        forge
            .check(remote_url, write)
            .map_err(|e| progress.failure("forge_check_failed", runtime(e)))?;
        if request.auto_merge {
            forge
                .check_auto_merge(remote_url)
                .map_err(|e| progress.failure("auto_merge_check_failed", runtime(e)))?;
        }
        // A push to a branch that already exists changes every open pull
        // request from it, into whatever base.
        if current_head.is_none() && unit_head.is_some() {
            check_open_before_update(request, forge, remote_url, &branch, &base_branch, progress)?;
        }
    }

    let title = format!(
        "data({}): record {}",
        request.dataset,
        unit_name(&request.unit)
    );
    let body = message_body(&request.unit, &report.files);
    let commit = match &current_head {
        Some(head) => head.clone(),
        None => candidate()
            .and_then(|worktree| worktree.commit(&title, &body, &mut progress.local_commit))
            .map_err(|e| progress.failure("candidate_failed", e))?,
    };
    // Validation and forge checks can take time. A push has a lease, while
    // reuse needs an explicit check that the validated head is still there.
    if Destination::read(top, request, progress)? != destination
        || remote_branch(top, request.remote, &base_branch)
            .map_err(|e| progress.failure("base_lookup_failed", e))?
            .as_deref()
            != Some(&base)
        || (current_head.is_some()
            && remote_branch(top, request.remote, &branch)
                .map_err(|e| progress.failure("branch_lookup_failed", e))?
                != current_head)
    {
        return Err(scope_changed(report.member_scope.is_some(), progress).into());
    }
    if current_head.is_none() {
        push(
            top,
            request.remote,
            &commit,
            &branch,
            (request.via == Via::Pr).then_some(unit_head.as_deref().unwrap_or_default()),
        )
        .map_err(|e| {
            progress.push = Step::Unknown;
            progress.attempted_push = Some((branch.clone(), commit.clone()));
            progress.failure("push_outcome_unknown", e)
        })?;
        progress.push = Step::Completed;
        report.published = true;
    }
    report.commit = Some(commit.clone());
    if request.via == Via::Pr {
        open_pull_request(
            request,
            forge,
            remote_url,
            &branch,
            &commit,
            &title,
            &body,
            &mut report,
            progress,
        )?;
    }
    Ok(report)
}

/// Find or open the pull request of `branch`, turn on its auto-merge when
/// asked, and report its merge state. Every error carries the report.
#[allow(clippy::too_many_arguments)]
fn open_pull_request(
    request: &Request<'_>,
    forge: &mut dyn Forge,
    remote_url: &str,
    branch: &str,
    commit: &str,
    title: &str,
    body: &str,
    report: &mut Report,
    progress: &mut Progress,
) -> Result<(), PublishError> {
    let base = report.base_branch.clone();
    let pushed = if report.published {
        format!("已推送 {commit} 到 {branch}")
    } else {
        format!("{branch} 已是 {commit}")
    };
    let failed = |report: &mut Report, unknown: bool, message: String| {
        report.pull_request_unknown = unknown;
        PublishError::after(WriteError::Runtime(message), report)
    };
    let found = forge
        .find_open(remote_url, &base, branch, Some(commit))
        .map_err(|err| {
            progress.pr_lookup = Step::Failed;
            progress.failure(
                "pr_lookup_failed",
                failed(report, true, format!("{pushed}，但无法查询它的 PR: {err}")),
            )
        })?;
    progress.pr_lookup = Step::Completed;
    let (pr, created) = match found {
        Some(pr) => (pr, Some(false)),
        None => match forge.create(remote_url, &base, branch, title, body) {
            Ok(pr) => {
                progress.pr_create = Step::Completed;
                (pr, Some(true))
            }
            // The forge may have opened it without answering: look again.
            Err(err) => {
                progress.pr_create = Step::Unknown;
                match forge.find_open(remote_url, &base, branch, Some(commit)) {
                    Ok(Some(pr)) => (pr, None),
                    Ok(None) => {
                        progress.code = Some("pr_not_found_after_create");
                        return Err(failed(
                            report,
                            false,
                            format!("{pushed}，但未能开出 PR，该分支没有打开的 PR: {err}"),
                        ));
                    }
                    Err(again) => {
                        progress.code = Some("pr_create_outcome_unknown");
                        progress.pr_lookup = Step::Failed;
                        return Err(failed(
                            report,
                            true,
                            format!(
                                "{pushed}，开 PR 失败且无法确认是否已开出: {err}；再次查询: {again}"
                            ),
                        ));
                    }
                }
            }
        },
    };
    report.pull_request = Some(PullRequestReport {
        number: pr.number,
        url: pr.url.clone(),
        created,
        auto_merge: None,
        in_merge_queue: None,
        merge_queue_unknown: None,
    });
    // The pull request found by its branch must show the commit pushed.
    if let Some(head) = pr
        .head_sha
        .as_deref()
        .filter(|head| !head.eq_ignore_ascii_case(commit))
    {
        progress.code = Some("pr_head_mismatch");
        return Err(failed(
            report,
            false,
            format!(
                "{pushed}，但 {} 的 head 是 {head}，不是这个提交：GitHub 可能还没有更新它，或分支又被推送过。未打开自动合并；重新发布即可再次核对",
                pr.url
            ),
        ));
    }
    if request.auto_merge {
        forge
            .enable_auto_merge(remote_url, &pr, commit, request.merge_method)
            .map_err(|err| {
                progress.auto_merge = Step::Unknown;
                progress.code = Some("auto_merge_outcome_unknown");
                failed(
                    report,
                    false,
                    format!(
                        "{pushed}，{} 已开出，但未能打开自动合并（没有合并队列时须给出 --merge-method；GitHub 只经 GraphQL 打开自动合并）: {err}",
                        pr.url
                    ),
                )
            })?;
        progress.auto_merge = Step::Completed;
    }
    let state = forge.merge_state(remote_url, &pr).map_err(|err| {
        progress.merge_state = Step::Failed;
        progress.code = Some("merge_state_failed");
        failed(
            report,
            false,
            format!("{pushed}，{} 已开出，但无法读取它的合并状态: {err}", pr.url),
        )
    })?;
    progress.merge_state = Step::Completed;
    if let Some(reported) = report.pull_request.as_mut() {
        reported.auto_merge = Some(state.auto_merge);
        reported.in_merge_queue = state.in_merge_queue;
        reported.merge_queue_unknown = state.merge_queue_unknown;
    }
    Ok(())
}

/// Before a push that updates `branch`, which already exists: every open
/// pull request from it must be known not to merge on its own. `--auto-merge`
/// allows that only for the pull request into `base`, the one it turns
/// auto-merge on for; a merge queue that cannot be read counts as merging.
fn check_open_before_update(
    request: &Request<'_>,
    forge: &mut dyn Forge,
    remote_url: &str,
    branch: &str,
    base: &str,
    progress: &mut Progress,
) -> Result<(), WriteError> {
    progress.code = Some("pr_check_failed");
    let unchecked = |err: String| {
        WriteError::Runtime(format!(
            "无法核对分支 {branch} 的打开的 PR，未更新该分支: {err}"
        ))
    };
    let mut blocked = Vec::new();
    let mut unknown = false;
    let mut other_base = false;
    for (into, pr) in forge
        .list_open_from(remote_url, branch)
        .map_err(unchecked)?
    {
        let state = forge.merge_state(remote_url, &pr).map_err(unchecked)?;
        let allowed = request.auto_merge && into == base;
        unknown |= state.in_merge_queue.is_none();
        let reason = match state.in_merge_queue {
            None => format!(
                "in_merge_queue unknown ({})",
                state.merge_queue_unknown.unwrap_or_default()
            ),
            Some(true) if !allowed => "in_merge_queue".to_owned(),
            Some(false) if state.auto_merge && !allowed => "auto_merge".to_owned(),
            Some(_) => continue,
        };
        other_base |= into != base;
        blocked.push(format!("{} (base {into}): {reason}", pr.url));
    }
    if blocked.is_empty() {
        progress.code = None;
        return Ok(());
    }
    progress.code = Some(if unknown {
        "merge_queue_unknown"
    } else if other_base {
        // --auto-merge cannot authorize a PR into a different base.
        "other_base_merge_pending"
    } else {
        "merge_authorization_required"
    });
    Err(WriteError::Runtime(format!(
        "未更新已有分支 {branch}：{OPEN_PR_MERGES}\n- {}",
        blocked.join("\n- ")
    )))
}

/// The reason of [`check_open_before_update`], which `i18n` reads back.
const OPEN_PR_MERGES: &str = "它的打开的 PR 会自行合并或无法确认。--auto-merge 只授权合入本次基线分支的那个 PR，不授权合入其他分支的 PR，也不能代替读不到的合并队列。请先在 GitHub 上关闭自动合并或移出合并队列；新记录可以随本次基线的 PR 合并时再加 --auto-merge；读不到合并队列时请在能用 GraphQL 的环境中发布：";

fn scope_changed(members: bool, progress: &mut Progress) -> WriteError {
    let code = if members {
        "member_scope_changed"
    } else {
        "publication_scope_changed"
    };
    progress.failure(
        code,
        WriteError::Validation(format!("{code}: --dry-run / --expect-scope")),
    )
}

/// Keep the effective URLs private. Git can resolve multiple push URLs
/// independently of the fetch URL, including for a direct push.
#[derive(PartialEq, Eq)]
struct Destination {
    // Relative file remotes are resolved from the local Git worktree.
    top: PathBuf,
    fetch: String,
    pushes: String,
}

impl Destination {
    fn read(
        top: &Path,
        request: &Request<'_>,
        progress: &mut Progress,
    ) -> Result<Self, WriteError> {
        let remote = request.remote;
        let fetch = git_text(top, &["remote", "get-url", remote])
            .map_err(|err| WriteError::Runtime(format!("数据仓没有远端 `{remote}`: {err}")))?
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        let pushes =
            git_text(top, &["remote", "get-url", "--push", "--all", remote]).map_err(|err| {
                WriteError::Runtime(format!("无法读取远端 `{remote}` 的推送地址: {err}"))
            })?;
        if fetch.is_empty() || pushes.trim().is_empty() {
            return Err(progress.failure(
                "missing_member_destination",
                WriteError::Validation("missing_member_destination".into()),
            ));
        }
        if request.via == Via::Pr {
            check_push_targets(remote, &fetch, &pushes)
                .map_err(|e| progress.failure("publish_target_invalid", e))?;
        } else if pushes.lines().any(|url| !same_repository(url, &fetch)) {
            return Err(progress.failure(
                "member_destination_mismatch",
                WriteError::Validation("member_destination_mismatch".into()),
            ));
        }
        Ok(Self {
            top: real_path(top)?,
            fetch,
            pushes,
        })
    }

    fn selection(
        &self,
        request: &Request<'_>,
        base_branch: &str,
        base: &str,
        branch: &str,
        unit_head: Option<&str>,
        files: &[Selected],
    ) -> String {
        let mut hash = Sha256::new();
        hash.update(
            serde_json::to_vec(&(
                "art-publication-v2",
                request.dataset,
                unit_name(&request.unit),
                (request.remote, &self.fetch, &self.pushes),
                (base_branch, base, branch, unit_head),
                (request.via, request.auto_merge, request.merge_method),
            ))
            .expect("publication scope"),
        );
        hash.update(Sha256::digest(self.top.as_os_str().as_encoded_bytes()));
        // select() sorted these snapshots by logical path. Include unchanged
        // files too, including those already on the base through a shared Run.
        for file in files {
            hash.update(Sha256::digest(file.rel.as_bytes()));
            hash.update(Sha256::digest(file.git_path.as_bytes()));
            hash.update(Sha256::digest(&file.bytes));
        }
        let digest = hash.finalize();
        match unit_head {
            Some(head) => format!("sel_{digest:x}.{head}"),
            None => format!("sel_{digest:x}"),
        }
    }
}

/// `remote_url` and every URL that `git push <remote>` pushes to must be
/// at an endpoint the forge can be shown to share, and every push URL must
/// name the repository of `remote_url`, as written or as the same GitHub
/// repository at the same endpoint. The message names the URLs without
/// what could authenticate.
fn check_push_targets(remote: &str, remote_url: &str, urls: &str) -> Result<(), WriteError> {
    let unsupported = std::iter::once(remote_url)
        .chain(urls.lines())
        .find(|url| unsupported_endpoint(url));
    if let Some(url) = unsupported {
        return Err(WriteError::Runtime(endpoint_unsupported(url)));
    }
    let others: Vec<String> = urls
        .lines()
        .filter(|url| !same_repository(url, remote_url))
        .map(shown_url)
        .collect();
    if others.is_empty() {
        return Ok(());
    }
    Err(WriteError::Runtime(format!(
        "远端 `{remote}` 推送到的仓库与它的地址 {} 不同（{}）；--via pr 只向同一个仓库推送并开 PR，请让推送地址与地址指向同一仓库；给出非默认端口时协议和端口也须相同",
        shown_url(remote_url),
        others.join(", ")
    )))
}

/// Whether two remote URLs name the same repository: equal as written, or
/// the same GitHub repository in any form (SSH or HTTPS, case aside) on
/// the default port of each. A port that is not the default one of its
/// scheme proves the same repository only with the same scheme and port.
fn same_repository(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (remote_endpoint(a), remote_endpoint(b)) {
        (Some((a, a_port)), Some((b, b_port))) => {
            a.host == b.host
                && a.owner.eq_ignore_ascii_case(&b.owner)
                && a.name.eq_ignore_ascii_case(&b.name)
                && a_port == b_port
        }
        _ => false,
    }
}

/// Whether Git would reach a remote URL at an endpoint that nothing shows
/// to be the service whose API `gh` reads. `gh` reaches the API of a host
/// only at its default HTTPS endpoint, so of the network URLs only HTTPS
/// at its default port and SSH, whose port is only the transport of Git,
/// can be used: plain HTTP, even at port 80, `git://` and any other scheme
/// cannot. A local path, scp-like `host:path` (SSH) and `file://` name no
/// such endpoint; the forge decides whether it can use them.
fn unsupported_endpoint(url: &str) -> bool {
    let Some((scheme, rest)) = url.trim().split_once("://") else {
        return false;
    };
    match scheme.to_ascii_lowercase().as_str() {
        "ssh" | "file" => false,
        "https" => {
            let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
            let address = authority
                .rsplit_once('@')
                .map_or(authority, |(_, host)| host);
            match split_port(address) {
                Some((_, None)) => false,
                Some((_, Some(port))) => port.parse::<u16>() != Ok(443),
                None => true,
            }
        }
        _ => true,
    }
}

/// Why a remote URL with an [`unsupported_endpoint`] cannot publish through
/// a pull request; `i18n` reads it back.
fn endpoint_unsupported(url: &str) -> String {
    format!(
        "远端地址 {} 不是默认端口的 HTTPS 地址或 SSH 地址；gh 只经该主机默认的 HTTPS 端点读取仓库和 PR，无法证明与 Git 连接的是同一服务；--via pr 只支持默认端口的 HTTPS 远端或 SSH 远端",
        shown_url(url)
    )
}

/// A remote URL as a message may show it: without a user part, which can
/// hold a token, and without a query or fragment. For a URL with a scheme,
/// everything up to the last `@` before the query goes, so a user part that
/// Git would not even parse is not shown either.
fn shown_url(url: &str) -> String {
    let url = url.trim();
    if let Some((scheme, rest)) = url.split_once("://") {
        let rest = rest.split(['?', '#']).next().unwrap_or_default();
        let rest = rest.rsplit_once('@').map_or(rest, |(_, rest)| rest);
        return format!("{scheme}://{rest}");
    }
    match url.split_once(':') {
        // scp-like `user@host:path`
        Some((authority, path)) if authority.contains('@') && !authority.contains('/') => {
            let host = authority
                .rsplit_once('@')
                .map_or(authority, |(_, host)| host);
            format!("{host}:{path}")
        }
        _ => url.to_owned(),
    }
}

fn check_name(name: &str, what: &str) -> Result<(), WriteError> {
    if name.is_empty() || name.starts_with('-') {
        return Err(WriteError::Validation(format!(
            "{what} `{name}` 不是合法的名称"
        )));
    }
    Ok(())
}

fn open_repo(request: &Request<'_>) -> Result<Repo, WriteError> {
    let root = request.root;
    let location =
        git_text(root, &["rev-parse", "--show-toplevel", "--show-prefix"]).map_err(|err| {
            WriteError::Runtime(format!(
                "数据仓目录 {} 不在 Git 工作树中: {err}",
                root.display()
            ))
        })?;
    let mut lines = location.lines();
    let top = PathBuf::from(lines.next().unwrap_or_default());
    let prefix = lines.next().unwrap_or_default().to_owned();
    let objects = if request.dry_run {
        GitObjects::LocalOnly
    } else {
        GitObjects::Default
    };
    Ok(Repo {
        top,
        prefix,
        objects,
    })
}

/// The fixed branch of a unit: `art/<dataset>/task-<number>` or
/// `art/<dataset>/<run_id>`.
fn unit_branch(dataset: &str, unit: &Unit) -> String {
    match unit {
        Unit::Task(task) => {
            let number = parse_work_item(task).map_or(0, |item| item.number);
            format!("art/{dataset}/task-{number}")
        }
        Unit::Run(run) => format!("art/{dataset}/{run}"),
    }
}

fn unit_name(unit: &Unit) -> &str {
    match unit {
        Unit::Task(task) => task,
        Unit::Run(run) => run,
    }
}

fn message_body(unit: &Unit, files: &[PublishedFile]) -> String {
    let mut body = format!(
        "Records of {} published by `art publish`:\n",
        unit_name(unit)
    );
    for file in files {
        let status = match file.status {
            FileStatus::Added => "added",
            FileStatus::Appended => "appended",
            FileStatus::Updated => "updated",
            FileStatus::Unchanged => continue,
        };
        body.push_str(&format!("\n- `{}` ({status})", file.git_path));
    }
    body
}

/// The files of `unit` in `dataset`, read once.
fn select(
    root: &Path,
    repo: &Repo,
    dataset: &str,
    unit: &Unit,
    progress: &mut Progress,
) -> Result<Vec<Selected>, WriteError> {
    let repos = repos_dir(root);
    let dir = repos.join(dataset);
    let missing = || {
        WriteError::Validation(match unit {
            Unit::Task(task) => {
                format!("数据集 `{dataset}` 中没有关联工作项 `{task}` 的记录")
            }
            Unit::Run(run) => format!("数据集 `{dataset}` 中没有 Run `{run}`"),
        })
    };
    if !dir.is_dir() {
        return Err(missing());
    }
    if let Unit::Run(id) = unit {
        crate::write::drafts::ensure_writable(root, id)?;
    }
    let mut layout = ReadLayout::new(&repos);
    let sources = report_sources(&mut layout, Some(&dir))
        .map_err(|err| WriteError::Runtime(err.into_message()))?;
    let read = |path: &Path| {
        fs::read(path)
            .map_err(|err| WriteError::Runtime(format!("读取 {} 失败: {err}", path.display())))
    };
    let top = real_path(&repo.top)?;
    let mut selected = Vec::new();
    for path in &sources.runs {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if let Unit::Run(run) = unit
            && stem != run
        {
            continue;
        }
        let bytes = read(path)?;
        let (ended, links, _) = run_state(&bytes);
        if let Unit::Task(task) = unit
            && !links.contains(task)
        {
            continue;
        }
        let rel = relative(root, path)?;
        if !ended {
            progress.code = Some("run_not_ended");
            return Err(WriteError::Validation(format!(
                "{rel}: Run 尚未结束，结束后再发布 (run_not_ended)"
            )));
        }
        if links.is_empty() {
            progress.code = Some("run_without_work_item");
            return Err(WriteError::Validation(format!(
                "{rel}: Run 没有关联任何工作项；先用 `art run link-task` 关联 (run_without_work_item)"
            )));
        }
        selected.push(Selected {
            git_path: tracked_path(&top, path)?,
            rel,
            kind: FileKind::Run,
            bytes,
        });
    }
    if let Unit::Task(task) = unit {
        for path in &sources.records {
            let bytes = read(path)?;
            // A record that cannot be read names no work item; the full
            // validation reports it wherever it is published.
            let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
                continue;
            };
            if value.get("task_id").and_then(Value::as_str) != Some(task.as_str()) {
                continue;
            }
            let kind = if crate::store::links::is_source(path, &value) {
                FileKind::Links
            } else if is_pr_source(path, &value) {
                FileKind::Pr
            } else {
                FileKind::Task
            };
            selected.push(Selected {
                rel: relative(root, path)?,
                git_path: tracked_path(&top, path)?,
                kind,
                bytes,
            });
        }
    }
    if let Unit::Task(task) = unit
        && selected.iter().any(|f| f.kind == FileKind::Links)
    {
        let mut db = crate::store::TelemetryDb::open_in_memory().map_err(WriteError::Runtime)?;
        db.load_repo_dir(&dir).map_err(|_| {
            progress.failure(
                "invalid_links",
                WriteError::Validation("invalid_links".into()),
            )
        })?;
        let report = db
            .report_links(task, None, false)
            .map_err(|code| progress.failure(code, WriteError::Validation(code.into())))?;
        if report.linked.is_none_or(|s| !s.stale.is_empty()) {
            progress.code = Some("stale_selection");
            return Err(WriteError::Validation("stale_selection".into()));
        }
    }
    match (unit, selected.len()) {
        (_, 0) => Err(missing()),
        (Unit::Run(run), n) if n > 1 => Err(WriteError::Validation(format!(
            "数据集 `{dataset}` 中 Run `{run}` 有 {n} 个文件"
        ))),
        _ => {
            selected.sort_by(|a, b| a.rel.cmp(&b.rel));
            Ok(selected)
        }
    }
}

/// Whether the Run file ended, and the work items it links.
fn run_state(bytes: &[u8]) -> (bool, Vec<String>, bool) {
    let mut changed = false;
    let mut ended = false;
    let mut links = Vec::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        match value.get("event_type").and_then(Value::as_str) {
            Some("run_ended") => ended = true,
            Some("execution_evidence")
                if value["fact"]["kind"] == "work_result"
                    || value["fact"]["kind"] == "run_registration" =>
            {
                changed = true;
                if let Some(task) = value["fact"]["task_id"].as_str() {
                    links.push(task.to_owned());
                }
            }
            Some("execution_evidence")
                if value["fact"]["kind"] == "hosted_member"
                    && value["fact"]["agent_ref"] == "root"
                    && !value["fact"]["delegation"].is_null() =>
            {
                changed = true;
            }
            Some("execution_evidence") if value["fact"]["kind"] == "member_change" => {
                changed = true;
                if let Ok(event) = serde_json::from_value::<crate::schema::EventEnvelope>(value)
                    && let Some(c) = crate::attribution::change(&event)
                {
                    links.extend(c.tasks().cloned());
                }
            }
            Some("task_linked") => {
                if let Some(task) = value.get("task_id").and_then(Value::as_str) {
                    links.push(task.to_owned());
                }
            }
            _ => {}
        }
    }
    (ended, links, changed)
}

fn real_path(path: &Path) -> Result<PathBuf, WriteError> {
    fs::canonicalize(path)
        .map_err(|err| WriteError::Runtime(format!("无法解析 {}: {err}", path.display())))
}

/// `path` relative to `base`, with `/` between its parts.
fn slash_path(base: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(base).ok()?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    Some(parts.join("/"))
}

/// `path` relative to the data root, through the layout's own entries.
fn relative(root: &Path, path: &Path) -> Result<String, WriteError> {
    slash_path(root, path).ok_or_else(|| {
        WriteError::Runtime(format!(
            "{} 不是数据仓 {} 内可用 UTF-8 表示的规范路径",
            path.display(),
            root.display()
        ))
    })
}

/// Where Git tracks `path`: a section that links to an archive holds its
/// files at the archive's path, not under the link.
fn tracked_path(top: &Path, path: &Path) -> Result<String, WriteError> {
    let actual = real_path(path)?;
    slash_path(top, &actual).ok_or_else(|| {
        WriteError::Validation(format!(
            "{} 解析到 {}，不在数据仓的 Git 工作树 {} 内，或无法以 UTF-8 表示",
            path.display(),
            actual.display(),
            top.display()
        ))
    })
}

/// The content of `path` in commit `rev` as a checkout writes it, if the
/// commit holds it.
fn blob(repo: &Repo, rev: &str, path: &str) -> Result<Option<Vec<u8>>, WriteError> {
    let entry = repo
        .objects
        .read(
            &repo.top,
            &[
                "--literal-pathspecs",
                "ls-tree",
                "--full-tree",
                "-z",
                rev,
                "--",
                path,
            ],
        )
        .map_err(WriteError::Runtime)?;
    // `<mode> <type> <oid>\t<path>`
    let Some(meta) = entry
        .split(|byte| *byte == b'\t')
        .next()
        .filter(|m| !m.is_empty())
    else {
        return Ok(None);
    };
    let meta = String::from_utf8_lossy(meta);
    if !meta.starts_with("100644 ") && !meta.starts_with("100755 ") {
        return Err(WriteError::Validation(format!(
            "{rev} 中的 {path} 不是普通文件"
        )));
    }
    repo.objects
        .read(
            &repo.top,
            &["cat-file", "--filters", &format!("{rev}:{path}")],
        )
        .map(Some)
        .map_err(WriteError::Runtime)
}

/// How `file` differs from the baseline commit `base`; `None` when it
/// rewrites records the baseline holds.
fn compare(repo: &Repo, base: &str, file: &Selected) -> Result<Option<FileStatus>, WriteError> {
    let Some(held) = blob(repo, base, &file.git_path)? else {
        return Ok(Some(FileStatus::Added));
    };
    if records(&held) == records(&file.bytes) {
        return Ok(Some(FileStatus::Unchanged));
    }
    Ok(match file.kind {
        FileKind::Run if extends(&held, &file.bytes) => Some(FileStatus::Appended),
        FileKind::Run => None,
        // `sync pr` and `sync task` rewrite their records in place.
        FileKind::Pr | FileKind::Task => Some(FileStatus::Updated),
        FileKind::Links if crate::store::links::extends(&held, &file.bytes) => {
            Some(FileStatus::Updated)
        }
        FileKind::Links => None,
    })
}

/// Check the branch of the unit at `head` before replacing it. Everything
/// it changed since it left the baseline must survive: a Run file must be
/// extended by the file published now, and a file outside this
/// publication must be held by the baseline already. Returns the
/// violations and whether the records match well enough to try reuse.
/// This comparison ignores line endings, modes and changes to the baseline
/// outside the branch diff. Only the validated Git tree can establish equality.
fn check_branch(
    repo: &Repo,
    base: &str,
    head: &str,
    branch: &str,
    selected: &[Selected],
) -> Result<(Vec<String>, bool), WriteError> {
    let top = &repo.top;
    let fork = git_text(top, &["merge-base", base, head])
        .map_err(|err| WriteError::Runtime(format!("{branch} 与基线没有共同的历史: {err}")))?;
    let changed = git(
        top,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "-z",
            fork.trim(),
            head,
        ],
    )
    .map_err(WriteError::Runtime)?;
    let ours: BTreeMap<&str, &Selected> = selected
        .iter()
        .map(|file| (file.git_path.as_str(), file))
        .collect();
    let mut violations = Vec::new();
    let mut current = true;
    for path in changed.split(|byte| *byte == 0).filter(|p| !p.is_empty()) {
        let path = String::from_utf8_lossy(path);
        let pushed = blob(repo, head, &path)?;
        if let Some(file) = ours.get(path.as_ref()) {
            // Compared with every selected file below.
            if let Some(pushed) = &pushed
                && match file.kind {
                    FileKind::Run => !extends(pushed, &file.bytes),
                    FileKind::Links => !crate::store::links::extends(pushed, &file.bytes),
                    _ => false,
                }
            {
                violations.push(ahead(&path, branch));
            }
            continue;
        }
        let held = blob(repo, base, &path)?;
        let Some(pushed) = pushed else {
            // Removed on the branch: the commit keeps what the baseline holds.
            current &= held.is_none();
            continue;
        };
        let preserved = held.as_ref().is_some_and(|base| {
            if crate::store::links::named(Path::new(path.as_ref())) {
                crate::store::links::extends(&pushed, base)
            } else {
                !path.ends_with(".jsonl") || extends(&pushed, base)
            }
        });
        if let Some(base) = held.filter(|_| preserved) {
            current &= records(&base) == records(&pushed);
        } else {
            violations.push(ahead(&path, branch));
        }
    }
    if !violations.is_empty() {
        return Ok((violations, false));
    }
    for file in selected {
        if !current {
            break;
        }
        current = blob(repo, head, &file.git_path)?
            .is_some_and(|pushed| records(&pushed) == records(&file.bytes));
    }
    Ok((violations, current))
}

fn ahead(path: &str, branch: &str) -> String {
    format!(
        "{path}: {branch} 上有本次发布不含的记录；先把这些记录取回本地数据仓再发布 (unit_branch_ahead)"
    )
}

/// Stage the selected snapshot on `base` and check the resulting repository
/// in isolation, regardless of who first pushed these files.
fn validated_candidate(
    repo: &Repo,
    base: &str,
    selected: &[Selected],
    files: &[PublishedFile],
) -> Result<TempWorktree, WriteError> {
    let runtime = WriteError::Runtime;
    let worktree = TempWorktree::add(&repo.top, base)?;
    let inside = real_path(&worktree.path)?;
    let data_root = if repo.prefix.is_empty() {
        worktree.path.clone()
    } else {
        worktree.path.join(&repo.prefix)
    };
    let mut paths = Vec::new();
    for (file, published) in selected.iter().zip(files) {
        if published.status == FileStatus::Unchanged {
            continue;
        }
        let dest = worktree.path.join(&file.git_path);
        let parent = dest.parent().unwrap_or(&worktree.path);
        fs::create_dir_all(parent)
            .map_err(|err| runtime(format!("创建 {} 失败: {err}", parent.display())))?;
        // The baseline may link a directory elsewhere: never write through
        // a link that leaves the worktree, or through a linked file.
        if !real_path(parent)?.starts_with(&inside)
            || fs::symlink_metadata(&dest).is_ok_and(|meta| meta.file_type().is_symlink())
        {
            return Err(WriteError::Validation(format!(
                "{}: 基线中的这个路径经链接指向临时 worktree 之外",
                file.git_path
            )));
        }
        fs::write(&dest, &file.bytes)
            .map_err(|err| runtime(format!("写入 {} 失败: {err}", dest.display())))?;
        // The data root of the commit must reach the file where the local
        // layout does.
        let logical = data_root.join(&file.rel);
        if fs::canonicalize(&logical).ok() != Some(real_path(&dest)?) {
            return Err(WriteError::Validation(format!(
                "{}: 基线中的目录布局与本地不同，{} 在基线中不经由该路径 (layout_differs)",
                file.rel, file.git_path
            )));
        }
        paths.push(file.git_path.as_str());
    }
    let mut add = vec!["--literal-pathspecs", "add", "--"];
    add.extend(paths);
    git(&worktree.path, &add).map_err(runtime)?;

    let mut validation = validate_data_repo(&data_root).map_err(runtime)?;
    let check = check_against_base(&data_root, base).map_err(runtime)?;
    validation.errors.extend(check.violations);
    if !validation.errors.is_empty() {
        return Err(WriteError::Validation(format!(
            "发布前校验失败，未推送：\n- {}",
            validation.errors.join("\n- ")
        )));
    }
    Ok(worktree)
}

/// Push `commit` to `branch`. With a `lease` (`Via::Pr`), the branch is
/// replaced only while it is still the head fixed before any file was read,
/// or still absent when that is the empty string; without one, the push
/// must fast-forward.
fn push(
    top: &Path,
    remote: &str,
    commit: &str,
    branch: &str,
    lease: Option<&str>,
) -> Result<(), WriteError> {
    let target = format!("{commit}:refs/heads/{branch}");
    let lease_arg;
    let mut args = vec!["push", "--quiet"];
    if let Some(expected) = lease {
        lease_arg = format!("--force-with-lease=refs/heads/{branch}:{expected}");
        args.push(&lease_arg);
    }
    args.extend([remote, target.as_str()]);
    git(top, &args)
        .map_err(|err| {
            WriteError::Runtime(match lease {
                Some(_) => {
                    format!("推送分支 {branch} 失败（远端状态未知，请先核对分支和提交）: {err}")
                }
                None => format!(
                    "推送到 {remote}/{branch} 失败（远端状态未知，请先核对分支和提交）: {err}"
                ),
            })
        })
        .map(drop)
}

/// Fetch `branch` of `remote` into `tracking` and return its commit.
fn fetch(
    top: &Path,
    remote: &str,
    branch: &str,
    tracking: &str,
    step: &mut Step,
) -> Result<String, WriteError> {
    *step = Step::Unknown;
    git(
        top,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            remote,
            &format!("+refs/heads/{branch}:{tracking}"),
        ],
    )
    .map_err(WriteError::Runtime)?;
    *step = Step::Completed;
    GitObjects::Default
        .commit(top, tracking)
        .ok_or_else(|| WriteError::Runtime(format!("无法解析 {remote}/{branch}")))
}

/// The default branch of `remote`, as the remote names it.
fn default_branch(top: &Path, remote: &str) -> Result<String, WriteError> {
    let text = git_text(top, &["ls-remote", "--symref", remote, "HEAD"])
        .map_err(|err| WriteError::Runtime(format!("无法读取远端 `{remote}`: {err}")))?;
    text.lines()
        .find_map(|line| {
            let (target, name) = line.strip_prefix("ref: ")?.split_once('\t')?;
            (name == "HEAD").then(|| target.strip_prefix("refs/heads/"))?
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            WriteError::Runtime(format!(
                "远端 `{remote}` 没有默认分支，请用 --base-branch 指定基线分支"
            ))
        })
}

/// The commit that `branch` names on `remote` now, if it exists.
fn remote_branch(top: &Path, remote: &str, branch: &str) -> Result<Option<String>, WriteError> {
    let wanted = format!("refs/heads/{branch}");
    let text = git_text(top, &["ls-remote", remote, &wanted])
        .map_err(|err| WriteError::Runtime(format!("无法读取远端 `{remote}`: {err}")))?;
    Ok(text.lines().find_map(|line| {
        let (oid, name) = line.split_once('\t')?;
        (name == wanted).then(|| oid.to_owned())
    }))
}

/// A detached worktree of the data repository in the system temporary
/// directory, removed when dropped.
struct TempWorktree {
    top: PathBuf,
    path: PathBuf,
}

impl TempWorktree {
    /// Tree IDs cover every path, entry type, mode and blob, independently
    /// of commit metadata. A retry needs no new commit or signing key.
    fn verify_tree(&self, head: &str, progress: &mut Progress) -> Result<(), WriteError> {
        let expected = git_text(&self.path, &["write-tree"]).map_err(WriteError::Runtime)?;
        let actual = git_text(
            &self.path,
            &["rev-parse", "--verify", &format!("{head}^{{tree}}")],
        )
        .map_err(WriteError::Runtime)?;
        if expected.trim() != actual.trim() {
            return Err(progress.failure(
                "unit_branch_tree_mismatch",
                WriteError::Validation("unit_branch_tree_mismatch".to_owned()),
            ));
        }
        Ok(())
    }

    fn commit(&self, title: &str, body: &str, step: &mut Step) -> Result<String, WriteError> {
        *step = Step::Unknown;
        git(&self.path, &["commit", "--quiet", "-m", title, "-m", body])
            .map_err(WriteError::Runtime)?;
        *step = Step::Completed;
        Ok(git_text(&self.path, &["rev-parse", "HEAD"])
            .map_err(WriteError::Runtime)?
            .trim()
            .to_owned())
    }

    fn add(top: &Path, base: &str) -> Result<Self, WriteError> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let path = std::env::temp_dir().join(format!("art-publish-{}-{nanos}", std::process::id()));
        let shown = path.to_str().ok_or_else(|| {
            WriteError::Runtime(format!("临时目录 {} 无法表示为 UTF-8", path.display()))
        })?;
        git(
            top,
            &["worktree", "add", "--quiet", "--detach", shown, base],
        )
        .map_err(WriteError::Runtime)?;
        Ok(Self {
            top: top.to_owned(),
            path,
        })
    }
}

impl Drop for TempWorktree {
    fn drop(&mut self) {
        let Some(path) = self.path.to_str() else {
            return;
        };
        if git(&self.top, &["worktree", "remove", "--force", path]).is_err() {
            let _ = fs::remove_dir_all(&self.path);
            let _ = git(&self.top, &["worktree", "prune"]);
        }
    }
}

/// A repository on a GitHub host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubRepo {
    pub host: String,
    pub owner: String,
    pub name: String,
}

impl GitHubRepo {
    /// The `gh --repo` argument. It always names the host, so `GH_HOST`
    /// cannot send the call to another host.
    pub fn slug(&self) -> String {
        format!("{}/{}/{}", self.host, self.owner, self.name)
    }

    /// The REST path of the repository followed by `rest`.
    fn endpoint(&self, rest: &str) -> String {
        format!("repos/{}/{}{rest}", self.owner, self.name)
    }
}

/// [`Forge`] through the GitHub CLI `gh`, with the login it already has.
///
/// The repository, its pull requests and their auto-merge are read and
/// opened through the REST API (`gh api`), which works where GraphQL and
/// the `gh pr` commands built on it are closed. Turning on auto-merge and
/// reading the merge queue need GraphQL, which is the only API GitHub offers
/// them through: without it, [`Forge::check_auto_merge`] fails before the
/// push, and [`Forge::merge_state`] reports the merge queue as unknown.
pub struct GhCli;

impl GhCli {
    fn run(repo: &GitHubRepo, args: &[String]) -> Result<String, String> {
        let output = Command::new("gh")
            .args(args)
            .envs(gh_env(repo))
            .output()
            .map_err(|err| match err.kind() {
                ErrorKind::NotFound => {
                    "未找到 gh：--via pr 需要已安装并登录的 GitHub CLI".to_owned()
                }
                _ => format!("无法执行 gh: {err}"),
            })?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
        let stderr = String::from_utf8_lossy(&output.stderr);
        // `gh api` is named with its endpoint, other commands with their
        // first two words.
        let command = match args.first().map(String::as_str) {
            Some("api") => args
                .iter()
                .find(|arg| *arg == "graphql" || arg.starts_with("repos/"))
                .map_or_else(|| "api".to_owned(), |endpoint| format!("api {endpoint}")),
            _ => args.iter().take(2).cloned().collect::<Vec<_>>().join(" "),
        };
        Err(format!("gh {command} 失败: {}", stderr.trim()))
    }

    /// The repository of a GitHub remote whose owner and name are safe in a
    /// REST path.
    fn repo(remote_url: &str) -> Result<GitHubRepo, String> {
        if unsupported_endpoint(remote_url) {
            return Err(endpoint_unsupported(remote_url));
        }
        github_repo(remote_url)
            .filter(|repo| rest_name(&repo.owner) && rest_name(&repo.name))
            .ok_or_else(|| {
                format!(
                    "远端 {} 不是 GitHub 仓库；--via pr 只支持 GitHub，可改用 --via push",
                    shown_url(remote_url)
                )
            })
    }
}

impl GhCli {
    /// Every pull request of a list, page by page.
    fn pulls(
        repo: &GitHubRepo,
        page_args: impl Fn(usize) -> Vec<String>,
    ) -> Result<Vec<RestPull>, String> {
        let mut all = Vec::new();
        for page in 1..=gh_args::MAX_PAGES {
            let out = Self::run(repo, &page_args(page))?;
            let found: Vec<RestPull> = serde_json::from_str(&out)
                .map_err(|err| format!("无法解析打开的 PR 列表: {err}"))?;
            let more = found.len() >= gh_args::PER_PAGE;
            all.extend(found);
            if !more {
                return Ok(all);
            }
        }
        Err(format!(
            "打开的 PR 超过 {} 页，无法确认已全部列出",
            gh_args::MAX_PAGES
        ))
    }
}

/// Whether `part` can be an owner or a repository name on GitHub, and so
/// one segment of a REST path that names nothing else.
fn rest_name(part: &str) -> bool {
    !part.is_empty()
        && part != "."
        && part != ".."
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// The environment of every `gh` call: no prompts, and the host of the
/// remote.
pub fn gh_env(repo: &GitHubRepo) -> [(&'static str, String); 2] {
    [
        ("GH_PROMPT_DISABLED", "1".to_owned()),
        ("GH_HOST", repo.host.clone()),
    ]
}

/// The `gh` arguments of each [`Forge`] operation. Every one names the host
/// of the remote, through `--hostname` or `--repo`.
pub mod gh_args {
    use super::{GitHubRepo, MergeMethod};

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| (*arg).to_owned()).collect()
    }

    /// REST: the repository, with the permissions of the login.
    pub fn repository(repo: &GitHubRepo) -> Vec<String> {
        strings(&["api", "--hostname", &repo.host, &repo.endpoint("")])
    }

    /// REST: page `page` of the open pull requests into `base` whose head
    /// is branch `head` of an account named like the owner. That filter
    /// also takes a branch of the same name in another repository of the
    /// owner, so every answer is checked against `head.repo`.
    pub fn list_open(repo: &GitHubRepo, base: &str, head: &str, page: usize) -> Vec<String> {
        strings(&[
            "api",
            "--hostname",
            &repo.host,
            "--method",
            "GET",
            &repo.endpoint("/pulls"),
            "-f",
            "state=open",
            "-f",
            &format!("base={base}"),
            "-f",
            &format!("head={}:{head}", repo.owner),
            "-f",
            &format!("per_page={PER_PAGE}"),
            "-f",
            &format!("page={page}"),
        ])
    }

    /// REST: page `page` of the open pull requests into any base whose head
    /// is branch `head` of an account named like the owner; see
    /// [`list_open`].
    pub fn list_open_from(repo: &GitHubRepo, head: &str, page: usize) -> Vec<String> {
        strings(&[
            "api",
            "--hostname",
            &repo.host,
            "--method",
            "GET",
            &repo.endpoint("/pulls"),
            "-f",
            "state=open",
            "-f",
            &format!("head={}:{head}", repo.owner),
            "-f",
            &format!("per_page={PER_PAGE}"),
            "-f",
            &format!("page={page}"),
        ])
    }

    /// Pull requests per page of a list.
    pub const PER_PAGE: usize = 100;
    /// The most pages of a list read before giving up on reading it whole.
    pub const MAX_PAGES: usize = 10;

    /// REST: open a pull request from branch `head` into `base`. `-f` sends
    /// every value as a string, as written.
    pub fn create(
        repo: &GitHubRepo,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Vec<String> {
        strings(&[
            "api",
            "--hostname",
            &repo.host,
            "--method",
            "POST",
            &repo.endpoint("/pulls"),
            "-f",
            &format!("title={title}"),
            "-f",
            &format!("body={body}"),
            "-f",
            &format!("head={head}"),
            "-f",
            &format!("base={base}"),
        ])
    }

    /// REST: one pull request, with its auto-merge.
    pub fn pull(repo: &GitHubRepo, number: u64) -> Vec<String> {
        strings(&[
            "api",
            "--hostname",
            &repo.host,
            &repo.endpoint(&format!("/pulls/{number}")),
        ])
    }

    /// GraphQL (`gh pr merge` uses it): turn on auto-merge while the head is
    /// `head_oid`.
    pub fn enable_auto_merge(
        repo: &GitHubRepo,
        number: u64,
        head_oid: &str,
        method: Option<MergeMethod>,
    ) -> Vec<String> {
        let mut args = strings(&[
            "pr",
            "merge",
            &number.to_string(),
            "--repo",
            &repo.slug(),
            "--auto",
            "--match-head-commit",
            head_oid,
        ]);
        match method {
            Some(MergeMethod::Merge) => args.push("--merge".to_owned()),
            Some(MergeMethod::Rebase) => args.push("--rebase".to_owned()),
            Some(MergeMethod::Squash) => args.push("--squash".to_owned()),
            None => {}
        }
        args
    }

    pub const GRAPHQL_PROBE_QUERY: &str =
        "query($owner: String!, $name: String!) { repository(owner: $owner, name: $name) { id } }";

    /// GraphQL: whether the login can reach the repository through GraphQL,
    /// which turning on auto-merge needs.
    pub fn graphql_probe(repo: &GitHubRepo) -> Vec<String> {
        strings(&[
            "api",
            "graphql",
            "--hostname",
            &repo.host,
            "-f",
            &format!("query={GRAPHQL_PROBE_QUERY}"),
            "-f",
            &format!("owner={}", repo.owner),
            "-f",
            &format!("name={}", repo.name),
        ])
    }

    pub const MERGE_STATE_QUERY: &str = "query($owner: String!, $name: String!, $number: Int!) { repository(owner: $owner, name: $name) { pullRequest(number: $number) { isInMergeQueue autoMergeRequest { enabledAt } } } }";

    /// GraphQL: the auto-merge and merge queue of a pull request.
    pub fn merge_state(repo: &GitHubRepo, number: u64) -> Vec<String> {
        strings(&[
            "api",
            "graphql",
            "--hostname",
            &repo.host,
            "-f",
            &format!("query={MERGE_STATE_QUERY}"),
            "-f",
            &format!("owner={}", repo.owner),
            "-f",
            &format!("name={}", repo.name),
            "-F",
            &format!("number={number}"),
        ])
    }
}

/// A pull request as the REST API answers it.
#[derive(Deserialize)]
struct RestPull {
    number: u64,
    html_url: String,
    head: RestBranch,
    base: RestBranch,
}

/// The head or base of a [`RestPull`].
#[derive(Deserialize)]
struct RestBranch {
    #[serde(rename = "ref")]
    name: String,
    sha: String,
    /// `null` once the repository is gone.
    repo: Option<RestRepo>,
}

#[derive(Deserialize)]
struct RestRepo {
    full_name: String,
}

impl RestBranch {
    /// Whether this is branch `name` of `repo` itself.
    fn is(&self, repo: &GitHubRepo, name: &str) -> bool {
        self.name == name
            && self.repo.as_ref().is_some_and(|found| {
                found
                    .full_name
                    .eq_ignore_ascii_case(&format!("{}/{}", repo.owner, repo.name))
            })
    }
}

impl From<RestPull> for PullRequest {
    fn from(pull: RestPull) -> Self {
        Self {
            number: pull.number,
            url: pull.html_url,
            head_sha: Some(pull.head.sha),
        }
    }
}

/// The open pull requests from branch `head` of `repo` itself.
fn own_open(pulls: Vec<RestPull>, repo: &GitHubRepo, head: &str) -> Vec<(String, PullRequest)> {
    pulls
        .into_iter()
        .filter(|pull| pull.head.is(repo, head))
        .map(|pull| (pull.base.name.clone(), PullRequest::from(pull)))
        .collect()
}

/// The one open pull request from branch `head` of `repo` into its `base`.
/// GitHub allows one at most; more than one is an error, not a choice.
fn exact_open(
    pulls: Vec<RestPull>,
    repo: &GitHubRepo,
    base: &str,
    head: &str,
) -> Result<Option<PullRequest>, String> {
    let mut exact: Vec<RestPull> = pulls
        .into_iter()
        .filter(|pull| pull.head.is(repo, head) && pull.base.is(repo, base))
        .collect();
    if exact.len() > 1 {
        let urls: Vec<&str> = exact.iter().map(|pull| pull.html_url.as_str()).collect();
        return Err(format!(
            "分支 {head} 有多个合入 {base} 的打开的 PR（{}），无法确定复用哪一个",
            urls.join(", ")
        ));
    }
    Ok(exact.pop().map(PullRequest::from))
}

/// Check the REST answer for the repository of `repo` before anything is
/// pushed: it is the repository the remote names and, with `write`, the
/// login may push to it where GitHub says so.
fn check_repository(repo: &GitHubRepo, out: &str, write: bool) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Permissions {
        push: Option<bool>,
    }
    #[derive(Deserialize)]
    struct Repository {
        full_name: String,
        permissions: Option<Permissions>,
    }
    let found: Repository = serde_json::from_str(out)
        .map_err(|err| format!("无法解析 {} 的 REST 回应: {err}", repo.slug()))?;
    // A renamed or moved repository answers under its new name, which the
    // lookup of pull requests by `<owner>:<branch>` needs.
    let named = format!("{}/{}", repo.owner, repo.name);
    if !found.full_name.eq_ignore_ascii_case(&named) {
        return Err(format!(
            "远端 {} 在 GitHub 上现为 {}；请先把远端改为它现在的地址",
            repo.slug(),
            found.full_name
        ));
    }
    if write && found.permissions.and_then(|p| p.push) == Some(false) {
        return Err(format!(
            "当前登录没有 {} 的推送权限；--via pr 不支持从 fork 发布",
            repo.slug()
        ));
    }
    Ok(())
}

/// Check the REST answer for the repository of `repo` before its open pull
/// requests are taken for every one from a branch of it: a fork, or one that
/// GitHub does not say is none, may have them in other repositories too.
fn check_not_fork(repo: &GitHubRepo, out: &str) -> Result<(), String> {
    #[derive(Deserialize)]
    struct Repository {
        fork: Option<bool>,
    }
    let found: Repository = serde_json::from_str(out)
        .map_err(|err| format!("无法解析 {} 的 REST 回应: {err}", repo.slug()))?;
    if found.fork == Some(false) {
        return Ok(());
    }
    Err(format!(
        "{} 是 fork，或 GitHub 没有说明它不是 fork：fork 分支的 PR 可以开在其他仓库，它的 PR 列表看不到，所以只在不是 fork 的仓库中更新已有分支",
        repo.slug()
    ))
}

/// The merge state in a GraphQL answer to [`gh_args::MERGE_STATE_QUERY`].
/// Fails when the answer does not say whether auto-merge is on.
fn graphql_merge_state(out: &str) -> Result<MergeState, String> {
    let value: Value =
        serde_json::from_str(out).map_err(|err| format!("无法解析 PR 合并状态: {err}"))?;
    let pr = value
        .pointer("/data/repository/pullRequest")
        .filter(|pr| pr.is_object())
        .ok_or_else(|| format!("PR 合并状态的回应中没有该 PR: {out}"))?;
    let auto_merge = pr
        .get("autoMergeRequest")
        .ok_or_else(|| format!("PR 合并状态的回应中没有 autoMergeRequest: {out}"))?;
    let in_merge_queue = pr.get("isInMergeQueue").and_then(Value::as_bool);
    Ok(MergeState {
        auto_merge: !auto_merge.is_null(),
        in_merge_queue,
        merge_queue_unknown: in_merge_queue
            .is_none()
            .then(|| "GraphQL 回应中没有 isInMergeQueue".to_owned()),
    })
}

/// Whether auto-merge is on, in a REST answer for one pull request.
fn rest_auto_merge(out: &str) -> Result<bool, String> {
    let value: Value =
        serde_json::from_str(out).map_err(|err| format!("无法解析 PR 的 REST 回应: {err}"))?;
    value
        .get("auto_merge")
        .map(|auto_merge| !auto_merge.is_null())
        .ok_or_else(|| "PR 的 REST 回应中没有 auto_merge".to_owned())
}

impl Forge for GhCli {
    fn check(&mut self, remote_url: &str, write: bool) -> Result<(), String> {
        let repo = Self::repo(remote_url)?;
        let out = Self::run(&repo, &gh_args::repository(&repo))
            .map_err(|err| format!("gh 无法经 REST API 读取 {}: {err}", repo.slug()))?;
        check_repository(&repo, &out, write)
    }

    fn check_auto_merge(&mut self, remote_url: &str) -> Result<(), String> {
        let repo = Self::repo(remote_url)?;
        Self::run(&repo, &gh_args::graphql_probe(&repo))
            .map(drop)
            .map_err(|err| {
                format!(
                    "--auto-merge 需要 {} 的 GraphQL API，它不可用，未推送任何内容；GitHub 只经 GraphQL 打开自动合并，请在能用 GraphQL 的环境中发布，或去掉 --auto-merge: {err}",
                    repo.host
                )
            })
    }

    fn list_open_from(
        &mut self,
        remote_url: &str,
        head: &str,
    ) -> Result<Vec<(String, PullRequest)>, String> {
        let repo = Self::repo(remote_url)?;
        let out = Self::run(&repo, &gh_args::repository(&repo))
            .map_err(|err| format!("gh 无法经 REST API 读取 {}: {err}", repo.slug()))?;
        check_not_fork(&repo, &out)?;
        let pulls = Self::pulls(&repo, |page| gh_args::list_open_from(&repo, head, page))?;
        Ok(own_open(pulls, &repo, head))
    }

    /// After a push, asks again up to three times, over about seven
    /// seconds, while the pull request still shows another head.
    fn find_open(
        &mut self,
        remote_url: &str,
        base: &str,
        head: &str,
        head_oid: Option<&str>,
    ) -> Result<Option<PullRequest>, String> {
        let repo = Self::repo(remote_url)?;
        let mut waits = [1, 2, 4].into_iter();
        loop {
            let pulls = Self::pulls(&repo, |page| gh_args::list_open(&repo, base, head, page))?;
            let found = exact_open(pulls, &repo, base, head)?;
            let stale = match (&found, head_oid) {
                (Some(pr), Some(oid)) => pr
                    .head_sha
                    .as_deref()
                    .is_none_or(|sha| !sha.eq_ignore_ascii_case(oid)),
                _ => false,
            };
            match waits.next().filter(|_| stale) {
                Some(seconds) => std::thread::sleep(std::time::Duration::from_secs(seconds)),
                None => return Ok(found),
            }
        }
    }

    fn create(
        &mut self,
        remote_url: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<PullRequest, String> {
        let repo = Self::repo(remote_url)?;
        let out = Self::run(&repo, &gh_args::create(&repo, base, head, title, body))?;
        let created: RestPull =
            serde_json::from_str(&out).map_err(|err| format!("无法解析开出的 PR: {err}: {out}"))?;
        if !(created.head.is(&repo, head) && created.base.is(&repo, base)) {
            return Err(format!(
                "开出的 {} 不是 {}/{} 的 {head} 合入 {base}",
                created.html_url, repo.owner, repo.name
            ));
        }
        Ok(created.into())
    }

    fn enable_auto_merge(
        &mut self,
        remote_url: &str,
        pr: &PullRequest,
        head_oid: &str,
        method: Option<MergeMethod>,
    ) -> Result<(), String> {
        let repo = Self::repo(remote_url)?;
        Self::run(
            &repo,
            &gh_args::enable_auto_merge(&repo, pr.number, head_oid, method),
        )
        .map(drop)
    }

    /// Through GraphQL; where that fails, auto-merge through REST and the
    /// merge queue as unknown, with the reason.
    fn merge_state(&mut self, remote_url: &str, pr: &PullRequest) -> Result<MergeState, String> {
        let repo = Self::repo(remote_url)?;
        let graphql = Self::run(&repo, &gh_args::merge_state(&repo, pr.number))
            .and_then(|out| graphql_merge_state(&out));
        let graphql = match graphql {
            Ok(state) => return Ok(state),
            Err(err) => err,
        };
        let auto_merge = Self::run(&repo, &gh_args::pull(&repo, pr.number))
            .and_then(|out| rest_auto_merge(&out))
            .map_err(|rest| format!("GraphQL: {graphql}；REST: {rest}"))?;
        Ok(MergeState {
            auto_merge,
            in_merge_queue: None,
            merge_queue_unknown: Some(graphql),
        })
    }
}

/// The GitHub repository of a remote URL, if it names one.
pub fn github_repo(url: &str) -> Option<GitHubRepo> {
    remote_endpoint(url).map(|(repo, _)| repo)
}

/// The schemes of remote URLs that name a GitHub repository, with the port
/// each connects to when the URL names none.
const SCHEMES: [(&str, u16); 4] = [
    ("https://", 443),
    ("http://", 80),
    ("ssh://", 22),
    ("git://", 9418),
];

/// The repository a remote URL names and the port it connects to, with its
/// scheme, when that is not the default port of the scheme. An scp-like
/// `user@host:owner/repo` names no port.
fn remote_endpoint(url: &str) -> Option<(GitHubRepo, Option<(&'static str, u16)>)> {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    let (host, port, path) = if let Some((scheme, default, rest)) = SCHEMES
        .iter()
        .find_map(|&(scheme, default)| Some((scheme, default, url.strip_prefix(scheme)?)))
    {
        let (authority, path) = rest.split_once('/')?;
        let address = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        let (host, port) = split_port(address)?;
        let port = match port {
            Some(port) => Some(port.parse::<u16>().ok()?).filter(|port| *port != default),
            None => None,
        };
        (host, port.map(|port| (scheme, port)), path)
    } else {
        let (authority, path) = url.split_once(':')?;
        if authority.contains(['/', '[', ']']) || path.starts_with('/') {
            return None;
        }
        let host = authority
            .rsplit_once('@')
            .map_or(authority, |(_, host)| host);
        (host, None, path)
    };
    let mut parts = path.split('/');
    let (owner, name) = (parts.next()?, parts.next()?);
    if host.is_empty() || owner.is_empty() || name.is_empty() || parts.next().is_some() {
        return None;
    }
    let repo = GitHubRepo {
        host: host.to_ascii_lowercase(),
        owner: owner.to_owned(),
        name: name.to_owned(),
    };
    Some((repo, port))
}

/// `host[:port]`, an IPv6 host in brackets; an empty port is no port. `None`
/// when what follows the host is not a port.
fn split_port(address: &str) -> Option<(&str, Option<&str>)> {
    let end = if address.starts_with('[') {
        address.find(']')? + 1
    } else {
        address.find(':').unwrap_or(address.len())
    };
    let (host, rest) = address.split_at(end);
    match rest.strip_prefix(':') {
        None if rest.is_empty() => Some((host, None)),
        Some("") => Some((host, None)),
        Some(port) if port.bytes().all(|b| b.is_ascii_digit()) => Some((host, Some(port))),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::{
        GhCli, GitHubRepo, MergeMethod, RestPull, check_not_fork, check_repository, exact_open,
        gh_args, gh_env, github_repo, graphql_merge_state, own_open, rest_auto_merge,
        same_repository, shown_url, unsupported_endpoint,
    };

    fn repo(host: &str, owner: &str, name: &str) -> GitHubRepo {
        GitHubRepo {
            host: host.to_owned(),
            owner: owner.to_owned(),
            name: name.to_owned(),
        }
    }

    #[test]
    fn github_remotes_name_their_repository() {
        let ours = Some(repo("github.com", "illusion-tech", "data"));
        for url in [
            "https://github.com/illusion-tech/data.git",
            "https://github.com/illusion-tech/data",
            "https://user@github.com/illusion-tech/data/",
            "https://GitHub.com/illusion-tech/data",
            "git@github.com:illusion-tech/data.git",
            "ssh://git@github.com/illusion-tech/data.git",
            "ssh://git@github.com:22/illusion-tech/data",
            "ssh://git@github.com:2222/illusion-tech/data",
            "https://github.com:/illusion-tech/data",
        ] {
            assert_eq!(github_repo(url), ours, "{url}");
        }
        assert_eq!(
            github_repo("ssh://git@[2001:db8::1]:2222/org/data.git"),
            Some(repo("[2001:db8::1]", "org", "data"))
        );
        assert_eq!(
            github_repo("https://ghe.example.com/org/data.git"),
            Some(repo("ghe.example.com", "org", "data"))
        );
        for url in [
            "/srv/git/data.git",
            "C:/repos/data.git",
            "file:///srv/git/data.git",
            "https://github.com/illusion-tech",
            "https://github.com/a/b/c",
            "https://github.com:x/illusion-tech/data",
            "ssh://git@github.com:99999/illusion-tech/data",
            "ssh://git@[2001:db8::1]x/org/data",
            "[2001:db8::1]:org/data",
        ] {
            assert_eq!(github_repo(url), None, "{url}");
        }
    }

    /// A push URL counts as the repository of the fetch URL in any form of
    /// the same GitHub repository on the default ports, and otherwise only
    /// as written: a port that is not the default one proves the same
    /// repository only with the same scheme and port.
    #[test]
    fn push_urls_name_the_repository_of_the_fetch_url() {
        let fetch = "https://github.com/illusion-tech/data.git";
        for same in [
            fetch,
            "git@github.com:illusion-tech/data.git",
            "ssh://git@github.com/Illusion-Tech/Data",
            "ssh://git@github.com:22/illusion-tech/data",
            "https://github.com:443/illusion-tech/data",
            "https://user@github.com/illusion-tech/data/",
        ] {
            assert!(same_repository(same, fetch), "{same}");
        }
        for other in [
            "git@github.com:fork/data.git",
            "https://github.com/illusion-tech/data-fork",
            "https://ghe.example.com/illusion-tech/data",
            "/srv/git/data.git",
            "ssh://git@github.com:2222/illusion-tech/data.git",
            "https://github.com:8443/illusion-tech/data.git",
        ] {
            assert!(!same_repository(other, fetch), "{other}");
        }
        assert!(same_repository("/srv/git/data.git", "/srv/git/data.git"));
        assert!(!same_repository("/srv/git/data.git", "/srv/git/other.git"));

        // Another port of the same host may be another server: the same
        // scheme and port are needed, whatever the slug.
        let ghe = "ssh://git@ghe.example.com:2222/org/data.git";
        assert!(same_repository(
            "ssh://other@GHE.example.com:2222/Org/Data",
            ghe
        ));
        for other in [
            "ssh://git@ghe.example.com:2223/org/data.git",
            "ssh://git@ghe.example.com/org/data.git",
            "git@ghe.example.com:org/data.git",
            "https://ghe.example.com:2222/org/data.git",
            "https://ghe.example.com/org/data.git",
        ] {
            assert!(!same_repository(other, ghe), "{other}");
            assert!(!same_repository(ghe, other), "{other}");
        }
    }

    /// A URL in a message never shows what could authenticate.
    #[test]
    fn shown_urls_leave_out_what_could_authenticate() {
        for (url, shown) in [
            (
                "https://x-access-token:ghp_FAKE@github.com/o/data.git",
                "https://github.com/o/data.git",
            ),
            (
                "https://user:pa/ss@github.com:8443/o/data",
                "https://github.com:8443/o/data",
            ),
            (
                "https://github.com/o/data.git?access_token=FAKE#FAKE",
                "https://github.com/o/data.git",
            ),
            (
                "ssh://git@github.com:2222/o/data.git",
                "ssh://github.com:2222/o/data.git",
            ),
            ("git@github.com:o/data.git", "github.com:o/data.git"),
            ("/srv/git/data.git", "/srv/git/data.git"),
            ("C:/repos/data.git", "C:/repos/data.git"),
        ] {
            assert_eq!(shown_url(url), shown, "{url}");
        }
        let err = GhCli::repo("https://user:FAKE@example.com/a/b/c").unwrap_err();
        assert!(
            !err.contains("FAKE") && err.contains("example.com"),
            "{err}"
        );
    }

    /// An owner or name that could change the REST path is not a GitHub
    /// repository to `gh`.
    #[test]
    fn rest_paths_name_only_the_repository() {
        assert!(GhCli::repo("git@github.com:illusion-tech/laneflow-agent-runs.git").is_ok());
        assert!(GhCli::repo("https://github.com/o/a.b_c-d").is_ok());
        for url in [
            "https://github.com/o/..",
            "https://github.com/o/.",
            "https://github.com/o/data?per_page=1",
            "https://github.com/o/data#x",
            "https://github.com/o%2Fx/data",
            "https://github.com/o/da ta",
        ] {
            let err = GhCli::repo(url).unwrap_err();
            assert!(err.contains("不是 GitHub 仓库"), "{url}: {err}");
        }
        // The API of a host is reached at its default HTTPS endpoint only:
        // HTTPS at its default port and SSH, whose port is only the
        // transport of Git, can be used; any other endpoint may be another
        // service.
        for url in [
            "https://github.com/o/data",
            "https://github.com:443/o/data",
            "HTTPS://github.com/o/data",
            "ssh://git@github.com/o/data",
            "ssh://git@github.com:2222/o/data",
            "git@github.com:o/data.git",
        ] {
            assert!(!unsupported_endpoint(url), "{url}");
        }
        assert!(GhCli::repo("ssh://git@github.com:2222/o/data").is_ok());
        for url in [
            "https://github.com:8443/o/data",
            "https://user:FAKE@ghe.example.com:8443/o/data.git",
            "https://github.com:x/o/data",
            "http://github.com/o/data",
            "http://github.com:80/o/data",
            "http://user:FAKE@github.com:8080/o/data",
            "git://github.com/o/data",
            "git+ssh://git@github.com/o/data",
            "ftp://github.com/o/data",
        ] {
            assert!(unsupported_endpoint(url), "{url}");
            let err = GhCli::repo(url).unwrap_err();
            assert!(
                err.contains("不是默认端口的 HTTPS 地址或 SSH 地址") && !err.contains("FAKE"),
                "{url}: {err}"
            );
        }
        // Local paths name no endpoint; gh refuses them as no GitHub
        // repository.
        for url in [
            "/srv/git/data.git",
            "file:///srv/git/data.git",
            "C:/repos/data",
        ] {
            assert!(!unsupported_endpoint(url), "{url}");
        }
    }

    /// Every `gh` call names the host of the remote, so a `GH_HOST` of
    /// another host in the user's environment cannot redirect it.
    #[test]
    fn every_gh_call_names_the_host_of_the_remote() {
        let data = github_repo("git@github.com:illusion-tech/data.git").unwrap();
        assert_eq!(data.slug(), "github.com/illusion-tech/data");
        let env = gh_env(&data);
        assert!(env.contains(&("GH_HOST", "github.com".to_owned())));
        assert!(env.contains(&("GH_PROMPT_DISABLED", "1".to_owned())));
        let names_host = |args: Vec<String>| {
            let at = |flag: &str| {
                args.iter()
                    .position(|arg| arg == flag)
                    .map(|i| args[i + 1].clone())
            };
            at("--repo").as_deref() == Some("github.com/illusion-tech/data")
                || at("--hostname").as_deref() == Some("github.com")
        };
        assert!(names_host(gh_args::repository(&data)));
        assert!(names_host(gh_args::list_open(&data, "main", "art/x", 1)));
        assert!(names_host(gh_args::create(
            &data, "main", "art/x", "title", "body"
        )));
        assert!(names_host(gh_args::pull(&data, 7)));
        assert!(names_host(gh_args::list_open_from(&data, "art/x", 1)));
        let merge = gh_args::enable_auto_merge(&data, 7, "abc", Some(MergeMethod::Rebase));
        assert!(merge.ends_with(&[
            "--match-head-commit".to_owned(),
            "abc".to_owned(),
            "--rebase".to_owned()
        ]));
        assert!(names_host(merge));
        let probe = gh_args::graphql_probe(&data);
        assert!(probe.contains(&"owner=illusion-tech".to_owned()));
        assert!(names_host(probe));
        let state = gh_args::merge_state(&data, 7);
        assert!(state.contains(&"owner=illusion-tech".to_owned()));
        assert!(state.contains(&"number=7".to_owned()));
        assert!(names_host(state));
    }

    /// The pull request calls are plain REST requests: no `gh pr` command
    /// and no GraphQL, which an environment may close while REST is open.
    #[test]
    fn pull_requests_are_found_and_opened_through_rest() {
        let data = repo("github.com", "illusion-tech", "data");
        let rest = [
            gh_args::repository(&data),
            gh_args::list_open(&data, "main", "art/demo/task-1", 2),
            gh_args::create(&data, "main", "art/demo/task-1", "t", "b"),
            gh_args::pull(&data, 7),
            gh_args::list_open_from(&data, "art/demo/task-1", 1),
        ];
        for args in &rest {
            assert_eq!(args[0], "api", "{args:?}");
            assert!(!args.iter().any(|arg| arg == "graphql"), "{args:?}");
            // `-F` would read `@file` values and convert types.
            assert!(!args.iter().any(|arg| arg == "-F"), "{args:?}");
        }
        assert!(rest[0].ends_with(&["repos/illusion-tech/data".to_owned()]));
        let list = &rest[1];
        let after = |args: &[String], flag: &str| {
            args.iter()
                .position(|arg| arg == flag)
                .map(|i| args[i + 1].clone())
        };
        // With fields and no method, `gh api` would POST.
        assert_eq!(after(list, "--method").as_deref(), Some("GET"));
        assert!(list.contains(&"repos/illusion-tech/data/pulls".to_owned()));
        for field in [
            "state=open",
            "base=main",
            "head=illusion-tech:art/demo/task-1",
            "per_page=100",
            "page=2",
        ] {
            assert!(list.contains(&field.to_owned()), "{list:?}");
        }
        let create = &rest[2];
        assert_eq!(after(create, "--method").as_deref(), Some("POST"));
        for field in ["title=t", "body=b", "head=art/demo/task-1", "base=main"] {
            assert!(create.contains(&field.to_owned()), "{create:?}");
        }
        assert!(rest[3].ends_with(&["repos/illusion-tech/data/pulls/7".to_owned()]));
        // Every base: no base filter.
        let from = &rest[4];
        assert_eq!(after(from, "--method").as_deref(), Some("GET"));
        assert!(from.contains(&"head=illusion-tech:art/demo/task-1".to_owned()));
        assert!(!from.iter().any(|arg| arg.starts_with("base=")), "{from:?}");
    }

    /// A pull request in the REST shape, from `head_repo`'s branch `head`
    /// into `base` of `illusion-tech/data`.
    fn pull(number: u64, head_repo: Option<&str>, head: &str, base: &str) -> RestPull {
        let head_repo = head_repo.map(|name| serde_json::json!({ "full_name": name }));
        serde_json::from_value(serde_json::json!({
            "number": number,
            "html_url": format!("https://github.com/illusion-tech/data/pull/{number}"),
            "head": { "ref": head, "sha": format!("{number:064x}"), "repo": head_repo },
            "base": { "ref": base, "sha": "0", "repo": { "full_name": "illusion-tech/data" } },
        }))
        .unwrap()
    }

    /// The `head=<owner>:<branch>` filter also takes a branch of the same
    /// name in another repository of the owner: only the repository's own
    /// branch counts, into the base asked for, and never by its position.
    #[test]
    fn pull_requests_are_matched_by_their_head_repository() {
        let data = repo("github.com", "illusion-tech", "data");
        let branch = "art/demo/task-1";
        let fork = || pull(5, Some("illusion-tech/data-fork"), branch, "main");
        let own = || pull(7, Some("Illusion-Tech/Data"), branch, "main");

        // The fork comes first, the repository's own pull request next.
        let found = exact_open(vec![fork(), own()], &data, "main", branch)
            .unwrap()
            .unwrap();
        assert_eq!(found.number, 7);
        assert_eq!(found.head_sha, Some(format!("{:064x}", 7)));
        // Only the fork: nothing to reuse.
        assert_eq!(exact_open(vec![fork()], &data, "main", branch), Ok(None));
        // A fork that is gone, another branch, another base: none of them.
        for other in [
            pull(6, None, branch, "main"),
            pull(8, Some("illusion-tech/data"), "art/demo/task-10", "main"),
            pull(9, Some("illusion-tech/data"), branch, "release"),
        ] {
            assert_eq!(exact_open(vec![other], &data, "main", branch), Ok(None));
        }
        // Two of its own into the same base cannot be told apart.
        let two = exact_open(vec![own(), own()], &data, "main", branch).unwrap_err();
        assert!(two.contains("pull/7"), "{two}");

        // Before an update every base counts, still only from its own branch.
        let affected = own_open(
            vec![
                fork(),
                own(),
                pull(9, Some("illusion-tech/data"), branch, "release"),
                pull(6, None, branch, "main"),
            ],
            &data,
            branch,
        );
        let found: Vec<(&str, u64)> = affected
            .iter()
            .map(|(base, pr)| (base.as_str(), pr.number))
            .collect();
        assert_eq!(found, [("main", 7), ("release", 9)]);
    }

    #[test]
    fn the_repository_check_reads_its_name_and_push_access() {
        let data = repo("github.com", "illusion-tech", "data");
        for ok in [
            r#"{"full_name":"illusion-tech/data","permissions":{"push":true}}"#,
            r#"{"full_name":"Illusion-Tech/Data","permissions":{"push":true}}"#,
            // Without permissions in the answer the push decides.
            r#"{"full_name":"illusion-tech/data"}"#,
            r#"{"full_name":"illusion-tech/data","permissions":{}}"#,
        ] {
            assert_eq!(check_repository(&data, ok, true), Ok(()), "{ok}");
        }
        let read_only = r#"{"full_name":"illusion-tech/data","permissions":{"push":false}}"#;
        let denied = check_repository(&data, read_only, true).unwrap_err();
        assert!(denied.contains("推送权限"), "{denied}");
        // Reading back a pull request needs no push access.
        assert_eq!(check_repository(&data, read_only, false), Ok(()));
        for write in [true, false] {
            let moved =
                check_repository(&data, r#"{"full_name":"other/data"}"#, write).unwrap_err();
            assert!(moved.contains("other/data"), "{moved}");
            assert!(check_repository(&data, "{}", write).is_err());
            assert!(check_repository(&data, "not json", write).is_err());
        }

        // Pull requests are listed only for a repository that GitHub says
        // is not a fork.
        assert_eq!(
            check_not_fork(&data, r#"{"full_name":"illusion-tech/data","fork":false}"#),
            Ok(())
        );
        for answer in [
            r#"{"full_name":"illusion-tech/data","fork":true,"parent":{"full_name":"up/data"}}"#,
            r#"{"full_name":"illusion-tech/data"}"#,
            "not json",
        ] {
            let err = check_not_fork(&data, answer).unwrap_err();
            assert!(
                err.contains("github.com/illusion-tech/data"),
                "{answer}: {err}"
            );
        }
    }

    /// The merge queue is `None`, never `false`, when the answer does not
    /// say; auto-merge is read from either API.
    #[test]
    fn merge_states_never_guess_the_merge_queue() {
        let state = graphql_merge_state(
            r#"{"data":{"repository":{"pullRequest":{"isInMergeQueue":true,"autoMergeRequest":null}}}}"#,
        )
        .unwrap();
        assert_eq!(
            (
                state.auto_merge,
                state.in_merge_queue,
                state.merge_queue_unknown
            ),
            (false, Some(true), None)
        );
        let state = graphql_merge_state(
            r#"{"data":{"repository":{"pullRequest":{"isInMergeQueue":false,"autoMergeRequest":{"enabledAt":"x"}}}}}"#,
        )
        .unwrap();
        assert_eq!(
            (state.auto_merge, state.in_merge_queue),
            (true, Some(false))
        );
        let state = graphql_merge_state(
            r#"{"data":{"repository":{"pullRequest":{"autoMergeRequest":null}}}}"#,
        )
        .unwrap();
        assert_eq!(state.in_merge_queue, None);
        assert!(state.merge_queue_unknown.is_some());
        for unusable in [
            r#"{"data":{"repository":{"pullRequest":null}}}"#,
            r#"{"data":{"repository":{"pullRequest":{"isInMergeQueue":false}}}}"#,
            "not json",
        ] {
            assert!(graphql_merge_state(unusable).is_err(), "{unusable}");
        }
        assert_eq!(
            rest_auto_merge(r#"{"number":7,"auto_merge":null}"#),
            Ok(false)
        );
        assert_eq!(
            rest_auto_merge(r#"{"number":7,"auto_merge":{"merge_method":"rebase"}}"#),
            Ok(true)
        );
        assert!(rest_auto_merge(r#"{"number":7}"#).is_err());
    }
}
