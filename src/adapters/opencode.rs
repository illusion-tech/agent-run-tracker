//! OpenCode 会话库适配器（adapter_version = "opencode-session-store-0.1"）。
//!
//! 契约见 `docs/sources/opencode_session_store.md`（#78，修订见 PR #79 评审）。
//! - 输入是 OpenCode 的本地会话库 `<data-dir>/opencode.db`。导入只读打开它，在一个读
//!   事务里读完全部所需的行，识别与发布的记录因此是库的同一个状态。
//! - 只查三张表的契约列：`session_v2`、`session_message` 与（存在的）`session_part`；
//!   对话正文、工具参数与结果、标题、目录、元数据、providerID、费用与错误消息都不读，
//!   也就到不了记录。
//! - 识别：`session_v2` 与 `session_message` 及其列齐全才接受，否则
//!   `unsupported_opencode_store`；只有 V1 表的库（OpenCode 1.x）报
//!   `unsupported_opencode_generation`。引擎版本取所选会话的 `session_v2.version`，
//!   支持范围从 2.0.0 起；`harness_version` 仍由 `art run start` 声明，导入不回填。
//! - 库里有用户的所有会话：`--source-anchor` 指定要导入的会话（`ses_…`），必填，只发布
//!   它的摘要。身份只由原生 ID 决定：请求用消息 ID，工具用调用 ID。
//! - fork 为复制历史生成新消息 ID（保留原 seq/时间/data），复制的 part 保留原调用 ID：
//!   复制历史不发布（它属于来源会话的 Run），只发布 fork 之后的原创消息。复制行由
//!   fork 复制构造的 ID 形状识别（`<fork 事件 ID>_<原 seq>`）。
//! - 范围单位是消息，按 `session_message.seq` 选中、含端点。在途的 assistant 消息
//!   （还没有 `finish`）与 `running` 的 compaction 整条待定，`--finalize` 时才按现状
//!   发布；`pending`/`running` 的工具同样待定。
//! - 上下文压缩（compaction）是真实的模型请求，其消息携带独立的 `tokens`/`cost`，
//!   映射为请求记录（`opencode-session-store-0.2` 起）。它的时间只记 `time.created`：
//!   不发布结束与延迟，声明 `missing_timestamp`。
//! - 用量只有输出侧可证明：`tokens.output` 是不含推理的可见输出（`SessionUsage.tokens`
//!   取 `visibleOutputTokens`），与 `tokens.reasoning` 互不重叠，总输出是两者之和。
//!   输入三量会被 `contextSizedTokens` 按上下文大小调整、不是计量用量，且消息不保留
//!   判别标志：输入四字段一律未知，声明 `input_usage_unproven`，库值只留 `raw_usage`。
//!   费用无来源标志（可能是 provider 实付），一律不发布。
//! - 请求延迟按 `time.streamed`（provider 响应体结束、工具收尾前）计算；
//!   `time.completed` 只用于确认消息已稳定。
//! - Run 的总量只报下界：来源级缺口 transcript_unrecorded_calls。

use std::collections::{HashMap, HashSet};
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction};
use serde_json::{Map, Value};

use crate::identity::{OPENCODE_SESSION, OpencodePart, PublicAnchor, RecordKey};
use crate::model::UNKNOWN;
use crate::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload, MetricMode,
    MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
};

pub const SOURCE_NAME: &str = OPENCODE_SESSION;
pub const ADAPTER_VERSION: &str = "opencode-session-store-0.2";
/// The oldest OpenCode this source supports: the first with the `session_v2`
/// message model of the SQLite store.
pub const MIN_ENGINE: (u64, u64, u64) = (2, 0, 0);

/// The columns the adapter requires. No query names a column outside this
/// list.
const COLUMNS: [(&str, &[&str]); 3] = [
    (
        "session_v2",
        &[
            "id",
            "parent_id",
            "fork_session_id",
            "fork_boundary",
            "version",
        ],
    ),
    (
        "session_message",
        &["id", "session_id", "type", "seq", "data"],
    ),
    (
        "session_part",
        &["message_id", "session_id", "ordinal", "type", "data"],
    ),
];

const SQL_SESSION: &str =
    "SELECT version, parent_id, fork_session_id FROM session_v2 WHERE id = ?1";
const SQL_MESSAGES: &str = "SELECT id, type, seq, data FROM session_message \
     WHERE session_id = ?1 ORDER BY seq, id";
const SQL_PARTS: &str = "SELECT message_id, ordinal, type, data FROM session_part \
     WHERE session_id = ?1 ORDER BY message_id, ordinal";

/// Which messages an import selects, and whether the session has stopped
/// growing.
///
/// A bound selects whole messages by their `seq`, inclusive; the tool calls
/// of a message follow it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OcFilter {
    /// The lowest `seq` selected, inclusive.
    pub from_seq: Option<u64>,
    /// The highest `seq` selected, inclusive.
    pub to_seq: Option<u64>,
    /// States that the selected session will send no more requests: what its
    /// pending messages and calls hold is published, as it stands.
    pub finalize: bool,
}

impl OcFilter {
    fn selects(&self, seq: u64) -> bool {
        self.from_seq.is_none_or(|from| seq >= from) && self.to_seq.is_none_or(|to| seq <= to)
    }
}

