//! Compare the real CLI with its unprojected task report on frozen inputs.
use super::{
    IMPL, REVIEW, TASK, cli, compare, fixture, implementation_with_origin, output, put, sample,
    sample_repo,
};
use crate::support::{linked, message, started};
use serde_json::{Value, json};
use std::{fs, path::Path};

const SUMMARY: &str =
    "total_runs,complete_runs,total_tokens,metric_coverage.total_tokens,uncertain_coverage";

fn task(d: &Path, flags: &[&str]) -> String {
    output(
        d,
        &[&["--json", "report", "task", TASK][..], flags].concat(),
    )
}

fn read(d: &Path, flags: &[&str]) -> Value {
    serde_json::from_str(&task(d, flags)).unwrap()
}

fn summary(full: &Value) -> Value {
    json!({
        "total_runs": full["total_runs"],
        "complete_runs": full["complete_runs"],
        "total_tokens": full["total_tokens"],
        "metric_coverage": {"total_tokens": full["metric_coverage"]["total_tokens"]},
        "uncertain_coverage": full["uncertain_coverage"],
    })
}

#[test]
fn summary_bytes_and_bounds_on_two_and_one_hundred_runs() {
    let large = fixture();
    put(&large, IMPL, &implementation_with_origin());
    let review = sample(REVIEW);
    for i in 0..99 {
        let id = format!("run_01m9t077rddcfmcdtb0r{i:06}");
        put(&large, &id, &review.replace(REVIEW, &id));
    }
    for (dir, runs, warnings, lower) in [(sample_repo(), 2, 3, 0), (large, 100, 100, 1500)] {
        let check: Value = serde_json::from_str(&output(&dir, &["--json", "validate"])).unwrap();
        assert_eq!(check["ok"], true);
        let raw = task(&dir, &[]);
        let full: Value = serde_json::from_str(&raw).unwrap();
        let minified = task(&dir, &["--minify"]);
        let compact = output(&dir, &["report", "task", TASK, "--compact"]);
        let selected = task(&dir, &["--fields", SUMMARY]);
        let short = task(&dir, &["--fields", SUMMARY, "--minify"]);
        println!(
            "{runs} Runs: JSON {}, minified {}, Compact {}, fields {}, minified fields {} bytes",
            raw.len(),
            minified.len(),
            compact.len(),
            selected.len(),
            short.len()
        );
        assert!(short.ends_with("}\n") && short.lines().count() == 1);
        assert!(selected.starts_with("{\n  \"") && short.len() < compact.len());
        let expected = summary(&full);
        for s in [short, selected] {
            assert_eq!(serde_json::from_str::<Value>(&s).unwrap(), expected);
        }
        assert_eq!(full["total_runs"], runs);
        assert_eq!(
            full["coverage_warnings"].as_array().unwrap().len(),
            warnings
        );
        assert_eq!(full["complete_runs"], 0);
        assert_eq!(full["uncertain_coverage"], true);
        assert!(full["total_tokens"].is_null());
        let metric = &full["metric_coverage"]["total_tokens"];
        assert_eq!(metric["state"], "lower_bound");
        assert_eq!(metric["value"], lower);
        assert!(!metric["reasons"].as_object().unwrap().is_empty());

        for field in ["runs", "coverage_warnings"] {
            let fields = format!("{SUMMARY},{field}");
            let rows = full[field].as_array().unwrap();
            let mut collected = Vec::new();
            let limit = if runs == 2 { 1 } else { 31 };
            let mut offset = 0;
            loop {
                let mut result = read(
                    &dir,
                    &[
                        "--fields",
                        &fields,
                        "--limit",
                        &limit.to_string(),
                        "--offset",
                        &offset.to_string(),
                    ],
                );
                let page = result.as_object_mut().unwrap().remove("page").unwrap();
                let batch = result.as_object_mut().unwrap().remove(field).unwrap();
                assert_eq!(result, expected, "changed totals at {offset}");
                let end = (offset + limit).min(rows.len());
                assert_eq!(
                    page,
                    json!({
                        "field":field, "total":rows.len(), "offset":offset, "returned":end-offset,
                        "next_offset": (end < rows.len()).then_some(end)
                    })
                );
                collected.extend_from_slice(batch.as_array().unwrap());
                let Some(next) = page["next_offset"].as_u64() else {
                    break;
                };
                offset = usize::try_from(next).unwrap();
            }
            assert_eq!(&collected, rows, "{field}");
        }
    }
}

