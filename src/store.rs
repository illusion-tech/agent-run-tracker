//! JSONL 事实源写入与本地派生 SQLite（`telemetry.db`）幂等归并查询。

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::json;

use crate::adapters::codex::{DESKTOP_SOURCE, complete_summary_usage, desktop_request_identity};
use crate::cache_file;
use crate::catalog::{StreamView, is_damaged};
use crate::counter::{Reading, attribute};
use crate::coverage::{
    ApiReading, Cost, CostShare, Part, Row as CoverageRow, RunNode, RunUsage, cover,
};
use crate::dedup::tool_time_stats;
use crate::identity::{Claim, DesktopRecord, RecordKey, SummaryPart};
use crate::layout::{
    ReadLayout, Section, SourceError, is_case_alias, is_pr_source, pr_file_path, repo_location,
    repo_sources, repo_sources_partial,
};
use crate::rules::{Metric, describe, projection_violations};
use crate::schema::{
    Completeness, CounterStreamKey, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode,
    MetricScope, NormalizedUsage, PrSyncRecord, RunStatus, SCHEMA_VERSION, has_declared_usage_gap,
};
use crate::usage::{self, Bounds, FIELDS, Semantics};

/// The one admission of a record into the projection, for records of this
/// business repository and context records alike.
fn admit(event: &EventEnvelope, file: &Path, line: usize) -> Result<(), String> {
    require_event_version(event, file, line)?;
    let violations = projection_violations(event);
    if violations.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{} 第 {line} 条 `{}`: {}",
            file.display(),
            event.ingest_event_id,
            describe(&violations)
        ))
    }
}

/// Run files hold one event contract. ART never appends to or projects a Run
/// that still holds records of an earlier contract; collect it again instead.
pub(crate) fn require_event_version(
    event: &EventEnvelope,
    file: &Path,
    line: usize,
) -> Result<(), String> {
    if event.schema_version == EVENT_SCHEMA_VERSION {
        return Ok(());
    }
    Err(format!(
        "{} 第 {line} 行为 schema_version {}，当前仅支持 {EVENT_SCHEMA_VERSION}；请从原始日志重新采集该 Run (unsupported_schema_version)",
        file.display(),
        event.schema_version
    ))
}

/// 一个 (repo, pr_number) 只有一个合法来源。报错列出实际来源和该身份对应的路径。
pub(crate) fn parse_pr_source(
    layout: &mut ReadLayout<'_>,
    file: &Path,
    content: &str,
) -> Result<PrSyncRecord, String> {
    let mut record: PrSyncRecord = serde_json::from_str(content)
        .map_err(|err| format!("{}: PR 记录类型校验失败: {err}", file.display()))?;
    if record.schema_version != SCHEMA_VERSION {
        return Err(format!(
            "{}: 不支持的 schema_version {}",
            file.display(),
            record.schema_version
        ));
    }
    let source = layout
        .section(&record.repo, Section::Prs)
        .map_err(|err| format!("{}: {err}", file.display()))?;
    record.repo.clone_from(&source.key);
    let expected = pr_file_path(&source.path, record.pr_number);
    if file != expected {
        return Err(format!(
            "PR {}#{} 的源文件路径冲突: {}，应为 {}",
            record.repo,
            record.pr_number,
            file.display(),
            expected.display()
        ));
    }
    Ok(record)
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RunListRow {
    pub run_id: String,
    pub task_id: Option<String>,
    pub role: String,
    pub status: Option<String>,
    pub completeness: Option<String>,
    pub gap_reason: Option<String>,
    pub commit_count: usize,
    pub wall_time_ms: Option<u64>,
}

/// 按 PR 计数，避免同一 PR 的多个提交或 Run 重复计入返工。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrReworkSummary {
    pub zero_round_prs: usize,
    pub reworked_prs: usize,
    pub unknown_prs: usize,
    /// 已采集轮次之和。没有已知样本时为 `None`。
    pub observed_rounds: Option<u64>,
}

/// 按 Task 汇总的可信统计视图。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct TaskSummary {
    pub task_id: String,
    pub total_runs: usize,
    pub complete_runs: usize,
    pub failed_or_cancelled_runs: usize,
    pub no_commit_runs: usize,
    pub pr_rework: PrReworkSummary,
    /// 完整总量（若任意纳入汇总的 Run 缺失初始基线或用量未知，则为 `None`）。
    pub input_tokens: Option<u64>,
    /// 已观测净增量（即便缺失初始基线、完整总量未知时，仍保留已确认的观测增量）。
    pub observed_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub observed_output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    /// 完整的 SDK/价目表估算成本（仅纳入未抑制的 Run，绝不含私人实付账单）；证据不能确定完整估算时为空。
    pub estimated_cost_usd: Option<f64>,
    /// 已观测的估算成本下界；没有任何金额证据时为空，明确披露为零时为 0。
    pub observed_estimated_cost_usd: Option<f64>,
    /// 完整的运行级 API 耗时（如 Claude Code `result.duration_api_ms`），与单次请求延迟严格分离；
    /// 同一条流有多个读数而上游未说明其关系时为空。
    pub run_api_duration_ms: Option<u64>,
    /// 已观测的运行级 API 耗时下界：每条流取最大的读数，各流相加。
    pub observed_run_api_duration_ms: Option<u64>,
    /// 观测到的逐请求模型调用记录数（仅统计逐请求事件，不把整轮累计快照或运行级汇总算作单次请求）。
    pub single_model_requests: usize,
    /// 运行级按模型汇总记录数（如 Claude Code `result.modelUsage`，不含逐请求证据）。
    pub run_level_usage_summaries: usize,
    /// 累计轮次快照数（`metric_mode = cumulative_snapshot`）。
    pub cumulative_turn_snapshots: usize,
    /// 实际模型请求次数是否已知（仅有运行级汇总或累计快照、缺少逐请求证据时为 `false`）。
    pub request_count_known: bool,
    /// 单次模型请求延迟是否已知（仅有运行级 API 耗时时为 `false`）。
    pub request_latency_known: bool,
    pub effort_distribution: BTreeMap<String, usize>,
    pub tool_logical_calls: usize,
    pub tool_total_attempts: u64,
    pub tool_cumulative_time_ms: u64,
    pub tool_active_time_ms: u64,
    /// 是否存在不确定覆盖、缺基线、缺时间戳或子树部分覆盖。
    pub uncertain_coverage: bool,
    pub coverage_warnings: Vec<String>,
    pub runs: Vec<RunListRow>,
}

/// 全局汇总统计视图（`art report summary`）。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct GlobalSummary {
    pub total_tasks: usize,
    pub pr_rework: PrReworkSummary,
    pub total_runs: usize,
    pub complete_runs: usize,
    pub failed_or_cancelled_runs: usize,
    pub total_requests: usize,
    pub total_tool_calls: usize,
    pub model_effort_requests: BTreeMap<String, usize>,
}

/// 缺口与未解析提交诊断视图（`art report doctor`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DoctorReport {
    pub completeness_gaps: Vec<CompletenessGap>,
    pub unresolved_commits: Vec<UnresolvedCommit>,
    pub missing_rework_rounds: Vec<PrReworkGap>,
}

