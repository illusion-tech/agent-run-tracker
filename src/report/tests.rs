use super::{Text, field};
use agent_run_tracker::store::{
    CompletenessGap, DoctorReport, PrReworkGap, RewriteCandidate, RunListRow, TelemetryDb,
    UnresolvedCommit,
};

fn empty_doctor() -> DoctorReport {
    let mut d = TelemetryDb::open_in_memory()
        .unwrap()
        .doctor_report()
        .unwrap();
    d.pricelist_version = None;
    d
}

fn text(pretty: bool) -> Text {
    let mut text = Text::new(pretty, crate::Lang::En);
    text.color = false;
    text
}

fn run(id: &str, status: &str, reason: Option<&str>) -> RunListRow {
    RunListRow {
        run_id: id.into(),
        end_declaration: None,
        declared_root_runtime: None,
        role: "review".into(),
        status: Some(status.into()),
        completeness: Some(
            if reason.is_some() {
                "partial"
            } else {
                "complete"
            }
            .into(),
        ),
        gap_reason: reason.map(String::from),
        task_ids: vec![],
        shared: false,
        commit_count: 0,
        wall_time_ms: None,
        timing: Default::default(),
    }
}

#[test]
fn failure_and_missing_evidence_are_distinct_and_do_not_depend_on_row_order() {
    let db = TelemetryDb::open_in_memory().unwrap();
    let mut s = db.task_summary("gh:example/widget#42").unwrap();
    s.runs = vec![
        run("run_a", "succeeded", Some("common")),
        run("run_b", "succeeded", Some("common")),
        run("run_c", "succeeded", Some("rare")),
        run("run_d", "aborted", None),
    ];
    s.total_runs = 4;
    s.complete_runs = 1;
    s.failed_or_cancelled_runs = 1;
    s.uncertain_coverage = true;
    s.coverage_warnings = vec![
        "run `run_a`: common".into(),
        "run `run_b`: common".into(),
        "run `run_c`: rare".into(),
        "missing_initial_baseline: no baseline".into(),
        "coverage_choice_truncated: details".into(),
        "partial_subtree_coverage: parent A".into(),
        "partial_subtree_coverage: parent B".into(),
        "future warning".into(),
    ];
    let compact = text(false).task(&s);
    assert!(compact.contains("status=aborted coverage=complete"));
    assert!(compact.contains("status=succeeded coverage=partial gap=rare"));
    assert!(!compact.contains("run_b"));
    assert!(compact.contains("group=2 message="));
    for pretty in [false, true] {
        let a = text(pretty).task(&s);
        s.runs.reverse();
        assert_eq!(text(pretty).task(&s), a);
        for detail in [
            "6/8",
            "missing_initial_baseline",
            "coverage_choice_truncated",
            "partial_subtree_coverage",
            "future warning",
            "--json",
        ] {
            assert!(a.contains(detail), "{a}");
        }
    }
}

#[test]
fn joint_counter_conflicts_name_the_affected_fields_in_both_languages() {
    let db = TelemetryDb::open_in_memory().unwrap();
    let mut task = db.task_summary("gh:example/widget#42").unwrap();
    let warning = "usage_field_conflict: input_tokens, output_tokens";
    task.coverage_warnings.push(warning.to_owned());
    for (lang, phrase) in [
        (crate::Lang::En, "counter increment"),
        (crate::Lang::Zh, "分段增量"),
    ] {
        let mut report = Text::new(true, lang);
        report.color = false;
        let shown = report.task(&task);
        for detail in [
            phrase,
            "usage_field_conflict",
            "input_tokens, output_tokens",
        ] {
            assert!(shown.contains(detail), "{shown}");
        }
    }
}

#[test]
fn folded_gaps_group_by_actual_reason_separately_from_other_warning_codes() {
    let db = TelemetryDb::open_in_memory().unwrap();
    let mut s = db.task_summary("gh:example/widget#42").unwrap();
    s.runs = vec![
        run("run_a", "failed", Some("common")),
        run("run_b", "cancelled", Some("common")),
        run("run_c", "aborted", Some("common")),
        run("run_d", "succeeded", Some("retired_source")),
        run("run_e", "succeeded", Some("retired_source")),
        run("run_f", "succeeded", Some("common")),
    ];
    s.total_runs = s.runs.len();
    s.coverage_warnings = vec![
        "run `run_e`: retired_source".into(),
        "run `run_f`: common".into(),
        "run `run_d`: retired_source".into(),
        "retired_source: independent evidence".into(),
        "run `run_a`: common".into(),
        "run `run_b`: common".into(),
        "run `run_c`: common".into(),
    ];
    for pretty in [false, true] {
        let report = text(pretty).task(&s);
        s.runs.reverse();
        s.coverage_warnings.reverse();
        assert_eq!(report, text(pretty).task(&s));
        let mut zh = Text::new(pretty, crate::Lang::Zh);
        zh.color = false;
        let localized = zh.task(&s);
        assert!(localized.contains("5/7"));
        assert_eq!(localized.matches("common").count(), 3);
        assert!(!localized.contains("run_e") && !localized.contains("run_f"));
        if !pretty {
            assert_eq!(localized, report);
        }
        assert!(report.contains("5/7"));
        assert_eq!(report.matches("common").count(), 3);
        assert!(report.contains("retired_source: independent evidence"));
        let gap = report
            .lines()
            .find(|line| line.contains("run `run_d`: retired_source"))
            .unwrap();
        assert!(
            gap.contains(if pretty { "× 2" } else { "group=2" }),
            "{gap}"
        );
        assert!(!report.contains("run_e") && !report.contains("run_f"));
    }
}

