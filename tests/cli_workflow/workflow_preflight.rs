//! Top-level workflow selection uses only an explicit target and the local worktree.
use super::{art_bin, declare_datasets, init_empty_repo, temp_dir};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TASK: &str = "gh:illusion-tech/demo#203";
const HOST: &str = "openai/codex/desktop";
const ENGINE: &str = "openai/codex";
const MONTH: &str = "2001-02";
const OPTIONS: &[&str] = &[
    "preflight",
    "--task",
    TASK,
    "--harness",
    HOST,
    "--runtime",
    ENGINE,
];

struct Lab(PathBuf);
impl Lab {
    fn new() -> Self {
        let root = temp_dir("workflow-preflight");
        init_empty_repo(&root);
        declare_datasets(&root.join("data"));
        Self(root)
    }
    fn command(&self) -> Command {
        let mut c = Command::new(art_bin());
        c.current_dir(&self.0)
            .env("ART_CONFIG", self.0.join("config.json"))
            .env("ART_DATA_REPO", self.0.join("private-env"))
            .env("ART_REPO", "wrong")
            .env("GIT_CEILING_DIRECTORIES", self.0.parent().unwrap())
            .args(["--data-repo", "data", "--repo", "demo"]);
        c
    }
    fn json(&self, opts: &[&str]) -> Value {
        let out = self.command().arg("--json").args(opts).output().unwrap();
        assert!(out.status.success(), "{opts:?}: {out:?}");
        assert!(out.stderr.is_empty(), "{out:?}");
        serde_json::from_slice(&out.stdout).unwrap()
    }
    fn pre(&self, extra: &[&str]) -> Value {
        self.json(&[OPTIONS, extra].concat())
    }
    fn pointer(&self) -> PathBuf {
        self.0.join(".git/art/active-run.json")
    }
    fn start(&self) -> Value {
        self.json(&[
            "run",
            "start",
            "--task",
            TASK,
            "--task",
            "gh:illusion-tech/demo#2",
            "--harness",
            HOST,
            "--runtime",
            ENGINE,
            "--year-month",
            MONTH,
        ])
    }
    fn snapshot(&self) -> BTreeMap<PathBuf, Vec<u8>> {
        fn collect(dir: &Path, map: &mut BTreeMap<PathBuf, Vec<u8>>) {
            for entry in fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    collect(&path, map);
                    map.insert(path, Vec::new());
                } else {
                    map.insert(path.clone(), fs::read(path).unwrap());
                }
            }
        }
        let mut map = BTreeMap::new();
        collect(&self.0, &mut map);
        map
    }
}
impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn failed(out: Output) -> Value {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(out.stdout.is_empty());
    let v: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(v["diagnostic_version"], 1);
    assert!(!v.to_string().contains("private-"));
    v
}

fn check_skill_example(report: &Value) {
    let skill = include_str!("../../skills/agent-run-tracker/SKILL.md");
    let (_, workflow) = skill.split_once("## Check the workflow").unwrap();
    let (_, block) = workflow.split_once("```json").unwrap();
    let examples: Vec<Value> = serde_json::from_str(block.split_once("```").unwrap().0).unwrap();
    let example = examples
        .iter()
        .find(|e| e["decision"] == report["decision"])
        .unwrap();
    for (name, expected) in example.as_object().unwrap() {
        assert_eq!(&report[name], expected, "{name}: {report}");
    }
}

// A byte comparison alone cannot detect accidental reads. Watch the real
// files on Linux, with a positive control to check the monitor itself.
#[cfg(target_os = "linux")]
pub(super) fn without_opens(paths: &[&Path], query: impl FnOnce() -> Value) -> Value {
    use rustix::fs::inotify::{self, CreateFlags, Reader, WatchFlags};
    let watch = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).unwrap();
    for &path in paths {
        inotify::add_watch(&watch, path, WatchFlags::OPEN | WatchFlags::ACCESS).unwrap();
    }
    let result = query();
    let mut buf = [std::mem::MaybeUninit::uninit(); 512];
    let mut reader = Reader::new(watch, &mut buf);
    assert!(matches!(reader.next(), Err(rustix::io::Errno::WOULDBLOCK)));
    fs::read(paths[0]).unwrap();
    assert!(reader.next().is_ok());
    result
}

