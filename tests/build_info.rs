//! `art --version` and `art version` report where the binary comes from
//! (#137): the commit of the checkout and whether its build inputs differ
//! from that commit. Tests are not packaged, so they run from a checkout, or
//! from an export without Git.

use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::thread::sleep;
use std::time::{Duration, SystemTime};

use serde_json::Value;

// The build script itself, to check what it watches. Its `main` is unused.
#[allow(dead_code)]
#[path = "../build.rs"]
mod build_script;

const ROOT: &str = env!("CARGO_MANIFEST_DIR");

fn art(args: &[&str]) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_art"))
        .args(args)
        .env("ART_LANG", "en")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(ROOT)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8(out.stdout).unwrap().trim().to_owned())
}

/// The paths that `build.rs` treats as build inputs.
fn inputs() -> Vec<&'static str> {
    env!("ART_BUILD_INPUTS").split(',').collect()
}

fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() == 10
        && bytes.iter().enumerate().all(|(i, b)| match i {
            4 | 7 => *b == b'-',
            _ => b.is_ascii_digit(),
        })
}

#[test]
fn version_reports_the_checkout_it_was_built_from() {
    let info: Value = serde_json::from_str(&art(&["--json", "version"])).unwrap();
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(info["version"], version);
    assert_eq!(info["registry_version"], agent_run_registry::VERSION);
    assert!(info["profile"].as_str().is_some_and(|p| !p.is_empty()));
    assert!(info["target"].as_str().is_some_and(|t| !t.is_empty()));

    let tracked = git(&["ls-files", "--error-unmatch", "--", "Cargo.toml"]).is_some();
    let short = match git(&["rev-parse", "--verify", "HEAD"]).filter(|_| tracked) {
        Some(head) => {
            assert_eq!(info["source"], "git");
            assert_eq!(info["commit"], head.as_str());
            let mut status = vec![
                "--no-optional-locks",
                "status",
                "--porcelain",
                "--untracked-files=no",
                "--",
            ];
            status.extend(inputs());
            let dirty = !git(&status).unwrap().is_empty();
            assert_eq!(info["dirty"], dirty);
            let date = info["commit_date"].as_str().unwrap();
            assert!(is_date(date), "{date}");
            let dirty = if dirty { "-dirty" } else { "" };
            format!("{version} ({}{dirty} {date})", &head[..7])
        }
        None => {
            assert_eq!(info["source"], "unknown");
            for key in ["commit", "commit_date", "dirty"] {
                assert!(info[key].is_null(), "{key}");
            }
            format!("{version} (source unknown)")
        }
    };
    assert_eq!(art(&["--version"]), format!("art {short}\n"));

    // The text form starts with the same line and names every JSON field.
    let text = art(&["version"]);
    let mut lines = text.lines();
    assert_eq!(lines.next(), Some(format!("art {short}").as_str()));
    let fields: Vec<(&str, &str)> = lines.map(|l| l.split_once(": ").unwrap()).collect();
    let object = info.as_object().unwrap();
    assert_eq!(fields.len(), object.len(), "{text}");
    for (key, value) in fields {
        let expected = match &object[key] {
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        assert_eq!(value, expected, "{key}");
    }
    // Language changes neither form.
    let zh = Command::new(env!("CARGO_BIN_EXE_art"))
        .args(["version"])
        .env("ART_LANG", "zh-CN")
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(zh.stdout).unwrap(), text);
}

/// Every Rust file under a directory.
fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rust_files(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            out.push(path);
        }
    }
}

