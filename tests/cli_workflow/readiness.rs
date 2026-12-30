//! `run readiness` and the end that applies the same rules under its lock.
use super::super::support::{append, linked, run, started, started_under, task, thread_reading};
use super::*;
use agent_run_tracker::schema::{EventPayload, MetricScope};

const TASK: &str = "gh:illusion-tech/demo#1";

impl Cli {
    fn ready(&self) -> Value {
        self.json(&["run", "readiness"])
    }

    fn unmeasured(&self) -> Value {
        self.json(&["report", "runs", TASK, "--unmeasured"])
    }

    /// End as `run readiness` suggests, with the strict check on.
    fn end_as_suggested(&self) -> (Value, Value) {
        let ready = self.ready();
        let suggested = &ready["suggested_declaration"];
        let mut args = vec!["run", "end", "--status", "succeeded", "--require-ready"];
        args.extend([
            "--completeness",
            suggested["completeness"].as_str().unwrap(),
        ]);
        if let Some(reason) = suggested["gap_reason"].as_str() {
            args.extend(["--gap-reason", reason]);
        }
        let ended = self.json(&args);
        (ready, ended)
    }
}

fn codes(ready: &Value) -> Vec<(&str, bool)> {
    ready["blockers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| (b["code"].as_str().unwrap(), b["enforced"] == true))
        .collect()
}

fn answered() -> Vec<String> {
    vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        reply("A", "A-req", "2026-12-08T10:00:00.000Z"),
        progress("2026-12-08T10:00:01.000Z"),
    ]
}

