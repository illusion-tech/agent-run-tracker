//! Locating the Git directory of a worktree, without running Git where its
//! rules are simple.
//!
//! The active run pointer lives in the Git directory of the current worktree,
//! and every CLI command looks it up. In process, discovery covers the
//! common case: the nearest ancestor that holds `.git` is the worktree top;
//! a `.git` directory is the Git directory, and a `.git` file names it with
//! a `gitdir: ` line, relative to the file, as linked worktrees and
//! submodules do. In these files and in `commondir`, Git strips only the
//! trailing line terminators. Spaces belong to the path. On Unix the path
//! bytes need not be UTF-8. A directory inside Git metadata or a bare
//! repository is refused. A relative start is resolved against the working
//! directory of the process first.
//!
//! A Git directory is recognised as Git recognises one: `HEAD` holds a
//! symbolic ref under `refs/` or an object name, and `objects` and `refs`
//! are directories of its common directory. Paths keep the meaning the file
//! system gives them: `..` is never removed by hand, since it may follow a
//! symbolic link.
//!
//! Everything else asks `git rev-parse`, which applies Git's full rules:
//!
//! - an environment variable that changes discovery is set
//!   ([`DISCOVERY_ENV`]);
//! - the start passes through a symbolic link, so its spelling does not
//!   show where Git walks;
//! - the nearest `.git` is not a Git directory as above;
//! - the configuration of the found repository sets `core.worktree`, sets
//!   `core.bare` to anything but false, or includes other files that might;
//! - it declares a repository format version above 1, or an extension other
//!   than the object format, which only the Git on `PATH` can say it
//!   supports;
//! - the walk would cross a file system boundary, where Git stops.
//!
//! [`head_oid`] reads the commit that `HEAD` names from the files ref
//! backend: loose refs and `packed-refs`, with shared refs in the common
//! directory of a linked worktree. Any other layout, such as the reftable
//! backend, is reported as unsupported so the caller can ask Git.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Environment variables that change how Git finds a repository.
/// `GIT_OBJECT_DIRECTORY` belongs here too: it decides whether a directory
/// without `objects` is a repository.
pub const DISCOVERY_ENV: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
    "GIT_OBJECT_DIRECTORY",
];

