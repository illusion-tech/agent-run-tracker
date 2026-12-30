//! Compaction calls have no message. Pair them by the session's UUID chain,
//! never by adjacency, file name or position within a selected time range.

use std::collections::{BTreeMap, HashMap, HashSet};

use serde_json::Value;

use super::{Context, Pending, TranscriptFilter, Units, normalize_usage, raw_of, timestamp};
use crate::adapters::preview::Evidence;
use crate::identity::{PublicAnchor, RecordKey, TranscriptRecord};
use crate::schema::{
    EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload, MetricScope, NormalizedUsage,
    RunStatus,
};

const ADAPTER_VERSION: &str = "claude-code-transcript-0.2";

/// Digests by session, for the coverage proof of a compaction log.
pub(super) type BySession = BTreeMap<String, Vec<String>>;

/// The `cal_` digest of a compaction call: the ID of its `sent` record,
/// which the log writes with the call's start.
pub(super) fn call_digest(sent: &str) -> String {
    crate::schema::public_coverage_digest("cal_", sent)
}

/// A call of a session's compaction log, as a main transcript's proof reads
/// it.
pub(super) struct LogCall {
    /// The `cal_` digest.
    pub digest: String,
    /// When the call was sent.
    pub start: i64,
    /// When it was answered; `None` while it runs and for a call that ended
    /// without an answer.
    pub answered: Option<i64>,
    /// The root of the segment it summarized, if it names one.
    pub root: Option<String>,
    /// The upstream request ID, once the call ended with one.
    pub request: Option<String>,
}

/// The calls of `session` in a compaction log; `None` when the import would
/// not read the log as it is: a record that is no valid call, or a call that
/// does not pair, such as a `came` whose `sent` is missing.
pub(super) fn session_calls(records: &[Value], session: &str) -> Option<Vec<LogCall>> {
    let paired = pair(
        records
            .iter()
            .enumerate()
            .map(|(at, record)| (at, at, record)),
    )
    .ok()?;
    let calls = paired.into_iter().filter(|call| call.session == session);
    Some(
        calls
            .map(|Call { sent, came, .. }| LogCall {
                digest: call_digest(sent.uuid),
                start: sent.start,
                request: came
                    .as_ref()
                    .and_then(|(_, came)| came.request.map(str::to_owned)),
                answered: came
                    .filter(|(_, came)| came.status == RunStatus::Succeeded)
                    .map(|(_, came)| came.end),
                root: sent.first.map(str::to_owned),
            })
            .collect(),
    )
}

/// The `cal_` digests of the calls that start in the selection, answered or
/// not, sorted.
///
/// # Errors
/// As the selection.
pub(super) fn selected_calls(
    calls: &[LogCall],
    filter: &TranscriptFilter,
) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for call in calls {
        if filter.selects(Some(call.start))? {
            out.push(call.digest.clone());
        }
    }
    out.sort();
    out.dedup();
    Ok(out)
}

pub(super) fn is_call(record: &Value) -> bool {
    record["attachment"]["type"] == "model_call"
        || (record["type"] == "attachment" && record["agentId"] == "model-calls")
}

fn field(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| !s.trim().is_empty())
}

fn invalid(at: usize, name: &'static str) -> String {
    format!("偏移 `{at}` 的压缩 model_call 字段 `{name}` 缺失或无效 (invalid_model_call)")
}

fn unpaired(at: usize) -> String {
    format!(
        "偏移 `{at}` 的 model_call 无法唯一配对，请检查同一会话的 uuid 和 parentUuid (unpaired_model_call)"
    )
}

struct Sent<'a> {
    position: usize,
    start: i64,
    uuid: &'a str,
    model: &'a str,
    effort: &'a str,
    /// The root of the main-chain segment the call summarized: the first
    /// record of `from.runs` that names no agent.
    first: Option<&'a str>,
}

/// The root of the segment a compaction call summarized, if `sent.from`
/// names one. It is the first prompt of the session or the boundary before
/// the one this call closes.
fn segment_root(sent: &Value) -> Option<&str> {
    sent["from"]["runs"]
        .as_array()?
        .iter()
        .find(|run| run.get("agentId").is_none_or(Value::is_null))
        .and_then(|run| field(&run["first"]))
}

struct Came<'a> {
    end: i64,
    request: Option<&'a str>,
    status: RunStatus,
    usage: Option<NormalizedUsage>,
}

