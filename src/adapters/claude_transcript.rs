//! Claude Code 会话转录适配器。常规转录保留 0.1，压缩调用使用 0.2。
//!
//! 契约见 `docs/sources/claude_code_transcript.md`：
//! - 以带 `sessionId`、`uuid`、`parentUuid` 的 `user` / `assistant` 记录识别格式；
//!   `api-request` 只补开始时间与请求档位。支持范围从引擎 2.1.335 起。
//! - 请求以 `message.id` 定位。带 `stop_reason` 的记录为终态，用量取最后一条终态记录；
//!   消息有终态记录且其最后一块之后出现不属于它的记录，才发布请求；`--finalize` 时发布
//!   所有尚未发布的消息，无终态记录的发布为 partial。
//! - 无回复的 `api-request` 在执行框架改发下一条请求后或 `--finalize` 时记为 `incomplete`
//!   的尝试：同一会话中，后来的 `api-request` 以它为 `base`，或同一条线的下一条没有
//!   `base`；API 错误占位消息不是请求；`cost-state` 不导入。
//! - 压缩文件的 `model_call` 由同会话的 `sent` 和 `came` 配对，按 `sent` 时间选取。
//! - 只发布记录类型、身份、时间与数值，不发布正文、参数或路径。
//! - 范围导入（同一页的 Range import 一节）按单位的起点选择：有
//!   `api-request` 时取其时间，否则取消息最早记录的时间；整份文件判定，只发布选中单位，
//!   并报告选中而尚未发布的请求与工具。

mod compact;
mod coverage;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::Value;

use super::{AnchorResolver, parse_rfc3339_to_epoch_ms};
use crate::identity::{CLAUDE_TRANSCRIPT, PublicAnchor, RecordKey, TranscriptRecord};
use crate::schema::{
    Completeness, CoverageProof, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload,
    MetricMode, MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
    coverage_proof_digest,
};

pub const SOURCE_NAME: &str = CLAUDE_TRANSCRIPT;
pub const ADAPTER_VERSION: &str = "claude-code-transcript-0.1";
/// The oldest Claude Code engine this source supports.
pub const MIN_ENGINE: (u64, u64, u64) = (2, 1, 335);
/// Coverage proofs carry their own adapter version: a record kind that
/// readers before it do not know.
pub const COVERAGE_ADAPTER_VERSION: &str = "claude-code-transcript-0.3";
/// The entry points on which a measurement showed the transcript to hold
/// every Agent work call, each with the engine it was measured on
/// (`docs/sources/claude_code_transcript.md`, measured coverage). A Run's
/// coverage proofs count only for these entry points, from these engines
/// on. The interactive CLI writes `cli` whatever terminal starts it, the
/// Desktop app's own included.
pub const VERIFIED_ENTRIES: &[(&str, (u64, u64, u64))] = &[
    ("sdk-cli", (2, 1, 352)),
    ("claude-desktop", (2, 1, 353)),
    ("cli", (2, 1, 353)),
];
/// The first engine that writes a session's compaction log: before it, a
/// session that compacted has no log, so a missing log tells nothing.
pub const COMPACTION_LOG_SINCE: (u64, u64, u64) = (2, 1, 340);

/// Whether `records` are a compaction log of `session` as the harness
/// writes one: every record a call (`model_call` attachment) or a `user`
/// record of the log, `agentId = model-calls` and `isSidechain = true`,
/// naming `session`, with at least one call. A transcript, another
/// session's log or an empty file is none.
#[must_use]
pub fn is_compaction_log_of(records: &[Value], session: &str) -> bool {
    let mut calls = 0_usize;
    for record in records {
        if record["sessionId"] != session
            || record["agentId"] != "model-calls"
            || record["isSidechain"] != true
        {
            return false;
        }
        if record["type"] == "attachment" && record["attachment"]["type"] == "model_call" {
            calls += 1;
        } else if record["type"] != "user" {
            return false;
        }
    }
    calls > 0
}

/// An answered call from a private session log. Keep both IDs local.
pub struct AnsweredCompaction {
    /// The upstream request ID.
    pub request: String,
    /// Timestamp of the paired `sent` record.
    pub started_at_ms: i64,
    /// Timestamp of the successful `came` record.
    pub ended_at_ms: i64,
    /// The root of the transcript segment it summarized, if it names one.
    pub root: Option<String>,
}

/// The answered calls of `session`; `None` when the log does not pair.
#[must_use]
pub fn answered_compactions(records: &[Value], session: &str) -> Option<Vec<AnsweredCompaction>> {
    let calls = compact::session_calls(records, session)?;
    Some(
        calls
            .into_iter()
            .filter_map(|call| {
                Some(AnsweredCompaction {
                    request: call.request?,
                    started_at_ms: call.start,
                    ended_at_ms: call.answered?,
                    root: call.root,
                })
            })
            .collect(),
    )
}

/// The compaction boundaries of one session's main chain, each as its place
/// in `records` and the root of the segment it closes, if the file names it.
#[must_use]
pub fn compaction_boundaries(records: &[&Value]) -> Vec<(usize, Option<String>)> {
    let mut out = Vec::new();
    let mut root: Option<&str> = None;
    for (at, record) in records.iter().enumerate() {
        if coverage::is_boundary(record) {
            out.push((at, root.map(str::to_owned)));
        }
        if coverage::is_root(record) {
            root = record["uuid"].as_str().filter(|id| !id.trim().is_empty());
        }
    }
    out
}

