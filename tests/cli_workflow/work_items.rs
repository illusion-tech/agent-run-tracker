//! A Run links the work items it works on: one or more, declared at the
//! start or added before the end, each of the repository that the data
//! repository declares for the dataset.
use std::fs;
use std::path::PathBuf;
use std::process::Output;

use serde_json::{Value, json};

use super::{init_empty_repo, run_art, temp_dir};

const A: &str = "gh:illusion-tech/demo#1";
const B: &str = "gh:illusion-tech/demo#2";

struct Cli {
    root: PathBuf,
}

impl Cli {
    /// A worktree whose data repository declares `demo` and `laneflow`.
    fn new(label: &str) -> Self {
        let root = temp_dir(label);
        init_empty_repo(&root);
        super::declare_datasets(&root.join("data"));
        Self { root }
    }

    fn art_in(&self, repo: &str, args: &[&str]) -> Output {
        let mut all = vec!["--data-repo", "data", "--repo", repo, "--json"];
        all.extend_from_slice(args);
        run_art(&self.root, &self.root.join("config.json"), &all)
    }

    fn art(&self, args: &[&str]) -> Output {
        self.art_in("demo", args)
    }

    fn json(&self, args: &[&str]) -> Value {
        let out = self.art(args);
        assert!(out.status.success(), "{args:?}: {out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }

    fn start(&self, tasks: &[&str]) -> Value {
        let mut args = vec!["run", "start", "--harness", "openai/codex/cli"];
        for task in tasks {
            args.extend(["--task", task]);
        }
        self.json(&args)
    }

    fn data(&self) -> PathBuf {
        self.root.join("data")
    }
}

impl Drop for Cli {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

/// The error a refused command reports, with its exit code.
fn refused(out: &Output) -> (Option<i32>, String) {
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    (
        out.status.code(),
        error["error"].as_str().unwrap().to_owned(),
    )
}

fn event_types(file: &str) -> Vec<String> {
    fs::read_to_string(file)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap()["event_type"].to_string())
        .collect()
}

/// A Run started without a work item cannot end until one is linked. A
/// link is written once however often it is given, and none is added
/// after the end.
#[test]
fn a_run_ends_only_with_a_work_item_and_links_each_once() {
    let cli = Cli::new("work-items-link");
    let started = cli.start(&[]);
    assert_eq!(started["task_ids"], json!([]));
    let file = started["jsonl_path"].as_str().unwrap().to_owned();
    assert_eq!(cli.json(&["run", "status"])["task_ids"], json!([]));

    let end = ["run", "end", "--status", "succeeded"];
    let (code, error) = refused(&cli.art(&end));
    assert_eq!(code, Some(2));
    assert!(error.contains("(run_without_work_item)"), "{error}");
    assert!(error.contains("art run link-task"), "{error}");
    assert_eq!(event_types(&file).len(), 1);

    let linked = cli.json(&["run", "link-task", "--task", A, "--task", B, "--task", A]);
    assert_eq!(linked["written"], 2);
    assert_eq!(linked["task_ids"], json!([A, B]));
    let again = cli.json(&["run", "link-task", "--task", B]);
    assert_eq!(again["written"], 0);
    assert_eq!(again["skipped_duplicates"], 1);
    assert_eq!(cli.json(&["run", "status"])["task_ids"], json!([A, B]));

    let ended = cli.json(&end);
    let id = ended["run_id"].as_str().unwrap();
    assert_eq!(
        event_types(&file),
        [
            "\"run_started\"",
            "\"task_linked\"",
            "\"task_linked\"",
            "\"run_ended\""
        ]
    );
    let month = PathBuf::from(&file)
        .parent()
        .unwrap()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned();
    let explicit = |task: &str| {
        cli.art(&[
            "run",
            "link-task",
            "--run",
            id,
            "--year-month",
            &month,
            "--task",
            task,
        ])
    };
    let late = explicit("gh:illusion-tech/demo#3");
    let (code, error) = refused(&late);
    assert_eq!(code, Some(2));
    assert!(error.contains("(work_item_after_end)"), "{error}");
    // A link the Run already holds is the same record: nothing is added.
    assert!(explicit(A).status.success());
    assert_eq!(event_types(&file).len(), 4);
    let validated = cli.json(&["validate", "data"]);
    assert_eq!(validated["events_checked"], 4);
}

/// A Run of several work items is reported whole under each of them and
/// counted once in the summary.
#[test]
fn a_shared_run_counts_whole_for_each_work_item_and_once_in_total() {
    let cli = Cli::new("work-items-shared");
    cli.start(&[A, B]);
    cli.json(&["run", "end", "--status", "succeeded"]);
    cli.start(&[A]);
    cli.json(&["run", "end", "--status", "succeeded"]);

    let listed = cli.json(&["run", "list", "--task", B]);
    let rows = listed.as_array().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["task_ids"], json!([A, B]));
    assert_eq!(rows[0]["shared"], true);

    let a = cli.json(&["report", "task", A]);
    assert_eq!(
        (a["total_runs"].clone(), a["shared_runs"].clone()),
        (json!(2), json!(1))
    );
    let b = cli.json(&["report", "task", B]);
    assert_eq!(
        (b["total_runs"].clone(), b["shared_runs"].clone()),
        (json!(1), json!(1))
    );
    let summary = cli.json(&["report", "summary"]);
    assert_eq!(summary["total_runs"], 2);
    assert_eq!(summary["total_tasks"], 2);

    // One cache that reports one dataset after another holds the links of
    // the dataset it reports only.
    let db = cli.root.join("reports.sqlite");
    let db = db.to_str().unwrap();
    let other = "gh:illusion-tech/laneflow#3";
    let started = cli.art_in(
        "laneflow",
        &[
            "run",
            "start",
            "--harness",
            "openai/codex/cli",
            "--task",
            other,
        ],
    );
    assert!(started.status.success(), "{started:?}");
    let ended = cli.art_in("laneflow", &["run", "end", "--status", "succeeded"]);
    assert!(ended.status.success(), "{ended:?}");
    for (repo, runs, tasks) in [("demo", 2, 2), ("laneflow", 1, 1), ("demo", 2, 2)] {
        let out = cli.art_in(repo, &["report", "summary", "--db", db]);
        assert!(out.status.success(), "{out:?}");
        let summary: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            (
                summary["total_runs"].clone(),
                summary["total_tasks"].clone()
            ),
            (json!(runs), json!(tasks)),
            "{repo}"
        );
    }
    let out = cli.art_in("laneflow", &["run", "list", "--task", A, "--db", db]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!([])
    );

