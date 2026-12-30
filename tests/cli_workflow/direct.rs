//! Confirm the evidence offered by ordinary imports, including late joins.
use super::claude_range::Cli;
use serde_json::Value;
use std::{fs, path::Path};

const TASK: &str = "gh:illusion-tech/demo#202";
const BOUNDS: &[&str] = &["--since-ms", "1767225601000", "--until-ms", "1767225621000"];

fn start(cli: &Cli) -> Value {
    cli.json(&[
        "run",
        "start",
        "--task",
        TASK,
        "--harness",
        "minimax/minimax-code/desktop",
    ])
}

fn mcode(cli: &Cli, lines: usize) {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/mcode-session");
    fs::copy(
        fixture.join("manifest.json"),
        cli.root.join("manifest.json"),
    )
    .unwrap();
    let text = fs::read_to_string(fixture.join("messages.jsonl")).unwrap();
    let selected = text.lines().take(lines).collect::<Vec<_>>().join("\n");
    fs::write(cli.root.join("messages.jsonl"), selected + "\n").unwrap();
}

fn preview(cli: &Cli, args: &[&str]) -> Value {
    let result = cli.json(&[&["ingest", "inspect"][..], args].concat());
    crate::diagnostics::check_receipt(
        &["ingest", "inspect"],
        &["run", "repo", "data_repo"],
        &result,
    );
    assert_eq!(result["dry_run"], true);
    assert_eq!(result["redaction_violations"].as_array().unwrap().len(), 0);
    assert!(result["selection"].as_str().unwrap().starts_with("sel_"));
    result
}

fn confirm<'a>(args: &[&'a str], preview: &'a Value) -> Vec<&'a str> {
    [
        &["ingest"][..],
        args,
        &["--expect-selection", preview["selection"].as_str().unwrap()],
    ]
    .concat()
}

fn stale(cli: &Cli, args: &[&str], path: &Path) {
    let before = fs::read(path).unwrap();
    let out = cli.art(args);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["code"], "stale_selection", "{error}");
    assert_eq!(error["retry"], "preview");
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn bounded_growth_needs_fresh_review_and_replays_exactly() {
    let cli = Cli::new();
    let started = start(&cli);
    let file = Path::new(started["jsonl_path"].as_str().unwrap());
    let initial = fs::read(file).unwrap();
    let args = [
        &[
            "mcode",
            "--file",
            "messages.jsonl",
            "--run",
            started["run_id"].as_str().unwrap(),
        ][..],
        BOUNDS,
    ]
    .concat();
    mcode(&cli, 3);
    let old = preview(&cli, &args);
    assert_eq!(old["requests"], 1);
    assert_eq!(old["events"], 4);
    assert_eq!(fs::read(file).unwrap(), initial);
    assert!(!cli.root.join("producers.json").exists());
    mcode(&cli, 6);
    stale(&cli, &confirm(&args, &old), file);
    assert!(!cli.root.join("producers.json").exists());
    let current = preview(&cli, &args);
    assert_eq!(current["requests"], 2);
    assert_eq!(current["events"], 7);
    assert_ne!(current["selection"], old["selection"]);
    assert!(!current.to_string().contains("mvs_"));
    // A third request outside the interval changes no selected evidence.
    mcode(&cli, 9);
    assert_eq!(preview(&cli, &args)["selection"], current["selection"]);
    let write = confirm(&args, &current);
    let sent = cli.json(&write);
    assert_eq!(sent["selection"], current["selection"]);
    assert_eq!(sent["events_written"], 7);
    let written = fs::read_to_string(file).unwrap();
    assert!(!written.contains("sel_"));
    assert!(!written.contains("messages.jsonl"));
    let again = cli.json(&write);
    assert_eq!(again["events_written"], 0);
    assert_eq!(again["events_skipped_duplicate"], 7);
    assert_eq!(fs::read_to_string(file).unwrap(), written);
}

