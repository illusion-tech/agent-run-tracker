//! Publishing the records of a work item or of a Run to the remote of the
//! data repository (`art publish`).
//!
//! The working tree of the data repository is shared: several agents may
//! write to it at once, and it holds records that are not published yet.
//! Publishing never changes its branch, index or files. The selected files
//! are read once and compared with the baseline branch of the remote; the
//! files that differ are copied into a temporary worktree of that branch,
//! where the full validation and the baseline check (`art validate --base`)
//! run before anything leaves the machine. A change that rewrites a
//! published record is refused.
//!
//! `git` pushes and [`Forge`] opens the pull request and turns on its
//! auto-merge; [`GhCli`] calls `gh`. Both use the credentials the user
//! already has: ART reads no token.

use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::baseline::{check_against_base, extends, git, git_text, records};
use crate::layout::{ReadLayout, is_pr_source, repo_sources, repos_dir};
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
pub struct Request<'a> {
    /// The data root, the directory that holds `data/v1`.
    pub root: &'a Path,
    /// The dataset key, as `repo_key` resolved it.
    pub dataset: &'a str,
    pub unit: Unit,
    pub via: Via,
    /// Turn on auto-merge for the pull request (`Via::Pr` only).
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
}

/// Opens pull requests and turns on their auto-merge, with the login the
/// user already has.
pub trait Forge {
    /// Fails when the forge of `remote_url` cannot be used.
    fn check(&mut self, remote_url: &str) -> Result<(), String>;
    /// The open pull request from branch `head` into `base`, if any.
    fn find_open(
        &mut self,
        remote_url: &str,
        base: &str,
        head: &str,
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
    /// Turn on auto-merge for `pr`, bound to the commit `head_oid`.
    fn enable_auto_merge(
        &mut self,
        remote_url: &str,
        pr: &PullRequest,
        head_oid: &str,
        method: Option<MergeMethod>,
    ) -> Result<(), String>;
}

/// The kind of a published file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    Run,
    Pr,
    Task,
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

#[derive(Debug, Serialize)]
pub struct PublishedFile {
    /// The path relative to the data root, with `/` between its parts.
    pub path: String,
    pub kind: FileKind,
    pub status: FileStatus,
}

#[derive(Debug, Serialize)]
pub struct PullRequestReport {
    pub number: u64,
    pub url: String,
    /// Whether this publication opened it; `false` when it reused one.
    pub created: bool,
    pub auto_merge: bool,
}

/// What a publication did, or would do in a dry run.
#[derive(Debug, Serialize)]
pub struct Report {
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pull_request: Option<PullRequestReport>,
}

impl Report {
    /// Whether any file differs from the baseline.
    pub fn has_changes(&self) -> bool {
        self.files
            .iter()
            .any(|file| file.status != FileStatus::Unchanged)
    }
}

/// A file of the unit, read once.
struct Selected {
    rel: String,
    kind: FileKind,
    bytes: Vec<u8>,
}

/// Publish `request`. Validation errors are rule violations of the records
/// or of the request; runtime errors come from Git, the forge or the disk.
pub fn publish(request: &Request<'_>, forge: &mut dyn Forge) -> Result<Report, WriteError> {
    let runtime = WriteError::Runtime;
    if request.auto_merge && request.via != Via::Pr {
        return Err(WriteError::Validation(
            "--auto-merge 只用于 --via pr".to_owned(),
        ));
    }
    if request.merge_method.is_some() && !request.auto_merge {
        return Err(WriteError::Validation(
            "--merge-method 只与 --auto-merge 一起使用".to_owned(),
        ));
    }
    check_name(request.remote, "远端")?;
    if let Some(branch) = request.base_branch {
        check_name(branch, "基线分支")?;
    }
    match &request.unit {
        Unit::Task(task) => {
            parse_work_item(task).map_err(WriteError::Validation)?;
            let datasets = Datasets::load(request.root).map_err(WriteError::Validation)?;
            if let Some(violation) = work_item_violation(datasets.as_ref(), request.dataset, task) {
                return Err(WriteError::Validation(violation.to_string()));
            }
        }
        Unit::Run(run) => validate_run_id(run).map_err(WriteError::Validation)?,
    }

    let selected = select(request.root, request.dataset, &request.unit)?;
    let location = git_text(
        request.root,
        &["rev-parse", "--show-toplevel", "--show-prefix"],
    )
    .map_err(|err| {
        WriteError::Runtime(format!(
            "数据仓目录 {} 不在 Git 工作树中: {err}",
            request.root.display()
        ))
    })?;
    let mut lines = location.lines();
    let top = PathBuf::from(lines.next().unwrap_or_default());
    let prefix = lines.next().unwrap_or_default().to_owned();

    let remote_url = git_text(&top, &["remote", "get-url", request.remote])
        .map_err(|err| runtime(format!("数据仓没有远端 `{}`: {err}", request.remote)))?
        .trim()
        .to_owned();
    let base_branch = match request.base_branch {
        Some(branch) => branch.to_owned(),
        None => default_branch(&top, request.remote)?,
    };
    let tracking = format!("refs/remotes/{}/{base_branch}", request.remote);
    let (base, base_current) = if request.dry_run {
        // A dry run writes nothing, not even a remote-tracking branch.
        let local = rev_parse(&top, &tracking).ok_or_else(|| {
            runtime(format!(
                "本地没有 {}/{base_branch}：先 `git fetch {}`，或去掉 --dry-run",
                request.remote, request.remote
            ))
        })?;
        let remote = remote_branch(&top, request.remote, &base_branch)?;
        let current = remote.as_deref() == Some(local.as_str());
        (local, Some(current))
    } else {
        git(
            &top,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                request.remote,
                &format!("+refs/heads/{base_branch}:{tracking}"),
            ],
        )
        .map_err(runtime)?;
        let base = rev_parse(&top, &tracking)
            .ok_or_else(|| runtime(format!("无法解析 {}/{base_branch}", request.remote)))?;
        (base, None)
    };

