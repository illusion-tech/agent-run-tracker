//! Claude Code 会话事件适配器（`adapter_version = "claude-code-session-events-0.1"`）。
//!
//! 契约见 `docs/sources/claude_code_session_events.md`：
//! - 输入是一页或多页会话事件，即 `list_events` 的返回结果按任意顺序拼成的一个文件；页与页
//!   之间的文字一律跳过。
//! - 单元是一轮对话：从上一条 `result` 之后到本轮 `result` 为止。没有 `result` 的一轮未结束，
//!   从不发布。
//! - 用量取 `result.modelUsage`（会话累计值）相邻两次的差值，每轮每个模型一条记录；差值无法
//!   由压缩或子代理解释时，只记该轮自己的 `result.usage`。
//! - 只读编号、时间、模型、计数、工具名和工具成败；事件里的对话内容从不进入记录或错误消息。

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde_json::Value;

use super::claude_transcript::Pending;
use super::parse_rfc3339_to_epoch_ms;
use crate::identity::{CLAUDE_EVENTS, PublicAnchor, RecordKey, SessionEventRecord};
use crate::schema::{
    Completeness, CostBasis, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload,
    MetricMode, MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
};

pub const SOURCE_NAME: &str = CLAUDE_EVENTS;
pub const ADAPTER_VERSION: &str = "claude-code-session-events-0.1";
/// The oldest Claude Code engine whose session events were measured.
pub const MIN_ENGINE: (u64, u64, u64) = (2, 1, 288);
/// The model name of a message that the harness wrote without a request.
const SYNTHETIC_MODEL: &str = "<synthetic>";

/// Which turns an import selects, by the time each turn started.
#[derive(Clone, Copy, Debug, Default)]
pub struct EventsFilter {
    /// The earliest start point selected, inclusive.
    pub since_ms: Option<i64>,
    /// The latest start point selected, inclusive.
    pub until_ms: Option<i64>,
}

impl EventsFilter {
    fn selects(&self, at: i64) -> bool {
        self.since_ms.is_none_or(|since| at >= since)
            && self.until_ms.is_none_or(|until| at <= until)
    }
}

/// What an import reports beside its records.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Diagnostics {
    /// When each ended turn of the file started, in Unix milliseconds: the
    /// start points that a range selects by. The start of an open turn is
    /// known only once the turn has ended.
    pub turn_starts_ms: Vec<i64>,
    /// Selected turns whose growth of the running totals has no explanation,
    /// so that only the turn's own usage was published.
    pub unreconciled_turns: usize,
    /// Selected turns whose requests are not all in the file, or do not add
    /// up to the input of the turn.
    pub unmatched_turns: usize,
    /// Growths of a model that no agent request of the turn names, which are
    /// no part of a Run's usage and were left out.
    pub auxiliary_totals: usize,
}

/// What one import of session events publishes, and what it leaves pending.
#[derive(Debug, Default)]
pub struct Parsed {
    pub preview: super::preview::Evidence,
    pub events: Vec<EventEnvelope>,
    pub pending: Pending,
    pub diagnostics: Diagnostics,
}

/// Token counts in the order input, cache reads, cache writes, output.
type Counts = [u64; 4];

/// The running total of one model since the session began.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Total {
    counts: Counts,
    thinking: Option<u64>,
    cost_usd: Option<f64>,
}

impl Total {
    fn is_zero(&self) -> bool {
        self.counts == [0; 4]
    }

    /// The growth since an earlier reading, or `None` when a count shrank.
    fn since(&self, earlier: &Self) -> Option<Self> {
        let mut counts = [0; 4];
        for (i, count) in counts.iter_mut().enumerate() {
            *count = self.counts[i].checked_sub(earlier.counts[i])?;
        }
        Some(Self {
            counts,
            thinking: match (self.thinking, earlier.thinking) {
                (Some(now), Some(then)) => now.checked_sub(then),
                _ => None,
            },
            cost_usd: match (self.cost_usd, earlier.cost_usd) {
                (Some(now), Some(then)) if now >= then => Some(rounded(now - then)),
                _ => None,
            },
        })
    }

