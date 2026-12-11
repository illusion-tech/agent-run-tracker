//! ZCode 会话库适配器的验收测试，对应
//! `docs/sources/zcode_session_store.md` 的「Coverage proof」的每一条。
//!
//! 夹具是合成的会话库 `tests/fixtures/zcode-session/`：表结构、行，以及行所声明的
//! 轮次合计（`turns.json`）。适配器不读的每一列、它不读的每一张表，都埋了同一段
//! 文本，`PLANTED` 是它的前缀。`turn-ended.sql` 与 `real-result.sql` 是引擎之后
//! 写进库里的行。

mod support;

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use agent_run_tracker::adapters::zcode::{self, Diagnostics, ZcodeFilter};
use agent_run_tracker::dedup::tool_time_stats;
use agent_run_tracker::identity::{RecordKey, ZcodePart};
use agent_run_tracker::redaction::check_public_redaction;
use agent_run_tracker::rules::record_violations;
use agent_run_tracker::schema::{
    Completeness, EventEnvelope, EventPayload, MetricMode, MetricScope, NormalizedUsage,
    Provenance, RunStatus, ToolStatus, public_source_anchor,
};
use agent_run_tracker::store::TelemetryDb;
use agent_run_tracker::validate::validate_data_repo;
use serde_json::{Value, json};
use support::{append, linked, run, started, task, temp, zcode_sql, zcode_store};

/// The time every time of the fixture is an offset from.
const T0: i64 = 1_797_000_000_000;
/// The session of the fixture that an import selects.
const SESSION: &str = "sess_fixture_0001";
/// The source of the records, as their identities begin.
const SOURCE: &str = "zcode_session_store";
/// The prefix of the text planted in every column the adapter does not read.
const PLANTED: &str = "PLANTED-zcode-fixture";

/// Copies of the fixture store, each in a directory of its own, removed with
/// the test.
struct Fixture {
    dir: PathBuf,
    store: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let dir = temp(&format!("zcode-{label}"));
        let store = zcode_store(&dir, "");
        Self { dir, store }
    }

    /// Another copy of the store, with `more` SQL run after its rows.
    fn variant(&self, label: &str, more: &str) -> PathBuf {
        zcode_store(&self.dir.join(label), more)
    }

    /// A SQLite file that holds `sql` and nothing of the fixture.
    fn plain(&self, name: &str, sql: &str) -> PathBuf {
        let path = self.dir.join(name);
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(sql)
            .unwrap();
        path
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn read(
    store: &Path,
    run_id: &str,
    anchor: Option<&str>,
    filter: ZcodeFilter,
) -> Result<zcode::Parsed, String> {
    zcode::parse(run_id, "prod_zcode", anchor, store, &filter)
}

/// The selected session of `store`, as records of `run_id`.
fn selected_for(run_id: &str, store: &Path, filter: ZcodeFilter) -> zcode::Parsed {
    read(store, run_id, Some(SESSION), filter).unwrap()
}

fn selected(store: &Path, filter: ZcodeFilter) -> zcode::Parsed {
    selected_for(&run(7), store, filter)
}

/// The error of an import of `store`.
fn refused(store: &Path, anchor: Option<&str>, filter: ZcodeFilter) -> String {
    read(store, &run(7), anchor, filter).unwrap_err()
}

/// Bounds, as offsets from [`T0`].
fn ranged(since_ms: Option<i64>, until_ms: Option<i64>) -> ZcodeFilter {
    ZcodeFilter {
        since_ms: since_ms.map(|ms| T0 + ms),
        until_ms: until_ms.map(|ms| T0 + ms),
        finalize: false,
    }
}

/// The record whose native event ID is `native_id`.
fn event<'a>(events: &'a [EventEnvelope], native_id: &str) -> &'a EventEnvelope {
    events
        .iter()
        .find(|event| event.native_event_id.as_deref() == Some(native_id))
        .unwrap_or_else(|| panic!("no record `{native_id}`"))
}

/// The native event IDs of the records, in file order.
fn ids(events: &[EventEnvelope]) -> Vec<&str> {
    events
        .iter()
        .filter_map(|event| event.native_event_id.as_deref())
        .collect()
}

struct Request<'a> {
    status: RunStatus,
    started_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
    request_latency_ms: Option<u64>,
    usage: &'a NormalizedUsage,
    raw_usage: Option<&'a Value>,
    provenance: &'a Provenance,
}

fn request_of<'a>(events: &'a [EventEnvelope], native_id: &str) -> Request<'a> {
    let EventPayload::RequestCompleted {
        status,
        started_at_ms,
        ended_at_ms,
        request_latency_ms,
        usage,
        raw_usage,
        provenance,
        ..
    } = &event(events, native_id).payload
    else {
        panic!("`{native_id}` is not a request");
    };
    Request {
        status: *status,
        started_at_ms: *started_at_ms,
        ended_at_ms: *ended_at_ms,
        request_latency_ms: *request_latency_ms,
        usage,
        raw_usage: raw_usage.as_deref(),
        provenance,
    }
}

