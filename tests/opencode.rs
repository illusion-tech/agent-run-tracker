//! Coverage proof of `docs/sources/opencode_session_store.md`: what the
//! OpenCode session store publishes, what it leaves and what it refuses.

mod support;

use std::fs;
use std::path::{Path, PathBuf};

use agent_run_tracker::adapters::opencode::{self, Diagnostics, OcFilter};
use agent_run_tracker::identity::{OpencodePart, RecordKey};
use agent_run_tracker::redaction::check_public_redaction;
use agent_run_tracker::rules::record_violations;
use agent_run_tracker::schema::{
    CostBasis, EventEnvelope, EventPayload, MetricMode, MetricScope, NormalizedUsage, Provenance,
    RunStatus, ToolStatus, public_source_anchor,
};
use agent_run_tracker::store::TelemetryDb;
use agent_run_tracker::validate::validate_data_repo;
use serde_json::{Value, json};
use support::{append, linked, opencode_sql, opencode_store, run, started, task, temp};

/// The time every time of the fixture is an offset from.
const T0: i64 = 1_797_000_000_000;
/// The session of the fixture that an import selects.
const SESSION: &str = "ses_fixture_0001";
/// The source of the records, as their identities begin.
const SOURCE: &str = "opencode_session_store";
/// The prefix of the text planted in every member the adapter does not read.
const PLANTED: &str = "PLANTED-opencode-fixture";

/// Copies of the fixture store, each in a directory of its own, removed with
/// the test.
struct Fixture {
    dir: PathBuf,
    store: PathBuf,
}

impl Fixture {
    fn new(label: &str) -> Self {
        let dir = temp(&format!("opencode-{label}"));
        let store = opencode_store(&dir, "");
        Self { dir, store }
    }

    /// Another copy of the store, with `more` SQL run after its rows.
    fn variant(&self, label: &str, more: &str) -> PathBuf {
        opencode_store(&self.dir.join(label), more)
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
    filter: OcFilter,
) -> Result<opencode::Parsed, String> {
    opencode::parse(run_id, "prod_opencode", anchor, store, &filter)
}

/// The selected session of `store`, as records of `run_id`.
fn selected_for(run_id: &str, store: &Path, filter: OcFilter) -> opencode::Parsed {
    read(store, run_id, Some(SESSION), filter).unwrap()
}

fn selected(store: &Path, filter: OcFilter) -> opencode::Parsed {
    selected_for(&run(7), store, filter)
}

/// The error of an import of `store`.
fn refused(store: &Path, anchor: Option<&str>, filter: OcFilter) -> String {
    read(store, &run(7), anchor, filter).unwrap_err()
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
    request_id: &'a Option<String>,
    started_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
    provenance: &'a Provenance,
}

fn tool_of<'a>(events: &'a [EventEnvelope], native_id: &str) -> Tool<'a> {
    let EventPayload::ToolCallCompleted {
        tool_name,
        tool_category,
        status,
        request_id,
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
        request_id,
        started_at_ms: *started_at_ms,
        ended_at_ms: *ended_at_ms,
        provenance,
    }
}

fn gaps_of(provenance: &Provenance) -> Option<&str> {
    provenance.gap_reason.as_deref()
}

/// The entity key of the request of `message`.
fn request_entity(run_id: &str, message: &str) -> String {
    RecordKey::Opencode {
        native_id: message.to_owned(),
        part: OpencodePart::Request,
    }
    .entity(run_id)
}

fn nothing_unread(events: &[EventEnvelope]) {
    for event in events {
        let value = serde_json::to_string(event).unwrap();
        assert!(!value.contains(PLANTED), "{value}");
        assert!(!value.contains("ses_fixture"), "{value}");
        assert!(!value.contains("msg_fix_other"), "{value}");
        assert!(!value.contains("call_other"), "{value}");
        // Members the adapter does not read, by where they live.
        for member in [
            "providerID",
            "displayText",
            "share_url",
            "title",
            "directory",
            "slug",
            "firstToken",
            "streamed",
            "error.message",
            "rawFinish",
        ] {
            assert!(!value.contains(member), "{value}");
        }
    }
}

