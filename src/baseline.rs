//! Checking a data repository against a Git baseline.
//!
//! Run JSONL is append-only (architecture §6.1): the writer skips an
//! identical record and never rewrites one. That holds where the writer
//! runs, but a data repository receives Git commits. Against a baseline
//! commit, [`check_against_base`] requires that every Run file and every PR
//! or task record under `data/v1` that the commit holds is still at its
//! path, and that a Run file still begins with the records the commit held.
//! PR and task records may change, since `sync pr` and `sync task` rewrite
//! them in place. Files the commit does not hold are left to the full
//! validation. The declaration of the datasets (`data/v1/datasets.json`)
//! decides what the data repository accepts, so any change to it, added,
//! edited or removed, is no appended data.
//!
//! The working tree is compared, not a commit, so a check before committing
//! sees what would be committed. Git decides which files changed, from the
//! index as `git diff-index` does, and reads the baseline content as a
//! checkout would write it (`git cat-file --filters`), so content filters
//! apply to both sides alike. Line ends are compared as records are read:
//! the CR before an LF belongs to no record, so a file the writer extended
//! with LF after a CRLF checkout, or whose line ends Git converted, still
//! holds its records. As in the full validation, a Run file is a regular
//! file whose name ends in `.jsonl` and a record is one whose name ends in
//! `.json`; other entries are not held.

mod archives;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::work_item::DATASETS_FILE;

/// The outcome of [`check_against_base`].
#[derive(Debug)]
pub struct BaseCheck {
    /// The full object name of the baseline commit.
    pub base_oid: String,
    /// One message per violation, naming the file and ending in its code.
    pub violations: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Run,
    Record,
}

impl Kind {
    fn of(path: &str) -> Option<Self> {
        match Path::new(path).extension().and_then(|ext| ext.to_str()) {
            Some("jsonl") => Some(Self::Run),
            Some("json") => Some(Self::Record),
            _ => None,
        }
    }

    fn noun(self) -> &'static str {
        match self {
            Self::Run => " Run 文件",
            Self::Record => "记录文件",
        }
    }

    fn removed(self) -> &'static str {
        match self {
            Self::Run => "run_file_removed",
            Self::Record => "record_file_removed",
        }
    }
}

