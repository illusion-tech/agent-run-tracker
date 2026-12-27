//! Scoped reading must never turn an empty selection into an unfiltered report.
use super::{IMPL, REVIEW, TASK, cli, fixture, output, put, sample};
use crate::support::{linked, started, thread_reading};
use agent_run_tracker::store::TelemetryDb;
use serde_json::{Value, json};
use std::fs;
use std::path::Path;

fn read(dir: &Path, task: &str, filters: &[&str]) -> Value {
    let mut args = vec!["--json", "--minify", "report", "runs", task];
    args.extend_from_slice(filters);
    let s = output(dir, &args);
    assert!(s.ends_with('\n') && s.lines().count() == 1);
    serde_json::from_str(&s).unwrap()
}

#[test]
fn compact_to_one_exact_row_in_all_views() {
    let d = fixture();
    for id in [IMPL, REVIEW] {
        put(&d, id, &sample(id));
    }
    let summary = output(&d, &["report", "task", TASK, "--compact"]);
    let id = summary
        .lines()
        .find(|line| line.contains("role=review"))
        .unwrap()
        .split_whitespace()
        .find_map(|part| part.strip_prefix("id="))
        .unwrap();
    let query = ["report", "runs", TASK, "--run", id];
    let pretty = output(&d, &query);
    let with = |flag| output(&d, &[&query[..], &[flag]].concat());
    assert_eq!(pretty, with("--pretty"));
    let compact = with("--compact");
    for view in [&pretty, &compact] {
        assert!(
            view.contains(REVIEW)
                && view.contains("918")
                && view.contains("missing_response_records"),
            "{view}"
        );
        assert!(!view.contains(IMPL) && !view.contains("1,500"));
    }
    assert!(compact.contains("wall_time_ms=918") && compact.contains("total=unknown"));
    let detail = read(&d, TASK, &["--run", id]);
    assert_eq!(detail["total_runs"], 2);
    assert_eq!(detail["matched_runs"], 1);
    assert_eq!(detail["runs"][0]["wall_time_ms"], 918);
    assert!(detail["runs"][0]["direct"]["tokens"]["exact"]["total_tokens"].is_null());
    assert_eq!(detail.as_object().unwrap().len(), 4);
    assert_eq!(
        serde_json::from_str::<Value>(&with("--json")).unwrap(),
        detail
    );
    let after = output(
        &d,
        &["--json", "report", "runs", TASK, "--run", id, "--minify"],
    );
    assert_eq!(
        after,
        output(
            &d,
            &["--json", "--minify", "report", "runs", TASK, "--run", id]
        )
    );
    let full: Value =
        serde_json::from_str(&output(&d, &["--json", "report", "task", TASK])).unwrap();
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&d.join("data/v1/repos/demo")).unwrap();
    for row in full["runs"].as_array().unwrap() {
        let id = row["run_id"].as_str().unwrap();
        let hit = read(&d, TASK, &["--run", id]);
        for (key, value) in row.as_object().unwrap() {
            assert_eq!(&hit["runs"][0][key], value);
        }
        assert_eq!(
            hit["runs"],
            serde_json::to_value(db.run_details(TASK, Some(id)).unwrap()).unwrap()
        );
    }
}

