//! ZCode 会话库适配器（adapter_version = "zcode-session-store-0.1"）。
//!
//! 契约见 `docs/sources/zcode_session_store.md`（#48）。
//! - 输入是 ZCode 的本地会话库 `<data-dir>/db/db.sqlite`。导入只读打开它，在一个读
//!   事务里读完全部所需的行，识别、对账与发布的记录因此是库的同一个状态。
//! - 只查四张表的契约列与 `schema_migration` 的 `id`；提示、消息、工具参数与结果、
//!   标题、目录、错误消息和账号所用服务商都不读，也就到不了记录。
//! - 识别：`schema_migration` 含 `0010_usage_observability` 且四张表的列齐全，否则
//!   unsupported_zcode_store。引擎版本取所选会话的 `session.version`（核心版本），
//!   支持范围从 0.16.9 起；`harness_version` 仍由 `art run start` 声明，导入不回填。
//! - 库里有用户的所有会话：`--source-anchor` 指定要导入的 `session.id`，必填，只发布
//!   它的摘要。身份只由原生 ID 决定：请求用 `logical_request_id` 加 `attempt_index`，
//!   工具用 `tool_call_id`。
//! - 范围单位是轮次，起点取 `turn_usage.started_at`（用户提示时间）。轮次要等引擎结束
//!   才发布：结束前它的起点还不确定，行也可能被改写。未结束的轮次整轮待定，
//!   `--finalize` 时以它最早一次请求的起点发布它已有的记录。没有 `turn_id` 的行
//!   自成单位，按自身起点选中，读到即发布。
//! - 工具计时取自身执行的那段时间：起点是 `completed_at` 减 `time_to_first_output_ms`，
//!   长度是 `duration_ms`。该列缺失或小于时长，以及出错或取消且两个计时字段都是 0
//!   的调用，库没有说明执行位置：不带起止时间，计入 unplaced_tools。发出到执行起点
//!   之间的等待不发布；`AskUserQuestion` 的这一段时间作为 question_wait_ms 报告。
//! - 流式恢复的合成结果（`error` 加 `stream_recovery_interrupted_tool`）继续待定，
//!   直到真实结果落地；仍在 `running` 的调用同样待定，`--finalize` 才按现状发布。
//! - Run 的总量只报下界：来源级缺口 transcript_unrecorded_calls。与 `turn_usage` 的
//!   对账只进诊断（unreconciled_turns），不改任何记录。

use std::collections::{BTreeMap, HashMap, HashSet, hash_map::Entry};
use std::path::Path;

use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction};
use serde_json::{Map, Value};

use crate::identity::{PublicAnchor, RecordKey, ZCODE_SESSION, ZcodePart};
use crate::model::UNKNOWN;
use crate::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EffortTriple, EventEnvelope, EventPayload, MetricMode,
    MetricScope, NormalizedUsage, Provenance, RunStatus, ToolStatus,
};

pub const SOURCE_NAME: &str = ZCODE_SESSION;
pub const ADAPTER_VERSION: &str = "zcode-session-store-0.1";
/// The oldest ZCode engine this source supports: the oldest whose sessions
/// hold request rows in the measured stores.
pub const MIN_ENGINE: (u64, u64, u64) = (0, 16, 9);

/// The migration of engine 0.15.0 that introduced the three usage tables.
const USAGE_MIGRATION: &str = "0010_usage_observability";
/// The error type of a tool call that a stream recovery gave a synthetic
/// result, which the real result replaces when it lands.
const SYNTHETIC_ERROR: &str = "stream_recovery_interrupted_tool";
/// The query source of the call that writes the title of a session. The
/// engine leaves it out of the total of its turn.
const TITLE_SOURCE: &str = "session_title";
/// The tool that asks a person a question.
const QUESTION_TOOL: &str = "AskUserQuestion";

/// The columns the adapter requires, by table. No query names a column
/// outside this list, beside the `id` of `schema_migration`.
const COLUMNS: [(&str, &[&str]); 4] = [
    ("session", &["id", "version"]),
    (
        "turn_usage",
        &[
            "session_id",
            "turn_id",
            "status",
            "started_at",
            "model_request_count",
            "tool_call_count",
            "input_tokens",
            "output_tokens",
        ],
    ),
    (
        "model_usage",
        &[
            "session_id",
            "turn_id",
            "logical_request_id",
            "attempt_index",
            "query_source",
            "model_id",
            "variant",
            "status",
            "started_at",
            "completed_at",
            "duration_ms",
            "input_tokens",
            "output_tokens",
            "reasoning_tokens",
            "cache_creation_input_tokens",
            "cache_read_input_tokens",
            "computed_total_tokens",
            "provider_total_tokens",
            "retry_count",
        ],
    ),
    (
        "tool_usage",
        &[
            "session_id",
            "turn_id",
            "tool_call_id",
            "tool_name",
            "side_effect_scope",
            "status",
            "error_type",
            "started_at",
            "completed_at",
            "duration_ms",
            "time_to_first_output_ms",
        ],
    ),
];