/// Coverage proof: each request and each tool call once, the status and the
/// usage each message states, the tool categories and times, and nothing but
/// the contract's members in any record.
#[test]
fn opencode_store_publishes_each_record_once_and_reports_what_it_leaves() {
    let fixture = Fixture::new("whole");
    let parsed = selected(&fixture.store, OcFilter::default());
    let events = &parsed.events;

    // Six requests and five calls of the selected session. The streaming
    // message holds a request and two calls back, a settled message holds
    // one call back, and the other sessions are never read.
    assert_eq!(events.len(), 11);
    assert_eq!(
        ids(events),
        [
            "call_fix_tool_ok",
            "call_fix_tool_abort",
            "msg_fix_req_stop",
            "call_fix_tool_inline",
            "msg_fix_req_toolcalls",
            "msg_fix_req_error",
            "msg_fix_req_aborted",
            "call_fix_tool_notime",
            "call_fix_tool_failed",
            "msg_fix_req_length",
            "msg_fix_settled_running",
        ]
    );
    assert_eq!(
        parsed.diagnostics,
        Diagnostics {
            pending_messages: 1,
            pending_tools: 3,
            subagent_session: false,
        }
    );

    // Identity is the upstream ID alone: a request by its message ID, a call
    // by its call ID. The session takes no part; its digest is published.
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
                    RecordKey::Opencode {
                        part: OpencodePart::Request,
                        ..
                    }
                ));
                provenance
            }
            EventPayload::ToolCallCompleted {
                tool_call_id,
                native_item_id,
                request_id: _,
                parent_tool_call_id,
                attempt_count,
                provenance,
                ..
            } => {
                assert_eq!(*tool_call_id, key.entity(&run_id));
                assert_eq!(native_item_id.as_deref(), event.native_event_id.as_deref());
                assert_eq!(parent_tool_call_id, &None);
                assert_eq!(*attempt_count, 1);
                assert!(matches!(
                    key,
                    RecordKey::Opencode {
                        part: OpencodePart::Tool,
                        ..
                    }
                ));
                provenance
            }
            other => panic!("unexpected record {other:?}"),
        };
        assert_eq!(provenance.source, SOURCE);
        assert_eq!(provenance.source_anchor.as_deref(), Some(digest.as_str()));
        assert_eq!(provenance.producer_instance_id, "prod_opencode");
        assert_eq!(provenance.adapter_version, opencode::ADAPTER_VERSION);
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

    // Coverage proof: a request binds the calls of its message.
    assert_eq!(
        tool_of(events, "call_fix_tool_ok").request_id,
        &Some(request_entity(&run_id, "msg_fix_req_stop"))
    );
    assert_eq!(
        tool_of(events, "call_fix_tool_inline").request_id,
        &Some(request_entity(&run_id, "msg_fix_req_toolcalls"))
    );

    // Coverage proof: `finish` `stop` with the usage and the cost the
    // message states. `input_tokens` is the three input categories.
    let stop = request_of(events, "msg_fix_req_stop");
    assert_eq!(stop.status, RunStatus::Succeeded);
    assert_eq!(
        (
            stop.started_at_ms,
            stop.ended_at_ms,
            stop.request_latency_ms
        ),
        (Some(T0 + 100), Some(T0 + 1_600), Some(1_500))
    );
    assert_eq!(
        *stop.usage,
        NormalizedUsage {
            input_tokens: Some(305),
            uncached_input_tokens: Some(100),
            cache_read_input_tokens: Some(200),
            cache_write_input_tokens: Some(5),
            output_tokens: Some(50),
            reasoning_output_tokens: Some(10),
        }
    );
    assert_eq!(
        stop.raw_usage,
        Some(&json!({
            "input": 100, "output": 50, "reasoning": 10,
            "cacheRead": 200, "cacheWrite": 5,
        }))
    );
    assert_eq!(gaps_of(stop.provenance), None);
    let EventPayload::RequestCompleted {
        raw_model_id,
        effort,
        observed_usage,
        cost_usd,
        cost_basis,
        ..
    } = &event(events, "msg_fix_req_stop").payload
    else {
        unreachable!("a request");
    };
    assert_eq!(raw_model_id, "mimo-v2.6-pro");
    assert!(
        effort.configured_effort.is_none()
            && effort.requested_effort.is_none()
            && effort.reported_effort.is_none()
    );
    assert!(observed_usage.is_none());
    assert_eq!(cost_usd, &Some(0.25));
    assert_eq!(cost_basis, &Some(CostBasis::SdkEstimated));

    // Coverage proof: `tool-calls` is a success, and a zero the message
    // states is disclosed, never guessed.
    let tool_calls = request_of(events, "msg_fix_req_toolcalls");
    assert_eq!(tool_calls.status, RunStatus::Succeeded);
    assert_eq!(
        *tool_calls.usage,
        NormalizedUsage {
            input_tokens: Some(160),
            uncached_input_tokens: Some(60),
            cache_read_input_tokens: Some(100),
            cache_write_input_tokens: Some(0),
            output_tokens: Some(40),
            reasoning_output_tokens: Some(0),
        }
    );
    assert_eq!(
        tool_calls.raw_usage,
        Some(&json!({
            "input": 60, "output": 40, "reasoning": 0,
            "cacheRead": 100, "cacheWrite": 0,
        }))
    );
    let EventPayload::RequestCompleted { cost_usd, .. } =
        &event(events, "msg_fix_req_toolcalls").payload
    else {
        unreachable!("a request");
    };
    assert_eq!(cost_usd, &Some(0.0));

    // Coverage proof: a request without `tokens` carries `missing_usage` and
    // no usage field; `error` with `provider.transport` is a failure without
    // its end, `error` with `aborted` is an abort.
    let failed = request_of(events, "msg_fix_req_error");
    assert_eq!(failed.status, RunStatus::Failed);
    assert_eq!(
        (
            failed.started_at_ms,
            failed.ended_at_ms,
            failed.request_latency_ms
        ),
        (Some(T0 + 4_000), None, None)
    );
    assert_eq!(*failed.usage, NormalizedUsage::default());
    assert_eq!(failed.raw_usage, None);
    assert_eq!(
        gaps_of(failed.provenance),
        Some("missing_usage,missing_timestamp")
    );
    let aborted = request_of(events, "msg_fix_req_aborted");
    assert_eq!(aborted.status, RunStatus::Aborted);
    assert_eq!(
        (
            aborted.started_at_ms,
            aborted.ended_at_ms,
            aborted.request_latency_ms
        ),
        (Some(T0 + 5_000), Some(T0 + 5_200), Some(200))
    );
    assert_eq!(*aborted.usage, NormalizedUsage::default());
    assert_eq!(gaps_of(aborted.provenance), Some("missing_usage"));

    // Coverage proof: `length` is a success, and a cost the message leaves
    // null states nothing.
    let length = request_of(events, "msg_fix_req_length");
    assert_eq!(length.status, RunStatus::Succeeded);
    assert_eq!(
        *length.usage,
        NormalizedUsage {
            input_tokens: Some(10),
            uncached_input_tokens: Some(10),
            cache_read_input_tokens: Some(0),
            cache_write_input_tokens: Some(0),
            output_tokens: Some(20),
            reasoning_output_tokens: Some(5),
        }
    );
    let EventPayload::RequestCompleted {
        cost_usd,
        cost_basis,
        ..
    } = &event(events, "msg_fix_req_length").payload
    else {
        unreachable!("a request");
    };
    assert!(cost_usd.is_none() && cost_basis.is_none());

    // Coverage proof: a call with `completed`, one with `error`, one with
    // `error` and `aborted`, each with its own status and its own span.
    let ok = tool_of(events, "call_fix_tool_ok");
    assert_eq!(
        (ok.name, ok.category, ok.status),
        ("shell", "shell_exec", ToolStatus::Succeeded)
    );
    assert_eq!(
        (ok.started_at_ms, ok.ended_at_ms),
        (Some(T0 + 300), Some(T0 + 900))
    );
    assert_eq!(gaps_of(ok.provenance), None);
    let abort = tool_of(events, "call_fix_tool_abort");
    assert_eq!(
        (abort.name, abort.category, abort.status),
        ("read", "file_read", ToolStatus::Cancelled)
    );
    assert_eq!(
        (abort.started_at_ms, abort.ended_at_ms),
        (Some(T0 + 1_000), Some(T0 + 1_100))
    );
    let error = tool_of(events, "call_fix_tool_failed");
    assert_eq!(
        (error.name, error.category, error.status),
        ("webfetch", "web_fetch", ToolStatus::Failed)
    );
    assert_eq!(
        (error.started_at_ms, error.ended_at_ms),
        (Some(T0 + 6_200), Some(T0 + 6_300))
    );

    // Coverage proof: a call without its end carries no start and no end and
    // the gap `missing_timestamp`.
    let notime = tool_of(events, "call_fix_tool_notime");
    assert_eq!(
        (notime.name, notime.category, notime.status),
        ("skill", "skill_load", ToolStatus::Succeeded)
    );
    assert_eq!((notime.started_at_ms, notime.ended_at_ms), (None, None));
    assert_eq!(gaps_of(notime.provenance), Some("missing_timestamp"));

    // The records pass the rule set of the data repository, and a replay of
    // the same range writes nothing.
    let root = temp("opencode-data-repo");
    let work = &task(78);
    append(
        &root,
        "demo",
        &run_id,
        &[started(&run_id), linked(&run_id, work)],
    )
    .unwrap();
    let first = append(&root, "demo", &run_id, events).unwrap();
    assert_eq!((first.written, first.skipped_duplicates), (11, 0));
    let report = validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let again = append(&root, "demo", &run_id, events).unwrap();
    assert_eq!((again.written, again.skipped_duplicates), (0, 11));
    let _ = fs::remove_dir_all(&root);

    // The Run's totals are lower bounds: the store does not prove that it
    // holds every request. Each request keeps its exact usage.
    let mut db = TelemetryDb::open_in_memory().unwrap();
    db.ingest_events(&[started(&run_id), linked(&run_id, work)])
        .unwrap();
    assert_eq!(db.ingest_events(events).unwrap(), 11);
    assert_eq!(db.ingest_events(events).unwrap(), 0);
    let summary = db.task_summary(work).unwrap();
    assert_eq!((summary.input_tokens, summary.output_tokens), (None, None));
    assert_eq!(
        (
            summary.observed_input_tokens,
            summary.observed_output_tokens
        ),
        (Some(480), Some(115))
    );
    assert_eq!(summary.tool_logical_calls, 5);
    // Four calls state where they ran: 600 + 100 + 500 + 100.
    assert_eq!(summary.tool_cumulative_time_ms, 1_300);
    assert_eq!(summary.tool_active_time_ms, 1_300);
    assert!(
        summary
            .coverage_warnings
            .iter()
            .any(|warning| warning.contains("transcript_unrecorded_calls")),
        "{:?}",
        summary.coverage_warnings
    );
}