#[test]
fn one_run_level_reading_never_turns_into_one_request_or_a_latency() {
    let db = TelemetryDb::open_in_memory().unwrap();
    let mut s = db.task_summary("gh:example/widget#42").unwrap();
    s.total_runs = 1;
    s.complete_runs = 1;
    s.runs.push(run("complete", "succeeded", None));
    s.run_level_usage_summaries = 1;
    s.coverage_warnings.push("No per-request records".into());
    s.observed_run_api_duration_ms = Some(1602);
    s.observed_estimated_cost_usd = Some(0.0);
    s.input_tokens = Some(0);
    s.observed_input_tokens = Some(0);
    s.observed_output_tokens = Some(6);
    let c = text(false).task(&s);
    assert!(c.contains("total=unknown input=0 output=unknown"));
    assert!(c.contains("input_tokens=0 output_tokens=6"));
    assert!(c.contains("count=unknown per_request_latency=unknown"));
    assert!(c.contains("single_request=0 snapshots=0 turns=0 run_level=1"));
    assert!(c.contains("total_ms=unknown observed_ms=1602"));
    assert!(c.contains("total_usd=unknown observed_usd=0"));
    assert!(c.contains("No per-request records"));
    assert!(!c.contains("--json"));
    let p = text(true).task(&s);
    assert!(p.contains("1,602 ms observed") && p.contains("per-request latency unknown"));
    assert!(p.contains("0 USD observed") && p.contains("No per-request records"));
    s.request_count_known = true;
    s.single_model_requests = 2;
    s.run_level_usage_summaries = 0;
    s.run_api_duration_ms = Some(1602);
    let c = text(false).task(&s);
    assert!(c.contains("count=2 per_request_latency=unknown"));
    assert!(c.contains("total_ms=1602 observed_ms=1602"));
}

