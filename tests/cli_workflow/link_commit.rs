//! `art run link-commit --oid` records the full OID of the commit it names,
//! and the cache resolves links recorded with an abbreviated OID before
//! only where PR evidence ties a commit to them.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

use super::{art_bin, run_git, temp_dir};

#[path = "link_commit/rewrites.rs"]
mod rewrites;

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
        self.art_env(cwd, &[], args)
    }

    /// `art` with further environment variables.
    fn art_env(&self, cwd: &Path, env: &[(&str, &Path)], args: &[&str]) -> Output {
        self.art_in(&self.data, cwd, env, args)
    }

    /// `art` on the data repository `data`.
    fn art_in(&self, data: &Path, cwd: &Path, env: &[(&str, &Path)], args: &[&str]) -> Output {
        Command::new(art_bin())
            .current_dir(cwd)
            .env("ART_CONFIG", self.root.join("config.json"))
            .env("ART_LANG", "en")
            .env("GIT_CEILING_DIRECTORIES", &self.root)
            .envs(env.iter().copied())
            .args(["--json", "--repo", "demo", "--data-repo"])
            .arg(data)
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
        self.link_env(cwd, &[], run, oid)
    }

    fn link_env(&self, cwd: &Path, env: &[(&str, &Path)], run: &str, oid: &str) -> Output {
        self.art_env(
            cwd,
            env,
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

/// A refusal with exit code 2 and the given code, before recording a link.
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
fn explicit_oid_can_fetch_in_a_partial_clone_even_on_refusal() {
    let w = Workspace::new("link-partial", "sha1");
    let head = w.commit("feature", "implementation");
    let blob = run_git(&w.work, &["rev-parse", "HEAD:feature"]);
    let clone = &w.outside;
    crate::partial_clone(&w.work, clone);
    let desc = w.json(clone, &["describe", "run", "link-commit"]);
    crate::diagnostics::assert_git_fetch(&desc);
    assert_eq!(
        desc["effects"]["without_oid"],
        json!({"network":"none", "writes":["records","local_state"]})
    );

    let start = w.json(
        clone,
        &[
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            TASK,
        ],
    );
    let file = Path::new(start["jsonl_path"].as_str().unwrap());
    let missing = crate::missing_objects(clone);
    assert!(missing.contains(&blob));
    assert_eq!(w.json(clone, &["run", "link-commit"])["original_oid"], head);
    assert_eq!(crate::missing_objects(clone), missing);

    // Git has to read the object to reject it as a non-commit.
    refused(
        &w.art(clone, &["run", "link-commit", "--oid", &blob]),
        "unknown_commit",
    );
    assert!(!crate::missing_objects(clone).contains(&blob));
    assert_eq!(Workspace::linked(file), [head]);
    w.json(clone, &["run", "end", "--status", "succeeded"]);
}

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

/// Git can only vouch for the object database it reads, and shared
/// history proves no identity, so `--oid` is expanded only in a worktree of
/// the repository where the Run is active: its own, or a linked worktree.
#[test]
fn abbreviations_expand_only_where_the_run_is_active() {
    for (format, len) in FORMATS {
        let w = Workspace::new("link-source", format);
        let (run, file) = w.start();
        let other = w.root.join("other");
        fs::create_dir(&other).unwrap();
        run_git(
            &other,
            &[
                "init",
                "--template=",
                "-b",
                "main",
                &format!("--object-format={format}"),
            ],
        );
        run_git(
            &other,
            &[
                "-c",
                "user.name=Test Agent",
                "-c",
                "user.email=test@example.com",
                "commit",
                "--allow-empty",
                "-q",
                "-m",
                "elsewhere",
            ],
        );
        let foreign = run_git(&other, &["rev-parse", "HEAD"]);
        let before = fs::read(&file).unwrap();
        // Another repository holds the commit, but not the Run.
        refused(
            &w.link(&other, &run, &foreign[..10]),
            "abbreviated_oid_unconfirmed_repository",
        );
        // In the Run's worktree, a variable that points Git at objects the
        // Git directories on disk do not show leaves the checkout
        // unconfirmed, even one that names the Run's own repository.
        let objects = other.join(".git/objects");
        let git_dir = w.work.join(".git");
        for env in [
            ("GIT_OBJECT_DIRECTORY", objects.as_path()),
            ("GIT_ALTERNATE_OBJECT_DIRECTORIES", objects.as_path()),
            ("GIT_COMMON_DIR", other.join(".git").as_path()),
            ("GIT_DIR", git_dir.as_path()),
        ] {
            refused(
                &w.link_env(&w.work, &[env], &run, &foreign[..10]),
                "abbreviated_oid_unconfirmed_repository",
            );
        }
        assert_eq!(fs::read(&file).unwrap(), before, "{format}");

        // A linked worktree of the repository where the Run is active.
        let mine = w.commit("one.txt", "feat: one");
        let tree = w.root.join("tree");
        run_git(
            &w.work,
            &["worktree", "add", "-q", "--detach", tree.to_str().unwrap()],
        );
        let linked: Value =
            serde_json::from_slice(&w.link(&tree, &run, &mine[..7]).stdout).unwrap();
        assert_eq!(linked["original_oid"], mine.as_str());

        // Where it cannot be confirmed, a full OID is taken as given.
        let linked: Value =
            serde_json::from_slice(&w.link(&other, &run, &foreign.to_ascii_uppercase()).stdout)
                .unwrap();
        assert_eq!(linked["original_oid"], foreign.as_str());
        assert_eq!(Workspace::linked(&file), [mine.clone(), foreign.clone()]);

        // A Run that is active nowhere ties no checkout to it.
        let id = w.json(&w.work, &["new-id"])["run_id"]
            .as_str()
            .unwrap()
            .to_owned();
        refused(
            &w.link(&w.work, &id, &mine[..7]),
            "abbreviated_oid_unconfirmed_repository",
        );
        let linked: Value = serde_json::from_slice(&w.link(&w.work, &id, &mine).stdout).unwrap();
        assert_eq!(linked["original_oid"], mine.as_str());

        // A Run active in a linked worktree is seen from the main one.
        let started = w.json(
            &tree,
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
        let second = started["run_id"].as_str().unwrap();
        let linked: Value =
            serde_json::from_slice(&w.link(&w.work, second, &mine[..7]).stdout).unwrap();
        assert_eq!(linked["original_oid"], mine.as_str());

        // An explicit end keeps the pointer, which then proves no open
        // Run, in either worktree; a full OID is still taken.
        let before = fs::read(&file).unwrap();
        w.json(
            &w.work,
            &[
                "run",
                "end",
                "--run",
                &run,
                "--year-month",
                MONTH,
                "--status",
                "succeeded",
            ],
        );
        assert!(w.work.join(".git/art/active-run.json").is_file());
        let ended = fs::read(&file).unwrap();
        assert!(ended.starts_with(&before) && ended.len() > before.len());
        for dir in [&w.work, &tree] {
            refused(
                &w.link(dir, &run, &mine[..7]),
                "abbreviated_oid_unconfirmed_repository",
            );
        }
        let out = w.art(&w.work, &["run", "link-commit", "--oid", &mine[..7]]);
        refused(&out, "abbreviated_oid_unconfirmed_repository");
        assert_eq!(fs::read(&file).unwrap(), ended, "{format}");
        let late = w.commit("three.txt", "fix: late");
        let linked: Value = serde_json::from_slice(&w.link(&w.work, &run, &late).stdout).unwrap();
        assert_eq!(linked["original_oid"], late.as_str());

        // So does an end that clears it.
        let file2 = PathBuf::from(started["jsonl_path"].as_str().unwrap());
        w.json(&tree, &["run", "end", "--status", "succeeded"]);
        let ended = fs::read(&file2).unwrap();
        refused(
            &w.link(&w.work, second, &mine[..7]),
            "abbreviated_oid_unconfirmed_repository",
        );
        assert_eq!(fs::read(&file2).unwrap(), ended, "{format}");
        assert_eq!((mine.len(), foreign.len()), (len, len));
    }
}

/// An active pointer vouches only for its own target. Another data
/// repository of the dataset that holds no record of the Run gets no
/// expanded abbreviation and no new Run file; a full OID still creates one
/// there, as an explicit `--run` always could.
#[test]
fn a_pointer_vouches_only_for_its_own_data_repository() {
    for (format, len) in FORMATS {
        let w = Workspace::new("link-data", format);
        let (run, file) = w.start();
        let mine = w.commit("one.txt", "feat: one");
        let other = w.root.join("other-data");
        fs::create_dir(&other).unwrap();
        super::support::declare(&other, "demo");
        let link = |oid: &str| {
            w.art_in(
                &other,
                &w.work,
                &[],
                &[
                    "run",
                    "link-commit",
                    "--run",
                    &run,
                    "--year-month",
                    MONTH,
                    "--oid",
                    oid,
                ],
            )
        };
        let runs = other.join("data/v1/repos/demo/runs");
        let before = fs::read(&file).unwrap();
        for prefix in [&mine[..7], &mine[..len - 1]] {
            refused(&link(prefix), "abbreviated_oid_unconfirmed_repository");
        }
        assert!(!runs.exists(), "{format}");
        assert_eq!(fs::read(&file).unwrap(), before, "{format}");

        // The pointer's own data repository still gets the expansion.
        let linked: Value =
            serde_json::from_slice(&w.link(&w.work, &run, &mine[..7]).stdout).unwrap();
        assert_eq!(linked["original_oid"], mine.as_str());

        let out = link(&mine);
        assert!(out.status.success(), "{out:?}");
        let created: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(created["original_oid"], mine.as_str());
        assert!(Path::new(created["path"].as_str().unwrap()).starts_with(&runs));
    }
}

/// A clone of the Run's repository and a fork of it share its history, the
/// Run's start included, and may even name the target repository as a
/// remote; neither proves that it is the repository the Run works in, so
/// neither expands an abbreviation, while a full OID is taken as given.
#[test]
fn shared_history_does_not_expand_abbreviations() {
    for (format, len) in FORMATS {
        let w = Workspace::new("link-fork", format);
        let (run, file) = w.start();
        let mine = w.commit("one.txt", "feat: one");
        let clone = w.root.join("clone");
        let fork = w.root.join("fork");
        for dir in [&clone, &fork] {
            run_git(
                &w.root,
                &[
                    "clone",
                    "-q",
                    w.work.to_str().unwrap(),
                    dir.to_str().unwrap(),
                ],
            );
        }
        let target = "https://github.com/illusion-tech/demo.git";
        run_git(&clone, &["remote", "set-url", "origin", target]);
        run_git(
            &fork,
            &[
                "remote",
                "set-url",
                "origin",
                "https://github.com/someone/demo.git",
            ],
        );
        run_git(&fork, &["remote", "add", "upstream", target]);
        fs::write(fork.join("two.txt"), "fork").unwrap();
        run_git(&fork, &["add", "two.txt"]);
        run_git(
            &fork,
            &[
                "-c",
                "user.name=Test Agent",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-q",
                "-m",
                "feat: fork only",
            ],
        );
        let theirs = run_git(&fork, &["rev-parse", "HEAD"]);
        let before = fs::read(&file).unwrap();
        for (dir, oid) in [(&clone, &mine), (&fork, &mine), (&fork, &theirs)] {
            for prefix in [&oid[..7], &oid[..len - 1]] {
                refused(
                    &w.link(dir, &run, prefix),
                    "abbreviated_oid_unconfirmed_repository",
                );
            }
        }
        assert_eq!(fs::read(&file).unwrap(), before, "{format}");

        let linked: Value = serde_json::from_slice(&w.link(&fork, &run, &theirs).stdout).unwrap();
        assert_eq!(linked["original_oid"], theirs.as_str());
        assert_eq!(Workspace::linked(&file), [theirs]);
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

/// Links recorded before `link-commit` expanded `--oid` keep their
/// abbreviation. The cache resolves one only to the single commit of all
/// PR records that starts with it, when PR evidence ties that commit to the
/// link: its `Agent-Run:` trailer names the Run, or the link names its PR.
#[test]
fn recorded_abbreviations_resolve_only_to_an_attributed_unique_commit() {
    let w = Workspace::new("link-recorded", "sha1");
    let (run, file) = w.start();
    let oid =
        |head: &str, fill: char| format!("{head}{}", fill.to_string().repeat(40 - head.len()));
    let mapping = |original: &str, by: Option<&str>, main: Option<&str>, reason: Option<&str>| {
        json!({
            "original_oid": original, "main_oid": main,
            "primary_run_id": by, "unresolved_reason": reason
        })
    };
    let mine = Some(run.as_str());
    let other_run = "run_01m909mq86pspgg5e6rbqfn55g";
    let mismatch = "patch_id_mismatch: same position/message has different diff";
    let prs = [
        (
            1,
            vec![
                mapping(&oid("1111111", 'a'), mine, Some(&"e".repeat(40)), None),
                mapping(&oid("4444444", '0'), mine, Some(&"c".repeat(40)), None),
                mapping(&oid("5555555", 'a'), mine, Some(&"b".repeat(40)), None),
                mapping(&oid("8888888", 'a'), None, Some(&"8".repeat(40)), None),
                mapping(
                    &oid("9999999", 'a'),
                    Some(other_run),
                    Some(&"9".repeat(40)),
                    None,
                ),
                // Not a full OID, so no commit.
                mapping("aaaaaaab12", mine, Some(&"a".repeat(40)), None),
                mapping(&oid("abcdef1", '2'), mine, Some(&"3".repeat(40)), None),
            ],
        ),
        (
            3,
            // A string that a link holds too names no commit, with no
            // evidence that ties it to the link.
            vec![mapping("bbbbbbb12", None, Some(&"b".repeat(40)), None)],
        ),
        (
            2,
            vec![
                mapping(&oid("2222222", 'b'), None, Some(&"f".repeat(40)), None),
                mapping(&oid("333333", 'c'), mine, Some(&"d".repeat(40)), None),
                mapping(&oid("4444444", '1'), None, Some(&"1".repeat(40)), None),
                mapping(&oid("6666666", 'a'), mine, None, Some(mismatch)),
            ],
        ),
    ];
    let bucket = w.data.join("data/v1/repos/demo/prs/0000-0999");
    fs::create_dir_all(&bucket).unwrap();
    for (pr, mappings) in prs {
        let record = json!({
            "schema_version": 1, "repo": "demo", "pr_number": pr, "task_id": null,
            "merged": true, "review_rework_rounds": null, "first_review_passed": null,
            "commit_mappings": mappings
        });
        fs::write(bucket.join(format!("pr-{pr}.json")), record.to_string()).unwrap();
    }
    let full = "7".repeat(40);
    let one = oid("1111111", 'a');
    let upper = oid("abcdef1", '2').to_ascii_uppercase();
    let mut text = fs::read_to_string(&file).unwrap();
    for (original, pr) in [
        // Linked short, then again in full, as #155 found.
        ("1111111", None),
        (one.as_str(), None),
        ("2222222BB", Some(2)),
        ("333333", None),
        ("4444444", None),
        ("5555555", Some(2)),
        ("6666666", None),
        (full.as_str(), None),
        ("8888888", None),
        ("9999999", None),
        ("aaaaaaa", None),
        ("bbbbbbb12", None),
        // An earlier writer kept a full OID in upper case.
        (upper.as_str(), None),
        ("abcdef1", None),
    ] {
        let event = json!({
            "schema_version": 3, "ingest_event_id": format!("art_cli:{run}:commit:{original}"),
            "native_event_id": null, "run_id": run, "recorded_at_ms": 1_796_724_000_000_i64,
            "event_type": "commit_linked", "original_oid": original, "main_oid": null,
            "pr_number": pr, "link_role": "primary_author", "unresolved_reason": null
        });
        text.push_str(&format!("{event}\n"));
    }
    fs::write(&file, &text).unwrap();
    w.json(&w.work, &["run", "end", "--status", "succeeded"]);
    let recorded = fs::read(&file).unwrap();

    let doctor = w.json(&w.work, &["report", "doctor"]);
    let unresolved: Vec<_> = doctor["unresolved_commits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| {
            assert_eq!(c["run_id"], run.as_str());
            (
                c["original_oid"].clone(),
                c["pr_number"].clone(),
                c["unresolved_reason"].clone(),
            )
        })
        .collect();
    let abbreviated = json!(
        "abbreviated_oid: no single PR commit attributed to this Run or to the linked PR starts with it"
    );
    assert_eq!(
        unresolved,
        [
            // Too short, although one commit of the Run starts with it.
            (json!("333333"), Value::Null, abbreviated.clone()),
            // Two commits of two PRs start with it.
            (json!("4444444"), Value::Null, abbreviated.clone()),
            // The commit belongs to another PR than the link names.
            (json!("5555555"), json!(2), abbreviated.clone()),
            // Resolved to its full OID, whose own mapping is unresolved.
            (json!(oid("6666666", 'a')), json!(2), json!(mismatch)),
            // A full OID that no PR maps is no abbreviation.
            (json!(full), Value::Null, Value::Null),
            // Nothing ties the only commit to this Run.
            (json!("8888888"), Value::Null, abbreviated.clone()),
            // The commit's trailer names another Run.
            (json!("9999999"), Value::Null, abbreviated.clone()),
            // Only an abbreviated mapping starts with it.
            (json!("aaaaaaa"), Value::Null, abbreviated.clone()),
            // The same abbreviation in a PR record is no evidence.
            (json!("bbbbbbb12"), Value::Null, abbreviated),
        ]
    );
    // The short and the full link of one commit count once, whatever the
    // case of the full one; the Run file keeps them as recorded.
    let runs = w.json(&w.work, &["run", "list"]);
    assert_eq!(runs[0]["commit_count"], 12, "{runs}");
    assert_eq!(fs::read(&file).unwrap(), recorded);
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