#[test]
fn active_run_and_reviewed_evidence_are_independent_preconditions() {
    let cli = Cli::new();
    let started = start(&cli);
    let file = Path::new(started["jsonl_path"].as_str().unwrap());
    let run = started["run_id"].as_str().unwrap();
    let args = ["mcode", "--file", "messages.jsonl", "--run", run];
    let active = ["mcode", "--file", "messages.jsonl", "--expect-run", run];
    mcode(&cli, 3);
    let initial = preview(&cli, &args);
    mcode(&cli, 6);
    stale(&cli, &confirm(&active, &initial), file);

    let current = preview(&cli, &args);
    let mut wrong_owner = active;
    wrong_owner[4] = "run_01kbg8m2q4r6t8v9x0z2b4d6f8";
    let before = fs::read(file).unwrap();
    let rejected = cli.art(&confirm(&wrong_owner, &current));
    assert_eq!(rejected.status.code(), Some(1), "{rejected:?}");
    let error: Value = serde_json::from_slice(&rejected.stderr).unwrap();
    assert_eq!(error["code"], "active_run_mismatch", "{error}");
    assert_eq!(fs::read(file).unwrap(), before);

    let write = confirm(&active, &current);
    assert_eq!(cli.json(&write)["events_written"], 7);
    assert_eq!(cli.json(&write)["events_skipped_duplicate"], 7);
}

#[test]
fn same_counts_changed_evidence_session_file_bounds_or_run_cannot_confirm() {
    let cli = Cli::new();
    let started = start(&cli);
    let file = Path::new(started["jsonl_path"].as_str().unwrap());
    let args = [
        &[
            "mcode",
            "--file",
            "messages.jsonl",
            "--run",
            started["run_id"].as_str().unwrap(),
        ][..],
        BOUNDS,
    ]
    .concat();
    mcode(&cli, 4);
    let pending = preview(&cli, &args);
    assert_eq!(pending["pending_tools"], 2);
    // Both results have timestamps after --until-ms.
    mcode(&cli, 6);
    stale(&cli, &confirm(&args, &pending), file);
    let reviewed = preview(&cli, &args);
    let write = confirm(&args, &reviewed);
    let log = cli.root.join("messages.jsonl");
    let original = fs::read_to_string(&log).unwrap();
    fs::write(
        &log,
        original.replace("24098", "24099").replace("30005", "30006"),
    )
    .unwrap();
    stale(&cli, &write, file);
    fs::write(&log, original).unwrap();
    let manifest = cli.root.join("manifest.json");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, text.replace("mvs_0", "mvs_9")).unwrap();
    stale(&cli, &write, file);
    fs::write(&manifest, text).unwrap();
    fs::copy(&log, cli.root.join("copy.jsonl")).unwrap();
    for (old, new) in [
        ("messages.jsonl", "copy.jsonl"),
        ("1767225621000", "1767225621001"),
        (
            started["run_id"].as_str().unwrap(),
            "run_01kbg8m2q4r6t8v9x0z2b4d6f8",
        ),
    ] {
        let changed = write
            .iter()
            .map(|&s| if s == old { new } else { s })
            .collect::<Vec<_>>();
        stale(&cli, &changed, file);
    }
    stale(&cli, &[&write[..], &["--finalize"]].concat(), file);
    let wrong_month = cli.art(&[&write[..], &["--year-month", "2025-11"]].concat());
    assert_eq!(wrong_month.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&wrong_month.stderr).contains("run_recorded_elsewhere"));
    assert_eq!(cli.json(&write)["events_written"], 7);
}