#[test]
fn whole_fields_preserve_null_zero_missing_values_and_precision() {
    let d = sample_repo();
    let fields = "task_id,total_runs,shared_runs,complete_runs,failed_or_cancelled_runs,no_commit_runs,input_tokens,observed_input_tokens,output_tokens,observed_output_tokens,total_tokens,estimated_cost_usd,observed_estimated_cost_usd,request_coverage,uncertain_coverage,metric_coverage,runs,coverage_warnings";
    let full = read(&d, &[]);
    let result = read(&d, &["--fields", fields]);
    assert_eq!(result.as_object().unwrap().len(), fields.split(',').count());
    for name in fields.split(',') {
        assert_eq!(result.get(name).unwrap(), &full[name], "{name}");
    }
    assert!(result.get("member_work").is_none());
    assert_eq!(result["observed_input_tokens"], 0);
    assert_eq!(
        result["metric_coverage"]["provider_model"]["state"],
        "not_applicable"
    );
    assert_eq!(result["metric_coverage"]["requests"]["state"], "unknown");
    assert!(result["metric_coverage"]["requests"].get("value").is_none());

    let d = fixture();
    for tokens in [0, 9_007_199_254_740_995_u64] {
        compare::emit(&d, 1, &[42, 43], tokens, "succeeded");
        let result = read(
            &d,
            &[
                "--fields",
                "total_tokens,metric_coverage.total_tokens,shared_runs",
            ],
        );
        let full = read(&d, &[]);
        assert_eq!(result["total_tokens"], tokens);
        assert_eq!(result["shared_runs"], 1);
        assert_eq!(result["metric_coverage"]["total_tokens"]["state"], "exact");
        assert_eq!(
            result["metric_coverage"]["total_tokens"],
            full["metric_coverage"]["total_tokens"]
        );
    }
}