/// Coverage proof: one message with its calls in `session_part` and one with
/// its calls inline give the same records bar identity and times.
#[test]
fn opencode_layouts_give_the_same_records() {
    let fixture = Fixture::new("layouts");
    let events = selected(&fixture.store, OcFilter::default()).events;

    let rows = tool_of(&events, "call_fix_tool_ok");
    let inline = tool_of(&events, "call_fix_tool_inline");
    assert_eq!(
        (
            rows.name,
            rows.category,
            rows.status,
            gaps_of(rows.provenance)
        ),
        (
            inline.name,
            inline.category,
            inline.status,
            gaps_of(inline.provenance)
        )
    );
    assert_eq!(
        (
            rows.started_at_ms.is_some(),
            rows.ended_at_ms.is_some(),
            rows.request_id.is_some()
        ),
        (
            inline.started_at_ms.is_some(),
            inline.ended_at_ms.is_some(),
            inline.request_id.is_some()
        )
    );
    let rows_request = request_of(&events, "msg_fix_req_stop");
    let inline_request = request_of(&events, "msg_fix_req_toolcalls");
    assert_eq!(rows_request.status, inline_request.status);
    assert!(rows_request.raw_usage.is_some() && inline_request.raw_usage.is_some());
}

/// Coverage proof: a streaming message publishes nothing until it settles,
/// then its request and its calls, once only after a replay; a call that
/// ends later is published by a later import.
#[test]
fn opencode_pending_records_wait_for_the_store_to_settle() {
    let fixture = Fixture::new("pending");
    let run_id = run(3);
    let base = selected_for(&run_id, &fixture.store, OcFilter::default());
    assert_eq!(base.events.len(), 11);
    assert_eq!(
        (
            base.diagnostics.pending_messages,
            base.diagnostics.pending_tools
        ),
        (1, 3)
    );

    // The same range again writes nothing while nothing settled.
    let replay = selected_for(&run_id, &fixture.store, OcFilter::default());
    assert_eq!(replay.events, base.events);

    // The message of seq 60 settles and its running call ends: the next
    // import of the same range publishes them, and a replay writes nothing.
    let settled = fixture.variant("msg-settled", opencode_sql("msg-settled.sql"));
    let grown = selected_for(&run_id, &settled, OcFilter::default());
    assert_eq!(grown.events.len(), 14);
    assert_eq!(
        (
            grown.diagnostics.pending_messages,
            grown.diagnostics.pending_tools
        ),
        (0, 1)
    );
    let request = request_of(&grown.events, "msg_fix_req_pending");
    assert_eq!(request.status, RunStatus::Succeeded);
    assert_eq!(
        (request.started_at_ms, request.ended_at_ms),
        (Some(T0 + 7_000), Some(T0 + 7_400))
    );
    assert_eq!(
        (request.usage.input_tokens, request.usage.output_tokens),
        (Some(8), Some(8))
    );
    for native_id in ["call_fix_tool_running", "call_fix_tool_done"] {
        let tool = tool_of(&grown.events, native_id);
        assert_eq!(tool.status, ToolStatus::Succeeded, "{native_id}");
    }

    let root = temp("opencode-settle");
    append(&root, "demo", &run_id, &[started(&run_id)]).unwrap();
    let written = append(&root, "demo", &run_id, &base.events).unwrap();
    assert_eq!((written.written, written.skipped_duplicates), (11, 0));
    let more = append(&root, "demo", &run_id, &grown.events).unwrap();
    assert_eq!((more.written, more.skipped_duplicates), (3, 11));
    let again = append(&root, "demo", &run_id, &grown.events).unwrap();
    assert_eq!((again.written, again.skipped_duplicates), (0, 14));
    let report = validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let _ = fs::remove_dir_all(&root);

    // Coverage proof: a settled message holding a call still running
    // publishes the request and leaves the call pending, then the call once
    // it has ended.
    let ended = fixture.variant("call-ended", opencode_sql("call-ended.sql"));
    let complete = selected_for(&run_id, &ended, OcFilter::default());
    assert_eq!(complete.events.len(), 12);
    assert_eq!(complete.diagnostics.pending_tools, 2);
    let tool = tool_of(&complete.events, "call_fix_tool_pending2");
    assert_eq!(tool.status, ToolStatus::Succeeded);
    assert_eq!(
        (tool.started_at_ms, tool.ended_at_ms),
        (Some(T0 + 8_050), Some(T0 + 8_200))
    );
}