#[test]
fn selection_cannot_move_to_another_data_root_or_dataset() {
    let cli = Cli::new();
    mcode(&cli, 3);
    let args = [
        "mcode",
        "--file",
        "messages.jsonl",
        "--run",
        "run_01kbg8m2q4r6t8v9x0z2b4d6f8",
        "--year-month",
        "2026-12",
    ];
    let current = preview(&cli, &args);
    let mut next_month = args;
    next_month[6] = "2027-01";
    assert_ne!(
        preview(&cli, &next_month)["selection"],
        current["selection"]
    );
    super::declare_datasets(&cli.root.join("elsewhere"));
    for (root, dataset) in [("data", "laneflow"), ("elsewhere", "demo")] {
        let mut write = vec!["--json", "--data-repo", root, "--repo", dataset];
        write.extend(confirm(&args, &current));
        let out = super::run_art(&cli.root, &cli.root.join("config.json"), &write);
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        let error: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(error["code"], "stale_selection", "{error}");
        assert!(
            !cli.root
                .join(root)
                .join("data/v1/repos")
                .join(dataset)
                .join("runs/2026-12/run_01kbg8m2q4r6t8v9x0z2b4d6f8.jsonl")
                .exists()
        );
    }
}

#[test]
fn direct_readers_confirm_and_replay_their_own_projection() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures");
    for (adapter, harness, options) in [
        (
            "codex",
            "openai/codex/cli",
            &["--execution-id", "execution-a"][..],
        ),
        (
            "antigravity",
            "google/antigravity/desktop",
            &["--source-anchor", "fixture-conversation"],
        ),
        ("claude-code", "anthropic/claude-code/desktop", &[]),
        ("claude-code-otel", "anthropic/claude-code/cli", &[]),
        ("claude-code-events", "anthropic/claude-code/web", &[]),
        (
            "copilot-otel",
            "github/copilot/cli",
            &["--session", "session-fixture-a"],
        ),
        (
            "opencode",
            "anomalyco/opencode/cli",
            &["--source-anchor", "ses_fixture_0001"],
        ),
        (
            "zcode",
            "z-ai/zcode/desktop",
            &["--source-anchor", "sess_fixture_0001"],
        ),
    ] {
        let cli = Cli::new();
        let started = cli.json(&["run", "start", "--task", TASK, "--harness", harness]);
        let log = match adapter {
            "copilot-otel" => fixtures.join("copilot-cli-1.0.125/otel.jsonl"),
            "claude-code-otel" => fixtures.join("claude_code_otel/session.otlp.jsonl"),
            "claude-code-events" => super::session_events::fixture_path(),
            "opencode" => super::support::opencode_store(&cli.root.join("store"), ""),
            "zcode" => super::support::zcode_store(&cli.root.join("store"), ""),
            other => {
                let text = match other {
                    "codex" => {
                        r#"{"type":"thread.started","thread_id":"fixture-thread"}
{"type":"turn.started"}
{"type":"turn.completed","usage":{"input_tokens":16,"output_tokens":3}}"#
                    }
                    "antigravity" => {
                        r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":1000,"cache_read_tokens":500,"output_tokens":200}"#
                    }
                    "claude-code" => {
                        r#"{"type":"assistant","sessionId":"S","uuid":"a","parentUuid":null,"timestamp":"2026-12-08T10:00:02.000Z","version":"2.1.335","message":{"id":"A","model":"claude","stop_reason":"end_turn","content":[],"usage":{"input_tokens":7,"output_tokens":5}}}"#
                    }
                    _ => unreachable!(),
                };
                let path = cli.root.join("fixture.jsonl");
                fs::write(&path, format!("{text}\n")).unwrap();
                path
            }
        };
        let mut args = vec![
            adapter,
            "--file",
            log.to_str().unwrap(),
            "--run",
            started["run_id"].as_str().unwrap(),
        ];
        args.extend_from_slice(options);
        let reviewed = preview(&cli, &args);
        let write = confirm(&args, &reviewed);
        let result = cli.json(&write);
        crate::diagnostics::check_receipt(&["ingest", adapter], &["expect_selection"], &result);
        assert!(
            result["events_written"].as_u64().unwrap() > 0,
            "{adapter}: {result}"
        );
        assert_eq!(cli.json(&write)["events_written"], 0, "{adapter}");
    }
}