/// Which requests an import selects, and whether the file has stopped
/// growing.
#[derive(Clone, Copy, Debug, Default)]
pub struct TranscriptFilter {
    /// The earliest start point selected, inclusive.
    pub since_ms: Option<i64>,
    /// The latest start point selected, inclusive.
    pub until_ms: Option<i64>,
    pub finalize: bool,
    /// Set when `art run finalize` reads the range, closed at the cutoff of
    /// a deferred Run: the coverage proofs say so, and name the range it
    /// closes.
    pub cutoff: Option<Cutoff>,
}

/// A range that `art run finalize` closes at the cutoff of a deferred Run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cutoff {
    /// The upper bound the range had when it was imported before the
    /// deferral, `None` for none: the range that this one replaces.
    pub replaces_until_ms: Option<i64>,
}

/// The range one coverage proof read: the session's anchor, the file, the
/// subagent's `agt_` digest and the bounds.
type ProofRange = (String, String, Option<String>, Option<i64>, Option<i64>);

/// What a Run's coverage proofs already state, for an import into it.
#[derive(Clone, Debug, Default)]
pub struct Held {
    /// By session anchor, the compaction calls that the proofs of its main
    /// transcript saw in its log, in their selection or before it.
    seen: HashMap<String, HashSet<String>>,
    /// Each range that `art run finalize` closed at the Run's cutoff, and
    /// whether each proof of it could tell the session's compaction calls.
    closed: HashMap<ProofRange, bool>,
}

impl Held {
    /// What the proofs among the records of a Run file state.
    #[must_use]
    pub fn read(contents: &str) -> Self {
        let mut held = Self::default();
        for line in contents.lines() {
            let Ok(record) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if record["event_type"] != "transcript_coverage" {
                continue;
            }
            let (Some(anchor), Some(file)) = (
                record
                    .pointer("/provenance/source_anchor")
                    .and_then(Value::as_str),
                record["file"].as_str(),
            ) else {
                continue;
            };
            let calls = record["compaction_calls"].as_array();
            if record["cutoff"] == true {
                let range = (
                    anchor.to_owned(),
                    file.to_owned(),
                    record["agent"].as_str().map(str::to_owned),
                    record["since_ms"].as_i64(),
                    record["until_ms"].as_i64(),
                );
                *held.closed.entry(range).or_insert(true) &= calls.is_some();
            }
            if let Some(calls) = calls {
                held.seen
                    .entry(anchor.to_owned())
                    .or_default()
                    .extend(calls.iter().filter_map(Value::as_str).map(str::to_owned));
            }
            if let Some(calls) = record["earlier_compaction_calls"].as_array() {
                held.seen.entry(anchor.to_owned()).or_default().extend(
                    calls
                        .iter()
                        .filter_map(|earlier| earlier["call"].as_str())
                        .map(str::to_owned),
                );
            }
        }
        held
    }

    /// Whether the Run holds the range closed at its cutoff: `None` when it
    /// does not, else whether the proofs there could tell the compaction
    /// calls.
    fn closed(
        &self,
        anchor: &PublicAnchor,
        file: &str,
        agent: Option<&str>,
        filter: &TranscriptFilter,
    ) -> Option<bool> {
        let range = (
            anchor.to_string(),
            file.to_owned(),
            agent.map(str::to_owned),
            filter.since_ms,
            filter.until_ms,
        );
        self.closed.get(&range).copied()
    }

    /// What `log`, the compaction log of `session` as an import with
    /// `filter` finds it now, still tells beside what the Run knows. The log
    /// only grows: one that lost a call that the Run saw was moved or
    /// replaced, and tells nothing. Nor does a missing log for a range whose
    /// proof at the cutoff could not tell the calls: whatever hid them then
    /// is not shown to be gone.
    #[must_use]
    pub fn still(
        &self,
        log: CompactionLog,
        (session, anchor): (&str, &PublicAnchor),
        filter: &TranscriptFilter,
    ) -> CompactionLog {
        let calls = match &log {
            CompactionLog::Unknown => return log,
            CompactionLog::Absent if self.closed(anchor, "main", None, filter) == Some(false) => {
                return CompactionLog::Unknown;
            }
            CompactionLog::Absent => Vec::new(),
            CompactionLog::Read(records) => compact::session_calls(records, session)
                .and_then(|calls| {
                    compact::selected_calls(&calls, &TranscriptFilter::default()).ok()
                })
                .unwrap_or_default(),
        };
        let holds = self
            .seen
            .get(anchor.as_str())
            .is_none_or(|seen| seen.iter().all(|call| calls.contains(call)));
        if holds { log } else { CompactionLog::Unknown }
    }
}

/// Reject a range that ends before it starts: it selects nothing, so an
/// import with it would record a range no later import can extend.
///
/// # Errors
/// Returns `inverted_range` when `since_ms` is after `until_ms`.
pub fn check_range(since_ms: Option<i64>, until_ms: Option<i64>) -> Result<(), String> {
    match (since_ms, until_ms) {
        (Some(since), Some(until)) if since > until => Err(format!(
            "--since-ms `{since}` 晚于 --until-ms `{until}`，范围为空 (inverted_range)"
        )),
        _ => Ok(()),
    }
}

impl TranscriptFilter {
    fn bounded(&self) -> bool {
        self.since_ms.is_some() || self.until_ms.is_some()
    }

    /// Whether a unit with start point `start` is selected. Without bounds
    /// every unit is; with bounds a unit must have a start point.
    fn selects(&self, start: Option<i64>) -> Result<bool, String> {
        if !self.bounded() {
            return Ok(true);
        }
        let at = start.ok_or(
            "带范围导入时，有请求的起点缺少时间戳，无法判断其所属范围 (missing_range_timestamp)",
        )?;
        Ok(self.since_ms.is_none_or(|since| at >= since)
            && self.until_ms.is_none_or(|until| at <= until))
    }
}