impl<'a> Came<'a> {
    // Return only static field names. Values and deserialization errors may
    // contain private text from the transcript.
    fn parse(body: &'a Value, end: i64) -> Result<Self, &'static str> {
        let answered = body["isAnswered"].as_bool().ok_or("came.isAnswered")?;
        let aborted = body["isAborted"].as_bool().ok_or("came.isAborted")?;
        let status = match (answered, aborted) {
            (true, false) => RunStatus::Succeeded,
            (false, true) => RunStatus::Aborted,
            (false, false) => RunStatus::Incomplete,
            (true, true) => return Err("came.isAnswered/isAborted"),
        };
        let request = match &body["requestId"] {
            Value::Null if !answered => None,
            value => Some(field(value).ok_or("came.requestId")?),
        };
        if answered || !body["stop_reason"].is_null() {
            field(&body["stop_reason"]).ok_or("came.stop_reason")?;
        }
        let usage = match &body["usage"] {
            Value::Null if !answered => None,
            value => Some(call_usage(value, answered)?),
        };
        Ok(Self {
            end,
            request,
            status,
            usage,
        })
    }
}

fn call_usage(value: &Value, answered: bool) -> Result<NormalizedUsage, &'static str> {
    // An unanswered call can still disclose individual counts.
    for key in [
        "input_tokens",
        "cache_read_input_tokens",
        "cache_creation_input_tokens",
        "output_tokens",
    ] {
        if answered || value.get(key).is_some() {
            value[key].as_u64().ok_or(key)?;
        }
    }
    let usage = normalize_usage(value)
        .filter(super::states_any)
        .ok_or("came.usage")?;
    usage
        .validate_subset_invariants()
        .map_err(|_| "came.usage")?;
    Ok(usage)
}

/// A compaction call of a log, paired as the import pairs it.
struct Call<'a> {
    session: &'a str,
    sent: Sent<'a>,
    /// Its `came` record and what that says; `None` while the call runs.
    came: Option<(&'a Value, Came<'a>)>,
}

/// Pair the compaction calls of `lines`, each a position, an offset and a
/// record, by the UUID chain of their session, and check each call as the
/// import reads it. Answered and ended calls come in the order of their
/// `came`, then the calls still running in the order of their `sent`.
///
/// # Errors
/// A record that is no valid compaction call, or a call that does not pair
/// uniquely.
fn pair<'a>(
    lines: impl IntoIterator<Item = (usize, usize, &'a Value)>,
) -> Result<Vec<Call<'a>>, String> {
    let mut open = HashMap::new();
    // The record that each `user` record leads back to through the `user`
    // records before it. A later record never extends a chain, so a cycle
    // leads to no `sent`, and there is none to follow.
    let mut users = HashMap::new();
    let mut seen = HashSet::new();
    let mut requests = HashSet::new();
    let mut paired = Vec::new();
    for (position, at, record) in lines {
        let call = is_call(record);
        if !call && record["type"] != "user" {
            continue;
        }
        let session = field(&record["sessionId"]).ok_or_else(|| invalid(at, "sessionId"))?;
        let uuid = field(&record["uuid"]).ok_or_else(|| invalid(at, "uuid"))?;
        if !seen.insert((session, uuid)) {
            return Err(unpaired(at));
        }
        if !call {
            if let Some(parent) = field(&record["parentUuid"]) {
                let origin = users.get(&(session, parent)).copied().unwrap_or(parent);
                users.insert((session, uuid), origin);
            }
            continue;
        }
        let body = &record["attachment"];
        if record["type"] != "attachment" || body["type"] != "model_call" {
            return Err(invalid(at, "attachment.type"));
        }
        if body["source"] != "compact" {
            return Err(format!(
                "偏移 `{at}` 的 model_call 仅支持 source=compact (unsupported_model_call_source)"
            ));
        }
        if record["agentId"] != "model-calls" || record["isSidechain"] != true {
            return Err(invalid(at, "agentId/isSidechain"));
        }
        if !matches!(record.get("parentUuid"), Some(Value::Null))
            && field(&record["parentUuid"]).is_none()
        {
            return Err(invalid(at, "parentUuid"));
        }
        let time = timestamp(record).ok_or_else(|| invalid(at, "timestamp"))?;
        let came = match (body.get("sent"), body.get("came")) {
            (Some(sent), None) => {
                let model = field(&sent["model"]).ok_or_else(|| invalid(at, "sent.model"))?;
                let effort = field(&sent["output_config"]["effort"])
                    .ok_or_else(|| invalid(at, "sent.output_config.effort"))?;
                open.insert(
                    (session, uuid),
                    Sent {
                        position,
                        start: time,
                        uuid,
                        model,
                        effort,
                        first: segment_root(sent),
                    },
                );
                continue;
            }
            (None, Some(came)) => Came::parse(came, time).map_err(|key| invalid(at, key))?,
            _ => return Err(invalid(at, "sent/came")),
        };
        let parent = field(&record["parentUuid"]).ok_or_else(|| unpaired(at))?;
        let sent_id = users.get(&(session, parent)).copied().unwrap_or(parent);
        let sent = open
            .remove(&(session, sent_id))
            .ok_or_else(|| unpaired(at))?;
        if came
            .request
            .is_some_and(|id| !requests.insert((session, id)))
        {
            return Err(unpaired(at));
        }
        if time < sent.start {
            return Err(invalid(at, "came.timestamp"));
        }
        paired.push(Call {
            session,
            sent,
            came: Some((record, came)),
        });
    }
    let mut running: Vec<_> = open
        .into_iter()
        .map(|((session, _), sent)| Call {
            session,
            sent,
            came: None,
        })
        .collect();
    running.sort_by_key(|call| call.sent.position);
    paired.extend(running);
    Ok(paired)
}

