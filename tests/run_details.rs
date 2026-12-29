//! Run measurements must survive projection and be independent of the selected rows.
mod support;

use agent_run_tracker::adapters::codex::parse_codex_jsonl;
use agent_run_tracker::schema::{EventEnvelope, EventPayload, RunRole, RunStatus};
use agent_run_tracker::store::{RecordKind, TelemetryDb};
use support::{
    Message, linked, message, reading, run, started, started_under, task, thread_reading,
};

fn timed(id: &str, role: RunRole, at: i64, wall: u64) -> [EventEnvelope; 2] {
    let mut start = started(id);
    let end = at + i64::try_from(wall).unwrap();
    start.recorded_at_ms = Some(at);
    let EventPayload::RunStarted {
        role: actual,
        started_at_ms,
        provenance,
        ..
    } = &mut start.payload
    else {
        unreachable!()
    };
    *actual = role;
    *started_at_ms = at;
    let finish = EventEnvelope {
        ingest_event_id: format!("art_cli:{id}:run_ended"),
        recorded_at_ms: Some(end),
        payload: EventPayload::RunEnded {
            status: RunStatus::Succeeded,
            ended_at_ms: end,
            run_wall_time_ms: wall,
            known_wait_time_ms: None,
            tool_gaps: Vec::new(),
            removed: Default::default(),
            provenance: provenance.clone(),
        },
        ..start.clone()
    };
    [start, finish]
}

#[test]
fn the_same_task_totals_preserve_different_role_shares_and_intervals() {
    let (a, b, t) = (run(1), run(2), task(1));
    let mut baseline = None;
    for (x, y, offset) in [(9000, 1000, 1719), (1000, 9000, 1719), (9000, 1000, 0)] {
        let [a_start, a_end] = timed(&a, RunRole::Implementation, 1, 1719);
        let [b_start, b_end] = timed(&b, RunRole::Review, 1 + offset, 918);
        let events = [
            a_start,
            linked(&a, &t),
            thread_reading(&a, "A", "I0", 2, 0, 0),
            thread_reading(&a, "A", "I", 100, x * 4 / 5, x / 5),
            a_end,
            b_start,
            linked(&b, &t),
            thread_reading(&b, "B", "R0", 2 + offset, 0, 0),
            thread_reading(&b, "B", "R", 101 + offset, y * 4 / 5, y / 5),
            b_end,
        ];
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&events).unwrap();
        let full = db.task_summary(&t).unwrap();
        assert_eq!(full.total_tokens, None);
        assert_eq!(
            (full.observed_input_tokens, full.observed_output_tokens),
            (Some(8000), Some(2000))
        );
        let doctor = db.doctor_report().unwrap();
        assert_eq!(doctor.lower_bound_runs.len(), 2);
        assert!(doctor.completeness_gaps.is_empty());
        // Moving the review shifts both administrative timestamps but
        // must preserve elapsed time, work evidence and all task totals.
        let mut comparable = full.clone();
        let end = comparable.runs[1].end_declaration.as_mut().unwrap();
        assert_eq!(end.ended_at_ms, 919 + offset);
        end.ended_at_ms -= offset;
        let timing = &mut comparable.runs[1].timing;
        assert_eq!(timing.registered_at_ms, Some(1 + offset));
        assert_eq!(timing.closed_at_ms, Some(919 + offset));
        assert_eq!(timing.registration_elapsed_ms, Some(918));
        assert_eq!(timing.observation_span_ms, None);
        assert_eq!(timing.work_elapsed_ms, None);
        *timing.registered_at_ms.as_mut().unwrap() -= offset;
        *timing.closed_at_ms.as_mut().unwrap() -= offset;
        assert_eq!(
            &comparable,
            baseline.get_or_insert_with(|| comparable.clone())
        );
        let rows = db.run_details(&t, None).unwrap();
        assert_eq!(rows.len(), 2);
        for (i, tokens) in [x, y].into_iter().enumerate() {
            assert_eq!(rows[i].run, full.runs[i]);
            assert_eq!(rows[i].harness_id, "openai/codex/cli");
            let usage = &rows[i].direct;
            assert_eq!(usage.tokens.exact.total_tokens, None);
            let observed = usage.tokens.observed.as_ref().unwrap();
            assert_eq!(observed.total_tokens, Some(tokens));
            assert_eq!(observed.input_tokens, Some(tokens * 4 / 5));
            assert_eq!(observed.output_tokens, Some(tokens / 5));
            assert_eq!(usage.models[0].kind, RecordKind::Snapshot);
            assert!(usage.models[0].tokens.is_none());
            assert!(rows[i].tree_records.is_none());
        }
        assert_eq!(rows[0].run.wall_time_ms, Some(1719));
        assert_eq!(rows[1].run.wall_time_ms, Some(918));
        assert_eq!(rows[1].started_at_ms, Some(1 + offset));
        assert_eq!(rows[1].ended_at_ms, Some(919 + offset));
        db.ingest_events(&events).unwrap();
        assert_eq!(db.run_details(&t, Some(&b)).unwrap(), rows[1..]);
    }
}

