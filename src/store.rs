//! JSONL 事实源写入与本地派生 SQLite（`telemetry.db`）幂等归并查询。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, params};

use crate::dedup::{CounterStreamDiffer, tool_time_stats};
use crate::redaction::check_public_redaction;
use crate::run_id::validate_run_id;
use crate::schema::{
    Completeness, EventEnvelope, EventPayload, MetricMode, MetricScope, NormalizedUsage,
    PrSyncRecord, RunStatus,
};

/// 将单条已脱敏事件追加写入 `data/v1/repos/<repo>/runs/<YYYY-MM>/<run_id>.jsonl`。
pub fn append_event_to_run_file(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    event: &EventEnvelope,
) -> Result<PathBuf, String> {
    validate_run_id(&event.run_id)?;
    if let Err(violations) = check_public_redaction(event) {
        return Err(format!("脱敏校验未通过: {}", violations.join("; ")));
    }
    let dir = data_repo_root
        .join("data")
        .join("v1")
        .join("repos")
        .join(repo_name)
        .join("runs")
        .join(year_month);
    fs::create_dir_all(&dir).map_err(|err| format!("创建目录失败: {err}"))?;
    let path = dir.join(format!("{}.jsonl", event.run_id));
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|err| format!("打开 JSONL 失败: {err}"))?;
    let line = serde_json::to_string(event).map_err(|err| format!("序列化事件失败: {err}"))?;
    writeln!(file, "{line}").map_err(|err| format!("写入 JSONL 失败: {err}"))?;
    Ok(path)
}

/// 按 Task 汇总的可信统计视图。
#[derive(Clone, Debug, PartialEq)]
pub struct TaskSummary {
    pub task_id: String,
    pub total_runs: usize,
    pub complete_runs: usize,
    pub failed_or_cancelled_runs: usize,
    pub no_commit_runs: usize,
    pub input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
    pub total_tokens: Option<u64>,
    pub tool_logical_calls: usize,
    pub tool_total_attempts: u64,
    pub tool_cumulative_time_ms: u64,
    pub tool_active_time_ms: u64,
}

/// 本地派生的 SQLite 索引库（不入 Git，随时可由 JSONL 重建）。
pub struct TelemetryDb {
    conn: Connection,
    differ: CounterStreamDiffer,
}