/// Publish the compaction calls the range selects. For each session, the
/// segment root of each answered call published goes to `segments`, once
/// per call, and the `cal_` digest of each call published to `calls`, for
/// the file's coverage proof.
#[allow(clippy::too_many_arguments)]
pub(super) fn collect(
    ctx: &Context<'_>,
    lines: &[(usize, Value)],
    anchors: &HashMap<String, PublicAnchor>,
    filter: &TranscriptFilter,
    preview: &mut Evidence,
    out: &mut Vec<(usize, EventEnvelope)>,
    (pending, units, pending_by): (
        &mut Pending,
        &mut Units,
        &mut BTreeMap<Option<PublicAnchor>, u64>,
    ),
    (segments, calls): (&mut BySession, &mut BySession),
) -> Result<(), String> {
    if !lines.iter().any(|(_, record)| is_call(record)) {
        return Ok(());
    }
    let paired = pair(
        lines
            .iter()
            .enumerate()
            .map(|(position, (at, record))| (position, *at, record)),
    )?;
    for Call {
        session,
        sent,
        came,
    } in paired
    {
        units.start(sent.position);
        if !filter.selects(Some(sent.start))? {
            continue;
        }
        let Some((record, came)) = came else {
            // Even --finalize cannot turn a growing call into an unanswered
            // attempt. Only came tells us whether a request ID and usage
            // will be available.
            pending.pending_requests += 1;
            *pending_by.entry(anchors.get(session).cloned()).or_default() += 1;
            units.pending(sent.position);
            continue;
        };
        calls
            .entry(session.to_owned())
            .or_default()
            .push(call_digest(sent.uuid));
        if came.status == RunStatus::Succeeded
            && let Some(root) = sent.first
        {
            segments
                .entry(session.to_owned())
                .or_default()
                .push(crate::schema::public_coverage_digest("seg_", root));
        }
        preview.time(Some(sent.start));
        preview.observe_version(lines[sent.position].1["version"].as_str());
        preview.observe_version(record["version"].as_str());
        out.push((sent.position, event(ctx, &anchors[session], sent, came)));
    }
    Ok(())
}

fn event(
    ctx: &Context<'_>,
    anchor: &PublicAnchor,
    sent: Sent<'_>,
    came: Came<'_>,
) -> EventEnvelope {
    let (record, native) = match came.request {
        Some(id) => (TranscriptRecord::CompactRequest(id.to_owned()), id),
        None => (
            TranscriptRecord::CompactAttempt(sent.uuid.to_owned()),
            sent.uuid,
        ),
    };
    let key = RecordKey::ClaudeTranscript(record);
    let mut gaps = Vec::new();
    if came.status != RunStatus::Succeeded {
        gaps.push("missing_response");
    }
    if came.usage.is_none() {
        gaps.push("missing_usage");
    }
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: key.encode(),
        native_event_id: Some(native.to_owned()),
        run_id: ctx.run_id.to_owned(),
        recorded_at_ms: Some(came.end),
        payload: EventPayload::RequestCompleted {
            request_id: key.entity(ctx.run_id),
            native_message_id: None,
            raw_model_id: sent.model.to_owned(),
            effort: EffortTriple {
                requested_effort: Some(sent.effort.to_owned()),
                ..Default::default()
            },
            status: came.status,
            started_at_ms: Some(sent.start),
            ended_at_ms: Some(came.end),
            request_latency_ms: Some(came.end.abs_diff(sent.start)),
            run_duration_ms: None,
            run_api_duration_ms: None,
            raw_usage: came.usage.as_ref().map(|usage| Box::new(raw_of(usage))),
            usage: came.usage.unwrap_or_default(),
            observed_usage: None,
            cost_usd: None,
            cost_basis: None,
            counter_stream: None,
            // model-calls stores the session's compactions, not a child agent.
            provenance: ctx.provenance(ADAPTER_VERSION, Some(anchor), MetricScope::RunSelf, &gaps),
        },
    }
}