#[test]
fn filter_does_not_reset_counters_or_disclose_unrelated_runs() {
    let (a, b) = (run(1), run(2));
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        started(&a),
        linked(&a, &task(1)),
        reading(&a, "a", 100, 100, 40),
        started(&b),
        linked(&b, &task(2)),
        linked(&b, &task(1)),
        reading(&b, "b", 200, 110, 45),
    ])
    .unwrap();
    let details = db.run_details(&task(2), Some(&b)).unwrap();
    assert_eq!(details.len(), 1);
    assert_eq!(details[0].run.task_ids, [task(1), task(2)]);
    assert!(details[0].run.shared);
    assert_eq!(
        details[0]
            .direct
            .tokens
            .observed
            .as_ref()
            .unwrap()
            .total_tokens,
        Some(15)
    );
    assert_eq!(details[0].direct.tokens.exact.reasoning_output_tokens, None);
    assert_eq!(details, db.run_details(&task(1), Some(&b)).unwrap());
    assert!(db.run_details(&task(2), Some(&a)).unwrap().is_empty());
    assert!(db.run_details(&task(3), None).unwrap().is_empty());
}

#[test]
fn zero_missing_and_a_missing_counter_baseline_are_distinct() {
    let (a, b, c) = (run(1), run(2), run(3));
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let [start, end] = timed(&a, RunRole::Review, 1, 0);
    db.ingest_events(&[
        start,
        linked(&a, &task(1)),
        reading(&a, "zero", 1, 0, 0),
        end,
        started(&b),
        linked(&b, &task(1)),
        started(&c),
        linked(&c, &task(1)),
    ])
    .unwrap();
    let log = r#"{"type":"thread.started","thread_id":"unseen"}
{"timestamp_ms":10,"type":"turn.completed","model":"m","missing_initial_baseline":true,"usage":{"input_tokens":200,"cached_input_tokens":30,"output_tokens":60,"reasoning_output_tokens":5}}
{"timestamp_ms":20,"type":"turn.completed","model":"m","missing_initial_baseline":true,"usage":{"input_tokens":220,"cached_input_tokens":40,"output_tokens":72,"reasoning_output_tokens":7}}
"#;
    let events = parse_codex_jsonl(&c, Some("C"), "prod", None, "1", log).unwrap();
    db.ingest_events(&events).unwrap();
    let rows = db.run_details(&task(1), None).unwrap();
    assert_eq!(rows[0].run.wall_time_ms, Some(0));
    assert_eq!(rows[0].direct.tokens.exact.total_tokens, None);
    let zero = rows[0].direct.tokens.observed.as_ref().unwrap();
    assert_eq!(zero.total_tokens, Some(0));
    assert_eq!(zero.reasoning_output_tokens, Some(0));
    assert_eq!(rows[1].run.wall_time_ms, None);
    assert_eq!(rows[1].ended_at_ms, None);
    assert!(rows[1].direct.tokens.exact.total_tokens.is_none());
    assert_eq!(rows[1].direct.tokens.exact.reasoning_output_tokens, None);
    assert!(rows[1].direct.tokens.observed.is_none());
    assert!(rows[1].direct.models.is_empty());
    let incomplete = &rows[2].direct;
    assert!(incomplete.missing_initial_baseline);
    assert_eq!(incomplete.tokens.exact.total_tokens, None);
    let lower = incomplete.tokens.observed.as_ref().unwrap();
    assert_eq!(lower.total_tokens, Some(32));
    assert_eq!(lower.cache_read_input_tokens, Some(10));
    assert_eq!(lower.reasoning_output_tokens, Some(2));
    assert_eq!(lower.uncached_input_tokens, None);
}