    for args in [
        &["run", "list", "--task", "demo#1"][..],
        &["report", "task", "1"],
    ] {
        let (code, error) = refused(&cli.art(args));
        assert_eq!(code, Some(2), "{args:?}");
        assert!(error.contains("gh:<owner>/<repo>#<number>"), "{error}");
    }
}

/// Every write checks the work item against the declaration before
/// writing anything.
#[test]
fn writes_take_only_work_items_of_the_declared_repository() {
    let cli = Cli::new("work-items-refused");
    let start = |repo: &str, task: &str| {
        cli.art_in(
            repo,
            &[
                "run",
                "start",
                "--harness",
                "openai/codex/cli",
                "--task",
                task,
            ],
        )
    };
    for (repo, task, code) in [
        ("demo", "issue#42", "gh:<owner>/<repo>#<number>"),
        (
            "demo",
            "gh:illusion-tech/demo#0042",
            "gh:<owner>/<repo>#<number>",
        ),
        (
            "demo",
            "gh:illusion-tech/laneflow#1",
            "(work_item_elsewhere)",
        ),
        ("other", A, "(dataset_undeclared)"),
    ] {
        let out = start(repo, task);
        let (exit, error) = refused(&out);
        assert_eq!(exit, Some(2), "{repo} {task}: {out:?}");
        assert!(error.contains(code), "{repo} {task}: {error}");
        assert!(!cli.root.join(".git/art/active-run.json").exists());
        assert!(!cli.data().join("data/v1/repos").exists(), "{repo} {task}");
    }
    // An undeclared dataset takes no record without a work item either.
    let out = cli.art_in("other", &["run", "start", "--harness", "openai/codex/cli"]);
    let (exit, error) = refused(&out);
    assert_eq!(exit, Some(2), "{out:?}");
    assert!(error.contains("(dataset_undeclared)"), "{error}");
    assert!(!cli.root.join(".git/art/active-run.json").exists());
    let untasked_pr = [
        "sync",
        "pr",
        "--pr-range",
        "HEAD..HEAD",
        "--main-range",
        "HEAD..HEAD",
        "--pr",
        "7",
    ];
    let (exit, error) = refused(&cli.art_in("other", &untasked_pr));
    assert_eq!(exit, Some(2));
    assert!(error.contains("(dataset_undeclared)"), "{error}");
    assert!(!cli.data().join("data/v1/repos").exists());

    let sync_pr = [
        "sync",
        "pr",
        "--pr-range",
        "HEAD..HEAD",
        "--main-range",
        "HEAD..HEAD",
        "--pr",
        "7",
        "--task",
        "gh:illusion-tech/laneflow#7",
    ];
    let sync_task = [
        "sync",
        "task",
        "--issue",
        "7",
        "--task",
        "gh:illusion-tech/laneflow#7",
    ];
    for args in [&sync_pr[..], &sync_task] {
        let (exit, error) = refused(&cli.art(args));
        assert_eq!(exit, Some(2), "{args:?}");
        assert!(error.contains("(work_item_elsewhere)"), "{error}");
    }
    assert!(!cli.data().join("data/v1/repos").exists());
    // The same work items belong to `laneflow`.
    assert!(cli.art_in("laneflow", &sync_task).status.success());
}