#[cfg(not(target_os = "linux"))]
pub(super) fn without_opens(_paths: &[&Path], query: impl FnOnce() -> Value) -> Value {
    query()
}

#[test]
fn fresh_explicit_target_beats_conflicting_defaults_without_a_cache() {
    let w = Lab::new();
    let before = w.snapshot();
    let idle = w.pre(&[]);
    assert_eq!(idle["decision"], "start", "{idle}");
    check_skill_example(&idle);
    assert_eq!(idle["checks"]["dataset"], "passed");
    assert_eq!(
        idle["target"]["declared_repository"],
        "gh:illusion-tech/demo"
    );
    assert_eq!(idle["art_pin"]["status"], "absent");
    assert_eq!(idle["checks"]["pin"], "not_applicable");
    assert_eq!(idle["actions"][0]["kind"], "start_run");
    assert_eq!(w.snapshot(), before);
    let cfg = w.0.join("config.json");
    fs::write(&cfg,json!({"default_repo":"laneflow","default_data_repo":"private-default","default_db_path":w.0.join("private-cache.db")}).to_string()).unwrap();
    let before = w.snapshot();
    for lang in ["en", "zh-CN"] {
        let help = w
            .command()
            .args(["--lang", lang, "preflight", "--help"])
            .output()
            .unwrap();
        assert!(help.status.success());
        let help = String::from_utf8(help.stdout).unwrap();
        assert!(
            help.contains(if lang == "en" {
                "target conflict"
            } else {
                "目标冲突"
            }),
            "{help}"
        );
        assert!(help.contains("--expect-run") && help.contains("--year-month"));
        assert_eq!(w.pre(&["--lang", lang, "--quiet"]), idle);
        let text = w
            .command()
            .args(["--lang", lang])
            .args(OPTIONS)
            .output()
            .unwrap();
        let body = String::from_utf8(text.stdout).unwrap();
        assert!(
            body.contains(if lang == "en" {
                "Worktree idle"
            } else {
                "工作树空闲"
            }),
            "{body}"
        );
    }
    assert_eq!(before, w.snapshot());
    fs::write(cfg, b"{").unwrap();
    let bad = w.pre(&[]);
    assert_eq!(bad["decision"], "stop");
    assert_eq!(bad["reasons"][0], "config_unavailable");
    assert_eq!(bad["checks"]["work_item"], "passed");
}

#[test]
fn preflight_is_described_and_rejects_ambiguous_private_inputs() {
    let w = Lab::new();
    let d = w.json(&["describe", "preflight"]);
    assert_eq!(d["effects"]["writes"], json!([]));
    assert_eq!(d["effects"]["network"], "none");
    assert!(
        d["effects"]["reads"]
            .as_array()
            .unwrap()
            .contains(&json!("git"))
    );
    assert_eq!(d["result"]["fields"]["decision"], "string");
    assert_eq!(
        d["constraints"][0]["requires_explicit"],
        json!(["data_repo", "repo"])
    );
    let before = w.snapshot();
    for (args, code) in [
        (&["--year-month", MONTH][..], "missing_argument"),
        (&["--expect-run", "private-id"], "invalid_expected_run"),
        (&["--data-repo", "private-overwrite"], "argument_conflict"),
    ] {
        let v = failed(
            w.command()
                .arg("--json")
                .args(OPTIONS)
                .args(args)
                .output()
                .unwrap(),
        );
        assert_eq!(v["code"], code, "{v}");
    }
    let no_target = failed(
        Command::new(art_bin())
            .current_dir(&w.0)
            .env("ART_DATA_REPO", "data")
            .env("ART_REPO", "demo")
            .arg("--json")
            .args(OPTIONS)
            .output()
            .unwrap(),
    );
    assert_eq!(no_target["code"], "explicit_target_required");
    let host = failed(
        w.command()
            .args([
                "--json",
                "preflight",
                "--task",
                TASK,
                "--harness",
                "t3tools/t3code/desktop",
            ])
            .output()
            .unwrap(),
    );
    assert_eq!(host["code"], "missing_argument");
    assert_eq!(before, w.snapshot());
}

