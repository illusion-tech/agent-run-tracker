//! `art run link-commit --oid` records the full OID of the commit it names.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

use super::{art_bin, run_git, temp_dir};

const MONTH: &str = "2026-12";
const TASK: &str = "gh:illusion-tech/demo#1";

/// A business repository `work` in the given object format, a data
/// repository `data` beside it, and `outside`, a directory in no repository.
struct Workspace {
    root: PathBuf,
    work: PathBuf,
    data: PathBuf,
    outside: PathBuf,
}

impl Workspace {
    fn new(label: &str, format: &str) -> Self {
        let root = temp_dir(label);
        let work = root.join("work");
        let data = root.join("data");
        let outside = root.join("outside");
        for dir in [&work, &data, &outside] {
            fs::create_dir(dir).unwrap();
        }
        run_git(
            &work,
            &[
                "init",
                "--template=",
                "-b",
                "main",
                &format!("--object-format={format}"),
            ],
        );
        run_git(&work, &["config", "user.name", "Test Agent"]);
        run_git(&work, &["config", "user.email", "test@example.com"]);
        run_git(&work, &["commit", "--allow-empty", "-q", "-m", "base"]);
        super::support::declare(&data, "demo");
        Self {
            root,
            work,
            data,
            outside,
        }
    }

    fn art(&self, cwd: &Path, args: &[&str]) -> Output {
        Command::new(art_bin())
            .current_dir(cwd)
            .env("ART_CONFIG", self.root.join("config.json"))
            .env("ART_LANG", "en")
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .args(["--json", "--repo", "demo", "--data-repo"])
            .arg(&self.data)
            .args(args)
            .output()
            .expect("spawn art")
    }