    /// Two entries of one model, such as one per context window.
    fn join(&self, other: &Self) -> Self {
        Self {
            counts: sum(&self.counts, &other.counts),
            thinking: self
                .thinking
                .zip(other.thinking)
                .map(|(a, b)| a.saturating_add(b)),
            cost_usd: self.cost_usd.zip(other.cost_usd).map(|(a, b)| a + b),
        }
    }
}

/// The difference of two sums of prices, without the noise of the
/// subtraction: upstream states prices far above one nanodollar.
fn rounded(usd: f64) -> f64 {
    (usd * 1e9).round() / 1e9
}

fn sum(a: &Counts, b: &Counts) -> Counts {
    std::array::from_fn(|i| a[i].saturating_add(b[i]))
}

type Totals = BTreeMap<String, Total>;

/// The growth of every model, or `None` when any count shrank: the totals
/// then restarted, and the earlier reading is no baseline of the later one.
fn growth(now: &Totals, then: &Totals) -> Option<Totals> {
    if then
        .iter()
        .any(|(model, total)| !total.is_zero() && !now.contains_key(model))
    {
        return None;
    }
    let zero = Total {
        thinking: Some(0),
        cost_usd: Some(0.0),
        ..Total::default()
    };
    now.iter()
        .map(|(model, total)| {
            total
                .since(then.get(model).unwrap_or(&zero))
                .map(|grown| (model.clone(), grown))
        })
        .collect()
}

/// The `result` event that ends a turn.
#[derive(Clone, Debug, PartialEq)]
struct TurnEnd {
    uuid: String,
    duration_ms: i64,
    status: RunStatus,
    /// The usage of the main loop in this turn alone.
    own: Total,
    /// The running totals of the session, by model.
    totals: Totals,
    /// The messages that the turn began, when the engine lists them.
    messages: Vec<String>,
    spawned: u64,
}

#[derive(Clone, Debug, PartialEq)]
enum Kind {
    /// `system` / `init`: the engine and the model of the turn.
    Init {
        version: String,
        model: Option<String>,
    },
    /// The context was compacted, or a compaction was running.
    Compaction,
    /// One content block of a reply.
    Reply {
        message: String,
        model: Option<String>,
        /// Input, cache reads and cache writes, as the request states them.
        input: [u64; 3],
        tools: Vec<(String, String)>,
        subagent: bool,
    },
    /// The results of tool calls: the call and whether it failed.
    ToolResults(Vec<(String, bool)>),
    End(Box<TurnEnd>),
}

/// One event that the adapter reads, with what names it.
#[derive(Clone, Debug, PartialEq)]
struct Event {
    at_ms: i64,
    session: String,
    kind: Kind,
}

fn foreign(what: &str) -> String {
    format!("不是 Claude Code 会话事件页（{what}） (unsupported_session_events)")
}

fn invalid(what: &str) -> String {
    format!("`result` 事件缺少 `{what}` 或类型不符 (invalid_session_event)")
}

/// The model without the context-window suffix that `modelUsage` can add,
/// such as `[1m]`: the name its requests state.
fn model_name(key: &str) -> &str {
    match key.split_once('[') {
        Some((name, suffix)) if suffix.ends_with(']') && !name.is_empty() => name,
        _ => key,
    }
}

/// The version of an engine label: `2.1.357` of `2.1.357-ccs.sha027f81c6014b`.
fn engine(label: &str) -> &str {
    label.split_once('-').map_or(label, |(version, _)| version)
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|t| !t.is_empty())
}

fn count(value: &Value, key: &str) -> Option<u64> {
    value.get(key).and_then(Value::as_u64)
}