struct Tool<'a> {
    name: &'a str,
    category: &'a str,
    status: ToolStatus,
    started_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
    provenance: &'a Provenance,
}

fn tool_of<'a>(events: &'a [EventEnvelope], native_id: &str) -> Tool<'a> {
    let EventPayload::ToolCallCompleted {
        tool_name,
        tool_category,
        status,
        started_at_ms,
        ended_at_ms,
        provenance,
        ..
    } = &event(events, native_id).payload
    else {
        panic!("`{native_id}` is not a tool call");
    };
    Tool {
        name: tool_name,
        category: tool_category,
        status: *status,
        started_at_ms: *started_at_ms,
        ended_at_ms: *ended_at_ms,
        provenance,
    }
}

/// Where a call ran, as its record states it.
fn execution(events: &[EventEnvelope], native_id: &str) -> Option<(i64, i64)> {
    let call = tool_of(events, native_id);
    Some((call.started_at_ms?, call.ended_at_ms?))
}

/// The gaps of a record. A record with a gap is partial; one without is complete.
fn gaps_of(provenance: &Provenance) -> Option<&str> {
    assert_eq!(
        provenance.gap_reason.is_some(),
        provenance.completeness != Completeness::Complete,
        "{}",
        provenance.gap_reason.as_deref().unwrap_or("complete")
    );
    provenance.gap_reason.as_deref()
}

/// A call the store gives no place: no start, no end, and the gap that says so.
fn unplaced(events: &[EventEnvelope], native_id: &str) {
    assert_eq!(execution(events, native_id), None, "{native_id}");
}

/// No fragment of the planted text, no session ID, nothing of another session,
/// and no column outside the contract's table reaches a record.
fn nothing_unread(events: &[EventEnvelope]) {
    // A column the adapter does not read, by table.
    const UNREAD: [&str; 18] = [
        "provider_id",
        "trace_id",
        "span_id",
        "assistant_message_id",
        "finish_reason",
        "error_message",
        "error_code",
        "first_token_at",
        "retry_count",
        "title",
        "directory",
        "slug",
        "project_id",
        "user_message_id",
        "exit_code",
        "output_bytes",
        "message",
        "part",
    ];
    for event in events {
        let json = serde_json::to_string(event).unwrap();
        assert!(!json.contains(PLANTED), "{json}");
        assert!(!json.contains("sess_fixture"), "{json}");
        assert!(!json.contains("req_other_1"), "{json}");
        assert!(!json.contains("call_other_1"), "{json}");
        for column in UNREAD {
            assert!(!json.contains(&format!("\"{column}\"")), "{json}");
        }
    }
}