// The rows of the selected session, in the order the records take: by the
// time each starts and by its ID, so that two reads of one state of the
// store give the same file.
const SQL_TURNS: &str = "SELECT turn_id, status, started_at, model_request_count, tool_call_count, \
     input_tokens, output_tokens FROM turn_usage WHERE session_id = ?1";
const SQL_REQUESTS: &str = "SELECT logical_request_id, attempt_index, turn_id, query_source, \
     model_id, variant, status, started_at, completed_at, duration_ms, input_tokens, output_tokens, \
     reasoning_tokens, cache_creation_input_tokens, cache_read_input_tokens, computed_total_tokens, \
     provider_total_tokens FROM model_usage WHERE session_id = ?1 \
     ORDER BY started_at, logical_request_id, attempt_index";
const SQL_TOOLS: &str = "SELECT tool_call_id, turn_id, tool_name, side_effect_scope, status, \
     error_type, started_at, completed_at, duration_ms, time_to_first_output_ms FROM tool_usage \
     WHERE session_id = ?1 ORDER BY started_at, tool_call_id";

/// Which turns an import selects, and whether the session has stopped
/// growing.
///
/// A bound selects whole turns by their start point, inclusive: the time of
/// the user prompt that began the turn. A row that names no turn is selected
/// by its own start.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ZcodeFilter {
    /// The earliest start point selected, inclusive.
    pub since_ms: Option<i64>,
    /// The latest start point selected, inclusive.
    pub until_ms: Option<i64>,
    /// States that the selected session will send no more requests: what its
    /// open turns hold is published, as it stands.
    pub finalize: bool,
}

impl ZcodeFilter {
    fn selects(&self, at: i64) -> bool {
        self.since_ms.is_none_or(|since| at >= since)
            && self.until_ms.is_none_or(|until| at <= until)
    }
}

/// What an import reports beside its records. Counts and times only.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct Diagnostics {
    /// Selected turns that have not ended; nothing of them is published
    /// before `--finalize`.
    pub open_turns: usize,
    /// Selected tool calls not published: still running, or waiting for the
    /// real result of a stream recovery.
    pub pending_tools: usize,
    /// Published calls whose place in time the store does not state.
    pub unplaced_tools: usize,
    /// Selected ended turns whose rows differ from their `turn_usage` row.
    pub unreconciled_turns: usize,
    /// For each published `AskUserQuestion` call, in time order, the
    /// milliseconds between its issuing and the start of its execution.
    pub question_wait_ms: Vec<i64>,
}

/// What one import of a session store publishes, and what it reports.
#[derive(Debug, Default)]
pub struct Parsed {
    pub preview: super::preview::Evidence,
    pub events: Vec<EventEnvelope>,
    pub diagnostics: Diagnostics,
}

/// One row of `turn_usage`: the engine's own total of a turn.
#[derive(Clone, Debug, PartialEq, Eq)]
struct TurnRow {
    turn_id: String,
    status: String,
    started_at: i64,
    model_request_count: i64,
    tool_call_count: i64,
    input_tokens: i64,
    output_tokens: i64,
}

impl TurnRow {
    fn of_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            turn_id: row.get(0)?,
            status: row.get(1)?,
            started_at: row.get(2)?,
            model_request_count: row.get(3)?,
            tool_call_count: row.get(4)?,
            input_tokens: row.get(5)?,
            output_tokens: row.get(6)?,
        })
    }
}

/// One row of `model_usage`: one attempt of a logical request.
#[derive(Clone, Debug, PartialEq, Eq)]
struct RequestRow {
    logical_request_id: String,
    attempt_index: i64,
    turn_id: Option<String>,
    query_source: String,
    model_id: String,
    variant: Option<String>,
    status: String,
    started_at: i64,
    completed_at: Option<i64>,
    duration_ms: Option<i64>,
    input_tokens: i64,
    output_tokens: i64,
    reasoning_tokens: i64,
    cache_creation_input_tokens: i64,
    cache_read_input_tokens: i64,
    computed_total_tokens: i64,
    provider_total_tokens: Option<i64>,
}

impl RequestRow {
    fn of_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            logical_request_id: row.get(0)?,
            attempt_index: row.get(1)?,
            turn_id: row.get(2)?,
            query_source: row.get(3)?,
            model_id: row.get(4)?,
            variant: row.get(5)?,
            status: row.get(6)?,
            started_at: row.get(7)?,
            completed_at: row.get(8)?,
            duration_ms: row.get(9)?,
            input_tokens: row.get(10)?,
            output_tokens: row.get(11)?,
            reasoning_tokens: row.get(12)?,
            cache_creation_input_tokens: row.get(13)?,
            cache_read_input_tokens: row.get(14)?,
            computed_total_tokens: row.get(15)?,
            provider_total_tokens: row.get(16)?,
        })
    }

    /// The turn the row belongs to, if it names one.
    fn turn(&self) -> Option<&str> {
        self.turn_id.as_deref().filter(|turn| !turn.is_empty())
    }
}

/// One row of `tool_usage`: one tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ToolRow {
    tool_call_id: String,
    turn_id: Option<String>,
    tool_name: String,
    side_effect_scope: Option<String>,
    status: String,
    error_type: Option<String>,
    started_at: i64,
    completed_at: Option<i64>,
    duration_ms: Option<i64>,
    time_to_first_output_ms: Option<i64>,
}