#[test]
fn missing_declaration_empty_dataset_and_foreign_work_item_are_distinct() {
    let w = Lab::new();
    let path = w.0.join("data/data/v1/datasets.json");
    let other = w.json(&[
        "preflight",
        "--task",
        "gh:example/elsewhere#203",
        "--harness",
        HOST,
    ]);
    assert_eq!(other["reasons"][0], "work_item_elsewhere");
    assert_eq!(other["checks"]["dataset"], "passed");
    assert_eq!(other["checks"]["work_item"], "failed");
    for (content, reason) in [
        ("{", "invalid_datasets"),
        (
            r#"{"schema_version":1,"datasets":{}}"#,
            "dataset_undeclared",
        ),
    ] {
        fs::write(&path, content).unwrap();
        let r = w.pre(&[]);
        assert_eq!(r["reasons"][0], reason);
        assert_eq!(r["checks"]["work_item"], "not_checked");
        assert_eq!(r["decision"], "stop");
    }
    fs::remove_file(path).unwrap();
    assert_eq!(
        w.pre(&[])["reasons"],
        json!(["dataset_undeclared", "declaration_missing"])
    );
    let none = w
        .command()
        .args(["--json"])
        .args(OPTIONS)
        .env("GIT_DIR", w.0.join("missing"))
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&none.stdout).unwrap();
    assert_eq!(report["reasons"][0], "worktree_unavailable");
    assert_eq!(report["checks"]["dataset"], "not_checked");
    assert_eq!(report["checks"]["capabilities"], "passed");
}

#[test]
fn registered_pairs_and_source_summaries_follow_the_installed_readers() {
    let w = Lab::new();
    for (host, engine) in [
        (HOST, ENGINE),
        (HOST, "anthropic/claude-code"),
        ("t3tools/t3code/desktop", "anthropic/claude-code"),
    ] {
        let ids = ["--harness", host, "--runtime", engine];
        let caps = w.json(&[&["ingest", "capabilities"][..], &ids].concat());
        let r = w.json(&[&["preflight", "--task", TASK][..], &ids].concat());
        assert_eq!(r["checks"]["runtime"], "passed");
        assert_eq!(r["capabilities"]["supported"], caps["supported"]);
        assert_eq!(r["capabilities"]["input_checked"], false);
        for (i, reader) in caps["sources"].as_array().unwrap().iter().enumerate() {
            for key in ["source", "adapter", "runtime_id"] {
                assert_eq!(r["capabilities"]["sources"][i][key], reader[key], "{r}");
            }
        }
        if caps["supported"] == false {
            assert_eq!(r["reasons"][0], "collection_unsupported");
        }
    }
    for (host, engine, reason) in [
        ("private-host", ENGINE, "unregistered_harness"),
        (HOST, "private-engine", "unregistered_runtime"),
    ] {
        let r = w.json(&[
            "preflight",
            "--task",
            TASK,
            "--harness",
            host,
            "--runtime",
            engine,
        ]);
        assert_eq!(r["reasons"][0], reason);
        assert!(r["capabilities"]["sources"].is_null());
        assert!(!r.to_string().contains("private-"));
    }
}