    let mut files = Vec::with_capacity(selected.len());
    let mut rewritten = Vec::new();
    for file in &selected {
        let status = compare(&top, &base, &prefix, file)?;
        match status {
            Some(status) => files.push(PublishedFile {
                path: file.rel.clone(),
                kind: file.kind,
                status,
            }),
            None => rewritten.push(format!(
                "{}: 基线中的记录被改写或删除，文件不再以基线中的记录开头 (run_record_rewritten)",
                file.rel
            )),
        }
    }
    if !rewritten.is_empty() {
        return Err(WriteError::Validation(format!(
            "发布会改写已发布的记录，已停止：\n- {}",
            rewritten.join("\n- ")
        )));
    }

    let (task, run) = match &request.unit {
        Unit::Task(task) => (Some(task.clone()), None),
        Unit::Run(run) => (None, Some(run.clone())),
    };
    let branch = match request.via {
        Via::Pr => {
            let name = unit_branch(request.dataset, &request.unit);
            git(&top, &["check-ref-format", &format!("refs/heads/{name}")]).map_err(|_| {
                WriteError::Validation(format!("分支名 `{name}` 不是合法的 Git 分支名"))
            })?;
            name
        }
        Via::Push => base_branch.clone(),
    };
    let mut report = Report {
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
    };
    if request.dry_run || !report.has_changes() {
        return Ok(report);
    }
    if request.via == Via::Pr {
        forge.check(&remote_url).map_err(runtime)?;
    }

