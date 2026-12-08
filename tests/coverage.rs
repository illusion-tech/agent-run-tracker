//! Report coverage, observation units and anchor evidence.
mod support;

use agent_run_tracker::adapters::claude_code::parse_claude_code_jsonl;
use agent_run_tracker::identity::upstream_message;
use agent_run_tracker::schema::{EventEnvelope, EventPayload};
use agent_run_tracker::store::{TaskSummary, TelemetryDb};
use support::{append, run, started, started_under, temp};

/// Parse a finished Claude Code log of `run`.
fn log(run: &str, anchor: Option<&str>, lines: &[&str]) -> Vec<EventEnvelope> {
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    parse_claude_code_jsonl(run, "prod", anchor, true, &text).unwrap()
}

fn requests(events: Vec<EventEnvelope>) -> Vec<EventEnvelope> {
    events
        .into_iter()
        .filter(|e| matches!(e.payload, EventPayload::RequestCompleted { .. }))
        .collect()
}

fn project(batches: &[&[EventEnvelope]]) -> TaskSummary {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    for batch in batches {
        db.ingest_events(batch).unwrap();
    }
    db.task_summary("t").unwrap()
}

fn load(root: &std::path::Path) -> TaskSummary {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&support::repo_dir(root, "demo")).unwrap();
    db.task_summary("t").unwrap()
}

fn observed(s: &TaskSummary) -> (Option<u64>, Option<u64>) {
    (s.observed_input_tokens, s.observed_output_tokens)
}

fn exact(s: &TaskSummary) -> (Option<u64>, Option<u64>) {
    (s.input_tokens, s.output_tokens)
}

const FIRST: &str = r#"{"type":"assistant","uuid":"U1","session_id":"S","message":{"id":"M1","model":"claude","usage":{"input_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":2}}}"#;
const RESULT: &str = r#"{"type":"result","uuid":"R1","session_id":"S","written_at":"2026-12-03T12:00:05.000Z","usage":{"input_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":2},"model_usage_since_last_result":{"claude":{"inputTokens":10,"cacheReadInputTokens":0,"cacheCreationInputTokens":0,"outputTokens":2}}}"#;
const TAIL: &str = r#"{"type":"assistant","uuid":"U2","session_id":"S","message":{"id":"M2","model":"claude","usage":{"input_tokens":4,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":3}}}"#;
const CHILD: &str = r#"{"type":"assistant","uuid":"C1","session_id":"S2","message":{"id":"MC","model":"claude","usage":{"input_tokens":1,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":1}}}"#;

#[test]
fn a_tree_record_never_lowers_what_its_children_prove() {
    let (parent, child) = (run(1), run(2));
    let parent_log = log(&parent, None, &[FIRST, RESULT, TAIL]);
    let child_log = log(&child, None, &[CHILD]);
    let root = started(&parent, "t");
    let under = started_under(&child, Some(&parent), "t");

    // No child: the tree records are the only description.
    let alone = project(&[std::slice::from_ref(&root), &parent_log]);
    assert_eq!(observed(&alone), (Some(14), Some(5)));
    assert_eq!(exact(&alone), (Some(14), Some(5)));

    // A child without usage records changes nothing.
    let silent = project(&[&[root.clone(), under.clone()], &parent_log]);
    assert_eq!(observed(&silent), (Some(14), Some(5)));
    assert_eq!(exact(&silent), (Some(14), Some(5)));

    // A child with usage may or may not be inside the tree records: the
    // observed value keeps the larger lower bound, the complete one is
    // unknown. The tree record of the result states no more than its own
    // turn, so the child adds beside it.
    let both = project(&[&[root, under], &parent_log, &child_log]);
    assert_eq!(observed(&both), (Some(15), Some(6)));
    assert_eq!(exact(&both), (None, None));
    assert!(
        both.coverage_warnings
            .iter()
            .any(|w| w.contains("partial_subtree_coverage")),
        "{:?}",
        both.coverage_warnings
    );
}

/// OTel records of a session: M1 reported by the Run itself, and a tree
/// summary that includes it and ends after it.
const OWN: &str = r#"{"event_id":"e1","message_id":"M1","model":"claude","uncached_input_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":2,"includes_subagents":false,"is_cumulative":false,"ended_at_ms":1000}"#;
const SUMMARY: &str = r#"{"event_id":"e2","message_id":"M2","model":"claude","uncached_input_tokens":14,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":5,"includes_subagents":true,"is_cumulative":false,"ended_at_ms":2000}"#;

#[test]
fn a_late_anchor_joins_its_record_to_the_summary_of_that_anchor() {
    let a = run(6);
    let head = [started(&a, "t")];
    // First imported without an anchor, then again with one.
    let bare = log(&a, None, &[OWN]);
    let anchored = log(&a, Some("native-session"), &[OWN, SUMMARY]);
    assert_eq!(bare[0].source_anchor(), None);
    let evidence = bare[0].anchor_evidence(&anchored[0]).unwrap();
    let summary = anchored[1].clone();

    let root = temp("late-anchor");
    append(&root, "demo", &a, &head).unwrap();
    append(&root, "demo", &a, &bare).unwrap();
    let report = append(&root, "demo", &a, &anchored).unwrap();
    assert_eq!(report.written, 2, "the evidence and the summary");

    let reports = [
        ("loaded", load(&root)),
        (
            "evidence after the record",
            project(&[&head, &bare, &[evidence.clone(), summary.clone()]]),
        ),
        (
            "evidence before the record",
            project(&[&head, &[evidence, summary], &bare]),
        ),
    ];
    // The own record joins the session of the summary, so the two are
    // alternatives: never 24/7, and complete only where the evidence
    // proves it without comparing times.
    for (label, s) in &reports {
        assert_eq!(observed(s), (Some(14), Some(5)), "{label}");
        assert_eq!(exact(s), (None, None), "{label}");
        assert!(has(s, "session_summary_unresolved"), "{label}");
    }
}

/// A cumulative reading of a counter whose start the source did not see.
fn unbased(run: &str, id: &str, at: i64, input: u64, output: u64) -> EventEnvelope {
    support::claude(
        run,
        &format!(
            r#"{{"event_id":"{id}","session_id":"S","model":"claude","ended_at_ms":{at},"uncached_input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{output},"is_cumulative":true,"missing_initial_baseline":true,"start_time_unix_nano":"1"}}"#
        ),
    )
    .remove(0)
}

#[test]
fn each_field_of_a_counter_is_exact_when_its_own_baseline_is_known() {
    let a = run(7);
    let head = [started(&a, "t")];
    // Output starts at zero, input does not.
    let s = project(&[
        &head,
        &[unbased(&a, "r1", 100, 10, 0), unbased(&a, "r2", 200, 15, 5)],
    ]);
    assert_eq!(s.output_tokens, Some(5));
    assert_eq!(s.input_tokens, None);
    assert_eq!(observed(&s), (Some(5), Some(5)));
    // And the mirror case.
    let s = project(&[
        &head,
        &[unbased(&a, "r1", 100, 0, 10), unbased(&a, "r2", 200, 5, 15)],
    ]);
    assert_eq!(s.input_tokens, Some(5));
    assert_eq!(s.output_tokens, None);
}