impl TelemetryDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        let conn = Connection::open(path).map_err(|err| format!("打开 SQLite 失败: {err}"))?;
        let db = Self {
            conn,
            differ: CounterStreamDiffer::default(),
        };
        db.init_schema()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|err| format!("创建内存库失败: {err}"))?;
        let db = Self {
            conn,
            differ: CounterStreamDiffer::default(),
        };
        db.init_schema()?;
        Ok(db)
    }

    fn init_schema(&self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "
                CREATE TABLE IF NOT EXISTS ingested_events (
                    ingest_event_id TEXT PRIMARY KEY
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
                    summary_input_tokens INTEGER,
                    summary_cache_read INTEGER,
                    summary_cache_write INTEGER,
                    summary_output_tokens INTEGER,
                    summary_reasoning INTEGER
                );
                CREATE TABLE IF NOT EXISTS requests (
                    request_id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    native_message_id TEXT,
                    model_id TEXT NOT NULL,
                    effective_effort TEXT,
                    scope TEXT NOT NULL,
                    completeness TEXT NOT NULL,
                    request_latency_ms INTEGER NOT NULL,
                    input_tokens INTEGER,
                    cache_read_input_tokens INTEGER,
                    cache_write_input_tokens INTEGER,
                    output_tokens INTEGER,
                    reasoning_output_tokens INTEGER
                );
                CREATE TABLE IF NOT EXISTS tool_calls (
                    tool_call_id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    parent_tool_call_id TEXT,
                    tool_name TEXT NOT NULL,
                    tool_category TEXT NOT NULL,
                    status TEXT NOT NULL,
                    attempt_count INTEGER NOT NULL,
                    started_at_ms INTEGER NOT NULL,
                    ended_at_ms INTEGER NOT NULL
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
                ",
            )
            .map_err(|err| format!("初始化 SQLite schema 失败: {err}"))
    }

    /// 幂等导入一批事件：重复 `ingest_event_id` 静默跳过，累计快照按独立计数流求差。
    pub fn ingest_events(&mut self, events: &[EventEnvelope]) -> Result<usize, String> {
        let mut inserted = 0usize;
        for event in events {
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
                let (inp, cr, cw, out, reas) = match usage_summary {
                    Some(u) => (
                        u.input_tokens.map(|v| v as i64),
                        u.cache_read_input_tokens.map(|v| v as i64),
                        u.cache_write_input_tokens.map(|v| v as i64),
                        u.output_tokens.map(|v| v as i64),
                        u.reasoning_output_tokens.map(|v| v as i64),
                    ),
                    None => (None, None, None, None, None),
                };
                self.conn
                    .execute(
                        "UPDATE runs SET
                            status = ?2,
                            ended_at_ms = ?3,
                            run_wall_time_ms = ?4,
                            completeness = ?5,
                            gap_reason = ?6,
                            summary_scope = ?7,
                            summary_input_tokens = ?8,
                            summary_cache_read = ?9,
                            summary_cache_write = ?10,
                            summary_output_tokens = ?11,
                            summary_reasoning = ?12
                        WHERE run_id = ?1",
                        params![
                            event.run_id,
                            run_status_str(*status),
                            ended_at_ms,
                            *run_wall_time_ms as i64,
                            completeness_str(provenance.completeness),
                            provenance.gap_reason,
                            scope_str(provenance.scope),
                            inp,
                            cr,
                            cw,
                            out,
                            reas,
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
                usage,
                counter_stream,
                provenance,
                ..
            } => {
                // 并行工具调用共享同一 native_message_id 时，请求级 token 只计一次。
                if let Some(msg_id) = native_message_id {
                    let exists: i64 = self
                        .conn
                        .query_row(
                            "SELECT COUNT(1) FROM requests WHERE run_id = ?1 AND native_message_id = ?2",
                            params![event.run_id, msg_id],
                            |row| row.get(0),
                        )
                        .map_err(|err| format!("查询 native_message_id 失败: {err}"))?;
                    if exists > 0 {
                        return Ok(());
                    }
                }

                let effective_usage: NormalizedUsage = match provenance.metric_mode {
                    MetricMode::Delta => usage.clone(),
                    MetricMode::CumulativeSnapshot => {
                        if let Some(key) = counter_stream {
                            self.differ
                                .observe_snapshot(key.as_ref().clone(), usage)
                                .delta
                        } else {
                            return Err(format!(
                                "累计快照事件 `{}` 缺少 counter_stream 键",
                                event.ingest_event_id
                            ));
                        }
                    }
                };

                self.conn
                    .execute(
                        "INSERT OR IGNORE INTO requests (
                            request_id, run_id, native_message_id, model_id, effective_effort,
                            scope, completeness, request_latency_ms,
                            input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                            output_tokens, reasoning_output_tokens
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                        params![
                            request_id,
                            event.run_id,
                            native_message_id,
                            model_id,
                            effort.effective().map(|(val, _)| val),
                            scope_str(provenance.scope),
                            completeness_str(provenance.completeness),
                            *request_latency_ms as i64,
                            effective_usage.input_tokens.map(|v| v as i64),
                            effective_usage.cache_read_input_tokens.map(|v| v as i64),
                            effective_usage.cache_write_input_tokens.map(|v| v as i64),
                            effective_usage.output_tokens.map(|v| v as i64),
                            effective_usage.reasoning_output_tokens.map(|v| v as i64),
                        ],
                    )
                    .map_err(|err| format!("写入 request_completed 失败: {err}"))?;
            }
            EventPayload::ToolCallCompleted {
                tool_call_id,
                parent_tool_call_id,
                tool_name,
                tool_category,
                status,
                attempt_count,
                started_at_ms,
                ended_at_ms,
                ..
            } => {
                self.conn
                    .execute(
                        "INSERT OR IGNORE INTO tool_calls (
                            tool_call_id, run_id, parent_tool_call_id, tool_name, tool_category,
                            status, attempt_count, started_at_ms, ended_at_ms
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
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
                        ],
                    )
                    .map_err(|err| format!("写入 tool_call_completed 失败: {err}"))?;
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

    /// 用已确认唯一的逐提交映射统一更新所有 `CommitLink`（含 `primary_author` 与 `contributing`）。
    pub fn apply_pr_sync(&self, record: &PrSyncRecord) -> Result<(), String> {
        for mapping in &record.commit_mappings {
            self.conn
                .execute(
                    "UPDATE commit_links
                     SET main_oid = ?2, pr_number = ?3, unresolved_reason = ?4
                     WHERE original_oid = ?1",
                    params![
                        mapping.original_oid,
                        mapping.main_oid,
                        record.pr_number as i64,
                        mapping.unresolved_reason,
                    ],
                )
                .map_err(|err| format!("回填 commit_links.main_oid 失败: {err}"))?;
        }
        Ok(())
    }

    /// 查询某条 `CommitLink` 的 `(main_oid, unresolved_reason)`。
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

    /// 从数据仓目录（`data/v1/repos/<repo>`）全量幂等重建本地 SQLite。
    pub fn load_repo_dir(&mut self, repo_data_dir: &Path) -> Result<usize, String> {
        let mut total = 0usize;
        let runs_dir = repo_data_dir.join("runs");
        if runs_dir.exists() {
            let mut jsonl_files = Vec::new();
            collect_files_with_ext(&runs_dir, "jsonl", &mut jsonl_files)?;
            jsonl_files.sort();
            for file in jsonl_files {
                let text = fs::read_to_string(&file)
                    .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
                let mut batch = Vec::new();
                for (idx, line) in text.lines().enumerate() {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let ev: EventEnvelope = serde_json::from_str(line).map_err(|err| {
                        format!("{} 第 {} 行 JSON 解析失败: {err}", file.display(), idx + 1)
                    })?;
                    batch.push(ev);
                }
                total += self.ingest_events(&batch)?;
            }
        }

        let prs_dir = repo_data_dir.join("prs");
        if prs_dir.exists() {
            let mut pr_files = Vec::new();
            collect_files_with_ext(&prs_dir, "json", &mut pr_files)?;
            pr_files.sort();
            for file in pr_files {
                let text = fs::read_to_string(&file)
                    .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
                let rec: PrSyncRecord = serde_json::from_str(&text)
                    .map_err(|err| format!("解析 {} 失败: {err}", file.display()))?;
                self.apply_pr_sync(&rec)?;
            }
        }
        Ok(total)
    }

    /// 按 Task 汇总质量/投入/耗时与覆盖率（严格执行父子作用域互斥与 null 语义保留）。
    pub fn task_summary(&self, task_id: &str) -> Result<TaskSummary, String> {
        #[derive(Debug)]
        struct RunRow {
            run_id: String,
            parent_run_id: Option<String>,
            status: Option<String>,
            completeness: Option<String>,
            summary_scope: Option<String>,
            summary_usage: NormalizedUsage,
        }

        let mut stmt = self
            .conn
            .prepare(
                "SELECT run_id, parent_run_id, status, completeness, summary_scope,
                        summary_input_tokens, summary_cache_read, summary_cache_write,
                        summary_output_tokens, summary_reasoning
                 FROM runs WHERE task_id = ?1",
            )
            .map_err(|err| format!("准备 runs 查询失败: {err}"))?;

        let runs: Vec<RunRow> = stmt
            .query_map(params![task_id], |row| {
                Ok(RunRow {
                    run_id: row.get(0)?,
                    parent_run_id: row.get(1)?,
                    status: row.get(2)?,
                    completeness: row.get(3)?,
                    summary_scope: row.get(4)?,
                    summary_usage: NormalizedUsage {
                        input_tokens: row.get::<_, Option<i64>>(5)?.map(|v| v as u64),
                        cache_read_input_tokens: row.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                        cache_write_input_tokens: row.get::<_, Option<i64>>(7)?.map(|v| v as u64),
                        output_tokens: row.get::<_, Option<i64>>(8)?.map(|v| v as u64),
                        reasoning_output_tokens: row.get::<_, Option<i64>>(9)?.map(|v| v as u64),
                    },
                })
            })
            .map_err(|err| format!("查询 runs 失败: {err}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("读取 runs 行失败: {err}"))?;

        let run_ids: HashSet<&str> = runs.iter().map(|r| r.run_id.as_str()).collect();
        let mut children_of: HashMap<&str, Vec<&str>> = HashMap::new();
        for r in &runs {
            if let Some(parent) = r.parent_run_id.as_deref()
                && run_ids.contains(parent)
            {
                children_of
                    .entry(parent)
                    .or_default()
                    .push(r.run_id.as_str());
            }
        }

        let mut per_run_self_requests: BTreeMap<&str, Vec<NormalizedUsage>> = BTreeMap::new();
        let mut per_run_tree_requests: BTreeMap<&str, Vec<NormalizedUsage>> = BTreeMap::new();

        for r in &runs {
            let mut rstmt = self
                .conn
                .prepare(
                    "SELECT scope, input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                            output_tokens, reasoning_output_tokens
                     FROM requests WHERE run_id = ?1",
                )
                .map_err(|err| format!("准备 requests 查询失败: {err}"))?;
            let rows = rstmt
                .query_map(params![r.run_id], |row| {
                    let scope: String = row.get(0)?;
                    let usage = NormalizedUsage {
                        input_tokens: row.get::<_, Option<i64>>(1)?.map(|v| v as u64),
                        cache_read_input_tokens: row.get::<_, Option<i64>>(2)?.map(|v| v as u64),
                        cache_write_input_tokens: row.get::<_, Option<i64>>(3)?.map(|v| v as u64),
                        output_tokens: row.get::<_, Option<i64>>(4)?.map(|v| v as u64),
                        reasoning_output_tokens: row.get::<_, Option<i64>>(5)?.map(|v| v as u64),
                    };
                    Ok((scope, usage))
                })
                .map_err(|err| format!("查询 requests 失败: {err}"))?;
            for item in rows {
                let (scope, usage) = item.map_err(|err| format!("读取 requests 失败: {err}"))?;
                if scope == "run_tree" {
                    per_run_tree_requests
                        .entry(r.run_id.as_str())
                        .or_default()
                        .push(usage);
                } else {
                    per_run_self_requests
                        .entry(r.run_id.as_str())
                        .or_default()
                        .push(usage);
                }
            }
        }

        // 父子作用域互斥：若子节点存在明细，则优先对所有节点按 run_self/request 求和并屏蔽父节点 run_tree；
        // 仅当父节点下无任何子节点明细时，才回退使用父节点的 run_tree 汇总。
        let mut usages_to_sum: Vec<NormalizedUsage> = Vec::new();
        let mut suppressed_children: HashSet<&str> = HashSet::new();

        for r in &runs {
            let id = r.run_id.as_str();
            if suppressed_children.contains(id) {
                continue;
            }
            let children = children_of.get(id).map(Vec::as_slice).unwrap_or(&[]);
            let any_child_has_detail = children.iter().any(|child_id| {
                per_run_self_requests
                    .get(child_id)
                    .is_some_and(|v| !v.is_empty())
            });

            if let Some(self_reqs) = per_run_self_requests.get(id)
                && !self_reqs.is_empty()
            {
                usages_to_sum.extend(self_reqs.iter().cloned());
                continue;
            }

            if !any_child_has_detail {
                if let Some(tree_reqs) = per_run_tree_requests.get(id)
                    && !tree_reqs.is_empty()
                {
                    usages_to_sum.extend(tree_reqs.iter().cloned());
                    suppressed_children.extend(children.iter().copied());
                    continue;
                }
                if r.summary_scope.as_deref() == Some("run_tree")
                    && (r.summary_usage.input_tokens.is_some()
                        || r.summary_usage.output_tokens.is_some())
                {
                    usages_to_sum.push(r.summary_usage.clone());
                    suppressed_children.extend(children.iter().copied());
                    continue;
                }
            }

            if r.summary_scope.as_deref() == Some("run_self")
                && (r.summary_usage.input_tokens.is_some()
                    || r.summary_usage.output_tokens.is_some())
            {
                usages_to_sum.push(r.summary_usage.clone());
            }
        }

        let sum_opt = |extract: fn(&NormalizedUsage) -> Option<u64>| -> Option<u64> {
            let mut acc: Option<u64> = None;
            for u in &usages_to_sum {
                if let Some(v) = extract(u) {
                    acc = Some(acc.unwrap_or(0) + v);
                }
            }
            acc
        };

        let input_tokens = sum_opt(|u| u.input_tokens);
        let cache_read_input_tokens = sum_opt(|u| u.cache_read_input_tokens);
        let cache_write_input_tokens = sum_opt(|u| u.cache_write_input_tokens);
        let output_tokens = sum_opt(|u| u.output_tokens);
        let reasoning_output_tokens = sum_opt(|u| u.reasoning_output_tokens);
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

        for r in &runs {
            if r.completeness.as_deref() == Some("complete") {
                complete_runs += 1;
            }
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
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                    ))
                })
                .map_err(|err| format!("查询 tool_calls 失败: {err}"))?;
            for item in trows {
                let (attempts, start, end) =
                    item.map_err(|err| format!("读取 tool_calls 失败: {err}"))?;
                tool_logical_calls += 1;
                tool_total_attempts += attempts;
                intervals.push((start, end));
            }
            let (cum, act) = tool_time_stats(&intervals);
            tool_cumulative_time_ms += cum;
            tool_active_time_ms += act;
        }

        Ok(TaskSummary {
            task_id: task_id.to_string(),
            total_runs: runs.len(),
            complete_runs,
            failed_or_cancelled_runs,
            no_commit_runs,
            input_tokens,
            cache_read_input_tokens,
            cache_write_input_tokens,
            output_tokens,
            reasoning_output_tokens,
            total_tokens,
            tool_logical_calls,
            tool_total_attempts,
            tool_cumulative_time_ms,
            tool_active_time_ms,
        })
    }
}

pub fn collect_files_with_ext(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) -> Result<(), String> {
    for entry in
        fs::read_dir(dir).map_err(|err| format!("读取目录 {} 失败: {err}", dir.display()))?
    {
        let entry = entry.map_err(|err| format!("读取目录项失败: {err}"))?;
        let path = entry.path();
        if path.is_dir() {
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
