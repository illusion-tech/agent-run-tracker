//! One set of public synthetic events exercises the real CLI in all modes.
#[path = "report_breakdown.rs"]
mod breakdown;
#[path = "report_cache.rs"]
mod cache;
#[path = "report_compare.rs"]
mod compare;
#[path = "report_fields.rs"]
mod fields;
#[path = "report_links.rs"]
mod links;
#[path = "report_runs.rs"]
mod runs;

use super::{run_art, temp_dir};
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Output,
};

const TASK: &str = "gh:example/widget#42";
const IMPL: &str = "run_01m9t0761tqytddpqpf3y53tbg";
const REVIEW: &str = "run_01m9t077rddcfmcdtb0rk6btyv";
const DIR: &str = "data/v1/repos/demo/runs/2026-12";
const DEMO: &str = "examples/first-report";

fn fixture() -> PathBuf {
    let d = temp_dir("report-views");
    fs::create_dir_all(d.join(DIR)).unwrap();
    fs::copy(
        Path::new(DEMO).join("data/v1/datasets.json"),
        d.join("data/v1/datasets.json"),
    )
    .unwrap();
    d
}

fn sample(id: &str) -> String {
    fs::read_to_string(Path::new(DEMO).join(DIR).join(format!("{id}.jsonl"))).unwrap()
}

/// Give tests of role shares and display limits an observed zero. Leave
/// the published example and frozen v1 link fixtures untouched.
fn implementation_with_origin() -> String {
    let mut rows = String::new();
    for line in sample(IMPL).lines() {
        let mut event: Value = serde_json::from_str(line).unwrap();
        if event["event_type"] == "request_completed" {
            for key in ["request_id", "ingest_event_id"] {
                let id = event[key].as_str().unwrap().strip_suffix(":rec:4").unwrap();
                event[key] = json!(format!("{id}:rec:1"));
            }
            for field in ["usage", "raw_usage"] {
                for count in event[field]
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                    .filter(|n| n.is_number())
                {
                    *count = json!(0);
                }
            }
            for field in ["ended_at_ms", "recorded_at_ms"] {
                event[field] = event["started_at_ms"].clone();
            }
            event["request_latency_ms"] = json!(0);
            rows.push_str(&format!("{event}\n"));
        }
        rows.push_str(&format!("{line}\n"));
    }
    rows
}

fn put(d: &Path, id: &str, text: &str) {
    fs::write(d.join(DIR).join(format!("{id}.jsonl")), text).unwrap();
}

fn cli(d: &Path, args: &[&str]) -> Output {
    let mut opts = vec!["--data-repo", ".", "--repo", "demo"];
    opts.extend_from_slice(args);
    run_art(d, &d.join("config.json"), &opts)
}

fn output(d: &Path, args: &[&str]) -> String {
    let o = cli(d, args);
    assert!(o.status.success() && o.stderr.is_empty(), "{args:?} {o:?}");
    let s = String::from_utf8(o.stdout).unwrap();
    assert!(!s.contains('\x1b'), "redirected {args:?}: {s}");
    s
}

fn views(d: &Path, kind: &str) -> (Value, String, String) {
    let mut args = vec!["report", kind];
    if kind == "task" {
        args.push(TASK);
    }
    let pretty = output(d, &args);
    assert!(pretty.starts_with("ART  /  "), "{args:?} {pretty}");
    args.push("--pretty");
    assert_eq!(pretty, output(d, &args));
    args.pop();
    args.push("--compact");
    let compact = output(d, &args);
    args.pop();
    args.insert(0, "--json");
    let full = output(d, &args);
    assert!(full.starts_with("{\n  \""), "{kind} lost JSON indentation");
    let value: Value = serde_json::from_str(&full).unwrap();
    args.insert(1, "--minify");
    let single = output(d, &args);
    assert_eq!(single.lines().count(), 1, "{kind}");
    assert!(single.ends_with("}\n"), "{kind}");
    assert_eq!(serde_json::from_str::<Value>(&single).unwrap(), value);
    (value, compact, pretty)
}

pub(super) fn sample_repo() -> PathBuf {
    let d = fixture();
    put(&d, IMPL, &sample(IMPL));
    put(&d, REVIEW, &sample(REVIEW));
    d
}