/// What an import reports beside its records. Counts only.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Diagnostics {
    /// Selected assistant messages left unpublished: still streaming.
    pub pending_messages: usize,
    /// Selected tool calls left unpublished, of pending messages and of
    /// published ones.
    pub pending_tools: usize,
    /// The selected session is a child of another session (a subagent
    /// session): its Run names the Run of its parent through
    /// `art run start --parent`.
    pub subagent_session: bool,
    /// The selected session was forked from another one.
    pub forked_session: bool,
    /// Copied fork history the selection holds. It is never published: it
    /// belongs to the Run of the session it was copied from.
    pub copied_history: usize,
}

/// What one import of a session store publishes, and what it reports.
#[derive(Debug, Default)]
pub struct Parsed {
    pub preview: super::preview::Evidence,
    pub events: Vec<EventEnvelope>,
    pub diagnostics: Diagnostics,
}

/// One row of `session_message`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct MessageRow {
    id: String,
    kind: String,
    seq: i64,
    data: Value,
}

impl MessageRow {
    /// Whether the message is history a fork copied. The engine builds a
    /// copy's ID from the fork event's ID and the copied `seq`
    /// (`SessionMessage.ID.fromEvent(event.id) + "_" + seq`), while a message
    /// the engine created itself is `msg_` plus an ascending identifier that
    /// holds no underscore.
    fn copied(&self) -> bool {
        self.id.ends_with(&format!("_{}", self.seq))
    }
}

/// One tool item of a message, from `session_part` or inline `content[]`.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ToolItem {
    call_id: String,
    name: String,
    status: String,
    error_type: Option<String>,
    created_ms: Option<i64>,
    completed_ms: Option<i64>,
}

/// Read one OpenCode session store and select one session of it.
///
/// The store is opened read-only and read in one transaction, so recognition
/// and the records are one state of it. The session is read whole; the bounds
/// of `filter` decide only what is published.
///
/// # Errors
/// Fails before writes when the file is not an OpenCode session store of a
/// supported generation, the session is not named or not in the store, its
/// engine is missing or older than [`MIN_ENGINE`], two rows hold different
/// content under one identity, or a selected message states a count that is
/// not a number or is negative.
pub fn parse(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    file: &Path,
    filter: &OcFilter,
) -> Result<Parsed, String> {
    let session = source_anchor.filter(|anchor| !anchor.is_empty()).ok_or_else(|| {
        "会话库存有用户的所有会话，请用 --source-anchor 指定要导入的会话 ID (missing_source_anchor)"
            .to_owned()
    })?;
    let mut connection = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|err| format!("无法打开 OpenCode 会话库: {err}"))?;
    let store = connection
        .transaction()
        .map_err(|err| format!("无法读取 OpenCode 会话库: {err}"))?;
    let parts_layout = recognize(&store)?;
    let session = session_row(&store, session)?;
    if engine(&session.version).is_none_or(|engine| engine < MIN_ENGINE) {
        let (major, minor, patch) = MIN_ENGINE;
        return Err(format!(
            "会话由 OpenCode {} 写出，支持范围从 {major}.{minor}.{patch} 起 (unsupported_engine_version)",
            session.version
        ));
    }
    let anchor = PublicAnchor::derive(SOURCE_NAME, &session.id);

    let messages = distinct(
        read_rows(&store, SQL_MESSAGES, &session.id, MessageRow::of_row)?,
        |message| message.id.clone(),
    )?;
    // Tool items, by the message that carries them: rows of `session_part`
    // when the message has any, otherwise its inline `content[]`. Copied fork
    // history brings none: it is never published.
    let items = tool_items(&store, &session.id, parts_layout, &messages)?;

    let context = Context {
        run_id,
        producer_instance_id,
        anchor: &anchor,
    };
    let mut parsed = Parsed::default();
    parsed.preview.observe_version(Some(&session.version));
    parsed.diagnostics.subagent_session = session.subagent;
    parsed.diagnostics.forked_session = session.forked;
    for message in &messages {
        // Only the two usage-bearing kinds become records: an assistant
        // reply and a context compaction, which is a model request of its
        // own.
        if !matches!(message.kind.as_str(), "assistant" | "compaction") {
            continue;
        }
        // Copied fork history belongs to the Run of the session it was copied
        // from: the copy holds new message IDs and would count its usage
        // twice, and the calls it copies keep the call IDs of the original.
        if message.copied() {
            if filter.selects(seq_of(message)) {
                parsed.diagnostics.copied_history += 1;
            }
            continue;
        }
        if !filter.selects(seq_of(message)) {
            continue;
        }
        let tools = items
            .get(message.id.as_str())
            .map_or(&[][..], Vec::as_slice);
        if !finalized(message) && !filter.finalize {
            parsed.diagnostics.pending_messages += 1;
            parsed.diagnostics.pending_tools += tools.len();
            continue;
        }
        parsed.events.push(context.request(message)?);
        parsed.preview.position(seq_of(message));
        for tool in tools {
            if tool.pending() && !filter.finalize {
                parsed.diagnostics.pending_tools += 1;
                continue;
            }
            parsed.events.push(context.tool(message, tool)?);
        }
    }
    // File order is time order; a request comes before the calls of one time.
    parsed.events.sort_by_key(|event| event.recorded_at_ms);
    Ok(parsed)
}

impl MessageRow {
    fn of_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        let data: String = row.get(3)?;
        let data: Value = serde_json::from_str(&data).map_err(|err| {
            rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(err))
        })?;
        Ok(Self {
            id: row.get(0)?,
            kind: row.get(1)?,
            seq: row.get(2)?,
            data,
        })
    }
}