    let worktree = TempWorktree::add(&top, &base)?;
    let data_root = if prefix.is_empty() {
        worktree.path.clone()
    } else {
        worktree.path.join(&prefix)
    };
    let mut paths = Vec::new();
    for (file, published) in selected.iter().zip(&report.files) {
        if published.status == FileStatus::Unchanged {
            continue;
        }
        let dest = data_root.join(&file.rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)
                .map_err(|err| runtime(format!("创建 {} 失败: {err}", parent.display())))?;
        }
        fs::write(&dest, &file.bytes)
            .map_err(|err| runtime(format!("写入 {} 失败: {err}", dest.display())))?;
        paths.push(format!("{prefix}{}", file.rel));
    }
    let mut add = vec!["--literal-pathspecs", "add", "--"];
    add.extend(paths.iter().map(String::as_str));
    git(&worktree.path, &add).map_err(runtime)?;

    // The commit holds the baseline and these files only: check it as the
    // data repository's CI would.
    let mut validation = validate_data_repo(&data_root).map_err(runtime)?;
    let check = check_against_base(&data_root, &base).map_err(runtime)?;
    validation.errors.extend(check.violations);
    if !validation.errors.is_empty() {
        return Err(WriteError::Validation(format!(
            "发布前校验失败，未推送：\n- {}",
            validation.errors.join("\n- ")
        )));
    }

    let title = format!(
        "data({}): record {}",
        request.dataset,
        unit_name(&request.unit)
    );
    let body = message_body(&request.unit, &report.files);
    git(
        &worktree.path,
        &["commit", "--quiet", "-m", &title, "-m", &body],
    )
    .map_err(runtime)?;
    let commit = git_text(&worktree.path, &["rev-parse", "HEAD"])
        .map_err(runtime)?
        .trim()
        .to_owned();

    match request.via {
        Via::Push => {
            git(
                &worktree.path,
                &[
                    "push",
                    "--quiet",
                    request.remote,
                    &format!("HEAD:refs/heads/{base_branch}"),
                ],
            )
            .map_err(|err| {
                runtime(format!(
                    "推送到 {}/{base_branch} 失败（基线可能已更新，或没有推送权限；没有权限时改从 fork 手工提交）: {err}",
                    request.remote
                ))
            })?;
        }
        Via::Pr => {
            // A branch of the unit is replaced only if it is still what was
            // read just now, so a concurrent publication is never lost.
            let expected = remote_branch(&top, request.remote, &branch)?.unwrap_or_default();
            git(
                &worktree.path,
                &[
                    "push",
                    "--quiet",
                    &format!("--force-with-lease=refs/heads/{branch}:{expected}"),
                    request.remote,
                    &format!("HEAD:refs/heads/{branch}"),
                ],
            )
            .map_err(|err| {
                runtime(format!(
                    "推送分支 {branch} 失败（没有推送权限时改从 fork 手工提交）: {err}"
                ))
            })?;
        }
    }
    report.published = true;
    report.commit = Some(commit.clone());

    if request.via == Via::Pr {
        let (pr, created) = match forge
            .find_open(&remote_url, &base_branch, &branch)
            .map_err(runtime)?
        {
            Some(pr) => (pr, false),
            None => (
                forge
                    .create(&remote_url, &base_branch, &branch, &title, &body)
                    .map_err(runtime)?,
                true,
            ),
        };
        if request.auto_merge {
            forge
                .enable_auto_merge(&remote_url, &pr, &commit, request.merge_method)
                .map_err(|err| {
                    runtime(format!(
                        "已推送 {commit} 并开出 {}，但未能打开自动合并（没有合并队列时须给出 --merge-method）: {err}",
                        pr.url
                    ))
                })?;
        }
        report.pull_request = Some(PullRequestReport {
            number: pr.number,
            url: pr.url,
            created,
            auto_merge: request.auto_merge,
        });
    }
    Ok(report)
}

fn check_name(name: &str, what: &str) -> Result<(), WriteError> {
    if name.is_empty() || name.starts_with('-') {
        return Err(WriteError::Validation(format!(
            "{what} `{name}` 不是合法的名称"
        )));
    }
    Ok(())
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
        if file.status == FileStatus::Unchanged {
            continue;
        }
        let status = match file.status {
            FileStatus::Added => "added",
            FileStatus::Appended => "appended",
            FileStatus::Updated => "updated",
            FileStatus::Unchanged => "unchanged",
        };
        body.push_str(&format!("\n- `{}` ({status})", file.path));
    }
    body
}

/// The files of `unit` in `dataset`, read once.
fn select(root: &Path, dataset: &str, unit: &Unit) -> Result<Vec<Selected>, WriteError> {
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
    let mut layout = ReadLayout::new(&repos);
    let sources = repo_sources(&mut layout, Some(&dir))
        .map_err(|err| WriteError::Runtime(err.into_message()))?;
    let read = |path: &Path| {
        fs::read(path)
            .map_err(|err| WriteError::Runtime(format!("读取 {} 失败: {err}", path.display())))
    };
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
        let (ended, links) = run_state(&bytes);
        if let Unit::Task(task) = unit
            && !links.contains(task)
        {
            continue;
        }
        let rel = relative(root, path)?;
        if !ended {
            return Err(WriteError::Validation(format!(
                "{rel}: Run 尚未结束，结束后再发布 (run_not_ended)"
            )));
        }
        if links.is_empty() {
            return Err(WriteError::Validation(format!(
                "{rel}: Run 没有关联任何工作项；先用 `art run link-task` 关联 (run_without_work_item)"
            )));
        }
        selected.push(Selected {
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
            let kind = if is_pr_source(path, &value) {
                FileKind::Pr
            } else {
                FileKind::Task
            };
            selected.push(Selected {
                rel: relative(root, path)?,
                kind,
                bytes,
            });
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
fn run_state(bytes: &[u8]) -> (bool, Vec<String>) {
    let mut ended = false;
    let mut links = Vec::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        let Ok(value) = serde_json::from_slice::<Value>(line) else {
            continue;
        };
        match value.get("event_type").and_then(Value::as_str) {
            Some("run_ended") => ended = true,
            Some("task_linked") => {
                if let Some(task) = value.get("task_id").and_then(Value::as_str) {
                    links.push(task.to_owned());
                }
            }
            _ => {}
        }
    }
    (ended, links)
}

/// `path` relative to `root`, with `/` between its parts.
fn relative(root: &Path, path: &Path) -> Result<String, WriteError> {
    let rel = path.strip_prefix(root).map_err(|_| {
        WriteError::Runtime(format!(
            "{} 不在数据仓 {} 下",
            path.display(),
            root.display()
        ))
    })?;
    let mut parts = Vec::new();
    for component in rel.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_str().ok_or_else(|| {
                WriteError::Runtime(format!("{} 的路径无法表示为 UTF-8", path.display()))
            })?),
            _ => {
                return Err(WriteError::Runtime(format!(
                    "{} 不是数据仓内的规范路径",
                    path.display()
                )));
            }
        }
    }
    Ok(parts.join("/"))
}