/// Coverage proof, first and last bullets: each request and each tool call
/// once, and nothing but the contract's columns in any record.
#[test]
fn zcode_store_publishes_each_record_once_and_reports_what_it_leaves() {
    let fixture = Fixture::new("whole");
    let parsed = selected(&fixture.store, ZcodeFilter::default());
    let events = &parsed.events;

    // 19 requests and 16 calls of the selected session. The open turn holds
    // one request and three calls back, one call waits for its real result,
    // and the other sessions are never read.
    assert_eq!(events.len(), 35);
    assert_eq!(
        ids(events),
        [
            "req_a1#0",
            "call_a1",
            "req_title_a#0",
            "req_b1#0",
            "call_b1",
            "call_b2",
            "req_b2#0",
            "req_c1#0",
            "req_e1#0",
            "req_f1#0",
            "req_g1#0",
            "req_g2#0",
            "req_g3#0",
            "req_g4#0",
            "req_g5#0",
            "call_h2",
            "req_h1#0",
            "call_h1",
            "call_h3",
            "call_h4",
            "call_h5",
            "call_h6",
            "req_i1#0",
            "req_i1#1",
            "req_k1#0",
            "call_k2",
            "call_k3",
            "call_k5",
            "call_k6",
            "call_k4",
            "req_l1#0",
            "call_l1",
            "req_q1#0",
            "call_q1",
            "req_title_alone#0",
        ]
    );
    assert_eq!(
        parsed.diagnostics,
        Diagnostics {
            open_turns: 1,
            pending_tools: 3,
            unplaced_tools: 9,
            unreconciled_turns: 3,
            question_wait_ms: vec![44_000],
        }
    );

    // Identity is the upstream ID alone: a request by its logical ID and the
    // index of its attempt, a call by its call ID. The session, the turn and
    // the producer take no part; the digest of the session is published.
    let run_id = run(7);
    let digest = public_source_anchor(SOURCE, SESSION);
    for event in events {
        let key = RecordKey::decode(&event.ingest_event_id).unwrap();
        assert_eq!(key.encode(), event.ingest_event_id);
        assert!(
            event.ingest_event_id.starts_with(&format!("{SOURCE}:")),
            "{}",
            event.ingest_event_id
        );
        assert!(!event.ingest_event_id.contains("src_"));
        let provenance = match &event.payload {
            EventPayload::RequestCompleted {
                request_id,
                native_message_id,
                provenance,
                ..
            } => {
                assert_eq!(*request_id, key.entity(&run_id));
                assert_eq!(native_message_id, &None);
                assert!(matches!(
                    key,
                    RecordKey::Zcode {
                        part: ZcodePart::Request { .. },
                        ..
                    }
                ));
                provenance
            }
            EventPayload::ToolCallCompleted {
                tool_call_id,
                native_item_id,
                request_id,
                parent_tool_call_id,
                attempt_count,
                provenance,
                ..
            } => {
                assert_eq!(*tool_call_id, key.entity(&run_id));
                assert_eq!(native_item_id.as_deref(), event.native_event_id.as_deref());
                assert_eq!((request_id, parent_tool_call_id), (&None, &None));
                assert_eq!(*attempt_count, 1);
                assert!(matches!(
                    key,
                    RecordKey::Zcode {
                        part: ZcodePart::Tool,
                        ..
                    }
                ));
                provenance
            }
            other => panic!("unexpected record {other:?}"),
        };
        assert_eq!(provenance.source, SOURCE);
        assert_eq!(provenance.source_anchor.as_deref(), Some(digest.as_str()));
        assert_eq!(provenance.producer_instance_id, "prod_zcode");
        assert_eq!(provenance.adapter_version, zcode::ADAPTER_VERSION);
        assert_eq!(provenance.metric_mode, MetricMode::Delta);
        assert_eq!(provenance.scope, MetricScope::RunSelf);
        assert!(
            record_violations(event).is_empty(),
            "{}",
            event.ingest_event_id
        );
        assert!(
            check_public_redaction(event).is_ok(),
            "{}",
            event.ingest_event_id
        );
    }
    nothing_unread(events);

    // A request: its times, the model as written, the variant as the effort
    // it requested, and the usage the provider stated.
    let request = request_of(events, "req_a1#0");
    assert_eq!(request.status, RunStatus::Succeeded);
    assert_eq!(
        (
            request.started_at_ms,
            request.ended_at_ms,
            request.request_latency_ms
        ),
        (Some(T0 + 50), Some(T0 + 2_000), Some(1_950))
    );
    assert_eq!(
        *request.usage,
        NormalizedUsage {
            input_tokens: Some(1_000),
            uncached_input_tokens: None,
            cache_read_input_tokens: Some(800),
            cache_write_input_tokens: None,
            output_tokens: Some(120),
            reasoning_output_tokens: None,
        }
    );
    // The numbers the row states, and no zero that stands for an absent field.
    assert_eq!(
        request.raw_usage,
        Some(&json!({
            "input_tokens": 1_000,
            "output_tokens": 120,
            "cache_read_input_tokens": 800,
            "computed_total_tokens": 1_120,
        }))
    );
    assert_eq!(gaps_of(request.provenance), None);
    let EventPayload::RequestCompleted {
        raw_model_id,
        effort,
        observed_usage,
        cost_usd,
        cost_basis,
        ..
    } = &event(events, "req_a1#0").payload
    else {
        unreachable!("a request");
    };
    assert_eq!(raw_model_id, "GLM-5.4");
    assert_eq!(effort.requested_effort.as_deref(), Some("max"));
    assert!(effort.configured_effort.is_none() && effort.reported_effort.is_none());
    assert!(observed_usage.is_none() && cost_usd.is_none() && cost_basis.is_none());

    // Coverage proof: a cancelled, an error and a completed request with every
    // token count zero carry `missing_usage` and no usage field; a failed
    // request with a count above zero publishes that usage.
    for (native_id, status) in [
        ("req_g1#0", RunStatus::Cancelled),
        ("req_g2#0", RunStatus::Failed),
        ("req_g3#0", RunStatus::Succeeded),
    ] {
        let request = request_of(events, native_id);
        assert_eq!(request.status, status, "{native_id}");
        assert_eq!(*request.usage, NormalizedUsage::default(), "{native_id}");
        assert_eq!(
            gaps_of(request.provenance),
            Some("missing_usage"),
            "{native_id}"
        );
        assert!(request.started_at_ms.is_some(), "{native_id}");
        assert!(request.ended_at_ms.is_some(), "{native_id}");
        let EventPayload::RequestCompleted { observed_usage, .. } =
            &event(events, native_id).payload
        else {
            unreachable!("a request");
        };
        assert!(observed_usage.is_none(), "{native_id}");
    }
    let failed = request_of(events, "req_g4#0");
    assert_eq!(failed.status, RunStatus::Failed);
    assert_eq!(
        (failed.usage.input_tokens, failed.usage.output_tokens),
        (Some(40), Some(5))
    );
    assert_eq!(gaps_of(failed.provenance), None);
    // A status the contract does not name: no usage, whatever the row holds.
    let queued = request_of(events, "req_g5#0");
    assert_eq!(queued.status, RunStatus::Incomplete);
    assert_eq!(*queued.usage, NormalizedUsage::default());
    assert_eq!(queued.raw_usage, None);
    assert_eq!(gaps_of(queued.provenance), Some("unknown_request_status"));

    // Coverage proof: a compaction whose first attempt failed and whose
    // second succeeded is two records.
    assert_eq!(
        (
            event(events, "req_i1#0").ingest_event_id.as_str(),
            event(events, "req_i1#1").ingest_event_id.as_str()
        ),
        (
            format!("{SOURCE}:req:req_i1:0").as_str(),
            format!("{SOURCE}:req:req_i1:1").as_str()
        )
    );
    let (first, second) = (
        request_of(events, "req_i1#0"),
        request_of(events, "req_i1#1"),
    );
    assert_eq!(first.status, RunStatus::Failed);
    assert_eq!(gaps_of(first.provenance), Some("missing_usage"));
    assert_eq!(second.status, RunStatus::Succeeded);
    assert_eq!(
        (second.usage.input_tokens, second.usage.output_tokens),
        (Some(20), Some(2))
    );
    assert_eq!(gaps_of(second.provenance), None);

    // Coverage proof: a call whose span holds a wait publishes its execution
    // and its own running time only. The span runs from 2,100 to 3,000; the
    // tool itself ran from 2,300 for 600 ms.
    let call = tool_of(events, "call_a1");
    assert_eq!((call.name, call.category), ("Bash", "shell_exec"));
    assert_eq!(call.status, ToolStatus::Succeeded);
    assert_eq!(execution(events, "call_a1"), Some((T0 + 2_300, T0 + 2_900)));
    assert_eq!(gaps_of(call.provenance), None);

    // Coverage proof: two calls that ran side by side, one followed by a slow
    // hook. Both ran from 12,200 to 12,700; the hook delays the end of the
    // second to 13,500 without adding to the time the tool ran.
    assert_eq!(
        execution(events, "call_b1"),
        Some((T0 + 12_200, T0 + 12_700))
    );
    assert_eq!(
        execution(events, "call_b2"),
        Some((T0 + 12_200, T0 + 12_700))
    );
    let side_by_side: Vec<(i64, i64)> = ["call_b1", "call_b2"]
        .iter()
        .filter_map(|native_id| execution(events, native_id))
        .collect();
    assert_eq!(tool_time_stats(&side_by_side), (1_000, 500));

    // Coverage proof: a call with the column absent carries no start and no
    // end, and so does a call that never ran, one whose column is shorter
    // than its running time, and one in a status the contract does not name.
    for native_id in [
        "call_h1", "call_h2", "call_h3", "call_h4", "call_h5", "call_h6",
    ] {
        let call = tool_of(events, native_id);
        let expected = match native_id {
            "call_h1" => (
                "mcp__node_repl__js",
                "mcp_call",
                ToolStatus::Succeeded,
                Some("missing_timestamp"),
            ),
            "call_h2" => (
                "Bash",
                "shell_exec",
                ToolStatus::Cancelled,
                Some("missing_timestamp"),
            ),
            "call_h3" => ("Bash", "shell_exec", ToolStatus::TimedOut, None),
            "call_h4" => (
                "Bash",
                "shell_exec",
                ToolStatus::Failed,
                Some("missing_timestamp"),
            ),
            "call_h5" => (
                "Bash",
                "shell_exec",
                ToolStatus::Cancelled,
                Some("missing_timestamp"),
            ),
            _ => (
                "Bash",
                "shell_exec",
                ToolStatus::Unknown,
                Some("unknown_tool_status"),
            ),
        };
        assert_eq!(
            (
                call.name,
                call.category,
                call.status,
                gaps_of(call.provenance)
            ),
            expected,
            "{native_id}"
        );
    }
    unplaced(events, "call_h1");
    unplaced(events, "call_h2");
    unplaced(events, "call_h4");
    unplaced(events, "call_h5");
    unplaced(events, "call_h6");
    // A call that ran and then timed out keeps the time it ran.
    assert_eq!(
        execution(events, "call_h3"),
        Some((T0 + 60_150, T0 + 61_050))
    );

    // Coverage proof: the real results that landed after a synthetic one, and
    // the rows that were never anything but their final state, each read for
    // the first time as it stands. A failure and a cancellation with both
    // timing columns zero carry no start and no end.
    for (native_id, status) in [
        ("call_k2", ToolStatus::Failed),
        ("call_k3", ToolStatus::Cancelled),
        ("call_k5", ToolStatus::Failed),
        ("call_k6", ToolStatus::Cancelled),
    ] {
        let call = tool_of(events, native_id);
        assert_eq!(call.status, status, "{native_id}");
        assert_eq!(
            gaps_of(call.provenance),
            Some("missing_timestamp"),
            "{native_id}"
        );
        unplaced(events, native_id);
    }
    // A real result that succeeds keeps the old error type and the time it ran.
    let late = tool_of(events, "call_k4");
    assert_eq!(late.status, ToolStatus::Succeeded);
    assert_eq!(
        execution(events, "call_k4"),
        Some((T0 + 90_700, T0 + 91_000))
    );
    assert_eq!(gaps_of(late.provenance), None);

    // A question to a person: the time before its execution is reported as
    // `question_wait_ms` and is not part of the time the tool ran.
    let question = tool_of(events, "call_q1");
    assert_eq!(
        (question.name, question.category),
        ("AskUserQuestion", "zcode_tool")
    );
    assert_eq!(
        execution(events, "call_q1"),
        Some((T0 + 154_200, T0 + 154_205))
    );
    assert_eq!(parsed.diagnostics.question_wait_ms, [44_000]);

    // The records pass the rule set of the data repository, and a replay of
    // the same range writes nothing.
    let root = temp("zcode-data-repo");
    let task = &task(48);
    append(
        &root,
        "demo",
        &run_id,
        &[started(&run_id), linked(&run_id, task)],
    )
    .unwrap();
    let first = append(&root, "demo", &run_id, events).unwrap();
    assert_eq!((first.written, first.skipped_duplicates), (35, 0));
    let report = validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let again = append(&root, "demo", &run_id, events).unwrap();
    assert_eq!((again.written, again.skipped_duplicates), (0, 35));
    let _ = fs::remove_dir_all(&root);

    // The Run's totals are lower bounds: the store does not prove that it
    // holds every request. Each request keeps its exact usage.
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[started(&run_id), linked(&run_id, task)])
        .unwrap();
    assert_eq!(db.ingest_events(events).unwrap(), 35);
    assert_eq!(db.ingest_events(events).unwrap(), 0);
    let summary = db.task_summary(task).unwrap();
    assert_eq!((summary.input_tokens, summary.output_tokens), (None, None));
    assert_eq!(
        (
            summary.observed_input_tokens,
            summary.observed_output_tokens
        ),
        (Some(3_405), Some(349))
    );
    assert_eq!(summary.tool_logical_calls, 16);
    // Seven calls state where they ran: 600 + 500 + 500 + 900 + 300 + 80 + 5.
    assert_eq!(summary.tool_cumulative_time_ms, 2_885);
    // The two side-by-side calls count once: 600 + 500 + 900 + 300 + 80 + 5.
    assert_eq!(summary.tool_active_time_ms, 2_385);
    assert!(
        summary
            .coverage_warnings
            .iter()
            .any(|warning| warning.contains("transcript_unrecorded_calls")),
        "{:?}",
        summary.coverage_warnings
    );
}

