//! The read-only workflow works before a Run, without a local checkout.
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use super::{run_art, temp_dir};

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        Self(temp_dir("art-preflight"))
    }

    fn run(&self, args: &[&str], expected: i32) -> String {
        // A directory where ART_CONFIG expects a file makes an accidental
        // dependency on the user's settings fail immediately.
        let out = run_art(&self.0, &self.0, args);
        assert_eq!(out.status.code(), Some(expected), "{args:?}: {out:?}");
        String::from_utf8(if expected == 0 {
            out.stdout
        } else {
            out.stderr
        })
        .unwrap()
    }

    fn json(&self, args: &[&str]) -> Value {
        let output = self.run(&[&["--json"][..], args].concat(), 0);
        let result: Value = serde_json::from_str(&output).unwrap();
        assert_eq!(result["ok"], true);
        result
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn minimax_preflight_reads_only_the_supplied_export_and_writes_nothing() {
    let w = Workspace::new();
    let found = w.json(&[
        "registry",
        "lookup",
        "--harness",
        "MiniMax Code",
        "--model",
        "MiniMax-M4",
    ]);
    // The caller verifies the actual surface and model independently.
    let harness = "minimax/minimax-code/desktop";
    let model = "minimax/MiniMax-M4";
    assert_eq!(found["harness"]["candidates"], json!([harness]));
    assert_eq!(found["harness"]["adapters"][harness], json!(["mcode"]));
    assert_eq!(found["model"]["candidates"], json!([model]));
    assert!(found["model"].get("adapters").is_none());
    let checked = w.json(&["registry", "check", "--harness", harness, "--model", model]);
    assert!(checked["harness"].get("adapters").is_none());
    assert_eq!(checked["model"]["valid"], true);
    let caps = w.json(&["ingest", "capabilities", "--harness", harness]);
    assert_eq!(caps["registry_version"], found["registry_version"]);
    assert_eq!(caps["art_version"], env!("CARGO_PKG_VERSION"));
    let source = &caps["sources"][0];
    let adapter = source["adapter"].as_str().unwrap();
    assert_eq!(adapter, "mcode");
    let bounds = &source["ranges"][0];
    let args = [
        "ingest",
        "inspect",
        adapter,
        "--file",
        "messages.jsonl",
        bounds["start"].as_str().unwrap(),
        "1767225601000",
        bounds["end"].as_str().unwrap(),
        "1767225621000",
    ];
    let error = w.run(&[&["--json"][..], &args].concat(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&error).unwrap()["kind"],
        "runtime"
    );
    assert_eq!(fs::read_dir(&w.0).unwrap().count(), 0);

    let samples = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcode-session");
    let files = ["messages.jsonl", "manifest.json"];
    for name in files {
        fs::copy(samples.join(name), w.0.join(name)).unwrap();
    }
    let preview = w.json(&args);
    assert_eq!(preview["dry_run"], true);
    assert_eq!(preview["identity"]["source"], source["source"]);
    assert_eq!(
        preview["identity"]["registry_version"],
        checked["registry_version"]
    );
    assert_eq!(preview["identity"]["harness_version"], Value::Null);
    let observed = &preview["identity"]["observed_models"][0];
    assert_eq!(observed["canonical_id"], model);
    assert_eq!(observed["requests"], 2);
    assert_eq!(preview["range"]["unit"], bounds["unit"]);
    assert_eq!(
        preview["range"]["first_request_at_ms"],
        1_767_225_601_000_i64
    );
    assert_eq!(
        preview["range"]["last_request_at_ms"],
        1_767_225_621_000_i64
    );
    for name in files {
        assert_eq!(
            fs::read(samples.join(name)).unwrap(),
            fs::read(w.0.join(name)).unwrap()
        );
    }
    assert_eq!(fs::read_dir(&w.0).unwrap().count(), 2);
}

#[test]
fn lookup_attributes_every_adapter_to_its_registered_surface() {
    let w = Workspace::new();
    for name in ["Codex", "Claude Code"] {
        let args = ["registry", "lookup", "--harness", name];
        let lookup = w.json(&args);
        let human = w.run(&args, 0);
        let field = &lookup["harness"];
        let candidates = field["candidates"].as_array().unwrap();
        assert!(candidates.len() > 1);
        assert_eq!(field["valid"], false);
        assert_eq!(
            field["adapters"].as_object().unwrap().len(),
            candidates.len()
        );
        for id in candidates {
            let id = id.as_str().unwrap();
            let caps = w.json(&["ingest", "capabilities", "--harness", id]);
            let sources = caps["sources"].as_array().unwrap();
            let names: Vec<_> = sources
                .iter()
                .map(|s| s["adapter"].as_str().unwrap())
                .collect();
            assert_eq!(field["adapters"][id], json!(names));
            assert_eq!(caps["supported"], !names.is_empty());
            let line = human
                .lines()
                .find(|l| l.split_whitespace().next() == Some(id))
                .unwrap();
            if names.is_empty() {
                assert!(line.contains("no adapters in this build"));
            } else {
                assert!(line.contains(&names.join(", ")));
            }
        }
    }
    let only_model = w.json(&["registry", "lookup", "--model", "MiniMax-M4"]);
    assert!(only_model.get("harness").is_none());
    let unknown = w.json(&["registry", "lookup", "--harness", "unlisted-application"]);
    assert_eq!(unknown["harness"]["adapters"], json!({}));
    assert_eq!(fs::read_dir(&w.0).unwrap().count(), 0);
}

#[test]
fn desktop_preflight_uses_selected_ordinals_and_never_picks_a_model() {
    let w = Workspace::new();
    let id = "openai/codex/desktop";
    let found = w.json(&["registry", "lookup", "--harness", "Codex"]);
    assert_eq!(found["harness"]["adapters"][id], json!(["codex"]));
    w.json(&["registry", "check", "--harness", id]);
    let caps = w.json(&["ingest", "capabilities", "--harness", id]);
    let source = &caps["sources"][0];
    let bounds = &source["ranges"][0];
    let log = r#"{"ordinal":1,"type":"session_meta","payload":{"id":"private","cli_version":"0.151.2"}}
{"ordinal":3,"type":"turn_context","payload":{"model":"gpt-5.4"}}
{"ordinal":4,"type":"token_usage_record","payload":{"response_id":"r1","usage":{"input_tokens":10,"output_tokens":2}}}
{"ordinal":5,"type":"turn_context","payload":{"model":"gpt-6.3-astra"}}
{"ordinal":6,"type":"token_usage_record","payload":{"response_id":"r2","usage":{"input_tokens":10,"output_tokens":3}}}
"#;
    fs::write(w.0.join("log.jsonl"), log).unwrap();
    let inspect = |start: &str, end: &str| {
        w.json(&[
            "ingest",
            "inspect",
            source["adapter"].as_str().unwrap(),
            "--file",
            "log.jsonl",
            bounds["start"].as_str().unwrap(),
            start,
            bounds["end"].as_str().unwrap(),
            end,
        ])
    };
    let dry = inspect("4", "8");
    assert_eq!(dry["identity"]["source"], source["source"]);
    assert_eq!(dry["identity"]["harness_version"], "0.151.2");
    assert_eq!(dry["range"]["requested"]["to_ordinal"], 8);
    assert_eq!(dry["range"]["first_ordinal"], 4);
    assert_eq!(dry["range"]["last_ordinal"], 6);
    assert_eq!(dry["requests"], 2);
    assert_eq!(
        dry["identity"]["observed_models"].as_array().unwrap().len(),
        2
    );
    assert!(dry["identity"].get("model").is_none());
    let empty = inspect("7", "8");
    assert_eq!(empty["requests"], 0);
    assert_eq!(empty["range"]["first_ordinal"], Value::Null);
    assert_eq!(empty["identity"]["observed_models"], json!([]));
    assert_eq!(fs::read_dir(&w.0).unwrap().count(), 1);
}