/// How `file` differs from the baseline commit `base`; `None` when it
/// rewrites records the baseline holds.
fn compare(
    top: &Path,
    base: &str,
    prefix: &str,
    file: &Selected,
) -> Result<Option<FileStatus>, WriteError> {
    let path = format!("{prefix}{}", file.rel);
    let entry = git(
        top,
        &[
            "--literal-pathspecs",
            "ls-tree",
            "--full-tree",
            "-z",
            base,
            "--",
            &path,
        ],
    )
    .map_err(WriteError::Runtime)?;
    // `<mode> <type> <oid>\t<path>`
    let Some(meta) = entry
        .split(|byte| *byte == b'\t')
        .next()
        .filter(|m| !m.is_empty())
    else {
        return Ok(Some(FileStatus::Added));
    };
    let meta = String::from_utf8_lossy(meta);
    if !meta.starts_with("100644 ") && !meta.starts_with("100755 ") {
        return Err(WriteError::Validation(format!(
            "{}: 基线中的这个路径不是普通文件",
            file.rel
        )));
    }
    let held = git(top, &["cat-file", "--filters", &format!("{base}:{path}")])
        .map_err(WriteError::Runtime)?;
    if records(&held) == records(&file.bytes) {
        return Ok(Some(FileStatus::Unchanged));
    }
    Ok(match file.kind {
        FileKind::Run if extends(&held, &file.bytes) => Some(FileStatus::Appended),
        FileKind::Run => None,
        // `sync pr` and `sync task` rewrite their records in place.
        FileKind::Pr | FileKind::Task => Some(FileStatus::Updated),
    })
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

fn rev_parse(top: &Path, name: &str) -> Option<String> {
    git_text(
        top,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{name}^{{commit}}"),
        ],
    )
    .ok()
    .map(|oid| oid.trim().to_owned())
    .filter(|oid| !oid.is_empty())
}

/// A detached worktree of the data repository in the system temporary
/// directory, removed when dropped.
struct TempWorktree {
    top: PathBuf,
    path: PathBuf,
}

impl TempWorktree {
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

/// [`Forge`] through the GitHub CLI `gh`, with the login it already has.
pub struct GhCli;

impl GhCli {
    fn run(args: &[&str]) -> Result<String, String> {
        let output = Command::new("gh")
            .args(args)
            .env("GH_PROMPT_DISABLED", "1")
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
        let command = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
        Err(format!("gh {command} 失败: {}", stderr.trim()))
    }

    fn repo(remote_url: &str) -> Result<(String, String), String> {
        github_repo(remote_url).ok_or_else(|| {
            format!("远端 {remote_url} 不是 GitHub 仓库；--via pr 只支持 GitHub，可改用 --via push")
        })
    }
}

impl Forge for GhCli {
    fn check(&mut self, remote_url: &str) -> Result<(), String> {
        let (host, _) = Self::repo(remote_url)?;
        Self::run(&["auth", "status", "--hostname", &host])
            .map(drop)
            .map_err(|err| format!("gh 未登录 {host}: {err}"))
    }

