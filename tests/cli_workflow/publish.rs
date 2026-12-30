//! `art publish` through the CLI: the JSON of a dry run and of a push to a
//! bare repository that stands in for the remote.
use std::path::{Path, PathBuf};
use std::process::Output;

use serde_json::Value;

use super::{run_art, run_git, temp_dir};

fn art(cwd: &Path, args: &[&str]) -> Output {
    let mut all = vec!["--json", "--data-repo", ".", "--repo", "demo"];
    all.extend_from_slice(args);
    run_art(cwd, &cwd.join(".art-config.json"), &all)
}

fn json(cwd: &Path, args: &[&str]) -> Value {
    let out = art(cwd, args);
    assert!(out.status.success(), "{args:?}: {out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

fn publication_repo(label: &str) -> (PathBuf, PathBuf, PathBuf) {
    let root = temp_dir(label);
    let remote = root.join("remote.git");
    run_git(
        &root,
        &[
            "init",
            "--quiet",
            "--bare",
            "-b",
            "main",
            remote.to_str().unwrap(),
        ],
    );
    let data = root.join("data");
    std::fs::create_dir(&data).unwrap();
    run_git(&data, &["init", "--quiet", "-b", "main"]);
    for (key, value) in [
        ("user.name", "Test Agent"),
        ("user.email", "agent@example.com"),
        ("commit.gpgsign", "false"),
    ] {
        run_git(&data, &["config", key, value]);
    }
    std::fs::write(data.join(".gitignore"), ".art-config.json\n").unwrap();
    super::declare_datasets(&data);
    run_git(&data, &["add", "-A"]);
    run_git(&data, &["commit", "--quiet", "-m", "base"]);
    run_git(
        &data,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    run_git(&data, &["push", "--quiet", "origin", "main"]);
    (root, remote, data)
}

#[test]
fn publication_selection_preserves_the_recovery_action() {
    use std::fs;
    let (root, _, data) = publication_repo("publish-selection");
    let task = "gh:illusion-tech/demo#1";
    let started = json(
        &data,
        &[
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            task,
        ],
    );
    let run = started["run_id"].as_str().unwrap();
    let check = |unit: [&str; 2], code, retry| {
        for lang in ["en", "zh-CN"] {
            let out = art(
                &data,
                &[
                    "--lang",
                    lang,
                    "publish",
                    unit[0],
                    unit[1],
                    "--via",
                    "push",
                    "--dry-run",
                ],
            );
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            assert!(out.stdout.is_empty());
            let diag: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(diag["code"], code, "{diag}");
            assert_eq!(diag["retry"], retry);
            assert_eq!(diag["steps"]["push"], "not_started");
        }
    };
    check(["--run", run], "run_not_ended", "verify_target");
    let ended = json(&data, &["run", "end", "--status", "succeeded"]);
    let prs = data.join("data/v1/repos/demo/prs/0000-0999");
    fs::create_dir_all(&prs).unwrap();
    fs::write(
        prs.join("pr-7.json"),
        serde_json::json!({
            "schema_version":1,"repo":"demo","pr_number":7,"task_id":task,"merged":true,
            "review_rework_rounds":1,"first_review_passed":false,"commit_mappings":[]
        })
        .to_string(),
    )
    .unwrap();
    fs::write(
        data.join("batch.json"),
        serde_json::json!({
            "schema_version":1,"repo":"demo","task_id":task,"links":[{
                "id":"101","run":run,"kind":"repair","scope":{"kind":"run"},
                "source":{"kind":"github_review","pr":7,"round":1,"id":"7001"}
            }]
        })
        .to_string(),
    )
    .unwrap();
    json(&data, &["sync", "links", "--file", "batch.json"]);
    // Change the evidence after binding the link to the original duration.
    let path = started["jsonl_path"].as_str().unwrap();
    let raw = fs::read_to_string(path).unwrap();
    let ms = ended["wall_time_ms"].as_u64().unwrap();
    let changed = raw.replace(
        &format!(r#""run_wall_time_ms":{ms}"#),
        &format!(r#""run_wall_time_ms":{}"#, ms + 1),
    );
    assert_ne!(changed, raw);
    fs::write(path, changed).unwrap();
    assert_eq!(
        json(&data, &["report", "links", task])["links"][0]["status"],
        "stale_selection"
    );
    check(["--task", task], "stale_selection", "preview");
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn publish_reports_what_it_pushes() {
    let (root, remote, data) = publication_repo("publish-cli");

    let task = "gh:illusion-tech/demo#1";
    json(
        &data,
        &[
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            task,
        ],
    );
    json(&data, &["run", "end", "--status", "succeeded"]);

    let publish = ["publish", "--task", task, "--via", "push"];
    let mut dry = publish.to_vec();
    dry.push("--dry-run");
    let preview = json(&data, &dry);
    crate::diagnostics::check_receipt(&["publish"], &["dry_run"], &preview);
    assert_eq!(preview["ok"], true);
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["published"], false);
    assert_eq!(preview["base_current"], true);
    assert_eq!(preview["files"][0]["kind"], "run");
    assert_eq!(preview["files"][0]["status"], "added");
    assert!(preview.get("commit").is_none());

    // A read-only retry is distinct from an attempted write. An error
    // from the Git process cannot in general rule out a remote update.
    let missing = root.join("absent.git");
    run_git(
        &data,
        &["remote", "set-url", "origin", missing.to_str().unwrap()],
    );
    for lang in ["en", "zh-CN"] {
        let mut args = dry.clone();
        args.extend(["--lang", lang, "--base-branch", "main"]);
        let out = art(&data, &args);
        assert_eq!(out.status.code(), Some(1));
        let v: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(v["code"], "preview_remote_read_failed", "{v}");
        assert_eq!(v["retry"], "retry");
        assert_eq!(v["steps"]["fetch_base"], "not_started");
        assert_eq!(v["steps"]["push"], "not_started");
    }
    run_git(
        &data,
        &["remote", "set-url", "origin", remote.to_str().unwrap()],
    );
    let refused = art(&data, &publish);
    assert_eq!(refused.status.code(), Some(2));
    let diag: Value = serde_json::from_slice(&refused.stderr).unwrap();
    assert_eq!(diag["code"], "publication_scope_changed");
    assert_eq!(diag["retry"], "preview");
    assert_eq!(diag["steps"]["push"], "not_started");
    for (lang, hint) in [
        ("zh-CN", "复核文件和目标"),
        ("en", "Review the files and destination"),
    ] {
        let refused = run_art(
            &data,
            &data.join(".art-config.json"),
            &[
                &["--data-repo", ".", "--repo", "demo", "--lang", lang][..],
                &publish,
            ]
            .concat(),
        );
        assert_eq!(refused.status.code(), Some(2));
        let error = String::from_utf8_lossy(&refused.stderr);
        assert!(
            error.contains("publication_scope_changed") && error.contains(hint),
            "{error}"
        );
    }
    let mut confirmed = publish.to_vec();
    confirmed.extend(["--expect-scope", preview["selection"].as_str().unwrap()]);

    // Deny the actual update in the disposable bare repository. A separate
    // push URL would instead be refused during destination verification.
    run_git(&remote, &["config", "receive.hideRefs", "refs/heads/main"]);
    for lang in ["en", "zh-CN"] {
        let mut args = confirmed.clone();
        args.extend(["--lang", lang]);
        let out = art(&data, &args);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        let v: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(v["code"], "push_outcome_unknown", "{v}");
        assert_eq!(v["retry"], "verify_target");
        assert_eq!(v["outcome"], "unknown");
        assert_eq!(v["branch"], "main");
        assert!(v["attempted_commit"].as_str().is_some());
        assert!(v.get("published").is_none() && v.get("commit").is_none());
        assert_eq!(v["steps"]["local_commit"], "completed");
        assert_eq!(v["steps"]["fetch_base"], "completed");
        assert_eq!(v["steps"]["push"], "unknown");
        assert_eq!(v["steps"]["pr_lookup"], "not_started");
    }
    run_git(&remote, &["config", "--unset", "receive.hideRefs"]);
    let pushed = json(&data, &confirmed);
    crate::diagnostics::check_receipt(&["publish"], &["expect_scope"], &pushed);
    assert_eq!(pushed["selection"], preview["selection"]);
    assert_eq!(pushed["published"], true);
    assert_eq!(pushed["task"], task);
    assert_eq!(pushed["base_branch"], "main");
    assert_eq!(
        pushed["commit"].as_str().unwrap(),
        run_git(&remote, &["rev-parse", "main"]).trim()
    );
    let again = json(&data, &publish);
    assert_eq!(again["published"], false);
    assert_eq!(again["files"][0]["status"], "unchanged");
    assert_eq!(json(&data, &confirmed)["published"], false);

    // A merge method needs auto-merge, and auto-merge needs a pull request.
    let out = art(
        &data,
        &[
            "publish",
            "--task",
            task,
            "--via",
            "pr",
            "--merge-method",
            "rebase",
        ],
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let out = art(
        &data,
        &["publish", "--task", task, "--via", "push", "--auto-merge"],
    );
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["kind"], "validation");
    let _ = std::fs::remove_dir_all(root);
}

/// `--via pr` where only the REST API answers, as in sessions whose proxy
/// closes GraphQL and the `gh pr` commands built on it: a `gh` that answers
/// only `gh api` REST calls and lists first a pull request from a branch of
/// the same name in a fork of the owner, and an `ssh` that serves
/// `github.com` from a local directory.
#[cfg(unix)]
mod rest_only {
    use std::ffi::OsString;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::{Command, Output};

    use serde_json::Value;

    use super::super::{art_bin, run_git, temp_dir};

    const GH: &str = r#"#!/bin/sh
# A gh where only the REST API answers.
state="$FAKE_GH_STATE"
echo "GH_HOST=$GH_HOST $*" | tr '\n' ' ' >> "$state/calls"
echo >> "$state/calls"
if [ "$1" != api ]; then
  echo "gh $1: GraphQL is not available (HTTP 403)" >&2
  exit 1
fi
branch=
page=1
for arg; do
  case "$arg" in
    head=example:*) branch="${arg#head=example:}" ;;
    head=*) branch="${arg#head=}" ;;
    page=*) page="${arg#page=}" ;;
  esac
done
# The pull request of this repository from branch $1, at the branch's head.
own() {
  sha=$(git --git-dir="$FAKE_FORGE/example/data.git" rev-parse "refs/heads/$1")
  printf '{"number":7,"html_url":"https://github.com/example/data/pull/7","auto_merge":null,"head":{"ref":"%s","sha":"%s","repo":{"full_name":"example/data"}},"base":{"ref":"main","sha":"0","repo":{"full_name":"example/data"}}}' "$1" "$sha"
}
# A pull request from a branch of the same name in a fork of the same
# owner, which the head filter of the list also returns.
fork() {
  printf '{"number":5,"html_url":"https://github.com/example/data/pull/5","auto_merge":{"merge_method":"merge"},"head":{"ref":"%s","sha":"0","repo":{"full_name":"example/data-fork"}},"base":{"ref":"main","sha":"0","repo":{"full_name":"example/data"}}}' "$1"
}
case "$*" in
  *graphql*)
    echo "gh: GraphQL is not available (HTTP 403)" >&2
    exit 1 ;;
  *"--method POST repos/example/data/pulls "*)
    echo "$branch" > "$state/open"
    own "$branch" ;;
  *"--method GET repos/example/data/pulls "*)
    if [ -f "$state/lookup-failure" ]; then
      echo "lookup timed out" >&2
      exit 1
    fi
    if [ "$page" != 1 ]; then
      echo "[]"
    elif [ "$(cat "$state/open" 2>/dev/null)" = "$branch" ]; then
      echo "[$(fork "$branch"),$(own "$branch")]"
    else
      echo "[$(fork "$branch")]"
    fi ;;
  *" repos/example/data/pulls/7")
    own "$(cat "$state/open")" ;;
  *" repos/example/data")
    if [ -f "$state/unauthorized" ]; then
      echo "gh: Bad credentials (HTTP 401)" >&2
      exit 1
    fi
    cat "$state/repository" ;;
  *)
    echo "gh: Not Found (HTTP 404)" >&2
    exit 1 ;;
