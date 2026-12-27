//! Work-item views share their Task denominator across all formats.
use super::{IMPL, REVIEW, TASK, cli, fixture, output, put, runs::rejected, sample};
use serde_json::{Value, json};
use std::{fs, path::Path};

pub(super) fn read(d: &Path, task: &str, flags: &[&str]) -> Value {
    let mut args = vec!["--json", "--minify", "report", "breakdown", task];
    args.extend_from_slice(flags);
    let raw = output(d, &args);
    assert_eq!(raw.lines().count(), 1);
    serde_json::from_str(&raw).unwrap()
}

fn interval(d: &Path, id: &str, offset: u64, length: u64, wall: Option<u64>) {
    let start = 1_797_242_722_362 + offset;
    let mut data = String::new();
    for line in sample(REVIEW).replace(REVIEW, id).lines() {
        let mut e: Value = serde_json::from_str(line).unwrap();
        match e["event_type"].as_str().unwrap() {
            "run_started" => {
                e["started_at_ms"] = json!(start);
                e["recorded_at_ms"] = json!(start);
            }
            "run_ended" => {
                let Some(wall) = wall else { continue };
                e["ended_at_ms"] = json!(start + length);
                e["recorded_at_ms"] = json!(start + length);
                e["run_wall_time_ms"] = json!(wall);
            }
            _ => {}
        }
        data.push_str(&format!("{e}\n"));
    }
    put(d, id, &data);
}

#[test]
fn timeline_requires_comparable_clocks_and_counts_parallel_time_once() {
    let d = fixture();
    put(&d, IMPL, &sample(IMPL));
    let single = read(&d, TASK, &[]);
    assert_eq!(single["timing"]["clock"], "single_run");
    assert_eq!(single["timing"]["union_ms"], 1719);
    for (offset, union, span, parallel, gap) in [
        (1719, 2637, 2637, 0, 0),
        (0, 1719, 1719, 918, 0),
        (1200, 2118, 2118, 519, 0),
        (2000, 2637, 2918, 0, 281),
    ] {
        interval(&d, REVIEW, offset, 918, Some(918));
        let raw = read(&d, TASK, &[]);
        assert_eq!(raw["timing"]["reported_wall_ms"], 2637);
        assert_eq!(raw["timing"]["unavailable_reason"], "clock_unverified");
        assert!(raw["timing"]["union_ms"].is_null());
        let time = &read(&d, TASK, &["--same-clock"])["timing"];
        assert_eq!(
            time,
            &json!({
                "reported_wall_ms":2637,"wall_records":2,"clock":"caller_confirmed",
                "unavailable_reason":null,"union_ms":union,"span_ms":span,
                "parallel_ms":parallel,"overlap_extra_ms":parallel,"gap_ms":gap
            })
        );
    }
    interval(&d, REVIEW, 0, 918, Some(918));
    interval(&d, &crate::support::run(25), 0, 918, Some(918));
    let all = read(&d, TASK, &["--same-clock"]);
    assert_eq!(all["timing"]["reported_wall_ms"], 3555);
    assert_eq!(all["timing"]["parallel_ms"], 918);
    assert_eq!(all["timing"]["overlap_extra_ms"], 1836);
    let s = output(
        &d,
        &["report", "breakdown", TASK, "--same-clock", "--compact"],
    );
    assert!(s.contains("parallel_ms=918 overlap_extra_ms=1836"), "{s}");
}