/// The selected units that an import could not publish yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Pending {
    /// Requests, and unanswered attempts, not yet published.
    pub pending_requests: usize,
    /// Tools not yet published: without a result, or with a request not yet
    /// published.
    pub pending_tools: usize,
    /// Whether everything pending belongs to one request that no other
    /// request of the file follows, such as the request that runs the import
    /// in its own session. `false` when nothing is pending.
    #[serde(rename = "pending_tail_only")]
    pub tail_only: bool,
    /// Units that only `--finalize` published, without a terminal record:
    /// messages without one, unanswered attempts that no later request
    /// passed, and tools without a result. `art run finalize` ends a Run as
    /// complete only when there are none.
    #[serde(skip)]
    pub forced: usize,
    /// Subset of forced units that are tools without a result.
    #[serde(skip)]
    pub forced_tools: usize,
}

/// Where the units of one file start: the last of them, and those with
/// something pending. A unit starts at its `api-request` when the file holds
/// one, else at the first record of its message; a compaction call starts at
/// its `sent` record.
#[derive(Debug, Default)]
struct Units {
    last: Option<usize>,
    pending: BTreeSet<usize>,
}

impl Units {
    fn start(&mut self, position: usize) {
        self.last = self.last.max(Some(position));
    }

    fn pending(&mut self, position: usize) {
        self.pending.insert(position);
    }

    /// Whether one unit holds everything pending, and it is the last unit.
    fn tail_only(&self) -> bool {
        self.pending.len() == 1 && self.pending.first().copied() == self.last
    }
}

/// What one import of a transcript publishes, and what it leaves pending.
#[derive(Debug, Default)]
pub struct Parsed {
    pub preview: super::preview::Evidence,
    pub events: Vec<EventEnvelope>,
    pub pending: Pending,
    /// Where the range selected each selected request, by its `request_id`
    /// in the Run: its `api-request`, else the earliest record of its
    /// message. A request without an `api-request` record has no
    /// `started_at_ms`, so this is the only place its start is kept.
    pub starts: HashMap<String, i64>,
    /// One coverage proof for each session the file names: what the import
    /// read, written with the records it publishes. Kept apart from
    /// `events`, which are the usage records.
    pub coverage: Vec<EventEnvelope>,
}

/// Whether a record has the transcript envelope: a `user` or `assistant`
/// record that carries `sessionId`, `uuid` and `parentUuid`.
pub fn has_envelope(record: &Value) -> bool {
    matches!(
        record.get("type").and_then(Value::as_str),
        Some("user" | "assistant")
    ) && record.get("sessionId").is_some_and(Value::is_string)
        && record.get("uuid").is_some_and(Value::is_string)
        && record.get("parentUuid").is_some()
}

/// The transcript records that carry no `sessionId`: file history entries.
const SESSIONLESS: [&str; 2] = ["file-history-snapshot", "file-history-delta"];

/// Whether a record belongs to a session transcript. Every transcript
/// record has a `type` and carries `sessionId`, except the file history
/// entries, which carry neither `sessionId` nor `uuid`; a `user` or
/// `assistant` record carries the whole envelope. No transcript record
/// names `session_id`. Anything else, such as a stream-json, OTel, Codex or
/// Antigravity record, belongs to another format.
pub fn is_transcript_record(record: &Value) -> bool {
    let Some(kind) = record.get("type").and_then(Value::as_str) else {
        return false;
    };
    if record.get("session_id").is_some() {
        return false;
    }
    if matches!(kind, "user" | "assistant") {
        return has_envelope(record);
    }
    names_session(record)
        || (SESSIONLESS.contains(&kind)
            && record.get("sessionId").is_none()
            && record.get("uuid").is_none())
}

/// Whether a record names its session.
pub fn names_session(record: &Value) -> bool {
    record.get("sessionId").is_some_and(Value::is_string)
}

/// The `type` of a record, for diagnostics.
pub fn kind_of(record: &Value) -> String {
    record
        .get("type")
        .and_then(Value::as_str)
        .map_or_else(|| "缺失".to_owned(), |kind| format!("`{kind}`"))
}

/// The engine version a record names, as three numbers.
pub fn engine(record: &Value) -> Option<(u64, u64, u64)> {
    let text = record.get("version").and_then(Value::as_str)?;
    let mut parts = text.split('.').map(|part| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u64>().ok()
    });
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// Read a transcript timestamp as milliseconds since the Unix epoch.
#[must_use]
pub fn timestamp(record: &Value) -> Option<i64> {
    record
        .get("timestamp")
        .and_then(Value::as_str)
        .and_then(parse_rfc3339_to_epoch_ms)
}

