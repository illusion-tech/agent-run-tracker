//! Locating the Git directory of a worktree, without running Git where its
//! rules are simple.
//!
//! The active run pointer lives in the Git directory of the current worktree,
//! and every CLI command looks it up. In process, discovery covers the
//! common case: the nearest ancestor that holds `.git` is the worktree top;
//! a `.git` directory is the Git directory, and a `.git` file names it with
//! a `gitdir:` line, relative to the file, as linked worktrees and
//! submodules do. A directory inside Git metadata, or a bare repository, is
//! not a worktree and is refused. A Git directory must hold `HEAD`.
//!
//! Everything else asks `git rev-parse`, which applies Git's full rules:
//!
//! - an environment variable that changes discovery is set
//!   ([`DISCOVERY_ENV`]);
//! - the configuration of the found repository sets `core.bare` or
//!   `core.worktree`, or includes other files that might;
//! - the walk would cross a file system boundary, where Git stops.
//!
//! [`head_oid`] reads the commit that `HEAD` names from the files ref
//! backend: loose refs and `packed-refs`, with shared refs in the common
//! directory of a linked worktree. Any other layout, such as the reftable
//! backend, is reported as unsupported so the caller can ask Git.

use std::env;
use std::ffi::OsString;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Environment variables that change how Git finds a repository.
pub const DISCOVERY_ENV: [&str; 5] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_COMMON_DIR",
    "GIT_CEILING_DIRECTORIES",
    "GIT_DISCOVERY_ACROSS_FILESYSTEM",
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
    if env.is_default()
        && let Some(dir) = in_process(cwd)?
    {
        return Ok(dir);
    }
    ask_git(cwd, env)
}

/// Discovery by the default rules, or `None` when the found repository
/// needs Git's full rules.
fn in_process(cwd: &Path) -> Result<Option<PathBuf>, String> {
    for dir in cwd.ancestors() {
        if dir.file_name().is_some_and(|name| name == ".git") || is_git_dir(dir) {
            return Err("请在 Git 工作树内操作活动运行，裸仓或 Git 元数据目录不可用".into());
        }
        let dot_git = dir.join(".git");
        let git_dir = match fs::metadata(&dot_git) {
            Ok(meta) if meta.is_dir() => checked(dot_git)?,
            Ok(_) => checked(linked(&dot_git)?)?,
            Err(err) if err.kind() == ErrorKind::NotFound => continue,
            Err(err) => return Err(format!("检查 {} 失败: {err}", dot_git.display())),
        };
        let simple = same_file_system(cwd, dir) && !configures_worktree(&git_dir);
        return Ok(simple.then_some(git_dir));
    }
    Err("当前目录不是 Git 仓库（无法定位 worktree 活动运行指针）".into())
}

/// Whether the configuration of `git_dir` sets `core.bare` or
/// `core.worktree`, or includes other files that might. An unreadable
/// configuration counts as one that does.
fn configures_worktree(git_dir: &Path) -> bool {
    let common = common_dir(git_dir).unwrap_or_else(|| git_dir.to_path_buf());
    [common.join("config"), git_dir.join("config.worktree")]
        .iter()
        .any(|file| match fs::read_to_string(file) {
            Ok(text) => sets_worktree(&text),
            Err(err) => err.kind() != ErrorKind::NotFound,
        })
}

/// Whether a Git configuration text sets `core.bare` or `core.worktree`,
/// or includes other files.
fn sets_worktree(text: &str) -> bool {
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim();
        if let Some(header) = line.strip_prefix('[') {
            let name = header.split([']', ' ', '"', '.']).next().unwrap_or("");
            section = name.to_ascii_lowercase();
            if section == "include" || section == "includeif" {
                return true;
            }
            // A key may follow the header on the same line.
            let rest = header.split_once(']').map_or("", |(_, rest)| rest.trim());
            if section == "core" && is_worktree_key(rest) {
                return true;
            }
            continue;
        }
        if section == "core" && is_worktree_key(line) {
            return true;
        }
    }
    false
}

fn is_worktree_key(line: &str) -> bool {
    let key = line
        .split(['=', ' ', '\t', ';', '#'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    key == "bare" || key == "worktree"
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
    let raw =
        String::from_utf8(out.stdout).map_err(|err| format!("git-dir 输出不是 UTF-8: {err}"))?;
    let mut lines = raw.lines();
    if lines.next() != Some("true") {
        return Err("请在 Git 工作树内操作活动运行，裸仓或 Git 元数据目录不可用".into());
    }
    let dir = lines
        .next()
        .filter(|dir| !dir.is_empty())
        .ok_or("缺少 Git 目录")?;
    if lines.next().is_some() {
        return Err("无法确定 Git 工作树目录".into());
    }
    Ok(normalize(&cwd.join(dir)))
}

/// The Git directory that a `.git` file names.
fn linked(file: &Path) -> Result<PathBuf, String> {
    let text =
        fs::read_to_string(file).map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
    let target = text
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("gitdir:"))
        .map(str::trim)
        .filter(|target| !target.is_empty())
        .ok_or_else(|| format!("{} 不是有效的 gitdir 文件", file.display()))?;
    let base = file.parent().unwrap_or(Path::new(""));
    Ok(base.join(target))
}

/// The common directory of a linked worktree's Git directory, if it has one.
fn common_dir(git_dir: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(git_dir.join("commondir")).ok()?;
    Some(normalize(&git_dir.join(text.trim())))
}

/// Whether `dir` is itself a Git directory: Git metadata or a bare
/// repository.
fn is_git_dir(dir: &Path) -> bool {
    dir.join("HEAD").is_file() && dir.join("objects").is_dir() && dir.join("refs").is_dir()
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
    let common = match fs::read_to_string(git_dir.join("commondir")) {
        Ok(text) => normalize(&git_dir.join(text.trim())),
        Err(err) if err.kind() == ErrorKind::NotFound => git_dir.to_path_buf(),
        Err(_) => return Err(Unsupported),
    };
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
    let Some(text) = read_ref(&common.join("packed-refs"))? else {
        return Ok(None);
    };
    for line in text.lines() {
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

fn checked(dir: PathBuf) -> Result<PathBuf, String> {
    let dir = normalize(&dir);
    if dir.join("HEAD").is_file() {
        Ok(dir)
    } else {
        Err(format!("{} 不是有效的 Git 目录", dir.display()))
    }
}

/// Drop `.` components and resolve `..` lexically, as Git reports paths.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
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
        fs::write(linked_dir.join("HEAD"), "0000\n").unwrap();
        let other = root.join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join(".git"), "gitdir: ../main/.git/worktrees/other\n").unwrap();
        assert_eq!(worktree_git_dir(&other).unwrap(), linked_dir);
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
        assert!(sets_worktree(
            "[core]
	bare = false
"
        ));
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