/// Compare the data repository at `root` with the commit that `rev` names.
///
/// Fails, and never passes, when `rev` names no commit, `root` is not in a
/// Git working tree, or Git cannot answer.
pub fn check_against_base(root: &Path, rev: &str) -> Result<BaseCheck, String> {
    // A revision is never read as an option.
    if rev.is_empty() || rev.starts_with('-') {
        return Err(format!("基线 `{rev}` 不是修订名"));
    }
    let location = git_text(root, &["rev-parse", "--show-toplevel", "--show-prefix"])
        .map_err(|err| format!("数据仓目录 {} 不在 Git 工作树中: {err}", root.display()))?;
    let mut lines = location.lines();
    let top = PathBuf::from(lines.next().unwrap_or_default());
    let prefix = lines.next().unwrap_or_default().to_owned();

    let base_oid = git_text(
        root,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .map_err(|err| format!("基线 `{rev}` 无法解析为提交: {err}"))?
    .trim()
    .to_owned();

    // Git emits top-relative paths. A task archive may live outside data/v1
    // but still inside this data root. Never hold unrelated files there.
    let data = format!("{prefix}data/v1");
    let raw = git(
        root,
        &[
            "--literal-pathspecs",
            "diff-index",
            "--no-renames",
            "-z",
            &base_oid,
            "--",
            ".",
        ],
    )?;

    let declaration = format!("{prefix}{DATASETS_FILE}");
    let mut violations = Vec::new();
    let archives = archives::for_diff(root, &prefix, &base_oid, &raw, &mut violations)?;
    let mut fields = raw.split(|byte| *byte == 0);
    while let Some(meta) = fields.next().filter(|meta| !meta.is_empty()) {
        let meta = std::str::from_utf8(meta)
            .map_err(|err| format!("git diff-index 输出不是 UTF-8: {err}"))?;
        let path = fields
            .next()
            .ok_or_else(|| "git diff-index 输出不完整".to_owned())?;
        let path = match std::str::from_utf8(path) {
            Ok(path) => path,
            Err(_) if !path.starts_with(data.as_bytes()) => continue,
            Err(err) => return Err(format!("git diff-index 输出的路径不是 UTF-8: {err}")),
        };
        let file = Path::new(path);
        if !file.starts_with(&data) && !archives.holds(file) && !archives.entry(file) {
            continue;
        }
        // `:<base mode> <current mode> <base oid> <current oid> <status>`
        let parts: Vec<&str> = meta.trim_start_matches(':').split(' ').collect();
        let [base_mode, _, _, _, status] = parts.as_slice() else {
            return Err(format!("无法识别 git diff-index 输出: {meta}"));
        };
        let shown = root.join(path.strip_prefix(prefix.as_str()).unwrap_or(path));
        if archives.entry(file) && *status == "D" {
            violations.push(format!(
                "{}: 基线归档入口未被 Git 跟踪 (record_file_removed)",
                shown.display()
            ));
        }
        let Some(kind) = Kind::of(path) else {
            continue;
        };
        if !matches!(*status, "A" | "D" | "M" | "T") {
            return Err(format!(
                "{}: 状态 {status} 无法对照基线核对，例如存在未解决的合并冲突",
                shown.display()
            ));
        }
        // The declaration of the datasets decides what the data repository
        // accepts: a change to it is no added data.
        if path == declaration {
            let same = *status == "M"
                && records(&git(
                    &top,
                    &["cat-file", "--filters", &format!("{base_oid}:{path}")],
                )?) == records(
                    &fs::read(top.join(path))
                        .map_err(|err| format!("读取 {} 失败: {err}", shown.display()))?,
                );
            if !same {
                violations.push(format!(
                    "{}: 数据集声明与基线不同，声明的变更不是追加的数据 (datasets_changed)",
                    shown.display()
                ));
            }
            continue;
        }
        // Files the baseline does not hold.
        if *status == "A" {
            continue;
        }
        // Only regular files of the baseline are held.
        if !matches!(*base_mode, "100644" | "100755") {
            continue;
        }
        let noun = kind.noun();
        let code = kind.removed();
        match *status {
            // A file the index does not hold would not be committed, even
            // when it is still on disk.
            "D" if fs::symlink_metadata(top.join(path)).is_ok() => violations.push(format!(
                "{}: 基线中的{noun}在原路径未被 Git 跟踪 ({code})",
                shown.display()
            )),
            "D" => violations.push(format!(
                "{}: 基线中的{noun}已不在原路径 ({code})",
                shown.display()
            )),
            "T" => violations.push(format!(
                "{}: 基线中的{noun}在原路径已不是普通文件 ({code})",
                shown.display()
            )),
            _ if kind == Kind::Run => {
                let base = git(
                    &top,
                    &["cat-file", "--filters", &format!("{base_oid}:{path}")],
                )?;
                let current = fs::read(top.join(path))
                    .map_err(|err| format!("读取 {} 失败: {err}", shown.display()))?;
                if !extends(&base, &current) {
                    violations.push(format!(
                        "{}: 基线中的记录被改写或删除，文件不再以基线中的记录开头 (run_record_rewritten)",
                        shown.display()
                    ));
                } else if added_events(&base, &current)
                    .any(|e| crate::registration::fact(&e).is_some())
                {
                    violations.push(format!(
                        "{}: 已有 Run 不能事后追加登记身份 (late_run_registration)",
                        shown.display()
                    ));
                } else if adds_root_declaration(&base, &current) {
                    violations.push(format!(
                        "{}: 已有 Run 不能事后追加启动声明 (late_root_declaration)",
                        shown.display()
                    ));
                }
            }
            _ if crate::store::links::named(file) => {
                let base = git(
                    &top,
                    &["cat-file", "--filters", &format!("{base_oid}:{path}")],
                )?;
                let current = fs::read(top.join(path)).map_err(|_| "links_read_failed")?;
                if !crate::store::links::extends(&base, &current) {
                    violations.push("link_record_rewritten".into());
                }
            }
            // `sync pr` and `sync task` update records in place.
            _ => {}
        }
    }
    Ok(BaseCheck {
        base_oid,
        violations,
    })
}

/// A new root declaration or registration can only ship with a new Run.
/// The full validator handles malformed records.
fn added_events<'a>(
    base: &[u8],
    current: &'a [u8],
) -> impl Iterator<Item = crate::schema::EventEnvelope> + 'a {
    let previous = base.split_inclusive(|b| *b == b'\n').count();
    current
        .split(|b| *b == b'\n')
        .skip(previous)
        .filter_map(|line| serde_json::from_slice(line).ok())
}
fn adds_root_declaration(base: &[u8], current: &[u8]) -> bool {
    use crate::schema::{EventPayload, ExecutionFact};
    added_events(base, current).any(|event| {
        matches!(
            event.payload,
            EventPayload::ExecutionEvidence {
                fact: ExecutionFact::RootRuntimeDeclared(_),
            }
        )
    })
}