/// A path without `.` and `..` components.
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// A file that the binary embeds must be a build input, or a change to it
/// would neither rebuild the binary nor count as `dirty`.
#[test]
fn embedded_files_are_build_inputs() {
    let root = normalize(Path::new(ROOT));
    let inputs = inputs();
    let mut files = Vec::new();
    rust_files(&root.join("src"), &mut files);
    rust_files(&root.join("registry").join("src"), &mut files);
    let mut embedded = 0;
    for file in files {
        let source = fs::read_to_string(&file).unwrap();
        for call in ["include_str!(", "include_bytes!(", "include!("] {
            for (at, _) in source.match_indices(call) {
                // The first literal is the path, or its first part in `concat!`.
                let rest = &source[at + call.len()..];
                let Some((_, rest)) = rest.split_once('"') else {
                    continue;
                };
                let literal = rest.split_once('"').unwrap().0;
                let path = normalize(&file.parent().unwrap().join(literal));
                let relative = path.strip_prefix(&root).unwrap_or_else(|_| {
                    panic!("{}: {literal} is outside the package", file.display())
                });
                let first = relative.components().next().unwrap();
                let first = first.as_os_str().to_str().unwrap();
                assert!(
                    inputs.contains(&first),
                    "{}: {literal} is embedded but {first} is not a build input of build.rs",
                    file.display()
                );
                embedded += 1;
            }
        }
    }
    // The locale catalogs and the three registries.
    assert!(embedded >= 7, "{embedded}");
}

/// Only a package that Cargo unpacked from crates.io's own index is a
/// `crates_io` build; one from another registry is `registry`, and any
/// other package, such as a local `cargo package`, is `package` wherever its
/// binary is copied to later: the build itself records where it was made.
#[test]
fn a_package_build_names_the_index_it_came_from() {
    let source =
        |path: &str| build_script::package_source(Path::new(path), "agent-run-tracker-0.8.0");
    let cache = "cargo/registry/src";
    assert_eq!(
        source(&format!(
            "{cache}/index.crates.io-1949cf8c6b5b557f/agent-run-tracker-0.8.0"
        )),
        "crates_io"
    );
    // A mirror that replaces crates.io, an alternate registry and crates.io
    // through its Git index cannot be told from one another.
    for index in [
        "mirrors.example.org-0123456789abcdef",
        "registry.example.com-0123456789abcdef",
        "github.com-1ecc6299db9ec823",
    ] {
        assert_eq!(
            source(&format!("{cache}/{index}/agent-run-tracker-0.8.0")),
            "registry"
        );
    }
    // A local `cargo package`, the copy that `cargo publish` verifies,
    // another version in the cache and a vendored copy.
    for path in [
        "work/art/target/package/agent-run-tracker-0.8.0".to_owned(),
        format!("{cache}/index.crates.io-1949cf8c6b5b557f/agent-run-tracker-0.7.0"),
        "work/vendor/agent-run-tracker-0.8.0".to_owned(),
    ] {
        assert_eq!(source(&path), "package", "{path}");
    }
}

