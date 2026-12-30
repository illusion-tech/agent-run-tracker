//! Claude Code 会话事件适配器（`adapter_version = "claude-code-session-events-0.1"`）。
//!
//! 契约见 `docs/sources/claude_code_session_events.md`：
//! - 输入是一页或多页会话事件，即 `list_events` 的返回结果按任意顺序拼成的一个文件；页与页
//!   之间的文字一律跳过。有共同事件的两页才算相连，只有相连的页能证明两条 `result` 相邻。
//! - 单元是一轮对话：从 `init` 到本轮 `result` 为止。没有 `result` 的一轮未结束，从不发布。
//! - 消息、工具和子代理是否属于一轮，只看 `result` 列出的消息。旧引擎不列消息，这样的一轮只
//!   发布 `result` 自己写明的用量，不发布工具调用。
//! - 用量取 `result.modelUsage`（会话累计值）相邻两次的差值，每轮每个模型一条记录；差值不能
//!   证明全属本轮时，只记该轮自己的 `result.usage`。压缩和子代理使差值超过 `result.usage` 时，
//!   差值可能混入同一模型的辅助调用，因此只作为上游原值写进 `raw_usage`，已证明的
//!   `result.usage` 写进 `observed_usage`，作为下限。一轮的记录只取决于上游事件，与文件里还有
//!   哪些页无关。
//! - 只读编号、时间、模型、计数、工具名和工具成败；事件里的对话内容从不进入记录或错误消息。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use serde_json::Value;

use super::claude_transcript::Pending;
use super::parse_rfc3339_to_epoch_ms;
use crate::identity::{CLAUDE_EVENTS, PublicAnchor, RecordKey, SessionEventRecord};
use crate::schema::{
    Completeness, CostBasis, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload,
    MetricMode, MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
    UNSEPARATED_TURN_USAGE,
};

pub const SOURCE_NAME: &str = CLAUDE_EVENTS;
pub const ADAPTER_VERSION: &str = "claude-code-session-events-0.1";
/// The oldest Claude Code engine whose session events were measured.
pub const MIN_ENGINE: (u64, u64, u64) = (2, 1, 287);
/// The model name of a message that the harness wrote without a request.
const SYNTHETIC_MODEL: &str = "<synthetic>";
/// More than the platform takes to receive an event. 60 ms were measured.
const RECEIPT_MS: i64 = 1_000;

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
    /// Selected turns whose growth of the running totals is not proven to be
    /// theirs, so that only the turn's own usage was published.
    pub unreconciled_turns: usize,
    /// Selected turns whose requests are not proven to be the ones in the file:
    /// the turn lists others or none, or they do not add up to its input. Only
    /// the turn's own usage was published.
    pub unmatched_turns: usize,
    /// Turns of the range that the engine never ended, as after a crash.
    /// Nothing of them is published.
    pub interrupted_turns: usize,
    /// Growths of a model that no agent request of the turn names, which are
    /// no part of a Run's usage and were left out.
    pub auxiliary_totals: usize,
}

/// One turn of a file, for a caller that has yet to choose a range.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct TurnSpan {
    /// The start point of the turn; `None` while it is open.
    pub started_at_ms: Option<i64>,
    /// When the turn ended; `None` while it is open.
    pub ended_at_ms: Option<i64>,
    /// The code with which an import that selects the turn fails.
    pub refusal: Option<String>,
}

/// The turns that ran in a time range, and how to select them.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Turns {
    pub turns: Vec<TurnSpan>,
    /// The bounds that select these turns in an import. The lower one lies
    /// after the start of the turn before them and stays the same while later
    /// turns end. Without an upper bound, the last of them is open or no end
    /// of the time was given.
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
    /// While the pages do not reach back to the first of these turns: the
    /// `before_id` of the page to read next, which then shares an event with
    /// the pages at hand. The turns and the bounds are not final before it is
    /// `None`.
    pub read_before_id: Option<String>,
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
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Serialize)]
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
    /// The messages of the main loop that the turn began. Older engines do not
    /// list them.
    messages: BTreeSet<String>,
    spawned: u64,
    /// The engine writes a result when it starts, too: it ends no turn, and
    /// restates the totals of the session.
    marker: bool,
}

impl TurnEnd {
    /// Whether the turn made requests that it does not list. Then nothing
    /// proves which messages are its own: an `init` close to its start, and
    /// messages with the same counts, can be those of the turn before.
    fn unlisted(&self) -> bool {
        self.messages.is_empty() && !self.own.is_zero()
    }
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
        /// The call that launched the subagent whose reply this is.
        parent: Option<String>,
    },
    /// The results of tool calls: the call and whether it failed.
    ToolResults(Vec<(String, bool)>),
    End(Box<TurnEnd>),
}