#[test]
fn member_pages_follow_the_union_while_run_totals_stay_primary() {
    let d = sample_repo();
    let mut start = json!(started(REVIEW));
    start["harness_id"] = json!("anthropic/claude-code/cli");
    let link = json!(linked(REVIEW, "gh:example/widget#43"));
    let mut request = json!(message("extra", 0, 4, 3).request(REVIEW));
    request["raw_model_id"] = json!("claude-opus-5-5");
    put(&d, REVIEW, &format!("{start}\n{link}\n{request}\n"));
    let scope = [
        "--members",
        "--include-task",
        "gh:example/widget#43",
        "--include-task",
        TASK,
    ];
    let full = read(&d, &scope);
    assert_eq!(full["total_runs"], 1);
    let work = &full["member_work"];
    assert_eq!(work["tasks"].as_array().unwrap().len(), 2);
    let rows = work["members"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (i, row) in rows.iter().enumerate() {
        let query = [
            "--fields",
            "total_runs,member_work.tasks,member_work.total_tokens,member_work.gaps,member_work.members",
            "--limit",
            "1",
            "--offset",
            &i.to_string(),
        ];
        let page = read(&d, &[&scope[..], &query].concat());
        assert_eq!(
            page,
            json!({
                "total_runs":1,
                "member_work":{"tasks":work["tasks"], "total_tokens":work["total_tokens"],
                    "gaps":work["gaps"], "members":[row]},
                "page":{"field":"member_work.members","offset":i,"total":2,"returned":1,
                    "next_offset":(i == 0).then_some(1)}
            })
        );
    }
}

#[test]
fn fractional_cost_keeps_the_digits_of_the_full_report() {
    let d = fixture();
    let mut start = json!(started(IMPL));
    start["harness_id"] = json!("anthropic/claude-code/cli");
    let link = json!(linked(IMPL, TASK));
    let mut request = json!(message("priced", 0, 4, 3).request(IMPL));
    request["raw_model_id"] = json!("claude-opus-5-5");
    put(&d, IMPL, &format!("{start}\n{link}\n{request}\n"));

    // Read the printed digits before a JSON reader can round them.
    fn amount(s: &str) -> &str {
        let fields: std::collections::BTreeMap<String, &serde_json::value::RawValue> =
            serde_json::from_str(s).unwrap();
        fields["observed_estimated_cost_usd"].get()
    }
    let full = task(&d, &[]);
    let selected = task(&d, &["--fields", "observed_estimated_cost_usd", "--minify"]);
    let cost = amount(&full).parse::<f64>().unwrap();
    assert!(cost > 0.0 && cost < 1.0);
    assert_eq!(amount(&selected), amount(&full));
}

#[test]
fn empty_and_past_end_pages_are_terminal_and_never_expand_the_query() {
    let d = fixture();
    let empty = read(
        &d,
        &[
            "--members",
            "--fields",
            "member_work.members",
            "--limit",
            "1",
        ],
    );
    assert!(empty.get("member_work").is_none());
    assert_eq!(
        empty["page"],
        json!({"field":"member_work.members","offset":0,"total":0,"returned":0,"next_offset":null})
    );
    put(&d, IMPL, &sample(IMPL));
    let max = usize::MAX.to_string();
    let past = read(&d, &["--fields", "runs", "--limit", &max, "--offset", &max]);
    crate::diagnostics::check_receipt(&["report", "task"], &["fields", "limit", "offset"], &past);
    assert_eq!(
        past,
        json!({"runs":[],"page":{"field":"runs","offset":usize::MAX,"total":1,"returned":0,"next_offset":null}})
    );
}

#[test]
fn selection_errors_are_stable_before_config_or_cache_access() {
    let d = fixture();
    fs::write(d.join("config.json"), "private-sentinel").unwrap();
    for tail in [
        &["--fields", "total_tokens,private-sentinel"][..],
        &["--fields=total_runs,"],
        &["--fields", "total_runs,total_runs"],
        &["--fields", "metric_coverage,metric_coverage.total_tokens"],
        &["--fields", "member_work.members"],
        &["--fields", "runs", "--fields", "runs"],
        &["--fields", "runs", "--compact"],
        &["--fields", "runs", "--pretty"],
        &["--fields", "runs", "--json"],
        &["--fields", "runs", "--offset", "2"],
        &["--fields", "runs", "--limit", "0"],
        &["--fields", "runs", "--limit", "2", "--offset", "-1"],
        &["--fields", "runs,coverage_warnings", "--limit", "1"],
        &["--fields", "total_tokens", "--limit", "1"],
        &["--limit", "1"],
        &["--offset", "0"],
    ] {
        let args = [
            &["--json", "report", "task", TASK, "--db", "never.db"][..],
            tail,
        ]
        .concat();
        let out = cli(&d, &args);
        assert_eq!(out.status.code(), Some(2), "{args:?} {out:?}");
        assert!(out.stdout.is_empty());
        let diag = serde_json::from_slice::<Value>(&out.stderr).unwrap();
        assert!(
            matches!(
                diag["code"].as_str(),
                Some(
                    "invalid_value" | "argument_conflict" | "missing_argument" | "unknown_argument"
                )
            ),
            "{args:?} {diag}"
        );
        assert_eq!(
            diag,
            json!({
                "diagnostic_version":1, "ok":false, "kind":"validation", "phase":"parse",
                "error":"invalid_arguments", "code":diag["code"], "retry":"never",
                "outcome":"failed", "steps":{}
            }),
            "{args:?}"
        );
    }
    let out = cli(&d, &["report", "task", TASK, "--fields", "total_runs"]);
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
    assert!(!d.join("never.db").exists());
}
