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
fn discover_offline_without_reading_config_or_touching_a_worktree() {
    let cwd = temp_dir("registry-offline");
    // Reading this directory as a config file would fail.
    let run = |args: &[&str]| super::run_art(&cwd, &cwd, args);
    let out = run(&[
        "--json",
        "registry",
        "lookup",
        "--harness",
        "MiniMax Code",
        "--model",
        "MiniMax-M4",
    ]);
    assert!(out.status.success(), "{out:?}");
    let row: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(row["registry_version"], agent_run_registry::VERSION);
    assert_eq!(row["harness"]["match"], "hint");
    assert_eq!(
        row["harness"]["candidates"],
        serde_json::json!(["minimax/minimax-code/desktop"])
    );
    assert_eq!(row["model"]["match"], "short_name");
    assert_eq!(
        row["model"]["candidates"],
        serde_json::json!(["minimax/MiniMax-M4"])
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("openai/"));
    let out = run(&[
        "registry",
        "check",
        "--harness",
        "minimax/minimax-code/desktop",
        "--model",
        "minimax/MiniMax-M4",
    ]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        String::from_utf8_lossy(&out.stdout)
            .matches("[valid]")
            .count(),
        2
    );
    assert_eq!(fs::read_dir(&cwd).unwrap().count(), 0);
    fs::remove_dir_all(cwd).unwrap();
}

#[test]
fn lookup_classifies_candidates_and_bounds_only_fragment_results() {
    let cwd = temp_dir("registry-discovery");
    for (flag, input, kind, count) in [
        ("--harness", "Codex", "hint", 4),
        ("--harness", "Dex Desk", "fragment", 1),
        ("--harness", "OPENAI/CODEX/CLI", "case_variant", 1),
        ("--model", "minimax/MiniMax-M4", "exact", 1),
        ("--model", "kimi-code/k3", "alias", 1),
        ("--model", "gpt", "fragment", 10),
        ("--model", "missing/name", "unknown", 0),
    ] {
        let out = command(&cwd)
            .args(["registry", "lookup", flag, input])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let row: Value = serde_json::from_slice(&out.stdout).unwrap();
        let field = &row[&flag[2..]];
        assert_eq!(field["match"], kind, "{row}");
        assert_eq!(field["valid"], kind == "exact");
        assert_eq!(field["refine"].is_string(), count == 10);
        let ids = field["candidates"].as_array().unwrap();
        assert_eq!(ids.len(), count, "{row}");
        assert!(ids.windows(2).all(|w| w[0].as_str() < w[1].as_str()));
    }
    fs::remove_dir_all(cwd).unwrap();
}