/// The pages of a file, in the order of their first event. Text around a
/// page, such as the tag that wraps the events of another session, is
/// skipped.
fn read_pages(raw: &str) -> Result<Vec<Vec<Value>>, String> {
    let mut pages = Vec::new();
    let mut rest = raw;
    while let Some(at) = page_start(rest) {
        let mut stream = serde_json::Deserializer::from_str(&rest[at..]).into_iter::<Value>();
        let mut page = match stream.next() {
            Some(Ok(page)) => page,
            // The parser's own message can quote the text it stopped at.
            _ => {
                return Err(format!(
                    "第 {} 页事件不是完整的 JSON，可能被截断 (invalid_json)",
                    pages.len() + 1
                ));
            }
        };
        rest = &rest[at + stream.byte_offset()..];
        let events = page.get_mut("ccr").and_then(|ccr| ccr.get_mut("data"));
        let Some(Value::Array(events)) = events.map(Value::take) else {
            return Err(foreign("缺少 ccr.data"));
        };
        pages.push(events);
    }
    if pages.is_empty() && !raw.trim().is_empty() {
        return Err(foreign("没有以 ccr 开头的页"));
    }
    Ok(pages)
}

/// Where the next page starts: an object whose first key is `ccr`.
fn page_start(text: &str) -> Option<usize> {
    text.match_indices('{')
        .map(|(at, _)| at)
        .find(|at| text[at + 1..].trim_start().starts_with("\"ccr\""))
}

fn created_at(event: &Value) -> Result<i64, String> {
    text(event, "created_at")
        .and_then(parse_rfc3339_to_epoch_ms)
        .ok_or_else(|| foreign("事件缺少 created_at"))
}

/// Every event that the adapter reads, in time order, each once.
fn read_events(raw: &str) -> Result<Vec<Event>, String> {
    let mut pages = Vec::new();
    for page in read_pages(raw)? {
        let mut events = Vec::with_capacity(page.len());
        for event in &page {
            events.push((created_at(event)?, event_of(event)?));
        }
        pages.push(events);
    }
    pages.sort_by_key(|page| page.first().map(|(at, _)| *at));
    let mut seen: HashMap<String, Event> = HashMap::new();
    let mut events = Vec::new();
    for (at_ms, event) in pages.into_iter().flatten() {
        let Some((uuid, session, kind)) = event else {
            continue;
        };
        let event = Event {
            at_ms,
            session,
            kind,
        };
        // Pages can overlap. An event is one event wherever it is read.
        match seen.get(&uuid) {
            Some(first) if *first == event => {}
            Some(_) => {
                return Err("两页事件以同一编号记载了不同内容 (conflicting_record)".into());
            }
            None => {
                seen.insert(uuid, event.clone());
                events.push(event);
            }
        }
    }
    // Stable, so that events of one millisecond keep the order of their page.
    events.sort_by_key(|event| event.at_ms);
    Ok(events)
}

/// What the adapter reads of one event: its ID, its session and its kind.
/// `None` for an event it does not read.
fn event_of(event: &Value) -> Result<Option<(String, String, Kind)>, String> {
    let read = |name: &str| {
        let outer = event.get(name)?;
        let body = outer.get("internal_anthropic_catchall")?;
        Some((text(outer, "uuid")?, text(body, "session_id")?, body))
    };
    let (found, kind) = if let Some((uuid, session, body)) = read("system") {
        let kind = match text(body, "subtype") {
            Some("init") => text(body, "claude_code_version").map(|version| Kind::Init {
                version: engine(version).to_owned(),
                model: text(body, "model").map(|m| model_name(m).to_owned()),
            }),
            Some("compact_boundary") => Some(Kind::Compaction),
            Some("status") if text(body, "status") == Some("compacting") => Some(Kind::Compaction),
            _ => None,
        };
        ((uuid, session), kind)
    } else if let Some((uuid, session, body)) = read("assistant") {
        ((uuid, session), reply(body))
    } else if let Some((uuid, session, body)) = read("user") {
        let results: Vec<_> = blocks(body, "tool_result")
            .filter_map(|block| {
                let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
                Some((text(block, "tool_use_id")?.to_owned(), failed))
            })
            .collect();
        let kind = (!results.is_empty()).then_some(Kind::ToolResults(results));
        ((uuid, session), kind)
    } else if event.get("result").is_some() {
        let (uuid, session, body) = read("result").ok_or_else(|| invalid("uuid / session_id"))?;
        let end = turn_end(uuid, body)?;
        ((uuid, session), Some(Kind::End(Box::new(end))))
    } else {
        return Ok(None);
    };
    Ok(kind.map(|kind| (found.0.to_owned(), found.1.to_owned(), kind)))
}