impl ToolItem {
    fn of_json(data: &Value) -> Self {
        let time = data.get("time");
        Self {
            call_id: text(data, "id"),
            name: text(data, "name"),
            status: data
                .get("state")
                .and_then(|state| state.get("status"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            error_type: data
                .get("state")
                .and_then(|state| state.get("error"))
                .and_then(|error| error.get("type"))
                .and_then(Value::as_str)
                .map(str::to_owned),
            created_ms: millis(time, "created"),
            completed_ms: millis(time, "completed"),
        }
    }

    /// A part row that is not a tool: it names no record.
    fn unusable() -> Self {
        Self {
            call_id: String::new(),
            name: String::new(),
            status: String::new(),
            error_type: None,
            created_ms: None,
            completed_ms: None,
        }
    }

    /// Whether the call may still change: it has not ended.
    fn pending(&self) -> bool {
        matches!(self.status.as_str(), "pending" | "running" | "")
    }
}

/// Whether an assistant or compaction message has ended. An assistant is
/// settled when the engine stamped the way it finished, or a completion
/// time; a compaction states its outcome in `status`. `time.completed`
/// confirms the message settled; it is not the request's end (`Timing` of
/// the contract page).
fn finalized(message: &MessageRow) -> bool {
    if message.kind == "compaction" {
        return message
            .data
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|status| status != "running");
    }
    message.data.get("finish").is_some() || millis(message.data.get("time"), "completed").is_some()
}

fn seq_of(message: &MessageRow) -> u64 {
    u64::try_from(message.seq).unwrap_or(0)
}

fn text(data: &Value, key: &str) -> String {
    data.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn millis(time: Option<&Value>, key: &str) -> Option<i64> {
    time?.get(key)?.as_i64()
}

/// The tool items of every published message, by message ID. A message with
/// rows of `session_part` reads those; one without reads its inline
/// `content[]`. The two layouts never hold the same message.
fn tool_items(
    store: &Transaction<'_>,
    session: &str,
    parts_layout: bool,
    messages: &[MessageRow],
) -> Result<HashMap<String, Vec<ToolItem>>, String> {
    let mut out: HashMap<String, Vec<ToolItem>> = HashMap::new();
    if parts_layout {
        let rows: Vec<(String, ToolItem)> = {
            let unreadable = |err: rusqlite::Error| {
                format!("OpenCode 会话库的行无法按契约读取: {err} (invalid_opencode_row)")
            };
            let mut statement = store.prepare_cached(SQL_PARTS).map_err(unreadable)?;
            statement
                .query_map([session], |row| {
                    let message_id: String = row.get(0)?;
                    let kind: String = row.get(2)?;
                    let data: String = row.get(3)?;
                    let item = if kind == "tool" {
                        ToolItem::of_json(&serde_json::from_str(&data).unwrap_or(Value::Null))
                    } else {
                        ToolItem::unusable()
                    };
                    Ok((message_id, item))
                })
                .map_err(unreadable)?
                .collect::<Result<Vec<_>, _>>()
                .map_err(unreadable)?
        };
        let mut with_rows: HashSet<String> = HashSet::new();
        for (message_id, item) in rows {
            if item.call_id.is_empty() {
                continue;
            }
            with_rows.insert(message_id.clone());
            out.entry(message_id).or_default().push(item);
        }
        for message in messages {
            if !message.copied() && !with_rows.contains(message.id.as_str()) {
                let inline = inline_tools(message);
                if !inline.is_empty() {
                    out.insert(message.id.clone(), inline);
                }
            }
        }
    } else {
        for message in messages {
            if message.copied() {
                continue;
            }
            let inline = inline_tools(message);
            if !inline.is_empty() {
                out.insert(message.id.clone(), inline);
            }
        }
    }
    // Copied fork history brings no records, so its calls cannot conflict.
    out.retain(|message_id, _| {
        messages
            .iter()
            .any(|message| message.id == *message_id && !message.copied())
    });
    for items in out.values_mut() {
        items.sort_by(|a, b| a.call_id.cmp(&b.call_id));
    }
    // One call ID is one call: the same content twice is one call read
    // twice, and different content cannot be told apart.
    let mut first_of: HashMap<&str, &ToolItem> = HashMap::new();
    for items in out.values() {
        for item in items {
            match first_of.entry(item.call_id.as_str()) {
                std::collections::hash_map::Entry::Occupied(first) => {
                    if *first.get() != item {
                        return Err(format!(
                            "OpenCode 会话库里同一个身份 `{}` 有两条内容不同的记录 (conflicting_record)",
                            item.call_id
                        ));
                    }
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(item);
                }
            }
        }
    }
    Ok(out)
}

/// The tool items a message holds inline in its `content[]`.
fn inline_tools(message: &MessageRow) -> Vec<ToolItem> {
    message
        .data
        .get("content")
        .and_then(Value::as_array)
        .map(|content| {
            content
                .iter()
                .filter(|item| item.get("type").and_then(Value::as_str) == Some("tool"))
                .map(ToolItem::of_json)
                .filter(|item| !item.call_id.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// Read the rows of one query that belong to `session`.
fn read_rows<T>(
    store: &Transaction<'_>,
    sql: &str,
    session: &str,
    of_row: fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, String> {
    let unreadable = |err: rusqlite::Error| {
        format!("OpenCode 会话库的行无法按契约读取: {err} (invalid_opencode_row)")
    };
    let mut statement = store.prepare_cached(sql).map_err(unreadable)?;
    statement
        .query_map([session], of_row)
        .map_err(unreadable)?
        .collect::<Result<Vec<_>, _>>()
        .map_err(unreadable)
}

/// The rows of a session under one identity, once each: the same content
/// twice is one row the store holds twice, and different content cannot be
/// told apart.
fn distinct<T: Clone + PartialEq, K: std::fmt::Display + std::hash::Hash + Eq>(
    rows: Vec<T>,
    identity_of: impl Fn(&T) -> K,
) -> Result<Vec<T>, String> {
    let mut first_of: HashMap<K, T> = HashMap::new();
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        match first_of.entry(identity_of(&row)) {
            std::collections::hash_map::Entry::Occupied(first) => {
                if first.get() != &row {
                    return Err(format!(
                        "OpenCode 会话库里同一个身份 `{}` 有两条内容不同的记录 (conflicting_record)",
                        first.key()
                    ));
                }
            }
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(row.clone());
                out.push(row);
            }
        }
    }
    Ok(out)
}

/// Whether a file is an OpenCode session store this adapter reads, and
/// whether its parts live in `session_part`. A store of the V1 tables states
/// the generation this source does not read.
fn recognize(store: &Transaction<'_>) -> Result<bool, String> {
    const TABLE: &str =
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)";
    let unsupported =
        |what: String| format!("不是受支持的 OpenCode 会话库：{what} (unsupported_opencode_store)");
    let exists = |sql: &'static str, name: &str| {
        store
            .query_row(sql, [name], |row| row.get(0))
            .map_err(|err| unsupported(format!("无法读取（{err}）")))
    };
    for table in ["session_v2", "session_message"] {
        if !exists(TABLE, table)? {
            if exists(TABLE, "message")? && exists(TABLE, "part")? {
                return Err(
                    "OpenCode 1.x 的 V1 会话表不在本来源的支持范围内 (unsupported_opencode_generation)"
                        .to_owned(),
                );
            }
            return Err(unsupported(format!("缺少表 `{table}`")));
        }
    }
    for (table, columns) in COLUMNS {
        if table == "session_part" && !exists(TABLE, table)? {
            continue;
        }
        let mut statement = store
            .prepare_cached(&format!("PRAGMA table_info({table})"))
            .map_err(|err| unsupported(format!("无法读取表结构（{err}）")))?;
        let present: HashSet<String> = statement
            .query_map([], |row| row.get(1))
            .map_err(|err| unsupported(format!("无法读取表结构（{err}）")))?
            .collect::<Result<_, _>>()
            .map_err(|err| unsupported(format!("无法读取表结构（{err}）")))?;
        for column in columns {
            if !present.contains(*column) {
                return Err(unsupported(format!("表 `{table}` 缺少列 `{column}`")));
            }
        }
    }
    exists(TABLE, "session_part")
}

/// The facts the `session_v2` row of the selected session states.
struct SessionRow {
    id: String,
    version: String,
    /// Another session started it (a subagent session).
    subagent: bool,
    /// It was forked from another session.
    forked: bool,
}

/// The version that wrote `session`, whether another session started it and
/// whether it was forked, as its `session_v2` row states them.
fn session_row(store: &Transaction<'_>, session: &str) -> Result<SessionRow, String> {
    let row: Option<(Option<String>, Option<String>, Option<String>)> = store
        .query_row(SQL_SESSION, [session], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })
        .optional()
        .map_err(|err| format!("无法读取 OpenCode 会话库: {err}"))?;
    let (version, parent, fork) = row.ok_or_else(|| {
        "--source-anchor 在会话库里没有对应的会话 (source_anchor_mismatch)".to_owned()
    })?;
    let version = version
        .filter(|version| !version.trim().is_empty())
        .ok_or_else(|| "会话没有记录写入它的版本 (missing_engine_version)".to_owned())?;
    Ok(SessionRow {
        id: session.to_owned(),
        version,
        subagent: parent.is_some_and(|parent| !parent.trim().is_empty()),
        forked: fork.is_some_and(|fork| !fork.trim().is_empty()),
    })
}

fn engine(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.').map(|part| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u64>().ok()
    });
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// The status of a request, by the way the message finished and the type of
/// its error. A compaction states its outcome in `status` instead.
fn map_run_status(message: &MessageRow) -> (RunStatus, Option<&'static str>) {
    let error_type = message
        .data
        .get("error")
        .and_then(|error| error.get("type"))
        .and_then(Value::as_str);
    if error_type == Some("aborted") {
        return (RunStatus::Aborted, None);
    }
    if message.kind == "compaction" {
        return match message.data.get("status").and_then(Value::as_str) {
            Some("completed") => (RunStatus::Succeeded, None),
            Some("failed") => (RunStatus::Failed, None),
            // Reached under `--finalize`: the compaction has not ended.
            Some("running") => (RunStatus::Incomplete, Some("missing_request_end")),
            _ if finalized(message) => (RunStatus::Incomplete, Some("unknown_request_status")),
            _ => (RunStatus::Incomplete, Some("missing_request_end")),
        };
    }
    let finish = message.data.get("finish").and_then(Value::as_str);
    match finish {
        Some("stop") | Some("tool-calls") | Some("length") => (RunStatus::Succeeded, None),
        Some("error") => (RunStatus::Failed, None),
        _ if message.data.get("error").is_some() => (RunStatus::Failed, None),
        // Reached under `--finalize`, or a finish the contract does not name.
        _ if finalized(message) => (RunStatus::Incomplete, Some("unknown_request_status")),
        _ => (RunStatus::Incomplete, Some("missing_request_end")),
    }
}

/// The category of a tool call by its name. No argument is read.
///
/// The name is the registry's effective name. The store keeps only that name
/// and drops the registry namespace (`message-updater.ts` writes `id`, `name`,
/// `state` and `time`), so it holds no evidence of where a call outside the
/// built-in catalog came from: the official plugin tests register plain
/// plugin tools named `shell_like` and `plain_typed`, which are
/// indistinguishable from the MCP naming entry `<namespace>_<tool>`. A call
/// the store cannot attribute records as `opencode_tool` and keeps its name
/// as written; nothing is classified as `mcp_call` without source evidence,
/// and no name shape is guessed to stand for one.
fn classify_tool_category(name: &str) -> &'static str {
    match name {
        "shell" => "shell_exec",
        "read" => "file_read",
        "write" | "edit" | "patch" => "file_write",
        "grep" | "glob" | "list" => "search",
        "webfetch" | "websearch" => "web_fetch",
        "subagent" | "task" => "subagent_spawn",
        "skill" => "skill_load",
        _ => "opencode_tool",
    }
}