#[test]
fn zero_duration_incomplete_intervals_and_conflicting_wall_are_distinct() {
    let d = fixture();
    interval(&d, REVIEW, 0, 0, Some(0));
    let zero = read(&d, TASK, &[]);
    assert_eq!(zero["timing"]["union_ms"], 0);
    assert!(zero["tokens"].is_null() && zero["observed_tokens"].is_null());
    put(&d, IMPL, &sample(IMPL));
    interval(&d, REVIEW, 0, 918, None);
    let partial = read(&d, TASK, &["--same-clock"]);
    assert_eq!(partial["timing"]["wall_records"], 1);
    assert_eq!(partial["timing"]["reported_wall_ms"], 1719);
    assert_eq!(partial["timing"]["unavailable_reason"], "missing_interval");
    assert!(partial["timing"]["span_ms"].is_null());
    interval(&d, REVIEW, 0, 918, Some(314));
    for flags in [&[][..], &["--same-clock"][..]] {
        let t = &read(&d, TASK, flags)["timing"];
        assert_eq!(t["reported_wall_ms"], 2033);
        assert_eq!(t["unavailable_reason"], "wall_mismatch");
        assert_eq!(
            t["conflicts"],
            json!([{"run_id":REVIEW,"reported_ms":314,"interval_ms":918}])
        );
        for k in [
            "union_ms",
            "span_ms",
            "parallel_ms",
            "overlap_extra_ms",
            "gap_ms",
        ] {
            assert!(t[k].is_null());
        }
    }
    for flag in ["--pretty", "--compact"] {
        let s = output(&d, &["report", "breakdown", TASK, flag]);
        for part in ["wall_mismatch", REVIEW, "314", "918"] {
            assert!(s.contains(part), "{s}");
        }
    }
}

#[test]
fn default_role_all_views_and_projected_partial_evidence() {
    let d = fixture();
    put(&d, IMPL, &super::implementation_with_origin());
    put(&d, REVIEW, &sample(REVIEW));
    let args = ["report", "breakdown", TASK];
    let pretty = output(&d, &args);
    let view = |flags: &[&str]| output(&d, &[&args[..], flags].concat());
    assert_eq!(pretty, view(&["--by", "role", "--pretty"]));
    assert!(pretty.contains("≥1,500") && !pretty.contains('%'));
    let c = view(&["--compact"]);
    assert!(
        c.contains("observed_tokens=1500")
            && c.contains("role=implementation runs=1 tokens=unknown observed_tokens=1500")
    );
    for s in [pretty, c] {
        assert!(s.contains("missing_response_records") && s.contains("clock_unverified"));
        assert!(
            s.contains("no repair or retry links in Run details")
                || s.contains("rework_retry_evidence=no_links_in_run_details")
        );
        assert!(!s.contains(IMPL) && !s.contains(REVIEW));
    }
    let role = read(&d, TASK, &[]);
    assert_eq!(
        role,
        serde_json::from_str::<Value>(&view(&["--json"])).unwrap()
    );
    assert_eq!(role["by"].as_object().unwrap().len(), 1);
    assert_eq!(role["observed_tokens"], 1500);
    assert!(role["tokens"].is_null());
    assert_eq!(role["by"]["role"]["observed_attributed_tokens"], 1500);
    let all = read(&d, TASK, &["--by", "all"]);
    assert_eq!(all["by"].as_object().unwrap().len(), 4);
    assert_eq!(all["by"]["model"]["observed_unattributed_tokens"], 1500);
    for key in ["harness", "role", "status", "model"] {
        let selected = read(&d, TASK, &["--by", key]);
        assert_eq!(selected["by"].as_object().unwrap().len(), 1);
        assert_eq!(selected["by"][key], all["by"][key]);
    }
}