fn blocks<'a>(body: &'a Value, kind: &'a str) -> impl Iterator<Item = &'a Value> {
    body.get("message")
        .and_then(|message| message.get("content"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(move |block| text(block, "type") == Some(kind))
}

fn reply(body: &Value) -> Option<Kind> {
    let message = body.get("message")?;
    let model = text(message, "model");
    if model == Some(SYNTHETIC_MODEL) {
        return None;
    }
    let usage = message.get("usage").unwrap_or(&Value::Null);
    Some(Kind::Reply {
        message: text(message, "id")?.to_owned(),
        model: model.map(|m| model_name(m).to_owned()),
        input: [
            "input_tokens",
            "cache_read_input_tokens",
            "cache_creation_input_tokens",
        ]
        .map(|key| count(usage, key).unwrap_or(0)),
        tools: blocks(body, "tool_use")
            .filter_map(|block| {
                Some((
                    text(block, "id")?.to_owned(),
                    text(block, "name").unwrap_or("unknown").to_owned(),
                ))
            })
            .collect(),
        subagent: text(body, "parent_tool_use_id").is_some(),
    })
}

fn turn_end(uuid: &str, body: &Value) -> Result<TurnEnd, String> {
    let usage = body.get("usage").ok_or_else(|| invalid("usage"))?;
    let own = |key: &str| count(usage, key).ok_or_else(|| invalid(key));
    let own = Total {
        counts: [
            own("input_tokens")?,
            own("cache_read_input_tokens")?,
            own("cache_creation_input_tokens")?,
            own("output_tokens")?,
        ],
        thinking: usage
            .get("output_tokens_details")
            .and_then(|details| count(details, "thinking_tokens")),
        cost_usd: None,
    };
    let mut totals = Totals::new();
    for (key, stated) in body
        .get("modelUsage")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid("modelUsage"))?
    {
        let field = |name: &str| count(stated, name).ok_or_else(|| invalid(name));
        let total = Total {
            counts: [
                field("inputTokens")?,
                field("cacheReadInputTokens")?,
                field("cacheCreationInputTokens")?,
                field("outputTokens")?,
            ],
            thinking: count(stated, "thinkingTokens"),
            // Upstream estimates the cost from list prices. A price of any
            // other basis is not the estimate that this source publishes.
            cost_usd: stated
                .get("costUSD")
                .and_then(Value::as_f64)
                .filter(|cost| cost.is_finite() && *cost >= 0.0)
                .filter(|_| text(stated, "costBasis").is_none_or(|basis| basis == "list")),
        };
        totals
            .entry(model_name(key).to_owned())
            .and_modify(|seen| *seen = seen.join(&total))
            .or_insert(total);
    }
    let aborted = matches!(
        text(body, "terminal_reason"),
        Some("aborted_streaming" | "aborted_tools")
    );
    let succeeded = text(body, "subtype") == Some("success")
        && body.get("is_error").and_then(Value::as_bool) != Some(true);
    Ok(TurnEnd {
        uuid: uuid.to_owned(),
        duration_ms: count(body, "duration_ms")
            .and_then(|ms| i64::try_from(ms).ok())
            .ok_or_else(|| invalid("duration_ms"))?,
        status: if aborted {
            RunStatus::Cancelled
        } else if succeeded {
            RunStatus::Succeeded
        } else {
            RunStatus::Failed
        },
        own,
        totals,
        messages: body
            .get("begun_message_ids")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        spawned: body
            .get("subagent_stats")
            .and_then(|stats| count(stats, "spawned"))
            .unwrap_or(0),
    })
}

/// What the running totals were before a turn.
enum Baseline {
    /// Nothing in the file states them: it does not reach back that far.
    Missing,
    Known(Totals),
}

/// How the running totals of the session grew in a turn.
enum Growth {
    By(Totals),
    /// The file does not hold the reading before the turn.
    NoBaseline,
    /// The totals restarted, and nothing states from what value.
    Restarted,
    /// The result states no totals, as after a crash.
    Unstated,
}

/// The events between two results.
#[derive(Default)]
struct Window<'a> {
    /// When its first request or `init` was written.
    began_ms: Option<i64>,
    versions: Vec<&'a str>,
    /// The model that `init` names.
    init_model: Option<&'a str>,
    compacted: bool,
    /// Input, cache reads and cache writes of each main-loop message.
    messages: BTreeMap<&'a str, [u64; 3]>,
    /// Models of main-loop requests, and of subagent requests.
    main: BTreeSet<&'a str>,
    subagents: BTreeSet<&'a str>,
    subagent_replies: bool,
    tools: BTreeMap<&'a str, Tool<'a>>,
}