fn content(record: &Value) -> &[Value] {
    record
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// What the records of one message state.
#[derive(Default)]
struct Message {
    /// Positions of its records.
    positions: Vec<usize>,
    /// Whether any of its records states a `stop_reason`: the evidence that
    /// it ended, whether or not that record states usage.
    terminated: bool,
    /// The usage its last terminal record states: `None` when that record
    /// states none, so an earlier terminal record never stands for it.
    terminal: Option<(NormalizedUsage, Value)>,
    /// The largest value each usage field states among its records: what
    /// the message is known to have used at least.
    observed: Option<NormalizedUsage>,
    /// The first usage among its records that contradicts itself. Only a
    /// selected message fails the import on it: a range that leaves the
    /// message out, such as the records a continued session carries over
    /// from the previous one, is not held to them.
    contradiction: Option<String>,
    model: Option<String>,
    request_ref: Option<String>,
    configured_effort: Option<String>,
    /// The earliest and the latest timestamp among its records.
    first_at_ms: Option<i64>,
    ended_at_ms: Option<i64>,
    sidechain: bool,
    tools: HashSet<String>,
    anchor: Option<PublicAnchor>,
}

struct Attempt {
    position: usize,
    at_ms: Option<i64>,
    requested_effort: Option<String>,
    model: Option<String>,
    sidechain: bool,
    anchor: Option<PublicAnchor>,
    /// The attempt this one continues (`base`); without one it starts a new
    /// chain.
    base: Option<String>,
    /// What sends the requests of one line within its session: the agent
    /// (`agentId`) and the source of the query (`querySource`).
    agent: Option<String>,
    query_source: Option<String>,
}

struct Tool {
    position: usize,
    message: String,
    name: String,
    started_at_ms: Option<i64>,
    sidechain: bool,
    anchor: Option<PublicAnchor>,
    /// The result: when it was written and whether it reports an error.
    result: Option<(Option<i64>, bool)>,
}

fn usage_of(record: &Value) -> Option<(NormalizedUsage, Value)> {
    let normalized = normalize_usage(record.get("message")?.get("usage")?)?;
    let raw = raw_of(&normalized);
    Some((normalized, raw))
}

fn normalize_usage(usage: &Value) -> Option<NormalizedUsage> {
    let usage = usage.as_object()?;
    let field = |name: &str| usage.get(name).and_then(Value::as_u64);
    let uncached = field("input_tokens");
    let cache_read = field("cache_read_input_tokens");
    let cache_write = field("cache_creation_input_tokens");
    let output = field("output_tokens");
    let reasoning = usage
        .get("output_tokens_details")
        .and_then(|d| d.get("thinking_tokens"))
        .and_then(Value::as_u64);
    Some(NormalizedUsage {
        input_tokens: None,
        uncached_input_tokens: uncached,
        cache_read_input_tokens: cache_read,
        cache_write_input_tokens: cache_write,
        output_tokens: output,
        reasoning_output_tokens: reasoning,
    })
}

/// The raw usage a record states, in the names of the transcript.
fn raw_of(usage: &NormalizedUsage) -> Value {
    serde_json::json!({
        "uncached_input_tokens": usage.uncached_input_tokens,
        "cache_read_input_tokens": usage.cache_read_input_tokens,
        "cache_creation_input_tokens": usage.cache_write_input_tokens,
        "output_tokens": usage.output_tokens,
        "reasoning_output_tokens": usage.reasoning_output_tokens,
    })
}

/// The larger value of each field as disclosed: every record of a message
/// states a lower bound of what it used. The constraints between fields are
/// left to the projection (`usage::Bounds::close`).
fn at_least(a: &NormalizedUsage, b: &NormalizedUsage) -> NormalizedUsage {
    let max = |x: Option<u64>, y: Option<u64>| x.max(y);
    NormalizedUsage {
        input_tokens: max(a.input_tokens, b.input_tokens),
        uncached_input_tokens: max(a.uncached_input_tokens, b.uncached_input_tokens),
        cache_read_input_tokens: max(a.cache_read_input_tokens, b.cache_read_input_tokens),
        cache_write_input_tokens: max(a.cache_write_input_tokens, b.cache_write_input_tokens),
        output_tokens: max(a.output_tokens, b.output_tokens),
        reasoning_output_tokens: max(a.reasoning_output_tokens, b.reasoning_output_tokens),
    }
}

/// Whether `usage` states any value.
fn states_any(usage: &NormalizedUsage) -> bool {
    crate::usage::fields(usage).iter().any(Option::is_some)
}

/// Whether `stated` gives a value for every field that `observed` holds.
fn states_every_field(stated: &NormalizedUsage, observed: &NormalizedUsage) -> bool {
    crate::usage::fields(stated)
        .iter()
        .zip(crate::usage::fields(observed))
        .all(|(s, o)| o.is_none() || s.is_some())
}

/// Whether `stated` gives a field a smaller value than a record did.
fn states_less(stated: &NormalizedUsage, observed: &NormalizedUsage) -> bool {
    crate::usage::fields(stated)
        .iter()
        .zip(crate::usage::fields(observed))
        .any(|(s, o)| matches!((s, o), (Some(s), Some(o)) if s < &o))
}

fn text(record: &Value, path: &[&str]) -> Option<String> {
    let mut value = record;
    for key in path {
        value = value.get(key)?;
    }
    value.as_str().map(ToOwned::to_owned)
}

/// Parse one whole transcript file (main, subagent or compaction) of `run_id`.
///
/// # Errors
/// As [`parse_with_filter`].
pub fn parse(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    finalize: bool,
    lines: &[(usize, Value)],
) -> Result<Vec<EventEnvelope>, String> {
    let filter = TranscriptFilter {
        finalize,
        ..TranscriptFilter::default()
    };
    parse_with_filter(run_id, producer_instance_id, source_anchor, &filter, lines)
        .map(|parsed| parsed.events)
}

/// Parse one transcript file (main, subagent or compaction) of `run_id`,
/// publishing the units that `filter` selects and counting those pending.
///
/// # Errors
/// Rejects a file that mixes formats, names an engine older than
/// [`MIN_ENGINE`], or names a session other than an explicit
/// `source_anchor`, usage that breaks the subset invariants, and, with
/// bounds, a unit without a start time. A file that names several sessions,
/// such as a derived session that copies its parent's records, is accepted
/// without an explicit anchor: each record belongs to the session it names.
pub fn parse_with_filter(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    filter: &TranscriptFilter,
    lines: &[(usize, Value)],
) -> Result<Parsed, String> {
    parse_with_logs(
        run_id,
        producer_instance_id,
        source_anchor,
        filter,
        lines,
        &|_| CompactionLog::Unknown,
        &Held::default(),
    )
}

/// What an import can tell about the compaction log of a session, for the
/// coverage proof of its transcript.
pub enum CompactionLog {
    /// Nothing: the transcript may be a copy, or the log could not be read.
    Unknown,
    /// The transcript sits where the harness wrote it, and the session has
    /// no compaction log there.
    Absent,
    /// The records of the session's compaction log, as read.
    Read(Vec<Value>),
}

/// As [`parse_with_filter`], where `compaction_log` tells what the import
/// knows of each session's compaction log, for the coverage proof, and
/// `held` what the proofs of the Run already state.
///
/// # Errors
/// As [`parse_with_filter`].
pub fn parse_with_logs(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    filter: &TranscriptFilter,
    lines: &[(usize, Value)],
    compaction_log: &dyn Fn(&str) -> CompactionLog,
    held: &Held,
) -> Result<Parsed, String> {
    let finalize = filter.finalize;
    let records: Vec<&Value> = lines.iter().map(|(_, value)| value).collect();
    if let Some((at, record)) = lines.iter().find(|(_, r)| !is_transcript_record(r)) {
        return Err(format!(
            "Claude Code 会话转录中混有其他格式的记录：偏移 {at} 的记录（type {}）不属于会话转录 (mixed_transcript_records)",
            kind_of(record)
        ));
    }
    // Every record that names an engine version is checked, whatever its
    // type: an `api-request` alone is enough to publish an attempt.
    for record in &records {
        if let Some(version) = engine(record)
            && version < MIN_ENGINE
        {
            return Err(format!(
                "会话转录由 Claude Code 引擎 {}.{}.{} 写入，早于支持起点 {}.{}.{} (unsupported_engine_version)",
                version.0, version.1, version.2, MIN_ENGINE.0, MIN_ENGINE.1, MIN_ENGINE.2
            ));
        }
    }
    // A file may hold records of several sessions, such as a fork that
    // copies the records of its parent: each record belongs to the session
    // it names. An explicit anchor applies to a file that names one session.
    let mut anchors: HashMap<String, PublicAnchor> = HashMap::new();
    for record in &records {
        if let Some(session) = record.get("sessionId").and_then(Value::as_str)
            && !anchors.contains_key(session)
        {
            let mut resolver = AnchorResolver::new(SOURCE_NAME, source_anchor);
            resolver.observe(session)?;
            anchors.insert(session.to_owned(), resolver.public()?);
        }
    }
    let session_of = |record: &Value| -> Option<PublicAnchor> {
        record
            .get("sessionId")
            .and_then(Value::as_str)
            .and_then(|s| anchors.get(s).cloned())
    };

    let mut messages: BTreeMap<String, Message> = BTreeMap::new();
    let mut attempts: HashMap<String, Attempt> = HashMap::new();
    let mut tools: HashMap<String, Tool> = HashMap::new();
    for (position, record) in records.iter().enumerate() {
        let sidechain = record
            .get("isSidechain")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match record.get("type").and_then(Value::as_str) {
            Some("api-request") => {
                if let Some(id) = record.get("id").and_then(Value::as_str) {
                    attempts.entry(id.to_owned()).or_insert(Attempt {
                        position,
                        at_ms: timestamp(record),
                        requested_effort: text(record, &["params", "output_config", "effort"]),
                        model: text(record, &["params", "model"]),
                        sidechain,
                        anchor: session_of(record),
                        base: text(record, &["base"]),
                        agent: text(record, &["agentId"]),
                        query_source: text(record, &["querySource"]),
                    });
                }
            }
            Some("assistant") => {
                // The harness wrote it in place of a response: no request.
                if record.get("isApiErrorMessage").and_then(Value::as_bool) == Some(true)
                    || text(record, &["message", "model"]).as_deref() == Some("<synthetic>")
                {
                    continue;
                }
                let Some(id) = text(record, &["message", "id"]) else {
                    continue;
                };
                let at = timestamp(record);
                let message = messages.entry(id.clone()).or_default();
                message.positions.push(position);
                let terminal = record
                    .get("message")
                    .and_then(|m| m.get("stop_reason"))
                    .is_some_and(|s| !s.is_null());
                message.terminated |= terminal;
                let usage = usage_of(record);
                if let Some((usage, _)) = &usage {
                    if let Err(err) = usage.validate_subset_invariants() {
                        message.contradiction.get_or_insert(err);
                    }
                    message.observed = Some(at_least(
                        message
                            .observed
                            .as_ref()
                            .unwrap_or(&NormalizedUsage::default()),
                        usage,
                    ));
                }
                if terminal {
                    message.terminal = usage;
                }
                message.model = text(record, &["message", "model"]).or(message.model.take());
                message.request_ref = text(record, &["requestRef"]).or(message.request_ref.take());
                message.configured_effort =
                    text(record, &["effort"]).or(message.configured_effort.take());
                message.first_at_ms = match (message.first_at_ms, at) {
                    (Some(first), Some(at)) => Some(first.min(at)),
                    (first, at) => first.or(at),
                };
                message.ended_at_ms = message.ended_at_ms.max(at);
                message.sidechain |= sidechain;
                if message.anchor.is_none() {
                    message.anchor = session_of(record);
                }
                for block in content(record) {
                    if block.get("type").and_then(Value::as_str) == Some("tool_use")
                        && let Some(tool) = block.get("id").and_then(Value::as_str)
                    {
                        message.tools.insert(tool.to_owned());
                        tools.entry(tool.to_owned()).or_insert(Tool {
                            position,
                            message: id.clone(),
                            name: block
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or("unknown_tool")
                                .to_owned(),
                            started_at_ms: at,
                            sidechain,
                            anchor: session_of(record),
                            result: None,
                        });
                    }
                }
            }
            Some("user") => {
                for block in content(record) {
                    if block.get("type").and_then(Value::as_str) == Some("tool_result")
                        && let Some(id) = block.get("tool_use_id").and_then(Value::as_str)
                        && let Some(tool) = tools.get_mut(id)
                        && tool.result.is_none()
                    {
                        let error = block
                            .get("is_error")
                            .and_then(Value::as_bool)
                            .unwrap_or(false);
                        tool.result = Some((timestamp(record), error));
                    }
                }
            }
            _ => {}
        }
    }

    // Whether a transcript record that is neither a block nor a tool result
    // of the message follows its last block.
    let followed = |message: &Message| -> bool {
        let Some(&last) = message.positions.last() else {
            return false;
        };
        // Every transcript record after the last block is another record;
        // only the results of its own tools may still belong to the message.
        // A record without `sessionId`, such as a file history snapshot, is
        // no evidence that the message ended.
        records
            .iter()
            .skip(last + 1)
            .filter(|record| record.get("sessionId").is_some())
            .any(|record| {
                let own_results = record.get("type").and_then(Value::as_str) == Some("user") && {
                    let blocks = content(record);
                    !blocks.is_empty()
                        && blocks.iter().all(|b| {
                            b.get("type").and_then(Value::as_str) == Some("tool_result")
                                && b.get("tool_use_id")
                                    .and_then(Value::as_str)
                                    .is_some_and(|id| message.tools.contains(id))
                        })
                };
                !own_results
            })
    };

    let ctx = Context {
        run_id,
        producer_instance_id,
    };
    let answered: HashSet<&str> = messages
        .values()
        .filter_map(|m| m.request_ref.as_deref())
        .collect();
    // A unit starts at its `api-request` when the file holds one, else at
    // the earliest record of its message; the whole file has been read, so
    // the range only chooses what is published.
    let mut selected: HashMap<&str, Option<i64>> = HashMap::new();
    // Whether a unit starts after the upper bound: the file goes on past
    // the selection.
    let mut requests_after = false;
    let after = |start: Option<i64>| {
        filter
            .until_ms
            .is_some_and(|until| start.is_some_and(|at| at > until))
    };
    let mut units = Units::default();
    let unit_of = |message: &Message| -> usize {
        match message.request_ref.as_deref().and_then(|r| attempts.get(r)) {
            Some(attempt) => attempt.position,
            None => message.positions.first().copied().unwrap_or_default(),
        }
    };
    for (id, message) in &messages {
        let start = match message.request_ref.as_deref().and_then(|r| attempts.get(r)) {
            Some(attempt) => attempt.at_ms,
            None => message.first_at_ms,
        };
        units.start(unit_of(message));
        requests_after |= after(start);
        if filter.selects(start)? {
            selected.insert(id.as_str(), start);
        }
    }
    for attempt in attempts.values() {
        units.start(attempt.position);
        requests_after |= after(attempt.at_ms);
    }
    let mut preview = super::preview::Evidence::default();
    for session in anchors.keys() {
        preview.observe_session(session);
    }
    let version_at = |position: usize| records[position].get("version").and_then(Value::as_str);
    let mut out: Vec<(usize, EventEnvelope)> = Vec::new();
    let mut pending = Pending::default();
    let mut pending_by: BTreeMap<Option<PublicAnchor>, u64> = BTreeMap::new();
    let mut published: HashSet<&str> = HashSet::new();
    for (id, message) in &messages {
        let Some(&start) = selected.get(id.as_str()) else {
            continue;
        };
        if let Some(err) = &message.contradiction {
            return Err(format!(
                "消息 {id} 的用量自相矛盾：{err}。续接会话会沿用上一会话末尾的记录，若它是其中之一，请以本会话自己写入的首条提示为起点带范围导入 (contradicted_usage)"
            ));
        }
        // Completion is evidence that the message ended, apart from what it
        // states about usage: a terminal record without usage completes it,
        // and the request is published with its usage gap.
        let complete = message.terminated && followed(message);
        if !(complete || finalize) {
            pending.pending_requests += 1;
            *pending_by.entry(message.anchor.clone()).or_default() += 1;
            units.pending(unit_of(message));
            continue;
        }
        if !message.terminated {
            pending.forced += 1;
        }
        published.insert(id.as_str());
        let attempt = message.request_ref.as_deref().and_then(|r| attempts.get(r));
        preview.time(start);
        for &position in &message.positions {
            preview.observe_version(version_at(position));
        }
        if let Some(attempt) = attempt {
            preview.observe_version(version_at(attempt.position));
        }
        out.push((message.positions[0], ctx.request(id, message, attempt)));
    }
    let passed = passed(&attempts);
    for (id, attempt) in &attempts {
        if answered.contains(id.as_str()) || !filter.selects(attempt.at_ms)? {
            continue;
        }
        if finalize || passed.contains(id.as_str()) {
            if !passed.contains(id.as_str()) {
                pending.forced += 1;
            }
            preview.time(attempt.at_ms);
            preview.observe_version(version_at(attempt.position));
            out.push((attempt.position, ctx.attempt(id, attempt)));
        } else {
            pending.pending_requests += 1;
            *pending_by.entry(attempt.anchor.clone()).or_default() += 1;
            units.pending(attempt.position);
        }
    }
    // A tool is published with the request of its message, never before it,
    // so a written tool always has its request; it follows its request into
    // whichever range holds the request's start.
    for (id, tool) in &tools {
        if !selected.contains_key(tool.message.as_str()) {
            continue;
        }
        if finalize || (tool.result.is_some() && published.contains(tool.message.as_str())) {
            if tool.result.is_none() {
                pending.forced += 1;
                pending.forced_tools += 1;
            }
            out.push((tool.position, ctx.tool(id, tool)));
        } else {
            pending.pending_tools += 1;
            units.pending(messages.get(&tool.message).map_or(tool.position, unit_of));
        }
    }
    let mut segments = BTreeMap::new();
    let mut calls = BTreeMap::new();
    compact::collect(
        &ctx,
        lines,
        &anchors,
        filter,
        &mut preview,
        &mut out,
        (&mut pending, &mut units, &mut pending_by),
        (&mut segments, &mut calls),
    )?;
    let compaction = lines.iter().any(|(_, record)| compact::is_call(record));
    let selected_messages: HashSet<&str> = selected.keys().copied().collect();
    let coverage = coverage::proofs(&coverage::Input {
        records: &records,
        anchors: &anchors,
        filter,
        messages: &messages,
        tools: &tools,
        selected: &selected_messages,
        published: &out,
        pending: &pending_by,
        compactions: compaction.then_some((&segments, &calls)),
        requests_after,
        compaction_log,
        held,
    })?
    .into_iter()
    .map(|(anchor, proof)| ctx.coverage(&anchor, proof))
    .collect();
    pending.tail_only = units.tail_only();
    out.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.ingest_event_id.cmp(&b.1.ingest_event_id))
    });
    let starts = selected
        .iter()
        .filter_map(|(id, start)| {
            let key = RecordKey::ClaudeTranscript(TranscriptRecord::Message((*id).to_owned()));
            Some((key.entity(run_id), (*start)?))
        })
        .collect();
    Ok(Parsed {
        preview,
        events: out.into_iter().map(|(_, event)| event).collect(),
        pending,
        starts,
        coverage,
    })
}