#[test]
fn partial_coverage_keeps_observations_and_actual_request_count_unknown() {
    let d = sample_repo();
    let (j, c, p) = views(&d, "task");
    assert_eq!(j["total_tokens"], Value::Null);
    assert_eq!(j["request_count_known"], false);
    assert_eq!(j["observed_input_tokens"], 0);
    assert!(j.to_string().contains("missing_initial_baseline"));
    assert!(
        c.contains("complete_runs=0/2 uncertain=true")
            && c.contains("total=unknown input=unknown output=unknown")
    );
    assert!(
        c.contains("input_tokens=0 output_tokens=0")
            && c.contains("count=unknown per_request_latency=unknown")
    );
    assert!(c.contains("single_request=0 snapshots=1 turns=0 run_level=0"));
    assert!(c.lines().any(|line| line.contains(REVIEW)
        && line.contains(
            "role=review status=succeeded coverage=partial gap=missing_response_records"
        )));
    assert!(
        p.contains("0 input tokens") && p.contains("0 output tokens") && p.contains("[UNCERTAIN]")
    );
    assert!(p.contains("succeeded / partial") && p.contains("└─ missing_response_records"));
    for text in [&c, &p] {
        assert_eq!(text.matches(REVIEW).count(), 1);
        assert!(!text.contains("--json"));
    }
    let (j, c, p) = views(&d, "summary");
    assert_eq!(j["total_requests"], 1);
    assert!(c.contains("model_records=1 (may include snapshots)"));
    assert!(p.contains("may include snapshots"));
    let (j, c, p) = views(&d, "doctor");
    assert_eq!(j["lower_bound_runs"], json!([]));
    let gap = j["completeness_gaps"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["run_id"] == IMPL)
        .unwrap();
    assert_eq!(
        gap["gap_reason"],
        "codex_compaction_unverified,missing_initial_baseline"
    );
    assert!(j["unresolved_commits"][0]["unresolved_reason"].is_null());
    assert!(c.contains("reason=unknown") && p.contains("reason unknown"));
    assert!(c.contains("missing_rework=0 unregistered=0"));
}

#[test]
fn empty_zero_and_shared_are_different_even_without_individual_requests() {
    let d = fixture();
    let (j, c, p) = views(&d, "task");
    assert!(j["total_tokens"].is_null() && c.contains("total=unknown"));
    assert!(c.contains("runs=0") && p.contains("no runs"));
    assert!(!p.contains('%'));
    let mut lines = Vec::new();
    for line in sample(IMPL).lines() {
        let mut event: Value = serde_json::from_str(line).unwrap();
        if event["event_type"] == "request_completed" {
            for k in ["usage", "raw_usage"] {
                for value in event[k]
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                    .filter(|v| !v.is_null())
                {
                    *value = json!(0);
                }
            }
        }
        lines.push(event.to_string());
        if event["event_type"] == "task_linked" {
            lines.push(line.replace("widget#42", "widget#43"));
        }
    }
    put(&d, IMPL, &(lines.join("\n") + "\n"));
    let (j, c, p) = views(&d, "task");
    assert_eq!(j["shared_runs"], 1);
    assert!(j["total_tokens"].is_null());
    assert_eq!(j["observed_input_tokens"], 0);
    assert!(c.contains("input_tokens=0 output_tokens=0") && c.contains("count=unknown"));
    assert!(c.contains("per_task=whole global=once") && c.contains("shared=true"));
    assert!(p.contains("0 input tokens") && p.contains("whole per task, once globally"));
    let (j, c, _) = views(&d, "summary");
    assert_eq!(j["total_tasks"], 2);
    assert!(c.contains("tasks=2 unique_runs=1"));
}