struct Tool<'a> {
    name: &'a str,
    started_at_ms: i64,
    subagent: bool,
    result: Option<(i64, bool)>,
}

impl<'a> Window<'a> {
    fn push(&mut self, event: &'a Event) {
        match &event.kind {
            Kind::Init { version, model } => {
                self.began_ms.get_or_insert(event.at_ms);
                self.versions.push(version);
                self.init_model = model.as_deref();
            }
            Kind::Compaction => self.compacted = true,
            Kind::Reply {
                message,
                model,
                input,
                tools,
                subagent,
            } => {
                self.began_ms.get_or_insert(event.at_ms);
                let models = if *subagent {
                    self.subagent_replies = true;
                    &mut self.subagents
                } else {
                    self.messages.insert(message, *input);
                    &mut self.main
                };
                models.extend(model.as_deref());
                for (id, name) in tools {
                    self.tools.entry(id).or_insert(Tool {
                        name,
                        started_at_ms: event.at_ms,
                        subagent: *subagent,
                        result: None,
                    });
                }
            }
            Kind::ToolResults(results) => {
                for (id, failed) in results {
                    if let Some(tool) = self.tools.get_mut(id.as_str())
                        && tool.result.is_none()
                    {
                        tool.result = Some((event.at_ms, *failed));
                    }
                }
            }
            Kind::End(_) => {}
        }
    }

    /// The models of the main loop. A turn that only compacted the context
    /// sent no request that an event shows; its model is the one of `init`.
    fn main_models(&self) -> BTreeSet<&'a str> {
        if self.main.is_empty() && self.compacted {
            self.init_model.into_iter().collect()
        } else {
            self.main.clone()
        }
    }

    /// Whether the requests that the turn lists are all here and add up to
    /// its input. A turn that lists none is not checked.
    fn matches(&self, end: &TurnEnd) -> bool {
        let mut input = [0u64; 3];
        for message in &end.messages {
            let Some(stated) = self.messages.get(message.as_str()) else {
                return false;
            };
            for (total, count) in input.iter_mut().zip(stated) {
                *total = total.saturating_add(*count);
            }
        }
        end.messages.is_empty() || input == end.own.counts[..3]
    }
}

/// What one turn publishes for one model.
struct Reading {
    model: String,
    /// `None` when the turn states no usage.
    total: Option<Total>,
    gap: Option<&'static str>,
}

