//! Records where this build of `art` comes from, for `art --version` and
//! `art version`.
//!
//! Only the git command line reads the repository: this repository uses
//! SHA-256 object IDs, which libraries such as libgit2 do not read reliably.
//! A value that cannot be read is left empty and reported as null; it is
//! never guessed.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The tracked paths whose content goes into the binary. `dirty` looks at
/// these only, and a change to any of them runs this script again.
const INPUTS: &[&str] = &[
    "build.rs",
    "Cargo.lock",
    "Cargo.toml",
    "locales",
    "registry",
    "rust-toolchain.toml",
    "src",
];

/// Variables that would point git at another repository than the one that
/// holds this package.
const GIT_REDIRECTS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_NAMESPACE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_WORK_TREE",
];

struct Checkout {
    commit: String,
    commit_date: String,
    dirty: bool,
    watched: Vec<PathBuf>,
}

fn main() {
    let dir = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("set by Cargo"));
    println!("cargo:rerun-if-changed=build.rs");
    // `cargo package` writes `Cargo.toml.orig` into every package it builds,
    // including the copy that `cargo publish` verifies inside this
    // repository's `target/`. Never ask git about a package: the directory
    // that holds it may belong to an unrelated working tree.
    let (source, checkout) = if dir.join("Cargo.toml.orig").is_file() {
        // That verification shares this script's output with the checkout's
        // own builds. Cargo resolves a relative path against the package
        // being built, and the checkout has no `Cargo.toml.orig`, so its next
        // build runs this script again instead of reporting `crates_io`.
        println!("cargo:rerun-if-changed=Cargo.toml.orig");
        ("crates_io", None)
    } else {
        // An edit, checkout or reset of an input changes the input itself.
        // Inputs stay relative to the package being built: a package lacks
        // `registry`, so its verification never takes over the facts of this
        // checkout either. A path that does not exist would run this script
        // on every build.
        for input in INPUTS.iter().filter(|input| dir.join(input).exists()) {
            println!("cargo:rerun-if-changed={input}");
        }
        match checkout(&dir) {
            Some(checkout) => ("git", Some(checkout)),
            None => ("unknown", None),
        }
    };
    set("ART_BUILD_SOURCE", source);
    match checkout {
        Some(checkout) => {
            for path in &checkout.watched {
                println!("cargo:rerun-if-changed={}", path.display());
            }
            set("ART_BUILD_COMMIT", &checkout.commit);
            set("ART_BUILD_COMMIT_DATE", &checkout.commit_date);
            set(
                "ART_BUILD_DIRTY",
                if checkout.dirty { "true" } else { "false" },
            );
        }
        None => {
            set("ART_BUILD_COMMIT", "");
            set("ART_BUILD_COMMIT_DATE", "");
            set("ART_BUILD_DIRTY", "");
        }
    }
    set(
        "ART_BUILD_PROFILE",
        &env::var("PROFILE").unwrap_or_default(),
    );
    set("ART_BUILD_TARGET", &env::var("TARGET").unwrap_or_default());
    let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
    let rustc = Command::new(rustc)
        .arg("-V")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .unwrap_or_default();
    set("ART_BUILD_RUSTC", rustc.trim());
    set("ART_BUILD_INPUTS", &INPUTS.join(","));
}

fn set(name: &str, value: &str) {
    println!("cargo:rustc-env={name}={value}");
}

/// The commit of the working tree that tracks this package, or `None` when
/// any fact is unavailable: a partial answer is never reported as `git`.
fn checkout(dir: &Path) -> Option<Checkout> {
    git(dir, &["ls-files", "--error-unmatch", "--", "Cargo.toml"])?;
    let commit = git(dir, &["rev-parse", "--verify", "HEAD"])?;
    if !matches!(commit.len(), 40 | 64) || !commit.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let seconds = git(
        dir,
        &[
            "-c",
            "log.showSignature=false",
            "show",
            "-s",
            "--format=%ct",
            "HEAD",
        ],
    )?
    .parse::<i64>()
    .ok()?;
    // Compare without refreshing the index on disk, so that a build never
    // takes the index lock from a git command running at the same time.
    let mut status = vec![
        "--no-optional-locks",
        "status",
        "--porcelain",
        "--untracked-files=no",
        "--",
    ];
    status.extend_from_slice(INPUTS);
    let dirty = !git(dir, &status)?.is_empty();

    // A commit moves HEAD or its branch. Staging changes neither `commit` nor
    // `dirty`, so the index is not watched: tools that refresh it would
    // otherwise rebuild the binary for nothing.
    let mut watched = Vec::new();
    let mut git_paths = vec!["HEAD".to_owned(), "packed-refs".into()];
    if let Some(branch) = git(dir, &["symbolic-ref", "-q", "HEAD"]) {
        git_paths.push(branch);
    }
    for name in git_paths {
        let path = PathBuf::from(git(dir, &["rev-parse", "--git-path", &name])?);
        watched.push(if path.is_absolute() {
            path
        } else {
            dir.join(path)
        });
    }
    // A missing ref, such as one that only `packed-refs` holds, is skipped.
    watched.retain(|path: &PathBuf| path.exists());
    Some(Checkout {
        commit: commit.to_ascii_lowercase(),
        commit_date: utc_date(seconds),
        dirty,
        watched,
    })
}

/// The trimmed standard output of a successful git command in `dir`.
fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let mut command = Command::new("git");
    command.arg("-C").arg(dir).args(args);
    for name in GIT_REDIRECTS {
        command.env_remove(name);
    }
    let out = command.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?;
    Some(text.trim().to_owned())
}

/// The UTC calendar date `YYYY-MM-DD` of a Unix time in seconds.
fn utc_date(seconds: i64) -> String {
    // Howard Hinnant's civil_from_days.
    let z = seconds.div_euclid(86_400) + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}