/// The attempts the harness has moved on from. It sends the requests of a
/// line one at a time, so once it writes the next one it no longer waits for
/// the attempt before: that attempt is complete, answered or not, though
/// nothing proves how it ended. The next request names the attempt as its
/// `base`, or starts a new chain without one. A request of another session
/// proves nothing: a fork copies an attempt that the parent session may
/// still answer in its own file.
fn passed(attempts: &HashMap<String, Attempt>) -> HashSet<&str> {
    let mut order: Vec<(&str, &Attempt)> = attempts
        .iter()
        .map(|(id, attempt)| (id.as_str(), attempt))
        .collect();
    order.sort_unstable_by_key(|(_, attempt)| attempt.position);
    let mut passed = HashSet::new();
    let mut last_of_line = HashMap::new();
    for (id, attempt) in order {
        let Some(session) = &attempt.anchor else {
            continue;
        };
        let before = last_of_line.insert((session, &attempt.agent, &attempt.query_source), id);
        let left = match attempt.base.as_deref() {
            Some(base) => attempts.get(base).and_then(|earlier| {
                (earlier.position < attempt.position && earlier.anchor.as_ref() == Some(session))
                    .then_some(base)
            }),
            None => before,
        };
        passed.extend(left);
    }
    passed
}

struct Context<'a> {
    run_id: &'a str,
    producer_instance_id: &'a str,
}