/// Parse the events of one session.
///
/// # Errors
/// Fails before writes when the file holds something other than event pages,
/// a page that was cut off, an engine older than [`MIN_ENGINE`], several
/// sessions and no `--source-anchor`, two different events under one ID, a
/// range that ends before it starts, or a selected turn whose usage cannot be
/// told from that of the turns before it.
pub fn parse(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    raw: &str,
    filter: &EventsFilter,
) -> Result<Parsed, String> {
    super::claude_transcript::check_range(filter.since_ms, filter.until_ms)?;
    let mut events = read_events(raw)?;
    let Some(session) = session_of(&events, source_anchor)? else {
        return Ok(Parsed::default());
    };
    events.retain(|event| event.session == session);
    check_engine(&events)?;

    let anchor = PublicAnchor::derive(SOURCE_NAME, &session);
    let ctx = Context {
        run_id,
        producer_instance_id,
        anchor: &anchor,
    };
    let mut parsed = Parsed::default();
    let mut baseline = Baseline::Missing;
    let mut window = Window::default();
    for event in &events {
        let Kind::End(end) = &event.kind else {
            window.push(event);
            continue;
        };
        let turn = std::mem::take(&mut window);
        let growth = grown(&mut baseline, &turn, end);
        if !holds_work(&turn, end, &growth) {
            continue;
        }
        let started_at_ms = event.at_ms.saturating_sub(end.duration_ms);
        parsed.diagnostics.turn_starts_ms.push(started_at_ms);
        if !filter.selects(started_at_ms) {
            continue;
        }
        let readings = readings(&turn, end, growth, &mut parsed.diagnostics)?;
        if !turn.matches(end) {
            parsed.diagnostics.unmatched_turns += 1;
        }
        for version in &turn.versions {
            parsed.preview.observe_version(Some(version));
        }
        parsed.preview.time(Some(started_at_ms));
        // The usage of a turn includes its subagents, which can be the work
        // of child Runs.
        let scope = scope(end.spawned > 0 || turn.subagent_replies);
        for reading in readings {
            parsed
                .events
                .push(ctx.turn(end, (started_at_ms, event.at_ms), scope, reading));
        }
        for (id, tool) in &turn.tools {
            parsed.events.push(ctx.tool(id, tool));
        }
    }
    // What follows the last result is a turn that has not ended. Its own
    // usage does not exist yet, so nothing of it is published.
    if window.began_ms.is_some_and(|at| filter.selects(at)) {
        parsed.pending = Pending {
            pending_requests: window.messages.len().max(1),
            pending_tools: window.tools.len(),
            tail_only: true,
            forced: 0,
        };
    }
    Ok(parsed)
}

/// The session to import: the one named, or the only one of the file.
fn session_of(events: &[Event], source_anchor: Option<&str>) -> Result<Option<String>, String> {
    let sessions: BTreeSet<&str> = events.iter().map(|e| e.session.as_str()).collect();
    match source_anchor {
        Some(explicit) if !sessions.is_empty() && !sessions.contains(explicit) => {
            Err("--source-anchor 与事件中的任何会话 ID 都不一致 (source_anchor_mismatch)".into())
        }
        Some(explicit) => Ok(Some(explicit.to_owned())),
        None if sessions.len() > 1 => Err(format!(
            "文件包含 {} 个会话，请用 --source-anchor 指定要导入的 session_id (multiple_source_anchors)",
            sessions.len()
        )),
        None => Ok(sessions.into_iter().next().map(str::to_owned)),
    }
}

fn check_engine(events: &[Event]) -> Result<(), String> {
    let mut stated = false;
    for event in events {
        let Kind::Init { version, .. } = &event.kind else {
            continue;
        };
        stated = true;
        if crate::schema::engine_version(version).is_none_or(|v| v < MIN_ENGINE) {
            let (a, b, c) = MIN_ENGINE;
            return Err(format!(
                "会话事件由不受支持的 Claude Code 引擎写出，支持范围从 {a}.{b}.{c} 起 (unsupported_engine_version)"
            ));
        }
    }
    if !stated && events.iter().any(|e| matches!(e.kind, Kind::End(_))) {
        return Err(
            "事件中没有 `init`，无法确认 Claude Code 引擎版本，请多读一页 (missing_engine_version)"
                .into(),
        );
    }
    Ok(())
}

