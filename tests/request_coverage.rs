mod support;

use agent_run_tracker::adapters::antigravity::parse_antigravity_jsonl;
use agent_run_tracker::request_coverage::{
    CompleteMembership, RequestCoverage, RequestGap, RequestScope, VerifiedManifest, selected,
};
use agent_run_tracker::schema::EventPayload;
use agent_run_tracker::store::{TelemetryDb, breakdown::By};
use support::{linked, reading, run, started, task};

const TREE: RequestScope<'static> = RequestScope {
    population: "tree+x",
    cutoff: "10",
};

fn manifest<'a>(members: &'a [&'a str]) -> VerifiedManifest<'a> {
    VerifiedManifest {
        scope: TREE,
        members: CompleteMembership::UpstreamList(members),
    }
}

use agent_run_tracker::request_coverage::tokens::{
    Part::{self, *},
    VerifiedSummary, reconcile,
};

fn summary(part: Option<Part>, tokens: u64) -> VerifiedSummary<'static> {
    VerifiedSummary {
        scope: TREE,
        part,
        tokens,
    }
}

#[test]
fn s01_s04_detail_breaks_down_both_summaries_and_disagreement_keeps_the_bound() {
    let details = [
        ("a", Main, Some(600)),
        ("b", Main, Some(400)),
        ("c", Descendants, Some(200)),
    ];
    let book = manifest(&["a", "b", "c"]);
    let main = summary(Some(Main), 1000);
    let tree = summary(None, 1200);
    for order in [[main, tree], [tree, main]] {
        let r = reconcile(TREE, details, &[], &order).unwrap();
        assert_eq!(
            (
                r.requests.observed_request_count,
                r.requests.exact_request_count
            ),
            (3, None)
        );
        assert_eq!(
            (r.lower, r.exact, r.unassigned, r.conflict),
            (Some(1200), Some(1200), Some(0), false)
        );
        let full = reconcile(TREE, details, &[book], &order).unwrap();
        assert_eq!(full.requests.exact_request_count, Some(3));
        assert_eq!(
            full,
            reconcile(TREE, details.into_iter().rev(), &[book], &[]).unwrap()
        );
    }
    let bad = summary(None, 1100);
    for claims in [vec![bad], vec![bad, tree], vec![tree, bad, tree]] {
        let r = reconcile(TREE, details, &[book], &claims).unwrap();
        assert_eq!(r.requests.exact_request_count, Some(3));
        assert_eq!((r.lower, r.exact, r.conflict), (Some(1200), None, true));
    }
}

#[test]
fn s02_s03_s05_s07_absence_is_unknown_and_mixed_summaries_do_not_count() {
    let mut other = summary(None, 8000);
    other.scope.population = "context-and-auxiliary";
    let no_calls = reconcile(TREE, [], &[], &[other]).unwrap();
    assert_eq!((no_calls.lower, no_calls.exact), (None, None));
    let only = reconcile(TREE, [], &[], &[summary(None, 1200)]).unwrap();
    assert_eq!(only.requests, no_calls.requests);
    assert_eq!(only.requests.observed_request_count, 0);
    assert_eq!(only.requests.exact_request_count, None);
    assert_eq!((only.exact, only.unassigned), (Some(1200), Some(1200)));
    let r = reconcile(
        TREE,
        [("a", Main, Some(1000)), ("b", Descendants, None)],
        &[manifest(&["a", "b"])],
        &[summary(Some(Main), 1000), other],
    )
    .unwrap();
    assert_eq!(r.requests.exact_request_count, Some(2));
    assert_eq!((r.lower, r.exact, r.unassigned), (Some(1000), None, None));
    let r = reconcile(TREE, [("a", Main, None)], &[manifest(&["a"])], &[]).unwrap();
    assert_eq!((r.lower, r.exact), (None, None));
    let r = reconcile(TREE, [], &[manifest(&[])], &[]).unwrap();
    assert_eq!((r.lower, r.exact), (Some(0), Some(0)));
}