#[test]
fn folded_run_keeps_its_unique_gap_in_both_text_reports() {
    let d = fixture();
    let review = sample(REVIEW);
    put(&d, REVIEW, &review);
    for (i, status) in ["failed", "cancelled", "aborted"].iter().enumerate() {
        let id = format!("run_01m9t077rddcfmcdtb0r{i:06}");
        let text = review
            .replace(REVIEW, &id)
            .replace("succeeded", status)
            .replace("missing_response_records", "missing_request_latency");
        put(&d, &id, &text);
    }
    let validation: Value = serde_json::from_str(&output(&d, &["--json", "validate"])).unwrap();
    assert_eq!(validation["ok"], true);
    assert_eq!(validation["files_checked"], 4);
    assert_eq!(validation["events_checked"], 12);

    let (j, c, p) = views(&d, "task");
    let warning = format!("run `{REVIEW}`: missing_response_records");
    let warnings = j["coverage_warnings"].as_array().unwrap();
    assert_eq!(warnings.len(), 4);
    assert!(warnings.iter().any(|w| w == &warning));
    for text in [&c, &p] {
        assert_eq!(text.matches(&warning).count(), 1, "{text}");
        assert_eq!(text.matches("missing_request_latency").count(), 3);
        assert_eq!(text.matches("--json").count(), 1);
    }
    assert!(c.contains("shown=3/4") && c.contains("shown=4/4"));
    assert!(p.contains("3/4 shown") && p.contains("warnings 4/4 shown"));
    assert!(!c.contains("status=succeeded") && !p.contains("succeeded / partial"));
}