esac
"#;

    const SSH: &str = r#"#!/bin/sh
# ssh to github.com: run the Git command on the repositories of the forge,
# whose paths an ssh:// URL makes absolute.
echo "$*" >> "$FAKE_GH_STATE/ssh"
cd "$FAKE_FORGE" || exit 1
for command; do :; done
command=$(printf '%s' "$command" | sed "s|'/|'|")
exec sh -c "$command"
"#;

    struct Forge {
        root: PathBuf,
        data: PathBuf,
        remote: PathBuf,
        state: PathBuf,
        bin: PathBuf,
    }

    impl Forge {
        fn new() -> Self {
            let root = temp_dir("publish-rest-only");
            let bin = root.join("bin");
            let state = root.join("gh-state");
            let forge = root.join("forge");
            let remote = forge.join("example/data.git");
            for dir in [&bin, &state, &remote] {
                fs::create_dir_all(dir).unwrap();
            }
            for (name, script) in [("gh", GH), ("fake-ssh", SSH)] {
                let path = bin.join(name);
                fs::write(&path, script).unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
            }
            run_git(&remote, &["init", "--quiet", "--bare", "-b", "main"]);
            let data = root.join("data");
            fs::create_dir(&data).unwrap();
            let this = Self {
                root,
                data,
                remote,
                state,
                bin,
            };
            this.repository(
                r#"{"full_name":"example/data","fork":false,"permissions":{"push":true}}"#,
            );
            run_git(&this.data, &["init", "--quiet", "-b", "main"]);
            for (key, value) in [
                ("user.name", "Test Agent"),
                ("user.email", "agent@example.com"),
                ("commit.gpgsign", "false"),
            ] {
                run_git(&this.data, &["config", key, value]);
            }
            fs::write(this.data.join(".gitignore"), ".art-config.json\n").unwrap();
            super::super::declare_datasets(&this.data);
            run_git(&this.data, &["add", "-A"]);
            run_git(&this.data, &["commit", "--quiet", "-m", "base"]);
            run_git(
                &this.data,
                &["remote", "add", "origin", "git@github.com:example/data.git"],
            );
            let pushed = this
                .command("git")
                .args(["push", "--quiet", "origin", "main"])
                .output()
                .unwrap();
            assert!(pushed.status.success(), "{pushed:?}");
            this
        }

        /// A command that reaches the forge through the fake `gh` and `ssh`.
        fn command(&self, program: &str) -> Command {
            let mut path = OsString::from(&self.bin);
            path.push(":");
            path.push(std::env::var_os("PATH").unwrap_or_default());
            let mut command = Command::new(program);
            command
                .current_dir(&self.data)
                // Only the fake ssh reaches the forge: no URL rewrite or
                // credential of the environment running the tests.
                .env("GIT_CONFIG_COUNT", "0")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_CONFIG_NOSYSTEM", "1")
                // Only the simulated forge: a URL of another transport fails
                // at once instead of reaching the network.
                .env("GIT_ALLOW_PROTOCOL", "ssh:file")
                .env("PATH", path)
                .env("GIT_SSH_COMMAND", self.bin.join("fake-ssh"))
                .env("GIT_SSH_VARIANT", "ssh")
                .env("FAKE_FORGE", self.root.join("forge"))
                .env("FAKE_GH_STATE", &self.state)
                .env("ART_CONFIG", self.data.join(".art-config.json"))
                .env("CLAUDE_CONFIG_DIR", self.root.join(".claude-config"));
            command
        }

        fn art(&self, lang: &str, json: bool, args: &[&str]) -> Output {
            let mut confirmed = args.to_vec();
            let preview;
            if args.first() == Some(&"publish") && !args.contains(&"--dry-run") {
                let mut dry = args.to_vec();
                dry.push("--dry-run");
                let output = self.art(lang, true, &dry);
                if output.status.success() {
                    preview = serde_json::from_slice::<Value>(&output.stdout).unwrap();
                    confirmed.extend(["--expect-scope", preview["selection"].as_str().unwrap()]);
                }
            }
            let mut all = vec!["--data-repo", ".", "--repo", "demo"];
            if json {
                all.insert(0, "--json");
            }
            all.extend(confirmed);
            self.command(art_bin())
                .env("ART_LANG", lang)
                .args(all)
                .output()
                .unwrap()
        }

        fn json(&self, args: &[&str]) -> Value {
            let out = self.art("en", true, args);
            assert!(out.status.success(), "{args:?}: {out:?}");
            serde_json::from_slice(&out.stdout).unwrap()
        }

        /// A publication that fails before the push, with its stderr in
        /// `lang`.
        fn refused(&self, lang: &str, args: &[&str]) -> String {
            let refs = self.remote_refs();
            let out = self.art(lang, false, args);
            assert_eq!(out.status.code(), Some(1), "{args:?}: {out:?}");
            assert_eq!(self.remote_refs(), refs, "nothing is pushed");
            String::from_utf8(out.stderr).unwrap()
        }

        fn repository(&self, answer: &str) {
            fs::write(self.state.join("repository"), answer).unwrap();
        }

        fn remote_refs(&self) -> String {
            run_git(
                &self.remote,
                &["for-each-ref", "--format=%(refname) %(objectname)"],
            )
        }

        fn calls(&self) -> String {
            fs::read_to_string(self.state.join("calls")).unwrap_or_default()
        }

        fn ended_run(&self, task: &str) {
            let start = [
                "run",
                "start",
                "--harness",
                "openai/codex/cli",
                "--task",
                task,
            ];
            self.json(&start);
            self.json(&["run", "end", "--status", "succeeded"]);
        }
    }

    impl Drop for Forge {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    #[test]
    fn lookup_failure_preserves_the_push_receipt_in_both_languages() {
        for lang in ["en", "zh-CN"] {
            let forge = Forge::new();
            let task = "gh:illusion-tech/demo#1";
            forge.ended_run(task);
            fs::write(forge.state.join("lookup-failure"), "").unwrap();
            let out = forge.art(lang, true, &["publish", "--task", task, "--via", "pr"]);
            assert_eq!(out.status.code(), Some(1), "{out:?}");
            assert!(out.stdout.is_empty());
            let v: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(v["kind"], "runtime");
            assert_eq!(v["code"], "pr_lookup_failed", "{v}");
            assert_eq!(v["outcome"], "partial");
            assert_eq!(v["retry"], "verify_target");
            assert_eq!(v["published"], true);
            assert_eq!(v["pull_request_unknown"], true);
            assert_eq!(
                v["commit"],
                run_git(&forge.remote, &["rev-parse", "art/demo/task-1"])
            );
            assert_eq!(
                v["steps"],
                serde_json::json!({
                    "fetch_base":"completed","fetch_branch":"not_started",
                    "local_commit":"completed","push":"completed","pr_lookup":"failed",
                    "pr_create":"not_started","auto_merge":"not_started","merge_state":"not_started"
                })
            );
        }
    }

    #[test]
    fn a_pull_request_is_opened_and_reused_through_rest_alone() {
        let forge = Forge::new();
        let first = "gh:illusion-tech/demo#1";
        let second = "gh:illusion-tech/demo#2";
        forge.ended_run(first);
        forge.ended_run(second);

        let published = forge.json(&["publish", "--task", first, "--via", "pr"]);
        assert_eq!(published["published"], true);
        assert_eq!(published["branch"], "art/demo/task-1");
        assert_eq!(
            published["commit"].as_str().unwrap(),
            run_git(&forge.remote, &["rev-parse", "art/demo/task-1"])
        );
        let pr = &published["pull_request"];
        assert_eq!(pr["number"], 7);
        assert_eq!(pr["url"], "https://github.com/example/data/pull/7");
        assert_eq!(pr["created"], true);
        assert_eq!(pr["auto_merge"], false);
        // Unknown, never `false`, with the reason.
        assert!(pr["in_merge_queue"].is_null(), "{pr}");
        assert!(
            pr["merge_queue_unknown"]
                .as_str()
                .unwrap()
                .contains("GraphQL is not available"),
            "{pr}"
        );
        let calls = forge.calls();
        for call in calls.lines() {
            assert!(call.starts_with("GH_HOST=github.com api "), "{call}");
        }
        for endpoint in [
            "api --hostname github.com repos/example/data ",
            "--method GET repos/example/data/pulls -f state=open -f base=main -f head=example:art/demo/task-1 ",
            "--method POST repos/example/data/pulls -f title=data(demo): record gh:illusion-tech/demo#1 ",
            "api graphql --hostname github.com ",
            "api --hostname github.com repos/example/data/pulls/7 ",
        ] {
            assert!(calls.contains(endpoint), "{endpoint}\n{calls}");
        }

        // Published again: the open pull request is found and reused, and
        // the text says that the merge queue is unknown.
        for (lang, status, notice) in [
            (
                "en",
                "reused, auto-merge off, merge queue unknown",
                "Whether the pull request is in the merge queue is unknown",
            ),
            (
                "zh-CN",
                "复用，自动合并已关闭，合并队列状态未知",
                "无法确认该 PR 是否在合并队列中",
            ),
        ] {
            let out = forge.art(lang, false, &["publish", "--task", first, "--via", "pr"]);
            assert!(out.status.success(), "{out:?}");
            let text = String::from_utf8(out.stdout).unwrap();
            assert!(
                text.contains("https://github.com/example/data/pull/7"),
                "{text}"
            );
            assert!(text.contains(status), "{text}");
            assert!(text.contains(notice), "{text}");
        }
        let reused = forge.json(&["publish", "--task", first, "--via", "pr"]);
        assert_eq!(reused["published"], false);
        assert_eq!(reused["pull_request"]["created"], false);
        assert_eq!(reused["pull_request"]["number"], 7);

        // A new Run of the work item: its branch has an open pull request
        // whose merge queue cannot be read, so the branch is not updated.
        forge.ended_run(first);
        let update = ["publish", "--task", first, "--via", "pr"];
        let en = forge.refused("en", &update);
        assert!(
            en.contains("Branch art/demo/task-1 was not updated"),
            "{en}"
        );
        assert!(
            en.contains(
                "- https://github.com/example/data/pull/7 (base main): in_merge_queue unknown ("
            ),
            "{en}"
        );
        // The fork's pull request from a branch of the same name is not
        // changed by the push and does not count.
        assert!(!en.contains("pull/5"), "{en}");
        let zh = forge.refused("zh-CN", &update);
        assert!(zh.contains("未更新已有分支 art/demo/task-1"), "{zh}");

        // A fork can have pull requests from its branches in other
        // repositories, which its list does not show: its existing branches
        // are not updated.
        forge.repository(r#"{"full_name":"example/data","fork":true,"permissions":{"push":true}}"#);
        let fork = forge.refused("en", &update);
        assert!(
            fork.contains("Cannot check the open pull requests from branch art/demo/task-1"),
            "{fork}"
        );
        assert!(fork.contains("github.com/example/data is a fork"), "{fork}");
        let zh = forge.refused("zh-CN", &update);
        assert!(zh.contains("github.com/example/data 是 fork"), "{zh}");
        forge
            .repository(r#"{"full_name":"example/data","fork":false,"permissions":{"push":true}}"#);

        // Auto-merge needs GraphQL: refused before the push, in either
        // language and in JSON.
        let auto = [
            "publish",
            "--task",
            second,
            "--via",
            "pr",
            "--auto-merge",
            "--merge-method",
            "rebase",
        ];
        let en = forge.refused("en", &auto);
        assert!(
            en.contains("--auto-merge needs the GraphQL API of github.com"),
            "{en}"
        );
        assert!(en.contains("Nothing was pushed"), "{en}");
        let zh = forge.refused("zh-CN", &auto);
        assert!(
            zh.contains("--auto-merge 需要 github.com 的 GraphQL API"),
            "{zh}"
        );
        let out = forge.art("en", true, &auto);
        assert_eq!(out.status.code(), Some(1));
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(error["kind"], "runtime");
        assert!(
            error["error"].as_str().unwrap().contains("GraphQL"),
            "{error}"
        );

        // The repository check stops a publication before the push.
        let plain = ["publish", "--task", second, "--via", "pr"];
        forge.repository(r#"{"full_name":"example/data","permissions":{"push":false}}"#);
        let denied = forge.refused("en", &plain);
        assert!(
            denied.contains("cannot push to github.com/example/data"),
            "{denied}"
        );
        forge.repository(r#"{"full_name":"elsewhere/data"}"#);
        let moved = forge.refused("en", &plain);
        assert!(moved.contains("is now elsewhere/data on GitHub"), "{moved}");
        fs::write(forge.state.join("unauthorized"), "").unwrap();
        let failed = forge.refused("en", &plain);
        assert!(
            failed.contains("gh cannot read github.com/example/data through the GitHub REST API"),
            "{failed}"
        );
        assert!(failed.contains("Bad credentials"), "{failed}");

        // Git would push to another repository than the one gh is asked
        // about: stopped before anything else. The message names the push
        // URL without its user part, which can hold a token, in text and in
        // JSON.
        let push_url = |url: &str| run_git(&forge.data, &["config", "remote.origin.pushurl", url]);
        push_url("https://x-access-token:ghp_FAKESECRET@github.com/other/data.git?t=FAKEQUERY");
        let elsewhere = forge.refused("en", &plain);
        assert!(
            elsewhere.contains(
                "Remote origin pushes to https://github.com/other/data.git, not to the repository of its URL github.com:example/data.git"
            ),
            "{elsewhere}"
        );
        let zh = forge.refused("zh-CN", &plain);
        assert!(
            zh.contains("远端 origin 推送到 https://github.com/other/data.git"),
            "{zh}"
        );
        let out = forge.art("en", true, &plain);
        assert_eq!(out.status.code(), Some(1));
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert!(
            error["error"]
                .as_str()
                .unwrap()
                .contains("https://github.com/other/data.git"),
            "{error}"
        );
        for text in [&elsewhere, &zh, &error.to_string()] {
            assert!(!text.contains("FAKE"), "{text}");
            assert!(!text.contains("x-access-token"), "{text}");
        }

        // The same repository on another port may be another server.
        push_url("ssh://git@github.com:2222/example/data.git");
        let port = forge.refused("en", &plain);
        assert!(
            port.contains("Remote origin pushes to ssh://github.com:2222/example/data.git"),
            "{port}"
        );

        // Git must reach the repository at an endpoint whose API gh reads:
        // HTTPS at its default port, or SSH. gh reads the API only at the
        // default HTTPS endpoint of the host, and an endpoint at another port
        // or through plain HTTP may be another service. Every fetch and push
        // URL is checked before gh is asked or Git connects; the commands of
        // this test allow only the SSH and file transports, so none of them
        // could reach a network.
        let set_push_url = |url: Option<&str>| {
            // Exit code 5: there was none to unset.
            let _ = forge
                .command("git")
                .args(["config", "--unset-all", "remote.origin.pushurl"])
                .output();
            if let Some(url) = url {
                run_git(&forge.data, &["config", "remote.origin.pushurl", url]);
            }
        };
        let calls = forge.calls();
        let token = "x-access-token:ghp_FAKESECRET@";
        for (fetch, push, shown) in [
            // Fetch and push both at an HTTPS port other than the default.
            (
                format!("https://{token}github.com:8443/example/data.git"),
                None,
                "https://github.com:8443/example/data.git",
            ),
            // Fetch through HTTPS at its default port, push through HTTP.
            (
                format!("https://{token}github.com/example/data.git"),
                Some(format!("http://{token}github.com/example/data.git")),
                "http://github.com/example/data.git",
            ),
            // Fetch and push both through HTTP at its default port.
            (
                format!("http://{token}github.com/example/data.git"),
                None,
                "http://github.com/example/data.git",
            ),
        ] {
            run_git(&forge.data, &["remote", "set-url", "origin", &fetch]);
            set_push_url(push.as_deref());
            let en = forge.refused("en", &plain);
            assert!(
                en.contains(&format!(
                    "The remote URL {shown} is neither HTTPS at the default port nor SSH"
                )),
                "{en}"
            );
            let zh = forge.refused("zh-CN", &plain);
            assert!(
                zh.contains(&format!("远端地址 {shown} 既不是默认端口的 HTTPS 地址")),
                "{zh}"
            );
            let out = forge.art("en", true, &plain);
            assert_eq!(out.status.code(), Some(1));
            let error: Value = serde_json::from_slice(&out.stderr).unwrap();
            assert_eq!(error["kind"], "runtime");
            assert!(error["error"].as_str().unwrap().contains(shown), "{error}");
            // A dry run stops the same way.
            let mut dry = plain.to_vec();
            dry.push("--dry-run");
            let preview = forge.refused("en", &dry);
            assert!(preview.contains(shown), "{preview}");
            for text in [&en, &zh, &error.to_string(), &preview] {
                assert!(!text.contains("FAKE"), "{text}");
            }
        }
        assert_eq!(forge.calls(), calls, "gh is not asked");

        // A port of SSH is only the transport of Git: through it the
        // pull request is opened as gh reads it at the host.
        run_git(
            &forge.data,
            &[
                "remote",
                "set-url",
                "origin",
                "ssh://git@github.com:2222/example/data.git",
            ],
        );
        set_push_url(None);
        fs::remove_file(forge.state.join("unauthorized")).unwrap();
        forge
            .repository(r#"{"full_name":"example/data","fork":false,"permissions":{"push":true}}"#);
        let opened = forge.json(&plain);
        assert_eq!(opened["published"], true);
        assert_eq!(opened["pull_request"]["number"], 7);
        assert_eq!(opened["pull_request"]["created"], true);
        let ssh = fs::read_to_string(forge.state.join("ssh")).unwrap();
        assert!(
            ssh.lines()
                .last()
                .unwrap()
                .contains("-p 2222 git@github.com"),
            "{ssh}"
        );
    }
}