/// The discovery variables that are set, with their values.
#[derive(Clone, Debug, Default)]
pub struct DiscoveryEnv(Vec<(&'static str, OsString)>);

impl DiscoveryEnv {
    /// The variables of this process.
    pub fn current() -> Self {
        Self(
            DISCOVERY_ENV
                .iter()
                .filter_map(|&name| env::var_os(name).map(|value| (name, value)))
                .collect(),
        )
    }

    /// The given variables only.
    pub fn of(vars: &[(&'static str, &str)]) -> Self {
        Self(
            vars.iter()
                .map(|&(name, value)| (name, OsString::from(value)))
                .collect(),
        )
    }

    /// Whether Git would discover repositories by its default rules.
    pub fn is_default(&self) -> bool {
        self.0.is_empty()
    }
}

/// The Git directory of the worktree that contains `cwd`.
///
/// # Errors
/// Fails outside a worktree, inside Git metadata or a bare repository, and
/// when a `.git` file or the Git directory it names is malformed.
pub fn worktree_git_dir(cwd: &Path) -> Result<PathBuf, String> {
    worktree_git_dir_in(cwd, &DiscoveryEnv::current())
}

/// [`worktree_git_dir`] under the discovery variables `env`.
///
/// # Errors
/// As [`worktree_git_dir`].
pub fn worktree_git_dir_in(cwd: &Path, env: &DiscoveryEnv) -> Result<PathBuf, String> {
    let cwd =
        std::path::absolute(cwd).map_err(|err| format!("无法解析目录 {}: {err}", cwd.display()))?;
    if env.is_default()
        && let Some(dir) = in_process(&cwd)?
    {
        return Ok(dir);
    }
    ask_git(&cwd, env)
}

/// Discovery by the default rules, or `None` when the found repository
/// needs Git's full rules.
fn in_process(cwd: &Path) -> Result<Option<PathBuf>, String> {
    // Git walks up from the directory a symbolic link names, which the
    // spelling of the path does not show.
    if cwd
        .ancestors()
        .any(|dir| fs::symlink_metadata(dir).is_ok_and(|meta| meta.file_type().is_symlink()))
    {
        return Ok(None);
    }
    for dir in cwd.ancestors() {
        if dir.file_name().is_some_and(|name| name == ".git") || is_git_dir(dir) {
            return Err("请在 Git 工作树内操作活动运行，裸仓或 Git 元数据目录不可用".into());
        }
        let dot_git = dir.join(".git");
        let git_dir = match fs::metadata(&dot_git) {
            Ok(meta) if meta.is_dir() => dot_git,
            Ok(_) => linked(&dot_git)?,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("检查 {} 失败: {err}", dot_git.display())),
        };
        // Git walks past a `.git` that is not a Git directory, or refuses a
        // `.git` file that names none; either way, Git decides.
        let simple =
            is_git_dir(&git_dir) && same_file_system(cwd, dir) && !configures_worktree(&git_dir);
        return Ok(simple.then_some(git_dir));
    }
    Err("当前目录不是 Git 仓库（无法定位 worktree 活动运行指针）".into())
}

/// Whether the configuration of `git_dir` sets `core.worktree`, sets
/// `core.bare` to anything but false, includes other files that might, or
/// declares a repository format that the Git on `PATH` may not support.
/// An unreadable configuration counts as one that does.
fn configures_worktree(git_dir: &Path) -> bool {
    let Ok(common) = common_dir(git_dir) else {
        return true;
    };
    [common.join("config"), git_dir.join("config.worktree")]
        .iter()
        .any(|file| match fs::read_to_string(file) {
            Ok(text) => sets_worktree(&text),
            Err(err) => err.kind() != ErrorKind::NotFound,
        })
}

/// Whether a Git configuration text sets `core.worktree`, sets `core.bare`
/// to anything but false, includes other files, or declares a repository
/// format beyond what discovery reads by itself: a format version above 1
/// or any extension but the object format. Whether the Git on `PATH`
/// supports such a format only Git can say, so Git decides. A continued
/// line counts as one that does.
fn sets_worktree(text: &str) -> bool {
    // Git skips a UTF-8 byte order mark at the start of a configuration.
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if line.ends_with('\\') {
            return true;
        }
        if let Some(header) = line.strip_prefix('[') {
            let name = header.split([']', ' ', '"', '.']).next().unwrap_or("");
            section = name.to_ascii_lowercase();
            if section == "include" || section == "includeif" {
                return true;
            }
            // A key may follow the header on the same line.
            let rest = header.split_once(']').map_or("", |(_, rest)| rest.trim());
            if needs_git(&section, rest) {
                return true;
            }
            continue;
        }
        if needs_git(&section, line) {
            return true;
        }
    }
    false
}

/// Whether an entry of `section` leaves discovery to Git: in `core`,
/// `worktree` at all, `bare` with anything Git does not read as false (a
/// `bare` without a value is true), or a `repositoryformatversion` other
/// than 0 or 1; in `extensions`, any key but `objectformat` with a value
/// that discovery reads, `sha1` or `sha256`.
fn needs_git(section: &str, line: &str) -> bool {
    let entry = line.split([';', '#']).next().unwrap_or("");
    let (key, value) = match entry.split_once('=') {
        Some((key, value)) => (key.trim(), Some(value.trim().trim_matches('"'))),
        None => (entry.trim(), None),
    };
    if key.is_empty() {
        return false;
    }
    let key = key.to_ascii_lowercase();
    let is = |value: Option<&str>, names: &[&str]| {
        value.is_some_and(|value| names.iter().any(|name| value.eq_ignore_ascii_case(name)))
    };
    match (section, key.as_str()) {
        ("core", "worktree") => true,
        ("core", "bare") => !is(value, &["false", "no", "off", "0"]),
        ("core", "repositoryformatversion") => !is(value, &["0", "1"]),
        ("extensions", "objectformat") => !is(value, &["sha1", "sha256"]),
        ("extensions", _) => true,
        _ => false,
    }
}

/// Whether `a` and `b` are on one file system. Git does not cross a file
/// system boundary while it walks up to find a repository.
#[cfg(unix)]
fn same_file_system(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(a), Ok(b)) => a.dev() == b.dev(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_file_system(_: &Path, _: &Path) -> bool {
    true
}

/// Ask Git for the Git directory of the worktree that contains `cwd`.
fn ask_git(cwd: &Path, env: &DiscoveryEnv) -> Result<PathBuf, String> {
    let mut command = Command::new("git");
    command
        .current_dir(cwd)
        .args(["rev-parse", "--is-inside-work-tree", "--git-dir"]);
    for name in DISCOVERY_ENV {
        command.env_remove(name);
    }
    for (name, value) in &env.0 {
        command.env(name, value);
    }
    let out = command
        .output()
        .map_err(|err| format!("无法执行 git rev-parse --git-dir: {err}"))?;
    if !out.status.success() {
        return Err("当前目录不是 Git 仓库（无法定位 worktree 活动运行指针）".to_string());
    }
    // Git prints one flag and one path. Use the flag's line ending to
    // remove exactly one terminator. A Unix path can itself contain CR or LF.
    let dir = if let Some(rest) = out.stdout.strip_prefix(b"true\n") {
        rest.strip_suffix(b"\n").unwrap_or(rest)
    } else if let Some(rest) = out.stdout.strip_prefix(b"true\r\n") {
        rest.strip_suffix(b"\r\n").unwrap_or(rest)
    } else {
        return Err("请在 Git 工作树内操作活动运行，裸仓或 Git 元数据目录不可用".into());
    };
    if dir.is_empty() {
        return Err("缺少 Git 目录".into());
    }
    // Preserve .. after a symlink. Never create a directory from malformed output.
    let path = cwd.join(git_path(dir).map_err(|err| format!("git-dir 输出不是 UTF-8: {err}"))?);
    if !path.is_dir() {
        return Err("无法确定 Git 工作树目录".into());
    }
    Ok(path)
}

/// Git uses native path bytes on Unix. Other platforms retain the UTF-8
/// contract for paths in metadata files and the output of Git.
fn git_path(bytes: &[u8]) -> io::Result<&Path> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Ok(Path::new(std::ffi::OsStr::from_bytes(bytes)))
    }
    #[cfg(not(unix))]
    {
        std::str::from_utf8(bytes)
            .map(Path::new)
            .map_err(|err| io::Error::new(ErrorKind::InvalidData, err))
    }
}

/// Git strips only trailing line terminators from a path file.
fn git_file_value(file: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = fs::read(file)?;
    while matches!(bytes.last(), Some(b'\n' | b'\r')) {
        bytes.pop();
    }
    Ok(bytes)
}

/// The Git directory that a `.git` file names.
fn linked(file: &Path) -> Result<PathBuf, String> {
    let read_error = |err| format!("读取 {} 失败: {err}", file.display());
    let value = git_file_value(file).map_err(read_error)?;
    let target = value
        .strip_prefix(b"gitdir: ")
        .filter(|target| !target.is_empty())
        .ok_or_else(|| format!("{} 不是有效的 gitdir 文件", file.display()))?;
    let base = file.parent().unwrap_or(Path::new(""));
    Ok(base.join(git_path(target).map_err(read_error)?))
}

/// The common directory of the repository that `git_dir` belongs to: the
/// Git directory itself, or the one its `commondir` file names, shared by
/// every worktree of the repository.
///
/// # Errors
/// Returns a `commondir` file that cannot be read.
pub fn common_git_dir(git_dir: &Path) -> Result<PathBuf, String> {
    common_dir(git_dir)
        .map_err(|err| format!("读取 {} 的 commondir 失败: {err}", git_dir.display()))
}

/// Shared refs live in the Git directory itself unless commondir names another.
fn common_dir(git_dir: &Path) -> io::Result<PathBuf> {
    match git_file_value(&git_dir.join("commondir")) {
        Ok(value) => Ok(git_dir.join(git_path(&value)?)),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(git_dir.to_owned()),
        Err(err) => Err(err),
    }
}

/// Whether `dir` is a Git directory as Git recognises one: `HEAD` holds a
/// symbolic ref under `refs/` or an object name, and `objects` and `refs`
/// are directories of its common directory.
fn is_git_dir(dir: &Path) -> bool {
    let head = fs::read_to_string(dir.join("HEAD")).unwrap_or_default();
    let head = head.trim_end();
    let valid_head = head
        .strip_prefix("ref:")
        .map_or_else(|| is_hex(head), |name| name.trim().starts_with("refs/"));
    valid_head
        && common_dir(dir)
            .is_ok_and(|common| common.join("objects").is_dir() && common.join("refs").is_dir())
}

/// Whether `value` is a full object name in hex, of either case.
fn is_hex(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A ref layout that [`head_oid`] does not read.
#[derive(Debug, PartialEq, Eq)]
pub struct Unsupported;

/// The commit that `HEAD` of `git_dir` names; `None` on an unborn branch.
///
/// # Errors
/// [`Unsupported`] for a layout other than the files ref backend, or a ref
/// whose content it cannot read.
pub fn head_oid(git_dir: &Path) -> Result<Option<String>, Unsupported> {
    let common = common_dir(git_dir).map_err(|_| Unsupported)?;
    if common.join("reftable").exists() || git_dir.join("reftable").exists() {
        return Err(Unsupported);
    }
    let mut content = read_ref(&git_dir.join("HEAD"))?.ok_or(Unsupported)?;
    // A symbolic ref names another ref; follow a short chain.
    for _ in 0..5 {
        if is_oid(&content) {
            return Ok(Some(content));
        }
        let name = content
            .strip_prefix("ref: ")
            .ok_or(Unsupported)?
            .trim()
            .to_owned();
        if !name.starts_with("refs/") || name.split('/').any(|part| part.is_empty() || part == "..")
        {
            return Err(Unsupported);
        }
        let per_worktree = ["refs/bisect/", "refs/worktree/", "refs/rewritten/"]
            .iter()
            .any(|prefix| name.starts_with(prefix));
        let base = if per_worktree { git_dir } else { &common };
        match read_ref(&base.join(&name))? {
            Some(next) => content = next,
            None => return packed(&common, &name),
        }
    }
    Err(Unsupported)
}

/// The trimmed content of a loose ref, or `None` when it does not exist.
fn read_ref(path: &Path) -> Result<Option<String>, Unsupported> {
    match fs::read_to_string(path) {
        Ok(text) => Ok(Some(text.trim().to_owned())),
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(Unsupported),
    }
}

/// The commit of `name` in `packed-refs`, or `None` when it is not there.
fn packed(common: &Path, name: &str) -> Result<Option<String>, Unsupported> {
    use std::io::BufRead;
    let file = match fs::File::open(common.join("packed-refs")) {
        Ok(file) => file,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Unsupported),
    };
    // Read line by line and stop at the ref: a large file is read only as
    // far as the ref it holds.
    for line in std::io::BufReader::new(file).lines() {
        let line = line.map_err(|_| Unsupported)?;
        let line = line.trim_end();
        if line.starts_with('#') || line.starts_with('^') {
            continue;
        }
        if let Some((oid, ref_name)) = line.split_once(' ')
            && ref_name.trim() == name
        {
            return if is_oid(oid) {
                Ok(Some(oid.to_owned()))
            } else {
                Err(Unsupported)
            };
        }
    }
    Ok(None)
}

/// A SHA-1 or SHA-256 object name in lowercase hex.
fn is_oid(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(label: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("art-git-dir-{label}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn git_dir(dir: &Path) {
        fs::create_dir_all(dir.join("objects")).unwrap();
        fs::create_dir_all(dir.join("refs")).unwrap();
        fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    }

    #[test]
    fn finds_the_git_directory_of_main_and_linked_worktrees() {
        let root = temp("worktrees");
        let main = root.join("main");
        git_dir(&main.join(".git"));
        let nested = main.join("a/b");
        fs::create_dir_all(&nested).unwrap();
        assert_eq!(worktree_git_dir(&nested).unwrap(), main.join(".git"));

        let linked_dir = main.join(".git/worktrees/other");
        fs::create_dir_all(&linked_dir).unwrap();
        fs::write(linked_dir.join("HEAD"), format!("{}\n", "0".repeat(40))).unwrap();
        fs::write(linked_dir.join("commondir"), "../..\n").unwrap();
        let other = root.join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join(".git"), "gitdir: ../main/.git/worktrees/other\n").unwrap();
        assert!(same(&worktree_git_dir(&other).unwrap(), &linked_dir));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_relative_start_is_resolved_against_the_working_directory() {
        let here = env::current_dir().unwrap();
        // Tests run in the package directory; outside a checkout there is
        // nothing to compare.
        let Ok(found) = worktree_git_dir(&here.join("src")) else {
            return;
        };
        for start in [".", "src", "./src/adapters"] {
            assert!(same(&worktree_git_dir(Path::new(start)).unwrap(), &found));
        }
    }

    #[test]
    fn a_dot_git_that_is_not_a_git_directory_is_left_to_git() {
        let root = temp("partial");
        let tree = root.join("tree");
        git_dir(&tree.join(".git"));
        let partial = tree.join("partial");
        fs::create_dir_all(partial.join(".git")).unwrap();
        fs::write(partial.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert_eq!(in_process(&partial).unwrap(), None);
        // A complete nested repository is found in process.
        git_dir(&partial.join(".git"));
        assert_eq!(in_process(&partial).unwrap(), Some(partial.join(".git")));
        // A HEAD that names no ref is not.
        fs::write(partial.join(".git/HEAD"), "main\n").unwrap();
        assert_eq!(in_process(&partial).unwrap(), None);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_head_from_loose_and_packed_refs() {
        let root = temp("head");
        let git = root.join(".git");
        git_dir(&git);
        assert_eq!(head_oid(&git), Ok(None), "unborn branch");
        let a = "a".repeat(40);
        let b = "b".repeat(64);
        fs::write(
            git.join("packed-refs"),
            format!(
                "# pack-refs
{a} refs/heads/main
^{b}
"
            ),
        )
        .unwrap();
        assert_eq!(head_oid(&git), Ok(Some(a.clone())));
        fs::create_dir_all(git.join("refs/heads")).unwrap();
        fs::write(
            git.join("refs/heads/main"),
            format!(
                "{b}
"
            ),
        )
        .unwrap();
        assert_eq!(head_oid(&git), Ok(Some(b.clone())), "a loose ref wins");
        // A linked worktree keeps HEAD in its own directory and shared refs
        // in the common one.
        let linked_dir = git.join("worktrees/other");
        fs::create_dir_all(&linked_dir).unwrap();
        fs::write(
            linked_dir.join("commondir"),
            "../..
",
        )
        .unwrap();
        fs::write(
            linked_dir.join("HEAD"),
            "ref: refs/heads/main
",
        )
        .unwrap();
        assert_eq!(head_oid(&linked_dir), Ok(Some(b)));
        fs::write(
            linked_dir.join("HEAD"),
            format!(
                "{a}
"
            ),
        )
        .unwrap();
        assert_eq!(head_oid(&linked_dir), Ok(Some(a)), "detached");
        fs::create_dir_all(git.join("reftable")).unwrap();
        assert_eq!(head_oid(&git), Err(Unsupported));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn reads_which_configurations_set_a_worktree() {
        assert!(!sets_worktree(
            "[core]
	repositoryformatversion = 0
	filemode = false
"
        ));
        // What `git init` writes.
        assert!(!sets_worktree(
            "[core]\n\tbare = false\n\tlogallrefupdates = true\n"
        ));
        assert!(!sets_worktree("[core] bare = No ; a comment\n"));
        // A byte order mark does not hide the first section.
        assert!(sets_worktree("\u{feff}[core]\n\tbare = true\n"));
        assert!(sets_worktree("\u{feff}[core]\n\tworktree = ../w\n"));
        assert!(sets_worktree("[core]\n\tbare\n"));
        assert!(sets_worktree("[core]\n\tbare = false\n\tbare = true\n"));
        assert!(sets_worktree("[core]\n\tbare = \\\n\ttrue\n"));
        assert!(sets_worktree(
            "[Core]
  worktree=../w
"
        ));
        assert!(sets_worktree(
            "[core] bare = true
"
        ));
        assert!(sets_worktree(
            "[include]
	path = other
"
        ));
        assert!(sets_worktree(
            "[includeIf \"gitdir:x\"]
	path = other
"
        ));
        // Repository formats that discovery reads by itself, and those only
        // the Git on PATH can judge.
        assert!(!sets_worktree(
            "[core]
	repositoryformatversion = 1
[extensions]
	objectFormat = sha256
"
        ));
        assert!(sets_worktree(
            "[core]
	repositoryformatversion = 2
"
        ));
        assert!(sets_worktree(
            "[core]
	repositoryformatversion = 1
[extensions]
	relativeWorktrees = true
"
        ));
        assert!(sets_worktree(
            "[extensions]
	worktreeConfig = true
"
        ));
        assert!(sets_worktree(
            "[extensions]
	objectformat = sha512
"
        ));
        assert!(sets_worktree(
            "[extensions] partialclone = origin
"
        ));
        assert!(!sets_worktree(
            "[remote \"origin\"]
	worktree = x
"
        ));
    }

    /// Git, if this system has it, with a clean environment and identity.
    fn git(cwd: &Path, args: &[&str]) -> bool {
        let mut command = Command::new("git");
        command.current_dir(cwd).args(args);
        for name in DISCOVERY_ENV {
            command.env_remove(name);
        }
        command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com");
        command.output().is_ok_and(|out| out.status.success())
    }

    fn same(a: &Path, b: &Path) -> bool {
        fs::canonicalize(a).unwrap() == fs::canonicalize(b).unwrap()
    }

    /// A required extension that the Git on PATH does not support makes it
    /// refuse the repository; discovery refuses it too.
    #[test]
    fn a_repository_format_git_refuses_is_refused() {
        let root = temp("extension");
        if !git(&root, &["init", "-q"]) {
            return;
        }
        if !git(&root, &["config", "core.repositoryformatversion", "1"])
            || !git(&root, &["config", "extensions.artUnknownExtension", "true"])
        {
            return;
        }
        assert!(!git(&root, &["rev-parse", "--git-dir"]));
        let none = DiscoveryEnv::default();
        assert!(worktree_git_dir_in(&root, &none).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    /// A Git directory whose name ends in a space is the one Git names, not
    /// its neighbour without the space.
    #[cfg(unix)]
    #[test]
    fn a_git_dir_path_keeps_its_trailing_space() {
        let root = temp("trailing-space");
        let mut heads = Vec::new();
        for (name, meta) in [("one", "metadata"), ("two", "metadata ")] {
            let tree = root.join(name);
            fs::create_dir_all(&tree).unwrap();
            let separate = format!("--separate-git-dir={}", root.join(meta).display());
            if !git(&tree, &["init", "-q", &separate])
                || !git(&tree, &["commit", "-q", "--allow-empty", "-m", name])
            {
                return;
            }
            let none = DiscoveryEnv::default();
            let found = worktree_git_dir_in(&tree, &none).unwrap();
            assert_eq!(found.file_name(), Some(std::ffi::OsStr::new(meta)));
            heads.push(head_oid(&found).unwrap().unwrap());
        }
        assert_ne!(heads[0], heads[1]);
        let _ = fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn non_utf8_git_dir_and_common_dir_are_read_in_process() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let root = temp("raw-common-dir").canonicalize().unwrap();
        let tree = root.join("tree");
        let metadata = root.join(OsStr::from_bytes(b"meta-\xff"));
        let common = root.join(OsStr::from_bytes(b"shared-\xfe "));
        git_dir(&common);
        fs::create_dir_all(common.join("refs/heads")).unwrap();
        let oid = "a".repeat(40);
        fs::write(common.join("refs/heads/main"), &oid).unwrap();
        fs::create_dir(&metadata).unwrap();
        fs::write(metadata.join("HEAD"), "ref: refs/heads/main\n").unwrap();
        fs::write(metadata.join("commondir"), b"../shared-\xfe \r\n").unwrap();
        fs::create_dir(&tree).unwrap();
        fs::write(tree.join(".git"), b"gitdir: ../meta-\xff\r\n").unwrap();

        let found = in_process(&tree).unwrap().expect("no Git subprocess");
        assert!(same(&found, &metadata));
        assert_eq!(head_oid(&found), Ok(Some(oid)));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn agrees_with_git_and_asks_it_where_its_rules_differ() {
        let root = temp("real");
        let main = root.join("main");
        fs::create_dir_all(main.join("sub")).unwrap();
        if !git(&main, &["init", "-q", "-b", "main"]) {
            return;
        }
        assert!(git(&main, &["commit", "-q", "--allow-empty", "-m", "init"]));
        let none = DiscoveryEnv::default();
        // A worktree and a linked worktree: in process, as Git finds them.
        let found = worktree_git_dir_in(&main.join("sub"), &none).unwrap();
        assert!(same(&found, &main.join(".git")));
        assert!(same(&found, &ask_git(&main.join("sub"), &none).unwrap()));
        assert!(git(&main, &["worktree", "add", "-q", "../linked"]));
        let linked_tree = root.join("linked");
        let found = worktree_git_dir_in(&linked_tree, &none).unwrap();
        assert!(same(&found, &main.join(".git/worktrees/linked")));
        assert!(same(&found, &ask_git(&linked_tree, &none).unwrap()));
        // What `git init`, `git clone` and `git worktree add` write, with
        // `core.bare = false`, is read in process: no Git is started.
        assert!(git(&root, &["clone", "-q", "main", "cloned"]));
        for tree in [main.join("sub"), linked_tree.clone(), root.join("cloned")] {
            let git_dir = in_process(&tree).unwrap().expect("found in process");
            assert!(same(&git_dir, &ask_git(&tree, &none).unwrap()));
            assert!(head_oid(&git_dir).unwrap().is_some());
        }

        // GIT_DIR names another repository.
        let other = root.join("other");
        fs::create_dir_all(&other).unwrap();
        assert!(git(&other, &["init", "-q"]));
        let other_git = other.join(".git");
        let env = DiscoveryEnv::of(&[
            ("GIT_DIR", other_git.to_str().unwrap()),
            ("GIT_WORK_TREE", main.to_str().unwrap()),
        ]);
        let found = worktree_git_dir_in(&main.join("sub"), &env).unwrap();
        assert!(same(&found, &other_git));

        // A ceiling above the worktree top hides the repository.
        let env = DiscoveryEnv::of(&[("GIT_CEILING_DIRECTORIES", main.to_str().unwrap())]);
        assert!(worktree_git_dir_in(&main.join("sub"), &env).is_err());

        // core.worktree moves the worktree elsewhere: the directory that holds
        // `.git` is not inside it.
        let moved = root.join("moved");
        fs::create_dir_all(moved.join("tree")).unwrap();
        assert!(git(&moved, &["init", "-q"]));
        assert!(git(&moved, &["config", "core.worktree", "tree"]));
        assert!(in_process(&moved).unwrap().is_none());
        assert!(worktree_git_dir_in(&moved, &none).is_err());

        // core.bare makes a `.git` directory a bare repository.
        let bare = root.join("bare-config");
        fs::create_dir_all(&bare).unwrap();
        assert!(git(&bare, &["init", "-q"]));
        assert!(git(&bare, &["config", "core.bare", "true"]));
        assert!(worktree_git_dir_in(&bare, &none).is_err());

        // A `.git` with only HEAD is not a repository: Git walks on to the
        // worktree around it.
        let partial = main.join("partial");
        fs::create_dir_all(partial.join(".git")).unwrap();
        fs::write(partial.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        let found = worktree_git_dir_in(&partial, &none).unwrap();
        assert!(same(&found, &main.join(".git")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_shared_object_directory_is_left_to_git() {
        let root = temp("objects");
        let tree = root.join("tree");
        fs::create_dir_all(&tree).unwrap();
        if !git(&tree, &["init", "-q"]) {
            return;
        }
        let shared = root.join("shared-objects");
        fs::create_dir_all(&shared).unwrap();
        let cache = tree.join("build-cache");
        let made = Command::new("git")
            .args(["init", "-q", "--bare"])
            .arg(&cache)
            .env("GIT_OBJECT_DIRECTORY", &shared)
            .env_remove("GIT_DIR")
            .status()
            .is_ok_and(|status| status.success());
        assert!(made);
        // Without its own objects, the bare repository is one only for Git
        // with the shared object directory: discovery asks Git, which finds
        // no worktree here.
        assert!(DISCOVERY_ENV.contains(&"GIT_OBJECT_DIRECTORY"));
        let env = DiscoveryEnv::of(&[("GIT_OBJECT_DIRECTORY", shared.to_str().unwrap())]);
        assert!(worktree_git_dir_in(&cache, &env).is_err());
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn head_is_read_from_the_start_of_a_large_packed_refs() {
        let root = temp("packed");
        let git = root.join(".git");
        git_dir(&git);
        let oid = "c".repeat(40);
        let mut text =
            format!("# pack-refs with: peeled fully-peeled sorted\n{oid} refs/heads/main\n");
        for k in 0..50_000 {
            text.push_str(&format!("{} refs/tags/t{k:06}\n", "d".repeat(40)));
        }
        fs::write(git.join("packed-refs"), text).unwrap();
        assert_eq!(head_oid(&git), Ok(Some(oid)));
        let _ = fs::remove_dir_all(&root);
    }

    /// Discovery from a path through a symbolic link starts where the link
    /// leads, as Git does.
    #[cfg(unix)]
    #[test]
    fn a_start_through_a_symbolic_link_is_left_to_git() {
        let root = temp("symlink-start");
        let (a, b) = (root.join("a"), root.join("b"));
        for tree in [&a, &b] {
            fs::create_dir_all(tree).unwrap();
            if !git(tree, &["init", "-q"]) {
                return;
            }
        }
        fs::create_dir_all(b.join("inner/leaf")).unwrap();
        std::os::unix::fs::symlink(b.join("inner"), a.join("link")).unwrap();
        let none = DiscoveryEnv::default();
        let found = worktree_git_dir_in(&a.join("link/leaf"), &none).unwrap();
        assert!(same(&found, &b.join(".git")));
        let _ = fs::remove_dir_all(&root);
    }

    /// `..` after a symbolic link leaves the directory the link names, as
    /// Git and the file system read it.
    #[cfg(unix)]
    #[test]
    fn a_git_dir_through_a_symbolic_link_keeps_its_meaning() {
        let root = temp("symlink");
        let (a, b) = (root.join("a"), root.join("b"));
        for tree in [&a, &b] {
            fs::create_dir_all(tree.join("inner")).unwrap();
            if !git(tree, &["init", "-q"]) {
                return;
            }
        }
        std::os::unix::fs::symlink(b.join("inner"), a.join("link")).unwrap();
        let named = a.join("link/../.git");
        let env = DiscoveryEnv::of(&[("GIT_DIR", named.to_str().unwrap())]);
        let found = worktree_git_dir_in(&a, &env).unwrap();
        assert!(same(&found, &b.join(".git")));
        assert!(!same(&found, &a.join(".git")));
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn refuses_metadata_bare_repositories_and_plain_directories() {
        let root = temp("refuse");
        let tree = root.join("tree");
        git_dir(&tree.join(".git"));
        assert!(worktree_git_dir(&tree.join(".git")).is_err());
        assert!(worktree_git_dir(&tree.join(".git/refs")).is_err());
        let bare = root.join("bare.git");
        git_dir(&bare);
        assert!(worktree_git_dir(&bare).is_err());
        let broken = root.join("broken");
        fs::create_dir_all(&broken).unwrap();
        fs::write(broken.join(".git"), "not a gitdir\n").unwrap();
        assert!(worktree_git_dir(&broken).is_err());
        let _ = fs::remove_dir_all(&root);
    }
}