#[test]
fn pr_only_failure_and_review_do_not_price_repairs_or_retries() {
    let d = fixture();
    let query = ["--db", "dedicated.db", "--by", "status"];
    let empty = read(&d, TASK, &query);
    assert!(empty["pr_rework"]["observed_rounds"].is_null());
    assert_eq!(empty["pr_rework"]["zero_round_prs"], 0);
    let dir = d.join("data/v1/repos/demo/prs/0000-0999");
    fs::create_dir_all(&dir).unwrap();
    for (n, rounds) in [(1, Some(0)), (2, None), (3, Some(2))] {
        let pr = json!({"schema_version":1,"repo":"demo","pr_number":n,"task_id":TASK,
            "merged":true,"review_rework_rounds":rounds,"first_review_passed":null,"commit_mappings":[]});
        fs::write(dir.join(format!("pr-{n}.json")), pr.to_string()).unwrap();
    }
    let only = read(&d, TASK, &query);
    assert_eq!(only["runs"], 0);
    assert_eq!(only["by"]["status"]["groups"], json!([]));
    assert_eq!(only["timing"]["unavailable_reason"], "no_runs");
    assert_eq!(
        only["pr_rework"],
        json!({"zero_round_prs":1,"unknown_prs":1,"reworked_prs":1,
        "observed_rounds":2,"rework_tokens":null,"rework_wall_ms":null})
    );
    for outcome in ["failed", "cancelled", "aborted"] {
        let lines: Vec<_> = super::implementation_with_origin()
            .lines()
            .map(|s| {
                if s.contains("run_ended") {
                    s.replace("succeeded", outcome)
                } else {
                    s.to_owned()
                }
            })
            .collect();
        put(&d, IMPL, &format!("{}\n", lines.join("\n")));
        put(&d, REVIEW, &sample(REVIEW));
        let b = read(&d, TASK, &query);
        assert_eq!(b["failed_or_cancelled_runs"], 1);
        assert_eq!(b["no_commit_runs"], 1);
        assert_eq!(b["by"]["status"]["groups"][0]["key"], outcome);
        assert_eq!(b["by"]["status"]["groups"][0]["observed_tokens"], 1500);
        assert_eq!(b["pr_rework"], only["pr_rework"]);
        assert!(b["retry_tokens"].is_null() && b["retry_wall_ms"].is_null());
        assert_eq!(b["rework_retry_evidence"], "no_links_in_run_details");
    }
}

#[test]
fn validate_before_config_hide_private_failures_and_reject_ambiguous_options() {
    let d = fixture();
    let config = d.join("config.json");
    fs::write(&config, "private-sentinel").unwrap();
    let q = ["report", "breakdown", TASK];
    for flags in [
        vec!["--by", "private-sentinel"],
        vec!["--by", "role", "--by", "all"],
        vec!["--same-clock", "--same-clock"],
        vec!["--db="],
        vec!["--run", IMPL],
        vec!["--compact", "--pretty"],
    ] {
        rejected(&d, &[&q[..], &flags].concat(), 2);
    }
    rejected(&d, &["report", "breakdown", "private-sentinel"], 2);
    for a in [
        vec!["--json", "report", "breakdown", TASK, "--json"],
        vec!["report", "--compact", "breakdown", TASK, "--compact"],
        vec!["report", "breakdown", TASK, "--minify"],
        vec!["report", "breakdown", TASK, "--repo", "private-sentinel"],
        vec!["--json", "report", "breakdown", TASK, "--pretty"],
    ] {
        let o = cli(&d, &a);
        assert_eq!(o.status.code(), Some(2), "{a:?}");
        assert!(
            o.stdout.is_empty()
                && !String::from_utf8(o.stderr)
                    .unwrap()
                    .contains("private-sentinel")
        );
    }
    rejected(&d, &q, 1);
    fs::remove_file(config).unwrap();
    put(&d, IMPL, "{private-sentinel}\n");
    rejected(&d, &q, 1);
}

#[test]
fn zero_tokens_never_form_a_percentage_denominator() {
    let d = fixture();
    let mut rows = String::new();
    for s in sample(IMPL).lines() {
        let mut row: Value = serde_json::from_str(s).unwrap();
        if row["event_type"] == "request_completed" {
            for name in ["usage", "raw_usage"] {
                for n in row[name].as_object_mut().unwrap().values_mut() {
                    if n.is_number() {
                        *n = json!(0);
                    }
                }
            }
        }
        rows.push_str(&format!("{row}\n"));
    }
    put(&d, IMPL, &rows);
    let report = read(&d, TASK, &["--by", "all"]);
    assert!(report["tokens"].is_null());
    assert_eq!(report["observed_tokens"], 0);
    assert_eq!(report["by"]["role"]["observed_attributed_tokens"], 0);
    assert_eq!(report["by"]["model"]["observed_unattributed_tokens"], 0);
    let text = output(&d, &["report", "breakdown", TASK, "--by", "all"]);
    assert!(!text.contains('%'), "{text}");
}