/// One event that the adapter reads, with what names it.
#[derive(Clone, Debug, PartialEq)]
struct Event {
    at_ms: i64,
    /// The rest of its time below a millisecond, in nanoseconds. It orders
    /// events and is never published.
    sub_ms: u32,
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

/// One event of a page, by its ID.
struct Entry {
    id: String,
    /// The time of the event, as [`Event`] holds it. `None` when the page does
    /// not hold the event: the tool can leave one out and still name it as the
    /// first or the last of the page.
    at: Option<(i64, u32)>,
    /// The event, when the adapter reads its kind.
    event: Option<Event>,
}

/// One page of events.
struct Page {
    /// All its events, in the order in which they happened.
    entries: Vec<Entry>,
    /// Whether older events remain.
    more: bool,
}

/// Pages that share events, joined: nothing is missing between two events of
/// one stretch.
struct Stretch {
    /// When the first event happened, also when the adapter does not read it.
    first_at: (i64, u32),
    /// The events that the adapter reads. A page can hold none of them.
    events: Vec<Event>,
    /// The `before_id` of the page before it.
    read_before_id: Option<String>,
}

/// The pages of a file. Text around a page, such as the tag that wraps the
/// events of another session, is skipped.
fn read_pages(raw: &str) -> Result<Vec<Value>, String> {
    let mut pages = Vec::new();
    collect_pages(raw, &mut pages)?;
    if pages.is_empty() && !raw.trim().is_empty() {
        return Err(foreign("没有以 ccr 开头的页"));
    }
    Ok(pages)
}

fn collect_pages(raw: &str, pages: &mut Vec<Value>) -> Result<(), String> {
    let mut rest = raw;
    while let Some(at) = object_start(rest) {
        let mut stream = serde_json::Deserializer::from_str(&rest[at..]).into_iter::<Value>();
        // The parser's own message can quote the text it stopped at.
        let Some(Ok(object)) = stream.next() else {
            return Err(format!(
                "第 {} 页事件不是完整的 JSON，可能被截断 (invalid_json)",
                pages.len() + 1
            ));
        };
        rest = &rest[at + stream.byte_offset()..];
        if object.get("ccr").is_some() {
            pages.push(object);
        } else if let Some(text) = text(&object, "text") {
            // A harness can save a result as content blocks, whose text holds
            // the page.
            collect_pages(text, pages)?;
        }
    }
    Ok(())
}

/// Where the next page or content block starts: an object whose first key is
/// `ccr`, or `type` or `text`.
fn object_start(text: &str) -> Option<usize> {
    text.match_indices('{').map(|(at, _)| at).find(|at| {
        let first = text[at + 1..].trim_start();
        ["\"ccr\"", "\"type\"", "\"text\""]
            .iter()
            .any(|key| first.starts_with(key))
    })
}

/// The time of an event: milliseconds, and the nanoseconds below them.
fn created_at(event: &Value) -> Result<(i64, u32), String> {
    text(event, "created_at")
        .and_then(|at| Some((parse_rfc3339_to_epoch_ms(at)?, sub_ms(at))))
        .ok_or_else(|| foreign("事件缺少 created_at"))
}

fn sub_ms(at: &str) -> u32 {
    let fraction = at.split_once('.').map_or("", |(_, fraction)| fraction);
    let digits = fraction.bytes().take_while(u8::is_ascii_digit);
    digits
        .chain(std::iter::repeat(b'0'))
        .skip(3)
        .take(6)
        .fold(0, |sum, digit| sum * 10 + u32::from(digit - b'0'))
}

/// The ID of any event, also of one that the adapter does not read.
fn event_id(event: &Value) -> Option<&str> {
    event.as_object()?.values().find_map(|outer| {
        text(outer, "uuid").or_else(|| text(outer.get("internal_anthropic_catchall")?, "uuid"))
    })
}

fn page_of(page: &Value) -> Result<Page, String> {
    let ccr = &page["ccr"];
    let Some(data) = ccr.get("data").and_then(Value::as_array) else {
        return Err(foreign("缺少 ccr.data"));
    };
    let mut entries = Vec::with_capacity(data.len() + 2);
    for event in data {
        let (at_ms, sub_ms) = created_at(event)?;
        let read = event_of(event)?;
        if let Some(id) = event_id(event) {
            entries.push(Entry {
                id: id.to_owned(),
                at: Some((at_ms, sub_ms)),
                event: read.map(|(session, kind)| Event {
                    at_ms,
                    sub_ms,
                    session,
                    kind,
                }),
            });
        }
    }
    let hidden = |id: &str| Entry {
        id: id.to_owned(),
        at: None,
        event: None,
    };
    if let Some(id) = text(ccr, "first_id")
        && entries.first().is_none_or(|first| first.id != id)
    {
        entries.insert(0, hidden(id));
    }
    if let Some(id) = text(ccr, "last_id")
        && entries.last().is_none_or(|last| last.id != id)
    {
        entries.push(hidden(id));
    }
    Ok(Page {
        entries,
        more: ccr.get("has_more").and_then(Value::as_bool) == Some(true),
    })
}

/// Join pages that connect into one sequence. A page is a run of events in
/// the order of the platform, so the events that two pages share place all
/// others, also those of one time.
fn join(pages: &mut Vec<Page>) -> Vec<Entry> {
    let mut joined: Vec<Entry> = Vec::new();
    let mut known: HashSet<String> = HashSet::new();
    while !pages.is_empty() {
        let next = pages
            .iter()
            .position(|page| page.entries.iter().any(|entry| known.contains(&entry.id)))
            .unwrap_or(0);
        let page = pages.swap_remove(next);
        let position = |joined: &[Entry], id: &str| joined.iter().rposition(|e| e.id == id);
        let mut at = page
            .entries
            .iter()
            .find(|entry| known.contains(&entry.id))
            .and_then(|entry| position(&joined, &entry.id))
            .unwrap_or(joined.len());
        for entry in page.entries {
            if known.contains(&entry.id) {
                at = position(&joined, &entry.id).map_or(at, |found| found + 1);
            } else {
                known.insert(entry.id.clone());
                joined.insert(at, entry);
                at += 1;
            }
        }
    }
    joined
}

/// The stretches of a file in time order, each with every event that the
/// adapter reads, once.
fn read_stretches(raw: &str) -> Result<Vec<Stretch>, String> {
    let mut groups: Vec<(HashSet<String>, Vec<Page>)> = Vec::new();
    let mut seen: HashMap<String, Event> = HashMap::new();
    for page in read_pages(raw)? {
        let page = page_of(&page)?;
        // Pages can overlap. An event is one event wherever it is read.
        for entry in &page.entries {
            let Some(event) = &entry.event else { continue };
            if seen
                .insert(entry.id.clone(), event.clone())
                .is_some_and(|other| other != *event)
            {
                return Err("两页事件以同一编号记载了不同内容 (conflicting_record)".into());
            }
        }
        let ids: HashSet<String> = page.entries.iter().map(|entry| entry.id.clone()).collect();
        let (joined, others): (Vec<_>, Vec<_>) = groups
            .into_iter()
            .partition(|(seen, _)| !seen.is_disjoint(&ids));
        groups = others;
        let mut group = (ids, vec![page]);
        for (seen, pages) in joined {
            group.0.extend(seen);
            group.1.extend(pages);
        }
        groups.push(group);
    }
    let mut stretches = Vec::new();
    for (_, mut pages) in groups {
        let ends: HashSet<String> = pages
            .iter()
            .filter(|page| page.more)
            .filter_map(|page| Some(page.entries.first()?.id.clone()))
            .collect();
        let entries = join(&mut pages);
        // The second event, so that the page before it holds the first.
        let more = entries
            .first()
            .is_some_and(|first| ends.contains(&first.id));
        let Some(first_at) = entries.iter().find_map(|entry| entry.at) else {
            continue;
        };
        let mut shown = entries.iter().filter(|entry| entry.at.is_some());
        let first = shown.next();
        let read_before_id = (shown.next().or(first))
            .filter(|_| more)
            .map(|entry| entry.id.clone());
        let mut events: Vec<Event> = entries
            .into_iter()
            .filter_map(|entry| seen.remove(&entry.id))
            .collect();
        // The platform orders by this time. Only pages that were read with
        // different `kinds` can need it.
        events.sort_by_key(|event| (event.at_ms, event.sub_ms));
        stretches.push(Stretch {
            first_at,
            events,
            read_before_id,
        });
    }
    stretches.sort_by_key(|stretch| stretch.first_at);
    Ok(stretches)
}

/// What the adapter reads of one event: its session and its kind. `None` for
/// an event it does not read.
fn event_of(event: &Value) -> Result<Option<(String, Kind)>, String> {
    let read = |name: &str| {
        let outer = event.get(name)?;
        let body = outer.get("internal_anthropic_catchall")?;
        Some((text(outer, "uuid")?, text(body, "session_id")?, body))
    };
    let (session, kind) = if let Some((_, session, body)) = read("system") {
        let kind = match text(body, "subtype") {
            Some("init") => text(body, "claude_code_version").map(|version| Kind::Init {
                version: engine(version).to_owned(),
                model: text(body, "model").map(|m| model_name(m).to_owned()),
            }),
            Some("compact_boundary") => Some(Kind::Compaction),
            Some("status") if text(body, "status") == Some("compacting") => Some(Kind::Compaction),
            _ => None,
        };
        (session, kind)
    } else if let Some((_, session, body)) = read("assistant") {
        (session, reply(body))
    } else if let Some((_, session, body)) = read("user") {
        let results: Vec<_> = blocks(body, "tool_result")
            .filter_map(|block| {
                let failed = block.get("is_error").and_then(Value::as_bool) == Some(true);
                Some((text(block, "tool_use_id")?.to_owned(), failed))
            })
            .collect();
        let kind = (!results.is_empty()).then_some(Kind::ToolResults(results));
        (session, kind)
    } else if event.get("result").is_some() {
        let (uuid, session, body) = read("result").ok_or_else(|| invalid("uuid / session_id"))?;
        let end = turn_end(uuid, body)?;
        (session, Some(Kind::End(Box::new(end))))
    } else {
        return Ok(None);
    };
    Ok(kind.map(|kind| (session.to_owned(), kind)))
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
        parent: text(body, "parent_tool_use_id").map(str::to_owned),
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
        marker: own.is_zero() && succeeded && !aborted && count(body, "num_turns") == Some(0),
    })
}