/// Validation applies the same rules to records written by any means.
#[test]
fn validation_reports_work_items_that_break_the_declaration() {
    let cli = Cli::new("work-items-validate");
    let started = cli.start(&[A]);
    cli.json(&["run", "end", "--status", "succeeded"]);
    let file = PathBuf::from(started["jsonl_path"].as_str().unwrap());
    let original = fs::read_to_string(&file).unwrap();
    let lines: Vec<&str> = original.lines().collect();
    let errors = |cli: &Cli| -> Vec<String> {
        let out = cli.art(&["validate", "data"]);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let report: Value = serde_json::from_slice(&out.stdout).unwrap();
        report["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e.as_str().unwrap().to_owned())
            .collect()
    };
    let has = |errors: &[String], code: &str| errors.iter().any(|e| e.contains(code));

    // An ended Run without a link, and a link after the end.
    fs::write(&file, format!("{}\n{}\n", lines[0], lines[2])).unwrap();
    assert!(has(&errors(&cli), "(run_without_work_item)"));
    fs::write(&file, format!("{}\n{}\n{}\n", lines[0], lines[2], lines[1])).unwrap();
    assert!(has(&errors(&cli), "(work_item_after_end)"));
    fs::write(&file, &original).unwrap();
    assert!(cli.art(&["validate", "data"]).status.success());

    // A PR record of another repository's work item.
    let pr = cli
        .data()
        .join("data/v1/repos/demo/prs/0000-0999/pr-9.json");
    fs::create_dir_all(pr.parent().unwrap()).unwrap();
    let record = json!({
        "schema_version": 1, "repo": "demo", "pr_number": 9,
        "task_id": "gh:illusion-tech/laneflow#9", "merged": true,
        "review_rework_rounds": 0, "commit_mappings": []
    });
    fs::write(&pr, record.to_string()).unwrap();
    assert!(has(&errors(&cli), "(work_item_elsewhere)"));
    fs::remove_file(&pr).unwrap();

    // Without a declaration of `demo`, its records are reported once.
    let declaration = cli.data().join("data/v1/datasets.json");
    fs::write(
        &declaration,
        r#"{"schema_version":1,"datasets":{"laneflow":{"work_items":"gh:illusion-tech/laneflow"}}}"#,
    )
    .unwrap();
    let found = errors(&cli);
    assert_eq!(found.len(), 1, "{found:#?}");
    assert!(found[0].contains("`demo`") && found[0].contains("(dataset_undeclared)"));

    // A declaration of another shape is reported, not guessed at.
    fs::write(
        &declaration,
        r#"{"schema_version":1,"datasets":{"demo":"gh:a/b"}}"#,
    )
    .unwrap();
    assert!(has(&errors(&cli), "(invalid_datasets)"));
}