#[test]
fn an_unlinked_run_or_missing_engine_cannot_prove_continuity() {
    let w = Lab::new();
    let start = w.json(&["run", "start", "--harness", HOST]);
    let expect = ["--expect-run", start["run_id"].as_str().unwrap()];
    let report = w.pre(&expect);
    assert_eq!(report["decision"], "verify_owner");
    assert_eq!(report["reasons"][0], "run_without_work_item");
    w.json(&["run", "link-task", "--task", TASK, expect[0], expect[1]]);
    let report = w.pre(&expect);
    assert_eq!(report["pointer"]["task_linked"], true);
    assert_eq!(report["decision"], "verify_owner");
    assert_eq!(report["reasons"][0], "identity_unverified");
}

#[test]
fn linked_worktrees_have_independent_pointers_and_share_deferred_metadata() {
    let w = Lab::new();
    w.start();
    let linked = w.0.join("other");
    let git = w.0.join(".git/worktrees/other");
    fs::create_dir_all(&git).unwrap();
    fs::create_dir_all(&linked).unwrap();
    fs::write(linked.join(".git"), "gitdir: ../.git/worktrees/other\n").unwrap();
    fs::write(git.join("commondir"), "../..\n").unwrap();
    fs::write(git.join("HEAD"), "ref: refs/heads/other\n").unwrap();
    fs::write(git.join("gitdir"), linked.join(".git").to_str().unwrap()).unwrap();
    let query = || {
        let output = Command::new(art_bin())
            .current_dir(&linked)
            .env("ART_CONFIG", w.0.join("config.json"))
            .args(["--json", "--data-repo", "../data", "--repo", "demo"])
            .args(OPTIONS)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    assert_eq!(query()["decision"], "start");
    assert_eq!(w.pre(&[])["pointer"]["state"], "active");
    let deferred = w.0.join(".git/art/deferred");
    fs::create_dir_all(&deferred).unwrap();
    fs::write(deferred.join("damaged.json"), "{").unwrap();
    let before = w.snapshot();
    for r in [w.pre(&[]), query()] {
        assert_eq!(r["reasons"][0], "deferred_unverified", "{r}");
        assert_eq!(r["deferred"]["unverified"], 1);
    }
    assert_eq!(before, w.snapshot());
}

#[test]
fn a_receipt_checks_the_exact_active_month_but_never_grants_ownership() {
    let w = Lab::new();
    let start = w.start();
    let id = start["run_id"].as_str().unwrap();
    let expect = ["--expect-run", id, "--year-month", MONTH];
    let before = w.snapshot();
    let verify = w.pre(&[]);
    assert_eq!(verify["decision"], "verify_owner", "{verify}");
    assert_eq!(verify["pointer"]["year_month"], MONTH);
    let resume = w.pre(&expect);
    assert_eq!(resume["decision"], "resume_candidate", "{resume}");
    check_skill_example(&resume);
    assert_eq!(resume["reasons"][0], "session_continuity_required");
    assert_eq!(resume["actions"][0]["kind"], "verify_session");
    assert_eq!(
        w.pre(&["--expect-run", id])["pointer"]["expected_match"],
        true
    );
    for bad in [
        ["--expect-run", id, "--year-month", "2001-01"],
        [
            "--expect-run",
            "run_00000000000000000000000000",
            "--year-month",
            MONTH,
        ],
    ] {
        let r = w.pre(&bad);
        assert_eq!(r["reasons"][0], "active_run_mismatch");
        assert_eq!(r["checks"]["record"], "not_checked");
    }
    let other = w.json(&[
        "preflight",
        "--task",
        "gh:illusion-tech/demo#3",
        "--harness",
        HOST,
    ]);
    assert_eq!(other["decision"], "occupied");
    assert_eq!(other["pointer"]["task_linked"], false);
    assert!(!other.to_string().contains(TASK));
    assert_eq!(
        w.json(&["preflight", "--task", TASK, "--harness", "openai/codex/cli"])["decision"],
        "occupied"
    );
    assert_eq!(before, w.snapshot());
    w.json(&[
        "run",
        "end",
        "--status",
        "succeeded",
        "--run",
        id,
        "--year-month",
        MONTH,
    ]);
    let closed = w.snapshot();
    let cleanup = w.pre(&expect);
    assert_eq!(cleanup["decision"], "review_cleanup");
    check_skill_example(&cleanup);
    assert_eq!(w.snapshot(), closed);
    let file = Path::new(start["jsonl_path"].as_str().unwrap());
    let text = fs::read_to_string(file).unwrap();
    fs::write(
        file,
        format!("{}\n{}\n", text.trim_end(), text.lines().last().unwrap()),
    )
    .unwrap();
    let r = w.pre(&expect);
    assert_eq!(r["reasons"][0], "record_unverified");
    assert_eq!(r["checks"]["record"], "failed");
    assert!(r["pointer"]["task_linked"].is_null());
    fs::write(file, text).unwrap();
    w.json(&["run", "clear-ended", id]);
    assert_eq!(w.pre(&expect)["reasons"][0], "no_active_run");
}

#[test]
fn an_accessible_foreign_pointer_never_opens_records_or_default_destinations() {
    let w = Lab::new();
    let foreign = Lab::new();
    let start = foreign.start();
    let requested = w.0.join("data/data/v1/datasets.json");
    let config = w.0.join("config.json");
    fs::write(
        &config,
        json!({"default_data_repo":foreign.0.join("data"),"default_repo":"demo"}).to_string(),
    )
    .unwrap();
    let guarded = [
        Path::new(start["jsonl_path"].as_str().unwrap()),
        &foreign.0.join("data/data/v1/datasets.json"),
    ];
    assert_eq!(without_opens(&guarded, || w.pre(&[]))["decision"], "start");
    fs::create_dir_all(w.pointer().parent().unwrap()).unwrap();
    fs::copy(foreign.pointer(), w.pointer()).unwrap();
    let r = without_opens(&[guarded[0], guarded[1], &config, &requested], || {
        w.pre(&[])
    });
    assert_eq!(r["reasons"], json!(["target_conflict"]));
    assert!(!r.to_string().contains(start["run_id"].as_str().unwrap()));
}

#[test]
fn a_conflicting_pointer_vetoes_even_the_config_and_pin_reads() {
    let w = Lab::new();
    let start = w.start();
    let ptr = w.pointer();
    let saved: Value = serde_json::from_slice(&fs::read(&ptr).unwrap()).unwrap();
    fs::write(w.0.join("config.json"), "{").unwrap();
    fs::write(ptr.with_extension("json.lock"), "private-lock").unwrap();
    for (field, foreign) in [
        ("data_repo", json!(w.0.join("private-other-root"))),
        ("repo", json!("private-dataset")),
    ] {
        let mut v = saved.clone();
        v[field] = foreign;
        fs::write(&ptr, v.to_string()).unwrap();
        let before = w.snapshot();
        let r = w.pre(&[]);
        assert_eq!(r["reasons"], json!(["target_conflict"]), "{r}");
        check_skill_example(&r);
        assert_eq!(r["checks"]["pointer_binding"], "failed");
        for key in [
            "config",
            "dataset",
            "work_item",
            "pin",
            "record",
            "deferred",
        ] {
            assert_eq!(r["checks"][key], "not_checked");
        }
        for key in ["art_pin", "deferred"] {
            assert!(r[key].is_null());
        }
        assert!(!r.to_string().contains("private-"));
        assert!(!r.to_string().contains(start["run_id"].as_str().unwrap()));
        assert_eq!(w.snapshot(), before);
    }
    fs::write(&ptr, saved.to_string()).unwrap();
    let locked = w.snapshot();
    assert_eq!(w.pre(&[])["reasons"][0], "lock_observed");
    assert_eq!(locked, w.snapshot());
}

#[test]
fn a_pending_handoff_takes_precedence_over_a_matching_receipt() {
    let w = Lab::new();
    let start = w.start();
    let ptr = w.pointer();
    let mut state: Value = serde_json::from_slice(&fs::read(&ptr).unwrap()).unwrap();
    let mut next = state.clone();
    next["run_id"] = json!("run_00000000000000000000000000");
    next["started_at_ms"] = json!(981158400000_i64);
    state["pending_handoff"] = json!({
        "selection":format!("sel_{}", "a".repeat(64)), "base":null,"next":next,
        "length":fs::metadata(start["jsonl_path"].as_str().unwrap()).unwrap().len()
    });
    fs::write(&ptr, state.to_string()).unwrap();
    let before = w.snapshot();
    let r = w.pre(&["--expect-run", start["run_id"].as_str().unwrap()]);
    assert_eq!(r["decision"], "review_handoff", "{r}");
    assert_eq!(r["pointer"]["state"], "handoff_pending");
    assert!(!r.to_string().contains("sel_"));
    assert_eq!(before, w.snapshot());
    state["pending_handoff"]["next"]["data_repo"] = json!(w.0.join("private-data"));
    fs::write(&ptr, state.to_string()).unwrap();
    assert_eq!(w.pre(&[])["reasons"][0], "invalid_handoff_ticket");
}

#[test]
fn missing_or_corrupt_evidence_never_offers_a_recovery_write() {
    let w = Lab::new();
    let start = w.start();
    let ptr = w.pointer();
    let saved: Value = serde_json::from_slice(&fs::read(&ptr).unwrap()).unwrap();
    let mut bad = saved.clone();
    bad["declared_root_runtime"]["runtime_id"] = json!("anthropic/claude-code");
    fs::write(&ptr, bad.to_string()).unwrap();
    assert_eq!(w.pre(&[])["reasons"][0], "record_unverified");
    bad = saved.clone();
    bad["pending_handoff"] = json!({"selection":"private-selection"});
    fs::write(&ptr, bad.to_string()).unwrap();
    let r = w.pre(&[]);
    assert_eq!(r["reasons"][0], "invalid_handoff_ticket");
    assert!(!r.to_string().contains("private-"));
    fs::write(&ptr, saved.to_string()).unwrap();
    let path = Path::new(start["jsonl_path"].as_str().unwrap());
    fs::write(path, format!("{}\n{{", fs::read_to_string(path).unwrap())).unwrap();
    assert!(w.pre(&[])["pointer"]["task_linked"].is_null());
    fs::remove_file(path).unwrap();
    assert_eq!(w.pre(&[])["reasons"][0], "record_unavailable");
    fs::write(&ptr, "{").unwrap();
    let before = w.snapshot();
    assert_eq!(w.pre(&[])["reasons"][0], "pointer_unverified");
    assert_eq!(w.snapshot(), before);
}

#[cfg(unix)]
#[test]
fn linked_metadata_and_outside_records_are_never_treated_as_local() {
    use std::os::unix::fs::symlink;
    let w = Lab::new();
    let start = w.start();
    let other = w.0.join("private-outside");
    let record = Path::new(start["jsonl_path"].as_str().unwrap());
    fs::rename(record, &other).unwrap();
    symlink(&other, record).unwrap();
    assert_eq!(w.pre(&[])["reasons"][0], "record_unavailable");
    let ptr = w.pointer();
    fs::remove_file(&ptr).unwrap();
    symlink(w.0.join("absent"), &ptr).unwrap();
    assert_eq!(w.pre(&[])["reasons"][0], "pointer_unverified");
    fs::remove_file(&ptr).unwrap();
    let declaration = w.0.join("data/data/v1/datasets.json");
    fs::remove_file(&declaration).unwrap();
    symlink(&other, &declaration).unwrap();
    assert_eq!(w.pre(&[])["reasons"][0], "dataset_unavailable");
}