/// A Run that started more than a day ago and never ended is a doctor item.
#[test]
fn a_run_without_an_end_is_a_doctor_item() {
    let d = fixture();
    put(&d, IMPL, &implementation_with_origin());
    let open: String = sample(REVIEW)
        .lines()
        .filter(|line| !line.contains(r#""event_type":"run_ended""#))
        .map(|line| format!("{line}\n"))
        .collect();
    put(&d, REVIEW, &open);
    let (j, c, p) = views(&d, "doctor");
    assert_eq!(j["open_runs"][0]["run_id"], json!(REVIEW));
    // Until it ends, a Run keeps the completeness its start declared, so it
    // is no coverage gap as well.
    assert_eq!(j["completeness_gaps"], json!([]));
    assert!(c.contains("open=1"), "{c}");
    assert!(c.contains(&format!("id={REVIEW} tasks=")), "{c}");
    assert!(p.contains(REVIEW), "{p}");
}

#[test]
fn rare_failure_survives_limits_and_both_hints_recover_every_row() {
    let d = fixture();
    put(&d, IMPL, &implementation_with_origin());
    let review = sample(REVIEW);
    for i in 0..99 {
        let id = format!("run_01m9t077rddcfmcdtb0r{i:06}");
        let mut text = review.replace(REVIEW, &id);
        if i == 98 {
            text = text
                .replace("succeeded", "failed")
                .replace("missing_response_records", "missing_request_latency");
        }
        put(&d, &id, &text);
        if i == 1 || i == 2 {
            let (_, c, p) = views(&d, "task");
            assert_eq!(c.contains("replace --compact with --json"), i == 2);
            assert_eq!(p.contains("add --json after art"), i == 2);
            let (_, c, p) = views(&d, "doctor");
            assert_eq!(c.contains("replace --compact with --json"), i == 2);
            assert_eq!(p.contains("add --json after art"), i == 2);
        }
    }
    let (j, c, p) = views(&d, "task");
    assert_eq!(j["runs"].as_array().unwrap().len(), 100);
    assert_eq!(j["coverage_warnings"].as_array().unwrap().len(), 100);
    assert_eq!(c.lines().filter(|line| line.starts_with("Run ")).count(), 3);
    assert_eq!(c.matches("shown=3/100").count(), 2, "{c}");
    assert!(p.contains("3/100 shown") && p.contains("warnings 3/100 shown"));
    let rare = "run_01m9t077rddcfmcdtb0r000098";
    for text in [&c, &p] {
        assert!(text.find(rare).unwrap() < text.find(IMPL).unwrap());
        assert!(
            text.contains("missing_request_latency") && text.contains("missing_response_records")
        );
        assert_eq!(text.matches("--json").count(), 1);
    }
    let (j, c, p) = views(&d, "doctor");
    assert_eq!(j["completeness_gaps"].as_array().unwrap().len(), 99);
    assert!(c.contains("items=100 coverage=99 lower_bound=1 open=0 unresolved=1"));
    for text in [&c, &p] {
        assert!(text.contains(rare) && text.contains(IMPL));
        assert!(text.contains("2/99") && text.contains("--json"), "{text}");
        assert!(!text.contains("failed"));
    }
    assert_eq!(
        output(&d, &["report", "doctor", "--json"]),
        output(&d, &["--json", "report", "doctor"])
    );
}

#[test]
fn minified_reports_keep_string_contents_and_accept_both_flag_positions() {
    let d = fixture();
    put(&d, IMPL, &sample(IMPL));
    let reason = "two  spaces, \"quoted\" \\ path\nnext line";
    let review = sample(REVIEW).replace(
        r#""missing_response_records""#,
        &serde_json::to_string(reason).unwrap(),
    );
    put(&d, REVIEW, &review);
    let single = output(&d, &["--json", "--minify", "report", "task", TASK]);
    assert_eq!(single.lines().count(), 1);
    assert!(single.contains(&format!("\"task_id\":\"{TASK}\"")));
    let value: Value = serde_json::from_str(&single).unwrap();
    let row = value["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["run_id"] == REVIEW)
        .unwrap();
    assert_eq!(row["gap_reason"], reason);
    for args in [
        ["report", "task", TASK, "--minify", "--json"],
        ["report", "--minify", "task", TASK, "--json"],
        ["--minify", "report", "task", TASK, "--json"],
        ["--json", "report", "task", TASK, "--minify"],
    ] {
        assert_eq!(single, output(&d, &args), "{args:?}");
    }
    for args in [
        &["--minify", "report", "summary"][..],
        &["report", "doctor", "--minify"],
        &["report", "--minify", "task", TASK, "--pretty"],
        &["report", "--pretty", "task", TASK, "--minify"],
    ] {
        let out = cli(&d, args);
        assert_eq!(out.status.code(), Some(2), "{args:?} {out:?}");
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
    }
    assert!(!output(&d, &["run", "list", "--help"]).contains("--minify"));
    assert!(output(&d, &["report", "task", "--help"]).contains("--minify"));
}

#[test]
fn compact_is_explicit_and_conflicts_with_pretty_at_every_report_level() {
    let d = fixture();
    let compact = output(&d, &["report", "--compact", "summary"]);
    assert_eq!(compact, output(&d, &["report", "summary", "--compact"]));
    assert_ne!(compact, output(&d, &["report", "summary"]));
    assert!(output(&d, &["report", "--help"]).contains("--compact"));
    assert!(!output(&d, &["run", "list", "--help"]).contains("--compact"));
    for args in [
        &["report", "--compact", "summary", "--pretty"][..],
        &["report", "--pretty", "doctor", "--compact"],
        &["report", "task", TASK, "--compact", "--pretty"],
        &["report", "summary", "--compact", "--minify"],
        &["run", "list", "--compact"],
    ] {
        let out = cli(&d, args);
        assert_eq!(out.status.code(), Some(2), "{args:?} {out:?}");
        assert!(out.stdout.is_empty() && !out.stderr.is_empty());
    }
}

#[test]
fn sync_links_private_help_only_matches_the_intended_command() {
    let d = fixture();
    for args in [
        &["sync", "links"][..],
        &["sync", "--repo", "pr", "links"],
        &["--data-repo", "report", "sync", "links"],
        &["sync", "--repo", "links"],
        &["--repo", "sync", "links"],
    ] {
        let out = run_art(
            &d,
            &d.join("config.json"),
            &[args, &["--private-sentinel"]].concat(),
        );
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert_eq!(
            String::from_utf8(out.stderr).unwrap().trim(),
            "invalid_arguments: art sync links --help",
            "{args:?}"
        );
    }
    for args in [
        &["sync", "pr", "--repo", "links"][..],
        &["sync", "--data-repo", "links", "pr"],
    ] {
        let out = run_art(
            &d,
            &d.join("config.json"),
            &[args, &["--bad-flag"]].concat(),
        );
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        let diag = String::from_utf8(out.stderr).unwrap();
        assert!(
            diag.contains("sync pr") && !diag.contains("sync links"),
            "{diag}"
        );
    }
}

#[test]
fn private_help_uses_the_report_action_instead_of_an_option_value() {
    let d = fixture();
    for (args, action) in [
        (&["--repo", "compare", "report", "runs"][..], "runs"),
        (&["--repo", "sync", "report", "links", TASK], "links"),
        (&["--data-repo", "sync", "report", "links", TASK], "links"),
        (
            &["report", "--data-repo", "compare", "breakdown"],
            "breakdown",
        ),
        (
            &[
                "--repo",
                "report",
                "--data-repo",
                "compare",
                "report",
                "runs",
            ],
            "runs",
        ),
        (&["report", "runs", "--db", "breakdown"], "runs"),
        // Even if an incomplete global option consumed the action, preserve redaction.
        (&["report", "--repo", "runs"], "runs"),
        (&["--data-repo", "report", "compare"], "compare"),
        (
            &["--repo=breakdown", "report", "compare", "--cohort", "runs"],
            "compare",
        ),
    ] {
        let out = run_art(
            &d,
            &d.join("config.json"),
            &[args, &["--private-sentinel"]].concat(),
        );
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
        assert_eq!(
            String::from_utf8(out.stderr).unwrap().trim(),
            format!("invalid_arguments: Check art report {action} --help")
        );
        let out = run_art(
            &d,
            &d.join("config.json"),
            &[args, &["--json", "--private-sentinel"]].concat(),
        );
        assert!(out.stdout.is_empty());
        assert_eq!(out.status.code(), Some(2));
        // A global option can consume the command name. Keep the
        // parser's classification without returning any supplied value.
        let code = if args == ["--data-repo", "report", "compare"] {
            "invalid_subcommand"
        } else {
            "unknown_argument"
        };
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap(),
            json!({
                "ok":false,"kind":"validation","error":"invalid_arguments",
                "diagnostic_version":1,"phase":"parse","code":code,
                "retry":"never","outcome":"failed","steps":{}
            })
        );
    }
}

#[test]
fn report_format_flags_are_scoped_and_errors_stay_on_stderr() {
    let d = fixture();
    for args in [
        &["--json", "report", "summary", "--pretty"][..],
        &["report", "--pretty", "doctor", "--json"],
        &["report", "task", TASK, "--pretty", "--json"],
        &["--json", "run", "list", "--pretty"],
        &["--json", "run", "list", "--compact"],
        &["--json", "report", "summary", "--compact"],
        &["report", "--compact", "task", TASK, "--json"],
        &["report", "doctor", "--compact", "--json"],
        &["--json", "--minify", "report", "--compact", "summary"],
        &["--json", "--minify", "report", "summary", "--pretty"],
        &["report", "--pretty", "doctor", "--minify", "--json"],
        &["--json", "report", "task", "invalid", "--minify"],
        &["--json", "--minify", "new-id"],
        &["--json", "run", "list", "--minify"],
        &["--json", "--minify", "init", "--data-repo", "."],
        &["--json", "report", "task", "invalid"],
    ] {
        let out = cli(&d, args);
        assert_eq!(out.status.code(), Some(2), "{args:?} {out:?}");
        assert!(out.stdout.is_empty());
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["kind"],
            "validation"
        );
    }
    assert_eq!(
        output(&d, &["report", "--pretty", "summary"]),
        output(&d, &["--quiet", "report", "summary", "--pretty"])
    );
    assert!(!d.join("config.json").exists());
    let out = cli(
        &d,
        &[
            "--json",
            "--minify",
            "ingest",
            "locate",
            "--source",
            "codex",
            "--harness",
            "openai/codex/desktop",
            "--source-anchor",
            "synthetic-anchor",
            "--sessions-root",
            ".",
        ],
    );
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    let error: Value = serde_json::from_slice(&out.stderr).unwrap();
    assert_eq!(error["status"], "invalid_arguments");
    assert!(!error.to_string().contains("synthetic-anchor"));
    for args in [
        &["--json", "report", "doctor", "--db", "."][..],
        &["--json", "--minify", "report", "doctor", "--db", "."],
    ] {
        let out = cli(&d, args);
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stderr).unwrap()["kind"],
            "runtime"
        );
    }
}