impl ToolRow {
    fn of_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        Ok(Self {
            tool_call_id: row.get(0)?,
            turn_id: row.get(1)?,
            tool_name: row.get(2)?,
            side_effect_scope: row.get(3)?,
            status: row.get(4)?,
            error_type: row.get(5)?,
            started_at: row.get(6)?,
            completed_at: row.get(7)?,
            duration_ms: row.get(8)?,
            time_to_first_output_ms: row.get(9)?,
        })
    }

    fn turn(&self) -> Option<&str> {
        self.turn_id.as_deref().filter(|turn| !turn.is_empty())
    }

    /// Whether the engine gave the call a synthetic result that its real
    /// result replaces when it lands. The status is judged together with the
    /// error type, since a real result that succeeds leaves the type.
    fn synthetic(&self) -> bool {
        self.status == "error" && self.error_type.as_deref() == Some(SYNTHETIC_ERROR)
    }

    /// Whether the row may still change: the call is running, or its real
    /// result has not replaced a synthetic one. Such a call is pending while
    /// the session may still grow.
    fn pending(&self) -> bool {
        self.status == "running" || self.synthetic()
    }

    /// Where the tool itself ran: the start of its execution and its running
    /// time, when the row states both.
    fn execution(&self) -> Option<(i64, i64)> {
        let completed_at = self.completed_at?;
        let duration_ms = self.duration_ms?;
        let back = self.time_to_first_output_ms?;
        // A call that never ran states two zeros, and so does a call whose
        // real result failed or was called off after a synthetic one had
        // taken its place.
        let never_ran =
            matches!(self.status.as_str(), "error" | "cancelled") && duration_ms == 0 && back == 0;
        if never_ran || back < duration_ms || duration_ms < 0 {
            return None;
        }
        Some((completed_at.checked_sub(back)?, duration_ms))
    }
}

/// A range unit: a turn with all of its rows, or a row that names no turn.
#[derive(Debug, Default)]
struct Unit {
    /// The engine's total of the turn; absent until the turn ends.
    turn: Option<TurnRow>,
    requests: Vec<RequestRow>,
    tools: Vec<ToolRow>,
}

impl Unit {
    /// Whether the turn has ended: the engine wrote its total, and the total
    /// is not one the engine states while the turn still runs.
    fn ended(&self) -> bool {
        self.turn
            .as_ref()
            .is_some_and(|turn| turn.status != "running")
    }

    /// The earliest start among what the unit holds. It is the start point
    /// `--finalize` takes for an open turn, and the one of a row that names
    /// no turn.
    fn earliest_start(&self) -> Option<i64> {
        self.requests
            .iter()
            .map(|request| request.started_at)
            .chain(self.tools.iter().map(|tool| tool.started_at))
            .min()
    }
}

/// What names a unit: a row that names no turn, or the ID of its turn.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum UnitKey {
    Alone(String),
    Turn(String),
}