/// 未采集评审返工轮次的 PR。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrReworkGap {
    pub repo: String,
    pub pr_number: u64,
    pub task_id: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CompletenessGap {
    pub run_id: String,
    pub task_id: Option<String>,
    pub completeness: String,
    pub gap_reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UnresolvedCommit {
    pub run_id: String,
    pub original_oid: String,
    pub pr_number: Option<u64>,
    pub unresolved_reason: Option<String>,
}

/// 本地派生的 SQLite 索引库（不入 Git，随时可由 JSONL 重建；同时持久化累计计数流基线）。
pub struct TelemetryDb {
    conn: Connection,
    /// Counter streams whose observations changed since the last recompute.
    dirty_streams: HashSet<String>,
    /// Observation units whose facts changed since their requests were last
    /// merged, by Run and unit key: each is merged once per batch.
    dirty_units: RefCell<BTreeMap<(String, String), Unit>>,
    /// Rebuilds recompute every stream once, after all files are loaded.
    defer_recompute: bool,
}

/// SQLite cache layout version, tied to the run event schema.
const CACHE_SCHEMA_VERSION: u32 = 17;
/// `projection_state` key: why context readings could not all be read.
const UNAVAILABLE_CONTEXT: &str = "unavailable_context";
/// `projection_state` key: why a context record was not used.
const INVALID_CONTEXT: &str = "invalid_context";

/// Derived tables, cleared when a business repo is loaded again.
const DERIVED_TABLES: &[&str] = &[
    "ingested_events",
    "projection_state",
    "counter_observations",
    "unit_facts",
    "context_unit_times",
    "anchor_evidence",
    "runs",
    "requests",
    "tool_calls",
    "desktop_usage",
    "pr_reviews",
    "commit_links",
];

impl TelemetryDb {
    /// Open a projection cache. A damaged or foreign SQLite file is removed
    /// and rebuilt: the projection is derived from the Run files.
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| format!("创建数据库目录失败: {err}"))?;
        }
        let attempt = || -> Result<Option<Self>, rusqlite::Error> {
            let db = Self {
                conn: Connection::open(path)?,
                dirty_streams: HashSet::new(),
                dirty_units: RefCell::default(),
                defer_recompute: false,
            };
            Ok(db.init_schema()?.then_some(db))
        };
        match attempt() {
            Ok(Some(db)) => Ok(db),
            Ok(None) => Err(format!(
                "{} 不是 ART 创建的投影缓存，未作改动",
                path.display()
            )),
            Err(err) if is_damaged(&err) => {
                // Only a cache that ART created is removed and rebuilt; any
                // other file keeps its bytes.
                cache_file::remove_damaged(path, cache_file::PROJECTION, &err.to_string())?;
                match attempt() {
                    Ok(Some(db)) => Ok(db),
                    Ok(None) => Err(format!("{} 无法重建为投影缓存", path.display())),
                    Err(err) => Err(format!("重建 SQLite 缓存失败: {err}")),
                }
            }
            Err(err) => Err(format!("打开 SQLite 失败: {err}")),
        }
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|err| format!("创建内存库失败: {err}"))?;
        let db = Self {
            conn,
            dirty_streams: HashSet::new(),
            dirty_units: RefCell::default(),
            defer_recompute: false,
        };
        db.init_schema()
            .map_err(|err| format!("初始化 SQLite schema 失败: {err}"))?;
        Ok(db)
    }

    /// Create or reset the cache layout. Returns `false`, changing nothing,
    /// when the database is not a projection cache that ART may reset.
    fn init_schema(&self) -> Result<bool, rusqlite::Error> {
        // The cache is derived from event schema v2. Drop a cache built from
        // an earlier contract instead of mixing identities.
        let version: u32 = self
            .conn
            .query_row("PRAGMA user_version", [], |row| row.get(0))?;
        let id: i32 = self
            .conn
            .query_row("PRAGMA application_id", [], |row| row.get(0))?;
        if version != CACHE_SCHEMA_VERSION || id != cache_file::PROJECTION {
            if !cache_file::ownership(
                &self.conn,
                cache_file::PROJECTION,
                &crate::cache_layouts::PROJECTION,
            )?
            .may_reset()
            {
                return Ok(false);
            }
            self.conn.execute_batch(
                "DROP TABLE IF EXISTS counter_stream_baselines; DROP TABLE IF EXISTS message_facts;",
            )?;
            for table in DERIVED_TABLES {
                self.conn
                    .execute_batch(&format!("DROP TABLE IF EXISTS {table};"))?;
            }
            cache_file::mark(&self.conn, cache_file::PROJECTION)?;
            self.conn
                .pragma_update(None, "user_version", CACHE_SCHEMA_VERSION)?;
        }
        self.conn
            .execute_batch(
                "
                CREATE TABLE IF NOT EXISTS ingested_events (
                    ingest_event_id TEXT PRIMARY KEY
                );
                -- Facts about the projection itself that change its output,
                -- kept here so that they commit and roll back with it.
                CREATE TABLE IF NOT EXISTS projection_state (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS counter_observations (
                    ingest_event_id TEXT PRIMARY KEY,
                    stream_key_json TEXT NOT NULL,
                    request_id TEXT,
                    run_id TEXT NOT NULL,
                    order_ms INTEGER,
                    fresh INTEGER NOT NULL,
                    completeness TEXT NOT NULL,
                    gap_reason TEXT,
                    input_tokens INTEGER,
                    cache_read_input_tokens INTEGER,
                    cache_write_input_tokens INTEGER,
                    output_tokens INTEGER,
                    reasoning_output_tokens INTEGER,
                    uncached_input_tokens INTEGER,
                    -- A cumulative estimated cost, attributed like a token
                    -- field.
                    cost_usd REAL,
                    -- The observation unit of a reading of a stream summary:
                    -- a reading that states no time of its own is ordered by
                    -- the time its unit discloses.
                    unit TEXT,
                    share_json TEXT
                );
                CREATE INDEX IF NOT EXISTS counter_observations_by_stream
                    ON counter_observations (stream_key_json);
                -- Readings that still wait for the time of their unit: a
                -- time fact looks up only these.
                CREATE INDEX IF NOT EXISTS counter_observations_untimed
                    ON counter_observations (run_id, unit) WHERE order_ms IS NULL;
                CREATE TABLE IF NOT EXISTS unit_facts (
                    ingest_event_id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    unit TEXT NOT NULL,
                    role TEXT NOT NULL,
                    fact_json TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS unit_facts_by_unit
                    ON unit_facts (run_id, unit);
                -- The times of units that hold counter readings of another
                -- business repository, which order those readings only.
                CREATE TABLE IF NOT EXISTS context_unit_times (
                    ingest_event_id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    unit TEXT NOT NULL,
                    ended_at_ms INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS context_unit_times_by_unit
                    ON context_unit_times (run_id, unit);
                CREATE TABLE IF NOT EXISTS anchor_evidence (
                    run_id TEXT NOT NULL,
                    record_id TEXT NOT NULL,
                    source_anchor TEXT NOT NULL,
                    PRIMARY KEY (run_id, record_id)
                );
                CREATE TABLE IF NOT EXISTS runs (
                    run_id TEXT PRIMARY KEY,
                    parent_run_id TEXT,
                    session_id TEXT NOT NULL,
                    task_id TEXT,
                    role TEXT NOT NULL,
                    harness_id TEXT NOT NULL,
                    harness_version TEXT NOT NULL,
                    status TEXT,
                    started_at_ms INTEGER,
                    ended_at_ms INTEGER,
                    run_wall_time_ms INTEGER,
                    completeness TEXT,
                    gap_reason TEXT,
                    summary_scope TEXT,
                    -- The usage that `run_ended` discloses, as disclosed.
                    summary_source TEXT,
                    summary_usage_json TEXT
                );
                CREATE TABLE IF NOT EXISTS requests (
                    request_id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    native_message_id TEXT,
                    source TEXT NOT NULL DEFAULT '',
                    source_anchor TEXT,
                    model_id TEXT NOT NULL,
                    effective_effort TEXT,
                    scope TEXT NOT NULL,
                    metric_mode TEXT NOT NULL,
                    completeness TEXT NOT NULL,
                    gap_reason TEXT,
                    missing_initial_baseline INTEGER NOT NULL DEFAULT 0,
                    request_latency_ms INTEGER,
                    run_api_duration_ms INTEGER,
                    -- The proven lower bound of the estimated cost; `cost_usd`
                    -- holds the complete estimate when it is proven.
                    lo_cost_usd REAL,
                    cost_usd REAL,
                    -- An exact cost share of a counter in whole billionths,
                    -- and the request whose share ends where this one
                    -- starts: a chain of such shares gives up one billionth
                    -- in all.
                    cost_share_nanos INTEGER,
                    cost_share_after TEXT,
                    input_tokens INTEGER,
                    cache_read_input_tokens INTEGER,
                    cache_write_input_tokens INTEGER,
                    output_tokens INTEGER,
                    reasoning_output_tokens INTEGER,
                    lo_input_tokens INTEGER,
                    lo_cache_read_input_tokens INTEGER,
                    lo_cache_write_input_tokens INTEGER,
                    lo_output_tokens INTEGER,
                    lo_reasoning_output_tokens INTEGER,
                    -- Uncached input as disclosed, so that the categories of
                    -- one message disclosed apart can be merged.
                    uncached_input_tokens INTEGER,
                    lo_uncached_input_tokens INTEGER,
                    ended_at_ms INTEGER,
                    metadata_revision INTEGER NOT NULL DEFAULT 0,
                    -- `request` for an upstream request; `summary` for a fact
                    -- of a stream summary, which states usage but is no
                    -- request; `unit_facts` for a summary that states only
                    -- its times or cost.
                    role TEXT NOT NULL DEFAULT 'request',
                    -- The observation unit of a summary row: rows of one
                    -- unit state its times once.
                    unit TEXT
                );
                CREATE TABLE IF NOT EXISTS tool_calls (
                    tool_call_id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    parent_tool_call_id TEXT,
                    tool_name TEXT NOT NULL,
                    tool_category TEXT NOT NULL,
                    status TEXT NOT NULL,
                    attempt_count INTEGER NOT NULL,
                    started_at_ms INTEGER,
                    ended_at_ms INTEGER,
                    completeness TEXT NOT NULL,
                    gap_reason TEXT,
                    request_id TEXT
                );
                CREATE TABLE IF NOT EXISTS desktop_usage (
                    run_id TEXT NOT NULL,
                    source_anchor TEXT NOT NULL,
                    revision INTEGER NOT NULL,
                    has_summary INTEGER NOT NULL,
                    completeness TEXT NOT NULL,
                    gap_reason TEXT,
                    input_tokens INTEGER,
                    cache_read_input_tokens INTEGER,
                    cache_write_input_tokens INTEGER,
                    output_tokens INTEGER,
                    reasoning_output_tokens INTEGER,
                    PRIMARY KEY (run_id, source_anchor)
                );
                CREATE TABLE IF NOT EXISTS pr_reviews (
                    repo TEXT NOT NULL,
                    pr_number INTEGER NOT NULL,
                    task_id TEXT,
                    review_rework_rounds INTEGER,
                    PRIMARY KEY (repo, pr_number)
                );
                CREATE TABLE IF NOT EXISTS commit_links (
                    run_id TEXT NOT NULL,
                    original_oid TEXT NOT NULL,
                    main_oid TEXT,
                    pr_number INTEGER,
                    link_role TEXT NOT NULL,
                    unresolved_reason TEXT,
                    PRIMARY KEY (run_id, original_oid)
                );
                CREATE TEMP VIEW IF NOT EXISTS projected_requests AS
                    SELECT r.request_id, r.run_id, r.native_message_id, r.source, r.model_id,
                           r.effective_effort, r.scope, r.metric_mode, r.completeness,
                           r.gap_reason, r.missing_initial_baseline, r.request_latency_ms,
                           r.run_api_duration_ms, r.cost_usd, r.input_tokens, r.cache_read_input_tokens,
                           r.cache_write_input_tokens, r.output_tokens, r.reasoning_output_tokens,
                           r.source_anchor, r.lo_input_tokens, r.lo_cache_read_input_tokens,
                           r.lo_cache_write_input_tokens, r.lo_output_tokens,
                           r.lo_reasoning_output_tokens, r.ended_at_ms, r.role, r.unit,
                           r.lo_cost_usd, r.cost_share_nanos, r.cost_share_after,
                           r.uncached_input_tokens, r.lo_uncached_input_tokens
                    FROM requests r
                    WHERE NOT (r.source = 'codex_desktop_jsonl' AND r.scope = 'run_self' AND EXISTS (
                        SELECT 1 FROM desktop_usage d WHERE d.run_id = r.run_id
                          AND instr(r.request_id, d.run_id || ':codex_desktop_jsonl:' || d.source_anchor || ':ord:') = 1
                    ))
                    UNION ALL
                    SELECT run_id || ':desktop_usage:' || source_anchor, run_id, NULL,
                           'codex_desktop_jsonl', 'unknown', NULL, 'run_self', 'delta',
                           completeness, gap_reason, COALESCE(instr(gap_reason, 'missing_initial_baseline') > 0, 0),
                           NULL, NULL, NULL, input_tokens, cache_read_input_tokens,
                           cache_write_input_tokens, output_tokens, reasoning_output_tokens,
                           source_anchor, input_tokens, cache_read_input_tokens,
                           cache_write_input_tokens, output_tokens, reasoning_output_tokens, NULL,
                           'request', NULL, NULL, NULL, NULL, NULL, NULL
                    FROM desktop_usage WHERE has_summary;
                CREATE TEMP VIEW IF NOT EXISTS run_coverage AS
                    WITH gaps AS (
                        -- Running totals of stream summaries never enter the
                        -- usage of a Run, so their unknown baseline is no gap.
                        SELECT run_id, COALESCE(gap_reason, 'request_' || completeness) AS reason
                        FROM projected_requests p WHERE completeness != 'complete'
                          AND NOT (p.role = 'summary' AND p.metric_mode = 'cumulative_snapshot')
                          -- An unfinished message whose turn a summary of the
                          -- same Run reports has its result.
                          AND NOT (p.role = 'request' AND p.native_message_id IS NOT NULL
                              AND EXISTS (SELECT 1 FROM projected_requests s
                                  WHERE s.run_id = p.run_id AND s.role = 'summary'
                                    AND s.source = p.source
                                    AND s.native_message_id = p.native_message_id))
                        UNION
                        SELECT run_id, COALESCE(gap_reason, 'tool_' || completeness)
                        FROM tool_calls WHERE completeness != 'complete' AND parent_tool_call_id IS NULL
                        UNION
                        -- A session transcript does not record every API call
                        -- of the process: its requests are exact, the usage of
                        -- the Run is only a lower bound.
                        SELECT DISTINCT run_id, 'transcript_unrecorded_calls'
                        FROM projected_requests WHERE source = 'claude_code_transcript'
                    ), grouped AS (
                        SELECT run_id, group_concat(reason, ',' ORDER BY reason) AS reasons
                        FROM gaps GROUP BY run_id
                    )
                    SELECT r.*,
                        CASE WHEN g.run_id IS NULL THEN r.completeness ELSE 'partial' END AS coverage,
                        COALESCE(r.gap_reason || ',' || g.reasons, r.gap_reason, g.reasons)
                            AS coverage_reason
                    FROM runs r LEFT JOIN grouped g ON r.run_id = g.run_id;
                ",
            )?;
        Ok(true)
    }

    fn state(&self, key: &str) -> Result<Option<String>, String> {
        self.conn
            .query_row(
                "SELECT value FROM projection_state WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| format!("读取投影状态失败: {err}"))
    }

    fn set_state(&self, key: &str, value: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO projection_state (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map(drop)
            .map_err(|err| format!("写入投影状态失败: {err}"))
    }

    /// Record one cumulative snapshot of an upstream counter. `request_id` is
    /// `None` for a snapshot that only serves as a baseline, such as one held
    /// by a Run of another business repository.
    fn observe_counter(
        &mut self,
        event: &EventEnvelope,
        key: &CounterStreamKey,
        request_id: Option<&str>,
    ) -> Result<(), String> {
        let EventPayload::RequestCompleted {
            usage,
            ended_at_ms,
            provenance,
            cost_usd,
            ..
        } = &event.payload
        else {
            return Ok(());
        };
        let key_json =
            serde_json::to_string(key).map_err(|err| format!("序列化计数流键失败: {err}"))?;
        let fresh = !provenance.gap_reason.as_deref().is_some_and(lacks_baseline);
        let changed = self
            .conn
            .execute(
                // A reading first seen as context from another business
                // repository becomes local when its Run is projected here.
                "INSERT INTO counter_observations (
                    ingest_event_id, stream_key_json, request_id, run_id, order_ms, fresh,
                    completeness, gap_reason, input_tokens, cache_read_input_tokens,
                    cache_write_input_tokens, output_tokens, reasoning_output_tokens,
                    uncached_input_tokens, cost_usd, unit
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)
                ON CONFLICT(ingest_event_id) DO UPDATE SET request_id = excluded.request_id
                WHERE counter_observations.request_id IS NULL AND excluded.request_id IS NOT NULL",
                params![
                    event.ingest_event_id,
                    key_json,
                    request_id,
                    event.run_id,
                    ended_at_ms.or(event.recorded_at_ms),
                    i64::from(fresh),
                    completeness_str(provenance.completeness),
                    provenance.gap_reason,
                    usage.input_tokens.map(|v| v as i64),
                    usage.cache_read_input_tokens.map(|v| v as i64),
                    usage.cache_write_input_tokens.map(|v| v as i64),
                    usage.output_tokens.map(|v| v as i64),
                    usage.reasoning_output_tokens.map(|v| v as i64),
                    usage.uncached_input_tokens.map(|v| v as i64),
                    cost_usd,
                    Unit::of(event).map(|unit| unit.key()),
                ],
            )
            .map_err(|err| format!("记录累计快照失败: {err}"))?;
        if changed > 0 {
            self.dirty_streams.insert(key_json);
        }
        Ok(())
    }

    /// Recompute the net usage of every Run in the changed counter streams.
    /// The result depends only on the set of observations, never on the order
    /// or batches in which they arrived.
    /// Mark dirty the counter streams with a reading of `unit` that states
    /// no time of its own.
    fn reorder_unit_readings(&mut self, run_id: &str, unit: &str) -> Result<(), String> {
        let read_error = |err: rusqlite::Error| format!("读取累计快照失败: {err}");
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT DISTINCT stream_key_json FROM counter_observations
                 WHERE run_id = ?1 AND unit = ?2 AND order_ms IS NULL",
            )
            .map_err(read_error)?;
        let streams: Vec<String> = stmt
            .query_map(params![run_id, unit], |row| row.get(0))
            .map_err(read_error)?
            .collect::<Result<_, _>>()
            .map_err(read_error)?;
        drop(stmt);
        self.dirty_streams.extend(streams);
        Ok(())
    }

    fn recompute_dirty_streams(&mut self) -> Result<(), String> {
        let streams: Vec<String> = self.dirty_streams.drain().collect();
        for key_json in streams {
            self.recompute_stream(&key_json)?;
        }
        Ok(())
    }

    fn recompute_stream(&self, key_json: &str) -> Result<(), String> {
        struct Row {
            id: String,
            request_id: Option<String>,
            run_id: String,
            order_ms: Option<i64>,
            fresh: bool,
            completeness: String,
            gap_reason: Option<String>,
            usage: NormalizedUsage,
            /// The cumulative cost in billionths of a dollar, as the only
            /// field of a usage, so it is attributed like a token field.
            cost: NormalizedUsage,
            share_json: Option<String>,
        }
        let read_error = |err: rusqlite::Error| format!("读取累计快照失败: {err}");
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT ingest_event_id, request_id, run_id,
                        COALESCE(order_ms, (
                            SELECT MAX(json_extract(u.fact_json, '$.ended_at_ms'))
                            FROM unit_facts u WHERE u.run_id = c.run_id AND u.unit = c.unit
                        ), (
                            SELECT MAX(x.ended_at_ms) FROM context_unit_times x
                            WHERE x.run_id = c.run_id AND x.unit = c.unit
                        )),
                        fresh, completeness,
                        gap_reason, input_tokens, cache_read_input_tokens,
                        cache_write_input_tokens, output_tokens, reasoning_output_tokens,
                        share_json, uncached_input_tokens, cost_usd
                 FROM counter_observations c WHERE stream_key_json = ?1",
            )
            .map_err(read_error)?;
        let rows: Vec<Row> = stmt
            .query_map(params![key_json], |row| {
                let token = |idx| -> rusqlite::Result<Option<u64>> {
                    Ok(row.get::<_, Option<i64>>(idx)?.map(|v| v as u64))
                };
                Ok(Row {
                    id: row.get(0)?,
                    request_id: row.get(1)?,
                    run_id: row.get(2)?,
                    order_ms: row.get(3)?,
                    fresh: row.get::<_, i64>(4)? != 0,
                    completeness: row.get(5)?,
                    gap_reason: row.get(6)?,
                    usage: NormalizedUsage {
                        input_tokens: token(7)?,
                        uncached_input_tokens: token(13)?,
                        cache_read_input_tokens: token(8)?,
                        cache_write_input_tokens: token(9)?,
                        output_tokens: token(10)?,
                        reasoning_output_tokens: token(11)?,
                    },
                    share_json: row.get(12)?,
                    cost: NormalizedUsage {
                        output_tokens: row.get::<_, Option<f64>>(14)?.map(to_nanos),
                        ..NormalizedUsage::default()
                    },
                })
            })
            .map_err(read_error)?
            .collect::<Result<_, _>>()
            .map_err(read_error)?;
        fn reading_of(row: &Row) -> Reading<'_> {
            Reading {
                id: &row.id,
                run_id: &row.run_id,
                order_ms: row.order_ms,
                fresh: row.fresh,
                usage: &row.usage,
            }
        }
        let readings: Vec<Reading<'_>> = rows.iter().map(reading_of).collect();
        let unavailable = self.state(UNAVAILABLE_CONTEXT)?.is_some();
        let invalid = self.state(INVALID_CONTEXT)?.is_some();
        let unseen = unavailable || invalid;
        let semantics = serde_json::from_str::<CounterStreamKey>(key_json)
            .map(|key| Semantics::of(&key.source))
            .map_err(|err| format!("解析计数流键失败: {err}"))?;
        let cost_readings: Vec<Reading<'_>> = rows
            .iter()
            .map(|row| Reading {
                usage: &row.cost,
                ..reading_of(row)
            })
            .collect();
        let cost_shares = attribute(&cost_readings, unseen);
        // Each reading is rounded to the nearest billionth, so an exact
        // share can exceed what it states by up to one billionth, but the
        // readings inside a chain of shares that end where the next starts
        // cancel: the chain gives up one billionth in all. A share links to
        // the request whose exact share ends at the value it starts from.
        let exact_cost = |idx: usize| {
            cost_shares[idx].fields[crate::usage::OUTPUT]
                .and_then(|b| b.exact_value())
                .filter(|&nanos| nanos > 0)
        };
        // Only the errors of readings inside the chain cancel. A share
        // continues the chain of the share that ends at the value it starts
        // from only when every reading of that value belongs to the same
        // Run: the growth between equal readings is then that Run's too.
        // Readings of another Run that round to the same value are other
        // boundaries, and the growth between them is no one's share of the
        // chain.
        let mut runs_of: HashMap<u64, HashSet<&str>> = HashMap::new();
        for row in &rows {
            if let Some(value) = row.cost.output_tokens {
                runs_of
                    .entry(value)
                    .or_default()
                    .insert(row.run_id.as_str());
            }
        }
        let holders: HashMap<u64, usize> = (0..rows.len())
            .filter(|&idx| exact_cost(idx).is_some())
            .filter_map(|idx| Some((rows[idx].cost.output_tokens?, idx)))
            .filter(|(value, idx)| {
                runs_of.get(value).is_some_and(|runs| {
                    runs.len() == 1 && runs.contains(rows[*idx].run_id.as_str())
                })
            })
            .collect();
        let after = |idx: usize| -> Option<&str> {
            let start = rows[idx].cost.output_tokens? - exact_cost(idx)?;
            rows[*holders.get(&start)?].request_id.as_deref()
        };
        let chains: Vec<(Option<u64>, Option<&str>)> = (0..rows.len())
            .map(|idx| (exact_cost(idx), after(idx)))
            .collect();
        for (((row, share), cost_share), (chain_nanos, chain_after)) in rows
            .iter()
            .zip(attribute(&readings, unseen))
            .zip(cost_shares.iter())
            .zip(chains)
        {
            // Context readings set baselines; only this repository's Runs are reported.
            let Some(request_id) = &row.request_id else {
                continue;
            };
            let mut gaps: Vec<&str> = row
                .gap_reason
                .as_deref()
                .map(|g| g.split(',').collect())
                .unwrap_or_default();
            // The input total and the other constrained fields are derived
            // after attribution, from the categories each share proves.
            let (bounds, conflicts) = share.bounds().close(semantics);
            let mut uncertain = false;
            for (flag, gap) in [
                (!conflicts.is_empty(), "usage_field_conflict"),
                (share.undisclosed_growth, "undisclosed_field_growth"),
                (share.ambiguous_order, "ambiguous_counter_order"),
                (share.order_conflict, "counter_order_conflict"),
                (
                    share.unseen_readings && unavailable,
                    "external_baseline_unavailable",
                ),
                (share.unseen_readings && invalid, "invalid_context_reading"),
            ] {
                if flag {
                    uncertain = true;
                    if !gaps.contains(&gap) {
                        gaps.push(gap);
                    }
                }
            }
            let completeness = if uncertain {
                "partial"
            } else {
                row.completeness.as_str()
            };
            let exact = bounds.exact_usage();
            let lower = bounds.lower_usage();
            let missing_baseline = share.missing_initial_baseline;
            // The cost share, back in USD. On its own, a share gives up one
            // billionth of its lower bound, so it never exceeds what the
            // readings prove; coverage takes back what a chain need not give
            // up.
            let cost = cost_share.fields[crate::usage::OUTPUT];
            let cost_exact = cost.and_then(|b| b.exact_value()).map(from_nanos);
            let cost_lo = cost.map(|b| from_nanos(b.lo.saturating_sub(1)));
            let projected = json!([
                exact.input_tokens,
                exact.cache_read_input_tokens,
                exact.cache_write_input_tokens,
                exact.output_tokens,
                exact.reasoning_output_tokens,
                lower.input_tokens,
                lower.cache_read_input_tokens,
                lower.cache_write_input_tokens,
                lower.output_tokens,
                lower.reasoning_output_tokens,
                missing_baseline,
                completeness,
                (!gaps.is_empty()).then(|| gaps.join(",")),
                cost_exact,
                cost_lo,
                chain_nanos,
                chain_after,
            ])
            .to_string();
            // Write back only the shares that changed.
            if row.share_json.as_deref() == Some(projected.as_str()) {
                continue;
            }
            self.conn
                .execute(
                    "UPDATE requests SET
                        input_tokens = ?2, cache_read_input_tokens = ?3,
                        cache_write_input_tokens = ?4, output_tokens = ?5,
                        reasoning_output_tokens = ?6, missing_initial_baseline = ?7,
                        completeness = ?8, gap_reason = ?9,
                        lo_input_tokens = ?10, lo_cache_read_input_tokens = ?11,
                        lo_cache_write_input_tokens = ?12, lo_output_tokens = ?13,
                        lo_reasoning_output_tokens = ?14,
                        cost_usd = ?15, lo_cost_usd = ?16,
                        cost_share_nanos = ?17, cost_share_after = ?18
                     WHERE request_id = ?1",
                    params![
                        request_id,
                        sql(exact.input_tokens),
                        sql(exact.cache_read_input_tokens),
                        sql(exact.cache_write_input_tokens),
                        sql(exact.output_tokens),
                        sql(exact.reasoning_output_tokens),
                        i64::from(missing_baseline),
                        completeness,
                        (!gaps.is_empty()).then(|| gaps.join(",")),
                        sql(lower.input_tokens),
                        sql(lower.cache_read_input_tokens),
                        sql(lower.cache_write_input_tokens),
                        sql(lower.output_tokens),
                        sql(lower.reasoning_output_tokens),
                        cost_exact,
                        cost_lo,
                        sql(chain_nanos),
                        chain_after,
                    ],
                )
                .map_err(|err| format!("更新累计快照净增量失败: {err}"))?;
            self.conn
                .execute(
                    "UPDATE counter_observations SET share_json = ?2 WHERE ingest_event_id = ?1",
                    params![row.id, projected],
                )
                .map_err(|err| format!("记录累计快照份额失败: {err}"))?;
        }
        Ok(())
    }

    /// 幂等导入一批事件：重复 `ingest_event_id` 静默跳过，累计快照按独立计数流求差。
    ///
    /// The batch passes the shared record rules or is rejected whole, and it
    /// is projected entirely or not at all.
    pub fn ingest_events(&mut self, events: &[EventEnvelope]) -> Result<usize, String> {
        // Reject the whole batch before projecting any of it.
        for (idx, event) in events.iter().enumerate() {
            admit(event, Path::new("待投影批次"), idx + 1)?;
        }
        self.atomically(|db| db.ingest_batch(events))
    }

    /// Run `apply` as one unit. Outside a transaction it begins one that takes
    /// the write lock at once; inside one it uses a savepoint. Any failure,
    /// including a failed commit, rolls the unit back and restores the
    /// streams awaiting recomputation, so a retry starts from the same state.
    fn atomically<T>(
        &mut self,
        apply: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        let dirty = self.dirty_streams.clone();
        let dirty_units = self.dirty_units.borrow().clone();
        let outermost = self.conn.is_autocommit();
        let (begin, commit) = if outermost {
            ("BEGIN IMMEDIATE", "COMMIT")
        } else {
            ("SAVEPOINT projection_unit", "RELEASE projection_unit")
        };
        self.conn
            .execute_batch(begin)
            .map_err(|err| format!("开始投影批次失败: {err}"))?;
        let result = apply(self).and_then(|value| {
            self.conn
                .execute_batch(commit)
                .map_err(|err| format!("提交投影批次失败: {err}"))?;
            Ok(value)
        });
        if let Err(err) = result {
            self.dirty_streams = dirty;
            *self.dirty_units.borrow_mut() = dirty_units;
            let rollback = if outermost {
                // A failed COMMIT leaves the transaction open.
                if self.conn.is_autocommit() {
                    Ok(())
                } else {
                    self.conn.execute_batch("ROLLBACK")
                }
            } else {
                self.conn
                    .execute_batch("ROLLBACK TO projection_unit; RELEASE projection_unit")
            };
            return Err(match rollback {
                Ok(()) => err,
                Err(rollback) => format!("{err}；回滚投影批次失败: {rollback}"),
            });
        }
        result
    }

    fn ingest_batch(&mut self, events: &[EventEnvelope]) -> Result<usize, String> {
        let mut inserted = 0usize;
        // Register each Run before applying its ending and coverage fields.
        let starts =
            |event: &&EventEnvelope| matches!(event.payload, EventPayload::RunStarted { .. });
        for event in events
            .iter()
            .filter(starts)
            .chain(events.iter().filter(|event| !starts(event)))
        {
            let changed = self
                .conn
                .execute(
                    "INSERT OR IGNORE INTO ingested_events (ingest_event_id) VALUES (?1)",
                    params![event.ingest_event_id],
                )
                .map_err(|err| format!("写入幂等键失败: {err}"))?;
            if changed == 0 {
                continue;
            }
            inserted += 1;
            self.apply_event(event)?;
        }
        self.flush_units()?;
        if !self.defer_recompute {
            self.recompute_dirty_streams()?;
        }
        Ok(inserted)
    }

    fn apply_event(&mut self, event: &EventEnvelope) -> Result<(), String> {
        match &event.payload {
            EventPayload::RunStarted {
                parent_run_id,
                session_id,
                task_id,
                role,
                harness_id,
                harness_version,
                started_at_ms,
                provenance,
                ..
            } => {
                self.conn
                    .execute(
                        "INSERT INTO runs (
                            run_id, parent_run_id, session_id, task_id, role,
                            harness_id, harness_version, started_at_ms, completeness, gap_reason
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                        ON CONFLICT(run_id) DO UPDATE SET
                            parent_run_id = excluded.parent_run_id,
                            session_id = excluded.session_id,
                            task_id = excluded.task_id,
                            role = excluded.role,
                            harness_id = excluded.harness_id,
                            harness_version = excluded.harness_version,
                            started_at_ms = excluded.started_at_ms",
                        params![
                            event.run_id,
                            parent_run_id,
                            session_id,
                            task_id,
                            format!("{role:?}").to_lowercase(),
                            harness_id,
                            harness_version,
                            started_at_ms,
                            completeness_str(provenance.completeness),
                            provenance.gap_reason,
                        ],
                    )
                    .map_err(|err| format!("写入 run_started 失败: {err}"))?;
            }
            EventPayload::RunEnded {
                status,
                ended_at_ms,
                run_wall_time_ms,
                usage_summary,
                provenance,
                ..
            } => {
                let summary = usage_summary
                    .as_ref()
                    .map(serde_json::to_string)
                    .transpose()
                    .map_err(|err| format!("序列化 Run 用量汇总失败: {err}"))?;
                self.conn
                    .execute(
                        "UPDATE runs SET
                            status = ?2,
                            ended_at_ms = ?3,
                            run_wall_time_ms = ?4,
                            completeness = ?5,
                            gap_reason = ?6,
                            summary_scope = ?7,
                            summary_source = ?8,
                            summary_usage_json = ?9
                        WHERE run_id = ?1",
                        params![
                            event.run_id,
                            run_status_str(*status),
                            ended_at_ms,
                            *run_wall_time_ms as i64,
                            completeness_str(provenance.completeness),
                            provenance.gap_reason,
                            scope_str(provenance.scope),
                            provenance.source,
                            summary,
                        ],
                    )
                    .map_err(|err| format!("更新 run_ended 失败: {err}"))?;
            }
            EventPayload::RequestCompleted {
                request_id,
                native_message_id,
                model_id,
                effort,
                request_latency_ms,
                run_api_duration_ms,
                run_duration_ms,
                usage,
                cost_usd,
                counter_stream,
                provenance,
                ended_at_ms,
                ..
            } => {
                if provenance.source == DESKTOP_SOURCE
                    && provenance.scope == MetricScope::RunSelf
                    && self.apply_desktop_coverage(event)?
                {
                    return Ok(());
                }
                let metric = Metric::of(provenance, counter_stream.as_deref())?;
                // A record first written without an anchor takes the anchor
                // its evidence carries, whichever arrives first.
                let source_anchor = match &provenance.source_anchor {
                    Some(anchor) => Some(anchor.clone()),
                    None => self.evidence_anchor(&event.run_id, &event.ingest_event_id)?,
                };
                // Facts keep what the record discloses. They are merged and
                // reconciled on disclosed values, and closed once, when the
                // request is projected (`upsert_request`).
                let fact = RequestFact {
                    request_id: request_id.clone(),
                    run_id: event.run_id.clone(),
                    // A message fact of a stream summary names the upstream
                    // message it describes, as the record of an unfinished
                    // turn does.
                    native_message_id: native_message_id
                        .clone()
                        .or_else(|| crate::identity::upstream_message(event)),
                    source: provenance.source.clone(),
                    source_anchor,
                    model_id: model_id.clone(),
                    effort: effort.effective().map(|(val, _)| val.to_owned()),
                    scope: scope_str(provenance.scope).to_owned(),
                    metric_mode: metric_mode_str(provenance.metric_mode).to_owned(),
                    completeness: completeness_str(provenance.completeness).to_owned(),
                    gap_reason: provenance.gap_reason.clone(),
                    request_latency_ms: *request_latency_ms,
                    run_api_duration_ms: *run_api_duration_ms,
                    run_duration_ms: *run_duration_ms,
                    cost_usd: *cost_usd,
                    lo_cost_usd: *cost_usd,
                    // When the request is known to have ended by: its end,
                    // else when it was written. A start alone bounds the
                    // end from below only, so it leaves the end unknown.
                    ended_at_ms: ended_at_ms.or(event.recorded_at_ms),
                    bounds: Bounds::disclosed(usage),
                    metadata_revision: desktop_request_identity(event)
                        .map_or(0, |(_, revision)| revision),
                    // A record of a stream summary states usage, but it is
                    // no request.
                    role: if RecordKey::decode(&event.ingest_event_id)
                        .is_ok_and(|key| key.summary().is_some())
                    {
                        "summary".to_owned()
                    } else {
                        request_role()
                    },
                    unit: RecordKey::decode(&event.ingest_event_id)
                        .ok()
                        .and_then(|key| key.unit())
                        .map(|unit| unit.encode()),
                };
                match (metric, Unit::of(event)) {
                    // The delta records of one observation unit state one
                    // upstream usage: they merge, whatever order they
                    // arrive in.
                    (Metric::Delta, Some(unit)) => {
                        self.observe_unit(event, &unit, &fact)?;
                        // A time that arrives in another copy of the unit
                        // orders the readings of the unit that state none.
                        if fact.ended_at_ms.is_some() {
                            self.reorder_unit_readings(&event.run_id, &unit.key())?;
                        }
                    }
                    (Metric::Delta, None) => self.upsert_request(&fact)?,
                    (Metric::Cumulative(key), _) => {
                        // The share is recomputed from every reading of the
                        // stream once the batch is applied.
                        self.observe_counter(event, key, Some(request_id))?;
                        // A cumulative cost is no cost of the record: its
                        // share is attributed with the stream.
                        self.upsert_request(&RequestFact {
                            bounds: Bounds::default(),
                            cost_usd: None,
                            lo_cost_usd: None,
                            ..fact
                        })?;
                    }
                }
            }
            EventPayload::DesktopUsage {
                revision,
                usage,
                provenance,
                ..
            } => {
                let revision =
                    i64::try_from(*revision).map_err(|_| "Codex Desktop 修订序号溢出")?;
                let tokens = usage.as_ref().cloned().unwrap_or_default();
                self.conn
                    .execute(
                        "INSERT INTO desktop_usage (
                        run_id, source_anchor, revision, has_summary, completeness, gap_reason,
                        input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                        output_tokens, reasoning_output_tokens
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                    ON CONFLICT(run_id, source_anchor) DO UPDATE SET
                        revision = excluded.revision,
                        has_summary = excluded.has_summary,
                        completeness = excluded.completeness,
                        gap_reason = excluded.gap_reason,
                        input_tokens = excluded.input_tokens,
                        cache_read_input_tokens = excluded.cache_read_input_tokens,
                        cache_write_input_tokens = excluded.cache_write_input_tokens,
                        output_tokens = excluded.output_tokens,
                        reasoning_output_tokens = excluded.reasoning_output_tokens
                    WHERE desktop_usage.revision < excluded.revision",
                        params![
                            event.run_id,
                            provenance.source_anchor.as_deref().unwrap_or_default(),
                            revision,
                            usage.is_some(),
                            completeness_str(provenance.completeness),
                            provenance.gap_reason,
                            tokens.input_tokens.map(|v| v as i64),
                            tokens.cache_read_input_tokens.map(|v| v as i64),
                            tokens.cache_write_input_tokens.map(|v| v as i64),
                            tokens.output_tokens.map(|v| v as i64),
                            tokens.reasoning_output_tokens.map(|v| v as i64)
                        ],
                    )
                    .map_err(|err| format!("索引 Codex Desktop 用量失败: {err}"))?;
            }
            EventPayload::ToolCallCompleted {
                tool_call_id,
                request_id,
                parent_tool_call_id,
                tool_name,
                tool_category,
                status,
                attempt_count,
                started_at_ms,
                ended_at_ms,
                provenance,
                ..
            } => {
                self.conn
                    .execute(
                        "INSERT OR IGNORE INTO tool_calls (
                            tool_call_id, run_id, parent_tool_call_id, tool_name, tool_category,
                            status, attempt_count, started_at_ms, ended_at_ms,
                            completeness, gap_reason, request_id
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                        params![
                            tool_call_id,
                            event.run_id,
                            parent_tool_call_id,
                            tool_name,
                            tool_category,
                            format!("{status:?}").to_lowercase(),
                            *attempt_count as i64,
                            started_at_ms,
                            ended_at_ms,
                            completeness_str(provenance.completeness),
                            provenance.gap_reason,
                            request_id,
                        ],
                    )
                    .map_err(|err| format!("写入 tool_call_completed 失败: {err}"))?;
            }
            // Corroboration: the anchor of a record written without one.
            EventPayload::SourceAnchorEvidence {
                record_id,
                provenance,
            } => {
                if let Some(anchor) = &provenance.source_anchor {
                    self.apply_anchor_evidence(&event.run_id, record_id, anchor)?;
                }
            }
            EventPayload::CommitLinked {
                original_oid,
                main_oid,
                pr_number,
                link_role,
                unresolved_reason,
            } => {
                self.conn
                    .execute(
                        "INSERT INTO commit_links (
                            run_id, original_oid, main_oid, pr_number, link_role, unresolved_reason
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                        ON CONFLICT(run_id, original_oid) DO UPDATE SET
                            main_oid = COALESCE(excluded.main_oid, commit_links.main_oid),
                            pr_number = COALESCE(excluded.pr_number, commit_links.pr_number),
                            unresolved_reason = excluded.unresolved_reason",
                        params![
                            event.run_id,
                            original_oid,
                            main_oid,
                            pr_number.map(|v| v as i64),
                            format!("{link_role:?}").to_lowercase(),
                            unresolved_reason,
                        ],
                    )
                    .map_err(|err| format!("写入 commit_linked 失败: {err}"))?;
            }
        }
        Ok(())
    }

    /// Insert a request, or apply a later metadata revision of it.
    fn upsert_request(&self, fact: &RequestFact) -> Result<(), String> {
        let mut fact = fact.clone();
        let (bounds, conflicts) = fact.bounds.close(Semantics::of(&fact.source));
        if !conflicts.is_empty() {
            // The record states fields that contradict each other.
            fact.mark("usage_field_conflict");
        }
        fact.bounds = bounds;
        let fact = &fact;
        let missing_initial_baseline = fact.gap_reason.as_deref().is_some_and(lacks_baseline);
        let usage = &fact.bounds.exact_usage();
        let lower = &fact.bounds.lower_usage();
        self.conn
            .execute(
                "INSERT INTO requests (
                    request_id, run_id, native_message_id, source, source_anchor, model_id,
                    effective_effort, scope, metric_mode, completeness, gap_reason,
                    missing_initial_baseline, request_latency_ms, run_api_duration_ms, cost_usd,
                    input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                    output_tokens, reasoning_output_tokens,
                    lo_input_tokens, lo_cache_read_input_tokens, lo_cache_write_input_tokens,
                    lo_output_tokens, lo_reasoning_output_tokens, metadata_revision, ended_at_ms,
                    role, unit, lo_cost_usd, uncached_input_tokens, lo_uncached_input_tokens
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                          ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29,
                          ?30, ?31, ?32)
                ON CONFLICT(request_id) DO UPDATE SET
                    model_id = excluded.model_id,
                    effective_effort = excluded.effective_effort,
                    completeness = excluded.completeness,
                    gap_reason = excluded.gap_reason,
                    metadata_revision = excluded.metadata_revision
                WHERE excluded.metadata_revision > requests.metadata_revision",
                params![
                    fact.request_id,
                    fact.run_id,
                    fact.native_message_id,
                    fact.source,
                    fact.source_anchor,
                    fact.model_id,
                    fact.effort,
                    fact.scope,
                    fact.metric_mode,
                    fact.completeness,
                    fact.gap_reason,
                    i64::from(missing_initial_baseline),
                    fact.request_latency_ms.map(|v| v as i64),
                    fact.run_api_duration_ms.map(|v| v as i64),
                    fact.cost_usd,
                    sql(usage.input_tokens),
                    sql(usage.cache_read_input_tokens),
                    sql(usage.cache_write_input_tokens),
                    sql(usage.output_tokens),
                    sql(usage.reasoning_output_tokens),
                    sql(lower.input_tokens),
                    sql(lower.cache_read_input_tokens),
                    sql(lower.cache_write_input_tokens),
                    sql(lower.output_tokens),
                    sql(lower.reasoning_output_tokens),
                    fact.metadata_revision,
                    fact.ended_at_ms,
                    fact.role,
                    fact.unit,
                    fact.lo_cost_usd,
                    sql(usage.uncached_input_tokens),
                    sql(lower.uncached_input_tokens),
                ],
            )
            .map_err(|err| format!("写入 request_completed 失败: {err}"))?;
        Ok(())
    }

    /// The anchor that evidence gives a record of `run_id`, if any.
    fn evidence_anchor(&self, run_id: &str, record_id: &str) -> Result<Option<String>, String> {
        self.conn
            .query_row(
                "SELECT source_anchor FROM anchor_evidence WHERE run_id = ?1 AND record_id = ?2",
                params![run_id, record_id],
                |row| row.get(0),
            )
            .optional()
            .map_err(|err| format!("读取锚点佐证失败: {err}"))
    }

    /// Give a record written without an anchor the anchor of its evidence:
    /// its request, and the facts and requests of its observation unit.
    fn apply_anchor_evidence(
        &self,
        run_id: &str,
        record_id: &str,
        anchor: &str,
    ) -> Result<(), String> {
        let error = |err: rusqlite::Error| format!("应用锚点佐证失败: {err}");
        self.conn
            .execute(
                "INSERT OR IGNORE INTO anchor_evidence (run_id, record_id, source_anchor)
                 VALUES (?1, ?2, ?3)",
                params![run_id, record_id, anchor],
            )
            .map_err(error)?;
        if let Ok(key) = RecordKey::decode(record_id) {
            self.conn
                .execute(
                    "UPDATE requests SET source_anchor = ?3
                     WHERE run_id = ?1 AND request_id = ?2 AND source_anchor IS NULL",
                    params![run_id, key.entity(run_id), anchor],
                )
                .map_err(error)?;
        }
        self.conn
            .execute(
                "UPDATE unit_facts SET fact_json = json_set(fact_json, '$.source_anchor', ?3)
                 WHERE run_id = ?1 AND ingest_event_id = ?2
                   AND json_extract(fact_json, '$.source_anchor') IS NULL",
                params![run_id, record_id, anchor],
            )
            .map_err(error)?;
        self.conn
            .execute(
                "UPDATE requests SET source_anchor = ?3
                 WHERE run_id = ?1 AND source_anchor IS NULL AND request_id IN (
                     SELECT json_extract(fact_json, '$.request_id') FROM unit_facts
                     WHERE run_id = ?1 AND unit IN (
                         SELECT unit FROM unit_facts WHERE run_id = ?1 AND ingest_event_id = ?2
                     )
                 )",
                params![run_id, record_id, anchor],
            )
            .map_err(error)?;
        Ok(())
    }

    /// Record one fact of an observation unit. Its requests are merged from
    /// all its facts when the batch ends ([`Self::flush_units`]), so a unit
    /// of many facts is read once, not once per fact.
    fn observe_unit(
        &self,
        event: &EventEnvelope,
        unit: &Unit,
        fact: &RequestFact,
    ) -> Result<(), String> {
        let fact_json =
            serde_json::to_string(fact).map_err(|err| format!("序列化请求事实失败: {err}"))?;
        let key = unit.key();
        self.conn
            .execute(
                "INSERT OR IGNORE INTO unit_facts (ingest_event_id, run_id, unit, role, fact_json)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    event.ingest_event_id,
                    event.run_id,
                    key,
                    unit.role(),
                    fact_json
                ],
            )
            .map_err(|err| format!("记录观测单元事实失败: {err}"))?;
        self.dirty_units
            .borrow_mut()
            .entry((event.run_id.clone(), key))
            .or_insert_with(|| unit.clone());
        Ok(())
    }

    /// Replace the requests of every changed observation unit with the
    /// reconciliation of all its facts.
    fn flush_units(&self) -> Result<(), String> {
        let units = std::mem::take(&mut *self.dirty_units.borrow_mut());
        for ((run_id, key), unit) in units {
            self.merge_unit(&run_id, &key, &unit)?;
        }
        Ok(())
    }

    fn merge_unit(&self, run_id: &str, key: &str, unit: &Unit) -> Result<(), String> {
        let read_error = |err: rusqlite::Error| format!("读取观测单元事实失败: {err}");
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT ingest_event_id, role, fact_json FROM unit_facts
                 WHERE run_id = ?1 AND unit = ?2 ORDER BY ingest_event_id",
            )
            .map_err(read_error)?;
        let facts: Vec<(String, String, RequestFact)> = stmt
            .query_map(params![run_id, key], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(read_error)?
            .map(|row| {
                let (id, role, json) = row.map_err(read_error)?;
                serde_json::from_str(&json)
                    .map(|fact| (id, role, fact))
                    .map_err(|err| format!("解析观测单元事实失败: {err}"))
            })
            .collect::<Result<_, String>>()?;
        let mut delete = self
            .conn
            .prepare_cached("DELETE FROM requests WHERE request_id = ?1 AND run_id = ?2")
            .map_err(|err| format!("更新观测单元请求失败: {err}"))?;
        for (_, _, fact) in &facts {
            delete
                .execute(params![fact.request_id, run_id])
                .map_err(|err| format!("更新观测单元请求失败: {err}"))?;
        }
        let rows = match unit {
            Unit::Message { .. } => {
                RequestFact::merge(facts.into_iter().map(|(_, _, f)| f).collect())
                    .into_iter()
                    .collect()
            }
            Unit::Summary { unit, .. } => RequestFact::reconcile(unit, facts),
        };
        for row in &rows {
            self.upsert_request(row)?;
        }
        Ok(())
    }

    /// Keep one Codex Desktop request per position: a coverage marker stands
    /// for a position until the Run holds the position itself or a
    /// confirmation retires the marker. Returns whether the event is fully
    /// handled.
    fn apply_desktop_coverage(&self, event: &EventEnvelope) -> Result<bool, String> {
        let Ok(RecordKey::CodexDesktop { anchor, record }) =
            RecordKey::decode(&event.ingest_event_id)
        else {
            return Ok(false);
        };
        let run = event.run_id.as_str();
        let key = |record| RecordKey::CodexDesktop {
            anchor: anchor.clone(),
            record,
        };
        let marker = |ordinal| {
            key(DesktopRecord::Coverage {
                ordinal,
                run: run.to_owned(),
            })
            .entity(run)
        };
        let delete = |request_id: String, what: &str| {
            self.conn
                .execute(
                    "DELETE FROM requests WHERE request_id = ?1 AND run_id = ?2",
                    params![request_id, run],
                )
                .map_err(|err| format!("{what}失败: {err}"))
        };
        match record {
            DesktopRecord::CoverageConfirmed { ordinal, .. } => {
                delete(marker(ordinal), "确认 Codex Desktop 用量覆盖")?;
                Ok(true)
            }
            DesktopRecord::Coverage { ordinal, .. } => {
                // The position may be a unit of this batch not merged yet.
                self.flush_units()?;
                let position = key(DesktopRecord::Position(ordinal)).entity(run);
                let confirmation = key(DesktopRecord::CoverageConfirmed {
                    ordinal,
                    run: run.to_owned(),
                })
                .encode();
                self.conn
                    .query_row(
                        "SELECT EXISTS(SELECT 1 FROM requests WHERE request_id = ?1 AND run_id = ?2)
                             OR EXISTS(SELECT 1 FROM ingested_events WHERE ingest_event_id = ?3)",
                        params![position, run, confirmation],
                        |row| row.get::<_, bool>(0),
                    )
                    .map_err(|err| format!("查询 Codex Desktop 用量覆盖失败: {err}"))
            }
            DesktopRecord::Position(ordinal) | DesktopRecord::Revision { ordinal, .. } => {
                // The position now belongs to the Run and replaces its marker.
                delete(marker(ordinal), "更新 Codex Desktop 用量覆盖")?;
                Ok(false)
            }
            DesktopRecord::Usage { .. } => Ok(false),
        }
    }

    /// 一次同步同时更新 PR 评审记录和该 PR 的全部提交映射。
    pub fn apply_pr_sync(&self, record: &PrSyncRecord) -> Result<(), String> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|err| format!("开始 PR 同步事务失败: {err}"))?;
        Self::index_pr(&tx, record)?;
        tx.commit()
            .map_err(|err| format!("提交 PR 同步事务失败: {err}"))
    }

    fn index_pr(tx: &Connection, record: &PrSyncRecord) -> Result<(), String> {
        let pr_number = record.pr_number as i64;
        tx.execute(
            "INSERT INTO pr_reviews (repo, pr_number, task_id, review_rework_rounds)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(repo, pr_number) DO UPDATE SET
                 task_id = excluded.task_id,
                 review_rework_rounds = excluded.review_rework_rounds",
            params![
                record.repo,
                pr_number,
                record.task_id,
                record.review_rework_rounds
            ],
        )
        .map_err(|err| format!("写入 PR 评审记录失败: {err}"))?;
        for mapping in &record.commit_mappings {
            tx.execute(
                "UPDATE commit_links
                 SET main_oid = ?2, pr_number = ?3, unresolved_reason = ?4
                 WHERE original_oid = ?1",
                params![
                    mapping.original_oid,
                    mapping.main_oid,
                    pr_number,
                    mapping.unresolved_reason,
                ],
            )
            .map_err(|err| format!("回填 commit_links.main_oid 失败: {err}"))?;
        }
        Ok(())
    }

    pub fn commit_link_main_oid(
        &self,
        run_id: &str,
        original_oid: &str,
    ) -> Result<(Option<String>, Option<String>), String> {
        self.conn
            .query_row(
                "SELECT main_oid, unresolved_reason FROM commit_links WHERE run_id = ?1 AND original_oid = ?2",
                params![run_id, original_oid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|err| format!("查询 commit_links 失败: {err}"))
    }

    fn load_run_files(&mut self, files: &[PathBuf]) -> Result<usize, String> {
        let mut total = 0;
        for file in files {
            let text = fs::read_to_string(file)
                .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
            let mut events = Vec::new();
            for (idx, line) in text.lines().enumerate() {
                if line.trim().is_empty() {
                    continue;
                }
                let ev: EventEnvelope = serde_json::from_str(line).map_err(|err| {
                    format!("{} 第 {} 行 JSON 解析失败: {err}", file.display(), idx + 1)
                })?;
                require_event_version(&ev, file, idx + 1)?;
                events.push(ev);
            }
            total += self.ingest_events(&events)?;
        }
        Ok(total)
    }

    /// Counter streams that this repository's Runs report.
    fn local_streams(&self) -> Result<HashSet<String>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT DISTINCT stream_key_json FROM counter_observations
                 WHERE request_id IS NOT NULL",
            )
            .map_err(|err| format!("读取计数流失败: {err}"))?;
        stmt.query_map([], |row| row.get(0))
            .map_err(|err| format!("读取计数流失败: {err}"))?
            .collect::<Result<_, _>>()
            .map_err(|err| format!("读取计数流失败: {err}"))
    }

    /// Readings of `streams` in one Run file of another business repository.
    /// They set baselines only; the file is otherwise not projected.
    ///
    /// A context record passes the same admission as a local one: a line
    /// that cannot be decoded makes the file unreadable, and a record that
    /// breaks a rule is not used. Returns why records were not used.
    fn load_context_readings(
        &mut self,
        file: &Path,
        streams: &HashSet<String>,
    ) -> Result<Vec<String>, String> {
        let text = fs::read_to_string(file)
            .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
        let mut invalid = Vec::new();
        // A reading that states no time of its own is ordered by the time
        // its unit states in another record of the same file, as it is in
        // the repository that owns it.
        let mut timed: Vec<(usize, EventEnvelope, String, i64)> = Vec::new();
        let mut units: HashSet<(String, String)> = HashSet::new();
        for (idx, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            // Decode every record: a text filter would miss escaped JSON.
            let ev: EventEnvelope = serde_json::from_str(line).map_err(|err| {
                format!("{} 第 {} 行 JSON 解析失败: {err}", file.display(), idx + 1)
            })?;
            let unit = Unit::of(&ev).map(|unit| unit.key());
            if let (
                Some(unit),
                EventPayload::RequestCompleted {
                    ended_at_ms: Some(at),
                    ..
                },
            ) = (&unit, &ev.payload)
            {
                timed.push((idx, ev.clone(), unit.clone(), *at));
            }
            // Only readings of these streams matter, and a cumulative record
            // of no known stream may be one of them.
            let class = crate::rules::counter_class(&ev);
            let wanted = match &class {
                crate::rules::CounterClass::NotCounter => false,
                crate::rules::CounterClass::Stream(key) => streams.contains(key),
                crate::rules::CounterClass::Suspect => true,
            };
            if !wanted {
                continue;
            }
            if let Err(err) = admit(&ev, file, idx + 1) {
                invalid.push(err);
                continue;
            }
            match (&class, &ev.payload) {
                (
                    crate::rules::CounterClass::Stream(_),
                    EventPayload::RequestCompleted {
                        counter_stream: Some(key),
                        ..
                    },
                ) => {
                    self.observe_counter(&ev, key, None)?;
                    if let Some(unit) = unit {
                        units.insert((ev.run_id.clone(), unit));
                    }
                }
                _ => invalid.push(format!(
                    "{} 第 {} 行的累计记录没有有效的计数流键",
                    file.display(),
                    idx + 1
                )),
            }
        }
        for (idx, ev, unit, at) in timed {
            let key = (ev.run_id.clone(), unit);
            if !units.contains(&key) {
                continue;
            }
            if let Err(err) = admit(&ev, file, idx + 1) {
                invalid.push(err);
                continue;
            }
            self.conn
                .execute(
                    "INSERT OR IGNORE INTO context_unit_times (ingest_event_id, run_id, unit, ended_at_ms)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![ev.ingest_event_id, key.0, key.1, at],
                )
                .map_err(|err| format!("记录上下文单元时间失败: {err}"))?;
        }
        Ok(invalid)
    }

    /// 从数据仓目录（`data/v1/repos/<repo>`）重建本地 SQLite。
    ///
    /// The projection is replaced, in one transaction, by the one that the
    /// business repo's current files define: what an earlier load saw never
    /// remains. A failure leaves the previous projection.
    pub fn load_repo_dir(&mut self, repo_data_dir: &Path) -> Result<usize, String> {
        self.atomically(|db| db.reload_repo_dir(repo_data_dir))
    }

    fn reload_repo_dir(&mut self, repo_data_dir: &Path) -> Result<usize, String> {
        for table in DERIVED_TABLES {
            self.conn
                .execute(&format!("DELETE FROM {table}"), [])
                .map_err(|err| format!("清空投影失败: {err}"))?;
        }
        self.dirty_streams.clear();
        self.dirty_units.borrow_mut().clear();
        let (repos, key) = repo_location(repo_data_dir)?;
        let repo_data_dir = repos.join(&key);
        if !repo_data_dir
            .try_exists()
            .map_err(|err| format!("访问 {} 失败: {err}", repo_data_dir.display()))?
        {
            return Ok(0);
        }
        let mut layout = ReadLayout::new(repos);
        let sources =
            repo_sources(&mut layout, Some(&repo_data_dir)).map_err(SourceError::into_message)?;
        // Project each Run file as it is read. Only counter readings wait for
        // the end, so memory does not grow with the data repository.
        self.defer_recompute = true;
        let loaded = self.load_run_files(&sources.runs);
        self.defer_recompute = false;
        let total = loaded?;
        // A counter can continue in a Run of another business repository.
        // Only streams that this repository reports are read there. Every
        // readable reading is used; an unreadable part leaves the shares of
        // these streams as ranges instead of failing the report.
        let streams = self.local_streams()?;
        if !streams.is_empty() {
            let canonical =
                |path: &Path| fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            let local: HashSet<PathBuf> = sources.runs.iter().map(|file| canonical(file)).collect();
            let (files, mut unreadable) = context_files(repos, &streams)?;
            let mut invalid = Vec::new();
            for file in files
                .iter()
                .filter(|file| !local.contains(&canonical(file)))
            {
                match self.load_context_readings(file, &streams) {
                    Ok(found) => invalid.extend(found),
                    Err(err) => unreadable.push(err),
                }
            }
            if let Some(reason) = unreadable.into_iter().next() {
                self.set_state(UNAVAILABLE_CONTEXT, &reason)?;
            }
            if let Some(reason) = invalid.into_iter().next() {
                self.set_state(INVALID_CONTEXT, &reason)?;
            }
            self.dirty_streams.extend(streams);
        }
        self.recompute_dirty_streams()?;

        let mut errors = Vec::new();
        for file in sources.records {
            let text = fs::read_to_string(&file)
                .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
            let raw: serde_json::Value = serde_json::from_str(&text)
                .map_err(|err| format!("{}: JSON 语法错误: {err}", file.display()))?;
            if !is_pr_source(&file, &raw) {
                continue;
            }
            match parse_pr_source(&mut layout, &file, &text) {
                Ok(rec) if rec.repo == key => Self::index_pr(&self.conn, &rec)?,
                // 仓库根目录也可能是上层仓库的编号区间。
                Ok(_) => {}
                Err(err) => errors.push(err),
            }
        }
        if !errors.is_empty() {
            // 即使两个源文件都位于错误路径，也列出两者，整次加载回滚。
            return Err(errors.join(
                "
",
            ));
        }
        Ok(total)
    }

    /// 列出历史 Run（可按 task_id、status 过滤）。
    pub fn list_runs(
        &self,
        task_filter: Option<&str>,
        status_filter: Option<&str>,
    ) -> Result<Vec<RunListRow>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT r.run_id, r.task_id, r.role, r.status, r.coverage, r.coverage_reason,
                        r.run_wall_time_ms,
                        (SELECT COUNT(1) FROM commit_links c WHERE c.run_id = r.run_id) AS commits
                 FROM run_coverage r
                 WHERE (?1 IS NULL OR r.task_id = ?1)
                   AND (?2 IS NULL OR r.status = ?2)
                 ORDER BY r.run_id ASC",
            )
            .map_err(|err| format!("准备 list_runs 查询失败: {err}"))?;
        let rows = stmt
            .query_map(params![task_filter, status_filter], |row| {
                Ok(RunListRow {
                    run_id: row.get(0)?,
                    task_id: row.get(1)?,
                    role: row.get(2)?,
                    status: row.get(3)?,
                    completeness: row.get(4)?,
                    gap_reason: row.get(5)?,
                    wall_time_ms: row.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                    commit_count: row.get::<_, i64>(7)? as usize,
                })
            })
            .map_err(|err| format!("查询 list_runs 失败: {err}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("读取 list_runs 失败: {err}"))
    }

    fn pr_rework_summary(&self, task_id: Option<&str>) -> Result<PrReworkSummary, String> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FILTER (WHERE review_rework_rounds = 0),
                        COUNT(*) FILTER (WHERE review_rework_rounds > 0),
                        COUNT(*) FILTER (WHERE review_rework_rounds IS NULL),
                        SUM(review_rework_rounds)
                 FROM pr_reviews WHERE ?1 IS NULL OR task_id = ?1",
                [task_id],
                |row| {
                    Ok(PrReworkSummary {
                        zero_round_prs: row.get(0)?,
                        reworked_prs: row.get(1)?,
                        unknown_prs: row.get(2)?,
                        observed_rounds: row.get(3)?,
                    })
                },
            )
            .map_err(|err| format!("汇总 PR 评审返工轮次失败: {err}"))
    }

    /// 全局汇总（`art report summary`）。
    pub fn global_summary(&self) -> Result<GlobalSummary, String> {
        let total_tasks: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM (
                     SELECT task_id FROM runs UNION SELECT task_id FROM pr_reviews
                 ) WHERE task_id IS NOT NULL AND task_id <> ''",
                [],
                |r| r.get(0),
            )
            .map_err(|err| format!("查询任务数失败: {err}"))?;
        let total_runs: i64 = self
            .conn
            .query_row("SELECT COUNT(1) FROM runs", [], |r| r.get(0))
            .map_err(|err| format!("查询运行数失败: {err}"))?;
        let complete_runs: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(1) FROM run_coverage WHERE coverage = 'complete'",
                [],
                |r| r.get(0),
            )
            .map_err(|err| format!("查询完整运行数失败: {err}"))?;
        let failed_or_cancelled_runs: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(1) FROM runs WHERE status IN ('failed', 'cancelled', 'aborted')",
                [],
                |r| r.get(0),
            )
            .map_err(|err| format!("查询失败运行数失败: {err}"))?;
        let total_tool_calls: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(1) FROM tool_calls WHERE parent_tool_call_id IS NULL",
                [],
                |r| r.get(0),
            )
            .map_err(|err| format!("查询工具数失败: {err}"))?;

        let mut model_effort_requests = BTreeMap::new();
        let mut stmt = self
            .conn
            .prepare(
                "SELECT model_id, COALESCE(effective_effort, 'unspecified'), COUNT(1)
                 FROM requests WHERE NOT (source = ?1 AND scope = 'run_self') AND role = 'request'
                 GROUP BY model_id, COALESCE(effective_effort, 'unspecified')",
            )
            .map_err(|err| format!("查询模型档位分布失败: {err}"))?;
        let rows = stmt
            .query_map([DESKTOP_SOURCE], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)? as usize,
                ))
            })
            .map_err(|err| format!("读取模型档位分布失败: {err}"))?;
        for item in rows {
            let (model, eff, count) = item.map_err(|err| format!("解析档位分布失败: {err}"))?;
            model_effort_requests.insert(format!("{model}[{eff}]"), count);
        }

        Ok(GlobalSummary {
            total_tasks: total_tasks as usize,
            pr_rework: self.pr_rework_summary(None)?,
            total_runs: total_runs as usize,
            complete_runs: complete_runs as usize,
            failed_or_cancelled_runs: failed_or_cancelled_runs as usize,
            total_requests: model_effort_requests.values().sum(),
            total_tool_calls: total_tool_calls as usize,
            model_effort_requests,
        })
    }

    /// 诊断采集缺口与未解析主干提交（`art report doctor`）。
    pub fn doctor_report(&self) -> Result<DoctorReport, String> {
        let mut gap_stmt = self
            .conn
            .prepare(
                "SELECT run_id, task_id, COALESCE(coverage, 'unknown'), coverage_reason
                 FROM run_coverage
                 WHERE coverage IS NULL OR coverage != 'complete'
                 ORDER BY run_id ASC",
            )
            .map_err(|err| format!("查询缺口失败: {err}"))?;
        let completeness_gaps = gap_stmt
            .query_map([], |row| {
                Ok(CompletenessGap {
                    run_id: row.get(0)?,
                    task_id: row.get(1)?,
                    completeness: row.get(2)?,
                    gap_reason: row.get(3)?,
                })
            })
            .map_err(|err| format!("读取缺口失败: {err}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("解析缺口失败: {err}"))?;

        let mut unres_stmt = self
            .conn
            .prepare(
                "SELECT run_id, original_oid, pr_number, unresolved_reason
                 FROM commit_links
                 WHERE main_oid IS NULL
                 ORDER BY run_id ASC, original_oid ASC",
            )
            .map_err(|err| format!("查询未解析提交失败: {err}"))?;
        let unresolved_commits = unres_stmt
            .query_map([], |row| {
                Ok(UnresolvedCommit {
                    run_id: row.get(0)?,
                    original_oid: row.get(1)?,
                    pr_number: row.get::<_, Option<i64>>(2)?.map(|v| v as u64),
                    unresolved_reason: row.get(3)?,
                })
            })
            .map_err(|err| format!("读取未解析提交失败: {err}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("解析未解析提交失败: {err}"))?;

        let mut pr_stmt = self
            .conn
            .prepare(
                "SELECT repo, pr_number, task_id FROM pr_reviews
                 WHERE review_rework_rounds IS NULL ORDER BY repo, pr_number",
            )
            .map_err(|err| format!("查询 PR 评审返工缺口失败: {err}"))?;
        let missing_rework_rounds = pr_stmt
            .query_map([], |row| {
                Ok(PrReworkGap {
                    repo: row.get(0)?,
                    pr_number: row.get::<_, i64>(1)? as u64,
                    task_id: row.get(2)?,
                })
            })
            .map_err(|err| format!("读取 PR 评审返工缺口失败: {err}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("解析 PR 评审返工缺口失败: {err}"))?;

        Ok(DoctorReport {
            completeness_gaps,
            unresolved_commits,
            missing_rework_rounds,
        })
    }

    /// 按 Task 汇总质量/投入/耗时与覆盖率（严格执行父子作用域互斥与 null 语义保留）。
    pub fn task_summary(&self, task_id: &str) -> Result<TaskSummary, String> {
        #[derive(Debug)]
        struct RunRow {
            run_id: String,
            parent_run_id: Option<String>,
            role: String,
            status: Option<String>,
            completeness: Option<String>,
            gap_reason: Option<String>,
            missing_usage: bool,
            wall_time_ms: Option<u64>,
            summary_scope: Option<String>,
            summary_source: Option<String>,
            summary_usage: Option<NormalizedUsage>,
            ended_at_ms: Option<i64>,
        }

        let mut stmt = self
            .conn
            .prepare(
                "SELECT run_id, parent_run_id, role, status, coverage, coverage_reason,
                        run_wall_time_ms, summary_scope, summary_source,
                        summary_usage_json, gap_reason, ended_at_ms
                 FROM run_coverage WHERE task_id = ?1 ORDER BY run_id ASC",
            )
            .map_err(|err| format!("准备 runs 查询失败: {err}"))?;

        let runs: Vec<RunRow> = stmt
            .query_map(params![task_id], |row| {
                let declared_gap: Option<String> = row.get(10)?;
                let coverage_reason: Option<String> = row.get(5)?;
                let summary: Option<String> = row.get(9)?;
                // A Run whose usage comes from a source that misses API calls
                // has a usage gap of its own, as a declared one does.
                let unrecorded = coverage_reason
                    .as_deref()
                    .is_some_and(|r| r.split(',').any(|g| g == "transcript_unrecorded_calls"));
                Ok(RunRow {
                    run_id: row.get(0)?,
                    parent_run_id: row.get(1)?,
                    role: row.get(2)?,
                    status: row.get(3)?,
                    completeness: row.get(4)?,
                    gap_reason: coverage_reason,
                    missing_usage: has_declared_usage_gap(declared_gap.as_deref()) || unrecorded,
                    wall_time_ms: row.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                    summary_scope: row.get(7)?,
                    summary_source: row.get(8)?,
                    summary_usage: summary.and_then(|json| serde_json::from_str(&json).ok()),
                    ended_at_ms: row.get(11)?,
                })
            })
            .map_err(|err| format!("查询 runs 失败: {err}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("读取 runs 行失败: {err}"))?;

        let mut per_run_usage: HashMap<&str, RunUsage> = HashMap::new();
        let mut effort_distribution: BTreeMap<String, usize> = BTreeMap::new();
        let mut single_model_requests = 0usize;
        let mut run_level_usage_summaries = 0usize;
        let mut cumulative_turn_snapshots = 0usize;
        let mut observed_request_latency_count = 0usize;
        let mut run_has_missing_baseline: HashSet<&str> = HashSet::new();
        let mut summary_conflicts: Vec<String> = Vec::new();

        for r in &runs {
            let mut rstmt = self
                .conn
                .prepare(
                    "SELECT source, native_message_id, scope, metric_mode, missing_initial_baseline,
                            model_id, COALESCE(effective_effort, 'unspecified'),
                            request_latency_ms, run_api_duration_ms, cost_usd,
                            input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                            output_tokens, reasoning_output_tokens, gap_reason,
                            lo_input_tokens, lo_cache_read_input_tokens,
                            lo_cache_write_input_tokens, lo_output_tokens,
                            lo_reasoning_output_tokens, source_anchor, ended_at_ms, role,
                            unit, request_id, lo_cost_usd, cost_share_nanos,
                            cost_share_after, uncached_input_tokens,
                            lo_uncached_input_tokens
                     FROM projected_requests WHERE run_id = ?1",
                )
                .map_err(|err| format!("准备 requests 查询失败: {err}"))?;
            let rows = rstmt
                .query_map(params![r.run_id], |row| {
                    let source: String = row.get(0)?;
                    let native_message_id: Option<String> = row.get(1)?;
                    let scope: String = row.get(2)?;
                    let metric_mode: String = row.get(3)?;
                    let missing_baseline: bool = row.get::<_, i64>(4)? != 0;
                    let model_id: String = row.get(5)?;
                    let effort: String = row.get(6)?;
                    let request_latency_ms: Option<u64> =
                        row.get::<_, Option<i64>>(7)?.map(|v| v as u64);
                    let run_api_duration_ms: Option<u64> =
                        row.get::<_, Option<i64>>(8)?.map(|v| v as u64);
                    let cost_exact: Option<f64> = row.get(9)?;
                    let observed = NormalizedUsage {
                        uncached_input_tokens: row.get::<_, Option<i64>>(29)?.map(|v| v as u64),
                        input_tokens: row.get::<_, Option<i64>>(10)?.map(|v| v as u64),
                        cache_read_input_tokens: row.get::<_, Option<i64>>(11)?.map(|v| v as u64),
                        cache_write_input_tokens: row.get::<_, Option<i64>>(12)?.map(|v| v as u64),
                        output_tokens: row.get::<_, Option<i64>>(13)?.map(|v| v as u64),
                        reasoning_output_tokens: row.get::<_, Option<i64>>(14)?.map(|v| v as u64),
                    };
                    let lower = NormalizedUsage {
                        uncached_input_tokens: row.get::<_, Option<i64>>(30)?.map(|v| v as u64),
                        input_tokens: row.get::<_, Option<i64>>(16)?.map(|v| v as u64),
                        cache_read_input_tokens: row.get::<_, Option<i64>>(17)?.map(|v| v as u64),
                        cache_write_input_tokens: row.get::<_, Option<i64>>(18)?.map(|v| v as u64),
                        output_tokens: row.get::<_, Option<i64>>(19)?.map(|v| v as u64),
                        reasoning_output_tokens: row.get::<_, Option<i64>>(20)?.map(|v| v as u64),
                    };
                    let anchor: Option<String> = row.get(21)?;
                    let ended_at_ms: Option<i64> = row.get(22)?;
                    // The exact columns hold proven values only; the lower
                    // columns hold every proven lower bound.
                    let exact = match (source.as_str(), scope.as_str()) {
                        (DESKTOP_SOURCE, "run_self") => {
                            let gap_reason: Option<String> = row.get(15)?;
                            complete_summary_usage(&observed, gap_reason.as_deref())
                        }
                        _ => observed,
                    };
                    let usage = Bounds {
                        exact: usage::fields(&exact),
                        lower: usage::fields(&lower),
                    };
                    let role: String = row.get(23)?;
                    let unit: Option<String> = row.get(24)?;
                    let request_id: String = row.get(25)?;
                    let lo_cost_usd: Option<f64> = row.get(26)?;
                    let share = row
                        .get::<_, Option<i64>>(27)?
                        .map(|nanos| -> rusqlite::Result<CostShare> {
                            Ok(CostShare {
                                id: request_id.clone(),
                                after: row.get(28)?,
                                nanos: nanos as u64,
                            })
                        })
                        .transpose()?;
                    Ok((
                        source,
                        native_message_id,
                        scope,
                        metric_mode,
                        missing_baseline,
                        model_id,
                        effort,
                        request_latency_ms,
                        run_api_duration_ms,
                        (cost_exact, lo_cost_usd, share),
                        usage,
                        anchor,
                        ended_at_ms,
                        role,
                        unit,
                        request_id,
                    ))
                })
                .map_err(|err| format!("查询 requests 失败: {err}"))?;
            let mut rows = rows
                .collect::<Result<Vec<_>, _>>()
                .map_err(|err| format!("读取 requests 失败: {err}"))?;
            // One upstream message is counted once in its Run. A message fact
            // of a summary describes its usage with its unit; the record of
            // the same message from a turn that ended without a result still
            // counts as the observed request, but its usage only adds the
            // fields it discloses to what the fact proves, merged field by
            // field and closed again under the semantics of the source.
            let described: HashSet<(String, String)> = rows
                .iter()
                .filter(|item| item.13 == "summary")
                .filter_map(|item| Some((item.0.clone(), item.1.clone()?)))
                .collect();
            let mut unfinished: HashMap<(String, String), Bounds> = HashMap::new();
            let mut superseded: HashSet<usize> = HashSet::new();
            for (idx, item) in rows.iter().enumerate() {
                let Some(message) = item.1.clone().filter(|_| item.13 == "request") else {
                    continue;
                };
                let key = (item.0.clone(), message);
                if described.contains(&key) {
                    let bounds = unfinished.entry(key).or_default();
                    *bounds = bounds.at_least(&item.10);
                    superseded.insert(idx);
                }
            }
            for item in &mut rows {
                if item.13 == "summary"
                    && let Some(message) = &item.1
                    && let Some(raised) = unfinished.get(&(item.0.clone(), message.clone()))
                {
                    item.10 = item.10.at_least(raised).close(Semantics::of(&item.0)).0;
                }
            }
            for (idx, item) in rows.into_iter().enumerate() {
                let superseded = superseded.contains(&idx);
                let (
                    source,
                    native_message_id,
                    scope,
                    metric_mode,
                    missing_baseline,
                    model_id,
                    effort,
                    request_latency_ms,
                    run_api_duration_ms,
                    (cost_exact, lo_cost_usd, cost_share),
                    usage,
                    anchor,
                    ended_at_ms,
                    role,
                    unit,
                    request_id,
                ) = item;
                let part = if role == "unit_facts" {
                    Part::Facts
                } else {
                    summary_part(&r.run_id, &request_id)
                };
                // A summary row that discloses no token field, such as a
                // cumulative reading of cost alone, is no token evidence. A
                // per-model delta is: the model was used, and the tokens it
                // leaves undisclosed are unknown.
                let states_tokens = usage.lower.iter().any(Option::is_some);
                let usage = (part != Part::Facts
                    && (role == "request" || states_tokens || part == Part::Model))
                    .then_some(usage);
                // Usage whose cost no record states leaves the estimate
                // incomplete; a turn or a message is priced by its models.
                let cost = match (cost_exact, lo_cost_usd) {
                    (None, None) => (usage.is_some() && matches!(part, Part::Record | Part::Model))
                        .then_some(Cost::UNPRICED),
                    (exact, lo) => Some(Cost::stated(lo.or(exact).unwrap_or(0.0), exact)),
                };
                // The API duration belongs to the stream of its source and
                // anchor; the rows of one unit state it once.
                let unit = unit.unwrap_or_else(|| request_id.clone());
                let api = run_api_duration_ms.map(|ms| ApiReading {
                    stream: anchor.as_ref().map(|a| format!("{source}\u{1f}{a}")),
                    unit: unit.clone(),
                    ms,
                });
                if usage.is_some() {
                    let is_cumulative = metric_mode == "cumulative_snapshot";
                    let desktop_summary = source == DESKTOP_SOURCE && scope == "run_self";
                    // A transcript attempt names no message, yet it is one
                    // request attempt, not a summary of the tree.
                    let is_run_level_summary = desktop_summary
                        || role == "summary"
                        || (scope == "run_tree"
                            && native_message_id.is_none()
                            && source != crate::identity::CLAUDE_TRANSCRIPT);
                    if is_run_level_summary {
                        run_level_usage_summaries += 1;
                    } else if is_cumulative {
                        cumulative_turn_snapshots += 1;
                    } else {
                        single_model_requests += 1;
                        if request_latency_ms.is_some() {
                            observed_request_latency_count += 1;
                        }
                    }
                    // Running totals of stream summaries never enter the
                    // usage of a Run, so their baseline leaves none unknown.
                    if missing_baseline && !matches!(part, Part::ModelTotal | Part::CostTotal) {
                        run_has_missing_baseline.insert(r.run_id.as_str());
                    }
                    if !desktop_summary && role == "request" {
                        *effort_distribution
                            .entry(format!("{model_id}[{effort}]"))
                            .or_insert(0) += 1;
                    }
                }
                // A message fact of the same Run states the usage of a
                // superseded record; the record stays an observed request.
                let (usage, cost) = if superseded {
                    (None, None)
                } else {
                    (usage, cost)
                };
                // A message fact names its message, and so does the record
                // of a stream message whose turn ended without a summary in
                // its copy: another copy's summary may count it.
                let message = (part == Part::Message
                    || (role == "request" && source == crate::identity::CLAUDE_STREAM))
                    .then_some(native_message_id)
                    .flatten();
                per_run_usage
                    .entry(r.run_id.as_str())
                    .or_default()
                    .push(CoverageRow {
                        source,
                        anchor,
                        unit,
                        part,
                        tree: scope == "run_tree",
                        usage,
                        cost,
                        message,
                        api,
                        ended_at_ms,
                        cost_share,
                        model: matches!(part, Part::Model | Part::ModelTotal).then_some(model_id),
                    });
            }
            // A usage summary on `run_ended` states the usage of the Run, or
            // of its tree, as of its end, beside whatever records the Run
            // has. Any disclosed field counts, closed under the semantics of
            // the source that wrote it, like a request.
            let usage = per_run_usage.entry(r.run_id.as_str()).or_default();
            if let Some(summary) = &r.summary_usage
                && usage::fields(summary).iter().any(Option::is_some)
            {
                let source = r.summary_source.as_deref().unwrap_or_default();
                let (bounds, conflicts) = Bounds::disclosed(summary).close(Semantics::of(source));
                if !conflicts.is_empty() {
                    summary_conflicts.push(format!(
                        "usage_field_conflict: run `{}` 的用量汇总字段互相矛盾（{}），这些字段的完整值未知",
                        r.run_id,
                        conflicts.join(", ")
                    ));
                }
                usage.summarize(
                    bounds,
                    r.summary_scope.as_deref() == Some("run_tree"),
                    r.ended_at_ms,
                );
            }
        }

        let nodes: Vec<RunNode> = runs
            .iter()
            .map(|r| RunNode {
                run_id: &r.run_id,
                parent_run_id: r.parent_run_id.as_deref(),
                missing_usage: r.missing_usage,
            })
            .collect();
        for usage in per_run_usage.values_mut() {
            usage.settle();
        }
        let coverage = cover(&nodes, &per_run_usage);
        let mut coverage_warnings = coverage.warnings;
        coverage_warnings.extend(summary_conflicts);
        let mut uncertain_coverage = !coverage_warnings.is_empty();
        if coverage
            .token_runs
            .iter()
            .any(|id| run_has_missing_baseline.contains(id))
        {
            uncertain_coverage = true;
            coverage_warnings.push(
                "missing_initial_baseline: 存在缺失初始基线的累计流，缺少基线的字段完整值未知"
                    .to_string(),
            );
        }
        let observed = coverage.totals.lower_usage();
        let exact = coverage.totals.exact_usage();
        let observed_input_tokens = observed.input_tokens;
        let observed_output_tokens = observed.output_tokens;
        let input_tokens = exact.input_tokens;
        let output_tokens = exact.output_tokens;
        let cache_read_input_tokens = exact.cache_read_input_tokens;
        let cache_write_input_tokens = exact.cache_write_input_tokens;
        let reasoning_output_tokens = exact.reasoning_output_tokens;
        let total_tokens = match (input_tokens, output_tokens) {
            (Some(i), Some(o)) => Some(i + o),
            _ => None,
        };

        let mut complete_runs = 0usize;
        let mut failed_or_cancelled_runs = 0usize;
        let mut no_commit_runs = 0usize;
        let mut tool_logical_calls = 0usize;
        let mut tool_total_attempts = 0u64;
        let mut tool_cumulative_time_ms = 0u64;
        let mut tool_active_time_ms = 0u64;
        let mut run_list = Vec::with_capacity(runs.len());

        for r in &runs {
            if matches!(
                r.status.as_deref(),
                Some("failed" | "cancelled" | "aborted")
            ) {
                failed_or_cancelled_runs += 1;
            }
            let commit_count: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(1) FROM commit_links WHERE run_id = ?1",
                    params![r.run_id],
                    |row| row.get(0),
                )
                .map_err(|err| format!("查询 commit_links 计数失败: {err}"))?;
            if commit_count == 0 {
                no_commit_runs += 1;
            }

            let mut tstmt = self
                .conn
                .prepare(
                    "SELECT attempt_count, started_at_ms, ended_at_ms
                     FROM tool_calls
                     WHERE run_id = ?1 AND parent_tool_call_id IS NULL",
                )
                .map_err(|err| format!("准备 tool_calls 查询失败: {err}"))?;
            let mut intervals = Vec::new();
            let trows = tstmt
                .query_map(params![r.run_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)? as u64,
                        row.get::<_, Option<i64>>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                    ))
                })
                .map_err(|err| format!("查询 tool_calls 失败: {err}"))?;
            for item in trows {
                let (attempts, start, end) =
                    item.map_err(|err| format!("读取 tool_calls 失败: {err}"))?;
                tool_logical_calls += 1;
                tool_total_attempts += attempts;
                if let (Some(s), Some(e)) = (start, end) {
                    intervals.push((s, e));
                }
            }
            let (cum, act) = tool_time_stats(&intervals);
            tool_cumulative_time_ms += cum;
            tool_active_time_ms += act;

            if r.completeness.as_deref() == Some("complete") {
                complete_runs += 1;
            } else {
                uncertain_coverage = true;
                if let Some(reason) = &r.gap_reason {
                    coverage_warnings.push(format!("run `{}`: {reason}", r.run_id));
                }
            }

            run_list.push(RunListRow {
                run_id: r.run_id.clone(),
                task_id: Some(task_id.to_string()),
                role: r.role.clone(),
                status: r.status.clone(),
                completeness: r.completeness.clone(),
                gap_reason: r.gap_reason.clone(),
                commit_count: commit_count as usize,
                wall_time_ms: r.wall_time_ms,
            });
        }

        let estimated_cost_usd = coverage.cost.and_then(|c| c.exact);
        let observed_estimated_cost_usd = coverage.cost.map(|c| c.lo);
        let run_api_duration_ms = coverage.api.and_then(|a| a.exact);
        let observed_run_api_duration_ms = coverage.api.map(|a| a.lo);

        let request_count_known = single_model_requests > 0
            && run_level_usage_summaries == 0
            && cumulative_turn_snapshots == 0
            && !runs.iter().any(|run| run.missing_usage);
        let request_latency_known =
            request_count_known && observed_request_latency_count == single_model_requests;
        if single_model_requests == 0 && run_level_usage_summaries > 0 {
            coverage_warnings.push("观测到 0 条逐请求记录，实际请求数与单次延迟未知".to_string());
        }

        Ok(TaskSummary {
            task_id: task_id.to_string(),
            pr_rework: self.pr_rework_summary(Some(task_id))?,
            total_runs: runs.len(),
            complete_runs,
            failed_or_cancelled_runs,
            no_commit_runs,
            input_tokens,
            observed_input_tokens,
            cache_read_input_tokens,
            cache_write_input_tokens,
            output_tokens,
            observed_output_tokens,
            reasoning_output_tokens,
            total_tokens,
            estimated_cost_usd,
            observed_estimated_cost_usd,
            run_api_duration_ms,
            observed_run_api_duration_ms,
            single_model_requests,
            run_level_usage_summaries,
            cumulative_turn_snapshots,
            request_count_known,
            request_latency_known,
            effort_distribution,
            tool_logical_calls,
            tool_total_attempts,
            tool_cumulative_time_ms,
            tool_active_time_ms,
            uncertain_coverage,
            coverage_warnings,
            runs: run_list,
        })
    }
}

/// Run files of the data repo that may hold readings of `streams`, and the
/// parts that could not be read. The catalog locates them by stream; without
/// a usable catalog every readable Run file is a candidate. Both views read
/// the same readings: the catalog also lists files with cumulative records
/// of no known stream.
fn context_files(
    repos: &Path,
    streams: &HashSet<String>,
) -> Result<(Vec<PathBuf>, Vec<String>), String> {
    // The catalog is read without changing it; any failure to use it
    // falls back to the direct scan, so the report never depends on it.
    let located = crate::layout::data_root_of(repos)
        .ok_or_else(|| format!("{} 不是数据仓的仓库目录", repos.display()))
        .and_then(|root| {
            let state = crate::write::local_state_dir(root)?;
            let (view, unreadable) = StreamView::read(root, &state)?;
            Ok((
                view.files_for(streams.iter().map(String::as_str)),
                unreadable,
            ))
        });
    if let Ok(located) = located {
        return Ok(located);
    }
    let mut layout = ReadLayout::new(repos);
    let all = repo_sources_partial(&mut layout, None).map_err(SourceError::into_message)?;
    Ok((all.runs, all.unreadable))
}

/// A cost in USD as whole billionths of a dollar, to the nearest one.
fn to_nanos(usd: f64) -> u64 {
    // Costs are finite and non-negative (`invalid_cost`); the cast
    // saturates beyond `u64::MAX` billionths.
    (usd * 1e9).round() as u64
}

fn from_nanos(nanos: u64) -> f64 {
    nanos as f64 / 1e9
}

/// Whether a record states that its counter's starting value is unknown:
/// lost readings of a resumed counter, or a summary whose totals may carry
/// over from earlier processes.
fn lacks_baseline(gap_reason: &str) -> bool {
    gap_reason.contains("missing_initial_baseline")
        || gap_reason.contains("unknown_initial_baseline")
}

fn sql(value: Option<u64>) -> Option<i64> {
    value.map(|v| i64::try_from(v).unwrap_or(i64::MAX))
}

/// What one request record states, as stored for merging.
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
struct RequestFact {
    request_id: String,
    run_id: String,
    native_message_id: Option<String>,
    source: String,
    source_anchor: Option<String>,
    model_id: String,
    effort: Option<String>,
    scope: String,
    metric_mode: String,
    completeness: String,
    gap_reason: Option<String>,
    request_latency_ms: Option<u64>,
    run_api_duration_ms: Option<u64>,
    /// How long a summary's unit took, as upstream states it.
    #[serde(default)]
    run_duration_ms: Option<u64>,
    cost_usd: Option<f64>,
    /// The proven lower bound of the cost; a delta states its cost exactly.
    #[serde(default)]
    lo_cost_usd: Option<f64>,
    /// Upstream end of the request, when known.
    ended_at_ms: Option<i64>,
    /// The usage it discloses; closed once, when the request is projected.
    bounds: Bounds,
    metadata_revision: i64,
    /// `request`, `summary` or `unit_facts` (the `role` column).
    #[serde(default = "request_role")]
    role: String,
    /// The observation unit of a summary row.
    #[serde(default)]
    unit: Option<String>,
}

fn request_role() -> String {
    "request".to_owned()
}

/// What a projected row of `run_id` is to coverage, from the identity in its
/// request ID.
fn summary_part(run_id: &str, request_id: &str) -> Part {
    let part = request_id
        .strip_prefix(run_id)
        .and_then(|rest| rest.strip_prefix(':'))
        .and_then(|id| RecordKey::decode(id).ok())
        .and_then(|key| key.summary().map(|(part, _)| part.clone()));
    match part {
        None => Part::Record,
        Some(SummaryPart::Turn) => Part::Turn,
        Some(SummaryPart::Message(_)) => Part::Message,
        Some(SummaryPart::Model(_)) => Part::Model,
        Some(SummaryPart::ModelTotal(_)) => Part::ModelTotal,
        Some(SummaryPart::CostTotal) => Part::CostTotal,
        Some(SummaryPart::Time) => Part::Facts,
    }
}

/// An observation unit of a delta record, as the projection keys it.
#[derive(Clone)]
enum Unit {
    /// One upstream message of one source.
    Message { source: String, message: String },
    /// A stream summary: the disclosures of its facts.
    Summary { unit: String, fact: String },
}

impl Unit {
    fn of(event: &EventEnvelope) -> Option<Self> {
        if let EventPayload::RequestCompleted {
            native_message_id: Some(message),
            provenance,
            ..
        } = &event.payload
        {
            return Some(Self::Message {
                source: provenance.source.clone(),
                message: message.clone(),
            });
        }
        let key = RecordKey::decode(&event.ingest_event_id).ok()?;
        Some(Self::Summary {
            unit: key.unit()?.encode(),
            fact: key.fact()?,
        })
    }

    fn key(&self) -> String {
        match self {
            Self::Message { source, message } => Claim::Message {
                source: source.clone(),
                message: message.clone(),
            }
            .key(),
            Self::Summary { unit, .. } => Claim::Unit(unit.clone()).key(),
        }
    }

    fn role(&self) -> &str {
        match self {
            Self::Message { .. } => "message",
            Self::Summary { fact, .. } => fact,
        }
    }
}

impl RequestFact {
    /// Whether the record states a transcript message that had not ended
    /// (adapters section 1.2): its usage is a lower bound.
    fn is_snapshot(&self) -> bool {
        self.source == crate::identity::CLAUDE_TRANSCRIPT
            && self.gaps().iter().any(|g| g == "missing_terminal_record")
    }

    fn gaps(&self) -> Vec<String> {
        self.gap_reason
            .iter()
            .flat_map(|g| g.split(',').map(str::to_owned))
            .collect()
    }

    /// Mark the request partial with `gap`, keeping its other gaps.
    fn mark(&mut self, gap: &str) {
        let mut gaps = self.gaps();
        gaps.push(gap.to_owned());
        gaps.sort();
        gaps.dedup();
        self.completeness = "partial".to_owned();
        self.gap_reason = Some(gaps.join(","));
    }

    /// The rows of one stream summary, from the disclosures of its facts.
    ///
    /// Every disclosure of one fact is merged field by field first: a field
    /// that one disclosure states is taken from it, equal values agree, and
    /// different values leave the field unknown, with
    /// `fact_disclosure_conflict`. The time fact then dates every row of the
    /// unit: its timestamp is their end, and `missing_timestamp` holds when
    /// no disclosure states it. The turn and each model become a `summary`
    /// row: usage, but no request. A summary that states only its times
    /// becomes a `unit_facts` row, which carries its API duration.
    fn reconcile(unit: &str, facts: Vec<(String, String, Self)>) -> Vec<Self> {
        let mut by_fact: BTreeMap<String, (Option<SummaryPart>, Vec<Self>)> = BTreeMap::new();
        for (id, fact, record) in facts {
            let part = RecordKey::decode(&id)
                .ok()
                .and_then(|key| key.summary().map(|(part, _)| part.clone()));
            let entry = by_fact.entry(fact).or_insert((part, Vec::new()));
            entry.1.push(record);
        }
        let mut time: Option<Self> = None;
        let mut rows: Vec<Self> = Vec::new();
        for (_, (part, records)) in by_fact {
            let Some(merged) = Self::merge_disclosures(records) else {
                continue;
            };
            match part {
                Some(SummaryPart::Time) => time = Some(merged),
                _ => rows.push(merged),
            }
        }
        let ended_at_ms = time.as_ref().and_then(|t| t.ended_at_ms);
        let api = time.as_ref().and_then(|t| t.run_api_duration_ms);
        if rows.is_empty() {
            let Some(mut facts_row) = time.clone() else {
                return Vec::new();
            };
            "unit_facts".clone_into(&mut facts_row.role);
            facts_row.bounds = Bounds::default();
            rows.push(facts_row);
        }
        for row in &mut rows {
            if row.role != "unit_facts" {
                "summary".clone_into(&mut row.role);
            }
            row.unit = Some(unit.to_owned());
            row.ended_at_ms = ended_at_ms;
            row.run_api_duration_ms = api;
            if let Some(time) = &time {
                for gap in time.gaps() {
                    row.mark(&gap);
                }
            }
            if ended_at_ms.is_none() {
                row.mark("missing_timestamp");
            }
        }
        rows
    }

    /// Merge the disclosures of one fact of a stream summary. The merged
    /// row takes the smallest identity of the disclosures.
    fn merge_disclosures(mut records: Vec<Self>) -> Option<Self> {
        records.sort_by(|a, b| a.request_id.cmp(&b.request_id));
        let mut records = records.into_iter();
        let mut merged = records.next()?;
        fn same<T: PartialEq + Copy>(into: &mut Option<T>, from: Option<T>, conflict: &mut bool) {
            match (*into, from) {
                (None, from) => *into = from,
                (Some(a), Some(b)) if a != b => {
                    *into = None;
                    *conflict = true;
                }
                _ => {}
            }
        }
        // A field that two disclosures state differently stays unknown.
        let mut token_conflict = [false; FIELDS];
        let mut cost_conflict = false;
        let mut time_conflict = [false; 3];
        for record in records {
            for i in 0..FIELDS {
                if token_conflict[i] {
                    continue;
                }
                same(
                    &mut merged.bounds.exact[i],
                    record.bounds.exact[i],
                    &mut token_conflict[i],
                );
                merged.bounds.lower[i] = merged.bounds.lower[i].max(record.bounds.lower[i]);
            }
            match (merged.cost_usd, record.cost_usd) {
                (None, from) if !cost_conflict => merged.cost_usd = from,
                (Some(a), Some(b)) if !crate::observation_unit::costs_agree(a, b) => {
                    merged.cost_usd = None;
                    cost_conflict = true;
                }
                _ => {}
            }
            if !time_conflict[0] {
                same(
                    &mut merged.ended_at_ms,
                    record.ended_at_ms,
                    &mut time_conflict[0],
                );
            }
            for (k, into, from) in [
                (1, &mut merged.run_duration_ms, record.run_duration_ms),
                (
                    2,
                    &mut merged.run_api_duration_ms,
                    record.run_api_duration_ms,
                ),
            ] {
                if !time_conflict[k] {
                    same(into, from, &mut time_conflict[k]);
                }
            }
            merged.source_anchor = merged.source_anchor.or(record.source_anchor.clone());
        }
        for (i, c) in token_conflict.iter().enumerate() {
            if *c {
                merged.bounds.exact[i] = None;
            }
        }
        merged.lo_cost_usd = merged.cost_usd;
        if token_conflict.contains(&true) || cost_conflict || time_conflict.contains(&true) {
            merged.mark("fact_disclosure_conflict");
        }
        Some(merged)
    }

    /// Merge the facts of one message, given in identity order. A field that
    /// one fact proves exactly is taken from it, equal values agree, and
    /// lower bounds keep the larger one; the merge is then closed under the
    /// semantics of the source, so complementary categories add up. A field
    /// with two different exact values, or an exact value below a proven
    /// bound, has no exact value, with `message_field_conflict`. The merged
    /// request takes the smallest identity of the group.
    fn merge(mut facts: Vec<Self>) -> Option<Self> {
        // A transcript message without a terminal record had not ended: its
        // values are only observed, lower bounds and no exact values.
        for fact in &mut facts {
            if fact.is_snapshot() {
                for i in 0..FIELDS {
                    fact.bounds.lower[i] = fact.bounds.lower[i].max(fact.bounds.exact[i]);
                    fact.bounds.exact[i] = None;
                }
            }
        }
        let mut facts = facts.into_iter();
        let mut merged = facts.next()?;
        let mut bounds = merged.bounds;
        let mut conflicted = [false; FIELDS];
        let mut complete = merged.completeness == "complete";
        let mut gaps = merged.gaps();
        for fact in facts {
            for i in 0..FIELDS {
                match (bounds.exact[i], fact.bounds.exact[i]) {
                    (None, from) => bounds.exact[i] = from,
                    (Some(a), Some(b)) if a != b => conflicted[i] = true,
                    _ => {}
                }
                bounds.lower[i] = bounds.lower[i].max(fact.bounds.lower[i]);
            }
            merged.source_anchor = merged.source_anchor.or(fact.source_anchor.clone());
            merged.effort = merged.effort.or(fact.effort.clone());
            merged.request_latency_ms = merged.request_latency_ms.or(fact.request_latency_ms);
            merged.run_api_duration_ms = merged.run_api_duration_ms.or(fact.run_api_duration_ms);
            merged.cost_usd = merged.cost_usd.or(fact.cost_usd);
            merged.lo_cost_usd = merged.lo_cost_usd.or(fact.lo_cost_usd);
            merged.ended_at_ms = merged.ended_at_ms.max(fact.ended_at_ms);
            if merged.model_id == "unknown" {
                merged.model_id.clone_from(&fact.model_id);
            }
            complete |= fact.completeness == "complete";
            gaps.extend(fact.gaps());
        }
        for (exact, conflict) in bounds.exact.iter_mut().zip(conflicted) {
            if conflict {
                *exact = None;
            }
        }
        let (bounds, more) = bounds.close(Semantics::of(&merged.source));
        merged.bounds = bounds;
        let conflict = conflicted.contains(&true) || !more.is_empty();
        gaps.sort();
        gaps.dedup();
        merged.gap_reason = (!gaps.is_empty()).then(|| gaps.join(","));
        if complete && !conflict {
            merged.completeness = "complete".to_owned();
            merged.gap_reason = None;
        } else {
            merged.completeness = "partial".to_owned();
            if conflict {
                merged.mark("message_field_conflict");
            }
        }
        Some(merged)
    }
}

fn metric_mode_str(m: MetricMode) -> &'static str {
    match m {
        MetricMode::Delta => "delta",
        MetricMode::CumulativeSnapshot => "cumulative_snapshot",
    }
}

pub fn collect_files_with_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in
        fs::read_dir(dir).map_err(|err| format!("读取目录 {} 失败: {err}", dir.display()))?
    {
        let entry = entry.map_err(|err| format!("读取目录 {} 的条目失败: {err}", dir.display()))?;
        let path = entry.path();
        // 跟随有效链接。即使条目名没有扩展名，也不能跳过可能包含记录的不可访问目录。
        let metadata = fs::metadata(&path)
            .map_err(|err| format!("无法读取 {} 的元数据: {err}", path.display()))?;
        if metadata.is_dir() && is_case_alias(&path) {
            continue;
        }
        if metadata.is_dir() {
            collect_files_with_ext(&path, ext, out)?;
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            out.push(path);
        }
    }
    Ok(())
}

fn completeness_str(c: Completeness) -> &'static str {
    match c {
        Completeness::Complete => "complete",
        Completeness::Partial => "partial",
        Completeness::Unknown => "unknown",
    }
}

fn scope_str(s: MetricScope) -> &'static str {
    match s {
        MetricScope::Request => "request",
        MetricScope::RunSelf => "run_self",
        MetricScope::RunTree => "run_tree",
        MetricScope::SessionTotal => "session_total",
    }
}

fn run_status_str(s: RunStatus) -> &'static str {
    match s {
        RunStatus::Succeeded => "succeeded",
        RunStatus::Failed => "failed",
        RunStatus::Cancelled => "cancelled",
        RunStatus::Aborted => "aborted",
        RunStatus::Incomplete => "incomplete",
    }
}