/// Coverage proof: a turn whose rows are complete equals its `turn_usage`
/// row, as the fixture states it, with a compaction counted and the title
/// call left out; the three ways a turn fails to reconcile are each counted.
#[test]
fn zcode_turns_reconcile_with_their_own_totals() {
    let fixture = Fixture::new("reconcile");
    let turns: Value =
        serde_json::from_str(include_str!("fixtures/zcode-session/turns.json")).unwrap();
    let turns = turns["turns"].as_array().unwrap();
    assert_eq!(turns.len(), 13);
    for turn in turns {
        let turn_id = turn["turn_id"].as_str().unwrap();
        let start = turn["started_at_ms"].as_i64().unwrap() - T0;
        let reconciles = turn["reconciles"].as_bool().unwrap();
        // turn_k holds a call that stays pending until its real result lands;
        // the turn publishes every row it holds only in that state.
        let store = match turn["after"].as_str() {
            Some(file) => fixture.variant(turn_id, zcode_sql(file)),
            None if turn_id == "turn_k" => fixture.variant(turn_id, zcode_sql("real-result.sql")),
            None => fixture.store.clone(),
        };
        // A bound on the start point of a turn selects that turn alone.
        let parsed = selected(&store, ranged(Some(start), Some(start)));
        assert_eq!(
            (
                parsed.diagnostics.unreconciled_turns,
                parsed.diagnostics.open_turns
            ),
            (usize::from(!reconciles), 0),
            "{turn_id}"
        );
        let stated = (
            turn["model_request_count"].as_u64().unwrap(),
            turn["tool_call_count"].as_u64().unwrap(),
        );
        let mut held = (0u64, 0u64);
        for id in ids(&parsed.events) {
            // The call that writes the title of the session is no request of
            // the turn's total.
            if id.starts_with("req_title_") {
                continue;
            }
            if id.contains('#') {
                held.0 += 1;
            } else {
                held.1 += 1;
            }
        }
        if reconciles {
            assert_eq!(held, stated, "{turn_id}");
        }
    }
    let whole = selected(&fixture.store, ZcodeFilter::default());
    assert_eq!(whole.diagnostics.unreconciled_turns, 3);
    assert_eq!(
        turns
            .iter()
            .filter(|turn| !turn["reconciles"].as_bool().unwrap())
            .count(),
        3
    );
    // The comparison changes no record: the three turns publish what they hold.
    for native_id in ["req_e1#0", "req_f1#0"] {
        assert_eq!(
            gaps_of(request_of(&whole.events, native_id).provenance),
            None
        );
    }
}