/// What the running totals were before a turn.
#[derive(Clone, Copy, serde::Serialize)]
enum Baseline<'a> {
    /// The stretch does not reach back that far.
    Missing,
    Known {
        totals: &'a Totals,
        /// Whether usage that belongs to no turn at hand can lie between this
        /// reading and the next: a result after it stated no totals.
        stale: bool,
    },
}

/// How the running totals of the session grew in a turn.
enum Growth {
    By(Totals),
    /// The file does not hold the reading before the turn.
    NoBaseline,
    /// Nothing proves that the growth is this turn's.
    Unproven,
    /// The result states no totals, as after a crash.
    Unstated,
}

/// The events of a turn: those between its `init` and its result.
#[derive(Default)]
struct Window<'a> {
    /// When its `init` was written, which every turn begins with.
    began_ms: Option<i64>,
    /// Events that belong to another turn lie between the result before and
    /// this turn: a turn that never ended, or the reply of a subagent that an
    /// earlier turn launched.
    foreign: bool,
    versions: Vec<&'a str>,
    /// The model that `init` names.
    init_model: Option<&'a str>,
    compacted: bool,
    /// The messages of the main loop.
    messages: BTreeMap<&'a str, Message<'a>>,
    tools: BTreeMap<&'a str, Tool<'a>>,
}