/// How the totals grew in a turn, moving the baseline to its end.
fn grown(baseline: &mut Baseline, turn: &Window<'_>, end: &TurnEnd) -> Growth {
    let empty = end.totals.values().all(Total::is_zero);
    if empty && end.status != RunStatus::Succeeded {
        return Growth::Unstated;
    }
    let main = turn.main_models();
    // Totals that equal the turn's own usage count nothing from before it.
    let from_zero = !end.own.is_zero() && counts_of(&end.totals, &main) == end.own.counts;
    let previous = std::mem::replace(baseline, Baseline::Known(end.totals.clone()));
    let since = match &previous {
        Baseline::Known(then) => growth(&end.totals, then),
        Baseline::Missing => None,
    };
    match (since, previous) {
        // The totals restarted, even where none of them shrank.
        (Some(by), _) if !from_zero || counts_of(&by, &main) == end.own.counts => Growth::By(by),
        // A session begins with a result that states no usage at all.
        _ if empty || from_zero => {
            growth(&end.totals, &Totals::new()).map_or(Growth::Restarted, Growth::By)
        }
        (_, Baseline::Missing) => Growth::NoBaseline,
        (_, Baseline::Known(_)) => Growth::Restarted,
    }
}

/// The counts of `models` together.
fn counts_of(totals: &Totals, models: &BTreeSet<&str>) -> Counts {
    totals
        .iter()
        .filter(|(model, _)| models.contains(model.as_str()))
        .fold([0; 4], |total, (_, t)| sum(&total, &t.counts))
}

/// Whether anything of a Run happened before this result. The engine also
/// writes results that end no turn, such as when it starts.
fn holds_work(turn: &Window<'_>, end: &TurnEnd, growth: &Growth) -> bool {
    !end.own.is_zero()
        || !turn.main.is_empty()
        || !turn.subagents.is_empty()
        || (turn.compacted && !matches!(growth, Growth::By(by) if by.values().all(Total::is_zero)))
}

/// What a selected turn publishes, per model.
fn readings(
    turn: &Window<'_>,
    end: &TurnEnd,
    growth: Growth,
    diagnostics: &mut Diagnostics,
) -> Result<Vec<Reading>, String> {
    let main = turn.main_models();
    // The one model of the main loop, when its requests name exactly one.
    let single = || {
        let mut names = main.iter();
        match (names.next(), names.next()) {
            (Some(name), None) => (*name).to_owned(),
            _ => crate::model::UNKNOWN.to_owned(),
        }
    };
    let unstated = || {
        vec![Reading {
            model: single(),
            total: None,
            gap: Some("missing_usage"),
        }]
    };
    let by = match growth {
        Growth::By(by) => by,
        Growth::NoBaseline => {
            return Err(
                "选中的首轮缺少之前的累计用量，请再向前读一页事件，或用 --since-ms 从下一轮开始 (missing_turn_baseline)"
                    .into(),
            );
        }
        Growth::Unstated => return Ok(unstated()),
        Growth::Restarted => {
            diagnostics.unreconciled_turns += 1;
            return Ok(own_usage(end, single()));
        }
    };
    let main_total = counts_of(&by, &main);
    let less = main_total
        .iter()
        .zip(end.own.counts)
        .any(|(total, own)| *total < own);
    if !main.is_empty() && less {
        return Err(
            "选中的一轮自身用量超过了会话累计值的增量，事件不完整或含义已变化 (turn_usage_mismatch)"
                .into(),
        );
    }
    // A compaction and a subagent add usage that the turn's own leaves out.
    // Any other excess can belong to a turn that the file does not hold.
    let explained = turn.compacted || turn.subagent_replies || end.spawned > 0;
    if less || (main_total != end.own.counts && !explained) {
        diagnostics.unreconciled_turns += 1;
        return Ok(own_usage(end, single()));
    }
    let mut out = Vec::new();
    for (model, total) in by {
        if total.is_zero() {
            continue;
        }
        if main.contains(model.as_str()) || turn.subagents.contains(model.as_str()) {
            out.push(Reading {
                model,
                total: Some(total),
                gap: None,
            });
        } else {
            diagnostics.auxiliary_totals += 1;
        }
    }
    // Requests were sent, but the engine counted none of them.
    Ok(if out.is_empty() { unstated() } else { out })
}

/// Only what the turn states for its own main loop.
fn own_usage(end: &TurnEnd, model: String) -> Vec<Reading> {
    vec![Reading {
        model,
        total: (!end.own.is_zero()).then_some(end.own),
        gap: Some("unreconciled_turn"),
    }]
}