/// A range selects whole turns by the time of the prompt that began them: a
/// bound inside a turn selects the whole turn or none of it, and adjacent
/// Runs of one session use bounds that do not overlap.
#[test]
fn zcode_bounds_select_whole_turns_by_the_time_of_the_prompt() {
    let fixture = Fixture::new("bounds");
    let store = &fixture.store;
    let (first, second) = (run(8), run(9));
    // turn_l begins at its prompt, 100,000, and its first request starts 50 ms
    // later. A bound at 100,020 falls inside the turn: as a lower bound it
    // selects none of the turn, as an upper bound the whole of it. The title
    // request that names no turn is a unit of its own.
    let after = selected_for(&second, store, ranged(Some(100_020), None));
    assert_eq!(
        ids(&after.events),
        ["req_q1#0", "call_q1", "req_title_alone#0"]
    );
    assert_eq!(
        after.diagnostics,
        Diagnostics {
            question_wait_ms: vec![44_000],
            ..Diagnostics::default()
        }
    );
    let before = selected_for(&first, store, ranged(None, Some(100_020)));
    assert_eq!(before.events.len(), 32);
    assert!(ids(&before.events).contains(&"req_l1#0"));
    assert!(ids(&before.events).contains(&"call_l1"));
    assert!(!ids(&before.events).contains(&"req_q1#0"));
    assert_eq!(before.diagnostics.open_turns, 1);
    // Together the two ranges give the whole session, each record once.
    let unparsed = selected(store, ZcodeFilter::default());
    let whole = ids(&unparsed.events);
    let union: BTreeSet<&str> = ids(&before.events)
        .into_iter()
        .chain(ids(&after.events))
        .collect();
    assert_eq!(union, whole.into_iter().collect());

    // Coverage proof: a completed title request with no turn is selected by
    // its own start, and published once only after a replay.
    let alone = selected(store, ranged(Some(200_000), Some(200_000)));
    assert_eq!(ids(&alone.events), ["req_title_alone#0"]);
    assert_eq!(alone.diagnostics, Diagnostics::default());
    assert_eq!(
        request_of(&alone.events, "req_title_alone#0").status,
        RunStatus::Succeeded
    );

    // Two adjacent Runs of one session: collecting either range again writes
    // nothing, and both pass the rules of the data repository together.
    let root = temp("zcode-ranges");
    for (run_id, parsed) in [(&first, &before), (&second, &after)] {
        append(&root, "demo", run_id, &[started(run_id)]).unwrap();
        let written = append(&root, "demo", run_id, &parsed.events).unwrap();
        assert_eq!(
            (written.written, written.skipped_duplicates),
            (parsed.events.len(), 0)
        );
        let again = append(&root, "demo", run_id, &parsed.events).unwrap();
        assert_eq!(
            (again.written, again.skipped_duplicates),
            (0, parsed.events.len())
        );
    }
    let report = validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let _ = fs::remove_dir_all(&root);
}