/// Whether `current` holds the records of `base` and only adds to them.
///
/// Records are read line by line, so the CR that ends a line belongs to no
/// record and is dropped on both sides: the writer appends lines ending in
/// LF to a file that a checkout may have written with CRLF, and Git may
/// convert either on the way. A CR that ends `base` is a line end whose LF
/// has not been written yet.
pub(crate) fn extends(base: &[u8], current: &[u8]) -> bool {
    let mut base = records(base);
    if base.last() == Some(&b'\r') {
        base.pop();
    }
    records(current).starts_with(&base)
}

/// `bytes` without the CR of each CRLF.
pub(crate) fn records(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    for (i, &byte) in bytes.iter().enumerate() {
        if byte != b'\r' || bytes.get(i + 1) != Some(&b'\n') {
            out.push(byte);
        }
    }
    out
}

pub(crate) fn git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    run_git(Command::new("git"), dir, args)
}

/// Object reads during a publication preview must not populate a partial
/// clone. Keep this policy off commands that intentionally query remote refs.
#[derive(Clone, Copy)]
pub(crate) enum GitObjects {
    Default,
    LocalOnly,
    /// Preflight is scoped to the caller's explicit data repository. Git
    /// variables for the business worktree must not redirect a pin read.
    LocalDataRoot,
}

impl GitObjects {
    pub(crate) fn read(self, dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
        let mut cmd = Command::new("git");
        if matches!(self, Self::LocalOnly | Self::LocalDataRoot) {
            // Also deny transports on Git versions that ignore NO_LAZY_FETCH.
            cmd.env("GIT_NO_LAZY_FETCH", "1")
                .env("GIT_ALLOW_PROTOCOL", "");
        }
        if matches!(self, Self::LocalDataRoot) {
            for name in crate::git_dir::DISCOVERY_ENV {
                cmd.env_remove(name);
            }
            cmd.env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
                .env("GIT_OPTIONAL_LOCKS", "0")
                .args(["--git-dir=.git", "--work-tree=."]);
        }
        run_git(cmd, dir, args)
    }

    pub(crate) fn commit(self, dir: &Path, rev: &str) -> Option<String> {
        let rev = format!("{rev}^{{commit}}");
        let bytes = self
            .read(dir, &["rev-parse", "--verify", "--quiet", &rev])
            .ok()?;
        let oid = std::str::from_utf8(&bytes).ok()?.trim();
        (!oid.is_empty()).then(|| oid.to_owned())
    }
}

fn run_git(mut cmd: Command, dir: &Path, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = cmd
        .current_dir(dir)
        .args(args)
        .output()
        .map_err(|err| format!("无法执行 git: {err}"))?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    let command = args.iter().find(|arg| !arg.starts_with('-')).unwrap_or(&"");
    Err(if stderr.is_empty() {
        format!("git {command} 失败（{}）", output.status)
    } else {
        format!("git {command} 失败: {stderr}")
    })
}

pub(crate) fn git_text(dir: &Path, args: &[&str]) -> Result<String, String> {
    String::from_utf8(git(dir, args)?).map_err(|err| format!("git 输出不是 UTF-8: {err}"))
}

#[cfg(test)]
mod tests {
    use super::extends;

    #[test]
    fn line_ends_do_not_change_records() {
        // A CRLF checkout extended with LF, and LF records read back as CRLF.
        assert!(extends(b"a\r\nb\r\n", b"a\r\nb\nc\n"));
        assert!(extends(b"a\r\nb\r\n", b"a\nb\nc\n"));
        assert!(extends(b"a\nb\n", b"a\r\nb\r\nc\r\n"));
        // A line whose LF is not written yet.
        assert!(extends(b"a\r\nb\r", b"a\r\nb\r\nc\n"));
        assert!(extends(b"", b"a\n"));
    }

    #[test]
    fn changed_or_missing_records_are_not_extensions() {
        assert!(!extends(b"a\r\nb\r\n", b"a\r\nc\r\n"));
        assert!(!extends(b"a\r\nb\r\n", b"a\r\n"));
        assert!(!extends(b"a\nb\n", b"b\na\n"));
        // A CR inside a record is part of it.
        assert!(!extends(b"a\rb\n", b"ab\n"));
    }
}