#[test]
fn s06_s08_reconnect_retry_unallocated_work_and_late_zero() {
    let child = ("c", Descendants, Some(200));
    let sdk = summary(None, 1200);
    let r = reconcile(TREE, [child, child], &[], &[sdk, sdk]).unwrap();
    assert_eq!((r.exact, r.unassigned), (Some(1200), Some(1000)));
    assert_eq!(
        (
            r.requests.observed_request_count,
            r.requests.exact_request_count
        ),
        (1, None)
    );
    let retry = ("retry", Descendants, Some(200));
    let book = manifest(&["c", "retry"]);
    let r = reconcile(TREE, [child, retry, child], &[book], &[]).unwrap();
    assert_eq!(
        (r.exact, r.requests.exact_request_count),
        (Some(400), Some(2))
    );
    for (rows, proofs, count) in [
        (vec![child], vec![], None),
        (vec![child], vec![book], None),
        (
            vec![child, ("retry", Descendants, Some(0))],
            vec![book],
            Some(2),
        ),
    ] {
        let r = reconcile(TREE, rows.clone(), &proofs, &[summary(None, 200)]).unwrap();
        assert_eq!(r.requests.observed_request_count, rows.len());
        assert_eq!(r.requests.exact_request_count, count);
        assert_eq!((r.lower, r.exact), (Some(200), Some(200)));
    }
    let changed = ("c", Main, Some(200));
    assert!(reconcile(TREE, [child, changed], &[], &[]).is_err());
    assert!(reconcile(TREE, [child, ("b", Main, Some(u64::MAX))], &[], &[]).is_err());
}

#[test]
fn a_matching_manifest_does_not_hide_another_active_manifest() {
    let ab = manifest(&["a", "b"]);
    let ac = manifest(&["a", "c"]);
    let mut requests = RequestCoverage::default();
    requests.observe("a");
    requests.observe("b");
    for proofs in [[ab, ac], [ac, ab]] {
        let result = requests.reconcile(TREE, &proofs);
        assert_eq!(result.observed_request_count, 2);
        assert_eq!(result.exact_request_count, None);
        assert_eq!(result.gaps, [RequestGap::ConflictingManifests]);
    }
    let equivalent = VerifiedManifest {
        scope: TREE,
        members: CompleteMembership::GapFreeInterval(&["b", "a"]),
    };
    assert_eq!(
        requests
            .reconcile(TREE, &[ab, equivalent, ab])
            .exact_request_count,
        Some(2)
    );
}

#[test]
fn same_size_wrong_keys_and_other_cutoffs_cannot_prove_membership() {
    let mut members = RequestCoverage::default();
    members.observe("a");
    members.observe("c");
    let result = members.reconcile(TREE, &[manifest(&["a", "b"])]);
    assert_eq!(
        result.gaps,
        [RequestGap::MissingMembers, RequestGap::UnexpectedMembers]
    );
    let ac = manifest(&["a", "c"]);
    for other in [
        RequestScope {
            cutoff: "11",
            ..TREE
        },
        RequestScope {
            population: "child",
            ..TREE
        },
    ] {
        assert_eq!(members.reconcile(other, &[ac]), members.resolve());
    }
    let frozen = members.reconcile(TREE, &[ac]);
    members.observe("d");
    let late = members.reconcile(TREE, &[ac]);
    assert_eq!(late.observed_request_count, 3);
    assert!(!late.request_count_known);
    assert_eq!(late.gaps, [RequestGap::UnexpectedMembers]);
    assert_eq!(
        members
            .reconcile(TREE, &[manifest(&["a", "c", "d"])])
            .exact_request_count,
        Some(3)
    );
    assert_eq!(frozen.exact_request_count, Some(2));
}

#[test]
fn only_explicit_no_call_proof_establishes_zero() {
    let mut requests = RequestCoverage::default();
    assert_eq!(requests.resolve().exact_request_count, None);
    assert_eq!(
        requests
            .reconcile(TREE, &[manifest(&[])])
            .exact_request_count,
        Some(0)
    );
    assert_eq!(
        requests
            .reconcile(TREE, &[manifest(&[" "])])
            .exact_request_count,
        None
    );
    requests.unresolved();
    let unresolved = requests.reconcile(TREE, &[manifest(&[])]);
    assert_eq!(unresolved.gaps, [RequestGap::UnresolvedIdentity]);
    assert_eq!(unresolved.exact_request_count, None);
}