    fn find_open(
        &mut self,
        remote_url: &str,
        base: &str,
        head: &str,
    ) -> Result<Option<PullRequest>, String> {
        let (_, repo) = Self::repo(remote_url)?;
        let out = Self::run(&[
            "pr",
            "list",
            "--repo",
            &repo,
            "--base",
            base,
            "--head",
            head,
            "--state",
            "open",
            "--json",
            "number,url",
            "--limit",
            "10",
        ])?;
        let found: Vec<PullRequest> = serde_json::from_str(&out)
            .map_err(|err| format!("无法解析 gh pr list 的输出: {err}"))?;
        Ok(found.into_iter().next())
    }

    fn create(
        &mut self,
        remote_url: &str,
        base: &str,
        head: &str,
        title: &str,
        body: &str,
    ) -> Result<PullRequest, String> {
        let (_, repo) = Self::repo(remote_url)?;
        let out = Self::run(&[
            "pr", "create", "--repo", &repo, "--base", base, "--head", head, "--title", title,
            "--body", body,
        ])?;
        let url = out
            .lines()
            .map(str::trim)
            .rfind(|line| line.starts_with("http"))
            .ok_or_else(|| format!("gh pr create 没有输出 PR 地址: {out}"))?
            .to_owned();
        let number = url
            .rsplit('/')
            .next()
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| format!("无法从 {url} 读出 PR 编号"))?;
        Ok(PullRequest { number, url })
    }

    fn enable_auto_merge(
        &mut self,
        remote_url: &str,
        pr: &PullRequest,
        head_oid: &str,
        method: Option<MergeMethod>,
    ) -> Result<(), String> {
        let (_, repo) = Self::repo(remote_url)?;
        let number = pr.number.to_string();
        let mut args = vec![
            "pr",
            "merge",
            &number,
            "--repo",
            &repo,
            "--auto",
            "--match-head-commit",
            head_oid,
        ];
        match method {
            Some(MergeMethod::Merge) => args.push("--merge"),
            Some(MergeMethod::Rebase) => args.push("--rebase"),
            Some(MergeMethod::Squash) => args.push("--squash"),
            None => {}
        }
        Self::run(&args).map(drop)
    }
}

/// The host and the repository argument of `gh --repo` for a GitHub remote
/// URL: `OWNER/REPO` on github.com, `HOST/OWNER/REPO` elsewhere.
pub fn github_repo(url: &str) -> Option<(String, String)> {
    let url = url.trim().trim_end_matches('/');
    let url = url.strip_suffix(".git").unwrap_or(url);
    let (host, path) = if let Some(rest) = ["https://", "http://", "ssh://", "git://"]
        .iter()
        .find_map(|scheme| url.strip_prefix(scheme))
    {
        let (authority, path) = rest.split_once('/')?;
        let host = authority.rsplit('@').next()?;
        let host = host.split(':').next()?;
        (host, path)
    } else {
        // scp-like `user@host:owner/repo`
        let (authority, path) = url.split_once(':')?;
        if authority.contains('/') || path.starts_with('/') {
            return None;
        }
        (authority.rsplit('@').next()?, path)
    };
    let mut parts = path.split('/');
    let (owner, repo) = (parts.next()?, parts.next()?);
    if host.is_empty() || owner.is_empty() || repo.is_empty() || parts.next().is_some() {
        return None;
    }
    let slug = if host.eq_ignore_ascii_case("github.com") {
        format!("{owner}/{repo}")
    } else {
        format!("{host}/{owner}/{repo}")
    };
    Some((host.to_owned(), slug))
}

#[cfg(test)]
mod tests {
    use super::github_repo;

    #[test]
    fn github_remotes_name_their_repository() {
        let ours = Some(("github.com".to_owned(), "illusion-tech/data".to_owned()));
        for url in [
            "https://github.com/illusion-tech/data.git",
            "https://github.com/illusion-tech/data",
            "https://user@github.com/illusion-tech/data/",
            "git@github.com:illusion-tech/data.git",
            "ssh://git@github.com/illusion-tech/data.git",
            "ssh://git@github.com:22/illusion-tech/data",
        ] {
            assert_eq!(github_repo(url), ours, "{url}");
        }
        assert_eq!(
            github_repo("https://ghe.example.com/org/data.git"),
            Some((
                "ghe.example.com".to_owned(),
                "ghe.example.com/org/data".to_owned()
            ))
        );
        for url in [
            "/srv/git/data.git",
            "C:/repos/data.git",
            "file:///srv/git/data.git",
            "https://github.com/illusion-tech",
            "https://github.com/a/b/c",
        ] {
            assert_eq!(github_repo(url), None, "{url}");
        }
    }
}