    fn json(&self, cwd: &Path, args: &[&str]) -> Value {
        let out = self.art(cwd, args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    /// Start a Run in `work` and return its ID and file.
    fn start(&self) -> (String, PathBuf) {
        let started = self.json(
            &self.work,
            &[
                "run",
                "start",
                "--harness",
                "openai/codex/cli",
                "--task",
                TASK,
                "--year-month",
                MONTH,
            ],
        );
        (
            started["run_id"].as_str().unwrap().to_owned(),
            PathBuf::from(started["jsonl_path"].as_str().unwrap()),
        )
    }

    /// Commit a change to `file` and return the commit's OID.
    fn commit(&self, file: &str, message: &str) -> String {
        fs::write(self.work.join(file), message).unwrap();
        run_git(&self.work, &["add", file]);
        run_git(&self.work, &["commit", "-q", "-m", message]);
        run_git(&self.work, &["rev-parse", "HEAD"])
    }

    fn link(&self, cwd: &Path, run: &str, oid: &str) -> Output {
        self.art(
            cwd,
            &[
                "run",
                "link-commit",
                "--run",
                run,
                "--year-month",
                MONTH,
                "--oid",
                oid,
            ],
        )
    }

    /// The `original_oid` of every commit link of a Run file.
    fn linked(file: &Path) -> Vec<String> {
        fs::read_to_string(file)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|event| event["event_type"] == "commit_linked")
            .map(|event| event["original_oid"].as_str().unwrap().to_owned())
            .collect()
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// A refusal with exit code 2 and the given code, before any write.
fn refused(out: &Output, code: &str) {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty(), "{out:?}");
    let err: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(err["kind"], "validation", "{err}");
    assert!(
        err["error"]
            .as_str()
            .unwrap()
            .ends_with(&format!("({code})")),
        "{err}"
    );
}

/// The full lengths of the two object formats.
const FORMATS: [(&str, usize); 2] = [("sha1", 40), ("sha256", 64)];

#[test]
fn abbreviations_are_recorded_in_full_and_resolve_after_sync_pr() {
    for (format, len) in FORMATS {
        let w = Workspace::new("link-abbrev", format);
        let (run, file) = w.start();
        run_git(&w.work, &["checkout", "-q", "-b", "feat"]);
        let first = w.commit("one.txt", "feat: one");
        let second = w.commit("two.txt", "feat: two");
        assert_eq!((first.len(), second.len()), (len, len));

        let linked = w.json(&w.work, &["run", "link-commit", "--oid", &first[..7]]);
        assert_eq!(linked["original_oid"], first.as_str());
        assert_eq!(linked["run_id"], run.as_str());
        // Git's case of hexadecimal digits does not matter, and forty digits
        // abbreviate a SHA-256 name.
        let abbreviation = second[..if format == "sha256" { 40 } else { 12 }].to_ascii_uppercase();
        let linked = w.json(&w.work, &["run", "link-commit", "--oid", &abbreviation]);
        assert_eq!(linked["original_oid"], second.as_str());
        assert_eq!(
            Workspace::linked(&file)[..2],
            [first.clone(), second.clone()]
        );
        w.json(&w.work, &["run", "end", "--status", "succeeded"]);

        let synced = w.json(
            &w.work,
            &[
                "sync",
                "pr",
                "--pr",
                "7",
                "--pr-range",
                "main..feat",
                "--main-range",
                "main..feat",
            ],
        );
        assert_eq!(
            (synced["resolved"].clone(), synced["total_commits"].clone()),
            (json!(2), json!(2))
        );
        let doctor = w.json(&w.work, &["report", "doctor"]);
        assert_eq!(doctor["unresolved_commits"], json!([]), "{format}");
    }
}

#[test]
fn oids_that_name_no_single_commit_are_refused_without_a_write() {
    for (format, len) in FORMATS {
        let w = Workspace::new("link-refused", format);
        let (run, file) = w.start();
        let head = run_git(&w.work, &["rev-parse", "HEAD"]);
        let before = fs::read(&file).unwrap();

        // Nothing in the repository starts with a digit HEAD does not.
        let other = if head.starts_with('0') { "1" } else { "0" };
        for oid in [other.repeat(7), other.repeat(len)] {
            refused(&w.link(&w.work, &run, &oid), "unknown_commit");
        }
        for oid in ["", "abc", "xyz1234", "abc 123", &"a".repeat(65)] {
            refused(&w.link(&w.work, &run, oid), "invalid_oid");
        }
        let prefix = colliding_prefix(&w.work);
        refused(&w.link(&w.work, &run, &prefix), "ambiguous_oid");
        assert_eq!(fs::read(&file).unwrap(), before, "{format}");

        // Outside a repository only a full OID is accepted.
        for oid in [&head[..7], &head[..len - 1], &"a".repeat(41)] {
            refused(
                &w.link(&w.outside, &run, oid),
                "abbreviated_oid_outside_repository",
            );
        }
        assert_eq!(fs::read(&file).unwrap(), before, "{format}");
        let upper = head.to_ascii_uppercase();
        let linked: Value =
            serde_json::from_slice(&w.link(&w.outside, &run, &upper).stdout).unwrap();
        assert_eq!(linked["original_oid"], head.as_str());
        // A full OID needs no repository and is not looked up there.
        let full = "b".repeat(len);
        let linked: Value =
            serde_json::from_slice(&w.link(&w.outside, &run, &full).stdout).unwrap();
        assert_eq!(linked["original_oid"], full.as_str());
        assert_eq!(Workspace::linked(&file), [head.clone(), full]);
    }
}

#[test]
fn refusals_are_localized() {
    let w = Workspace::new("link-i18n", "sha1");
    let (run, _) = w.start();
    for (lang, expected) in [
        ("en", "Outside a Git repository only a full OID is accepted"),
        ("zh-CN", "不在 Git 仓库中时只接受完整 OID"),
    ] {
        let out = Command::new(art_bin())
            .current_dir(&w.outside)
            .env("ART_CONFIG", w.root.join("config.json"))
            .env("GIT_CEILING_DIRECTORIES", &w.root)
            .args(["--lang", lang, "--repo", "demo", "--data-repo"])
            .arg(&w.data)
            .args(["run", "link-commit", "--run", &run, "--year-month", MONTH])
            .args(["--oid", "abc1234"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let err = String::from_utf8(out.stderr).unwrap();
        assert!(
            err.contains(expected)
                && err.contains("abc1234")
                && err.contains("(abbreviated_oid_outside_repository)"),
            "{err}"
        );
    }
}

/// A four-digit prefix that two commits of `repo` share, from commits made
/// for it on a branch of their own.
fn colliding_prefix(repo: &Path) -> String {
    let mut script = String::new();
    for i in 1..=1500 {
        let message = format!("commit {i}\n");
        script.push_str(&format!(
            "commit refs/heads/many\nmark :{i}\ncommitter Test <test@example.com> 1700000000 +0000\ndata {}\n{message}",
            message.len()
        ));
        if i > 1 {
            script.push_str(&format!("from :{}\n", i - 1));
        }
        script.push('\n');
    }
    let mut child = Command::new("git")
        .current_dir(repo)
        .args(["fast-import", "--quiet"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    let mut seen = std::collections::HashSet::new();
    run_git(repo, &["rev-list", "refs/heads/many"])
        .lines()
        .map(|oid| oid[..4].to_owned())
        .find(|prefix| !seen.insert(prefix.clone()))
        .expect("1500 commits share a four-digit prefix")
}