#[test]
fn registry_check_reports_both_fields_even_on_failure() {
    let cwd = temp_dir("registry-check");
    for (harness, model, ok_h, ok_m, n) in [
        ("Codex", "minimax/MiniMax-M4", false, true, 0),
        ("openai/codex/cli", "MiniMax-M4", true, false, 1),
        ("Codex", "kimi-code/k3", false, false, 1),
        ("OPENAI/CODEX/CLI", "GPT-6", false, false, 0),
        ("openai/codex/cli", "unknown/model", true, false, 0),
    ] {
        let out = command(&cwd)
            .args(["registry", "check", "--harness", harness, "--model", model])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(out.stdout.is_empty());
        let row: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(row["ok"], false);
        assert_eq!(row["harness"]["valid"], ok_h);
        assert_eq!(row["model"]["valid"], ok_m);
        assert_eq!(row["model"]["candidates"].as_array().unwrap().len(), n);
        if harness == "Codex" {
            assert_eq!(row["harness"]["candidates"].as_array().unwrap().len(), 4);
        }
    }
    for mode in ["lookup", "check"] {
        validation_error(command(&cwd).args(["registry", mode]).output().unwrap());
    }
    let out = command(&cwd)
        .args(["registry", "check", "--model", "minimax/MiniMax-M4"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let row: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(row.get("harness").is_none());
    assert_eq!(row["model"]["valid"], true);
    fs::remove_dir_all(cwd).unwrap();
}

#[test]
fn runtime_discovery_and_host_capabilities_are_separate_offline_checks() {
    let cwd = temp_dir("runtime-catalog");
    let t3 = "t3tools/t3code/desktop";
    let codex = "openai/codex";
    let query = |args: &[&str], code| {
        let out = super::run_art(&cwd, &cwd, &[&["--json"][..], args].concat());
        assert_eq!(out.status.code(), Some(code), "{out:?}");
        serde_json::from_slice::<Value>(if code == 0 { &out.stdout } else { &out.stderr }).unwrap()
    };
    let lookup = query(&["registry", "lookup", "--runtime", "Codex"], 0);
    assert_eq!(lookup["runtime"]["match"], "hint");
    assert_eq!(lookup["runtime"]["valid"], false);
    let checked = query(
        &["registry", "check", "--harness", t3, "--runtime", "Codex"],
        2,
    );
    assert_eq!(checked["harness"]["valid"], true);
    assert_eq!(checked["runtime"]["valid"], false);
    assert_eq!(
        query(&["registry", "check", "--runtime", codex], 0)["runtime"]["valid"],
        true
    );
    let all = query(&["ingest", "capabilities", "--harness", t3], 0);
    let sources = all["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 3);
    for source in sources {
        assert_eq!(source["timeline"]["schema_version"], 5);
        assert_eq!(source["locate"]["supported"], false);
        assert_eq!(source["inspect_only"], false);
        let claude = source["source"] == "claude_code_transcript";
        for key in ["compaction_file_index", "delegation"] {
            assert_eq!(source["timeline"].get(key).is_some(), claude);
        }
        assert_eq!(source["guarded_import"]["scope"], "bounded_requests");
        if source["source"] == "codex_desktop_jsonl" {
            assert_eq!(
                source["guarded_import"]["native_child_history"],
                serde_json::json!({"schema_version":1,"requires":"native_delegation",
                    "first_inclusive":"subagent_history_start_ordinal"})
            );
            assert_eq!(source["guarded_import"]["native_tools"], "scoped_attempts");
            assert_eq!(
                source["guarded_import"]["desktop_call"],
                "codex-desktop-tools-1"
            );
            assert_eq!(
                source["guarded_import"]["code_mode"]["poll"],
                "nonterminal_poll"
            );
            assert_eq!(
                source["guarded_import"]["turn_evidence"]["source"],
                "t3_thread_read"
            );
        } else {
            assert!(source["guarded_import"].get("native_tools").is_none());
            assert!(
                source["guarded_import"]
                    .get("native_child_history")
                    .is_none()
            );
        }
        assert_eq!(
            source["guarded_import"]["launch_versions"],
            if source["source"] == "codex_desktop_jsonl" {
                serde_json::json!([1, 3, 4])
            } else if source["source"] == "claude_code_transcript" {
                serde_json::json!([5])
            } else {
                serde_json::json!([1, 2])
            }
        );
        assert_eq!(
            source["guarded_import"]["requires"][3],
            "--expect-selection"
        );
    }
    let filter = |h, r, code| {
        query(
            &["ingest", "capabilities", "--harness", h, "--runtime", r],
            code,
        )
    };
    let cx = filter(t3, codex, 0);
    assert_eq!(cx["sources"].as_array().unwrap().len(), 1);
    assert_eq!(cx["sources"][0]["source"], "codex_desktop_jsonl");
    assert_eq!(cx["sources"][0]["version_target"], "runtime_version");
    assert_eq!(
        filter(t3, "google/antigravity", 0)["sources"][0]["source"],
        "antigravity_transcript"
    );
    let unsupported = filter("openai/codex/cli", "google/antigravity", 0);
    assert_eq!(unsupported["supported"], false);
    assert_eq!(unsupported["sources"], serde_json::json!([]));
    filter(t3, "openai/codex/cli", 2);
    let claude = filter(t3, "anthropic/claude-code", 0);
    assert_eq!(claude["sources"][0]["adapter"], "t3");
    assert_eq!(claude["sources"][0]["source"], "claude_code_transcript");
    assert_eq!(claude["sources"][0]["integration"], "agent_sdk");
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
fn capabilities_separate_known_sources_unavailable_surfaces_and_bad_ids() {
    let cwd = temp_dir("ingest-capabilities");
    let probe = |id: &str| {
        let out = super::run_art(
            &cwd,
            &cwd,
            &["--json", "ingest", "capabilities", "--harness", id],
        );
        let code = out.status.code().unwrap();
        let row: Value =
            serde_json::from_slice(if code == 0 { &out.stdout } else { &out.stderr }).unwrap();
        assert_eq!(row["harness_id"], id);
        assert_eq!(row["registry_version"], agent_run_registry::VERSION);
        assert_eq!(row["art_version"], env!("CARGO_PKG_VERSION"));
        (code, row)
    };
    let get = |id: &str| {
        let (code, row) = probe(id);
        assert_eq!(code, 0, "{row}");
        assert_eq!(row["harness_version_required"], false);
        assert_eq!(row["supported"], true);
        row["sources"].clone()
    };
    let mini = get("minimax/minimax-code/desktop");
    assert_eq!(mini[0]["adapter"], "mcode");
    assert_eq!(mini[0]["source"], "minimax_code_session_jsonl");
    assert!(
        mini[0]["guidance"]
            .as_str()
            .unwrap()
            .contains("manifest.json")
    );
    assert_eq!(
        mini[0]["ranges"][0],
        serde_json::json!({
            "unit":"request","basis":"message.timestamp","inclusive":true,"start":"--since-ms","end":"--until-ms"
        })
    );
    let cli = get("openai/codex/cli");
    assert_eq!(cli[0]["ranges"], serde_json::json!([]));
    assert_eq!(cli[0]["required_args"][1], "--execution-id");
    let desktop = get("openai/codex/desktop");
    assert_eq!(desktop[0]["ranges"][0]["start"], "--from-ordinal");
    assert_ne!(desktop[0]["source"], cli[0]["source"]);
    let claude = get("anthropic/claude-code/desktop");
    assert_eq!(claude.as_array().unwrap().len(), 2);
    assert_eq!(claude[0]["adapter"], "claude-code");
    assert_eq!(claude[1]["adapter"], "claude-code-otel");
    let web = get("anthropic/claude-code/web");
    assert_eq!(web.as_array().unwrap().len(), 1);
    assert_eq!(web[0]["adapter"], "claude-code-events");
    assert_eq!(web[0]["source"], "claude_code_session_events");
    assert_eq!(web[0]["ranges"][0]["unit"], "turn");
    assert_eq!(web[0]["required_args"], serde_json::json!(["--file"]));
    for harness in ["github/copilot/cli", "github/copilot/desktop"] {
        let copilot = get(harness);
        assert_eq!(copilot.as_array().unwrap().len(), 2);
        assert_eq!(copilot[0]["adapter"], "copilot-otel");
        assert_eq!(copilot[0]["inspect_only"], false);
        assert_eq!(copilot[1]["adapter"], "copilot-session");
        assert_eq!(copilot[1]["inspect_only"], false);
    }
    let ag = get("google/antigravity/desktop");
    assert_eq!(ag[0]["ranges"][0]["start"], "--from-step");
    assert_eq!(ag[0]["ranges"][1]["start"], "--since-ms");
    let zcode = get("z-ai/zcode/desktop");
    assert_eq!(zcode[0]["ranges"][0]["unit"], "turn");
    assert_eq!(zcode[0]["required_args"][1], "--source-anchor");
    assert_eq!(
        get("anomalyco/opencode/cli")[0]["ranges"][0]["start"],
        "--from-seq"
    );
    let (code, web) = probe("openai/codex/web");
    assert_eq!(code, 0);
    assert_eq!(web["supported"], false);
    assert_eq!(web["sources"], serde_json::json!([]));
    for (id, count) in [("Codex", 4), ("missing/tool/ide", 0)] {
        let (code, row) = probe(id);
        assert_eq!(code, 2);
        assert_eq!(row["kind"], "validation");
        assert_eq!(row["candidates"].as_array().unwrap().len(), count);
        assert!(row.get("supported").is_none());
    }
    assert_eq!(fs::read_dir(&cwd).unwrap().count(), 0);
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