/// Coverage proof: `--finalize` publishes a streaming message as it stands
/// and a running call as unknown; a store that settles afterwards conflicts
/// with what it published.
#[test]
fn opencode_finalize_publishes_a_streaming_message_as_it_stands() {
    let fixture = Fixture::new("finalize");
    let run_id = run(5);
    let finalized = selected_for(
        &run_id,
        &fixture.store,
        OcFilter {
            finalize: true,
            ..OcFilter::default()
        },
    );
    assert_eq!(finalized.events.len(), 15);
    assert_eq!(
        (
            finalized.diagnostics.pending_messages,
            finalized.diagnostics.pending_tools
        ),
        (0, 0)
    );

    // The streaming message: incomplete, with the start it has and no end.
    let request = request_of(&finalized.events, "msg_fix_req_pending");
    assert_eq!(request.status, RunStatus::Incomplete);
    assert_eq!(
        (
            request.started_at_ms,
            request.ended_at_ms,
            request.request_latency_ms
        ),
        (Some(T0 + 7_000), None, None)
    );
    assert_eq!(
        gaps_of(request.provenance),
        Some("missing_request_end,missing_usage,missing_timestamp")
    );
    // A running call: unknown, with no times. A call that had ended: as it
    // stands.
    let running = tool_of(&finalized.events, "call_fix_tool_running");
    assert_eq!(running.status, ToolStatus::Unknown);
    assert_eq!((running.started_at_ms, running.ended_at_ms), (None, None));
    assert_eq!(gaps_of(running.provenance), Some("missing_tool_result"));
    let done = tool_of(&finalized.events, "call_fix_tool_done");
    assert_eq!(done.status, ToolStatus::Succeeded);
    assert_eq!(
        (done.started_at_ms, done.ended_at_ms),
        (Some(T0 + 7_200), Some(T0 + 7_300))
    );
    let pending = tool_of(&finalized.events, "call_fix_tool_pending2");
    assert_eq!(pending.status, ToolStatus::Unknown);
    assert_eq!(gaps_of(pending.provenance), Some("missing_tool_result"));

    let root = temp("opencode-finalize");
    append(&root, "demo", &run_id, &[started(&run_id)]).unwrap();
    let written = append(&root, "demo", &run_id, &finalized.events).unwrap();
    assert_eq!((written.written, written.skipped_duplicates), (15, 0));
    let again = append(&root, "demo", &run_id, &finalized.events).unwrap();
    assert_eq!((again.written, again.skipped_duplicates), (0, 15));
    let report = validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);

    // A store that settles after `--finalize` rewrites what was published:
    // the import fails before writes, and the published range stands.
    let settled = fixture.variant("msg-settled", opencode_sql("msg-settled.sql"));
    let grown = selected_for(
        &run_id,
        &settled,
        OcFilter {
            finalize: true,
            ..OcFilter::default()
        },
    );
    let conflict = append(&root, "demo", &run_id, &grown.events).unwrap_err();
    assert!(conflict.contains("conflicting_record"), "{conflict}");
    let report = validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let _ = fs::remove_dir_all(&root);
}