#[test]
fn a_preview_does_not_reserve_ownership_across_runs() {
    let cli = Cli::new();
    let first = start(&cli);
    mcode(&cli, 3);
    let run = first["run_id"].as_str().unwrap();
    let file = Path::new(first["jsonl_path"].as_str().unwrap());
    let args = ["mcode", "--file", "messages.jsonl", "--run", run];
    let reviewed = preview(&cli, &args);
    // Another writer claims the same source before this confirmation.
    cli.json(&[
        "ingest",
        "mcode",
        "--file",
        "messages.jsonl",
        "--run",
        "run_01kbg8m2q4r6t8v9x0z2b4d6f8",
    ]);
    let before = fs::read(file).unwrap();
    let out = cli.art(&confirm(&args, &reviewed));
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("record_owned_by_other_run"),
        "{out:?}"
    );
    assert_eq!(fs::read(file).unwrap(), before);
}

#[test]
fn a_cloud_turn_binds_both_readings_even_if_the_delta_is_unchanged() {
    use super::session_events::{OPUS, T0, init, page, reply, result, starting, total};
    use serde_json::json;

    let cli = Cli::new();
    let started = cli.json(&[
        "run",
        "start",
        "--task",
        TASK,
        "--harness",
        "anthropic/claude-code/web",
    ]);
    let file = Path::new(started["jsonl_path"].as_str().unwrap());
    let events = |prefix: u64| {
        page(&[
            starting(0, "r0", json!({OPUS: total([prefix, 0, 0, 0])})),
            init(10_000, "2.1.335"),
            reply(10_500, "m", [2, 10, 3], &[]),
            result(
                12_000,
                "r1",
                [2, 10, 3, 5],
                json!({OPUS: total([prefix + 2, 10, 3, 5])}),
            ),
        ])
    };
    let log = cli.root.join("events.json");
    fs::write(&log, events(100)).unwrap();
    let since = (T0 + 10_000).to_string();
    let args = [
        "claude-code-events",
        "--file",
        "events.json",
        "--run",
        started["run_id"].as_str().unwrap(),
        "--since-ms",
        &since,
    ];
    let initial = preview(&cli, &args);
    assert_eq!(initial["turn_usage_records"], 1);
    fs::write(&log, events(101)).unwrap();
    stale(&cli, &confirm(&args, &initial), file);
    let current = preview(&cli, &args);
    assert_eq!(current["events"], initial["events"]);
    assert_eq!(
        cli.json(&confirm(&args, &current))["events_written"],
        current["events"]
    );
}

#[test]
fn desktop_confirmation_rechecks_the_cumulative_prefix() {
    let cli = Cli::new();
    let started = cli.json(&[
        "run",
        "start",
        "--task",
        TASK,
        "--harness",
        "openai/codex/desktop",
    ]);
    let file = Path::new(started["jsonl_path"].as_str().unwrap());
    let log = cli.root.join("desktop.jsonl");
    let source = r#"{"ordinal":0,"type":"session_meta","payload":{"id":"private"}}
{"ordinal":1,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":100,"output_tokens":10}}}}
{"ordinal":2,"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":130,"output_tokens":14}}}}
"#;
    fs::write(&log, source).unwrap();
    let args = [
        "codex",
        "--file",
        "desktop.jsonl",
        "--run",
        started["run_id"].as_str().unwrap(),
        "--from-ordinal",
        "2",
        "--to-ordinal",
        "2",
    ];
    let first = preview(&cli, &args);
    // Moving both readings preserves the delta. Rechecking only the
    // projected usage would miss the changed cumulative evidence.
    fs::write(&log, source.replace("100", "101").replace("130", "131")).unwrap();
    stale(&cli, &confirm(&args, &first), file);
    fs::write(&log, source.replace("100", "101")).unwrap();
    stale(&cli, &confirm(&args, &first), file);
    let current = preview(&cli, &args);
    let write = confirm(&args, &current);
    assert!(cli.json(&write)["events_written"].as_u64().unwrap() > 0);
    assert_eq!(cli.json(&write)["events_written"], 0);
}