/// Read one ZCode session store and select one session of it.
///
/// The store is opened read-only and read in one transaction, so recognition,
/// the reconciliation and the records are one state of it. The session is
/// read whole; the bounds of `filter` decide only what is published.
///
/// # Errors
/// Fails before writes when the file is not a ZCode session store, the
/// session is not named or not in the store, its engine is missing or older
/// than [`MIN_ENGINE`], two rows hold different content under one identity,
/// a selected request states a total that is not its input plus its output,
/// or a selected tool call states a running time longer than its span.
pub fn parse(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    file: &Path,
    filter: &ZcodeFilter,
) -> Result<Parsed, String> {
    let session = source_anchor.filter(|anchor| !anchor.is_empty()).ok_or_else(|| {
        "会话库存有用户的所有会话，请用 --source-anchor 指定要导入的 session.id (missing_source_anchor)"
            .to_owned()
    })?;
    let mut connection = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(|err| format!("无法打开 ZCode 会话库: {err}"))?;
    let store = connection
        .transaction()
        .map_err(|err| format!("无法读取 ZCode 会话库: {err}"))?;
    recognize(&store)?;
    let version = session_version(&store, session)?;
    if engine(&version).is_none_or(|engine| engine < MIN_ENGINE) {
        let (major, minor, patch) = MIN_ENGINE;
        return Err(format!(
            "会话由 ZCode 核心版本 {version} 写出，支持范围从 {major}.{minor}.{patch} 起 (unsupported_engine_version)"
        ));
    }
    let anchor = PublicAnchor::derive(SOURCE_NAME, session);

    let turns: HashMap<String, TurnRow> = read_rows(&store, SQL_TURNS, session, TurnRow::of_row)?
        .into_iter()
        .map(|turn| (turn.turn_id.clone(), turn))
        .collect();
    // Rows of one identity: the same content twice is one row read twice,
    // and different content cannot be told apart.
    let requests = distinct(
        read_rows(&store, SQL_REQUESTS, session, RequestRow::of_row)?,
        RequestRow::identity,
    )?;
    let tools = distinct(
        read_rows(&store, SQL_TOOLS, session, ToolRow::of_row)?,
        |tool| tool.tool_call_id.clone(),
    )?;

    let mut units: BTreeMap<UnitKey, Unit> = BTreeMap::new();
    for request in requests {
        let key = request.turn().map_or_else(
            || UnitKey::Alone(request.identity()),
            |turn| UnitKey::Turn(turn.to_owned()),
        );
        units.entry(key).or_default().requests.push(request);
    }
    for tool in tools {
        let key = tool.turn().map_or_else(
            || UnitKey::Alone(tool.tool_call_id.clone()),
            |turn| UnitKey::Turn(turn.to_owned()),
        );
        units.entry(key).or_default().tools.push(tool);
    }
    for (turn_id, turn) in &turns {
        // A turn whose total states rows the store does not hold is a unit
        // of its own, so that a range selects it by its start and the
        // reconciliation counts it.
        units
            .entry(UnitKey::Turn(turn_id.clone()))
            .or_default()
            .turn = Some(turn.clone());
    }

    let context = Context {
        run_id,
        producer_instance_id,
        anchor: &anchor,
    };
    let mut parsed = Parsed::default();
    parsed.preview.observe_version(Some(&version));
    for (key, unit) in units {
        let start = match &key {
            // A row that names no turn is a unit of its own, by its own start.
            UnitKey::Alone(_) => unit.earliest_start(),
            // A turn is selected by the time of the prompt that began it.
            UnitKey::Turn(_) if unit.ended() => unit.turn.as_ref().map(|turn| turn.started_at),
            // An open turn has no start point yet, and the engine may still
            // rewrite its rows: nothing of it is published before
            // `--finalize`, which states that the session has stopped. Its
            // calls that are pending on their own are counted like the rest.
            UnitKey::Turn(_) => {
                let start = unit.earliest_start();
                if !filter.finalize {
                    if start.is_none_or(|at| filter.selects(at)) {
                        parsed.diagnostics.open_turns += 1;
                        parsed.diagnostics.pending_tools +=
                            unit.tools.iter().filter(|tool| tool.pending()).count();
                    }
                    continue;
                }
                start
            }
        };
        if start.is_some_and(|at| !filter.selects(at)) {
            continue;
        }
        if !unit.requests.is_empty()
            || unit
                .tools
                .iter()
                .any(|tool| filter.finalize || !tool.pending())
        {
            parsed.preview.time(start);
        }
        for request in &unit.requests {
            parsed.events.push(context.request(request)?);
        }
        for tool in &unit.tools {
            if tool.pending() && !filter.finalize {
                parsed.diagnostics.pending_tools += 1;
                continue;
            }
            let (event, execution) = context.tool(tool)?;
            match execution {
                Some((start, _)) => {
                    if tool.tool_name == QUESTION_TOOL
                        && let Some(wait) = start.checked_sub(tool.started_at)
                    {
                        parsed.diagnostics.question_wait_ms.push(wait);
                    }
                }
                None => parsed.diagnostics.unplaced_tools += 1,
            }
            parsed.events.push(event);
        }
        if let (UnitKey::Turn(_), Some(turn)) = (&key, unit.turn.as_ref().filter(|_| unit.ended()))
            && !reconciles(turn, &unit)
        {
            parsed.diagnostics.unreconciled_turns += 1;
        }
    }
    // File order is time order; a request comes before a call of one time.
    parsed.events.sort_by_key(|event| event.recorded_at_ms);
    parsed.diagnostics.question_wait_ms.sort_unstable();
    Ok(parsed)
}

impl RequestRow {
    /// What tells one attempt of a logical request from another.
    fn identity(&self) -> String {
        format!("{}#{}", self.logical_request_id, self.attempt_index)
    }
}

/// Read the rows of one table that belong to `session`.
fn read_rows<T>(
    store: &Transaction<'_>,
    sql: &str,
    session: &str,
    of_row: fn(&rusqlite::Row<'_>) -> rusqlite::Result<T>,
) -> Result<Vec<T>, String> {
    let unreadable =
        |err: rusqlite::Error| format!("ZCode 会话库的行无法按契约读取: {err} (invalid_zcode_row)");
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
            Entry::Occupied(first) => {
                if first.get() != &row {
                    return Err(format!(
                        "ZCode 会话库里同一个身份 `{}` 有两条内容不同的记录 (conflicting_record)",
                        first.key()
                    ));
                }
            }
            Entry::Vacant(slot) => {
                slot.insert(row.clone());
                out.push(row);
            }
        }
    }
    Ok(out)
}