#[test]
fn distinct_durations_order_intersection_and_unbounded_matches() {
    let d = fixture();
    put(&d, IMPL, &sample(IMPL));
    let id = |i| format!("run_01m9t077rddcfmcdtb0r{i:06}");
    for i in 0..99 {
        let mut lines = Vec::new();
        for line in sample(REVIEW).replace(REVIEW, &id(i)).lines() {
            let mut e: Value = serde_json::from_str(line).unwrap();
            if e["event_type"] == "run_ended" {
                let begin = e["ended_at_ms"].as_u64().unwrap() - 918;
                e["run_wall_time_ms"] = json!(i);
                e["recorded_at_ms"] = json!(begin + i);
                e["ended_at_ms"] = json!(begin + i);
                e["status"] = json!(match i {
                    0 | 98 => "failed",
                    1 => "cancelled",
                    2 => "aborted",
                    _ => "succeeded",
                });
                if i == 0 {
                    e["provenance"]["completeness"] = json!("complete");
                    e["provenance"]
                        .as_object_mut()
                        .unwrap()
                        .remove("gap_reason");
                }
            }
            lines.push(e.to_string());
        }
        put(&d, &id(i), &format!("{}\n", lines.join("\n")));
    }
    let failures = read(&d, TASK, &["--failed-or-cancelled"]);
    assert_eq!(failures["total_runs"], 100);
    assert_eq!(failures["matched_runs"], 4);
    let times: Vec<_> = failures["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["wall_time_ms"].as_u64().unwrap())
        .collect();
    assert_eq!(times, [0, 1, 2, 98]);
    assert_eq!(read(&d, TASK, &["--incomplete"])["matched_runs"], 99);
    assert_eq!(
        read(&d, TASK, &["--incomplete", "--failed-or-cancelled"])["matched_runs"],
        3
    );
    for flag in ["--compact", "--pretty"] {
        let view = output(&d, &["report", "runs", TASK, "--failed-or-cancelled", flag]);
        for i in [0, 1, 2, 98] {
            assert!(view.contains(&id(i)), "{view}");
        }
        assert!(!view.contains(&id(3)));
    }
    let first = read(&d, TASK, &["--run", &id(0), "--incomplete"]);
    assert_eq!(
        first,
        json!({"task_id":TASK,"total_runs":100,"matched_runs":0,"runs":[]})
    );
    let tail = read(
        &d,
        TASK,
        &["--failed-or-cancelled", "--incomplete", "--run", &id(98)],
    );
    assert_eq!(tail["runs"], json!([failures["runs"][3]]));
    assert_eq!(
        read(&d, TASK, &["--run", &id(78)])["runs"][0]["wall_time_ms"],
        78
    );
}

#[test]
fn shared_and_absent_runs_and_cache_refresh() {
    let d = fixture();
    let second = "gh:example/widget#43";
    let query = ["--run", REVIEW, "--db", "private.db"];
    let empty = read(&d, second, &query);
    assert_eq!(
        empty,
        json!({"task_id":second,"total_runs":0,"matched_runs":0,"runs":[]})
    );
    let mut lines = Vec::new();
    for line in super::implementation_with_origin().lines() {
        lines.push(line.to_owned());
        if line.contains("task_linked") {
            lines.push(line.replace("widget#42", "widget#43"));
        }
    }
    put(&d, IMPL, &format!("{}\n", lines.join("\n")));
    put(&d, REVIEW, &sample(REVIEW));
    let missing = read(&d, second, &query);
    assert_eq!(missing["total_runs"], 1);
    assert_eq!(missing["matched_runs"], 0);
    assert_eq!(
        missing,
        read(&d, second, &["--run", &crate::support::run(88)])
    );
    for task in [TASK, second] {
        let b = super::breakdown::read(&d, task, &[]);
        assert_eq!(b["shared_runs"], 1);
        assert_eq!(b["by"]["role"]["groups"][0]["observed_tokens"], 1500);
    }
    let shared = read(&d, second, &["--run", IMPL]);
    assert_eq!(shared["runs"], read(&d, TASK, &["--run", IMPL])["runs"]);
    assert_eq!(shared["runs"][0]["task_ids"], json!([TASK, second]));
    assert_eq!(
        shared["runs"][0]["direct"]["tokens"]["observed"]["total_tokens"],
        1500
    );
    for flag in ["--compact", "--pretty"] {
        let s = output(&d, &["report", "runs", second, "--run", REVIEW, flag]);
        assert!(
            !s.contains(REVIEW) && !s.contains(IMPL) && !s.contains(TASK),
            "{s}"
        );
    }
}

#[test]
fn unknown_is_not_zero_and_role_token_shares_remain_visible() {
    for (impl_total, review_total) in [(9000, 1000), (1000, 9000), (0, 10000)] {
        let d = fixture();
        for (id, thread, total) in [(IMPL, "I", impl_total), (REVIEW, "R", review_total)] {
            let mut events: Vec<Value> = sample(id)
                .lines()
                .map(|s| serde_json::from_str::<Value>(s).unwrap())
                .filter(|e| {
                    matches!(
                        e["event_type"].as_str(),
                        Some("run_started" | "task_linked" | "run_ended")
                    )
                })
                .collect();
            let end = events.pop().unwrap();
            let request = thread_reading(
                id,
                thread,
                thread,
                end["ended_at_ms"].as_i64().unwrap() - 1,
                total * 4 / 5,
                total / 5,
            );
            events.push(json!(thread_reading(
                id,
                thread,
                "origin",
                end["ended_at_ms"].as_i64().unwrap() - 2,
                0,
                0
            )));
            events.push(serde_json::to_value(request).unwrap());
            let mut end = end;
            end["provenance"]["completeness"] = json!("complete");
            end["provenance"]
                .as_object_mut()
                .unwrap()
                .remove("gap_reason");
            events.push(end);
            let text = events
                .into_iter()
                .map(|v| v.to_string())
                .collect::<Vec<_>>()
                .join("\n");
            put(&d, id, &format!("{text}\n"));
        }
        let full: Value =
            serde_json::from_str(&output(&d, &["--json", "report", "task", TASK])).unwrap();
        assert!(full["total_tokens"].is_null());
        assert_eq!(full["observed_input_tokens"], 8000);
        let b = super::breakdown::read(&d, TASK, &["--by", "all"]);
        assert_eq!(b["tokens"], full["total_tokens"]);
        assert_eq!(b["observed_tokens"], 10000);
        let views = &b["by"];
        assert_eq!(views["role"]["groups"][0]["observed_tokens"], impl_total);
        assert_eq!(views["role"]["groups"][1]["observed_tokens"], review_total);
        for key in ["role", "harness", "status"] {
            assert_eq!(views[key]["observed_attributed_tokens"], 10000);
            assert!(views[key]["unattributed_tokens"].is_null());
        }
        assert!(views["model"]["attributed_tokens"].is_null());
        assert_eq!(views["model"]["observed_unattributed_tokens"], 10000);
        assert_eq!(views["model"]["reason"], "incomplete_evidence");
        assert!(views["model"]["groups"][0]["tokens"].is_null());
        let pretty = output(&d, &["report", "breakdown", TASK]);
        assert!(!pretty.contains('%'), "{pretty}");
        for (id, n) in [(IMPL, impl_total), (REVIEW, review_total)] {
            let detail = read(&d, TASK, &["--run", id]);
            let direct = &detail["runs"][0]["direct"];
            assert_eq!(direct["tokens"]["observed"]["total_tokens"], n);
            assert_eq!(direct["models"][0]["kind"], "snapshot");
            assert!(direct["models"][0]["tokens"].is_null());
            let c = output(&d, &["report", "runs", TASK, "--run", id, "--compact"]);
            assert!(
                c.contains(&format!("scope=direct observed_total={n} "))
                    && c.contains("kind=snapshot")
            );
        }
    }
    let d = fixture();
    put(
        &d,
        IMPL,
        &format!(
            "{}\n",
            sample(IMPL).lines().take(2).collect::<Vec<_>>().join("\n")
        ),
    );
    let row = read(&d, TASK, &["--run", IMPL]);
    assert_eq!(row["matched_runs"], 1);
    assert!(row["runs"][0]["wall_time_ms"].is_null());
    assert!(
        output(&d, &["report", "runs", TASK, "--run", IMPL, "--compact"])
            .contains("wall_time_ms=unknown")
    );
}

#[test]
fn tree_and_multiple_model_groups_survive_rendering() {
    use crate::support::{Message, message, started_under};
    use agent_run_tracker::schema::EventPayload;
    let d = fixture();
    let mut extra = message("R2", 8, 4, 2).request(IMPL);
    let EventPayload::RequestCompleted {
        raw_model_id,
        effort,
        ..
    } = &mut extra.payload
    else {
        unreachable!()
    };
    *raw_model_id = "openai/gpt-5.4".into();
    effort.reported_effort = Some("high".into());
    let parent = [
        started(IMPL),
        linked(IMPL, TASK),
        message("R1", 0, 7, 3).request(IMPL),
        extra,
        Message {
            sidechain: true,
            ..message("R3", 16, 4, 3)
        }
        .request(IMPL),
    ];
    let child = [
        started_under(REVIEW, Some(IMPL)),
        linked(REVIEW, TASK),
        Message {
            session: "C",
            ..message("child", 20, 4, 3)
        }
        .request(REVIEW),
    ];
    for (id, events) in [(IMPL, &parent[..]), (REVIEW, &child[..])] {
        let text = events
            .iter()
            .map(|e| serde_json::to_string(e).unwrap())
            .collect::<Vec<_>>()
            .join("\n");
        put(&d, id, &format!("{text}\n"));
    }
    let b = super::breakdown::read(&d, TASK, &["--by", "all"]);
    assert!(b["tokens"].is_null());
    assert_eq!(b["observed_tokens"], 30);
    for key in ["role", "harness", "model"] {
        let view = &b["by"][key];
        assert_eq!(view["observed_attributed_tokens"], 23);
        assert_eq!(view["reason"], "tree_scope");
        assert_eq!(view["observed_unattributed_tokens"], 7);
    }
    // Neither Run has ended. Their direct usage is also unassigned by status.
    assert_eq!(b["by"]["status"]["observed_unattributed_tokens"], 30);
    assert_eq!(b["by"]["model"]["groups"].as_array().unwrap().len(), 2);
    let single = read(&d, TASK, &["--run", IMPL]);
    let group = read(&d, TASK, &["--incomplete"]);
    assert_eq!(single["runs"][0], group["runs"][0]);
    let parent = &single["runs"][0];
    assert_eq!(parent["direct"]["tokens"]["observed"]["total_tokens"], 16);
    assert_eq!(
        parent["tree_records"]["tokens"]["observed"]["total_tokens"],
        7
    );
    assert_eq!(parent["direct"]["models"].as_array().unwrap().len(), 2);
    for flag in ["--compact", "--pretty"] {
        let text = output(&d, &["report", "runs", TASK, "--run", IMPL, flag]);
        assert!(!text.contains(REVIEW));
        assert!(
            text.contains("openai/gpt-5.4") && text.contains("high") && text.contains("medium"),
            "{text}"
        );
        if flag == "--compact" {
            assert!(
                text.contains("scope=direct observed_total=16")
                    && text.contains("scope=tree_records observed_total=7")
            );
        } else {
            assert!(text.contains("≥16 total") && text.contains("≥7 total"));
        }
    }
}

pub(super) fn rejected(dir: &Path, args: &[&str], code: i32) {
    for json_mode in [false, true] {
        let mut opts = Vec::new();
        if json_mode {
            opts.push("--json");
        }
        opts.extend_from_slice(args);
        let o = cli(dir, &opts);
        assert_eq!(o.status.code(), Some(code), "{opts:?} {o:?}");
        assert!(o.stdout.is_empty());
        let err = String::from_utf8(o.stderr).unwrap();
        assert!(!err.is_empty());
        for value in [
            "private-sentinel",
            dir.to_str().unwrap(),
            IMPL,
            REVIEW,
            ".jsonl",
        ] {
            assert!(!err.contains(value), "{err}");
        }
        if json_mode {
            let parsed: Value = serde_json::from_str(&err).unwrap();
            assert_eq!(parsed["ok"], false);
            assert_eq!(
                parsed["kind"],
                if code == 2 { "validation" } else { "runtime" }
            );
        }
    }
}

#[test]
fn reject_repeated_global_options_and_invalid_destinations_before_config() {
    let d = fixture();
    fs::write(d.join("config.json"), "private-sentinel").unwrap();
    for args in [
        vec!["--json", "report", "runs", "--json"],
        vec!["report", "--pretty", "runs", "--pretty"],
        vec!["report", "--compact", "runs", "--compact"],
        vec!["--json", "--minify", "report", "runs", "--minify"],
        vec!["--json", "report", "--minify", "runs", "--minify"],
        vec![
            "--repo=demo",
            "report",
            "runs",
            "--repo",
            "private-sentinel",
        ],
        vec![
            "--data-repo=.",
            "report",
            "runs",
            "--data-repo=private-sentinel",
        ],
        vec!["-q", "report", "runs", "--quiet"],
        vec!["--repo", "../private-sentinel", "report", "runs"],
        vec!["--data-repo=", "report", "runs"],
        vec!["report", "runs", "--db="],
    ] {
        let args = [&args[..], &[TASK, "--incomplete"]].concat();
        let o = super::run_art(&d, &d.join("config.json"), &args);
        assert_eq!(o.status.code(), Some(2), "{args:?} {o:?}");
        assert!(o.stdout.is_empty() && !o.stderr.is_empty());
        assert!(
            !String::from_utf8(o.stderr)
                .unwrap()
                .contains("private-sentinel")
        );
    }
}

#[test]
fn invalid_filters_and_errors_never_echo_paths_or_source_records() {
    let d = fixture();
    fs::write(d.join("config.json"), "private-sentinel").unwrap();
    for flags in [
        vec![],
        vec!["--run", "run_01"],
        vec!["--run", "private-sentinel"],
        vec!["--status", "private-sentinel"],
        vec!["--incomplete", "--incomplete"],
        vec!["--run", IMPL, "--run", REVIEW],
        vec!["--pretty", "--incomplete", "--compact"],
        vec!["--failed-or-cancelled", "--private-sentinel"],
    ] {
        rejected(&d, &[&["report", "runs", TASK][..], &flags].concat(), 2);
    }
    rejected(
        &d,
        &["report", "runs", "private-sentinel", "--run", IMPL],
        2,
    );
    rejected(&d, &["report", "runs", TASK, "--run", IMPL], 1);
    fs::remove_file(d.join("config.json")).unwrap();
    let query = ["report", "runs", TASK, "--run", IMPL];
    for args in [
        vec!["--minify"],
        vec!["--json", "--compact"],
        vec!["--json", "--pretty"],
        vec!["--json", "--minify", "--minify"],
    ] {
        let err = cli(&d, &[&query[..], &args].concat());
        assert_eq!(err.status.code(), Some(2));
        assert!(err.stdout.is_empty() && !err.stderr.is_empty());
    }
    let cache = d.join("private-sentinel.db");
    fs::write(&cache, b"private-sentinel").unwrap();
    rejected(
        &d,
        &[&query[..], &["--db", cache.to_str().unwrap()]].concat(),
        1,
    );
    assert_eq!(fs::read(&cache).unwrap(), b"private-sentinel");
    put(&d, REVIEW, "{private-sentinel}\n");
    rejected(&d, &query, 1);
}