#[test]
fn a_session_seen_only_in_a_later_turn_changes_no_report() {
    let a = run(8);
    let head = [started(&a, "t")];
    // The first turn names no session; the later one does.
    let first = FIRST.replace(r#""session_id":"S","#, "");
    let result = RESULT.replace(r#""session_id":"S","#, "");
    let prefix = format!("{first}\n{result}\n");
    let whole = format!("{prefix}{TAIL}\n");
    let parse =
        |log: &str, finalize| parse_claude_code_jsonl(&a, "prod", None, finalize, log).unwrap();
    assert!(
        parse(&prefix, false)
            .iter()
            .all(|e| e.source_anchor().is_none())
    );

    let once = temp("late-session-once");
    append(&once, "demo", &a, &head).unwrap();
    append(&once, "demo", &a, &parse(&whole, true)).unwrap();
    let grown = temp("late-session-grown");
    append(&grown, "demo", &a, &head).unwrap();
    append(&grown, "demo", &a, &parse(&prefix, false)).unwrap();
    let report = append(&grown, "demo", &a, &parse(&whole, true)).unwrap();
    assert_eq!(
        report.written, 5,
        "the evidence of the turn, its message, the model and the times, and the tail"
    );
    assert_eq!(
        append(&grown, "demo", &a, &parse(&whole, true))
            .unwrap()
            .written,
        0
    );

    let reports = [
        ("whole file", load(&once)),
        ("grown file", load(&grown)),
        (
            "batches",
            project(&[&head, &parse(&prefix, false), &parse(&whole, true)]),
        ),
    ];
    for (label, s) in &reports {
        assert_eq!(observed(s), (Some(14), Some(5)), "{label}");
        assert_eq!(exact(s), (Some(14), Some(5)), "{label}");
    }
}

/// An OTel record of `run` with the given scope, usage and end time.
fn otel(
    run: &str,
    anchor: &str,
    id: &str,
    tree: bool,
    (input, output): (u64, u64),
    ended: i64,
) -> Vec<EventEnvelope> {
    let line = format!(
        r#"{{"event_id":"{id}","message_id":"{id}","model":"claude","uncached_input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{output},"includes_subagents":{tree},"is_cumulative":false,"ended_at_ms":{ended}}}"#
    );
    log(run, Some(anchor), &[&line])
}

#[test]
fn a_tree_record_smaller_than_its_children_leaves_the_total_unknown() {
    let (parent, child) = (run(11), run(12));
    let head = [
        started(&parent, "t"),
        started_under(&child, Some(&parent), "t"),
    ];
    let s = project(&[
        &head,
        &otel(&parent, "p", "T", true, (10, 2), 2000),
        &otel(&child, "c", "C", false, (15, 3), 1000),
    ]);
    assert_eq!(observed(&s), (Some(15), Some(3)));
    assert_eq!(exact(&s), (None, None));
    assert!(
        s.coverage_warnings
            .iter()
            .any(|w| w.contains("partial_subtree_coverage")),
        "{:?}",
        s.coverage_warnings
    );
}

#[test]
fn a_tree_record_and_the_records_below_it_are_alternatives() {
    let (parent, child) = (run(13), run(14));
    let head = [
        started(&parent, "t"),
        started_under(&child, Some(&parent), "t"),
    ];
    // The tree record states the parent's own usage plus the child's. Times
    // change nothing: the tree record may cover any part of the child.
    for child_ended in [1500, 2500] {
        let s = project(&[
            &head,
            &otel(&parent, "p", "O", false, (10, 2), 1000),
            &otel(&parent, "p", "T", true, (14, 5), 2000),
            &otel(&child, "c", "C", false, (4, 3), child_ended),
        ]);
        assert_eq!(observed(&s), (Some(14), Some(5)), "{child_ended}");
        assert_eq!(exact(&s), (None, None), "{child_ended}");
        assert!(has(&s, "partial_subtree_coverage"), "{child_ended}");
    }
}

/// An OTel record of `run`, with or without a session anchor.
fn record(
    run: &str,
    anchor: Option<&str>,
    id: &str,
    tree: bool,
    (input, output): (u64, u64),
    ended: i64,
) -> Vec<EventEnvelope> {
    let line = format!(
        r#"{{"event_id":"{id}","message_id":"{id}","model":"claude","uncached_input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{output},"includes_subagents":{tree},"is_cumulative":false,"ended_at_ms":{ended}}}"#
    );
    log(run, anchor, &[&line])
}

fn has(s: &TaskSummary, code: &str) -> bool {
    s.coverage_warnings.iter().any(|w| w.contains(code))
}

#[test]
fn each_session_is_resolved_before_sessions_add_up() {
    let a = run(15);
    let head = [started(&a, "t")];
    // S1 states only a tree summary; S2's summary is below its own records.
    let s1 = record(&a, Some("s1"), "T1", true, (100, 20), 1000);
    let s2_tree = record(&a, Some("s2"), "T2", true, (10, 2), 2000);
    let s2_own = record(&a, Some("s2"), "O2", false, (50, 10), 1500);
    for (label, s) in [
        ("in order", project(&[&head, &s1, &s2_tree, &s2_own])),
        ("reversed", project(&[&head, &s2_own, &s2_tree, &s1])),
    ] {
        assert_eq!(observed(&s), (Some(150), Some(30)), "{label}");
        assert_eq!(exact(&s), (None, None), "{label}");
        assert!(has(&s, "session_summary_unresolved"), "{label}");
    }
    // Through the writer, and a reopened cache, the same.
    let root = temp("sessions");
    append(&root, "demo", &a, &head).unwrap();
    for batch in [&s1, &s2_tree, &s2_own] {
        append(&root, "demo", &a, batch).unwrap();
    }
    let s = load(&root);
    assert_eq!(
        (observed(&s), exact(&s)),
        ((Some(150), Some(30)), (None, None))
    );
}

#[test]
fn a_session_summary_and_its_own_records_are_alternatives() {
    let a = run(16);
    let head = [started(&a, "t")];
    let tree = record(&a, Some("s"), "T", true, (10, 2), 10);
    let own = record(&a, Some("s"), "O", false, (10, 2), 500);
    let s = project(&[&head, &tree, &own]);
    assert_eq!(observed(&s), (Some(10), Some(2)));
    assert_eq!(exact(&s), (None, None));
    assert!(has(&s, "session_summary_unresolved"));
    // Distinct summaries add up; the own records are their alternative.
    for (later, expected) in [((0, 0), (10, 2)), ((1, 1), (11, 3)), ((10, 2), (20, 4))] {
        let s = project(&[
            &head,
            &tree,
            &own,
            &record(&a, Some("s"), "T2", true, later, 501),
        ]);
        assert_eq!(exact(&s), (None, None), "{later:?}");
        assert_eq!(
            observed(&s),
            (Some(expected.0), Some(expected.1)),
            "{later:?}"
        );
        assert!(has(&s, "session_summary_unresolved"), "{later:?}");
    }
}

#[test]
fn tree_records_of_several_sessions_and_a_child_are_alternatives() {
    let (parent, child) = (run(23), run(24));
    let head = [
        started(&parent, "t"),
        started_under(&child, Some(&parent), "t"),
    ];
    let early = record(&parent, Some("a"), "T", true, (10, 2), 10);
    let child_request = record(&child, Some("c"), "C", false, (10, 2), 500);
    // The parent's tree records of two sessions add up; the child is their
    // alternative, whatever the times.
    for (later, expected) in [((0, 0), (10, 2)), ((1, 1), (11, 3)), ((10, 2), (20, 4))] {
        let s = project(&[
            &head,
            &early,
            &record(&parent, Some("b"), "T2", true, later, 501),
            &child_request,
        ]);
        assert_eq!(exact(&s), (None, None), "{later:?}");
        assert_eq!(
            observed(&s),
            (Some(expected.0), Some(expected.1)),
            "{later:?}"
        );
        assert!(has(&s, "partial_subtree_coverage"), "{later:?}");
    }
}

#[test]
fn records_without_a_session_keep_a_lower_bound_until_one_is_known() {
    let a = run(17);
    let head = [started(&a, "t")];
    // Neither record names its session: the summary may or may not cover
    // the own record.
    let s = project(&[
        &head,
        &record(&a, None, "O", false, (3, 3), 1),
        &record(&a, None, "T", true, (8, 8), 2),
    ]);
    assert_eq!(observed(&s), (Some(8), Some(8)));
    assert_eq!(exact(&s), (None, None));
    assert!(has(&s, "session_summary_unresolved"));
    // With anchors the evidence decides: in one session the two are
    // alternatives, in two sessions they add up.
    let same = project(&[
        &head,
        &record(&a, Some("s"), "O", false, (3, 3), 1),
        &record(&a, Some("s"), "T", true, (8, 8), 2),
    ]);
    assert_eq!(
        (observed(&same), exact(&same)),
        ((Some(8), Some(8)), (None, None))
    );
    let apart = project(&[
        &head,
        &record(&a, Some("s"), "O", false, (3, 3), 1),
        &record(&a, Some("u"), "T", true, (8, 8), 2),
    ]);
    assert_eq!(exact(&apart), (Some(11), Some(11)));
    // One anchored session beside an unanchored record: unresolved too.
    let mixed = project(&[
        &head,
        &record(&a, None, "O", false, (3, 3), 1),
        &record(&a, Some("u"), "T", true, (8, 8), 2),
    ]);
    assert_eq!(
        (observed(&mixed), exact(&mixed)),
        ((Some(8), Some(8)), (None, None))
    );
}

#[test]
fn independent_tree_records_add_up_however_their_sessions_are_named() {
    let a = run(25);
    let head = [started(&a, "t")];
    // Two tree records of distinct events: no own record they could share,
    // so they add up whichever sessions they belong to.
    for (first, second) in [
        (None, None),
        (Some("s"), None),
        (None, Some("s")),
        (Some("s"), Some("s")),
        (Some("s"), Some("u")),
    ] {
        let s = project(&[
            &head,
            &record(&a, first, "T1", true, (3, 3), 1),
            &record(&a, second, "T2", true, (8, 8), 2),
        ]);
        let label = format!("{first:?} {second:?}");
        assert_eq!(exact(&s), (Some(11), Some(11)), "{label}");
        assert!(!has(&s, "unresolved"), "{label}: {:?}", s.coverage_warnings);
    }
}

/// `run_ended` of `run` at `at` with a usage summary of `scope`.
fn ended(run: &str, at: i64, tree: bool, (input, output): (u64, u64)) -> EventEnvelope {
    use agent_run_tracker::schema::{
        Completeness, EVENT_SCHEMA_VERSION, MetricMode, MetricScope, Provenance, RunStatus,
    };
    let summary = format!(
        r#"{{"input_tokens":{input},"cache_read_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":{output}}}"#
    );
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: format!("art_cli:{run}:run_ended"),
        native_event_id: None,
        run_id: run.to_owned(),
        recorded_at_ms: Some(at),
        payload: EventPayload::RunEnded {
            status: RunStatus::Succeeded,
            ended_at_ms: at,
            run_wall_time_ms: u64::try_from(at - 1).unwrap(),
            known_wait_time_ms: None,
            usage_summary: Some(serde_json::from_str(&summary).unwrap()),
            raw_usage: None,
            cost_usd: None,
            cost_basis: None,
            provenance: Provenance {
                source: "art_cli".to_owned(),
                producer_instance_id: run.to_owned(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: if tree {
                    MetricScope::RunTree
                } else {
                    MetricScope::RunSelf
                },
                completeness: Completeness::Complete,
                gap_reason: None,
                adapter_version: "test".to_owned(),
            },
        },
    }
}

#[test]
fn a_run_summary_states_usage_as_of_the_end_of_its_run() {
    let (parent, child) = (run(26), run(27));
    let head = [
        started(&parent, "t"),
        started_under(&child, Some(&parent), "t"),
    ];
    // Parent and child each state 10/2, as a record or as a run summary.
    let parent_tree = |summary: bool| {
        if summary {
            vec![ended(&parent, 3000, true, (10, 2))]
        } else {
            record(&parent, Some("p"), "T", true, (10, 2), 3000)
        }
    };
    let child_usage = |summary: bool| {
        if summary {
            vec![ended(&child, 2000, false, (10, 2))]
        } else {
            record(&child, Some("c"), "C", false, (10, 2), 2000)
        }
    };
    for parent_summary in [false, true] {
        // Alone, the parent's tree is what it states.
        let alone = project(&[&head, &parent_tree(parent_summary)]);
        assert_eq!(exact(&alone), (Some(10), Some(2)), "{parent_summary}");
        for child_summary in [false, true] {
            let label = format!("parent summary {parent_summary}, child summary {child_summary}");
            // The child may or may not be inside the parent's tree.
            let s = project(&[
                &head,
                &parent_tree(parent_summary),
                &child_usage(child_summary),
            ]);
            assert_eq!(observed(&s), (Some(10), Some(2)), "{label}");
            assert_eq!(exact(&s), (None, None), "{label}");
        }
    }
    // A run_self summary stands for the records of its Run.
    let own = record(&child, Some("c"), "C", false, (4, 1), 2000);
    let s = project(&[&head, &own, &[ended(&child, 3000, false, (10, 2))]]);
    assert_eq!(exact(&s), (Some(10), Some(2)));
    // A record that ended after the summary contradicts it.
    let late = record(&child, Some("c"), "L", false, (4, 1), 4000);
    let s = project(&[&head, &late, &[ended(&child, 3000, false, (10, 2))]]);
    assert_eq!(
        (observed(&s), exact(&s)),
        ((Some(10), Some(2)), (None, None))
    );
    assert!(
        has(&s, "run_summary_unresolved"),
        "{:?}",
        s.coverage_warnings
    );
}

#[test]
fn a_record_that_states_no_tokens_never_hides_a_run_summary() {
    let a = run(28);
    let head = [started(&a, "t")];
    let summary = [ended(&a, 5000, false, (7, 2))];
    let alone = project(&[&head, &summary]);
    assert_eq!(exact(&alone), (Some(7), Some(2)));
    // A summary that states only its cost, ended before the Run.
    let cost = requests(log(
        &a,
        None,
        &[
            r#"{"type":"result","uuid":"R5","session_id":"S","written_at":"2026-12-03T12:00:01.000Z","duration_ms":10,"total_cost_usd":2}"#,
        ],
    ));
    for (label, s) in [
        ("cost after", project(&[&head, &summary, &cost])),
        ("cost before", project(&[&head, &cost, &summary])),
    ] {
        assert_eq!(exact(&s), (Some(7), Some(2)), "{label}");
        // A running total of a call whose start is unknown proves no cost
        // of its own beyond zero.
        assert_eq!(s.observed_estimated_cost_usd, Some(0.0), "{label}");
        assert_eq!(s.estimated_cost_usd, None, "{label}");
    }
    // Records that state more than the summary contradict it.
    let more = record(&a, Some("s"), "O", false, (10, 2), 4000);
    let s = project(&[&head, &summary, &more]);
    // Input contradicts; output agrees.
    assert_eq!(exact(&s), (None, Some(2)));
    assert_eq!(observed(&s), (Some(10), Some(2)));
    assert!(
        has(&s, "coverage_bounds_conflict"),
        "{:?}",
        s.coverage_warnings
    );
}

/// One record of a generated scenario.
#[derive(Clone, Debug)]
struct Generated {
    child: bool,
    tree: bool,
    anchor: Option<&'static str>,
    usage: (u64, u64),
    ended: i64,
}

fn generated_report(
    parent: &str,
    child: &str,
    records: &[Generated],
    extra: &[EventEnvelope],
) -> TaskSummary {
    let head = [
        started(parent, "t"),
        started_under(child, Some(parent), "t"),
    ];
    let mut events: Vec<EventEnvelope> = Vec::new();
    for (k, r) in records.iter().enumerate() {
        let run = if r.child { child } else { parent };
        events.extend(record(
            run,
            r.anchor,
            &format!("G{k}"),
            r.tree,
            r.usage,
            r.ended,
        ));
    }
    project(&[&head, &events, extra])
}

#[test]
fn more_evidence_never_lowers_what_is_observed() {
    let (parent, child) = (run(29), run(30));
    let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
    let mut next = |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    let anchors = [None, Some("s"), Some("u")];
    let cost = requests(log(
        &parent,
        None,
        &[
            r#"{"type":"result","uuid":"RC","session_id":"S","written_at":"2026-12-03T12:00:01.000Z","duration_ms":10,"total_cost_usd":1}"#,
        ],
    ));
    let at_most = |before: &TaskSummary, after: &TaskSummary, label: &str| {
        for (b, a) in [
            (before.observed_input_tokens, after.observed_input_tokens),
            (before.observed_output_tokens, after.observed_output_tokens),
        ] {
            assert!(
                b.unwrap_or(0) <= a.unwrap_or(0),
                "{label}: {before:?} -> {after:?}"
            );
        }
        for (exact, observed) in [
            (after.input_tokens, after.observed_input_tokens),
            (after.output_tokens, after.observed_output_tokens),
        ] {
            assert!(
                exact.is_none_or(|e| Some(e) >= observed),
                "{label}: {after:?}"
            );
        }
    };
    for case in 0..120 {
        let mut records: Vec<Generated> = (0..1 + next(5))
            .map(|_| Generated {
                child: next(3) == 0,
                tree: next(2) == 0,
                anchor: anchors[next(3) as usize],
                usage: (next(6), next(4)),
                ended: 1 + 100 * next(6) as i64,
            })
            .collect();
        let before = generated_report(&parent, &child, &records, &[]);
        // One more record.
        let mut more = records.clone();
        more.push(Generated {
            child: next(3) == 0,
            tree: next(2) == 0,
            anchor: anchors[next(3) as usize],
            usage: (next(6), next(4)),
            ended: 1 + 100 * next(6) as i64,
        });
        let label = format!("case {case}: {records:?} + {:?}", more.last());
        at_most(
            &before,
            &generated_report(&parent, &child, &more, &[]),
            &label,
        );
        // An anchor for a record that had none.
        if let Some(k) = records.iter().position(|r| r.anchor.is_none()) {
            records[k].anchor = anchors[1 + next(2) as usize];
            let label = format!("case {case}: anchored {k} in {records:?}");
            at_most(
                &before,
                &generated_report(&parent, &child, &records, &[]),
                &label,
            );
            records[k].anchor = None;
        }
        // A summary that states only its cost.
        let label = format!("case {case}: cost beside {records:?}");
        at_most(
            &before,
            &generated_report(&parent, &child, &records, &cost),
            &label,
        );
    }
}

/// A cumulative OTel reading of `run` in session `anchor`.
fn reading_at(
    run: &str,
    anchor: &str,
    id: &str,
    (input, output): (u64, u64),
    at: i64,
) -> Vec<EventEnvelope> {
    let line = format!(
        r#"{{"event_id":"{id}","model":"claude","ended_at_ms":{at},"uncached_input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{output},"is_cumulative":true,"start_time_unix_nano":"1"}}"#
    );
    log(run, Some(anchor), &[&line])
}

#[test]
fn a_counter_share_and_a_summary_are_alternatives() {
    let (parent, child) = (run(34), run(35));
    let head = [
        started(&parent, "t"),
        started_under(&child, Some(&parent), "t"),
    ];
    // The summary at 100 ms; the counter read 0 at 20 ms and 10/2 at 200 ms,
    // in the same Run or in a child. However the readings fall in time, the
    // growth may be inside the summary: the two are alternatives, and an
    // equal reading at 80 ms changes nothing.
    for counter_run in [&parent, &child] {
        let tree = record(&parent, Some("s"), "T", true, (10, 2), 100);
        let first = reading_at(counter_run, "s", "r0", (0, 0), 20);
        let late = reading_at(counter_run, "s", "r2", (10, 2), 200);
        let early = reading_at(counter_run, "s", "r1", (10, 2), 80);
        for s in [
            project(&[&head, &tree, &first, &late]),
            project(&[&head, &tree, &first, &early, &late]),
        ] {
            assert_eq!(exact(&s), (None, None), "{counter_run}");
            assert_eq!(observed(&s), (Some(10), Some(2)), "{counter_run}");
        }
    }
    // Both pieces of evidence in the child, and the parent states the same
    // value in its tree: never twice.
    let tree = record(&child, Some("s"), "T", true, (10, 2), 100);
    let first = reading_at(&child, "s", "r0", (0, 0), 20);
    let late = reading_at(&child, "s", "r2", (10, 2), 200);
    let early = reading_at(&child, "s", "r1", (10, 2), 80);
    let parent_tree = record(&parent, Some("p"), "P", true, (10, 2), 300);
    for s in [
        project(&[&head, &tree, &first, &late, &parent_tree]),
        project(&[&head, &tree, &first, &early, &late, &parent_tree]),
        project(&[
            &head,
            &tree,
            &first,
            &late,
            &[ended(&parent, 300, true, (10, 2))],
        ]),
    ] {
        assert_eq!(observed(&s), (Some(10), Some(2)));
        assert_eq!(exact(&s), (None, None));
    }
}

#[test]
fn a_reading_that_omits_a_field_changes_no_other_field() {
    let a = run(60);
    let head = [started(&a, "t")];
    // The summary at 100 ms states 10/0; the counter read 0/0, then an input
    // of 0 without an output, then an input of 10. The share and the
    // summary are alternatives, whatever the output says.
    let tree = record(&a, Some("s"), "T", true, (10, 0), 100);
    let first = reading_at(&a, "s", "r0", (0, 0), 20);
    let middle = log(
        &a,
        Some("s"),
        &[
            r#"{"event_id":"r1","model":"claude","ended_at_ms":120,"uncached_input_tokens":0,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"is_cumulative":true,"start_time_unix_nano":"1"}"#,
        ],
    );
    for output in [0, 3] {
        let late = reading_at(&a, "s", "r2", (10, output), 200);
        let s = project(&[&head, &tree, &first, &middle, &late]);
        assert_eq!(observed(&s).0, Some(10), "output {output}");
        assert_eq!(s.input_tokens, None, "output {output}");
    }
}

#[test]
fn a_zero_summary_changes_nothing() {
    let (parent, child) = (run(36), run(37));
    let head = [
        started(&parent, "t"),
        started_under(&child, Some(&parent), "t"),
    ];
    let parent_tree = record(&parent, Some("p"), "P", true, (10, 2), 300);
    let child_tree = record(&child, Some("c"), "C", true, (10, 2), 200);
    let base = project(&[&head, &parent_tree, &child_tree]);
    assert_eq!(observed(&base), (Some(10), Some(2)));
    assert_eq!(exact(&base), (None, None));
    for at in [150, 500] {
        let zero = record(&child, Some("c"), "Z", true, (0, 0), at);
        let s = project(&[&head, &parent_tree, &child_tree, &zero]);
        assert_eq!(
            (observed(&s), exact(&s)),
            (observed(&base), exact(&base)),
            "{at}"
        );
    }
}

#[test]
fn a_field_a_request_does_not_state_is_never_taken_as_zero() {
    let a = run(38);
    let head = [started(&a, "t")];
    let tree = record(&a, Some("s"), "T", true, (10, 2), 20);
    let silent = log(
        &a,
        Some("s"),
        &[
            r#"{"event_id":"O","message_id":"O","model":"claude","output_tokens":0,"includes_subagents":false,"is_cumulative":false,"ended_at_ms":100}"#,
        ],
    );
    // An omitted input, an explicit zero, a positive input: the summary and
    // the request are alternatives, and a later zero summary resolves none.
    for (label, own, input) in [
        ("omitted", silent, 10),
        ("zero", record(&a, Some("s"), "O", false, (0, 0), 100), 10),
        ("seven", record(&a, Some("s"), "O", false, (7, 0), 100), 10),
    ] {
        for extra in [vec![], record(&a, Some("s"), "Z", true, (0, 0), 501)] {
            let s = project(&[&head, &tree, &own, &extra]);
            assert_eq!(exact(&s), (None, None), "{label}");
            assert_eq!(observed(&s), (Some(input), Some(2)), "{label}");
        }
    }
}

#[test]
fn a_summary_and_a_request_add_up_only_in_distinct_sessions() {
    let a = run(39);
    let head = [started(&a, "t")];
    for (tree_anchor, own_anchor, expected) in [
        (None, None, ((10, 2), None)),
        (Some("s"), None, ((10, 2), None)),
        (None, Some("s"), ((10, 2), None)),
        (Some("s"), Some("s"), ((10, 2), None)),
        (Some("s"), Some("u"), ((20, 4), Some((20, 4)))),
    ] {
        let s = project(&[
            &head,
            &record(&a, tree_anchor, "T", true, (10, 2), 10),
            &record(&a, own_anchor, "O", false, (10, 2), 500),
        ]);
        let label = format!("{tree_anchor:?} {own_anchor:?}");
        assert_eq!(
            observed(&s),
            (Some(expected.0.0), Some(expected.0.1)),
            "{label}"
        );
        assert_eq!(s.input_tokens.zip(s.output_tokens), expected.1, "{label}");
    }
}

#[test]
fn an_independent_session_adds_beside_another_sessions_summary() {
    let (parent, child) = (run(40), run(41));
    let head = [
        started(&parent, "t"),
        started_under(&child, Some(&parent), "t"),
    ];
    let tree = record(&parent, Some("s1"), "T", true, (5, 2), 300);
    let child_request = record(&child, Some("s1"), "C", false, (5, 2), 200);
    let s = project(&[&head, &tree, &child_request]);
    assert_eq!(
        (observed(&s), exact(&s)),
        ((Some(5), Some(2)), (None, None))
    );
    // S2 adds on both sides of the alternative.
    for at in [10, 500] {
        let other = record(&parent, Some("s2"), "O", false, (100, 20), at);
        let s = project(&[&head, &tree, &child_request, &other]);
        assert_eq!(observed(&s), (Some(105), Some(22)), "{at}");
        assert_eq!(exact(&s), (None, None), "{at}");
    }
}

#[test]
fn equal_readings_and_zero_summaries_never_lower_what_is_observed() {
    let (parent, child) = (run(42), run(43));
    let head = [
        started(&parent, "t"),
        started_under(&child, Some(&parent), "t"),
    ];
    let mut state: u64 = 0x2545_F491_4F6C_DD1D;
    let mut next = |bound: u64| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state % bound
    };
    for case in 0..200 {
        // Tree records of the parent, and a counter of the parent or child.
        let mut events: Vec<EventEnvelope> = Vec::new();
        for k in 0..1 + next(3) {
            let anchor = ["s", "u"][next(2) as usize];
            events.extend(record(
                &parent,
                Some(anchor),
                &format!("T{k}"),
                true,
                (next(20), next(5)),
                1 + 50 * next(10) as i64,
            ));
        }
        let counter_run = if next(2) == 0 { &parent } else { &child };
        let mut values: Vec<(u64, u64, i64)> = Vec::new();
        let (mut input, mut output) = (0, 0);
        for k in 0..1 + next(4) {
            input += next(8);
            output += next(3);
            let at = 1 + 60 * k as i64 + next(50) as i64;
            values.push((input, output, at));
            events.extend(reading_at(
                counter_run,
                "s",
                &format!("R{k}"),
                (input, output),
                at,
            ));
        }
        let before = project(&[&head, &events]);
        let check = |after: &TaskSummary, label: &str| {
            for (b, a) in [
                (before.observed_input_tokens, after.observed_input_tokens),
                (before.observed_output_tokens, after.observed_output_tokens),
            ] {
                assert!(
                    b.unwrap_or(0) <= a.unwrap_or(0),
                    "case {case} {label}: {before:?} -> {after:?}"
                );
            }
        };
        // A compatible equal reading: after the reading of the previous
        // value, no later than the reading of its own.
        let k = next(values.len() as u64) as usize;
        let (i, o, at) = values[k];
        let previous = k.checked_sub(1).map_or(0, |p| values[p].2);
        let equal_at = previous + 1 + next((at - previous) as u64) as i64;
        let equal = reading_at(counter_run, "s", "E", (i, o), equal_at);
        check(&project(&[&head, &events, &equal]), "equal reading");
        // A zero summary anywhere.
        let zero = record(
            &parent,
            Some(["s", "u"][next(2) as usize]),
            "Z",
            true,
            (0, 0),
            1 + 50 * next(12) as i64,
        );
        check(&project(&[&head, &events, &zero]), "zero summary");
    }
}

#[test]
fn each_metric_is_covered_by_its_own_evidence() {
    let (parent, child) = (run(44), run(45));
    let head = [
        started(&parent, "t"),
        started_under(&child, Some(&parent), "t"),
    ];
    // The parent's request states its cost.
    let parent_request = log(
        &parent,
        Some("p"),
        &[
            r#"{"event_id":"P","message_id":"P","model":"claude","uncached_input_tokens":2,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":1,"includes_subagents":false,"is_cumulative":false,"ended_at_ms":100,"estimated_cost_usd":0.5}"#,
        ],
    );
    let child_line = result_line("CR", 5, Some((5, 1)), &[("m", 5, 1, 2.0)])
        .replace(r#""written_at""#, r#""duration_api_ms":17,"written_at""#);
    let child_result = requests(log(&child, None, &[&child_line]));
    let metrics = |s: &TaskSummary| {
        (
            observed(s),
            s.observed_estimated_cost_usd,
            s.estimated_cost_usd,
            s.run_api_duration_ms,
        )
    };
    let alone = project(&[&head, &parent_request, &child_result]);
    assert_eq!(exact(&alone), (Some(7), Some(2)));
    assert_eq!(
        metrics(&alone),
        ((Some(7), Some(2)), Some(2.5), Some(2.5), Some(17))
    );
    // A token summary of the parent's tree states no cost or API duration:
    // the child's stay. Its tokens may cover any part of the child's.
    let tokens = [ended(&parent, 1_900_000_000_000, true, (7, 2))];
    let s = project(&[&head, &parent_request, &child_result, &tokens]);
    assert_eq!(metrics(&s), metrics(&alone));
    assert_eq!(exact(&s), (None, None));
    // A request without a cost leaves the estimate incomplete.
    let unpriced = record(&parent, Some("p"), "Q", false, (1, 1), 150);
    let s = project(&[&head, &parent_request, &child_result, &unpriced]);
    assert_eq!(
        (s.observed_estimated_cost_usd, s.estimated_cost_usd),
        (Some(2.5), None)
    );

    // A tree cost of the parent may cover the child's cost, with or without
    // the parent's tokens: the two are alternatives, never $3.
    let (parent, child) = (run(46), run(47));
    let head = [
        started(&parent, "t"),
        started_under(&child, Some(&parent), "t"),
    ];
    let cost_of = |run: &str, uuid: &str, entry: &str| {
        requests(log(
            run,
            None,
            &[&format!(
                r#"{{"type":"result","uuid":"{uuid}","session_id":"S","model_usage_since_last_result":{{"m":{{{entry}}}}}}}"#
            )],
        ))
    };
    let parent_cost = cost_of(&parent, "PR", r#""costUSD":2"#);
    let parent_tokens = cost_of(
        &parent,
        "PR",
        r#""inputTokens":7,"cacheReadInputTokens":0,"cacheCreationInputTokens":0,"outputTokens":2,"costUSD":2"#,
    );
    let child_cost = cost_of(&child, "CC", r#""costUSD":1"#);
    for s in [
        project(&[&head, &parent_cost, &child_cost]),
        project(&[&head, &parent_cost, &parent_tokens, &child_cost]),
    ] {
        assert_eq!(s.observed_estimated_cost_usd, Some(2.0));
        assert_eq!(s.estimated_cost_usd, None);
    }
    // Alone, the parent's tree cost is complete.
    let alone = project(&[&head, &parent_cost]);
    assert_eq!(alone.estimated_cost_usd, Some(2.0));

    // In one session, a tree record that states no cost leaves the cost of
    // the request it may include as a lower bound.
    let a = run(48);
    let head = [started(&a, "t")];
    let own = log(
        &a,
        Some("s"),
        &[
            r#"{"event_id":"O","message_id":"O","model":"claude","uncached_input_tokens":2,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":1,"includes_subagents":false,"is_cumulative":false,"ended_at_ms":10,"estimated_cost_usd":1.75}"#,
        ],
    );
    let tree = record(&a, Some("s"), "T", true, (2, 1), 20);
    for (label, s) in [
        ("tree after", project(&[&head, &own, &tree])),
        ("tree before", project(&[&head, &tree, &own])),
    ] {
        assert_eq!(observed(&s), (Some(2), Some(1)), "{label}");
        assert_eq!(s.observed_estimated_cost_usd, Some(1.75), "{label}");
        assert_eq!(s.estimated_cost_usd, None, "{label}");
    }
}

/// A stream summary of the current Claude Code: the turn's top-level loop,
/// and per model the usage and cost since the previous summary, subagents
/// included.
fn result_line(
    uuid: &str,
    second: u32,
    turn: Option<(u64, u64)>,
    models: &[(&str, u64, u64, f64)],
) -> String {
    let mut fields = vec![
        format!(r#""type":"result","uuid":"{uuid}","session_id":"S""#),
        format!(r#""written_at":"2026-12-03T12:00:{second:02}.000Z""#),
    ];
    if let Some((input, output)) = turn {
        fields.push(format!(
            r#""usage":{{"input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{output}}}"#
        ));
    }
    if !models.is_empty() {
        let entries: Vec<String> = models
            .iter()
            .map(|(model, input, output, cost)| {
                format!(
                    r#""{model}":{{"inputTokens":{input},"cacheReadInputTokens":0,"cacheCreationInputTokens":0,"outputTokens":{output},"costUSD":{cost}}}"#
                )
            })
            .collect();
        fields.push(format!(
            r#""model_usage_since_last_result":{{{}}}"#,
            entries.join(",")
        ));
    }
    format!("{{{}}}", fields.join(","))
}

/// The same summary as an older Claude Code writes it: only running totals.
fn cumulative_line(
    uuid: &str,
    second: u32,
    turn: Option<(u64, u64)>,
    models: &[(&str, u64, u64, f64)],
) -> String {
    result_line(uuid, second, turn, models).replace("model_usage_since_last_result", "modelUsage")
}

#[test]
fn a_turn_is_inside_the_model_usage_of_its_result() {
    let a = run(50);
    let head = [started(&a, "t")];
    // The top-level loop used 5/1; with its subagents, the call used 12/2.
    let line = result_line("R1", 5, Some((5, 1)), &[("m", 12, 2, 3.0)]);
    let records = requests(log(&a, None, &[&line]));
    let root = temp("turn-in-model");
    append(&root, "demo", &a, &head).unwrap();
    append(&root, "demo", &a, &records).unwrap();
    for (label, s) in [
        ("projected", project(&[&head, &records])),
        ("loaded", load(&root)),
    ] {
        assert_eq!(exact(&s), (Some(12), Some(2)), "{label}");
        assert_eq!(s.estimated_cost_usd, Some(3.0), "{label}");
        assert_eq!(s.observed_estimated_cost_usd, Some(3.0), "{label}");
        assert!(!has(&s, "conflict"), "{label}: {:?}", s.coverage_warnings);
    }
    let _ = std::fs::remove_dir_all(&root);

    // Without the delta, the running totals of the call are readings of a
    // counter whose start is unknown: they prove the turn and no more.
    let older = requests(log(
        &a,
        None,
        &[&cumulative_line(
            "R1",
            5,
            Some((5, 1)),
            &[("m", 12, 2, 3.0)],
        )],
    ));
    let root = temp("turn-in-total");
    append(&root, "demo", &a, &head).unwrap();
    append(&root, "demo", &a, &older).unwrap();
    for (label, s) in [
        ("projected", project(&[&head, &older])),
        ("loaded", load(&root)),
    ] {
        assert_eq!(exact(&s), (None, None), "{label}");
        assert_eq!(observed(&s), (Some(5), Some(1)), "{label}");
        assert_eq!(s.estimated_cost_usd, None, "{label}");
        assert_eq!(s.observed_estimated_cost_usd, Some(0.0), "{label}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn running_totals_of_one_session_count_once() {
    let a = run(51);
    let head = [started(&a, "t")];
    // Two summaries of one session: the totals grow from 5/1 and $1 to
    // 12/2 and $3.
    let totals = requests(log(
        &a,
        None,
        &[
            &cumulative_line("R1", 1, None, &[("m", 5, 1, 1.0)]),
            &cumulative_line("R2", 2, None, &[("m", 12, 2, 3.0)]),
        ],
    ));
    let s = project(&[&head, &totals]);
    // The growth between them is proven; the first total may include usage
    // of an earlier process.
    assert_eq!(exact(&s), (None, None));
    assert_eq!(observed(&s), (Some(7), Some(1)));
    assert_eq!(s.estimated_cost_usd, None);
    let cost = s.observed_estimated_cost_usd.unwrap();
    assert!((cost - 2.0).abs() < 1e-8 && cost <= 2.0, "{cost}");

    // The deltas of the current Claude Code add up exactly.
    let deltas = requests(log(
        &a,
        None,
        &[
            &result_line("R1", 1, None, &[("m", 5, 1, 1.0)]),
            &result_line("R2", 2, None, &[("m", 7, 1, 2.0)]),
        ],
    ));
    let s = project(&[&head, &deltas]);
    assert_eq!(exact(&s), (Some(12), Some(2)));
    assert_eq!(s.estimated_cost_usd, Some(3.0));
}

#[test]
fn disclosures_of_one_fact_merge_field_by_field() {
    let a = run(52);
    let head = [started(&a, "t")];
    let copy = |entry: &str| {
        requests(log(
            &a,
            None,
            &[&format!(
                r#"{{"type":"result","uuid":"R1","session_id":"S","model_usage_since_last_result":{{"m":{{{entry}}}}}}}"#
            )],
        ))
    };
    // The cost first, the input later, and an explicit zero output last.
    let cost = copy(r#""costUSD":2"#);
    let input = copy(r#""inputTokens":5"#);
    let output = copy(r#""outputTokens":0"#);
    for (label, order) in [
        ("cost first", vec![&cost, &input, &output]),
        ("output first", vec![&output, &input, &cost]),
    ] {
        let root = temp("fact-fields");
        append(&root, "demo", &a, &head).unwrap();
        for batch in &order {
            append(&root, "demo", &a, batch).unwrap_or_else(|err| panic!("{label}: {err}"));
        }
        for (how, s) in [
            ("loaded", load(&root)),
            ("projected", {
                let mut batches: Vec<&[EventEnvelope]> = vec![&head];
                batches.extend(order.iter().map(|b| b.as_slice()));
                project(&batches)
            }),
        ] {
            assert_eq!(s.estimated_cost_usd, Some(2.0), "{label} {how}");
            assert_eq!(s.observed_input_tokens, Some(5), "{label} {how}");
            assert_eq!(s.output_tokens, Some(0), "{label} {how}");
            assert!(
                !has(&s, "conflict"),
                "{label} {how}: {:?}",
                s.coverage_warnings
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }
    // A copy that states another input conflicts on that field only.
    let other = copy(r#""inputTokens":6,"outputTokens":0"#);
    let root = temp("fact-conflict");
    append(&root, "demo", &a, &head).unwrap();
    append(&root, "demo", &a, &input).unwrap();
    let err = append(&root, "demo", &a, &other).unwrap_err();
    assert!(err.contains("fact_disclosure_conflict"), "{err}");
    let s = project(&[&head, &input, &other, &cost]);
    assert_eq!(s.observed_input_tokens, Some(6));
    assert_eq!(s.estimated_cost_usd, Some(2.0));
    assert!(
        has(&s, "fact_disclosure_conflict"),
        "{:?}",
        s.coverage_warnings
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn copies_that_state_more_or_fewer_times_describe_the_same_facts() {
    let a = run(53);
    let head = [started(&a, "t")];
    // Both copies state the time, the duration and the cost; the second
    // also states the API duration and the usage.
    let brief = r#"{"type":"result","uuid":"R4","session_id":"S","written_at":"2026-12-03T12:00:05.000Z","duration_ms":5000,"model_usage_since_last_result":{"m":{"costUSD":2}}}"#;
    let full = r#"{"type":"result","uuid":"R4","session_id":"S","written_at":"2026-12-03T12:00:05.000Z","duration_ms":5000,"duration_api_ms":17,"usage":{"input_tokens":11,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":1},"model_usage_since_last_result":{"m":{"inputTokens":11,"cacheReadInputTokens":0,"cacheCreationInputTokens":0,"outputTokens":1,"costUSD":2}}}"#;
    let copy = |line: &str| requests(log(&a, None, &[line]));
    for (label, copies) in [
        ("brief first", vec![copy(brief), copy(full)]),
        ("full first", vec![copy(full), copy(brief)]),
        (
            "replayed",
            vec![copy(brief), copy(full), copy(brief), copy(full)],
        ),
    ] {
        let check = |s: &TaskSummary, how: &str| {
            assert_eq!(exact(s), (Some(11), Some(1)), "{label} {how}");
            assert_eq!(s.estimated_cost_usd, Some(2.0), "{label} {how}");
            assert_eq!(s.run_api_duration_ms, Some(17), "{label} {how}");
            assert!(
                !has(s, "missing_timestamp"),
                "{label} {how}: {:?}",
                s.coverage_warnings
            );
        };
        let batches: Vec<&[EventEnvelope]> = std::iter::once(&head[..])
            .chain(copies.iter().map(Vec::as_slice))
            .collect();
        check(&project(&batches), "batches");
        check(&project(&[&head, &copies.concat()]), "together");
        let root = temp("fact-time-copies");
        append(&root, "demo", &a, &head).unwrap();
        for batch in &copies {
            append(&root, "demo", &a, batch).unwrap_or_else(|err| panic!("{label}: {err}"));
        }
        check(&load(&root), "written");
        let _ = std::fs::remove_dir_all(&root);
    }
    // A copy that states a different API duration still conflicts.
    let other = r#"{"type":"result","uuid":"R4","session_id":"S","written_at":"2026-12-03T12:00:05.000Z","duration_api_ms":18}"#;
    let root = temp("fact-time-conflict");
    append(&root, "demo", &a, &head).unwrap();
    append(&root, "demo", &a, &copy(full)).unwrap();
    let err = append(&root, "demo", &a, &copy(other)).unwrap_err();
    assert!(err.contains("fact_disclosure_conflict"), "{err}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_summary_that_states_only_its_times_is_metadata() {
    let a = run(54);
    let head = [started(&a, "t")];
    let line = r#"{"type":"result","uuid":"R7","session_id":"S","written_at":"2026-12-03T12:00:05.000Z","duration_ms":1000,"duration_api_ms":17}"#;
    let records = requests(log(&a, None, &[line]));
    assert_eq!(records.len(), 1, "one time record");
    let root = temp("times-only");
    append(&root, "demo", &a, &head).unwrap();
    assert_eq!(append(&root, "demo", &a, &records).unwrap().written, 1);
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.load_repo_dir(&support::repo_dir(&root, "demo")).unwrap();
    let s = db.task_summary("t").unwrap();
    assert_eq!(s.run_api_duration_ms, Some(17));
    assert_eq!(s.observed_run_api_duration_ms, Some(17));
    assert_eq!(observed(&s), (None, None));
    assert_eq!(s.run_level_usage_summaries, 0);
    assert_eq!(db.global_summary().unwrap().total_requests, 0);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn api_durations_of_one_stream_are_complete_only_once() {
    let a = run(55);
    let head = [started(&a, "t")];
    let time = |uuid: &str, session: &str, api: u64| {
        format!(
            r#"{{"type":"result","uuid":"{uuid}","session_id":"{session}","written_at":"2026-12-03T12:00:05.000Z","duration_api_ms":{api}}}"#
        )
    };
    // Upstream does not say whether two summaries of one session state
    // disjoint durations or one running total.
    let one = project(&[
        &head,
        &requests(log(&a, None, &[&time("R1", "S", 10), &time("R2", "S", 17)])),
    ]);
    assert_eq!(one.observed_run_api_duration_ms, Some(17));
    assert_eq!(one.run_api_duration_ms, None);
    // Two sessions are two streams.
    let two = project(&[
        &head,
        &requests(log(&a, None, &[&time("R1", "S", 10)])),
        &requests(log(&a, None, &[&time("R2", "T", 17)])),
    ]);
    assert_eq!(two.observed_run_api_duration_ms, Some(27));
    assert_eq!(two.run_api_duration_ms, Some(27));
}

#[test]
fn a_summary_without_tokens_changes_no_request_count() {
    let a = run(56);
    let head = [started(&a, "t")];
    let request = log(
        &a,
        Some("s"),
        &[
            r#"{"event_id":"Q","message_id":"Q","model":"claude","uncached_input_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":1,"includes_subagents":false,"is_cumulative":false,"started_at_ms":1,"ended_at_ms":5}"#,
        ],
    );
    let summarize = |batches: &[&[EventEnvelope]]| {
        let mut db = TelemetryDb::open_in_memory().unwrap();
        for batch in batches {
            db.ingest_events(batch).unwrap();
        }
        let task = db.task_summary("t").unwrap();
        let global = db.global_summary().unwrap();
        (
            task.single_model_requests,
            task.run_level_usage_summaries,
            task.cumulative_turn_snapshots,
            task.request_count_known,
            task.request_latency_known,
            task.effort_distribution.clone(),
            global.total_requests,
            global.model_effort_requests.clone(),
            exact(&task),
        )
    };
    let alone = summarize(&[&head, &request]);
    // A model entry that states only its cost, and an empty usage beside
    // the cost of the call.
    for line in [
        r#"{"type":"result","uuid":"R1","session_id":"S","modelUsage":{"m":{"costUSD":2}}}"#,
        r#"{"type":"result","uuid":"R2","session_id":"S","usage":{},"total_cost_usd":2}"#,
    ] {
        let summary = requests(log(&a, None, &[line]));
        assert_eq!(summarize(&[&head, &request, &summary]), alone, "{line}");
    }
}

#[test]
fn summary_records_state_exactly_what_their_identity_names() {
    use agent_run_tracker::rules::record_violations;
    let a = run(57);
    let line = result_line("R2", 5, Some((11, 1)), &[("a", 11, 1, 2.0)])
        .replace(r#""written_at""#, r#""duration_ms":5000,"written_at""#);
    let records = requests(log(&a, None, &[&line]));
    for record in &records {
        assert!(
            record_violations(record).is_empty(),
            "{}",
            record.ingest_event_id
        );
    }
    let codes = |record: &EventEnvelope| -> Vec<&'static str> {
        record_violations(record)
            .into_iter()
            .map(|v| v.code)
            .collect()
    };
    let edited = |part: &str, change: &dyn Fn(&mut serde_json::Value)| {
        let record = records
            .iter()
            .find(|r| r.ingest_event_id.contains(part))
            .unwrap();
        let mut value = serde_json::to_value(record).unwrap();
        change(&mut value);
        serde_json::from_value::<EventEnvelope>(value).unwrap()
    };
    // A turn that also states a cost, a time record with tokens, a model or
    // time record that also claims a message, and a negative cost.
    let turn_with_cost = edited(":turn:", &|v| v["cost_usd"] = 1.0.into());
    let time_with_tokens = edited(":time:", &|v| v["usage"]["output_tokens"] = 13.into());
    let model_with_message = edited(":model:", &|v| v["native_message_id"] = "MX".into());
    let time_with_message = edited(":time:", &|v| v["native_message_id"] = "MX".into());
    // No summary record states an input total, whatever its identity names.
    let time_with_input = edited(":time:", &|v| v["usage"]["input_tokens"] = 13.into());
    let turn_with_input = edited(":turn:", &|v| v["usage"]["input_tokens"] = 13.into());
    let negative = edited(":model:", &|v| v["cost_usd"] = (-1.0).into());
    for (label, record, code) in [
        ("turn with cost", &turn_with_cost, "invalid_unit_record"),
        ("time with tokens", &time_with_tokens, "invalid_unit_record"),
        (
            "model with message",
            &model_with_message,
            "invalid_unit_record",
        ),
        (
            "time with message",
            &time_with_message,
            "invalid_unit_record",
        ),
        (
            "time with input total",
            &time_with_input,
            "invalid_unit_record",
        ),
        (
            "turn with input total",
            &turn_with_input,
            "invalid_unit_record",
        ),
        ("negative cost", &negative, "invalid_cost"),
    ] {
        assert!(
            codes(record).contains(&code),
            "{label}: {:?}",
            codes(record)
        );
    }
    let root = temp("summary-shape");
    append(&root, "demo", &a, &[started(&a, "t")]).unwrap();
    for record in [model_with_message, time_with_message] {
        let err = append(&root, "demo", &a, &[record]).unwrap_err();
        assert!(err.contains("invalid_unit_record"), "{err}");
    }
    let _ = std::fs::remove_dir_all(&root);
}

/// A stream summary of session `session` written at `second`, with any of
/// its fields: the turn, per-model deltas, per-model running totals, the
/// running total cost and the API duration.
#[derive(Default)]
struct Summary<'a> {
    uuid: &'a str,
    session: Option<&'a str>,
    second: u32,
    turn: Option<(u64, u64)>,
    deltas: Option<&'a str>,
    totals: Option<&'a str>,
    total_cost: Option<f64>,
    api: Option<u64>,
}

impl Summary<'_> {
    fn line(&self) -> String {
        let mut fields = vec![
            format!(r#""type":"result","uuid":"{}""#, self.uuid),
            format!(r#""written_at":"2026-12-03T12:00:{:02}.000Z""#, self.second),
        ];
        if let Some(session) = self.session {
            fields.push(format!(r#""session_id":"{session}""#));
        }
        if let Some((input, output)) = self.turn {
            fields.push(format!(
                r#""usage":{{"input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{output}}}"#
            ));
        }
        if let Some(deltas) = self.deltas {
            fields.push(format!(r#""model_usage_since_last_result":{deltas}"#));
        }
        if let Some(totals) = self.totals {
            fields.push(format!(r#""modelUsage":{totals}"#));
        }
        if let Some(cost) = self.total_cost {
            fields.push(format!(r#""total_cost_usd":{cost}"#));
        }
        if let Some(api) = self.api {
            fields.push(format!(r#""duration_api_ms":{api}"#));
        }
        format!("{{{}}}", fields.join(","))
    }
}

/// One model entry: tokens and an optional price.
fn model(input: u64, output: u64, cost: Option<f64>) -> String {
    let cost = cost
        .map(|c| format!(r#","costUSD":{c}"#))
        .unwrap_or_default();
    format!(
        r#"{{"m":{{"inputTokens":{input},"cacheReadInputTokens":0,"cacheCreationInputTokens":0,"outputTokens":{output}{cost}}}}}"#
    )
}

fn near(value: Option<f64>, expected: f64) -> bool {
    value.is_some_and(|v| v <= expected + 1e-12 && v > expected - 1e-8)
}

#[test]
fn running_totals_and_deltas_of_one_result_are_facts_of_their_own() {
    let a = run(61);
    let head = [started(&a, "t")];
    let totals = model(12, 2, Some(3.0));
    let deltas = model(7, 1, Some(2.0));
    let brief = Summary {
        uuid: "R",
        session: Some("S"),
        second: 5,
        totals: Some(&totals),
        ..Summary::default()
    };
    let full = Summary {
        deltas: Some(&deltas),
        ..brief
    };
    let copy = |s: &Summary| requests(log(&a, None, &[&s.line()]));
    for (label, copies) in [
        ("brief first", vec![copy(&brief), copy(&full)]),
        ("full first", vec![copy(&full), copy(&brief)]),
        ("replayed", vec![copy(&brief), copy(&full), copy(&brief)]),
    ] {
        let root = temp("totals-and-deltas");
        append(&root, "demo", &a, &head).unwrap();
        for batch in &copies {
            append(&root, "demo", &a, batch).unwrap_or_else(|err| panic!("{label}: {err}"));
        }
        let batches: Vec<&[EventEnvelope]> = std::iter::once(&head[..])
            .chain(copies.iter().map(Vec::as_slice))
            .collect();
        for (how, s) in [
            ("written", load(&root)),
            ("batches", project(&batches)),
            ("together", project(&[&head, &copies.concat()])),
        ] {
            // The delta states the turn's models; the running total of a
            // call whose start is unknown proves no more.
            assert_eq!(exact(&s), (Some(7), Some(1)), "{label} {how}");
            assert_eq!(s.estimated_cost_usd, Some(2.0), "{label} {how}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// The summaries of one session whose running totals grow from zero to
/// 5/1, $1 and to 12/2, $3.
fn growing<'a>(zero: &'a str, first: &'a str, second: &'a str) -> [Summary<'a>; 3] {
    [
        Summary {
            uuid: "R0",
            session: Some("S"),
            second: 1,
            totals: Some(zero),
            total_cost: Some(0.0),
            ..Summary::default()
        },
        Summary {
            uuid: "R1",
            session: Some("S"),
            second: 2,
            totals: Some(first),
            total_cost: Some(1.0),
            ..Summary::default()
        },
        Summary {
            uuid: "R2",
            session: Some("S"),
            second: 3,
            totals: Some(second),
            total_cost: Some(3.0),
            ..Summary::default()
        },
    ]
}

#[test]
fn a_running_total_and_the_turns_it_spans_never_add_up() {
    let a = run(62);
    let head = [started(&a, "t")];
    let (zero, first, second) = (
        model(0, 0, Some(0.0)),
        model(5, 1, Some(1.0)),
        model(12, 2, Some(3.0)),
    );
    let delta = model(5, 1, Some(1.0));
    let report = |summaries: &[Summary]| {
        let lines: Vec<String> = summaries.iter().map(Summary::line).collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        project(&[&head, &requests(log(&a, None, &lines))])
    };
    let check = |s: &TaskSummary, label: &str| {
        assert_eq!(observed(s), (Some(12), Some(2)), "{label}");
        assert_eq!(exact(s), (None, None), "{label}");
        assert!(near(s.observed_estimated_cost_usd, 3.0), "{label}: {s:?}");
    };
    // Running totals alone, and with the middle summary's delta.
    let [r0, r1, r2] = growing(&zero, &first, &second);
    check(&report(&[r0, r1, r2]), "totals");
    let [r0, r1, r2] = growing(&zero, &first, &second);
    let r1 = Summary {
        deltas: Some(&delta),
        ..r1
    };
    check(&report(&[r0, r1, r2]), "with the middle delta");
    // A middle turn that states only its own usage, inside the last total.
    let [r0, r1, r2] = growing(&zero, &first, &second);
    let bare = Summary {
        turn: Some((5, 1)),
        totals: None,
        total_cost: None,
        ..r1
    };
    let last = Summary {
        turn: Some((7, 1)),
        ..r2
    };
    let s = report(&[r0, bare, last]);
    assert_eq!(observed(&s), (Some(12), Some(2)));
    assert_eq!(exact(&s), (None, None));
    // The same, with the middle total.
    let [r0, r1, r2] = growing(&zero, &first, &second);
    let middle = Summary {
        turn: Some((5, 1)),
        ..r1
    };
    let last = Summary {
        turn: Some((7, 1)),
        ..r2
    };
    let s = report(&[r0, middle, last]);
    assert_eq!(observed(&s), (Some(12), Some(2)));
}

#[test]
fn the_total_cost_and_the_model_costs_of_a_call_are_alternatives() {
    let a = run(63);
    let head = [started(&a, "t")];
    let (one, three) = (model(5, 1, Some(1.0)), model(12, 2, Some(3.0)));
    let full = |uuid, second, entry, cost| Summary {
        uuid,
        session: Some("S"),
        second,
        totals: Some(entry),
        total_cost: Some(cost),
        ..Summary::default()
    };
    let brief = |uuid, second, cost| Summary {
        uuid,
        session: Some("S"),
        second,
        total_cost: Some(cost),
        ..Summary::default()
    };
    let parse = |summaries: &[Summary]| {
        let lines: Vec<String> = summaries.iter().map(Summary::line).collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        requests(log(&a, None, &lines))
    };
    let empty = "{}".to_owned();
    let unpriced = model(12, 2, None);
    for (label, batches) in [
        (
            "full",
            vec![parse(&[
                full("R1", 1, &one, 1.0),
                full("R2", 2, &three, 3.0),
            ])],
        ),
        (
            "brief",
            vec![parse(&[brief("R1", 1, 1.0), brief("R2", 2, 3.0)])],
        ),
        (
            "full and brief copies",
            vec![
                parse(&[full("R1", 1, &one, 1.0), full("R2", 2, &three, 3.0)]),
                parse(&[brief("R1", 1, 1.0), brief("R2", 2, 3.0)]),
            ],
        ),
        (
            "empty model totals",
            vec![parse(&[
                full("R1", 1, &empty, 1.0),
                full("R2", 2, &empty, 3.0),
            ])],
        ),
        (
            "unpriced model totals",
            vec![parse(&[
                full("R1", 1, &unpriced, 1.0),
                full("R2", 2, &unpriced, 3.0),
            ])],
        ),
    ] {
        let mut all: Vec<&[EventEnvelope]> = vec![&head];
        all.extend(batches.iter().map(Vec::as_slice));
        let s = project(&all);
        assert!(near(s.observed_estimated_cost_usd, 2.0), "{label}: {s:?}");
        assert_eq!(s.estimated_cost_usd, None, "{label}");
    }
}

#[test]
fn the_messages_of_a_turn_count_when_its_summary_states_no_turn_usage() {
    let a = run(64);
    let head = [started(&a, "t")];
    let message = r#"{"type":"assistant","uuid":"U1","session_id":"S","message":{"id":"M1","model":"claude","usage":{"input_tokens":7,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":3}}}"#;
    let first_total = model(7, 3, None);
    for (label, summary, complete) in [
        (
            "times only",
            Summary {
                uuid: "R",
                session: Some("S"),
                second: 5,
                api: Some(17),
                ..Summary::default()
            },
            false,
        ),
        (
            "a first running total",
            Summary {
                uuid: "R",
                session: Some("S"),
                second: 5,
                totals: Some(&first_total),
                ..Summary::default()
            },
            false,
        ),
        (
            "the turn",
            Summary {
                uuid: "R",
                session: Some("S"),
                second: 5,
                turn: Some((7, 3)),
                ..Summary::default()
            },
            true,
        ),
    ] {
        let s = project(&[&head, &requests(log(&a, None, &[message, &summary.line()]))]);
        assert_eq!(observed(&s), (Some(7), Some(3)), "{label}");
        let expected = if complete {
            (Some(7), Some(3))
        } else {
            (None, None)
        };
        assert_eq!(exact(&s), expected, "{label}");
    }
}

#[test]
fn the_messages_of_subagents_count_beside_the_turn() {
    let a = run(67);
    let head = [started(&a, "t")];
    let top = r#"{"type":"assistant","uuid":"U1","session_id":"S","message":{"id":"M1","model":"claude","usage":{"input_tokens":7,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":3}}}"#;
    let sub = r#"{"type":"assistant","uuid":"U2","session_id":"S","parent_tool_use_id":"toolu_1","message":{"id":"M2","model":"claude","usage":{"input_tokens":4,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":1}}}"#;
    let summary = Summary {
        uuid: "R",
        session: Some("S"),
        second: 5,
        turn: Some((7, 3)),
        ..Summary::default()
    }
    .line();
    let records = requests(log(&a, None, &[top, sub, &summary]));
    // The turn, its time, and both messages: the subagent's, which the turn
    // does not count, and the top-level one, which it does.
    assert_eq!(records.len(), 4);
    let s = project(&[&head, &records]);
    // The subagent may have used more than it streamed.
    assert_eq!(observed(&s), (Some(11), Some(4)));
    assert_eq!(exact(&s), (None, None));
}

#[test]
fn api_durations_of_one_stream_never_add_up_across_runs() {
    let (first, second) = (run(65), run(66));
    let head = [started(&first, "t"), started(&second, "t")];
    let summary = |uuid, session, api| {
        Summary {
            uuid,
            session,
            second: 5,
            api: Some(api),
            ..Summary::default()
        }
        .line()
    };
    // One session in two Runs, and in two sessions.
    for (sessions, expected) in [
        ((Some("S"), Some("S")), (15, None)),
        ((None, Some("S")), (15, None)),
        ((Some("S"), Some("T")), (25, Some(25))),
    ] {
        let s = project(&[
            &head,
            &requests(log(&first, None, &[&summary("R1", sessions.0, 10)])),
            &requests(log(&second, None, &[&summary("R2", sessions.1, 15)])),
        ]);
        assert_eq!(
            s.observed_run_api_duration_ms,
            Some(expected.0),
            "{sessions:?}"
        );
        assert_eq!(s.run_api_duration_ms, expected.1, "{sessions:?}");
    }
}

#[test]
fn a_model_without_a_price_leaves_the_cost_incomplete() {
    let a = run(67);
    let head = [started(&a, "t")];
    for (b_cost, expected) in [("", None), (r#","costUSD":0"#, Some(2.0))] {
        let deltas = format!(
            r#"{{"a":{{"inputTokens":4,"outputTokens":1,"costUSD":2}},"b":{{"inputTokens":7,"outputTokens":1{b_cost}}}}}"#
        );
        let line = Summary {
            uuid: "R",
            session: Some("S"),
            second: 5,
            deltas: Some(&deltas),
            ..Summary::default()
        }
        .line();
        let s = project(&[&head, &requests(log(&a, None, &[&line]))]);
        assert_eq!(s.observed_estimated_cost_usd, Some(2.0), "{b_cost}");
        assert_eq!(s.estimated_cost_usd, expected, "{b_cost}");
    }
}

#[test]
fn a_conversation_reset_starts_a_session_of_its_own() {
    let a = run(68);
    let head = [started(&a, "t")];
    let (zero, five, seven) = (
        model(0, 0, Some(0.0)),
        model(5, 1, Some(1.0)),
        model(7, 2, Some(3.0)),
    );
    let reading = |uuid, session, second, entry, cost| {
        Summary {
            uuid,
            session: Some(session),
            second,
            totals: Some(entry),
            total_cost: Some(cost),
            ..Summary::default()
        }
        .line()
    };
    let before = [
        reading("P0", "P", 1, &zero, 0.0),
        reading("P1", "P", 2, &five, 1.0),
    ];
    let reset = r#"{"type":"conversation_reset","uuid":"X","session_id":"P","new_conversation_id":"C","trigger":"clear"}"#.to_owned();
    let after = [
        reading("C0", "C", 3, &zero, 0.0),
        reading("C1", "C", 4, &seven, 3.0),
    ];
    let lines: Vec<&str> = before
        .iter()
        .chain(std::iter::once(&reset))
        .chain(after.iter())
        .map(String::as_str)
        .collect();
    let whole = project(&[&head, &requests(log(&a, None, &lines))]);
    let parts = project(&[
        &head,
        &requests(log(&a, None, &[&before[0], &before[1]])),
        &requests(log(&a, None, &[&after[0], &after[1]])),
    ]);
    for (label, s) in [("whole", &whole), ("parts", &parts)] {
        assert_eq!(observed(s), (Some(12), Some(3)), "{label}");
        assert!(near(s.observed_estimated_cost_usd, 4.0), "{label}: {s:?}");
    }
    // Two sessions without a reset between them are still two logs.
    let text: String = before
        .iter()
        .chain(after.iter())
        .map(|l| format!("{l}\n"))
        .collect();
    let err = parse_claude_code_jsonl(&a, "prod", None, true, &text).unwrap_err();
    assert!(err.contains("multiple_source_anchors"), "{err}");
}

#[test]
fn rounding_never_raises_a_proven_cost() {
    let a = run(69);
    let head = [started(&a, "t")];
    let reading = |uuid, second, cost| {
        Summary {
            uuid,
            session: Some("S"),
            second,
            total_cost: Some(cost),
            ..Summary::default()
        }
        .line()
    };
    let s = project(&[
        &head,
        &requests(log(
            &a,
            None,
            &[
                &reading("R1", 1, 0.008_512_340_4),
                &reading("R2", 2, 0.009_512_340_6),
            ],
        )),
    ]);
    let observed = s.observed_estimated_cost_usd.unwrap();
    assert!(observed <= 0.001_000_000_2, "{observed}");
    assert!(observed >= 0.000_999_998, "{observed}");
}

/// A Claude Code message of session `S` with 7 input and 3 output.
const MESSAGE_7_3: &str = r#"{"type":"assistant","uuid":"U1","session_id":"S","message":{"id":"msg1","model":"claude","usage":{"input_tokens":7,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":3}}}"#;

#[test]
fn one_message_counts_once_however_its_turn_ends() {
    let (a, b) = (run(70), run(71));
    let head = [started(&a, "t"), started(&b, "t")];
    let reset = r#"{"type":"conversation_reset","session_id":"S","new_conversation_id":"S2"}"#;
    let timed = Summary {
        uuid: "R",
        session: Some("S"),
        second: 5,
        api: Some(17),
        ..Summary::default()
    }
    .line();
    let with_turn = Summary {
        uuid: "R",
        session: Some("S"),
        second: 5,
        turn: Some((7, 3)),
        ..Summary::default()
    }
    .line();
    for (label, result) in [("times only", &timed), ("turn", &with_turn)] {
        let by_reset = |run: &str| requests(log(run, None, &[MESSAGE_7_3, reset]));
        let by_result = |run: &str| requests(log(run, None, &[MESSAGE_7_3, result]));
        for (order, reset_first) in [("reset first", true), ("result first", false)] {
            let pair = |run: &str| {
                if reset_first {
                    [by_reset(run), by_result(run)]
                } else {
                    [by_result(run), by_reset(run)]
                }
            };
            let batches = pair(&a);
            let s = project(&[&head, &batches[0], &batches[1]]);
            assert_eq!(observed(&s), (Some(7), Some(3)), "{label}, {order}");
            let root = temp(&format!("one-message-{label}-{order}"));
            append(&root, "demo", &a, &head[..1]).unwrap();
            for batch in &batches {
                append(&root, "demo", &a, batch).unwrap();
            }
            assert_eq!(
                observed(&load(&root)),
                (Some(7), Some(3)),
                "{label}, {order}"
            );
            // Another Run cannot claim the same message, in either form.
            append(&root, "demo", &b, &head[1..]).unwrap();
            for batch in pair(&b) {
                let message: Vec<EventEnvelope> = batch
                    .into_iter()
                    .filter(|e| upstream_message(e).as_deref() == Some("msg1"))
                    .collect();
                assert_eq!(message.len(), 1, "{label}, {order}");
                let err = append(&root, "demo", &b, &message).unwrap_err();
                assert!(err.contains("msg1"), "{label}, {order}: {err}");
            }
        }
    }
}

#[test]
fn a_summary_that_states_some_turn_fields_keeps_the_rest_of_its_messages() {
    let a = run(72);
    let head = [started(&a, "t")];
    let output_only = r#"{"type":"result","uuid":"R","session_id":"S","written_at":"2026-12-03T12:00:05.000Z","usage":{"output_tokens":3}}"#;
    let s = project(&[&head, &requests(log(&a, None, &[MESSAGE_7_3, output_only]))]);
    assert_eq!(observed(&s), (Some(7), Some(3)));
    assert_eq!(exact(&s), (None, Some(3)));
}

#[test]
fn a_run_summary_never_covers_a_record_that_may_follow_it() {
    let a = run(73);
    let head = [started(&a, "t")];
    for tree in [false, true] {
        // The request ended after the summary.
        let late = record(&a, Some("s"), "L", false, (10, 2), 200);
        // Only its start is known, and it is after the summary.
        let mut started_late = record(&a, Some("s"), "L", false, (10, 2), 200);
        if let EventPayload::RequestCompleted {
            started_at_ms,
            ended_at_ms,
            ..
        } = &mut started_late[0].payload
        {
            *started_at_ms = Some(199);
            *ended_at_ms = None;
        }
        started_late[0].recorded_at_ms = None;
        for (label, own) in [("ended", &late), ("started", &started_late)] {
            let s = project(&[&head, own, &[ended(&a, 100, tree, (10, 2))]]);
            let label = format!("tree {tree}, {label}");
            assert_eq!(observed(&s), (Some(10), Some(2)), "{label}");
            assert_eq!(exact(&s), (None, None), "{label}");
            assert!(has(&s, "run_summary_unresolved"), "{label}");
        }
        // A request that ended before the summary is inside it.
        let early = record(&a, Some("s"), "E", false, (4, 1), 50);
        let s = project(&[&head, &early, &[ended(&a, 100, tree, (10, 2))]]);
        assert_eq!(exact(&s), (Some(10), Some(2)), "tree {tree}, early");
    }
}

/// A summary stating API duration `api` in session `session`.
fn api_line(uuid: &str, session: &str, api: u64) -> String {
    Summary {
        uuid,
        session: Some(session),
        second: 5,
        api: Some(api),
        ..Summary::default()
    }
    .line()
}

#[test]
fn api_durations_of_independent_trees_add_up() {
    let runs: Vec<String> = (74..78).map(run).collect();
    let [pa, ca, pb, cb] = [&runs[0], &runs[1], &runs[2], &runs[3]];
    let head = [
        started(pa, "t"),
        started_under(ca, Some(pa), "t"),
        started(pb, "t"),
        started_under(cb, Some(pb), "t"),
    ];
    let at = |run: &str, uuid: &str, session: &str, api| {
        requests(log(run, None, &[&api_line(uuid, session, api)]))
    };
    for (a_parent, a_child) in [(100, 10), (10, 100)] {
        let base = [
            at(pa, "R1", "S1", a_parent),
            at(ca, "R2", "S2", a_child),
            at(cb, "R3", "S3", 100),
        ];
        let s = project(&[&head, &base[0], &base[1], &base[2]]);
        assert_eq!(s.observed_run_api_duration_ms, Some(200), "{a_parent}");
        assert_eq!(s.run_api_duration_ms, None, "{a_parent}");
        // A zero over the other tree lowers nothing.
        let zero = at(pb, "R4", "S4", 0);
        let s = project(&[&head, &base[0], &base[1], &base[2], &zero]);
        assert_eq!(s.observed_run_api_duration_ms, Some(200), "{a_parent}");
    }
}

/// `run_ended` of `run` declaring that response records are missing.
fn ended_missing(run: &str) -> EventEnvelope {
    let mut event = ended(run, 3000, false, (0, 0));
    if let EventPayload::RunEnded {
        usage_summary,
        provenance,
        ..
    } = &mut event.payload
    {
        *usage_summary = None;
        provenance.completeness = agent_run_tracker::schema::Completeness::Partial;
        provenance.gap_reason = Some("missing_response_records".to_owned());
    }
    event
}

#[test]
fn a_run_with_missing_records_leaves_api_durations_unknown() {
    let (a, b) = (run(78), run(79));
    let head = [started(&a, "t"), started(&b, "t")];
    let first = requests(log(&a, None, &[&api_line("R1", "SA", 17)]));
    let second = requests(log(&b, None, &[&api_line("R2", "SB", 11)]));
    let missing = [ended_missing(&b)];
    let s = project(&[&head, &first, &missing]);
    assert_eq!(
        (s.observed_run_api_duration_ms, s.run_api_duration_ms),
        (Some(17), None)
    );
    let s = project(&[&head, &first, &second, &missing]);
    assert_eq!(
        (s.observed_run_api_duration_ms, s.run_api_duration_ms),
        (Some(28), None)
    );
    // With every Run complete, the same durations are exact.
    let s = project(&[&head, &first, &second]);
    assert_eq!(s.run_api_duration_ms, Some(28));
}

/// An OTel reading of the cumulative cost of session `S`, from a known start.
fn cost_reading(id: &str, at: i64, cost: f64) -> String {
    format!(
        r#"{{"event_id":"{id}","session_id":"S","model":"claude","output_tokens":0,"is_cumulative":true,"start_time_unix_nano":"1","started_at_ms":{at},"ended_at_ms":{at},"estimated_cost_usd":{cost}}}"#
    )
}

#[test]
fn a_chain_of_cost_shares_gives_up_one_billionth_in_all() {
    let (a, b) = (run(88), run(89));
    let head = [started(&a, "t"), started(&b, "t")];
    let ids = ["R0", "R1", "R2", "R3"];
    let lines = |costs: &[f64]| -> Vec<String> {
        costs
            .iter()
            .enumerate()
            .map(|(k, &c)| cost_reading(ids[k], 1000 * (k as i64 + 1), c))
            .collect()
    };
    let whole = |run: &str, costs: &[f64]| {
        let lines = lines(costs);
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        log(run, None, &lines)
    };
    let observed = |costs: &[f64]| {
        project(&[&head, &whole(&a, costs)])
            .observed_estimated_cost_usd
            .unwrap()
    };
    let close = |value: f64, expected: f64| (value - expected).abs() < 1e-15;
    // An intermediate reading lowers nothing.
    // Equal readings of the same Run, too.
    for costs in [
        &[0.0, 2e-9][..],
        &[0.0, 1e-9, 2e-9],
        &[0.0, 1e-9, 1e-9, 2e-9],
    ] {
        assert!(
            close(observed(costs), 1e-9),
            "{costs:?}: {}",
            observed(costs)
        );
    }
    for costs in [&[0.0, 2.0][..], &[0.0, 1.0, 2.0], &[0.0, 1.0, 1.0, 2.0]] {
        assert!(close(observed(costs), 1.999_999_999), "{costs:?}");
    }
    // Explicit zeros and readings across half a billionth never go below
    // zero or above what the readings prove.
    for costs in [&[0.0, 0.0][..], &[0.0, 0.6e-9], &[0.0, 0.6e-9, 1.4e-9]] {
        let value = observed(costs);
        assert!(
            (0.0..=*costs.last().unwrap()).contains(&value),
            "{costs:?}: {value}"
        );
    }
    // Batches and a replay agree with the whole log.
    let costs = [0.0, 1.0, 2.0, 3.0];
    let all = whole(&a, &costs);
    let batches: Vec<&[EventEnvelope]> = all.chunks(1).collect();
    let mut batched = vec![&head[..]];
    batched.extend(batches.iter().copied());
    batched.push(&all);
    let s = project(&batched);
    assert!(close(s.observed_estimated_cost_usd.unwrap(), 2.999_999_999));
    // A share whose predecessor belongs to another Run starts a chain of its
    // own: each chain gives up its billionth, and none exceeds the readings.
    let lines = lines(&[0.0, 1e-9, 2e-9]);
    let in_a: Vec<&str> = vec![&lines[0], &lines[2]];
    let s = project(&[&head, &log(&a, None, &in_a), &log(&b, None, &[&lines[1]])]);
    let value = s.observed_estimated_cost_usd.unwrap();
    assert!((0.0..=2e-9).contains(&value), "{value}");
}

/// A task summary and the global summary of one database.
fn both(batches: &[&[EventEnvelope]]) -> (TaskSummary, agent_run_tracker::store::GlobalSummary) {
    let mut db = TelemetryDb::open_in_memory().unwrap();
    for batch in batches {
        db.ingest_events(batch).unwrap();
    }
    (db.task_summary("t").unwrap(), db.global_summary().unwrap())
}

#[test]
fn a_superseded_message_record_stays_an_observed_request() {
    let a = run(90);
    let head = [started(&a, "t")];
    let reset = r#"{"type":"conversation_reset","session_id":"S","new_conversation_id":"S2"}"#;
    let timed = Summary {
        uuid: "R",
        session: Some("S"),
        second: 5,
        api: Some(17),
        ..Summary::default()
    }
    .line();
    let by_reset = requests(log(&a, None, &[MESSAGE_7_3, reset]));
    let by_result = requests(log(&a, None, &[MESSAGE_7_3, &timed]));
    for (label, batches) in [
        ("reset first", [&by_reset, &by_result]),
        ("result first", [&by_result, &by_reset]),
    ] {
        let (task, global) = both(&[&head, batches[0], batches[1]]);
        assert_eq!(observed(&task), (Some(7), Some(3)), "{label}");
        assert_eq!(task.single_model_requests, 1, "{label}");
        assert_eq!(
            task.effort_distribution.values().sum::<usize>(),
            1,
            "{label}"
        );
        assert_eq!(global.total_requests, 1, "{label}");
    }
}

#[test]
fn fields_of_one_message_disclosed_apart_add_up() {
    let a = run(91);
    let head = [started(&a, "t")];
    let uncached = r#"{"type":"assistant","uuid":"U1","session_id":"S","message":{"id":"msg1","model":"claude","usage":{"input_tokens":7}}}"#;
    let cached = r#"{"type":"assistant","uuid":"U1","session_id":"S","message":{"id":"msg1","model":"claude","usage":{"cache_read_input_tokens":2,"cache_creation_input_tokens":3,"output_tokens":3}}}"#;
    let reset = r#"{"type":"conversation_reset","session_id":"S","new_conversation_id":"S2"}"#;
    let timed = Summary {
        uuid: "R",
        session: Some("S"),
        second: 5,
        api: Some(17),
        ..Summary::default()
    }
    .line();
    let by_reset = requests(log(&a, None, &[uncached, reset]));
    let by_result = requests(log(&a, None, &[cached, &timed]));
    for batches in [[&by_reset, &by_result], [&by_result, &by_reset]] {
        let s = project(&[&head, batches[0], batches[1]]);
        assert_eq!(observed(&s), (Some(12), Some(3)));
    }
}

#[test]
fn a_message_that_two_copies_give_to_different_summaries_counts_once() {
    let a = run(92);
    let head = [started(&a, "t")];
    // One copy names the summary by its UUID, the other has none.
    let timed = |uuid: Option<&str>| {
        let uuid = uuid
            .map(|u| format!(r#""uuid":"{u}","#))
            .unwrap_or_default();
        format!(
            r#"{{"type":"result",{uuid}"session_id":"S","written_at":"2026-12-03T12:00:05.000Z","duration_api_ms":17}}"#
        )
    };
    let named = requests(log(&a, None, &[MESSAGE_7_3, &timed(Some("R"))]));
    let unnamed = requests(log(&a, None, &[MESSAGE_7_3, &timed(None)]));
    for batches in [[&named, &unnamed], [&unnamed, &named]] {
        let s = project(&[&head, batches[0], batches[1]]);
        assert_eq!(observed(&s), (Some(7), Some(3)));
    }
    // A copy that misses the middle summary gives the first message to the
    // last summary.
    let m2 = r#"{"type":"assistant","uuid":"U2","session_id":"S","message":{"id":"msg2","model":"claude","usage":{"input_tokens":11,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":4}}}"#;
    let turn = |uuid, second, usage| {
        Summary {
            uuid,
            session: Some("S"),
            second,
            turn: Some(usage),
            ..Summary::default()
        }
        .line()
    };
    let (r1, r2) = (turn("R1", 1, (7, 3)), turn("R2", 2, (11, 4)));
    let full = requests(log(&a, None, &[MESSAGE_7_3, &r1, m2, &r2]));
    let short = requests(log(&a, None, &[MESSAGE_7_3, &r2]));
    for batches in [[&full, &short], [&short, &full]] {
        let s = project(&[&head, batches[0], batches[1]]);
        assert_eq!(observed(&s), (Some(18), Some(7)));
    }
}

#[test]
fn a_start_alone_never_places_a_record_before_a_run_summary() {
    let a = run(93);
    let head = [started(&a, "t")];
    for tree in [false, true] {
        let mut early = record(&a, Some("s"), "E", false, (4, 1), 90);
        if let EventPayload::RequestCompleted {
            started_at_ms,
            ended_at_ms,
            ..
        } = &mut early[0].payload
        {
            *started_at_ms = Some(50);
            *ended_at_ms = None;
        }
        early[0].recorded_at_ms = None;
        let s = project(&[&head, &early, &[ended(&a, 100, tree, (10, 2))]]);
        assert_eq!(observed(&s), (Some(10), Some(2)), "tree {tree}");
        assert_eq!(exact(&s), (None, None), "tree {tree}");
    }
}

#[test]
fn a_reading_over_one_tree_never_hides_a_stream_of_another() {
    let runs: Vec<String> = (94..97).map(run).collect();
    let [pa, ca, b] = [&runs[0], &runs[1], &runs[2]];
    let head = [
        started(pa, "t"),
        started_under(ca, Some(pa), "t"),
        started(b, "t"),
    ];
    let at = |run: &str, uuid: &str, session: &str, api| {
        requests(log(run, None, &[&api_line(uuid, session, api)]))
    };
    let child = at(ca, "R1", "S2", 9);
    let other = at(b, "R2", "S1", 10);
    let s = project(&[&head, &child, &other]);
    assert_eq!(s.observed_run_api_duration_ms, Some(19));
    let parent = at(pa, "R3", "S1", 10);
    let s = project(&[&head, &child, &other, &parent]);
    assert_eq!(s.observed_run_api_duration_ms, Some(19));
}

#[test]
fn readings_that_round_alike_never_join_a_chain() {
    let (a, b) = (run(97), run(98));
    let head = [started(&a, "t"), started(&b, "u")];
    let lines: Vec<String> = [0.0, 1.51e-9, 2.49e-9, 3.51e-9]
        .iter()
        .enumerate()
        .map(|(k, &c)| cost_reading(["R0", "R1", "R2", "R3"][k], 1000 * (k as i64 + 1), c))
        .collect();
    let s = project(&[
        &head,
        &log(&a, None, &[&lines[0], &lines[1], &lines[3]]),
        &log(&b, None, &[&lines[2]]),
    ]);
    let value = s.observed_estimated_cost_usd.unwrap();
    assert!(value <= 2.53e-9, "{value}");
}

#[test]
fn a_summary_that_states_no_api_duration_leaves_it_incomplete() {
    let (a, b) = (run(107), run(108));
    let head = [started(&a, "t"), started(&b, "t")];
    let line = |uuid, session, turn, api| {
        Summary {
            uuid,
            session: Some(session),
            turn: Some(turn),
            api,
            ..Summary::default()
        }
        .line()
    };
    let first = requests(log(&a, None, &[&line("A", "S", (7, 3), Some(17))]));
    for (label, api, expected) in [
        ("undisclosed", None, None),
        ("zero", Some(0), Some(17)),
        ("eleven", Some(11), Some(28)),
    ] {
        let second = requests(log(&b, None, &[&line("B", "T", (4, 1), api)]));
        let s = project(&[&head, &first, &second]);
        assert_eq!(s.run_api_duration_ms, expected, "{label}");
        let floor = 17 + api.unwrap_or(0);
        assert_eq!(s.observed_run_api_duration_ms, Some(floor), "{label}");
    }
}

/// An assistant message `id` of session S with the given usage fields.
fn message(id: &str, usage: &str) -> String {
    format!(
        r#"{{"type":"assistant","uuid":"U{id}","session_id":"S","message":{{"id":"{id}","model":"claude","usage":{{{usage}}}}}}}"#
    )
}

/// A result of session S with the given turn usage fields; `None` leaves it
/// without a UUID.
fn result(uuid: Option<&str>, second: u32, usage: &str) -> String {
    let uuid = uuid
        .map(|u| format!(r#""uuid":"{u}","#))
        .unwrap_or_default();
    format!(
        r#"{{"type":"result",{uuid}"session_id":"S","written_at":"2026-12-03T12:00:{second:02}.000Z","usage":{{{usage}}}}}"#
    )
}

const USAGE_7_3: &str = r#""input_tokens":7,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":3"#;

#[test]
fn a_replayed_part_of_a_log_never_raises_what_it_proves() {
    let a = run(109);
    let head = [started(&a, "t")];
    let (aa, zz) = (message("AA", USAGE_7_3), message("ZZ", USAGE_7_3));
    let (r2, r1) = (
        result(Some("R2"), 2, USAGE_7_3),
        result(Some("R1"), 4, USAGE_7_3),
    );
    let full = requests(log(&a, None, &[&aa, &r2, &zz, &r1]));
    let part = requests(log(&a, None, &[&aa, &r1]));
    let alone = project(&[&head, &full]);
    assert_eq!(exact(&alone), (Some(14), Some(6)));
    // R1's exact turn cannot count AA beside ZZ, so AA stays with R2.
    for batches in [[&full, &part], [&part, &full]] {
        let s = project(&[&head, batches[0], batches[1]]);
        assert_eq!(observed(&s), (Some(14), Some(6)));
        assert_eq!(exact(&s), (Some(14), Some(6)));
    }
    // One message, two turns that state different fields: only what both
    // placements prove remains.
    let m = message(
        "M",
        r#""input_tokens":8,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":8"#,
    );
    let t1 = result(Some("T1"), 2, r#""output_tokens":10"#);
    let t2 = result(
        Some("T2"),
        4,
        r#""input_tokens":10,"cache_read_input_tokens":0,"cache_creation_input_tokens":0"#,
    );
    let full = requests(log(&a, None, &[&m, &t1, &t2]));
    let part = requests(log(&a, None, &[&m, &t2]));
    for batches in [[&full, &part], [&part, &full]] {
        let s = project(&[&head, batches[0], batches[1]]);
        assert_eq!(observed(&s), (Some(10), Some(10)));
        assert_eq!(exact(&s), (None, None));
    }
}

#[test]
fn a_summary_with_and_without_its_uuid_may_be_one() {
    let a = run(110);
    let head = [started(&a, "t")];
    let m = message("M", USAGE_7_3);
    let named = requests(log(&a, None, &[&m, &result(Some("R"), 5, USAGE_7_3)]));
    let unnamed = requests(log(&a, None, &[&m, &result(None, 5, USAGE_7_3)]));
    for batch in [&named, &unnamed] {
        let s = project(&[&head, batch]);
        assert_eq!(exact(&s), (Some(7), Some(3)));
    }
    for batches in [[&named, &unnamed], [&unnamed, &named]] {
        let s = project(&[&head, batches[0], batches[1]]);
        assert_eq!(observed(&s), (Some(7), Some(3)));
        assert_eq!(exact(&s), (None, None));
    }
    // Different times tell two summaries apart.
    let later = requests(log(
        &a,
        None,
        &[&message("N", USAGE_7_3), &result(None, 9, USAGE_7_3)],
    ));
    let s = project(&[&head, &named, &later]);
    assert_eq!(exact(&s), (Some(14), Some(6)));
}

#[test]
fn a_reading_in_one_tree_keeps_the_choice_another_tree_makes() {
    let runs: Vec<String> = (111..115).map(run).collect();
    let [pa, ca, pb, cb] = [&runs[0], &runs[1], &runs[2], &runs[3]];
    let head = [
        started(pa, "t"),
        started_under(ca, Some(pa), "t"),
        started(pb, "t"),
        started_under(cb, Some(pb), "t"),
    ];
    let at = |run: &str, uuid: &str, session: &str, api| {
        requests(log(run, None, &[&api_line(uuid, session, api)]))
    };
    let a_child = at(ca, "R1", "S", 4);
    let b_parent = at(pb, "R2", "T", 4);
    let b_child = at(cb, "R3", "S", 4);
    let s = project(&[&head, &a_child, &b_parent, &b_child]);
    assert_eq!(s.observed_run_api_duration_ms, Some(8));
    let a_parent = at(pa, "R4", "S", 0);
    let s = project(&[&head, &a_child, &b_parent, &b_child, &a_parent]);
    assert_eq!(s.observed_run_api_duration_ms, Some(8));
}

/// One model entry: its name, its input and output, and its price; `None`
/// leaves them undisclosed.
type Entry<'a> = (&'a str, Option<(u64, u64)>, Option<f64>);

fn models(entries: &[Entry<'_>]) -> String {
    let body: Vec<String> = entries
        .iter()
        .map(|(name, tokens, cost)| {
            let mut fields = Vec::new();
            if let Some((input, output)) = tokens {
                fields.push(format!(
                    r#""inputTokens":{input},"cacheReadInputTokens":0,"cacheCreationInputTokens":0,"outputTokens":{output}"#
                ));
            }
            if let Some(cost) = cost {
                fields.push(format!(r#""costUSD":{cost}"#));
            }
            format!(r#""{name}":{{{}}}"#, fields.join(","))
        })
        .collect();
    format!("{{{}}}", body.join(","))
}

#[test]
fn the_deltas_of_one_session_never_hide_a_gap_of_another() {
    let (t, s) = (run(80), run(81));
    let head = [started(&t, "t"), started(&s, "t")];
    let zero = models(&[("B", Some((0, 0)), Some(0.0))]);
    let grown = models(&[("B", Some((5, 1)), Some(1.0))]);
    let partial = models(&[("B", Some((3, 1)), Some(0.5))]);
    let other = models(&[("A", Some((10, 2)), Some(2.0))]);
    let both = models(&[
        ("A", Some((10, 2)), Some(2.0)),
        ("B", Some((3, 1)), Some(0.5)),
    ]);
    let line = |uuid, session, second, deltas, totals| {
        Summary {
            uuid,
            session: Some(session),
            second,
            deltas,
            totals,
            ..Summary::default()
        }
        .line()
    };
    let session_t = |deltas| {
        requests(log(
            &t,
            None,
            &[
                &line("T0", "T", 1, None, Some(&zero)),
                &line("T1", "T", 2, Some(deltas), Some(&grown)),
            ],
        ))
    };
    // T alone: its counter proves more than its deltas state.
    let alone = project(&[&head, &session_t(&partial)]);
    assert_eq!(observed(&alone), (Some(5), Some(1)));
    assert_eq!(exact(&alone).0, None);
    // An independent session S adds beside T's gap.
    let session_s = requests(log(&s, None, &[&line("S1", "S", 3, Some(&other), None)]));
    let task = project(&[&head, &session_t(&partial), &session_s]);
    assert_eq!(observed(&task), (Some(15), Some(3)));
    assert_eq!(exact(&task), (None, None));
    assert!(near(task.observed_estimated_cost_usd, 3.0), "{task:?}");
    assert_eq!(task.estimated_cost_usd, None);
    // Model A beside model B in T itself.
    let task = project(&[&head, &session_t(&both)]);
    assert_eq!(observed(&task), (Some(15), Some(3)));
    assert_eq!(exact(&task), (None, None));
    assert_eq!(task.estimated_cost_usd, None);
}

#[test]
fn a_model_that_states_only_its_price_leaves_its_tokens_unknown() {
    let a = run(82);
    let head = [started(&a, "t")];
    for (label, b_tokens, expected) in [
        ("omitted", None, (None, None)),
        ("zero", Some((0, 0)), (Some(4), Some(1))),
        ("positive", Some((7, 2)), (Some(11), Some(3))),
    ] {
        let deltas = models(&[("A", Some((4, 1)), Some(2.0)), ("B", b_tokens, Some(2.0))]);
        let summary = Summary {
            uuid: "R",
            session: Some("S"),
            second: 5,
            deltas: Some(&deltas),
            ..Summary::default()
        }
        .line();
        let s = project(&[&head, &requests(log(&a, None, &[&summary]))]);
        let floor = b_tokens.map_or((4, 1), |(i, o)| (4 + i, 1 + o));
        assert_eq!(observed(&s), (Some(floor.0), Some(floor.1)), "{label}");
        assert_eq!(exact(&s), expected, "{label}");
        assert_eq!(s.estimated_cost_usd, Some(4.0), "{label}");
    }
}

#[test]
fn a_time_in_another_copy_orders_a_running_total() {
    let (a, b) = (run(83), run(84));
    let head = [started(&a, "t"), started(&b, "t")];
    let zero = models(&[("m", Some((0, 0)), Some(0.0))]);
    let ten = models(&[("m", Some((10, 2)), Some(2.0))]);
    let at = |uuid: &str, second: u32, totals: &str, cost: f64, timed: bool| {
        let time = if timed {
            format!(r#""written_at":"2026-12-03T12:00:{second:02}.000Z","#)
        } else {
            String::new()
        };
        format!(
            r#"{{"type":"result","uuid":"{uuid}",{time}"session_id":"S","modelUsage":{totals},"total_cost_usd":{cost}}}"#
        )
    };
    let time_only =
        r#"{"type":"result","uuid":"U2","session_id":"S","written_at":"2026-12-03T12:00:02.000Z"}"#;
    let first = requests(log(&a, None, &[&at("U1", 1, &zero, 0.0, true)]));
    let last = requests(log(&b, None, &[&at("U3", 3, &ten, 2.0, true)]));
    let together = requests(log(&a, None, &[&at("U2", 2, &ten, 2.0, true)]));
    let untimed = requests(log(&a, None, &[&at("U2", 2, &ten, 2.0, false)]));
    let time = requests(log(&a, None, &[time_only]));
    let check = |s: &TaskSummary, label: &str| {
        assert_eq!(observed(s), (Some(10), Some(2)), "{label}");
        assert!(near(s.observed_estimated_cost_usd, 2.0), "{label}: {s:?}");
    };
    check(&project(&[&head, &first, &together, &last]), "together");
    check(&project(&[&head, &first, &untimed, &time, &last]), "split");
    check(
        &project(&[&head, &first, &time, &untimed, &last]),
        "time first",
    );
    let root = temp("split-time");
    append(&root, "demo", &a, &head[..1]).unwrap();
    append(&root, "demo", &b, &head[1..]).unwrap();
    for (run, batch) in [(&a, &first), (&a, &untimed), (&a, &time), (&b, &last)] {
        append(&root, "demo", run, batch).unwrap();
    }
    check(&load(&root), "persisted");
}

#[test]
fn a_running_total_reads_the_counter_of_the_model_it_names() {
    let a = run(85);
    let totals = models(&[
        ("A", Some((10, 2)), Some(3.0)),
        ("B", Some((7, 1)), Some(2.0)),
    ]);
    let summary = Summary {
        uuid: "R",
        session: Some("S"),
        second: 5,
        totals: Some(&totals),
        ..Summary::default()
    }
    .line();
    let records = requests(log(&a, None, &[&summary]));
    let is_b = |e: &EventEnvelope| e.ingest_event_id.contains("model_total:B");
    type Edit = fn(&mut EventPayload);
    fn key(payload: &mut EventPayload) -> &mut agent_run_tracker::schema::CounterStreamKey {
        match payload {
            EventPayload::RequestCompleted { counter_stream, .. } => {
                counter_stream.as_mut().unwrap()
            }
            _ => unreachable!(),
        }
    }
    let edits: [(&str, Edit); 8] = [
        ("counter of another model", |payload| {
            key(payload)
                .dimensions_canonical
                .insert("model".to_owned(), "A".to_owned());
        }),
        ("metric of the total cost", |payload| {
            "claude_code.result.total_cost".clone_into(&mut key(payload).metric_name);
        }),
        ("another source", |payload| {
            "claude_code_otel".clone_into(&mut key(payload).source);
        }),
        ("another anchor", |payload| {
            "other".clone_into(&mut key(payload).source_anchor);
        }),
        ("another owner", |payload| {
            "other".clone_into(&mut key(payload).owner_id);
        }),
        ("another scope", |payload| {
            "run_self".clone_into(&mut key(payload).scope);
        }),
        ("a stated start", |payload| {
            "1".clone_into(&mut key(payload).counter_start_time);
        }),
        ("record of another model", |payload| {
            if let EventPayload::RequestCompleted { model_id, .. } = payload {
                "A".clone_into(model_id);
            }
        }),
    ];
    for (label, edit) in edits {
        let root = temp(&format!("model-counter-{label}"));
        append(&root, "demo", &a, &[started(&a, "t")]).unwrap();
        let mut changed = records.clone();
        for event in changed.iter_mut().filter(|e| is_b(e)) {
            edit(&mut event.payload);
        }
        let err = append(&root, "demo", &a, &changed).unwrap_err();
        assert!(err.contains("invalid_unit_record"), "{label}: {err}");
    }
}

#[test]
fn an_unpriced_turn_beside_a_priced_one_leaves_the_cost_incomplete() {
    let a = run(86);
    let head = [started(&a, "t")];
    let priced = models(&[("A", Some((4, 1)), Some(2.0))]);
    let first = Summary {
        uuid: "R1",
        session: Some("S"),
        second: 1,
        deltas: Some(&priced),
        ..Summary::default()
    }
    .line();
    let bare = Summary {
        uuid: "R2",
        session: Some("S"),
        second: 2,
        turn: Some((7, 1)),
        ..Summary::default()
    }
    .line();
    let s = project(&[&head, &requests(log(&a, None, &[&first, &bare]))]);
    assert!(near(s.observed_estimated_cost_usd, 2.0), "{s:?}");
    assert_eq!(s.estimated_cost_usd, None);
    for (price, total) in [(0.0, 2.0), (3.0, 5.0)] {
        let deltas = models(&[("B", Some((7, 1)), Some(price))]);
        let priced_turn = Summary {
            uuid: "R2",
            session: Some("S"),
            second: 2,
            turn: Some((7, 1)),
            deltas: Some(&deltas),
            ..Summary::default()
        }
        .line();
        let s = project(&[&head, &requests(log(&a, None, &[&first, &priced_turn]))]);
        assert_eq!(s.estimated_cost_usd, Some(total), "{price}");
    }
}

#[test]
fn a_reading_between_two_others_never_lowers_a_cost() {
    let a = run(87);
    let head = [started(&a, "t")];
    let reading = |uuid, second, cost: f64| {
        Summary {
            uuid,
            session: Some("S"),
            second,
            total_cost: Some(cost),
            ..Summary::default()
        }
        .line()
    };
    let cost = |costs: &[f64]| {
        let lines: Vec<String> = costs
            .iter()
            .enumerate()
            .map(|(k, c)| reading(["R0", "R1", "R2", "R3"][k], k as u32 + 1, *c))
            .collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        project(&[&head, &requests(log(&a, None, &lines))]).observed_estimated_cost_usd
    };
    // Running totals of one session: a chain of shares gives up one
    // billionth in all, however many readings lie inside.
    let close =
        |value: Option<f64>, expected: f64| value.is_some_and(|v| (v - expected).abs() < 1e-15);
    assert!(close(cost(&[0.0, 2.0]), 1.999_999_999));
    assert!(close(cost(&[0.0, 1.0, 2.0]), 1.999_999_999));
    // Equal readings of one session, too.
    assert!(close(cost(&[0.0, 1.0, 1.0, 2.0]), 1.999_999_999));
    assert!(close(
        cost(&[0.0, 0.000_000_001, 0.000_000_002]),
        0.000_000_001
    ));
}

#[test]
fn an_unrelated_zero_reading_never_adds_a_child_its_parent_covers() {
    let (p, c, r) = (run(100), run(101), run(102));
    let head = [
        started(&p, "t"),
        started_under(&c, Some(&p), "t"),
        started(&r, "t"),
    ];
    let line = |uuid, session, deltas: Option<&str>, total_cost| {
        Summary {
            uuid,
            session: Some(session),
            second: 5,
            deltas,
            total_cost,
            ..Summary::default()
        }
        .line()
    };
    let parent_deltas = models(&[("m", Some((10, 2)), Some(2.0))]);
    let child_deltas = models(&[("m", Some((7, 1)), Some(1.0))]);
    for child_session in ["P", "C"] {
        let parent = requests(log(
            &p,
            None,
            &[&line("RP", "P", Some(&parent_deltas), None)],
        ));
        let child = requests(log(
            &c,
            None,
            &[&line("RC", child_session, Some(&child_deltas), None)],
        ));
        let before = project(&[&head, &parent, &child]);
        assert_eq!(observed(&before), (Some(10), Some(2)), "{child_session}");
        let zero = requests(log(&r, None, &[&line("RZ", "Z", None, Some(0.0))]));
        let after = project(&[&head, &parent, &child, &zero]);
        assert_eq!(observed(&after), (Some(10), Some(2)), "{child_session}");
        assert!(near(after.observed_estimated_cost_usd, 2.0), "{after:?}");
    }
}

#[test]
fn deltas_without_a_session_never_add_to_a_named_running_total() {
    let a = run(103);
    let head = [started(&a, "t")];
    let zero = models(&[("m", Some((0, 0)), Some(0.0))]);
    let grown = models(&[("m", Some((10, 2)), Some(2.0))]);
    let line = |uuid, session, second, deltas, totals| {
        Summary {
            uuid,
            session,
            second,
            deltas,
            totals,
            ..Summary::default()
        }
        .line()
    };
    let opening = line("R0", Some("S"), 1, None, Some(&zero));
    let closing = line("R2", Some("S"), 3, None, Some(&grown));
    let task = |session| {
        let middle = line("R1", session, 2, Some(&grown), None);
        project(&[
            &head,
            &requests(log(&a, None, &[&opening, &closing])),
            &requests(log(&a, None, &[&middle])),
        ])
    };
    let unnamed = task(None);
    assert_eq!(observed(&unnamed), (Some(10), Some(2)));
    assert!(
        near(unnamed.observed_estimated_cost_usd, 2.0),
        "{unnamed:?}"
    );
    let named = task(Some("S"));
    assert_eq!(observed(&named), (Some(10), Some(2)));
    let other = task(Some("T"));
    assert_eq!(observed(&other), (Some(20), Some(4)));
}

#[test]
fn a_cache_of_the_previous_layout_is_rebuilt_in_place() {
    let a = run(104);
    let head = [started(&a, "t")];
    let line = |uuid, second, turn| {
        Summary {
            uuid,
            session: Some("S"),
            second,
            turn: Some(turn),
            api: Some(17),
            ..Summary::default()
        }
        .line()
    };
    let batch = requests(log(
        &a,
        None,
        &[&line("R1", 1, (7, 3)), &line("R2", 2, (5, 1))],
    ));
    let dir = temp("previous-layout");
    let path = dir.join("art.sqlite");
    {
        let mut db = TelemetryDb::open(&path).unwrap();
        db.ingest_events(&head).unwrap();
        db.ingest_events(&batch).unwrap();
    }
    // The previous layout had no unit column for counter readings.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch(
            "DROP INDEX counter_observations_untimed;
             ALTER TABLE counter_observations DROP COLUMN unit;
             PRAGMA user_version = 15;",
        )
        .unwrap();
    let mut db = TelemetryDb::open(&path).unwrap();
    db.ingest_events(&head).unwrap();
    db.ingest_events(&batch).unwrap();
    let s = db.task_summary("t").unwrap();
    assert_eq!(observed(&s), (Some(12), Some(4)));
}

#[test]
fn a_time_in_another_copy_orders_a_reading_of_another_repository() {
    let (a, b) = (run(105), run(106));
    let zero = models(&[("m", Some((0, 0)), Some(0.0))]);
    let ten = models(&[("m", Some((10, 2)), Some(2.0))]);
    let at = |uuid: &str, second: u32, totals: &str, cost: f64, timed: bool| {
        let time = if timed {
            format!(r#""written_at":"2026-12-03T12:00:{second:02}.000Z","#)
        } else {
            String::new()
        };
        format!(
            r#"{{"type":"result","uuid":"{uuid}",{time}"session_id":"S","modelUsage":{totals},"total_cost_usd":{cost}}}"#
        )
    };
    let time_only =
        r#"{"type":"result","uuid":"U3","session_id":"S","written_at":"2026-12-03T12:00:03.000Z"}"#;
    let local = requests(log(
        &a,
        None,
        &[
            &at("U1", 1, &zero, 0.0, true),
            &at("U2", 2, &ten, 2.0, true),
        ],
    ));
    let together = requests(log(&b, None, &[&at("U3", 3, &ten, 2.0, true)]));
    let untimed = requests(log(&b, None, &[&at("U3", 3, &ten, 2.0, false)]));
    let time = requests(log(&b, None, &[time_only]));
    for (label, batches) in [
        ("together", vec![&together]),
        ("split", vec![&untimed, &time]),
        ("time first", vec![&time, &untimed]),
    ] {
        let root = temp(&format!("context-time-{label}"));
        append(&root, "demo", &a, &[started(&a, "t")]).unwrap();
        append(&root, "demo", &a, &local).unwrap();
        append(&root, "other", &b, &[started(&b, "u")]).unwrap();
        for batch in batches {
            append(&root, "other", &b, batch).unwrap();
        }
        let s = load(&root);
        assert_eq!(observed(&s), (Some(10), Some(2)), "{label}");
        assert!(near(s.observed_estimated_cost_usd, 2.0), "{label}: {s:?}");
    }
}

#[test]
fn a_time_looks_up_only_the_readings_that_wait_for_it() {
    let dir = temp("untimed-index");
    let path = dir.join("art.sqlite");
    drop(TelemetryDb::open(&path).unwrap());
    let conn = rusqlite::Connection::open(&path).unwrap();
    let plan: Vec<String> = conn
        .prepare(
            "EXPLAIN QUERY PLAN SELECT DISTINCT stream_key_json FROM counter_observations
             WHERE run_id = ?1 AND unit = ?2 AND order_ms IS NULL",
        )
        .unwrap()
        .query_map(["r", "u"], |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(
        plan.iter()
            .any(|step| step.contains("counter_observations_untimed")),
        "{plan:?}"
    );
}

#[test]
fn a_zero_reading_of_a_parent_never_erases_what_its_child_proves() {
    let (p, c) = (run(110), run(111));
    let head = [started(&p, "t"), started_under(&c, Some(&p), "t")];
    let zero = models(&[("m", Some((0, 0)), Some(0.0))]);
    let grown = models(&[("m", Some((10, 2)), Some(2.0))]);
    let partial = models(&[("m", Some((7, 1)), Some(1.0))]);
    let line = |uuid, session, second, deltas, totals| {
        Summary {
            uuid,
            session: Some(session),
            second,
            deltas,
            totals,
            ..Summary::default()
        }
        .line()
    };
    let child = requests(log(
        &c,
        None,
        &[
            &line("C0", "C", 1, None, Some(&zero)),
            &line("C1", "C", 2, Some(&partial), None),
            &line("C2", "C", 3, None, Some(&grown)),
        ],
    ));
    let before = project(&[&head, &child]);
    assert_eq!(observed(&before), (Some(10), Some(2)));
    assert!(near(before.observed_estimated_cost_usd, 2.0), "{before:?}");
    assert_eq!(before.estimated_cost_usd, None);
    // A first reading of the parent in another session, without a price.
    let unpriced = models(&[("m", Some((0, 0)), None)]);
    let parent = requests(log(&p, None, &[&line("P0", "Z", 1, None, Some(&unpriced))]));
    let after = project(&[&head, &child, &parent]);
    assert_eq!(observed(&after), (Some(10), Some(2)), "{after:?}");
    assert!(near(after.observed_estimated_cost_usd, 2.0), "{after:?}");
    assert_eq!(after.estimated_cost_usd, None);
    assert_eq!(exact(&after), (None, None));
}

#[test]
fn a_parent_that_states_only_its_cost_may_hold_its_child() {
    let (p, c) = (run(112), run(113));
    let head = [started(&p, "t"), started_under(&c, Some(&p), "t")];
    let child_deltas = models(&[("m", Some((7, 1)), Some(1.0))]);
    let child = requests(log(
        &c,
        None,
        &[&Summary {
            uuid: "C1",
            session: Some("C"),
            second: 2,
            deltas: Some(&child_deltas),
            ..Summary::default()
        }
        .line()],
    ));
    let total = |uuid, second, cost| {
        Summary {
            uuid,
            session: Some("P"),
            second,
            total_cost: Some(cost),
            ..Summary::default()
        }
        .line()
    };
    let (zero, two) = (
        models(&[("m", None, Some(0.0))]),
        models(&[("m", None, Some(2.0))]),
    );
    let model_total = |uuid, second, totals| {
        Summary {
            uuid,
            session: Some("P"),
            second,
            totals: Some(totals),
            ..Summary::default()
        }
        .line()
    };
    for (label, opening, closing) in [
        ("total", total("P0", 1, 0.0), total("P2", 3, 2.0)),
        (
            "model",
            model_total("P0", 1, &zero),
            model_total("P2", 3, &two),
        ),
    ] {
        let parent = requests(log(&p, None, &[&opening, &closing]));
        let s = project(&[&head, &child, &parent]);
        assert_eq!(observed(&s), (Some(7), Some(1)), "{label}");
        assert!(near(s.observed_estimated_cost_usd, 2.0), "{label}: {s:?}");
        assert_eq!(s.estimated_cost_usd, None, "{label}");
    }
}

#[test]
fn a_delta_of_one_model_never_fills_the_gap_of_another() {
    let a = run(114);
    let head = [started(&a, "t")];
    let zero = models(&[("B", Some((0, 0)), Some(0.0))]);
    let grown = models(&[("B", Some((5, 0)), Some(1.0))]);
    let partial = models(&[("B", Some((3, 0)), Some(0.5))]);
    let other = models(&[("A", Some((2, 0)), Some(0.5))]);
    let line = |uuid, session, second, deltas, totals| {
        Summary {
            uuid,
            session,
            second,
            deltas,
            totals,
            ..Summary::default()
        }
        .line()
    };
    let named = requests(log(
        &a,
        None,
        &[
            &line("R0", Some("S"), 1, None, Some(&zero)),
            &line("R1", Some("S"), 2, Some(&partial), None),
            &line("R2", Some("S"), 3, None, Some(&grown)),
        ],
    ));
    for session in [None, Some("S"), Some("T")] {
        let floating = requests(log(
            &a,
            None,
            &[&line("RA", session, 4, Some(&other), None)],
        ));
        let s = project(&[&head, &named, &floating]);
        assert_eq!(observed(&s), (Some(7), Some(0)), "{session:?}: {s:?}");
        assert_eq!(exact(&s).0, None, "{session:?}");
        assert!(
            near(s.observed_estimated_cost_usd, 1.5),
            "{session:?}: {s:?}"
        );
        assert_eq!(s.estimated_cost_usd, None, "{session:?}");
    }
}

#[test]
fn a_model_whose_counter_proves_unpriced_usage_leaves_the_cost_incomplete() {
    let a = run(115);
    let head = [started(&a, "t")];
    let line = |uuid, second, deltas, totals| {
        Summary {
            uuid,
            session: Some("S"),
            second,
            deltas,
            totals,
            ..Summary::default()
        }
        .line()
    };
    let zero = models(&[("B", Some((0, 0)), None)]);
    let priced = models(&[("A", Some((4, 1)), Some(2.0))]);
    let grown = models(&[("B", Some((7, 1)), None)]);
    let lines = [
        line("R1", 1, None, Some(&zero)),
        line("R2", 2, Some(&priced), None),
        line("R3", 3, None, Some(&grown)),
    ];
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let s = project(&[&head, &requests(log(&a, None, &lines))]);
    assert_eq!(observed(&s), (Some(11), Some(2)));
    assert!(near(s.observed_estimated_cost_usd, 2.0), "{s:?}");
    assert_eq!(s.estimated_cost_usd, None);
    // A zero reading of a model without a price changes nothing.
    let still = line("R3", 3, None, Some(&zero));
    let s = project(&[
        &head,
        &requests(log(&a, None, &[lines[0], lines[1], &still])),
    ]);
    assert_eq!(s.estimated_cost_usd, Some(2.0));
}

#[test]
fn a_subagent_message_that_per_model_deltas_count_is_never_added_again() {
    let a = run(116);
    let head = [started(&a, "t")];
    let sub = r#"{"type":"assistant","uuid":"Usub","session_id":"S","parent_tool_use_id":"toolu_1","message":{"id":"sub","model":"m","usage":{"input_tokens":3,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":3}}}"#;
    let top = r#"{"type":"assistant","uuid":"Utop","session_id":"S","message":{"id":"top","model":"m","usage":{"input_tokens":5,"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":4}}}"#;
    // The deltas count the turn and the subagent message: 8/7.
    let deltas = models(&[("m", Some((8, 7)), Some(1.0))]);
    let ended = Summary {
        uuid: "R",
        session: Some("S"),
        second: 2,
        turn: Some((5, 4)),
        deltas: Some(&deltas),
        ..Summary::default()
    }
    .line();
    // One copy ends before the result; another drops the subagent message.
    let cut = requests(log(&a, None, &[sub, top]));
    let rest = requests(log(&a, None, &[top, &ended]));
    let s = project(&[&head, &cut, &rest]);
    assert_eq!(observed(&s), (Some(8), Some(7)), "{s:?}");
    assert!(
        matches!(exact(&s), (None | Some(8), None | Some(7))),
        "{s:?}"
    );
    let full = requests(log(&a, None, &[sub, top, &ended]));
    let s = project(&[&head, &full]);
    assert_eq!(exact(&s), (Some(8), Some(7)), "{s:?}");
}

#[test]
fn a_copy_that_drops_a_result_never_moves_a_subagent_message_out_of_its_deltas() {
    let a = run(117);
    let head = [started(&a, "t")];
    let line = |id: &str, sub: bool, input: u64, output: u64| {
        let parent = if sub {
            r#","parent_tool_use_id":"toolu_1""#
        } else {
            ""
        };
        format!(
            r#"{{"type":"assistant","uuid":"U{id}","session_id":"S"{parent},"message":{{"id":"{id}","model":"m","usage":{{"input_tokens":{input},"cache_read_input_tokens":0,"cache_creation_input_tokens":0,"output_tokens":{output}}}}}}}"#
        )
    };
    let (sub, first, second) = (
        line("s", true, 6, 2),
        line("t", false, 2, 3),
        line("u", false, 3, 3),
    );
    // The first turn's deltas count its subagent message: 8/5.
    let deltas = models(&[("m", Some((8, 5)), Some(1.0))]);
    let r0 = Summary {
        uuid: "R0",
        session: Some("S"),
        second: 1,
        turn: Some((2, 3)),
        deltas: Some(&deltas),
        ..Summary::default()
    }
    .line();
    let r1 = Summary {
        uuid: "R1",
        session: Some("S"),
        second: 2,
        turn: Some((3, 3)),
        ..Summary::default()
    }
    .line();
    // One copy drops the first turn's message and result, so it names the
    // second result for the subagent message.
    let dropped = requests(log(&a, None, &[&sub, &second, &r1]));
    let kept = requests(log(&a, None, &[&first, &r0]));
    let s = project(&[&head, &dropped, &kept]);
    assert_eq!(observed(&s), (Some(11), Some(8)), "{s:?}");
    let full = requests(log(&a, None, &[&sub, &first, &r0, &second, &r1]));
    let s = project(&[&head, &full]);
    assert_eq!(observed(&s), (Some(11), Some(8)), "{s:?}");
}