/// The sample of #201: nothing was imported, and the default end declares
/// `complete`. The preflight finds it before the write, the strict end
/// refuses it, and the unchanged default end is found afterwards.
#[test]
fn an_unmeasured_run_is_found_before_and_after_its_end() {
    let cli = Cli::new();
    let (id, file) = cli.start();
    let before = fs::read(&file).unwrap();
    let ready = cli.ready();
    crate::diagnostics::check_receipt(&["run", "readiness"], &[], &ready);
    assert_eq!(ready["state"], "open");
    assert_eq!(ready["can_end"], true);
    assert_eq!(ready["can_declare_complete"], false);
    assert_eq!(codes(&ready), [("unmeasured_run", false)]);
    assert_eq!(
        ready["suggested_declaration"],
        json!({"completeness":"partial","gap_reason":"missing_usage"})
    );
    let coverage = &ready["coverage"];
    assert_eq!(coverage["measurement"], json!({"state":"unmeasured"}));
    assert_eq!(coverage["completeness"], Value::Null);
    let tokens = &ready["metric_coverage"]["total_tokens"];
    assert_eq!(tokens["state"], "unknown");
    assert!(tokens.get("value").is_none());
    assert_eq!(tokens["reasons"]["unmeasured_run"], 1);
    let unknown = coverage["metrics"]["unknown"].as_array().unwrap();
    assert!(unknown.contains(&json!("total_tokens")));
    assert_eq!(
        ready["needs_confirmation"],
        json!(["outcome_status", "all_work_imported"])
    );

    let strict = |extra: &[&str]| {
        let mut args = vec!["run", "end", "--status", "succeeded", "--require-ready"];
        args.extend_from_slice(extra);
        cli.art(&args)
    };
    for extra in [
        &[][..],
        &["--completeness", "partial"],
        &["--completeness", "partial", "--gap-reason", "late_start"],
    ] {
        let out = strict(extra);
        refused(&out, "run_not_ready");
        assert!(out.stdout.is_empty());
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(
            (&err["ok"], &err["kind"]),
            (&json!(false), &json!("validation"))
        );
        assert_eq!(err["blockers"], ready["blockers"]);
        assert_eq!(err["code"], "run_not_ready");
        assert_eq!(err["retry"], "verify_target");
        assert_eq!(err["outcome"], "failed");
        assert_eq!(err["suggested_declaration"], ready["suggested_declaration"]);
    }
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(cli.json(&["run", "status"])["active"]["run_id"], json!(id));

    let ended = cli.json(&["run", "end", "--status", "succeeded"]);
    crate::diagnostics::check_receipt(&["run", "end"], &[], &ended);
    assert_eq!(
        ended["declaration"],
        json!({"source":"written","completeness":"complete","gap_reason":null})
    );
    assert_eq!(ended["coverage"]["measurement"]["state"], "unmeasured");
    assert_eq!(ended["coverage"]["total_tokens"]["state"], "unknown");
    cli.json(&["validate"]);
    let incomplete = cli.json(&["report", "runs", TASK, "--incomplete"]);
    assert_eq!(incomplete["matched_runs"], 0);
    let found = cli.unmeasured();
    assert_eq!(
        (&found["matched_runs"], &found["total_runs"]),
        (&json!(1), &json!(1))
    );
    assert_eq!(found["runs"][0]["run_id"], json!(id));
    assert_eq!(found["runs"][0]["measurement"]["state"], "unmeasured");

    // A late import measures the Run and leaves its declaration alone.
    let end = |text: &str| {
        text.lines()
            .find(|line| line.contains(r#""event_type":"run_ended""#))
            .unwrap()
            .to_owned()
    };
    let declared = end(&fs::read_to_string(&file).unwrap());
    let log = cli.write(&answered());
    cli.json(&["ingest", "claude-code", "--file", &log, "--run", &id]);
    assert_eq!(end(&fs::read_to_string(&file).unwrap()), declared);
    assert_eq!(cli.unmeasured()["matched_runs"], 0);
    let after = cli.json(&["run", "readiness", "--run", &id]);
    crate::diagnostics::check_receipt(&["run", "readiness"], &["run"], &after);
    assert_eq!(
        (&after["state"], &after["can_end"]),
        (&json!("ended"), &json!(false))
    );
    assert_eq!(after["suggested_declaration"], Value::Null);
    assert_eq!(after["end_declaration"]["completeness"], "complete");
    assert_eq!(after["coverage"]["measurement"]["state"], "measured");
    assert_eq!(after["coverage"]["total_tokens"]["value"], 12);
}

#[test]
fn a_measured_zero_supports_complete() {
    let cli = Cli::new();
    cli.start();
    let mut lines = answered();
    lines[1] = lines[1]
        .replace(r#""input_tokens":7"#, r#""input_tokens":0"#)
        .replace(r#""output_tokens":5"#, r#""output_tokens":0"#);
    let log = cli.native(&lines).to_str().unwrap().to_owned();
    cli.ingest(&log, None);
    let (ready, ended) = cli.end_as_suggested();
    assert_eq!(ready["can_declare_complete"], true, "{ready}");
    assert_eq!(ready["coverage"]["measurement"]["state"], "measured");
    let tokens = &ready["coverage"]["total_tokens"];
    assert_eq!(
        (&tokens["state"], &tokens["value"]),
        (&json!("exact"), &json!(0))
    );
    assert_eq!(ended["declaration"]["completeness"], "complete");
    assert_eq!(cli.unmeasured()["matched_runs"], 0);
}

/// Every suggestion is one that the end accepts under its lock, and a tool
/// without a result leaves the proven tokens exact.
#[test]
fn pending_evidence_is_told_apart_and_suggestions_are_accepted() {
    let tail = {
        let mut lines = answered();
        lines.push(api("B-req", "2026-12-08T10:00:02.000Z"));
        lines
    };
    let tool = vec![
        api("A-req", "2026-12-08T09:59:58.000Z"),
        tool_reply("A", "A-req", "2026-12-08T10:00:00.000Z", "U"),
        progress("2026-12-08T10:00:01.000Z"),
    ];
    // The same open request, but a tool in the middle is pending as well.
    let not_tail = {
        let mut lines = tool.clone();
        lines.push(api("C-req", "2026-12-08T10:00:04.000Z"));
        lines.push(reply("C", "C-req", "2026-12-08T10:00:05.000Z"));
        lines.push(progress("2026-12-08T10:00:06.000Z"));
        lines.push(api("D-req", "2026-12-08T10:00:07.000Z"));
        lines
    };
    for (lines, reason, requests, tools) in [
        (&tail, "missing_response_records,uncollected_tail", 1, 0),
        (&tool, "pending_tool_result", 0, 1),
        (
            &not_tail,
            "missing_response_records,pending_tool_result",
            1,
            1,
        ),
    ] {
        let cli = Cli::new();
        cli.start();
        let log = cli.native(lines).to_str().unwrap().to_owned();
        cli.ingest(&log, None);
        let (ready, ended) = cli.end_as_suggested();
        assert!(
            codes(&ready).contains(&("pending_units_at_end", true)),
            "{ready}"
        );
        assert_eq!(ready["suggested_declaration"]["gap_reason"], reason);
        assert_eq!(ready["pending"]["requests"], json!(requests));
        assert_eq!(ready["pending"]["tools"], json!(tools));
        assert!(!ready.to_string().contains(SESSION));
        let state = if requests == 0 {
            "exact"
        } else {
            "lower_bound"
        };
        assert_eq!(ended["coverage"]["total_tokens"]["state"], state, "{ended}");
        assert_eq!(ended["declaration"]["gap_reason"], reason);
    }
}

#[test]
fn stale_evidence_and_a_deferred_end_are_named() {
    let cli = Cli::new();
    let (id, _) = cli.start();
    let mut lines = answered();
    let log = cli.native(&lines).to_str().unwrap().to_owned();
    cli.ingest(&log, None);
    lines.push(api("B-req", "2026-12-08T10:00:02.000Z"));
    lines.push(reply("B", "B-req", "2026-12-08T10:00:03.000Z"));
    lines.push(progress("2026-12-08T10:00:04.000Z"));
    cli.native(&lines);
    cli.ingest(&log, Some(T + 1_000));
    let ready = cli.ready();
    assert_eq!(ready["pending"]["stale"], 1);
    assert_eq!(ready["pending"]["requests"], 0);
    assert_eq!(
        ready["suggested_declaration"]["gap_reason"],
        "missing_response_records"
    );
    cli.ingest(&log, None);
    assert_eq!(cli.ready()["can_declare_complete"], true);

    assert!(cli.defer(&[]).status.success());
    let args = ["run", "readiness", "--run", &id];
    let ready = cli.json(&args);
    assert_eq!(ready["state"], "deferred");
    assert_eq!(codes(&ready), [("deferred_run_needs_finalize", true)]);
    assert_eq!(ready["can_end"], true);
    cli.json(&["run", "finalize", "--run", &id]);
    assert_eq!(cli.json(&args)["state"], "ended");
}

/// An implicit end that finds an end returns the saved declaration, not the
/// one it was given.
#[test]
fn a_reused_end_reports_what_was_saved() {
    let cli = Cli::new();
    let (id, _) = cli.start();
    let saved = ["--completeness", "partial", "--gap-reason", "missing_usage"];
    let end = ["run", "end", "--status", "succeeded"];
    cli.json(&[&end[..], &saved, &["--run", &id]].concat());
    let again = cli.json(&end);
    assert_eq!(again["already_ended"], true);
    assert_eq!(
        again["declaration"],
        json!({"source":"existing","completeness":"partial","gap_reason":"missing_usage"})
    );
}

#[test]
fn a_run_without_a_work_item_or_a_record_cannot_end() {
    let cli = Cli::new();
    cli.json(&["run", "start", "--harness", "openai/codex/desktop"]);
    let ready = cli.ready();
    assert_eq!(ready["can_end"], false);
    assert!(codes(&ready).contains(&("run_without_work_item", true)));
    assert_eq!(ready["suggested_declaration"], Value::Null);
    let missing = cli.art(&["run", "readiness", "--run", &run(9)]);
    assert_eq!(missing.status.code(), Some(1), "{missing:?}");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("run_not_found"));
    let error: Value = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(error["code"], "run_not_found");
    assert_eq!(error["retry"], "verify_target");
}

/// A subtree summary covers a child only where the ancestor links the same
/// work items, as the totals of a report do.
#[test]
fn an_ancestor_summary_covers_a_child_within_its_work_items() {
    let cli = Cli::new();
    let data = cli.root.join("data");
    let (parent, child, other) = (run(1), run(2), run(3));
    let mut summary = thread_reading(&parent, "tree", "thread", 10, 500, 100);
    let EventPayload::RequestCompleted { provenance, .. } = &mut summary.payload else {
        panic!("a reading");
    };
    provenance.scope = MetricScope::RunTree;
    append(
        &data,
        "demo",
        &parent,
        &[started(&parent), linked(&parent, &task(1)), summary],
    )
    .unwrap();
    for (id, tasks) in [(&child, &[1][..]), (&other, &[1, 2])] {
        let mut events = vec![started_under(id, Some(&parent))];
        events.extend(tasks.iter().map(|&n| linked(id, &task(n))));
        append(&data, "demo", id, &events).unwrap();
    }
    let month = fs::read_dir(data.join("data/v1/repos/demo/runs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .into_string()
        .unwrap();
    let ready = |id: &str| cli.json(&["run", "readiness", "--run", id, "--year-month", &month]);
    let covered = ready(&child);
    assert_eq!(
        covered["coverage"]["measurement"],
        json!({"state":"covered_by_ancestor","run_id":parent})
    );
    assert_eq!(covered["can_declare_complete"], true, "{covered}");
    let confirm = covered["needs_confirmation"].as_array().unwrap();
    assert!(confirm.contains(&json!("ancestor_summary_scope")));
    assert_eq!(
        ready(&other)["coverage"]["measurement"]["state"],
        "unmeasured"
    );
    assert_eq!(cli.unmeasured()["matched_runs"], 0);
    let elsewhere = cli.json(&["report", "runs", &task(2), "--unmeasured"]);
    assert_eq!(elsewhere["runs"][0]["run_id"], json!(other));
}

/// Damage elsewhere in the dataset stops the strict end, which cannot check,
/// and only the coverage of the default one.
#[test]
fn an_unreadable_dataset_never_loses_a_default_end() {
    let cli = Cli::new();
    let (_, file) = cli.start();
    let prs = cli.root.join("data/data/v1/repos/demo/prs/0");
    fs::create_dir_all(&prs).unwrap();
    fs::write(prs.join("pr-1.json"), "{\n").unwrap();
    let end = ["run", "end", "--status", "succeeded"];
    let strict = cli.art(&[&end[..], &["--require-ready"]].concat());
    assert_eq!(strict.status.code(), Some(1), "{strict:?}");
    assert!(!fs::read_to_string(&file).unwrap().contains("run_ended"));
    let ended = cli.json(&end);
    assert_eq!(ended["coverage"], Value::Null);
    assert_eq!(ended["coverage_error"], "projection_unavailable");
}

#[test]
fn text_answers_in_both_languages() {
    let cli = Cli::new();
    cli.start();
    for (lang, words) in [
        ("en", ["can declare complete", "unknown rather than zero"]),
        ("zh-CN", ["可声明完整", "用量未知而非 0"]),
    ] {
        let config = cli.root.join("config.json");
        let show = |args: &[&str]| {
            let mut all = vec!["--lang", lang, "--data-repo", "data", "--repo", "demo"];
            all.extend_from_slice(args);
            let out = run_art(&cli.root, &config, &all);
            String::from_utf8([out.stdout, out.stderr].concat()).unwrap()
        };
        let text = show(&["run", "readiness"]);
        for word in words {
            assert!(text.contains(word), "{text}");
        }
        assert!(text.contains("--gap-reason missing_usage"), "{text}");
        let strict = show(&["run", "end", "--status", "succeeded", "--require-ready"]);
        assert!(strict.contains("missing_usage"), "{strict}");
    }
}

/// `--expect-run` checks which Run ends, and `--require-ready` what its end
/// may declare. The identity comes first, so a retry never judges or ends
/// the Run of a later executor.
#[test]
fn the_expected_run_is_checked_before_its_readiness() {
    let cli = Cli::new();
    let (first, _) = cli.start();
    let end = |id: &str, extra: &[&str]| {
        let mut args = vec!["run", "end", "--status", "succeeded", "--require-ready"];
        args.extend(["--expect-run", id]);
        args.extend_from_slice(extra);
        cli.art(&args)
    };
    let gap = ["--completeness", "partial", "--gap-reason", "missing_usage"];
    refused(&end(&first, &[]), "run_not_ready");
    assert_eq!(
        cli.json(&["run", "status"])["active"]["run_id"],
        json!(first)
    );
    assert!(end(&first, &gap).status.success());

    let (second, file) = cli.start();
    let before = fs::read(&file).unwrap();
    for extra in [&[][..], &gap] {
        let out = end(&first, extra);
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let err: Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["code"], "active_run_mismatch");
        assert!(err.get("blockers").is_none());
    }
    assert_eq!(fs::read(&file).unwrap(), before);
    assert_eq!(cli.ready()["run_id"], json!(second));
}