impl Context<'_> {
    fn provenance(
        &self,
        version: &str,
        anchor: Option<&PublicAnchor>,
        scope: MetricScope,
        gaps: &[&str],
    ) -> Provenance {
        Provenance {
            source: SOURCE_NAME.to_owned(),
            producer_instance_id: self.producer_instance_id.to_owned(),
            source_anchor: anchor.map(ToString::to_string),
            metric_mode: MetricMode::Delta,
            scope,
            completeness: if gaps.is_empty() {
                Completeness::Complete
            } else {
                Completeness::Partial
            },
            gap_reason: (!gaps.is_empty()).then(|| gaps.join(",")),
            adapter_version: version.to_owned(),
        }
    }

    /// The coverage proof of one session of the file.
    fn coverage(&self, anchor: &PublicAnchor, proof: CoverageProof) -> EventEnvelope {
        let digest = coverage_proof_digest(self.run_id, anchor.as_str(), &proof);
        let key = RecordKey::ClaudeTranscript(TranscriptRecord::Coverage {
            run: self.run_id.to_owned(),
            digest,
        });
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: None,
            run_id: self.run_id.to_owned(),
            recorded_at_ms: None,
            payload: EventPayload::TranscriptCoverage {
                proof,
                provenance: self.provenance(
                    COVERAGE_ADAPTER_VERSION,
                    Some(anchor),
                    MetricScope::RunSelf,
                    &[],
                ),
            },
        }
    }

    fn request(&self, id: &str, message: &Message, attempt: Option<&Attempt>) -> EventEnvelope {
        let key = RecordKey::ClaudeTranscript(TranscriptRecord::Message(id.to_owned()));
        let mut gaps = Vec::new();
        // `usage` is what the last terminal record discloses, each field it
        // states exact; `observed_usage` keeps what any record states at
        // least, field by field, when that is more. A usage object without
        // any value is no evidence of usage.
        let observed = message.observed.as_ref().filter(|o| states_any(o));
        let (usage, raw, observed_usage) = match observed {
            None => {
                gaps.push("missing_usage");
                (NormalizedUsage::default(), Value::Null, None)
            }
            Some(observed) => {
                let (stated, raw) = message
                    .terminal
                    .clone()
                    .unwrap_or((NormalizedUsage::default(), Value::Null));
                if !message.terminated {
                    gaps.push("missing_terminal_record");
                } else {
                    if !states_every_field(&stated, observed) {
                        gaps.push("missing_terminal_usage");
                    }
                    if states_less(&stated, observed) {
                        gaps.push("terminal_usage_conflict");
                    }
                }
                let more = (&stated != observed).then(|| Box::new(observed.clone()));
                (stated, raw, more)
            }
        };
        let started_at_ms = attempt.and_then(|a| a.at_ms);
        if started_at_ms.is_none() {
            gaps.push("missing_request_start");
        }
        if message.ended_at_ms.is_none() {
            gaps.push("missing_timestamp");
        }
        let latency = match (started_at_ms, message.ended_at_ms) {
            (Some(start), Some(end)) if end >= start => u64::try_from(end - start).ok(),
            _ => None,
        };
        let model = message
            .model
            .clone()
            .unwrap_or_else(|| "unknown".to_owned());
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: None,
            run_id: self.run_id.to_owned(),
            recorded_at_ms: message.ended_at_ms,
            payload: EventPayload::RequestCompleted {
                request_id: key.entity(self.run_id),
                native_message_id: Some(id.to_owned()),
                raw_model_id: model,
                effort: EffortTriple {
                    configured_effort: message.configured_effort.clone(),
                    requested_effort: attempt.and_then(|a| a.requested_effort.clone()),
                    reported_effort: None,
                },
                status: RunStatus::Succeeded,
                started_at_ms,
                ended_at_ms: message.ended_at_ms,
                request_latency_ms: latency,
                run_duration_ms: None,
                run_api_duration_ms: None,
                usage,
                observed_usage,
                raw_usage: (!raw.is_null()).then(|| Box::new(raw)),
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: self.provenance(
                    ADAPTER_VERSION,
                    message.anchor.as_ref(),
                    scope(message.sidechain),
                    &gaps,
                ),
            },
        }
    }

    fn attempt(&self, id: &str, attempt: &Attempt) -> EventEnvelope {
        let key = RecordKey::ClaudeTranscript(TranscriptRecord::Attempt(id.to_owned()));
        let model = attempt
            .model
            .clone()
            .unwrap_or_else(|| "unknown".to_owned());
        let mut gaps = vec!["missing_response"];
        if attempt.at_ms.is_none() {
            gaps.push("missing_timestamp");
        }
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(id.to_owned()),
            run_id: self.run_id.to_owned(),
            recorded_at_ms: attempt.at_ms,
            payload: EventPayload::RequestCompleted {
                request_id: key.entity(self.run_id),
                native_message_id: None,
                raw_model_id: model,
                effort: EffortTriple {
                    configured_effort: None,
                    requested_effort: attempt.requested_effort.clone(),
                    reported_effort: None,
                },
                status: RunStatus::Incomplete,
                started_at_ms: attempt.at_ms,
                ended_at_ms: None,
                request_latency_ms: None,
                run_duration_ms: None,
                run_api_duration_ms: None,
                usage: NormalizedUsage::default(),
                observed_usage: None,
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: self.provenance(
                    ADAPTER_VERSION,
                    attempt.anchor.as_ref(),
                    scope(attempt.sidechain),
                    &gaps,
                ),
            },
        }
    }

    fn tool(&self, id: &str, tool: &Tool) -> EventEnvelope {
        let key = RecordKey::ClaudeTranscript(TranscriptRecord::Tool(id.to_owned()));
        let request = RecordKey::ClaudeTranscript(TranscriptRecord::Message(tool.message.clone()));
        let (status, ended_at_ms, mut gaps) = match tool.result {
            Some((at, true)) => (ToolStatus::Failed, at, vec![]),
            Some((at, false)) => (ToolStatus::Succeeded, at, vec![]),
            None => (ToolStatus::Unknown, None, vec!["missing_tool_result"]),
        };
        if tool.result.is_some() && (tool.started_at_ms.is_none() || ended_at_ms.is_none()) {
            gaps.push("missing_timestamp");
        }
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(id.to_owned()),
            run_id: self.run_id.to_owned(),
            recorded_at_ms: ended_at_ms.or(tool.started_at_ms),
            payload: EventPayload::ToolCallCompleted {
                tool_call_id: key.entity(self.run_id),
                native_item_id: Some(id.to_owned()),
                request_id: Some(request.entity(self.run_id)),
                parent_tool_call_id: None,
                tool_name: tool.name.clone(),
                tool_category: "claude_tool".to_owned(),
                status,
                attempt_count: 1,
                started_at_ms: tool.started_at_ms,
                ended_at_ms,
                provenance: self.provenance(
                    ADAPTER_VERSION,
                    tool.anchor.as_ref(),
                    scope(tool.sidechain),
                    &gaps,
                ),
            },
        }
    }
}

fn scope(sidechain: bool) -> MetricScope {
    if sidechain {
        MetricScope::RunTree
    } else {
        MetricScope::RunSelf
    }
}