/// Coverage proof: a bound selects the messages whose `seq` it names and no
/// other, so two adjacent Runs collect each message once.
#[test]
fn opencode_bounds_select_whole_messages_by_seq() {
    let fixture = Fixture::new("bounds");
    let run_early = run(1);
    let run_late = run(2);
    let early = selected_for(
        &run_early,
        &fixture.store,
        OcFilter {
            to_seq: Some(29),
            ..OcFilter::default()
        },
    );
    assert_eq!(
        ids(&early.events),
        [
            "call_fix_tool_ok",
            "call_fix_tool_abort",
            "msg_fix_req_stop",
            "call_fix_tool_inline",
            "msg_fix_req_toolcalls",
        ]
    );
    let late = selected_for(
        &run_late,
        &fixture.store,
        OcFilter {
            from_seq: Some(30),
            ..OcFilter::default()
        },
    );
    assert_eq!(
        ids(&late.events),
        [
            "msg_fix_req_error",
            "msg_fix_req_aborted",
            "call_fix_tool_notime",
            "call_fix_tool_failed",
            "msg_fix_req_length",
            "msg_fix_settled_running",
        ]
    );

    // A message and its calls fall in one range or the other.
    let one = selected(
        &fixture.store,
        OcFilter {
            from_seq: Some(20),
            to_seq: Some(20),
            ..OcFilter::default()
        },
    );
    assert_eq!(
        ids(&one.events),
        ["call_fix_tool_inline", "msg_fix_req_toolcalls"]
    );

    // Two adjacent Runs of one session collect each message once.
    let root = temp("opencode-ranges");
    append(&root, "demo", &run_early, &[started(&run_early)]).unwrap();
    append(&root, "demo", &run_late, &[started(&run_late)]).unwrap();
    let written = append(&root, "demo", &run_early, &early.events).unwrap();
    assert_eq!((written.written, written.skipped_duplicates), (5, 0));
    let written = append(&root, "demo", &run_late, &late.events).unwrap();
    assert_eq!((written.written, written.skipped_duplicates), (6, 0));
    let again = append(&root, "demo", &run_early, &early.events).unwrap();
    assert_eq!(again.written, 0);
    let again = append(&root, "demo", &run_late, &late.events).unwrap();
    assert_eq!(again.written, 0);
    // The record of one Run is never collected by the other.
    let stolen_events = selected_for(
        &run_early,
        &fixture.store,
        OcFilter {
            from_seq: Some(30),
            ..OcFilter::default()
        },
    );
    let stolen = append(&root, "demo", &run_early, &stolen_events.events).unwrap_err();
    assert!(stolen.contains("record_owned_by_other_run"), "{stolen}");
    let report = validate_data_repo(&root).unwrap();
    assert!(report.errors.is_empty(), "{:?}", report.errors);
    let _ = fs::remove_dir_all(&root);
}