#[test]
fn doctor_limits_are_per_category_and_untrusted_values_stay_in_one_row() {
    let mut d = empty_doctor();
    for i in 0..3 {
        d.completeness_gaps.push(CompletenessGap {
            run_id: format!("gap_{i}"),
            task_ids: vec![],
            completeness: "partial".into(),
            gap_reason: None,
            coverage_checks: vec![],
        });
        d.unresolved_commits.push(UnresolvedCommit {
            run_id: format!("commit_{i}"),
            original_oid: "0".repeat(40),
            pr_number: None,
            unresolved_reason: None,
            rewrite_candidates: Vec::new(),
        });
        d.missing_rework_rounds.push(PrReworkGap {
            repo: "demo".into(),
            pr_number: i + 1,
            task_id: None,
        });
        d.unregistered_models.push(format!("model_{i}"));
    }
    d.unregistered_models[0] = "model_0\nRun | status=failed\x1b[31m".into();
    for pretty in [false, true] {
        let output = text(pretty).doctor(&d);
        for fragment in ["gap_0", "commit_0", "demo#1", "model_0", "unknown"] {
            assert!(output.contains(fragment), "{output}");
        }
        for fragment in ["gap_2", "commit_2", "demo#3", "model_2", "\x1b", "\nRun |"] {
            assert!(!output.contains(fragment), "{output}");
        }
        assert_eq!(output.matches("2/3").count(), 4);
        assert_eq!(output.matches("--json").count(), 1);
    }
    assert_eq!(field("a b"), r#""a b""#);
}

#[test]
fn doctor_separates_rewrite_candidates_from_the_link_and_its_own_reason() {
    let mut d = empty_doctor();
    let failed = RewriteCandidate {
        pr_number: 175,
        first_oid: "a".repeat(40),
        final_oid: "c".repeat(40),
        chain_reason: Some("rewrite_conflict".into()),
        projection_reason: None,
    };
    let verified = RewriteCandidate {
        pr_number: 176,
        chain_reason: None,
        projection_reason: Some("rewrite_ambiguous".into()),
        ..failed.clone()
    };
    let hidden = RewriteCandidate {
        pr_number: 177,
        ..failed.clone()
    };
    d.unresolved_commits.push(UnresolvedCommit {
        run_id: "run_1".into(),
        original_oid: "b".repeat(40),
        pr_number: Some(7),
        unresolved_reason: Some("replay_conflict".into()),
        rewrite_candidates: vec![failed, verified, hidden],
    });
    let compact = text(false).doctor(&d);
    assert!(compact.contains("pr=7 reason=replay_conflict"), "{compact}");
    assert!(
        compact.contains(
            "candidate_pr=175 first_oid=aaaaaaaaaaaa final_oid=cccccccccccc chain=rewrite_conflict"
        ),
        "{compact}"
    );
    assert!(
        compact.contains("chain=verified projection=rewrite_ambiguous"),
        "{compact}"
    );
    for (lang, candidate, verdict, verified) in [
        (
            crate::Lang::En,
            "Candidate PR 175",
            "whole chain rewrite_conflict",
            "verified",
        ),
        (
            crate::Lang::Zh,
            "候选 PR 175",
            "整条链的验证结果 rewrite_conflict",
            "通过",
        ),
    ] {
        let mut renderer = text(true);
        renderer.lang = lang;
        let pretty = renderer.doctor(&d);
        for token in [
            candidate,
            verdict,
            verified,
            "PR 7",
            "replay_conflict",
            "rewrite_ambiguous",
            "--json",
        ] {
            assert!(pretty.contains(token), "{pretty}");
        }
        assert!(!pretty.contains("177"), "{pretty}");
    }
}

#[test]
fn doctor_names_the_transcript_checks_a_lower_bound_run_misses() {
    let mut d = empty_doctor();
    // A complete doctor shows no section.
    assert!(!text(false).doctor(&d).contains("Transcript checks"));
    d.lower_bound_runs.push(CompletenessGap {
        run_id: "run_a".into(),
        task_ids: vec![],
        completeness: "partial".into(),
        gap_reason: Some("transcript_unrecorded_calls".into()),
        coverage_checks: vec!["compaction_unmatched".into(), "subagent_unproven".into()],
    });
    let compact = text(false).doctor(&d);
    assert!(
        compact.contains("id=run_a missing=compaction_unmatched,subagent_unproven group=1"),
        "{compact}"
    );
    // Checks count as no item.
    assert!(
        compact.contains("items=0 coverage=0 lower_bound=1"),
        "{compact}"
    );
    let pretty = text(true).doctor(&d);
    assert!(pretty.contains("TRANSCRIPT CHECKS"), "{pretty}");
    assert!(pretty.contains("compaction_unmatched,subagent_unproven"));
    let zh = Text::new(true, crate::Lang::Zh).doctor(&d);
    assert!(zh.contains("转录核对"), "{zh}");
}

#[test]
fn model_counts_are_bounded_and_ordered_by_count_then_name() {
    let db = TelemetryDb::open_in_memory().unwrap();
    let mut s = db.global_summary().unwrap();
    for (name, n) in [("z", 10), ("b", 4), ("a", 4), ("c", 1)] {
        s.model_effort_requests.insert(name.to_owned(), n);
    }
    s.unregistered_models = vec!["a".into(), "b".into(), "c".into()];
    s.total_requests = 19;
    let c = text(false).summary(&s);
    assert!(c.contains("shown=3/4") && c.contains("shown=2/3"));
    assert!(c.find("model_effort=z").unwrap() < c.find("model_effort=a").unwrap());
    assert!(c.find("model_effort=a").unwrap() < c.find("model_effort=b").unwrap());
    assert!(!c.contains("model_effort=c"));
    assert_eq!(c.matches("--json").count(), 1);
    let mut color = text(true);
    color.color = true;
    let ansi = color.summary(&s);
    assert!(ansi.contains("\x1b["));
    let mut plain = ansi;
    for code in ["1;36", "1;34", "1;33", "0"] {
        plain = plain.replace(&format!("\x1b[{code}m"), "");
    }
    assert_eq!(plain, text(true).summary(&s));
}

#[test]
fn localized_quantities_are_exact_and_unknown_is_distinct_from_zero() {
    let mut zh = Text::new(true, crate::Lang::Zh);
    zh.color = false;
    assert_eq!(zh.optional(Some(0)), "0");
    assert_eq!(zh.optional(None), "未知");
    assert_eq!(
        zh.quantity(u64::MAX, "run"),
        "18,446,744,073,709,551,615 次 Run"
    );
    assert_eq!(text(true).quantity(1, "run"), "1 run");
    assert_eq!(text(true).quantity(0, "run"), "0 runs");
    assert_eq!(
        text(true).quantity(9_007_199_254_740_993_u64, "run"),
        "9,007,199,254,740,993 runs"
    );
}