/// The usage of one message and the numbers it states.
///
/// Only the output side is provable. The engine stores `tokens.output` as the
/// visible output, the total minus the reasoning, and `tokens.reasoning`
/// beside it, so the total output is their sum. The stored input counts may
/// be context-sized rather than metered (`SessionUsage.record`), and the
/// message keeps no flag to tell: every input field stays unknown and the
/// record declares `input_usage_unproven`. A zero count is the default of a
/// count a provider left out (`SessionUsage.tokens`), so nothing is
/// published as zero.
///
/// # Errors
/// A count that is not a non-negative number means the JSON no longer says
/// what this contract maps (`invalid_opencode_row`).
fn request_usage(
    message: &MessageRow,
    gaps: &mut Vec<&'static str>,
) -> Result<(NormalizedUsage, Option<Value>), String> {
    let id = &message.id;
    let Some(tokens) = message.data.get("tokens") else {
        gaps.push("missing_usage");
        return Ok((NormalizedUsage::default(), None));
    };
    let count = |value: Option<&Value>, what: &str| -> Result<Option<u64>, String> {
        match value {
            None | Some(Value::Null) => Ok(None),
            Some(value) => {
                let number = value.as_u64().ok_or_else(|| {
                    format!("OpenCode 会话库里消息 `{id}` 的用量不是契约读取的形状：{what}不是非负整数 (invalid_opencode_row)")
                })?;
                Ok(Some(number))
            }
        }
    };
    let cache = tokens.get("cache");
    let stored = [
        ("input", count(tokens.get("input"), "输入")?),
        ("output", count(tokens.get("output"), "输出")?),
        ("reasoning", count(tokens.get("reasoning"), "推理")?),
        (
            "cacheRead",
            count(cache.and_then(|cache| cache.get("read")), "缓存读取")?,
        ),
        (
            "cacheWrite",
            count(cache.and_then(|cache| cache.get("write")), "缓存写入")?,
        ),
    ];
    if stored
        .iter()
        .all(|(_, count)| count.is_none_or(|count| count == 0))
    {
        gaps.push("missing_usage");
        return Ok((NormalizedUsage::default(), None));
    }
    let visible = stored[1].1;
    let reasoning = stored[2].1;
    // The total output is the two components summed, provable only when the
    // message states both: a message that states one of them keeps the total
    // unknown.
    let output_tokens = match (visible, reasoning) {
        (Some(visible), Some(reasoning)) => {
            (visible + reasoning > 0).then_some(visible + reasoning)
        }
        _ => None,
    };
    let mut raw = Map::new();
    for (name, value) in stored {
        if let Some(value) = value {
            raw.insert(name.to_owned(), Value::from(value));
        }
    }
    // The stored input counts are evidence of what the store states, not
    // metered usage: the fields stay unknown.
    gaps.push("input_usage_unproven");
    let usage = NormalizedUsage {
        input_tokens: None,
        uncached_input_tokens: None,
        cache_read_input_tokens: None,
        cache_write_input_tokens: None,
        output_tokens,
        reasoning_output_tokens: reasoning.filter(|reasoning| *reasoning > 0),
    };
    usage.validate_subset_invariants().map_err(|err| {
        format!("OpenCode 会话库里消息 `{id}` 的用量自相矛盾：{err} (opencode_usage_mismatch)")
    })?;
    Ok((usage, Some(Value::Object(raw))))
}