/// An open turn publishes nothing until the engine ends it; a call in the
/// synthetic state of a stream recovery stays pending, in an ended turn too,
/// until its real result replaces the synthetic one. `--finalize` publishes
/// both as they stand.
#[test]
fn zcode_open_turn_and_synthetic_calls_wait_for_the_store_to_settle() {
    let fixture = Fixture::new("settle");
    let whole = ZcodeFilter::default();
    let (plain, final_run) = (run(12), run(13));
    let open = selected(&fixture.store, whole);
    // Nothing of the open turn is published, however complete its rows look,
    // and the call that holds a synthetic result is not either. The calls
    // that are pending on their own are counted, in the open turn too.
    assert!(
        ids(&open.events)
            .iter()
            .all(|id| !id.starts_with("req_j") && !id.starts_with("call_j"))
    );
    assert!(!ids(&open.events).contains(&"call_k1"));
    assert_eq!(
        (open.diagnostics.open_turns, open.diagnostics.pending_tools),
        (1, 3)
    );
    // Until the turn ends a range judges it by the earliest start among its
    // requests, which is after the prompt that began it.
    let before_prompt = selected(&fixture.store, ranged(Some(79_960), Some(79_960)));
    assert_eq!(before_prompt.diagnostics, Diagnostics::default());
    let at_request = selected(&fixture.store, ranged(Some(80_000), Some(80_000)));
    assert!(at_request.events.is_empty());
    assert_eq!(
        (
            at_request.diagnostics.open_turns,
            at_request.diagnostics.pending_tools
        ),
        (1, 2)
    );

    // `--finalize` states that the session has stopped: the open turn is
    // published with the earliest start among its requests as its start
    // point, a call still running with status unknown and no times, and a
    // row still in the synthetic state as it stands.
    let finalized = selected_for(
        &final_run,
        &fixture.store,
        ZcodeFilter {
            finalize: true,
            ..whole
        },
    );
    assert_eq!(finalized.events.len(), 40);
    assert_eq!(
        finalized.diagnostics,
        Diagnostics {
            unplaced_tools: 12,
            unreconciled_turns: 3,
            question_wait_ms: vec![44_000],
            ..Diagnostics::default()
        }
    );
    let running = tool_of(&finalized.events, "call_j2");
    assert_eq!(running.status, ToolStatus::Unknown);
    assert_eq!(gaps_of(running.provenance), Some("missing_tool_result"));
    unplaced(&finalized.events, "call_j2");
    for native_id in ["call_j3", "call_k1"] {
        let call = tool_of(&finalized.events, native_id);
        assert_eq!(call.status, ToolStatus::Failed, "{native_id}");
        assert_eq!(
            gaps_of(call.provenance),
            Some("missing_timestamp"),
            "{native_id}"
        );
        unplaced(&finalized.events, native_id);
    }
    assert_eq!(
        execution(&finalized.events, "call_j1"),
        Some((T0 + 80_500, T0 + 80_900))
    );
    assert_eq!(
        request_of(&finalized.events, "req_j1#0").status,
        RunStatus::Succeeded
    );

    // The engine ends the turn: every row of it is published, without
    // `--finalize`, and the open turns are gone. The call that holds a
    // synthetic result in an ended turn is still pending.
    let ended = fixture.variant("ended", zcode_sql("turn-ended.sql"));
    let ended = selected(&ended, whole);
    assert_eq!(ended.events.len(), 39);
    assert_eq!(
        ended.diagnostics,
        Diagnostics {
            pending_tools: 1,
            unplaced_tools: 9,
            unreconciled_turns: 3,
            question_wait_ms: vec![44_000],
            ..Diagnostics::default()
        }
    );
    // Only the real result of that call landed: it is published, the turn is
    // still open.
    let landed = fixture.variant("landed", zcode_sql("real-result.sql"));
    let landed = selected(&landed, whole);
    assert_eq!(landed.events.len(), 36);
    assert_eq!(
        (
            landed.diagnostics.open_turns,
            landed.diagnostics.pending_tools
        ),
        (1, 2)
    );

    // The store settled: each call states that it succeeded and the time it
    // ran, and the row keeps the error type of the synthetic result, which
    // the record does not carry.
    let settled_store = fixture.variant(
        "settled",
        &format!(
            "{}\n{}",
            zcode_sql("turn-ended.sql"),
            zcode_sql("real-result.sql")
        ),
    );
    let settled = selected_for(&plain, &settled_store, whole);
    assert_eq!(settled.events.len(), 40);
    assert_eq!(
        settled.diagnostics,
        Diagnostics {
            unplaced_tools: 9,
            unreconciled_turns: 3,
            question_wait_ms: vec![44_000],
            ..Diagnostics::default()
        }
    );
    for (native_id, ran) in [
        ("call_j1", (80_500, 80_900)),
        ("call_j2", (81_100, 81_600)),
        ("call_j3", (81_200, 81_900)),
        ("call_k1", (91_200, 91_400)),
    ] {
        let call = tool_of(&settled.events, native_id);
        assert_eq!(call.status, ToolStatus::Succeeded, "{native_id}");
        assert_eq!(
            execution(&settled.events, native_id),
            Some((T0 + ran.0, T0 + ran.1))
        );
        assert_eq!(gaps_of(call.provenance), None, "{native_id}");
    }
    nothing_unread(&settled.events);

    // A replay of the same range publishes each record once only.
    let root = temp("zcode-replay");
    append(&root, "demo", &plain, &[started(&plain)]).unwrap();
    let written = append(&root, "demo", &plain, &settled.events).unwrap();
    assert_eq!((written.written, written.skipped_duplicates), (40, 0));
    let again = append(&root, "demo", &plain, &settled.events).unwrap();
    assert_eq!((again.written, again.skipped_duplicates), (0, 40));
    let report = validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let _ = fs::remove_dir_all(&root);

    // What `--finalize` published is what that Run keeps: the settled row is
    // another content under the same identity.
    let root = temp("zcode-finalized");
    append(&root, "demo", &final_run, &[started(&final_run)]).unwrap();
    let written = append(&root, "demo", &final_run, &finalized.events).unwrap();
    assert_eq!(written.written, 40);
    let settled_again = selected_for(&final_run, &settled_store, whole);
    let conflict = append(&root, "demo", &final_run, &settled_again.events).unwrap_err();
    assert!(conflict.contains("conflicting_record"), "{conflict}");
    let report = validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let _ = fs::remove_dir_all(&root);
}