/// Whether a file is a ZCode session store this adapter reads: the
/// migration that introduced the usage tables is applied, and the four
/// tables hold every column the adapter reads.
fn recognize(store: &Transaction<'_>) -> Result<(), String> {
    const TABLE: &str =
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1)";
    let unsupported = |what: String| format!("不是 ZCode 会话库：{what} (unsupported_zcode_store)");
    let exists = |sql: &'static str, name: &str| {
        store
            .query_row(sql, [name], |row| row.get(0))
            .map_err(|err| unsupported(format!("无法读取（{err}）")))
    };
    for table in [
        "schema_migration",
        "session",
        "turn_usage",
        "model_usage",
        "tool_usage",
    ] {
        if !exists(TABLE, table)? {
            return Err(unsupported(format!("缺少表 `{table}`")));
        }
    }
    let migrated: bool = store
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM schema_migration WHERE id = ?1)",
            [USAGE_MIGRATION],
            |row| row.get(0),
        )
        .map_err(|err| unsupported(format!("无法读取迁移表（{err}）")))?;
    if !migrated {
        return Err(unsupported(format!(
            "迁移表不含 `{USAGE_MIGRATION}`，用量表还不存在"
        )));
    }
    for (table, columns) in COLUMNS {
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
    Ok(())
}

/// The core version that wrote `session`, as `session.version` states it.
fn session_version(store: &Transaction<'_>, session: &str) -> Result<String, String> {
    let version: Option<Option<String>> = store
        .query_row(
            "SELECT version FROM session WHERE id = ?1",
            [session],
            |row| row.get(0),
        )
        .optional()
        .map_err(|err| format!("无法读取 ZCode 会话库: {err}"))?;
    version
        .ok_or_else(|| {
            "--source-anchor 在会话库里没有对应的会话 (source_anchor_mismatch)".to_owned()
        })?
        .filter(|version| !version.trim().is_empty())
        .ok_or_else(|| "会话没有记录写入它的核心版本 (missing_engine_version)".to_owned())
}

fn engine(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.').map(|part| {
        let digits: String = part.chars().take_while(char::is_ascii_digit).collect();
        digits.parse::<u64>().ok()
    });
    Some((parts.next()??, parts.next()??, parts.next()??))
}

/// Whether the rows of an ended turn equal the total the engine states for
/// it, counted as the engine counts: a compaction is a request, the call
/// that writes the title of the session is not.
fn reconciles(turn: &TurnRow, unit: &Unit) -> bool {
    let requests: Vec<&RequestRow> = unit
        .requests
        .iter()
        .filter(|request| request.query_source != TITLE_SOURCE)
        .collect();
    let sum = |of: fn(&RequestRow) -> i64| -> i128 {
        requests.iter().map(|request| i128::from(of(request))).sum()
    };
    i128::from(turn.model_request_count) == i128::try_from(requests.len()).unwrap_or(i128::MAX)
        && i128::from(turn.tool_call_count) == i128::try_from(unit.tools.len()).unwrap_or(i128::MAX)
        && i128::from(turn.input_tokens) == sum(|request| request.input_tokens)
        && i128::from(turn.output_tokens) == sum(|request| request.output_tokens)
}

/// The category of a tool call, by its name and by the scope the engine
/// states for it. No argument is read.
fn classify_tool_category(name: &str, side_effect_scope: Option<&str>) -> &'static str {
    if name.starts_with("mcp__") || side_effect_scope.is_none_or(str::is_empty) {
        return "mcp_call";
    }
    match name {
        "Bash" => "shell_exec",
        "Read" => "file_read",
        "Edit" | "Write" => "file_write",
        "WebFetch" | "WebSearch" => "web_fetch",
        "Agent" => "subagent_spawn",
        "Skill" => "skill_load",
        _ => "zcode_tool",
    }
}