/// One request of the main loop.
#[derive(Default)]
struct Message<'a> {
    model: Option<&'a str>,
    /// Input, cache reads and cache writes.
    input: [u64; 3],
    /// Whether a subagent replied that this message launched, and the models
    /// of such replies.
    subagent_replies: bool,
    subagents: BTreeSet<&'a str>,
}

struct Tool<'a> {
    name: &'a str,
    /// The message of the main loop that made the call, or that launched the
    /// subagent which made it.
    message: &'a str,
    started_at_ms: i64,
    subagent: bool,
    result: Option<(i64, bool)>,
}

impl<'a> Window<'a> {
    fn push(&mut self, event: &'a Event) {
        match &event.kind {
            Kind::Init { version, model } => {
                *self = Self {
                    foreign: self.holds_events(),
                    began_ms: Some(event.at_ms),
                    init_model: model.as_deref(),
                    versions: vec![version],
                    ..Self::default()
                };
            }
            Kind::Compaction => self.compacted = true,
            Kind::Reply {
                message,
                model,
                input,
                tools,
                parent,
            } => {
                let launch = match parent {
                    Some(parent) => {
                        let Some(call) = self.tools.get(parent.as_str()) else {
                            self.foreign = true;
                            return;
                        };
                        call.message
                    }
                    None => message,
                };
                let held = self.messages.entry(launch).or_default();
                if parent.is_some() {
                    held.subagent_replies = true;
                    held.subagents.extend(model.as_deref());
                } else {
                    held.model = model.as_deref().or(held.model);
                    held.input = *input;
                }
                for (id, name) in tools {
                    self.tools.entry(id).or_insert(Tool {
                        name,
                        message: launch,
                        started_at_ms: event.at_ms,
                        subagent: parent.is_some(),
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

    /// Whether anything of a turn is here.
    fn holds_events(&self) -> bool {
        self.foreign || self.compacted || self.began_ms.is_some() || !self.messages.is_empty()
    }

    /// Leave out every message that the turn does not list, with its calls and
    /// its subagents, and tell whether there was one. The events of the turn
    /// before are here when the `init` between them is not.
    fn keep_listed(&mut self, end: &TurnEnd) -> bool {
        let held = self.messages.len();
        self.messages.retain(|id, _| end.messages.contains(*id));
        self.tools
            .retain(|_, tool| end.messages.contains(tool.message));
        let others = self.messages.len() < held;
        self.foreign |= others || end.unlisted();
        others
    }

    fn subagent_replies(&self) -> bool {
        self.messages.values().any(|m| m.subagent_replies)
    }

    /// The models that its subagents used.
    fn subagents(&self) -> BTreeSet<&'a str> {
        let messages = self.messages.values();
        messages.flat_map(|m| &m.subagents).copied().collect()
    }

    /// Whether the requests here are all that the turn lists.
    fn lists(&self, end: &TurnEnd) -> bool {
        end.messages.iter().eq(self.messages.keys()) && !end.unlisted()
    }

    /// Whether they also add up to the input of the turn.
    fn matches(&self, end: &TurnEnd) -> bool {
        let mut input = [0u64; 3];
        for message in self.messages.values() {
            for (total, count) in input.iter_mut().zip(message.input) {
                *total = total.saturating_add(count);
            }
        }
        self.lists(end) && input == end.own.counts[..3]
    }

    /// The models of the main loop, or `None` when they are not known: a
    /// request that is not here can name another one. A turn can make no
    /// request there, such as one that only compacted the context; its model
    /// is the one of `init`.
    fn main_models(&self, end: &'a TurnEnd) -> Option<BTreeSet<&'a str>> {
        if end.unlisted() {
            // The totals count every request, so the only model that they name
            // is that of the turn.
            let mut names = end.totals.iter().filter(|(_, total)| !total.is_zero());
            return match (names.next(), names.next()) {
                (Some((name, _)), None) => Some(BTreeSet::from([name.as_str()])),
                _ => None,
            };
        }
        if !self.lists(end) {
            return None;
        }
        if self.messages.is_empty() {
            return Some(self.init_model.into_iter().collect());
        }
        self.messages.values().map(|m| m.model).collect()
    }
}

/// One turn that ended.
struct Turn<'a> {
    window: Window<'a>,
    end: &'a TurnEnd,
    started_at_ms: i64,
    ended_at_ms: i64,
    /// See [`Split::open`].
    after_ms: Option<i64>,
    /// Whether the window begins with the `init` of this very turn, so that it
    /// holds no event of the turn before.
    begins: bool,
    baseline: Baseline<'a>,
    growth: Growth,
}

/// The turns of one stretch.
#[derive(Default)]
struct Split<'a> {
    ended: Vec<Turn<'a>>,
    /// When each turn began that the engine never ended.
    interrupted: Vec<i64>,
    /// The turn after the last result, and a time between its start and the
    /// start of the turn before it. It depends on the result before the turn
    /// alone, so it stays the same once the turn has ended, whatever pages the
    /// file holds then. `None` when the reading before the turn is not here.
    open: Option<(Window<'a>, Option<i64>)>,
}

/// The turns of a stretch. Its events have no gap, so the events between two
/// results are all there are, and what a turn publishes does not depend on
/// what else the file holds.
fn split(events: &[Event]) -> Split<'_> {
    let mut out = Split::default();
    let mut baseline = Baseline::Missing;
    let mut window = Window::default();
    let mut after_ms = None;
    for event in events {
        let Kind::End(end) = &event.kind else {
            if matches!(event.kind, Kind::Init { .. }) && !window.messages.is_empty() {
                out.interrupted.extend(window.began_ms);
            }
            window.push(event);
            continue;
        };
        let mut turn = std::mem::take(&mut window);
        let started_at_ms = event.at_ms.saturating_sub(end.duration_ms);
        let before = after_ms;
        after_ms = Some(started_at_ms.saturating_add(1));
        if end.marker && !turn.compacted {
            if !turn.messages.is_empty() {
                out.interrupted.extend(turn.began_ms);
            }
            baseline = Baseline::Known {
                totals: &end.totals,
                stale: false,
            };
            // The next turn can seem to start before this result, because the
            // time of an event is when the platform received it.
            after_ms = before.max(Some(started_at_ms.saturating_sub(RECEIPT_MS)));
            continue;
        }
        let requests = !turn.messages.is_empty();
        let others = turn.keep_listed(end);
        let in_time = turn
            .began_ms
            .is_some_and(|began| began >= started_at_ms.saturating_sub(RECEIPT_MS));
        let previous = baseline;
        let growth = grown(&mut baseline, &turn, end, in_time);
        // The engine also writes results that end no turn, such as when it
        // starts. Nothing of a Run happened before one.
        let still = matches!(&growth, Growth::By(by) if by.values().all(Total::is_zero));
        if end.own.is_zero() && !requests && (!turn.compacted || still) {
            continue;
        }
        out.ended.push(Turn {
            // The list of its messages proves it as well, whatever the clocks
            // say.
            begins: in_time
                || (turn.began_ms.is_some() && requests && !others && turn.matches(end)),
            window: turn,
            end,
            started_at_ms,
            ended_at_ms: event.at_ms,
            after_ms: before,
            baseline: previous,
            growth,
        });
    }
    if window.began_ms.is_some() || !window.messages.is_empty() {
        let known = matches!(baseline, Baseline::Known { .. });
        out.open = Some((window, after_ms.filter(|_| known)));
    }
    out
}

/// What one turn publishes for one model.
struct Reading {
    model: String,
    /// The usage that is proven to be an agent's in this turn. `None` when
    /// there is none.
    total: Option<Total>,
    /// The growth of the running totals, when it holds more than `total` and
    /// that can include calls of no agent. `total` is then a lower bound.
    unseparated: Option<Total>,
    gap: Option<&'static str>,
}

/// The session to import and its stretches. A stretch without any event that
/// the adapter reads is kept: it can still name the page before it.
fn session_stretches(
    raw: &str,
    source_anchor: Option<&str>,
) -> Result<(Option<String>, Vec<Stretch>), String> {
    let mut stretches = read_stretches(raw)?;
    let session = session_of(&stretches, source_anchor)?;
    stretches.retain_mut(|stretch| {
        let unread = stretch.events.is_empty();
        stretch
            .events
            .retain(|event| Some(&event.session) == session.as_ref());
        unread || !stretch.events.is_empty()
    });
    check_engine(&stretches)?;
    Ok((session, stretches))
}

/// The turns of one session that belong to the Run which ran in the time of
/// `filter`, whether or not an import accepts them. A turn belongs to the Run
/// that was active when it began, or else to the first one that started in it.
/// So the turns are those that ended after the Run started and began before it
/// ended, without those that had begun when the Run before it in the session
/// ended, at `previous_ended_ms`.
///
/// Only the newest pages that connect are read: nothing tells which turns lie
/// between them and any other page. While such a turn can lie in the bounds,
/// an import with them fails, and `read_before_id` leads to it.
///
/// # Errors
/// Fails when [`parse`] fails on the file itself, whatever the range.
pub fn turns(
    source_anchor: Option<&str>,
    raw: &str,
    filter: &EventsFilter,
    previous_ended_ms: Option<i64>,
) -> Result<Turns, String> {
    super::claude_transcript::check_range(filter.since_ms, filter.until_ms)?;
    let (_, stretches) = session_stretches(raw, source_anchor)?;
    let Some(stretch) = stretches.last() else {
        return Ok(Turns::default());
    };
    let split = split(&stretch.events);
    let of_previous = |began: i64| previous_ended_ms.is_some_and(|ended| began <= ended);
    // Every turn after one of the Run before is here.
    let mut meets_previous = false;
    let mut turns = Vec::new();
    let mut since_ms = None;
    for turn in &split.ended {
        if of_previous(turn.started_at_ms) {
            meets_previous = true;
            continue;
        }
        let ran = filter.since_ms.is_none_or(|since| turn.ended_at_ms > since)
            && filter
                .until_ms
                .is_none_or(|until| turn.started_at_ms <= until);
        if !ran {
            continue;
        }
        // The turn itself must be selected, whatever the clocks say.
        since_ms.get_or_insert(
            turn.after_ms
                .map_or(turn.started_at_ms, |after| after.min(turn.started_at_ms)),
        );
        turns.push(TurnSpan {
            started_at_ms: Some(turn.started_at_ms),
            ended_at_ms: Some(turn.ended_at_ms),
            refusal: readings(turn, &mut Diagnostics::default())
                .err()
                .map(|error| code_of(&error).to_owned()),
        });
    }
    if let Some((window, after)) = split.open {
        if window.began_ms.is_some_and(of_previous) {
            meets_previous = true;
        } else if filter
            .until_ms
            .is_none_or(|until| window.began_ms.is_none_or(|began| began <= until))
        {
            since_ms = since_ms.or(after);
            let refusal = if after.is_none() {
                Some(NO_BASELINE)
            } else {
                window.began_ms.is_none().then_some(NO_INIT)
            };
            turns.push(TurnSpan {
                started_at_ms: None,
                ended_at_ms: None,
                refusal: refusal.map(|error| code_of(error).to_owned()),
            });
        }
    }
    let until_ms = turns
        .last()
        .filter(|_| filter.until_ms.is_some())
        .and_then(|last| last.started_at_ms);
    let bounds = EventsFilter { since_ms, until_ms };
    if let Some(first) = turns.first_mut()
        && misses_turns(&stretches, &bounds)
    {
        first.refusal = Some(code_of(UNCONNECTED).to_owned());
    }
    // Every turn after a result is here, so no older one can be missing once a
    // result lies before the range.
    let more = [NO_BASELINE, UNCONNECTED].map(code_of);
    let reaches_back = (meets_previous
        || filter.since_ms.is_some_and(|since| {
            let mut events = stretch.events.iter();
            events.any(|event| matches!(event.kind, Kind::End(_)) && event.at_ms <= since)
        }))
        && turns
            .first()
            .and_then(|first| first.refusal.as_deref())
            .is_none_or(|refusal| !more.contains(&refusal));
    Ok(Turns {
        since_ms,
        until_ms,
        read_before_id: stretch.read_before_id.clone().filter(|_| !reaches_back),
        turns,
    })
}

const NO_INIT: &str = "选中的一轮缺少自己的 `init`，无法确认它的起点和 Claude Code 引擎版本，请不带 kinds 重读这几页 (missing_engine_version)";
const UNCONNECTED: &str = "选中的区间里有两页事件不相连，中间可能缺少轮次，请补读，让相邻两页有共同的事件 (unconnected_pages)";
const NO_BASELINE: &str = "选中的首轮缺少之前的累计用量，请再向前读一页事件（游标见 art ingest inspect --turns），或用 --since-ms 从下一轮开始 (missing_turn_baseline)";

/// The code at the end of an error message.
fn code_of(error: &str) -> &str {
    error
        .rsplit_once('(')
        .map_or(error, |(_, code)| code.trim_end_matches(')'))
}

/// Parse the events of one session.
///
/// # Errors
/// Fails before writes when the file holds something other than event pages,
/// a page that was cut off, an engine older than [`MIN_ENGINE`], several
/// sessions and no `--source-anchor`, two different events under one ID, a
/// range that ends before it starts or holds a break between pages, or a
/// selected turn whose usage cannot be told from that of the turns before it
/// or that lacks its `init`.
pub fn parse(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    raw: &str,
    filter: &EventsFilter,
) -> Result<Parsed, String> {
    super::claude_transcript::check_range(filter.since_ms, filter.until_ms)?;
    let (session, mut stretches) = session_stretches(raw, source_anchor)?;
    let Some(session) = session else {
        return Ok(Parsed::default());
    };
    stretches.retain(|stretch| !stretch.events.is_empty());
    if misses_turns(&stretches, filter) {
        return Err(UNCONNECTED.into());
    }

    let anchor = PublicAnchor::derive(SOURCE_NAME, &session);
    let ctx = Context {
        run_id,
        producer_instance_id,
        anchor: &anchor,
    };
    let mut parsed = Parsed::default();
    if !stretches.is_empty() {
        parsed.preview.observe_session(&session);
    }
    for stretch in &stretches {
        let split = split(&stretch.events);
        parsed.diagnostics.interrupted_turns += split
            .interrupted
            .iter()
            .filter(|at| filter.selects(**at))
            .count();
        for turn in split.ended {
            if !filter.selects(turn.started_at_ms) {
                continue;
            }
            parsed.preview.counter_evidence.push(PublicAnchor::derive(
                "art-claude-turn-counters-v1",
                &serde_json::to_string(&(turn.baseline, &turn.end.totals)).expect("turn counters"),
            ));
            let readings = readings(&turn, &mut parsed.diagnostics)?;
            let Turn {
                window,
                end,
                started_at_ms,
                ended_at_ms,
                growth,
                ..
            } = turn;
            // A turn that states no usage gives nothing to compare with.
            if !matches!(growth, Growth::Unstated) && !window.matches(end) {
                parsed.diagnostics.unmatched_turns += 1;
            }
            for version in &window.versions {
                parsed.preview.observe_version(Some(version));
            }
            parsed.preview.time(Some(started_at_ms));
            // The usage of a turn includes its subagents, which can be the
            // work of child Runs.
            let scope = scope(end.spawned > 0 || window.subagent_replies());
            for reading in readings {
                parsed
                    .events
                    .push(ctx.turn(end, (started_at_ms, ended_at_ms), scope, reading));
            }
            for (id, tool) in &window.tools {
                parsed.events.push(ctx.tool(id, tool));
            }
        }
        // What follows the last result is a turn that has not ended. Its own
        // usage does not exist yet, so nothing of it is published.
        if let Some((window, _)) = split.open
            && window.began_ms.is_none_or(|at| filter.selects(at))
        {
            parsed.pending = Pending {
                pending_requests: window.messages.len().max(1),
                pending_tools: window.tools.len(),
                tail_only: true,
                forced: 0,
                forced_tools: 0,
            };
        }
    }
    Ok(parsed)
}

/// Whether the range can hold a turn that lies between two stretches: nothing
/// in them would show it.
fn misses_turns(stretches: &[Stretch], filter: &EventsFilter) -> bool {
    let read = stretches.iter().map(|stretch| &stretch.events);
    let read: Vec<_> = read.filter(|events| !events.is_empty()).collect();
    read.windows(2).any(|pair| {
        let (last, first) = (&pair[0][pair[0].len() - 1], &pair[1][0]);
        // A turn between them began before the first one that ends after them.
        let end = pair[1].iter().find_map(|event| match &event.kind {
            Kind::End(end) => Some(event.at_ms.saturating_sub(end.duration_ms)),
            _ => None,
        });
        let next = end.map_or(first.at_ms, |started| started.min(first.at_ms));
        filter.since_ms.is_none_or(|since| since <= next)
            && filter.until_ms.is_none_or(|until| until >= last.at_ms)
    })
}

/// The session to import: the one named, or the only one of the file.
fn session_of(
    stretches: &[Stretch],
    source_anchor: Option<&str>,
) -> Result<Option<String>, String> {
    let events = stretches.iter().flat_map(|stretch| &stretch.events);
    let sessions: BTreeSet<&str> = events.map(|event| event.session.as_str()).collect();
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

fn check_engine(stretches: &[Stretch]) -> Result<(), String> {
    for event in stretches.iter().flat_map(|stretch| &stretch.events) {
        if let Kind::Init { version, .. } = &event.kind
            && crate::schema::engine_version(version).is_none_or(|v| v < MIN_ENGINE)
        {
            let (a, b, c) = MIN_ENGINE;
            return Err(format!(
                "会话事件由不受支持的 Claude Code 引擎写出，支持范围从 {a}.{b}.{c} 起 (unsupported_engine_version)"
            ));
        }
    }
    Ok(())
}

/// How the totals grew in a turn, moving the baseline to its end. `in_time`
/// tells whether the turn has an `init` at its start.
fn grown<'a>(
    baseline: &mut Baseline<'a>,
    turn: &Window<'a>,
    end: &'a TurnEnd,
    in_time: bool,
) -> Growth {
    let empty = end.totals.values().all(Total::is_zero);
    if empty
        && end.status != RunStatus::Succeeded
        && let Baseline::Known { stale, .. } = baseline
    {
        *stale = true;
        return Growth::Unstated;
    }
    let previous = std::mem::replace(
        baseline,
        Baseline::Known {
            totals: &end.totals,
            stale: false,
        },
    );
    let Baseline::Known {
        totals: then,
        stale,
    } = previous
    else {
        if empty && end.status != RunStatus::Succeeded {
            *baseline = Baseline::Missing;
        }
        return Growth::NoBaseline;
    };
    // Without the models of the main loop, neither a growth nor a restart of
    // the totals can be told from that of another model.
    let known = turn.main_models(end);
    let Some(main) = known.filter(|_| end.unlisted() || turn.matches(end)) else {
        return Growth::Unproven;
    };
    let since = growth(&end.totals, then);
    // Totals that equal the turn's own usage count nothing from before it. If
    // they had counted something before, the session's totals began again.
    let from_zero = !end.own.is_zero() && counts_of(&end.totals, &main) == end.own.counts;
    let by = match since {
        Some(by) if !from_zero || counts_of(&by, &main) == end.own.counts => Some(by),
        _ if empty || from_zero => growth(&end.totals, &Totals::new()),
        _ => None,
    };
    // Usage of no turn at hand can be part of the growth, unless the growth is
    // what the turn states of itself.
    let doubtful = stale || turn.foreign || !in_time;
    let agents = main.union(&turn.subagents()).copied().collect();
    match by {
        Some(by)
            if !doubtful
                || (counts_of(&by, &main) == end.own.counts
                    && counts_of(&by, &agents) == end.own.counts) =>
        {
            Growth::By(by)
        }
        _ => Growth::Unproven,
    }
}

/// The counts of `models` together.
fn counts_of(totals: &Totals, models: &BTreeSet<&str>) -> Counts {
    totals
        .iter()
        .filter(|(model, _)| models.contains(model.as_str()))
        .fold([0; 4], |total, (_, t)| sum(&total, &t.counts))
}

/// What a selected turn publishes, per model.
fn readings(turn: &Turn<'_>, diagnostics: &mut Diagnostics) -> Result<Vec<Reading>, String> {
    let Turn {
        window: turn,
        end,
        begins,
        growth,
        ..
    } = turn;
    let main = turn.main_models(end).unwrap_or_default();
    // The one model of the main loop, when it is known to be exactly one.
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
            unseparated: None,
            gap: Some("missing_usage"),
        }]
    };
    let by = match growth {
        Growth::NoBaseline => return Err(NO_BASELINE.into()),
        _ if !begins => return Err(NO_INIT.into()),
        Growth::By(by) => by,
        Growth::Unstated => return Ok(unstated()),
        Growth::Unproven => {
            diagnostics.unreconciled_turns += 1;
            // A request that is not here can name another model.
            let model = if end.unlisted() || turn.matches(end) {
                single()
            } else {
                crate::model::UNKNOWN.to_owned()
            };
            return Ok(own_usage(end, model));
        }
    };
    let main_total = counts_of(by, &main);
    let less = main_total
        .iter()
        .zip(end.own.counts)
        .any(|(total, own)| *total < own);
    if !turn.messages.is_empty() && less {
        return Err(
            "选中的一轮自身用量超过了会话累计值的增量，事件不完整或含义已变化 (turn_usage_mismatch)"
                .into(),
        );
    }
    // A compaction and a subagent add usage that the turn's own leaves out.
    // Any other excess can belong to a turn that the file does not hold.
    let explained = turn.compacted || turn.subagent_replies() || end.spawned > 0;
    let exact = main_total == end.own.counts;
    // Nothing tells which of several models the turn's own usage is of.
    if less || (!exact && (!explained || main.len() > 1)) {
        diagnostics.unreconciled_turns += 1;
        return Ok(own_usage(end, single()));
    }
    let subagents = turn.subagents();
    let mut out = Vec::new();
    for (model, total) in by.clone() {
        if total.is_zero() {
            continue;
        }
        let in_main = main.contains(model.as_str());
        if in_main && exact {
            out.push(Reading {
                model,
                total: Some(total),
                unseparated: None,
                gap: None,
            });
        } else if in_main || subagents.contains(model.as_str()) {
            // The engine can call the same model for auxiliary work, and the
            // totals do not tell it from a compaction or a subagent.
            out.push(Reading {
                model,
                total: Some(end.own).filter(|own| in_main && !own.is_zero()),
                unseparated: Some(total),
                gap: Some(UNSEPARATED_TURN_USAGE),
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
        unseparated: None,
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
        let proven = reading.total.map(|total| {
            let [input, cache_read, cache_write, output] = total.counts;
            NormalizedUsage {
                input_tokens: None,
                uncached_input_tokens: Some(input),
                cache_read_input_tokens: Some(cache_read),
                cache_write_input_tokens: Some(cache_write),
                output_tokens: Some(output),
                reasoning_output_tokens: total.thinking,
            }
        });
        let mut raw_usage = reading.unseparated.or(reading.total).map(|total| {
            let [input, cache_read, cache_write, output] = total.counts;
            serde_json::json!({
                "input_tokens": input,
                "cache_read_input_tokens": cache_read,
                "cache_creation_input_tokens": cache_write,
                "output_tokens": output,
                "thinking_tokens": total.thinking,
            })
        });
        // What the totals grew by is neither the usage nor the cost of the
        // record, only what upstream states.
        let (usage, observed_usage, cost_usd) = match reading.unseparated {
            Some(grown) => {
                if let Some(raw) = &mut raw_usage {
                    raw["cost_usd"] = grown.cost_usd.into();
                }
                (NormalizedUsage::default(), proven.map(Box::new), None)
            }
            None => (
                proven.unwrap_or_default(),
                None,
                reading.total.and_then(|total| total.cost_usd),
            ),
        };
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
                observed_usage,
                raw_usage: raw_usage.map(Box::new),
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