/// What an import refuses before any write, each by the failure the contract
/// names.
#[test]
fn zcode_refuses_what_it_cannot_read_as_the_contract_maps() {
    let fixture = Fixture::new("refuse");
    let whole = ZcodeFilter::default();

    // The store holds every session of the user: the import names one.
    assert!(refused(&fixture.store, None, whole).contains("(missing_source_anchor)"));
    assert!(refused(&fixture.store, Some(""), whole).contains("(missing_source_anchor)"));
    assert!(
        refused(&fixture.store, Some("sess_fixture_missing"), whole)
            .contains("(source_anchor_mismatch)")
    );
    // The engine that wrote the session: named by `session.version`, and
    // supported from 0.16.9.
    assert!(
        refused(&fixture.store, Some("sess_fixture_noversion"), whole)
            .contains("(missing_engine_version)")
    );
    assert!(
        refused(&fixture.store, Some("sess_fixture_old"), whole)
            .contains("(unsupported_engine_version)")
    );

    // Not a ZCode session store: another database, a file that is no
    // database, a store without the migration that introduced the usage
    // tables, and a table without a column the adapter reads.
    let other = fixture.plain("other.sqlite", "CREATE TABLE note (body text);");
    assert!(refused(&other, Some(SESSION), whole).contains("(unsupported_zcode_store)"));
    let text = fixture.dir.join("text.sqlite");
    fs::write(&text, b"not a database").unwrap();
    assert!(refused(&text, Some(SESSION), whole).contains("(unsupported_zcode_store)"));
    let unmigrated = fixture.variant(
        "unmigrated",
        "DELETE FROM schema_migration WHERE id = '0010_usage_observability';",
    );
    assert!(refused(&unmigrated, Some(SESSION), whole).contains("(unsupported_zcode_store)"));
    let column = fixture.variant(
        "column",
        "ALTER TABLE tool_usage DROP COLUMN time_to_first_output_ms;",
    );
    let error = refused(&column, Some(SESSION), whole);
    assert!(
        error.contains("time_to_first_output_ms") && error.contains("(unsupported_zcode_store)"),
        "{error}"
    );

    // A selected request whose total is not its input plus its output, or
    // whose cache read is above its input. A request outside the range is
    // not judged.
    for (label, update) in [
        ("total", "computed_total_tokens = computed_total_tokens + 1"),
        ("read", "cache_read_input_tokens = 2000"),
    ] {
        let store = fixture.variant(
            label,
            &format!("UPDATE model_usage SET {update} WHERE logical_request_id = 'req_a1';"),
        );
        assert!(
            refused(&store, Some(SESSION), whole).contains("(zcode_usage_mismatch)"),
            "{label}"
        );
        assert!(
            read(&store, &run(7), Some(SESSION), ranged(Some(2_100), None)).is_ok(),
            "{label}"
        );
    }
    let late = fixture.variant(
        "late",
        "UPDATE model_usage SET computed_total_tokens = 9 WHERE logical_request_id = 'req_q1';",
    );
    assert!(refused(&late, Some(SESSION), whole).contains("(zcode_usage_mismatch)"));
    assert_eq!(
        selected(&late, ranged(None, Some(100_020))).events.len(),
        32
    );

    // A selected call whose running time is longer than the span between its
    // issuing and its end. A call outside the range is not judged.
    let long = fixture.variant(
        "long",
        "UPDATE tool_usage SET duration_ms = 1000, time_to_first_output_ms = 1000 WHERE tool_call_id = 'call_a1';",
    );
    assert!(refused(&long, Some(SESSION), whole).contains("(tool_duration_exceeds_span)"));
    assert!(read(&long, &run(7), Some(SESSION), ranged(Some(2_100), None)).is_ok());

    // Rows of one identity: the same content twice is one record, and
    // different content cannot be told apart.
    const COPY: &str = "INSERT INTO model_usage (id, logical_request_id, attempt_index, session_id, \
         turn_id, query_source, provider_id, model_id, variant, status, started_at, completed_at, \
         duration_ms, input_tokens, output_tokens, reasoning_tokens, cache_creation_input_tokens, \
         cache_read_input_tokens, provider_total_tokens, computed_total_tokens) \
         SELECT '{id}', logical_request_id, attempt_index, session_id, turn_id, query_source, \
         provider_id, model_id, variant, status, started_at, completed_at, duration_ms, input_tokens, \
         {output}, reasoning_tokens, cache_creation_input_tokens, cache_read_input_tokens, \
         provider_total_tokens, {total} FROM model_usage WHERE logical_request_id = 'req_a1';";
    let same = fixture.variant(
        "same",
        &COPY
            .replace("{id}", "usage_copy")
            .replace("{output}", "output_tokens")
            .replace("{total}", "computed_total_tokens"),
    );
    assert_eq!(selected(&same, whole).events.len(), 35);
    let conflict = fixture.variant(
        "conflict",
        &COPY
            .replace("{id}", "usage_copy")
            .replace("{output}", "output_tokens + 1")
            .replace("{total}", "computed_total_tokens + 1"),
    );
    assert!(refused(&conflict, Some(SESSION), whole).contains("(conflicting_record)"));
}