/// The usage of one request row, and the numbers the row states.
///
/// The engine stores zero for a count the provider did not send. Every
/// count at zero therefore states nothing: the usage is unknown and the
/// record declares `missing_usage`. A count the row does state is exact,
/// whatever the status of the request, since the engine counts the usage a
/// provider sends with a failed response in the total of the turn.
///
/// # Errors
/// A negative count, a cache read or a reasoning count above the count it
/// is part of, or a total that is not the input plus the output, means the
/// columns no longer say what this contract maps (`zcode_usage_mismatch`).
fn request_usage(
    row: &RequestRow,
    gaps: &mut Vec<&'static str>,
) -> Result<(NormalizedUsage, Value), String> {
    let mismatch = |what: &str| {
        format!(
            "ZCode 会话库里请求 `{}` 的用量自相矛盾：{what} (zcode_usage_mismatch)",
            row.logical_request_id
        )
    };
    let count = |value: i64, what: &str| u64::try_from(value).map_err(|_| mismatch(what));
    let input = count(row.input_tokens, "输入为负数")?;
    let output = count(row.output_tokens, "输出为负数")?;
    let cache_read = count(row.cache_read_input_tokens, "缓存读取为负数")?;
    let reasoning = count(row.reasoning_tokens, "推理为负数")?;
    let cache_creation = count(row.cache_creation_input_tokens, "缓存创建为负数")?;
    if i128::from(row.computed_total_tokens) != i128::from(input) + i128::from(output) {
        return Err(mismatch("总量不等于输入加输出"));
    }
    // A zero in these two columns is the default of a field the provider
    // left out, never a disclosed zero: it is published only above zero.
    let mut raw = Map::new();
    let disclosed = [
        ("input_tokens", Some(input)),
        ("output_tokens", Some(output)),
        ("cache_read_input_tokens", Some(cache_read)),
        ("reasoning_tokens", (reasoning > 0).then_some(reasoning)),
        (
            "cache_creation_input_tokens",
            (cache_creation > 0).then_some(cache_creation),
        ),
        (
            "computed_total_tokens",
            Some(count(row.computed_total_tokens, "总量为负数")?),
        ),
        (
            "provider_total_tokens",
            row.provider_total_tokens
                .map(|total| count(total, "服务商总量为负数"))
                .transpose()?,
        ),
    ];
    for (name, value) in disclosed {
        if let Some(value) = value {
            raw.insert(name.to_owned(), Value::from(value));
        }
    }
    if input == 0 && output == 0 && cache_read == 0 && reasoning == 0 && cache_creation == 0 {
        gaps.push("missing_usage");
        return Ok((NormalizedUsage::default(), Value::Object(raw)));
    }
    let usage = NormalizedUsage {
        input_tokens: Some(input),
        // The engine derives the input from the provider's figures and
        // discloses no uncached count of its own.
        uncached_input_tokens: None,
        cache_read_input_tokens: Some(cache_read),
        cache_write_input_tokens: (cache_creation > 0).then_some(cache_creation),
        output_tokens: Some(output),
        reasoning_output_tokens: (reasoning > 0).then_some(reasoning),
    };
    usage
        .validate_subset_invariants()
        .map_err(|err| mismatch(&err))?;
    Ok((usage, Value::Object(raw)))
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

    /// One attempt of a logical request. The store links a request to its
    /// turn and to no message, so there is no `native_message_id`.
    fn request(&self, row: &RequestRow) -> Result<EventEnvelope, String> {
        if row.logical_request_id.is_empty() {
            return Err("ZCode 会话库里有一条请求缺少逻辑请求 ID (invalid_zcode_row)".to_owned());
        }
        let attempt_index = u64::try_from(row.attempt_index).map_err(|_| {
            "ZCode 会话库里请求的逻辑 ID 带负的尝试序号 (invalid_zcode_row)".to_owned()
        })?;
        let key = RecordKey::Zcode {
            native_id: row.logical_request_id.clone(),
            part: ZcodePart::Request { attempt_index },
        };
        let mut gaps: Vec<&str> = Vec::new();
        let status = match row.status.as_str() {
            "completed" => RunStatus::Succeeded,
            "cancelled" => RunStatus::Cancelled,
            "error" => RunStatus::Failed,
            _ => {
                gaps.push("unknown_request_status");
                RunStatus::Incomplete
            }
        };
        let (usage, raw_usage) = if gaps.is_empty() {
            let (usage, raw) = request_usage(row, &mut gaps)?;
            (usage, Some(raw))
        } else {
            (NormalizedUsage::default(), None)
        };
        let latency = row.duration_ms.and_then(|ms| u64::try_from(ms).ok());
        if row.completed_at.is_none() || latency.is_none() {
            gaps.push("missing_timestamp");
        }
        Ok(EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: Some(row.identity()),
            run_id: self.run_id.to_owned(),
            recorded_at_ms: row.completed_at.or(Some(row.started_at)),
            payload: EventPayload::RequestCompleted {
                request_id: key.entity(self.run_id),
                native_message_id: None,
                raw_model_id: if row.model_id.is_empty() {
                    UNKNOWN.to_owned()
                } else {
                    row.model_id.clone()
                },
                effort: EffortTriple {
                    configured_effort: None,
                    requested_effort: row
                        .variant
                        .as_deref()
                        .filter(|variant| !variant.is_empty())
                        .map(ToOwned::to_owned),
                    reported_effort: None,
                },
                status,
                started_at_ms: Some(row.started_at),
                ended_at_ms: row.completed_at,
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

    /// One tool call, and where the tool itself ran when the row states it.
    /// The store links a call to its turn and to no request.
    fn tool(&self, row: &ToolRow) -> Result<(EventEnvelope, Option<(i64, i64)>), String> {
        if row.tool_call_id.is_empty() {
            return Err("ZCode 会话库里有一条工具调用缺少调用 ID (invalid_zcode_row)".to_owned());
        }
        // The running time is part of the span between the issuing of the
        // call and its end; a longer one means the columns say something
        // other than what this contract maps.
        if let (Some(completed_at), Some(duration_ms)) = (row.completed_at, row.duration_ms)
            && i128::from(duration_ms) > i128::from(completed_at) - i128::from(row.started_at)
        {
            return Err(format!(
                "ZCode 会话库里工具调用 `{}` 的执行时长超过它的起止跨度 (tool_duration_exceeds_span)",
                row.tool_call_id
            ));
        }
        let key = RecordKey::Zcode {
            native_id: row.tool_call_id.clone(),
            part: ZcodePart::Tool,
        };
        let (status, mut gaps): (ToolStatus, Vec<&str>) = match row.status.as_str() {
            "completed" => (ToolStatus::Succeeded, Vec::new()),
            "error" => (
                match row.error_type.as_deref() {
                    Some("tool_timeout") => ToolStatus::TimedOut,
                    // The call was called off, or refused before it ran.
                    Some("tool_cancelled") | Some("permission_denied") => ToolStatus::Cancelled,
                    _ => ToolStatus::Failed,
                },
                Vec::new(),
            ),
            "cancelled" => (ToolStatus::Cancelled, Vec::new()),
            // Reached only under `--finalize`: the call has not ended.
            "running" => (ToolStatus::Unknown, vec!["missing_tool_result"]),
            _ => (ToolStatus::Unknown, vec!["unknown_tool_status"]),
        };
        // Only a call that ended by a status the contract names carries the
        // time it ran. Such a call without a place says so by its gap; a
        // call still running, or in a status the contract does not name,
        // already states why it carries none.
        let execution = row.execution().filter(|_| gaps.is_empty());
        let (started_at_ms, ended_at_ms) = match execution {
            Some((start, duration)) => (Some(start), start.checked_add(duration)),
            None => {
                if gaps.is_empty() {
                    gaps.push("missing_timestamp");
                }
                (None, None)
            }
        };
        Ok((
            EventEnvelope {
                schema_version: EVENT_SCHEMA_VERSION,
                ingest_event_id: key.encode(),
                native_event_id: Some(row.tool_call_id.clone()),
                run_id: self.run_id.to_owned(),
                recorded_at_ms: row.completed_at.or(Some(row.started_at)),
                payload: EventPayload::ToolCallCompleted {
                    tool_call_id: key.entity(self.run_id),
                    native_item_id: Some(row.tool_call_id.clone()),
                    request_id: None,
                    parent_tool_call_id: None,
                    tool_name: if row.tool_name.is_empty() {
                        "unknown_tool".to_owned()
                    } else {
                        row.tool_name.clone()
                    },
                    tool_category: classify_tool_category(
                        &row.tool_name,
                        row.side_effect_scope.as_deref(),
                    )
                    .to_owned(),
                    status,
                    attempt_count: 1,
                    started_at_ms,
                    ended_at_ms,
                    provenance: self.provenance(&gaps),
                },
            },
            execution,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(
        status: &str,
        error_type: Option<&str>,
        duration: Option<i64>,
        back: Option<i64>,
    ) -> ToolRow {
        ToolRow {
            tool_call_id: "call_1".into(),
            turn_id: Some("turn_1".into()),
            tool_name: "Bash".into(),
            side_effect_scope: Some("system".into()),
            status: status.into(),
            error_type: error_type.map(ToOwned::to_owned),
            started_at: 1_000,
            completed_at: Some(1_500),
            duration_ms: duration,
            time_to_first_output_ms: back,
        }
    }

    #[test]
    fn a_version_is_three_leading_numbers() {
        assert_eq!(engine("0.18.4"), Some((0, 18, 4)));
        assert_eq!(engine("0.16.9-beta.2"), Some((0, 16, 9)));
        assert_eq!(engine("0.16"), None);
        assert_eq!(engine(""), None);
        assert_eq!(engine("unknown"), None);
        assert!(engine("0.16.9").unwrap() >= MIN_ENGINE);
        assert!(engine("0.16.8").unwrap() < MIN_ENGINE);
    }

    #[test]
    fn a_call_runs_from_its_end_back_by_the_column() {
        // The wait before the execution, 400 ms here, is not part of the time.
        assert_eq!(
            tool("completed", None, Some(80), Some(120)).execution(),
            Some((1_380, 80))
        );
        // Equal column and running time: the call ended as it ran.
        assert_eq!(
            tool("completed", None, Some(500), Some(500)).execution(),
            Some((1_000, 500))
        );
    }

    #[test]
    fn a_call_with_no_stated_place_gives_none() {
        // The column is absent, or shorter than the running time.
        assert_eq!(tool("completed", None, Some(80), None).execution(), None);
        assert_eq!(
            tool("completed", None, Some(80), Some(60)).execution(),
            None
        );
        assert_eq!(tool("completed", None, None, Some(120)).execution(), None);
        assert_eq!(
            tool("completed", None, Some(80), Some(120)).execution(),
            Some((1_380, 80))
        );
        // An error or a cancellation with both zero: the call never ran, or
        // its real result landed after a synthetic one.
        assert_eq!(
            tool("error", Some("tool_execution_failed"), Some(0), Some(0)).execution(),
            None
        );
        assert_eq!(
            tool("cancelled", Some("tool_cancelled"), Some(0), Some(0)).execution(),
            None
        );
        // A call that ran and then failed keeps the time it ran.
        assert_eq!(
            tool("error", Some("tool_timeout"), Some(900), Some(900)).execution(),
            Some((600, 900))
        );
        // A completed call that took no time is placed at its end.
        assert_eq!(
            tool("completed", None, Some(0), Some(0)).execution(),
            Some((1_500, 0))
        );
        // The column points before the start of time.
        assert_eq!(
            ToolRow {
                completed_at: Some(i64::MIN + 10),
                ..tool("completed", None, Some(5), Some(20))
            }
            .execution(),
            None
        );
    }

    #[test]
    fn the_synthetic_state_is_a_status_with_an_error_type() {
        let mut call = tool("error", Some(SYNTHETIC_ERROR), Some(0), Some(0));
        assert!(call.synthetic());
        // A real result that succeeds leaves the error type in the row.
        call.status = "completed".into();
        assert!(!call.synthetic());
        call.status = "error".into();
        call.error_type = Some("tool_execution_failed".into());
        assert!(!call.synthetic());
        call.status = "cancelled".into();
        call.error_type = Some(SYNTHETIC_ERROR.into());
        assert!(!call.synthetic());
    }

    #[test]
    fn a_category_comes_from_the_name_and_the_scope() {
        assert_eq!(classify_tool_category("Bash", Some("system")), "shell_exec");
        assert_eq!(
            classify_tool_category("Read", Some("workspace")),
            "file_read"
        );
        assert_eq!(
            classify_tool_category("Edit", Some("workspace")),
            "file_write"
        );
        assert_eq!(
            classify_tool_category("Write", Some("workspace")),
            "file_write"
        );
        assert_eq!(
            classify_tool_category("WebFetch", Some("network")),
            "web_fetch"
        );
        assert_eq!(
            classify_tool_category("WebSearch", Some("network")),
            "web_fetch"
        );
        assert_eq!(
            classify_tool_category("Agent", Some("session")),
            "subagent_spawn"
        );
        assert_eq!(
            classify_tool_category("Skill", Some("session")),
            "skill_load"
        );
        assert_eq!(
            classify_tool_category("AskUserQuestion", Some("userInteraction")),
            "zcode_tool"
        );
        assert_eq!(
            classify_tool_category("TodoWrite", Some("none")),
            "zcode_tool"
        );
        // A tool of an MCP server, whatever its scope, and a built-in name
        // that states no scope.
        assert_eq!(
            classify_tool_category("mcp__node_repl__js", Some("workspace")),
            "mcp_call"
        );
        assert_eq!(
            classify_tool_category("mcp__server__tool", None),
            "mcp_call"
        );
        assert_eq!(classify_tool_category("webReader", None), "mcp_call");
        assert_eq!(
            classify_tool_category("analyze_image", Some("")),
            "mcp_call"
        );
        assert_eq!(classify_tool_category("", None), "mcp_call");
    }

    #[test]
    fn a_bound_selects_a_start_point_inclusively() {
        let filter = ZcodeFilter {
            since_ms: Some(10),
            until_ms: Some(20),
            finalize: false,
        };
        assert!(!filter.selects(9));
        assert!(filter.selects(10));
        assert!(filter.selects(20));
        assert!(!filter.selects(21));
        assert!(ZcodeFilter::default().selects(i64::MIN));
        assert!(ZcodeFilter::default().selects(i64::MAX));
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

    fn turn(requests: i64, tools: i64, input: i64, output: i64) -> TurnRow {
        TurnRow {
            turn_id: "turn_1".into(),
            status: "completed".into(),
            started_at: 1_000,
            model_request_count: requests,
            tool_call_count: tools,
            input_tokens: input,
            output_tokens: output,
        }
    }

    fn request(source: &str, input: i64, output: i64) -> RequestRow {
        RequestRow {
            logical_request_id: "req_1".into(),
            attempt_index: 0,
            turn_id: Some("turn_1".into()),
            query_source: source.into(),
            model_id: "GLM-5.4".into(),
            variant: Some("max".into()),
            status: "completed".into(),
            started_at: 1_050,
            completed_at: Some(2_000),
            duration_ms: Some(950),
            input_tokens: input,
            output_tokens: output,
            reasoning_tokens: 0,
            cache_creation_input_tokens: 0,
            cache_read_input_tokens: 0,
            computed_total_tokens: input + output,
            provider_total_tokens: None,
        }
    }

    #[test]
    fn a_turn_reconciles_as_the_engine_counts_it() {
        let mut unit = Unit {
            requests: vec![request("main_turn", 100, 10), request("compact", 50, 5)],
            tools: vec![tool("completed", None, Some(80), Some(120))],
            ..Unit::default()
        };
        assert!(reconciles(&turn(2, 1, 150, 15), &unit));
        // The call that writes the title is left out, as the engine does.
        unit.requests.push(request(TITLE_SOURCE, 999, 99));
        assert!(reconciles(&turn(2, 1, 150, 15), &unit));
        // A turn that holds nothing but a compaction states one request.
        let compaction = Unit {
            requests: vec![request("compact", 50, 5)],
            ..Unit::default()
        };
        assert!(reconciles(&turn(1, 0, 50, 5), &compaction));
        // A missing row, and a total the rows add up to less than.
        assert!(!reconciles(&turn(3, 1, 150, 15), &unit));
        assert!(!reconciles(&turn(2, 1, 151, 15), &unit));
        assert!(!reconciles(&turn(2, 1, 150, 14), &unit));
        assert!(!reconciles(&turn(2, 2, 150, 15), &unit));
    }

    #[test]
    fn a_turn_ends_with_a_total_that_is_not_still_running() {
        let mut unit = Unit::default();
        assert!(!unit.ended());
        unit.turn = Some(turn(1, 0, 0, 0));
        assert!(unit.ended());
        unit.turn.as_mut().unwrap().status = "cancelled".into();
        assert!(unit.ended());
        unit.turn.as_mut().unwrap().status = "running".into();
        assert!(!unit.ended());
    }
}