#[test]
fn reopening_a_cached_zero_share_does_not_require_rewriting_the_counter() {
    let (a, b) = (run(1), run(2));
    let events = [
        started(&a),
        linked(&a, &task(1)),
        reading(&a, "first", 10, 2, 1),
        started(&b),
        linked(&b, &task(2)),
        reading(&b, "next", 20, 5, 1),
    ];
    let root = support::temp("zero-share");
    let path = root.join("projection.db");
    {
        let mut db = TelemetryDb::open(&path).unwrap();
        db.ingest_events(&events).unwrap();
    }
    // Rebuilding must preserve the same absent fields as earlier caches.
    // They are part of the v1 Task link binding.
    let conn = rusqlite::Connection::open(&path).unwrap();
    let projected: (Option<i64>, Option<i64>) = conn
        .query_row(
            "SELECT reasoning_output_tokens, lo_reasoning_output_tokens
             FROM requests WHERE output_tokens = 0",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(projected, (None, None));
    drop(conn);

    let db = TelemetryDb::open(&path).unwrap();
    let summary = db.task_summary(&task(2)).unwrap();
    assert_eq!(summary.observed_output_tokens, Some(0));
    assert_eq!(summary.observed_input_tokens, Some(3));
    assert_eq!(summary.total_tokens, None);
    let detail = db.run_details(&task(2), None).unwrap();
    assert_eq!(
        detail[0]
            .direct
            .tokens
            .observed
            .as_ref()
            .unwrap()
            .reasoning_output_tokens,
        Some(0)
    );
    drop(db);
    let conn = rusqlite::Connection::open(&path).unwrap();
    let counts: (i64, i64) = conn
        .query_row(
            "SELECT count(*), count(reasoning_output_tokens) FROM counter_observations",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (2, 0));
    drop(conn);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn scoped_records_stay_separate_from_a_child_and_from_each_other() {
    let (a, b) = (run(1), run(2));
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[
        started(&a),
        linked(&a, &task(1)),
        started_under(&b, Some(&a)),
        linked(&b, &task(1)),
        message("P1", 0, 10, 2).request(&a),
        Message {
            sidechain: true,
            ..message("P2", 10, 4, 3)
        }
        .request(&a),
        Message {
            session: "C",
            ..message("C1", 20, 4, 3)
        }
        .request(&b),
    ])
    .unwrap();
    let rows = db.run_details(&task(1), None).unwrap();
    let parent = &rows[0];
    assert_eq!(parent.direct.tokens.exact.total_tokens, None);
    assert_eq!(
        parent.direct.tokens.observed.as_ref().unwrap().total_tokens,
        Some(12)
    );
    let tree = parent.tree_records.as_ref().unwrap();
    assert_eq!(tree.tokens.observed.as_ref().unwrap().total_tokens, Some(7));
    assert!(rows[1].tree_records.is_none());
    assert_eq!(
        rows[1]
            .direct
            .tokens
            .observed
            .as_ref()
            .unwrap()
            .total_tokens,
        Some(7)
    );
    let task_view = db.task_summary(&task(1)).unwrap();
    assert_eq!(task_view.observed_input_tokens, Some(18));
    assert_eq!(task_view.observed_output_tokens, Some(8));
    assert_eq!(task_view.total_tokens, None);
    assert_eq!(db.run_details(&task(1), Some(&a)).unwrap(), rows[..1]);
}

#[test]
fn models_and_effective_efforts_are_separate_and_ordered() {
    let id = run(1);
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let records = [
        ("p1", 0, "openai/gpt-5.4", "high", 10),
        ("p2", 5, "openai/gpt-5.4", "low", 20),
        ("p3", 10, "openai/gpt-5.4", "high", 30),
        ("p4", 15, "anthropic/claude-sonnet-4-6", "medium", 40),
    ];
    let mut events = vec![started(&id), linked(&id, &task(1))];
    for (msg, at, model, effort, input) in records {
        let mut e = message(msg, at, input, 1).request(&id);
        let EventPayload::RequestCompleted {
            raw_model_id,
            effort: levels,
            ..
        } = &mut e.payload
        else {
            unreachable!()
        };
        *raw_model_id = model.to_owned();
        levels.reported_effort = Some(effort.to_owned());
        events.push(e);
    }
    db.ingest_events(&events).unwrap();
    let rows = db.run_details(&task(1), None).unwrap();
    let groups = &rows[0].direct.models;
    assert_eq!(groups.len(), 3);
    let actual: Vec<_> = groups
        .iter()
        .map(|g| {
            (
                g.effort.as_deref(),
                g.records,
                g.tokens
                    .as_ref()
                    .unwrap()
                    .observed
                    .as_ref()
                    .unwrap()
                    .total_tokens,
            )
        })
        .collect();
    assert_eq!(
        actual,
        [
            (Some("medium"), 1, Some(41)),
            (Some("high"), 2, Some(42)),
            (Some("low"), 1, Some(21))
        ]
    );
    assert_eq!(groups[1].model_id.as_deref(), Some("openai/gpt-5.4"));
    let json = serde_json::to_value(&rows[0]).unwrap();
    assert_eq!(json["direct"]["tokens"]["observed"]["total_tokens"], 104);
    assert_eq!(json["run_id"], id);
    assert!(json.get("tree_records").is_none());
}

#[test]
fn tree_only_and_unknown_model_do_not_create_an_own_or_model_total() {
    let (a, b) = (run(1), run(2));
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let mut anon = message("anon", 5, 3, 1).request(&b);
    let EventPayload::RequestCompleted { raw_model_id, .. } = &mut anon.payload else {
        unreachable!()
    };
    *raw_model_id = "unknown".to_owned();
    db.ingest_events(&[
        started(&a),
        linked(&a, &task(1)),
        Message {
            sidechain: true,
            ..message("side", 0, 4, 3)
        }
        .request(&a),
        started(&b),
        linked(&b, &task(1)),
        anon,
    ])
    .unwrap();
    let rows = db.run_details(&task(1), None).unwrap();
    assert!(rows[0].direct.models.is_empty());
    assert_eq!(rows[0].direct.tokens.exact.total_tokens, None);
    assert!(rows[0].direct.tokens.observed.is_none());
    let tree = rows[0].tree_records.as_ref().unwrap();
    assert_eq!(tree.tokens.observed.as_ref().unwrap().total_tokens, Some(7));
    let unlabeled = &rows[1].direct;
    assert_eq!(
        unlabeled.tokens.observed.as_ref().unwrap().total_tokens,
        Some(4)
    );
    assert!(unlabeled.models[0].model_id.is_none());
    assert!(unlabeled.models[0].tokens.is_none());
}

#[test]
fn the_cache_and_reasoning_parts_do_not_inflate_usage() {
    let id = run(2);
    let mut db = TelemetryDb::open_in_memory().unwrap();
    let usage = serde_json::json!({"input_tokens":10, "cache_read_input_tokens":25,
        "cache_creation_input_tokens":15, "output_tokens":7});
    let msg = Message {
        usage: Some(usage),
        ..message("partition", 0, 10, 7)
    }
    .request(&id);
    db.ingest_events(&[started(&id), linked(&id, &task(2)), msg])
        .unwrap();
    let rows = db.run_details(&task(2), Some(&id)).unwrap();
    let actual = rows[0].direct.tokens.observed.as_ref().unwrap();
    assert_eq!(actual.input_tokens, Some(50));
    assert_eq!(actual.uncached_input_tokens, Some(10));
    assert_eq!(actual.cache_read_input_tokens, Some(25));
    assert_eq!(actual.cache_write_input_tokens, Some(15));
    assert_eq!(actual.total_tokens, Some(57));
    let other = run(3);
    let log = r#"{"type":"thread.started","thread_id":"cache"}
{"timestamp_ms":1,"type":"turn.completed","model":"m","usage":{"input_tokens":0,"cached_input_tokens":0,"cache_write_input_tokens":0,"output_tokens":0,"reasoning_output_tokens":0}}
{"timestamp_ms":10,"type":"turn.completed","model":"m","usage":{"input_tokens":50,"cached_input_tokens":25,"cache_write_input_tokens":15,"output_tokens":7,"reasoning_output_tokens":5}}
"#;
    db.ingest_events(&[started(&other), linked(&other, &task(3))])
        .unwrap();
    db.ingest_events(&parse_codex_jsonl(&other, Some("X"), "prod", None, "1", log).unwrap())
        .unwrap();
    let rows = db.run_details(&task(3), None).unwrap();
    let actual = rows[0].direct.tokens.observed.as_ref().unwrap();
    assert_eq!(actual.total_tokens, Some(57));
    assert_eq!(actual.cache_read_input_tokens, Some(25));
    assert_eq!(actual.reasoning_output_tokens, Some(5));
    assert_eq!(actual.uncached_input_tokens, None);
}

#[test]
fn malformed_selectors_never_change_the_scope_or_echo_the_input() {
    let db = TelemetryDb::open_in_memory().unwrap();
    for (item, selector) in [
        ("private.txt", None),
        (&*task(1), Some("private.txt")),
        (&*task(1), Some("run_01")),
    ] {
        let err = db.run_details(item, selector).unwrap_err();
        assert!(!err.contains("private.txt"));
    }
}