/// Coverage proof: a child session reports `subagent_session`, and the
/// records of another session are never read.
#[test]
fn opencode_reports_a_child_session() {
    let fixture = Fixture::new("child");
    let child = read(
        &fixture.store,
        &run(9),
        Some("ses_fixture_child"),
        OcFilter::default(),
    )
    .unwrap();
    assert!(child.diagnostics.subagent_session);
    assert_eq!(ids(&child.events), ["msg_fix_child"]);
    assert_eq!(child.events.len(), 1);

    let other = read(
        &fixture.store,
        &run(9),
        Some("ses_fixture_other"),
        OcFilter::default(),
    )
    .unwrap();
    assert!(!other.diagnostics.subagent_session);
    assert_eq!(ids(&other.events), ["msg_fix_other"]);
}

/// Coverage proof: what the adapter refuses, before any write.
#[test]
fn opencode_refuses_what_it_cannot_read_as_the_contract_maps() {
    let fixture = Fixture::new("refused");

    // A session the anchor does not name, and no anchor at all.
    let error = refused(
        &fixture.store,
        Some("ses_fixture_missing"),
        OcFilter::default(),
    );
    assert!(error.contains("source_anchor_mismatch"), "{error}");
    let error = refused(&fixture.store, None, OcFilter::default());
    assert!(error.contains("missing_source_anchor"), "{error}");
    let error = refused(&fixture.store, Some(""), OcFilter::default());
    assert!(error.contains("missing_source_anchor"), "{error}");

    // The engine that wrote the session.
    let error = refused(
        &fixture.store,
        Some("ses_fixture_noversion"),
        OcFilter::default(),
    );
    assert!(error.contains("missing_engine_version"), "{error}");
    let error = refused(&fixture.store, Some("ses_fixture_old"), OcFilter::default());
    assert!(error.contains("unsupported_engine_version"), "{error}");

    // A file that is no store, and a store of the V1 tables.
    let plain = fixture.plain("plain.db", "CREATE TABLE placeholder (id text)");
    let error = refused(&plain, Some(SESSION), OcFilter::default());
    assert!(error.contains("unsupported_opencode_store"), "{error}");
    let v1 = fixture.plain(
        "v1.db",
        "CREATE TABLE migration (id text); CREATE TABLE session (id text); \
         CREATE TABLE message (id text); CREATE TABLE part (id text);",
    );
    let error = refused(&v1, Some(SESSION), OcFilter::default());
    assert!(error.contains("unsupported_opencode_generation"), "{error}");

    // A store missing a column the adapter reads.
    let no_seq = fixture.plain(
        "no-seq.db",
        "CREATE TABLE session_v2 (id text, parent_id text, version text); \
         CREATE TABLE session_message (id text, session_id text, type text, data text);",
    );
    let error = refused(&no_seq, Some(SESSION), OcFilter::default());
    assert!(error.contains("unsupported_opencode_store"), "{error}");
    assert!(error.contains("seq"), "{error}");

    // One call ID with two contents.
    let conflict = fixture.variant(
        "conflict",
        "INSERT INTO session_part (message_id, session_id, ordinal, type, call_id, time_created, time_updated, data) \
         VALUES ('msg_fix_req_stop', 'ses_fixture_0001', 9, 'tool', 'call_fix_tool_ok', 1797000000300, 1797000000900, \
         '{\"type\":\"tool\",\"id\":\"call_fix_tool_ok\",\"name\":\"shell\",\"state\":{\"status\":\"error\"},\"time\":{}}');",
    );
    let error = refused(&conflict, Some(SESSION), OcFilter::default());
    assert!(error.contains("conflicting_record"), "{error}");

    // A usage that contradicts itself, and a count that is not a number.
    let broken = fixture.variant(
        "broken",
        "UPDATE session_message SET data = replace(data, '\"reasoning\":10', '\"reasoning\":500') \
         WHERE id = 'msg_fix_req_stop';",
    );
    let error = refused(&broken, Some(SESSION), OcFilter::default());
    assert!(error.contains("opencode_usage_mismatch"), "{error}");
    let words = fixture.variant(
        "words",
        "UPDATE session_message SET data = replace(data, '\"input\":100', '\"input\":\"many\"') \
         WHERE id = 'msg_fix_req_stop';",
    );
    let error = refused(&words, Some(SESSION), OcFilter::default());
    assert!(error.contains("invalid_opencode_row"), "{error}");

    // A data column that is not JSON.
    let unparsable = fixture.variant(
        "unparsable",
        "UPDATE session_message SET data = 'not json' WHERE id = 'msg_fix_req_stop';",
    );
    let error = refused(&unparsable, Some(SESSION), OcFilter::default());
    assert!(error.contains("invalid_opencode_row"), "{error}");
}