fn scope(subagent: bool) -> MetricScope {
    if subagent {
        MetricScope::RunTree
    } else {
        MetricScope::RunSelf
    }
}

struct Context<'a> {
    run_id: &'a str,
    producer_instance_id: &'a str,
    anchor: &'a PublicAnchor,
}

impl Context<'_> {
    fn provenance(&self, scope: MetricScope, gap: Option<&str>) -> Provenance {
        Provenance {
            source: SOURCE_NAME.to_owned(),
            producer_instance_id: self.producer_instance_id.to_owned(),
            source_anchor: Some(self.anchor.to_string()),
            metric_mode: MetricMode::Delta,
            scope,
            completeness: if gap.is_none() {
                Completeness::Complete
            } else {
                Completeness::Partial
            },
            gap_reason: gap.map(str::to_owned),
            adapter_version: ADAPTER_VERSION.to_owned(),
        }
    }

    fn turn(
        &self,
        end: &TurnEnd,
        (started_at_ms, ended_at_ms): (i64, i64),
        scope: MetricScope,
        reading: Reading,
    ) -> EventEnvelope {
        let key = RecordKey::ClaudeEvents(SessionEventRecord::Turn {
            result: end.uuid.clone(),
            model: reading.model.clone(),
        });
        let usage = reading
            .total
            .map(|total| {
                let [input, cache_read, cache_write, output] = total.counts;
                NormalizedUsage {
                    input_tokens: None,
                    uncached_input_tokens: Some(input),
                    cache_read_input_tokens: Some(cache_read),
                    cache_write_input_tokens: Some(cache_write),
                    output_tokens: Some(output),
                    reasoning_output_tokens: total.thinking,
                }
            })
            .unwrap_or_default();
        let raw_usage = reading.total.map(|total| {
            let [input, cache_read, cache_write, output] = total.counts;
            Box::new(serde_json::json!({
                "input_tokens": input,
                "cache_read_input_tokens": cache_read,
                "cache_creation_input_tokens": cache_write,
                "output_tokens": output,
                "thinking_tokens": total.thinking,
            }))
        });
        let cost_usd = reading.total.and_then(|total| total.cost_usd);
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(end.uuid.clone()),
            run_id: self.run_id.to_owned(),
            recorded_at_ms: Some(ended_at_ms),
            payload: EventPayload::RequestCompleted {
                request_id: key.entity(self.run_id),
                native_message_id: None,
                raw_model_id: reading.model,
                effort: EffortTriple::default(),
                status: end.status,
                started_at_ms: Some(started_at_ms),
                ended_at_ms: Some(ended_at_ms),
                request_latency_ms: None,
                run_duration_ms: None,
                run_api_duration_ms: None,
                usage,
                observed_usage: None,
                raw_usage,
                cost_basis: cost_usd.map(|_| CostBasis::SdkEstimated),
                cost_usd,
                counter_stream: None,
                provenance: self.provenance(scope, reading.gap),
            },
        }
    }

    fn tool(&self, id: &str, tool: &Tool<'_>) -> EventEnvelope {
        let key = RecordKey::ClaudeEvents(SessionEventRecord::Tool(id.to_owned()));
        let (status, ended_at_ms, gap) = match tool.result {
            Some((at, true)) => (ToolStatus::Failed, Some(at), None),
            Some((at, false)) => (ToolStatus::Succeeded, Some(at), None),
            None => (ToolStatus::Unknown, None, Some("missing_tool_result")),
        };
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(id.to_owned()),
            run_id: self.run_id.to_owned(),
            recorded_at_ms: Some(ended_at_ms.unwrap_or(tool.started_at_ms)),
            payload: EventPayload::ToolCallCompleted {
                tool_call_id: key.entity(self.run_id),
                native_item_id: Some(id.to_owned()),
                request_id: None,
                parent_tool_call_id: None,
                tool_name: tool.name.to_owned(),
                tool_category: "claude_tool".to_owned(),
                status,
                attempt_count: 1,
                started_at_ms: Some(tool.started_at_ms),
                ended_at_ms,
                provenance: self.provenance(scope(tool.subagent), gap),
            },
        }
    }
}