/// The context of one import, shared by its records.
struct Context<'a> {
    run_id: &'a str,
    producer_instance_id: &'a str,
    anchor: &'a PublicAnchor,
}

impl Context<'_> {
    fn provenance(&self, gaps: &[&str]) -> Provenance {
        Provenance {
            source: SOURCE_NAME.to_owned(),
            producer_instance_id: self.producer_instance_id.to_owned(),
            source_anchor: Some(self.anchor.to_string()),
            metric_mode: MetricMode::Delta,
            scope: MetricScope::RunSelf,
            completeness: if gaps.is_empty() {
                Completeness::Complete
            } else {
                Completeness::Partial
            },
            gap_reason: (!gaps.is_empty()).then(|| gaps.join(",")),
            adapter_version: ADAPTER_VERSION.to_owned(),
        }
    }

    /// One model reply or context compaction, as the message states it. The
    /// message ID is the identity of the request. The request ends when the
    /// provider response body ended (`time.streamed`), before the step
    /// settled its tools; `time.completed` only confirms the message settled,
    /// and a compaction states no end at all. The message's `cost` is never
    /// published: it may be an actual charge and states no source.
    fn request(&self, message: &MessageRow) -> Result<EventEnvelope, String> {
        if message.id.is_empty() {
            return Err("OpenCode 会话库里有一条消息缺少 ID (invalid_opencode_row)".to_owned());
        }
        let key = RecordKey::Opencode {
            native_id: message.id.clone(),
            part: OpencodePart::Request,
        };
        let (status, status_gap) = map_run_status(message);
        let mut gaps: Vec<&str> = status_gap.into_iter().collect();
        let (usage, raw_usage) = request_usage(message, &mut gaps)?;
        let created = millis(message.data.get("time"), "created");
        let streamed = millis(message.data.get("time"), "streamed");
        if streamed.is_none() {
            gaps.push("missing_timestamp");
        }
        let latency = match (created, streamed) {
            (Some(created), Some(streamed)) if streamed >= created => {
                u64::try_from(streamed - created).ok()
            }
            _ => None,
        };
        Ok(EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(message.id.clone()),
            run_id: self.run_id.to_owned(),
            recorded_at_ms: streamed
                .or_else(|| millis(message.data.get("time"), "completed"))
                .or(created),
            payload: EventPayload::RequestCompleted {
                request_id: key.entity(self.run_id),
                native_message_id: None,
                raw_model_id: {
                    let model = text(
                        &message.data.get("model").cloned().unwrap_or(Value::Null),
                        "id",
                    );
                    if model.is_empty() {
                        UNKNOWN.to_owned()
                    } else {
                        model
                    }
                },
                effort: EffortTriple::default(),
                status,
                started_at_ms: created,
                ended_at_ms: streamed,
                request_latency_ms: latency,
                run_api_duration_ms: None,
                run_duration_ms: None,
                usage,
                observed_usage: None,
                raw_usage: raw_usage.map(Box::new),
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: self.provenance(&gaps),
            },
        })
    }

    /// One tool call of `message`, keyed by its call ID. The record binds to
    /// the request of its message; the time it states is the span from the
    /// creation of the call to its completion.
    fn tool(&self, message: &MessageRow, tool: &ToolItem) -> Result<EventEnvelope, String> {
        let key = RecordKey::Opencode {
            native_id: tool.call_id.clone(),
            part: OpencodePart::Tool,
        };
        let request_key = RecordKey::Opencode {
            native_id: message.id.clone(),
            part: OpencodePart::Request,
        };
        let (status, mut gaps): (ToolStatus, Vec<&str>) = match tool.status.as_str() {
            "completed" => (ToolStatus::Succeeded, Vec::new()),
            "error" => (
                match tool.error_type.as_deref() {
                    Some("aborted") => ToolStatus::Cancelled,
                    _ => ToolStatus::Failed,
                },
                Vec::new(),
            ),
            // Reached only under `--finalize`: the call has not ended.
            "pending" | "running" | "" => (ToolStatus::Unknown, vec!["missing_tool_result"]),
            _ => (ToolStatus::Unknown, vec!["unknown_tool_status"]),
        };
        let ended = matches!(tool.status.as_str(), "completed" | "error");
        let times = match (tool.created_ms, tool.completed_ms) {
            (Some(created), Some(completed)) if ended && completed >= created => {
                (Some(created), Some(completed))
            }
            _ => {
                if gaps.is_empty() {
                    gaps.push("missing_timestamp");
                }
                (None, None)
            }
        };
        Ok(EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(tool.call_id.clone()),
            run_id: self.run_id.to_owned(),
            recorded_at_ms: tool.completed_ms.or(tool.created_ms),
            payload: EventPayload::ToolCallCompleted {
                tool_call_id: key.entity(self.run_id),
                native_item_id: Some(tool.call_id.clone()),
                request_id: Some(request_key.entity(self.run_id)),
                parent_tool_call_id: None,
                tool_name: if tool.name.is_empty() {
                    "unknown_tool".to_owned()
                } else {
                    tool.name.clone()
                },
                tool_category: classify_tool_category(&tool.name).to_owned(),
                status,
                attempt_count: 1,
                started_at_ms: times.0,
                ended_at_ms: times.1,
                provenance: self.provenance(&gaps),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(finish: Option<&str>, error: Option<&str>) -> MessageRow {
        let mut data = serde_json::json!({"model": {"id": "m"}, "time": {"created": 10}});
        if let Some(finish) = finish {
            data["finish"] = finish.into();
        }
        if let Some(error) = error {
            data["error"] = serde_json::json!({"type": error});
        }
        MessageRow {
            id: "msg_abc123".into(),
            kind: "assistant".into(),
            seq: 1,
            data,
        }
    }

    fn tool(status: &str, error: Option<&str>) -> ToolItem {
        ToolItem {
            call_id: "call_1".into(),
            name: "shell".into(),
            status: status.into(),
            error_type: error.map(ToOwned::to_owned),
            created_ms: Some(1_000),
            completed_ms: Some(1_500),
        }
    }

    fn compaction(status: &str, error: Option<&str>) -> MessageRow {
        let mut data = serde_json::json!({"status": status, "time": {"created": 10}});
        if let Some(error) = error {
            data["error"] = serde_json::json!({"type": error});
        }
        MessageRow {
            id: "msg_compact_1".into(),
            kind: "compaction".into(),
            seq: 1,
            data,
        }
    }

    fn compaction_absent_status() -> MessageRow {
        let mut row = compaction("completed", None);
        row.data.as_object_mut().unwrap().remove("status");
        row
    }

    #[test]
    fn a_compaction_takes_the_status_it_states() {
        let (status, gap) = map_run_status(&compaction("completed", None));
        assert_eq!((status, gap), (RunStatus::Succeeded, None));
        let (status, gap) = map_run_status(&compaction("failed", Some("provider.transport")));
        assert_eq!((status, gap), (RunStatus::Failed, None));
        let (status, gap) = map_run_status(&compaction("failed", Some("aborted")));
        assert_eq!((status, gap), (RunStatus::Aborted, None));
        // Reached under `--finalize`: the compaction has not ended.
        let (status, gap) = map_run_status(&compaction("running", None));
        assert_eq!(
            (status, gap),
            (RunStatus::Incomplete, Some("missing_request_end"))
        );
        let (status, gap) = map_run_status(&compaction("paused", None));
        assert_eq!(
            (status, gap),
            (RunStatus::Incomplete, Some("unknown_request_status"))
        );
    }

    #[test]
    fn a_compaction_is_finalized_by_its_status() {
        assert!(finalized(&compaction("completed", None)));
        assert!(finalized(&compaction("failed", None)));
        assert!(!finalized(&compaction("running", None)));
        // A status the contract does not name states an outcome the store
        // keeps: it settles like the others and publishes as unknown.
        assert!(finalized(&compaction("paused", None)));
        assert!(!finalized(&compaction_absent_status()));
    }

    #[test]
    fn a_version_is_three_leading_numbers() {
        assert_eq!(engine("2.5.1"), Some((2, 5, 1)));
        assert_eq!(engine("2.0.15-beta.2"), Some((2, 0, 15)));
        assert_eq!(engine("2.5"), None);
        assert_eq!(engine(""), None);
        assert_eq!(engine("unknown"), None);
        assert!(engine("2.0.0").unwrap() >= MIN_ENGINE);
    }

    #[test]
    fn a_message_is_finalized_by_its_finish_or_its_completion() {
        assert!(!finalized(&message(None, None)));
        assert!(finalized(&message(Some("stop"), None)));
        assert!(finalized(&message(
            Some("error"),
            Some("provider.transport")
        )));
        let mut done = message(None, None);
        done.data["time"]["completed"] = 20.into();
        assert!(finalized(&done));
    }

    #[test]
    fn a_request_takes_the_way_it_finished() {
        let (status, gap) = map_run_status(&message(Some("stop"), None));
        assert_eq!((status, gap), (RunStatus::Succeeded, None));
        let (status, gap) = map_run_status(&message(Some("tool-calls"), None));
        assert_eq!((status, gap), (RunStatus::Succeeded, None));
        let (status, gap) = map_run_status(&message(Some("length"), None));
        assert_eq!((status, gap), (RunStatus::Succeeded, None));
        let (status, gap) = map_run_status(&message(Some("error"), Some("provider.transport")));
        assert_eq!((status, gap), (RunStatus::Failed, None));
        let (status, gap) = map_run_status(&message(Some("error"), Some("aborted")));
        assert_eq!((status, gap), (RunStatus::Aborted, None));
        let (status, gap) = map_run_status(&message(None, Some("aborted")));
        assert_eq!((status, gap), (RunStatus::Aborted, None));
        let (status, gap) = map_run_status(&message(Some("other"), None));
        assert_eq!(
            (status, gap),
            (RunStatus::Incomplete, Some("unknown_request_status"))
        );
        let (status, gap) = map_run_status(&message(None, None));
        assert_eq!(
            (status, gap),
            (RunStatus::Incomplete, Some("missing_request_end"))
        );
    }

    #[test]
    fn a_category_names_the_builtins_and_leaves_the_rest_generic() {
        // The built-in catalog.
        assert_eq!(classify_tool_category("shell"), "shell_exec");
        assert_eq!(classify_tool_category("read"), "file_read");
        assert_eq!(classify_tool_category("write"), "file_write");
        assert_eq!(classify_tool_category("edit"), "file_write");
        assert_eq!(classify_tool_category("patch"), "file_write");
        assert_eq!(classify_tool_category("grep"), "search");
        assert_eq!(classify_tool_category("glob"), "search");
        assert_eq!(classify_tool_category("webfetch"), "web_fetch");
        assert_eq!(classify_tool_category("websearch"), "web_fetch");
        assert_eq!(classify_tool_category("subagent"), "subagent_spawn");
        assert_eq!(classify_tool_category("task"), "subagent_spawn");
        assert_eq!(classify_tool_category("skill"), "skill_load");
        // The store holds no source evidence: the MCP naming entry of the
        // official tests and the plain plugin tools of the official plugin
        // tests are indistinguishable, and all of them record generically
        // with their names kept.
        assert_eq!(classify_tool_category("direct_echo"), "opencode_tool");
        assert_eq!(
            classify_tool_category("context_7_resolve_library_id"),
            "opencode_tool"
        );
        assert_eq!(classify_tool_category("shell_like"), "opencode_tool");
        assert_eq!(classify_tool_category("plain_typed"), "opencode_tool");
        assert_eq!(
            classify_tool_category("opencode_read_mcp_resource"),
            "opencode_tool"
        );
        assert_eq!(classify_tool_category("webReader"), "opencode_tool");
        assert_eq!(classify_tool_category("question"), "opencode_tool");
    }

    #[test]
    fn a_copy_of_a_fork_is_recognized_by_the_id_its_copy_gets() {
        let mut copy = message(Some("stop"), None);
        copy.id = "msg_evtfork_7".into();
        copy.seq = 7;
        assert!(copy.copied());
        // The message the engine created itself: `msg_` and an ascending
        // identifier that holds no underscore.
        assert!(!message(Some("stop"), None).copied());
        let mut odd = message(Some("stop"), None);
        odd.id = "msg_26f72d263001lFT1JQlgeblnDy".into();
        odd.seq = 355;
        assert!(!odd.copied());
    }

    #[test]
    fn a_call_is_pending_until_it_ends() {
        assert!(tool("pending", None).pending());
        assert!(tool("running", None).pending());
        assert!(tool("", None).pending());
        assert!(!tool("completed", None).pending());
        assert!(!tool("error", Some("aborted")).pending());
    }

    #[test]
    fn a_bound_selects_a_seq_inclusively() {
        let filter = OcFilter {
            from_seq: Some(10),
            to_seq: Some(20),
            finalize: false,
        };
        assert!(!filter.selects(9));
        assert!(filter.selects(10));
        assert!(filter.selects(20));
        assert!(!filter.selects(21));
        assert!(OcFilter::default().selects(0));
        assert!(OcFilter::default().selects(u64::MAX));
    }

    #[test]
    fn rows_of_one_identity_are_one_row_or_a_conflict() {
        let rows = vec![(1, "a"), (2, "b"), (1, "a"), (3, "c")];
        assert_eq!(
            distinct(rows.clone(), |row: &(u8, &str)| row.0).unwrap(),
            vec![(1, "a"), (2, "b"), (3, "c")]
        );
        let conflict = distinct(vec![(1, "a"), (1, "b")], |row: &(u8, &str)| row.0);
        assert!(conflict.unwrap_err().contains("(conflicting_record)"));
    }

    #[test]
    fn the_total_output_is_the_visible_output_plus_the_reasoning() {
        let mut message = message(Some("stop"), None);
        message.data["tokens"] = serde_json::json!({
            "input": 10, "output": 2, "reasoning": 8, "cache": {"read": 30, "write": 7},
        });
        let mut gaps = Vec::new();
        let (usage, raw) = request_usage(&message, &mut gaps).unwrap();
        assert_eq!(gaps, ["input_usage_unproven"]);
        assert_eq!(usage.output_tokens, Some(10));
        assert_eq!(usage.reasoning_output_tokens, Some(8));
        // The input fields stay unknown: the stored counts may be
        // context-sized rather than metered.
        assert_eq!(usage.input_tokens, None);
        assert_eq!(usage.uncached_input_tokens, None);
        assert_eq!(usage.cache_read_input_tokens, None);
        assert_eq!(usage.cache_write_input_tokens, None);
        assert_eq!(
            raw,
            Some(serde_json::json!({
                "input": 10, "output": 2, "reasoning": 8,
                "cacheRead": 30, "cacheWrite": 7,
            }))
        );
    }

    #[test]
    fn a_zero_count_states_nothing() {
        let mut message = message(Some("stop"), None);
        message.data["tokens"] = serde_json::json!({
            "input": 5, "output": 7, "reasoning": 0, "cache": {"read": 0, "write": 0},
        });
        let (usage, _) = request_usage(&message, &mut Vec::new()).unwrap();
        assert_eq!(usage.output_tokens, Some(7));
        assert_eq!(usage.reasoning_output_tokens, None);
    }

    #[test]
    fn a_message_that_states_one_output_component_keeps_the_total_unknown() {
        let mut only_visible = message(Some("stop"), None);
        only_visible.data["tokens"] = serde_json::json!({"input": 5, "output": 7});
        let (usage, _) = request_usage(&only_visible, &mut Vec::new()).unwrap();
        assert_eq!(usage.output_tokens, None);
        assert_eq!(usage.reasoning_output_tokens, None);
        let mut only_reasoning = message(Some("stop"), None);
        only_reasoning.data["tokens"] = serde_json::json!({"input": 5, "reasoning": 8});
        let (usage, _) = request_usage(&only_reasoning, &mut Vec::new()).unwrap();
        assert_eq!(usage.output_tokens, None);
        assert_eq!(usage.reasoning_output_tokens, Some(8));
    }

    #[test]
    fn a_message_without_tokens_states_no_usage() {
        let mut gaps = Vec::new();
        let (usage, raw) = request_usage(
            &message(Some("error"), Some("provider.transport")),
            &mut gaps,
        )
        .unwrap();
        assert_eq!(gaps, ["missing_usage"]);
        assert_eq!(usage, NormalizedUsage::default());
        assert_eq!(raw, None);
    }

    #[test]
    fn every_zero_count_states_no_usage() {
        let mut message = message(Some("stop"), None);
        message.data["tokens"] = serde_json::json!({
            "input": 0, "output": 0, "reasoning": 0, "cache": {"read": 0, "write": 0},
        });
        let mut gaps = Vec::new();
        let (usage, raw) = request_usage(&message, &mut gaps).unwrap();
        assert_eq!(gaps, ["missing_usage"]);
        assert_eq!(usage, NormalizedUsage::default());
        // Every count is the default of an absent field: nothing is disclosed.
        assert_eq!(raw, None);
    }

    #[test]
    fn a_count_that_is_not_a_number_is_refused() {
        let mut words = message(Some("stop"), None);
        words.data["tokens"] = serde_json::json!({"input": "many", "output": 1});
        let err = request_usage(&words, &mut Vec::new()).unwrap_err();
        assert!(err.contains("(invalid_opencode_row)"));
    }
}
