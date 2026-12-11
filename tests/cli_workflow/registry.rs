//! A declared harness ID must be registered exactly (`docs/registry.md`):
//! `run start` refuses anything else before writing, and `art validate`
//! refuses a Run that names one, while reports still read it.
use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;

use super::{art_bin, run_git, temp_dir};

fn command(cwd: &Path) -> Command {
    let mut cmd = Command::new(art_bin());
    cmd.current_dir(cwd)
        .env("ART_CONFIG", cwd.join("config.json"))
        .env_remove("ART_DATA_REPO")
        .env_remove("ART_REPO")
        .args(["--json", "--repo", "demo", "--data-repo", "records"]);
    cmd
}

fn validation_error(out: Output) -> String {
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["kind"], "validation", "{error}");
    error["error"].as_str().unwrap().to_owned()
}

#[test]
fn start_refuses_unregistered_harnesses_and_only_names_candidates() {
    let cwd = temp_dir("registry-start");
    run_git(&cwd, &["init", "--template=", "-b", "main"]);
    let codex = [
        "openai/codex/cli",
        "openai/codex/desktop",
        "openai/codex/ide-extension",
        "openai/codex/web",
    ];
    for (value, candidates) in [
        ("demo/test/cli", &[][..]),
        (" openai/codex/cli", &[][..]),
        ("openai/codex/tui", &[][..]),
        ("OpenAI/Codex/CLI", &codex[..1]),
        ("codex", &codex[..]),
    ] {
        let out = command(&cwd)
            .args(["run", "start", "--harness", value])
            .output()
            .unwrap();
        let error = validation_error(out);
        assert!(error.contains("(unregistered_harness)"), "{error}");
        for candidate in candidates {
            assert!(error.contains(candidate), "{value}: {error}");
        }
        assert_eq!(error.contains("候选"), !candidates.is_empty(), "{error}");
        assert!(!cwd.join(".git/art/active-run.json").exists());
        assert!(!cwd.join("records").exists());
    }
    super::declare_datasets(&cwd.join("records"));
    let out = command(&cwd)
        .args(["run", "start", "--harness", "minimax/minimax-code/desktop"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    fs::remove_dir_all(cwd).unwrap();
}

#[test]
fn validate_refuses_a_run_that_names_an_unregistered_harness() {
    let cwd = temp_dir("registry-validate");
    run_git(&cwd, &["init", "--template=", "-b", "main"]);
    super::declare_datasets(&cwd.join("records"));
    let out = command(&cwd)
        .args(["run", "start", "--harness", "openai/codex/cli"])
        .args(["--task", "gh:illusion-tech/demo#1"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let start: Value = serde_json::from_slice(&out.stdout).unwrap();
    let file = Path::new(start["jsonl_path"].as_str().unwrap()).to_owned();
    let out = command(&cwd)
        .args(["run", "end", "--status", "succeeded"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        command(&cwd)
            .arg("validate")
            .output()
            .unwrap()
            .status
            .success()
    );

    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace("openai/codex/cli", "Codex/Desktop/x")).unwrap();
    let out = command(&cwd).arg("validate").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    let errors = report["errors"].to_string();
    assert!(errors.contains("Codex/Desktop/x"), "{errors}");
    assert!(errors.contains("(unregistered_harness)"), "{errors}");

    // Registration does not change what a record means: reports still read
    // the Run.
    let out = command(&cwd).args(["report", "summary"]).output().unwrap();
    assert!(out.status.success(), "{out:?}");
    let summary: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(summary["total_runs"], 1);
    fs::remove_dir_all(cwd).unwrap();
}