#[test]
fn s08_late_zero_request_changes_membership_without_changing_tokens() {
    let id = run(1);
    let task_id = task(9);
    let mut start = started(&id);
    if let EventPayload::RunStarted { harness_id, .. } = &mut start.payload {
        *harness_id = "google/antigravity/desktop".to_owned();
    }
    let log = r#"{"step_index":1,"source":"MODEL","type":"PLANNER_RESPONSE","status":"DONE","created_at":"2026-12-04T02:39:30Z","model":"gemini-4-neon-medium","input_tokens":180,"output_tokens":20}
{"step_index":2,"source":"MODEL","type":"PLANNER_RESPONSE","status":"ERROR","created_at":"2026-12-04T02:39:33Z","model":"gemini-4-neon-medium","input_tokens":0,"output_tokens":0}
"#;
    let events = parse_antigravity_jsonl(&id, "test", Some("session"), log).unwrap();
    assert_eq!(events.len(), 2);
    // Independent synthetic upstream list, derived from the fixture's
    // specified step numbers, never from the observed output.
    use agent_run_tracker::identity::{ANTIGRAVITY, AntigravityPart, PublicAnchor, RecordKey};
    let key = |step| {
        RecordKey::Antigravity {
            anchor: PublicAnchor::derive(ANTIGRAVITY, "session"),
            step,
            part: AntigravityPart::Request,
        }
        .encode()
    };
    let (a, b, c) = (key(1), key(2), key(3));
    let ab = [a.as_str(), b.as_str()];
    let ac = [a.as_str(), c.as_str()];
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let head = [start, linked(&id, &task_id), linked(&id, &task(10))];
    db.ingest_events(&head).unwrap();
    for (n, proofs, exact) in [
        (1, vec![], None),
        (1, vec![manifest(&ab)], None),
        (2, vec![manifest(&ab)], Some(2)),
        (2, vec![manifest(&ac), manifest(&ab)], None),
    ] {
        let rows = &events[..n];
        let preview = selected(rows);
        let result = preview.reconcile(TREE, &proofs);
        assert_eq!(result.observed_request_count, n);
        assert_eq!(result.exact_request_count, exact);
        if proofs.len() == 2 {
            assert_eq!(result.gaps, [RequestGap::ConflictingManifests]);
        }
        db.ingest_events(rows).unwrap();
        assert_eq!(db.ingest_events(rows).unwrap(), 0);
        let report = db.task_summary(&task_id).unwrap();
        assert_eq!(report.total_tokens, Some(200));
        assert_eq!(report.single_model_requests, n);
        // The published input lacks the synthetic test proof. All live
        // views must therefore agree on the conservative projection.
        let counts = preview.resolve();
        assert_eq!(counts.exact_request_count, None);
        assert_eq!(report.request_coverage, counts);
        assert_eq!(db.task_summary(&task(10)).unwrap().request_coverage, counts);
        assert_eq!(
            db.run_details(&task_id, None).unwrap()[0].request_coverage,
            counts
        );
        assert_eq!(
            db.task_breakdown(&task_id, By::All, false)
                .unwrap()
                .request_coverage,
            counts
        );
        assert_eq!(db.global_summary().unwrap().request_coverage, counts);
        assert_eq!(db.doctor_report().unwrap().request_coverage, counts);
    }
}

#[test]
fn cumulative_readings_never_create_request_members() {
    let id = run(2);
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let events = [
        started(&id),
        linked(&id, &task(5)),
        reading(&id, "exec", 42, 360, 40),
    ];
    db.ingest_events(&events).unwrap();
    let report = db.task_summary(&task(5)).unwrap();
    assert_eq!(report.cumulative_turn_snapshots, 1);
    assert_eq!(report.request_coverage, selected(&events).resolve());
    assert_eq!(report.request_coverage.observed_request_count, 0);
    assert!(!report.request_coverage.request_count_known);
    assert_eq!(
        db.global_summary().unwrap().request_coverage,
        report.request_coverage
    );
}

#[test]
fn conflicting_parts_cannot_restore_a_disputed_tree_total() {
    let tree = summary(None, 300);
    let main = summary(Some(Main), 200);
    for summaries in [vec![tree], vec![tree, main], vec![main, tree]] {
        let r = reconcile(
            TREE,
            [("a", Main, Some(100))],
            &[manifest(&["a"])],
            &summaries,
        )
        .unwrap();
        assert_eq!(
            (r.lower, r.exact, r.unassigned, r.conflict),
            (Some(300), None, None, true)
        );
    }
}

#[test]
fn conflicting_main_totals_cannot_restore_the_whole_tree() {
    let a = summary(Some(Main), 100);
    let b = summary(Some(Main), 200);
    let children = summary(Some(Descendants), 50);
    let tree = summary(None, 300);
    for claims in [
        [tree, a, b, children],
        [b, children, a, tree],
        [a, children, tree, b],
    ] {
        let r = reconcile(TREE, [], &[], &claims).unwrap();
        assert_eq!(
            (r.lower, r.exact, r.unassigned, r.conflict),
            (Some(300), None, None, true)
        );
    }
}