/// Runs git in `dir` and fails the test on an error.
fn git_in(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A new repository on branch `main` that tracks a minimal package in one
/// commit, or `None` when git rejects `init` (an unsupported ref format).
fn package_repo(label: &str, init: &[&str]) -> Option<PathBuf> {
    let dir = std::env::temp_dir().join(format!("art-build-info-{label}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("src")).unwrap();
    let ok = Command::new("git")
        .args(["init", "-q", "-b", "main"])
        .args(init)
        .arg(&dir)
        .output()
        .unwrap()
        .status
        .success();
    if !ok {
        let _ = fs::remove_dir_all(&dir);
        return None;
    }
    for (key, value) in [
        ("user.name", "Test"),
        ("user.email", "test@example.com"),
        ("commit.gpgsign", "false"),
        ("core.autocrlf", "false"),
    ] {
        git_in(&dir, &["config", key, value]);
    }
    fs::write(dir.join("Cargo.toml"), "[package]\nname = \"probe\"\n").unwrap();
    fs::write(dir.join("src").join("lib.rs"), "pub fn one() {}\n").unwrap();
    git_in(&dir, &["add", "."]);
    git_in(&dir, &["commit", "-q", "-m", "one"]);
    Some(dir)
}

/// The newest modification time under a path, or `None` when it is gone.
fn newest(path: &Path) -> Option<SystemTime> {
    let meta = fs::metadata(path).ok()?;
    let mut time = meta.modified().ok()?;
    if meta.is_dir() {
        for entry in fs::read_dir(path).ok()? {
            if let Some(inner) = newest(&entry.ok()?.path()) {
                time = time.max(inner);
            }
        }
    }
    Some(time)
}

/// Whether Cargo would run the build script again, as it decides for
/// `rerun-if-changed`: a watched path is gone or holds a newer file.
fn stale(watched: &[PathBuf], since: SystemTime) -> bool {
    watched
        .iter()
        .any(|path| newest(path).is_none_or(|time| time > since))
}

/// The facts and watched paths now, and a moment after which any change
/// is newer even on a file system with coarse timestamps.
fn snapshot(dir: &Path) -> (build_script::Checkout, SystemTime) {
    let checkout = build_script::checkout(dir).expect("a Git checkout");
    let since = SystemTime::now();
    sleep(Duration::from_millis(1_100));
    (checkout, since)
}

/// `git pack-refs` leaves the branch only in `packed-refs`. The next commit
/// writes a loose ref and changes neither HEAD nor `packed-refs`.
#[test]
fn a_commit_on_a_packed_branch_runs_the_script_again() {
    let dir = package_repo("packed", &[]).unwrap();
    git_in(&dir, &["pack-refs", "--all"]);
    let (before, since) = snapshot(&dir);
    let loose = dir.join(".git").join("refs").join("heads").join("main");
    assert!(!loose.exists());

    git_in(&dir, &["commit", "-q", "--allow-empty", "-m", "two"]);
    assert!(loose.exists());
    let head_and_packed = [dir.join(".git/HEAD"), dir.join(".git/packed-refs")];
    assert!(!stale(&head_and_packed, since), "the case under test");
    assert!(stale(&before.watched, since), "{:?}", before.watched);
    let after = build_script::checkout(&dir).unwrap();
    assert_ne!(after.commit, before.commit);
    let _ = fs::remove_dir_all(&dir);
}

/// Unstaging a change whose file already matches the commit changes only
/// the index, here that of a linked worktree.
#[test]
fn unstaging_alone_runs_the_script_again() {
    let dir = package_repo("index", &[]).unwrap();
    let tree = dir.with_extension("worktree");
    let _ = fs::remove_dir_all(&tree);
    git_in(
        &dir,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "linked",
            tree.to_str().unwrap(),
        ],
    );
    let lib = tree.join("src").join("lib.rs");
    let original = fs::read(&lib).unwrap();
    fs::write(&lib, "pub fn two() {}\n").unwrap();
    git_in(&tree, &["add", "src/lib.rs"]);
    fs::write(&lib, &original).unwrap();
    let (before, since) = snapshot(&tree);
    assert!(before.dirty, "the staged change differs from the commit");

    git_in(&tree, &["reset", "-q", "--", "src/lib.rs"]);
    // As in the build script, only the inputs that exist are watched.
    let inputs: Vec<PathBuf> = build_script::INPUTS
        .iter()
        .map(|input| tree.join(input))
        .filter(|path| path.exists())
        .collect();
    assert!(!stale(&inputs, since), "the case under test");
    assert!(stale(&before.watched, since), "{:?}", before.watched);
    assert!(!build_script::checkout(&tree).unwrap().dirty);
    let _ = fs::remove_dir_all(&tree);
    let _ = fs::remove_dir_all(&dir);
}

/// A reftable stores every ref update in its own directory.
#[test]
fn a_commit_with_reftable_runs_the_script_again() {
    let Some(dir) = package_repo("reftable", &["--ref-format=reftable"]) else {
        eprintln!("skipped: this git cannot create a reftable repository");
        return;
    };
    let (before, since) = snapshot(&dir);
    git_in(&dir, &["commit", "-q", "--allow-empty", "-m", "two"]);
    assert!(stale(&before.watched, since), "{:?}", before.watched);
    let after = build_script::checkout(&dir).unwrap();
    assert_ne!(after.commit, before.commit);
    let _ = fs::remove_dir_all(&dir);
}
