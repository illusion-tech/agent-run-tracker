//! JSONL 事实源写入与本地派生 SQLite（`telemetry.db`）幂等归并查询。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, Transaction, params};
use serde::Serialize;

use crate::adapters::codex::{
    DESKTOP_COVERAGE_CONFIRMATION_SUFFIX, DESKTOP_COVERAGE_SUFFIX, DESKTOP_SOURCE,
    complete_summary_usage, desktop_request_identity,
};
use crate::dedup::{
    CounterStreamDiffer, adopt_producer, counter_stream_key, equivalent_events,
    has_missing_baseline_mark, mark_missing_initial_baseline, matches_existing, message_identity,
    native_identity, result_summary_group, same_native_event, set_counter_stream_key, stream_shape,
    tool_time_stats, usage_totals,
};
use crate::fs_atomic::{
    SingleWriterLock, append_bytes_atomic, check_original, replace_verified, write_bytes_atomic,
};
use crate::layout::{
    ReadLayout, Section, SourceError, check_record_destination, is_case_alias, is_pr_source,
    repo_key, repo_location, repo_sources, repos_dir, validate_year_month,
};
use crate::redaction::check_public_redaction;
use crate::run_id::validate_run_id;
use crate::schema::{
    Completeness, CounterStreamKey, EventEnvelope, EventPayload, MetricMode, MetricScope,
    NormalizedUsage, PrSyncRecord, RunStatus, SCHEMA_VERSION, TaskClosureRecord,
    has_declared_usage_gap,
};

/// 已通过脱敏与幂等冲突预检、待落盘的 Run 追加批次。
#[derive(Clone, Debug)]
pub struct PreparedRunAppend {
    pub path: PathBuf,
    pub to_write: Vec<EventEnvelope>,
    /// 跳过的重复事件总数，含按原生身份识别的重复。
    pub skipped_duplicates: usize,
    /// 其中 `ingest_event_id` 不同、但原生身份和内容相同的重复（如同一日志换路径重导）。
    pub skipped_native_duplicates: usize,
}

/// 批量幂等追加写入的统计结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppendBatchStats {
    pub path: PathBuf,
    pub written: usize,
    pub skipped_duplicates: usize,
    pub skipped_native_duplicates: usize,
}

/// 持有 Run 锁和锁内读到的原文。核验归属和追加事件都使用同一份记录。
pub struct ExistingRun {
    path: PathBuf,
    id: String,
    contents: String,
    _lock: SingleWriterLock,
}

/// 绑定原文和锁的追加批次，不能交给允许建档的提交入口。
pub struct ExistingAppend<'a> {
    run: &'a ExistingRun,
    batch: PreparedRunAppend,
}

impl ExistingRun {
    /// 只打开已有的普通文件。即使整个运行目录已移走，也不重建。
    pub fn open(root: &Path, repo: &str, month: &str, id: &str) -> Result<Self, String> {
        let path = resolve_run_file(root, repo, month, id)?;
        let unavailable = |err| {
            format!(
                "原始记录 {} 不可用，请核对数据仓分支后重试: {err}",
                path.display()
            )
        };
        let lock = SingleWriterLock::in_existing_dir(&lock_for_run(&path, id))
            .map_err(|err| format!("{err}，请核对数据仓分支与 Run 锁"))?;
        if !fs::symlink_metadata(&path).map_err(unavailable)?.is_file() {
            return Err(format!("原始记录 {} 不是普通文件", path.display()));
        }
        let contents = fs::read_to_string(&path).map_err(unavailable)?;
        Ok(Self {
            path,
            id: id.to_owned(),
            contents,
            _lock: lock,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn contents(&self) -> &str {
        &self.contents
    }

    /// 只清理指针时也需确认已核验的记录仍在原处。
    pub fn ensure_unchanged(&self) -> Result<(), String> {
        check_original(&self.path, self.contents.as_bytes())
    }

    /// 根据锁内读取的原文预检，提交时会再次核对。
    pub fn prepare(&self, events: &[EventEnvelope]) -> Result<ExistingAppend<'_>, String> {
        self.prepare_with_legacy(events, &[])
    }

    /// 同 [`Self::prepare`]，并用 `legacy` 识别旧版本按旧行位置写入的同一批事件。
    ///
    /// `legacy` 为空，或与 `events` 一一对应：同一份日志按旧版本的行位置（CRLF 计
    /// 2 个字节）解析的结果。某事件按新 ID 未找到对应记录，而其旧 ID 的记录与旧版
    /// 解析结果一致时，视为已写入。
    pub fn prepare_with_legacy(
        &self,
        events: &[EventEnvelope],
        legacy: &[EventEnvelope],
    ) -> Result<ExistingAppend<'_>, String> {
        let batch = prepare_events(self.path.clone(), &self.id, events, legacy, &self.contents)?;
        Ok(ExistingAppend { run: self, batch })
    }
}

impl ExistingAppend<'_> {
    /// 即使没有新事件，也不将原记录已移走的情况报告为成功。
    pub fn commit(self) -> Result<AppendBatchStats, String> {
        let original = self.run.contents.as_bytes();
        let mut tail = Vec::new();
        self.batch
            .serialize_into(&mut tail, original.last().copied())?;
        append_bytes_atomic(&self.run.path, original, &tail)?;
        Ok(self.batch.stats())
    }
}

/// 将单条已脱敏事件幂等追加写入 `data/v1/repos/<repo>/runs/<YYYY-MM>/<run_id>.jsonl`。
///
/// 若目标文件中已存在相同 `ingest_event_id` 且内容一致，则跳过重复写入；
/// 若同键但内容不一致，则直接报冲突错误（fail-closed）。
pub fn append_event_to_run_file(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    event: &EventEnvelope,
) -> Result<PathBuf, String> {
    let stats = append_events_to_run_file(
        data_repo_root,
        repo_name,
        year_month,
        &event.run_id,
        std::slice::from_ref(event),
    )?;
    Ok(stats.path)
}

/// 在不写入磁盘的前提下完成 Run ID、脱敏红线与 `ingest_event_id` 幂等/冲突预检。
///
/// 与 `commit_prepared_run_append` 配合使用时，调用方可先预检、再写前持久化
/// `producers.json`，最后落盘 JSONL，避免配置目录不可写导致“JSONL 已写但注册表失败、
/// 重试双计”的半提交状态。
pub fn prepare_events_for_run_file(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
    events: &[EventEnvelope],
) -> Result<PreparedRunAppend, String> {
    prepare_events_for_run_file_checked(
        data_repo_root,
        repo_name,
        year_month,
        run_id,
        events,
        |_| Ok(()),
    )
}

/// Validate source-specific replay constraints against the input used for
/// append preflight. Hold the Run's write lock through preflight and commit.
///
/// # Errors
/// Returns a read error, a caller-supplied validation error or a batch conflict.
pub fn prepare_events_for_run_file_checked(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
    events: &[EventEnvelope],
    check_existing: impl FnOnce(&str) -> Result<(), String>,
) -> Result<PreparedRunAppend, String> {
    prepare_events_for_run_file_with(
        data_repo_root,
        repo_name,
        year_month,
        run_id,
        |existing| {
            check_existing(existing)?;
            Ok(Cow::Borrowed(events))
        },
        &[],
    )
}

/// Prepare an append chosen from the destination's locked contents.
///
/// # Errors
/// Returns source read, selection and append-preflight errors.
pub fn prepare_events_for_run_file_with<'a>(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
    select_events: impl FnOnce(&str) -> Result<Cow<'a, [EventEnvelope]>, String>,
    legacy: &[EventEnvelope],
) -> Result<PreparedRunAppend, String> {
    let path = resolve_run_file(data_repo_root, repo_name, year_month, run_id)?;
    let existing = match fs::read_to_string(&path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(err) => return Err(format!("读取已有 JSONL {} 失败: {err}", path.display())),
    };
    let events = select_events(&existing)?;
    prepare_events(path, run_id, &events, legacy, &existing)
}

fn prepare_events(
    path: PathBuf,
    run_id: &str,
    events: &[EventEnvelope],
    legacy: &[EventEnvelope],
    existing: &str,
) -> Result<PreparedRunAppend, String> {
    if !legacy.is_empty() && legacy.len() != events.len() {
        return Err("内部错误: 旧行位置解析结果与事件数量不一致".to_string());
    }
    for event in events {
        if event.run_id != run_id {
            return Err(format!(
                "事件 run_id ({}) 与目标 run_id ({run_id}) 不一致",
                event.run_id
            ));
        }
        if let Err(violations) = check_public_redaction(event) {
            return Err(format!("脱敏校验未通过: {}", violations.join("; ")));
        }
    }

    let mut seen_events: HashMap<String, EventEnvelope> = HashMap::new();
    let mut seen_native: HashMap<String, EventEnvelope> = HashMap::new();
    let mut streams = ExistingStreams::default();
    let mut entity_owners: HashMap<String, String> = HashMap::new();
    let mut seen_messages: HashMap<String, EventEnvelope> = HashMap::new();
    let mut seen_results: HashMap<String, Vec<EventEnvelope>> = HashMap::new();
    for (idx, line) in existing.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let parsed: EventEnvelope = serde_json::from_str(line).map_err(|err| {
            format!(
                "解析已有 JSONL {} 第 {} 行失败: {err}",
                path.display(),
                idx + 1
            )
        })?;
        // 旧版本可能已写入原生身份重复的事件，这里只保留首条用于比较，由 validate 报告。
        if let Some(identity) = native_identity(&parsed) {
            seen_native
                .entry(identity)
                .or_insert_with(|| parsed.clone());
        }
        streams.record(&parsed);
        if let Some(identity) = message_identity(&parsed) {
            seen_messages
                .entry(identity)
                .or_insert_with(|| parsed.clone());
        }
        if let Some(group) = result_summary_group(&parsed) {
            seen_results.entry(group).or_default().push(parsed.clone());
        }
        if let Some(id) = entity_id(&parsed) {
            entity_owners
                .entry(id.to_string())
                .or_insert_with(|| parsed.ingest_event_id.clone());
        }
        seen_events.insert(parsed.ingest_event_id.clone(), parsed);
    }

    let events = continue_counter_streams(events, &seen_native, &streams);
    let skipped_results = repeated_result_summaries(&events, &seen_results)?;

    let mut to_write = Vec::new();
    let mut skipped_duplicates = 0usize;
    let mut skipped_native_duplicates = 0usize;
    for (index, event) in events.into_iter().enumerate() {
        if let Some(anchor) = desktop_coverage_confirmation(&event)
            && !seen_events.contains_key(&format!("{anchor}{DESKTOP_COVERAGE_SUFFIX}{run_id}"))
        {
            // A fresh Run built from the full file has no gap to retire.
            continue;
        }
        if skipped_results.contains(&event.ingest_event_id) {
            skipped_duplicates += 1;
            skipped_native_duplicates += 1;
            continue;
        }
        // 旧版本把 CRLF 计为 2 个字节：按旧位置找到一致的记录即视为已写入。
        if let Some(old) = legacy.get(index)
            && old.ingest_event_id != event.ingest_event_id
            && !seen_events.contains_key(&event.ingest_event_id)
            && seen_events
                .get(&old.ingest_event_id)
                .is_some_and(|existing| matches_existing(existing, old))
        {
            skipped_duplicates += 1;
            skipped_native_duplicates += 1;
            continue;
        }
        let identity = native_identity(&event);
        let counterpart = seen_events
            .get(&event.ingest_event_id)
            .map(|existing| (existing, true))
            .or_else(|| {
                identity
                    .as_ref()
                    .and_then(|id| seen_native.get(id))
                    .map(|existing| (existing, false))
            });
        if let Some((existing, same_ingest_id)) = counterpart {
            if !matches_existing(existing, &event) {
                return Err(if same_ingest_id {
                    format!(
                        "ingest_event_id 冲突: `{}` 已存在但内容不一致（请检查是否误复用了 --producer-id 或覆写了原日志文件）",
                        event.ingest_event_id
                    )
                } else {
                    format!(
                        "原生事件冲突: `{}` 与已有的 `{}` 是同一原生事件，但内容不一致（请核对是否导入了改动过的日志或未完成的日志）",
                        event.ingest_event_id, existing.ingest_event_id
                    )
                });
            }
            skipped_duplicates += 1;
            if !same_ingest_id || existing != &event {
                skipped_native_duplicates += 1;
            }
            continue;
        }
        // 只有消息 ID 的请求：另一 producer 已写入内容相同的同一消息，说明是复制的日志。
        if let Some(message) = message_identity(&event)
            && seen_messages.get(&message).is_some_and(|existing| {
                provenance_producer(existing) != provenance_producer(&event)
                    && same_native_event(existing, &event)
            })
        {
            skipped_duplicates += 1;
            skipped_native_duplicates += 1;
            continue;
        }
        // 不同事件不得共用请求或工具实体 ID，否则派生库会按主键丢弃其中一条。
        if let Some(id) = entity_id(&event) {
            if let Some(owner) = entity_owners.get(id) {
                return Err(format!(
                    "实体 ID 冲突: `{}` 与已有的 `{owner}` 是不同事件，却使用同一实体 ID `{id}`（请勿对截头日志沿用原 --producer-id）",
                    event.ingest_event_id
                ));
            }
            entity_owners.insert(id.to_string(), event.ingest_event_id.clone());
        }
        if let Some(identity) = identity {
            seen_native.insert(identity, event.clone());
        }
        seen_events.insert(event.ingest_event_id.clone(), event.clone());
        to_write.push(event);
    }

    Ok(PreparedRunAppend {
        path,
        to_write,
        skipped_duplicates,
        skipped_native_duplicates,
    })
}

fn desktop_coverage_confirmation(event: &EventEnvelope) -> Option<&str> {
    let EventPayload::RequestCompleted { provenance, .. } = &event.payload else {
        return None;
    };
    if provenance.source != DESKTOP_SOURCE || provenance.scope != MetricScope::RunSelf {
        return None;
    }
    event.ingest_event_id.strip_suffix(&format!(
        "{DESKTOP_COVERAGE_CONFIRMATION_SUFFIX}{}",
        event.run_id
    ))
}

/// 请求或工具事件的实体 ID（派生库中的主键）。
///
/// Codex Desktop 的元数据修订有意沿用同一请求 ID，由派生库按修订号合并，不参与
/// 实体 ID 冲突检查。
fn entity_id(event: &EventEnvelope) -> Option<&str> {
    if provenance_source(event) == Some(DESKTOP_SOURCE) {
        return None;
    }
    match &event.payload {
        EventPayload::RequestCompleted { request_id, .. } => Some(request_id),
        EventPayload::ToolCallCompleted { tool_call_id, .. } => Some(tool_call_id),
        _ => None,
    }
}

/// Run 中已有的累计计数流，以及各 producer 的事件挂在哪些计数流 producer 上。
#[derive(Default)]
struct ExistingStreams {
    keys: HashSet<CounterStreamKey>,
    shapes: HashSet<CounterStreamKey>,
    by_producer: HashMap<String, HashSet<String>>,
}

impl ExistingStreams {
    fn record(&mut self, event: &EventEnvelope) {
        let Some(key) = counter_stream_key(event) else {
            return;
        };
        self.keys.insert(key.clone());
        self.shapes.insert(stream_shape(key));
        if let Some(producer) = provenance_producer(event) {
            self.by_producer
                .entry(producer.to_string())
                .or_default()
                .insert(key.producer_instance_id.clone());
        }
    }
}

fn provenance_source(event: &EventEnvelope) -> Option<&str> {
    match &event.payload {
        EventPayload::RequestCompleted { provenance, .. }
        | EventPayload::ToolCallCompleted { provenance, .. } => Some(&provenance.source),
        _ => None,
    }
}

fn provenance_producer(event: &EventEnvelope) -> Option<&str> {
    match &event.payload {
        EventPayload::RequestCompleted { provenance, .. }
        | EventPayload::ToolCallCompleted { provenance, .. } => {
            Some(&provenance.producer_instance_id)
        }
        _ => None,
    }
}

/// 让换 producer 或截头后重导的累计快照承接 Run 中已有计数流的基线。
///
/// 本批次中有原生事件与已有事件一致时，说明两者来自同一日志。本批次全部事件改用
/// 第一个一致事件所记录的 producer（`ingest_event_id` 不变），这样只与本批次重叠的
/// 后续片段，也能经由本批次写入的事件找到同一日志的计数流。新计数流与某个关联
/// producer 的已有计数流只差 producer 时视为同一计数流，事件改挂到已有计数流上，
/// 派生库从已有高水位继续求差。
///
/// 找不到对应已有计数流的新计数流：
/// - 本批次带原生事件 ID，而 Run 中已有形状相同（只差 producer）、却无法证实同属
///   一份日志的计数流时，它可能是该计数流不相邻的片段，起点无法确认（没有原生 ID
///   的来源无从区分，仍按独立日志处理）；
/// - 本批次与已有记录重叠、却从已有记录之前开始时，起点同样无法确认；
///
/// 这两种情况将其首个新快照标记为 `missing_initial_baseline`，只建立基线。其余情况
/// （与已有记录连续衔接、同一文件继续增长，或与已有记录毫无关联的独立日志）说明它
/// 此前没有用量，从零起算。
fn continue_counter_streams(
    events: &[EventEnvelope],
    seen_native: &HashMap<String, EventEnvelope>,
    streams: &ExistingStreams,
) -> Vec<EventEnvelope> {
    let mut linked: BTreeSet<String> = BTreeSet::new();
    let mut root: Option<String> = None;
    let mut first_native_matched: Option<bool> = None;
    for event in events {
        let Some(identity) = native_identity(event) else {
            continue;
        };
        let existing = seen_native
            .get(&identity)
            .filter(|existing| matches_existing(existing, event));
        first_native_matched.get_or_insert(existing.is_some());
        let Some(existing) = existing else {
            continue;
        };
        if let Some(producer) = provenance_producer(existing) {
            root.get_or_insert_with(|| producer.to_string());
            linked.insert(producer.to_string());
            if let Some(stream_producers) = streams.by_producer.get(producer) {
                linked.extend(stream_producers.iter().cloned());
            }
        }
        if let Some(key) = counter_stream_key(existing) {
            linked.insert(key.producer_instance_id.clone());
        }
    }
    let starts_inside = first_native_matched != Some(false);
    let has_native = first_native_matched.is_some();

    let mut decisions: HashMap<CounterStreamKey, StreamDecision> = HashMap::new();
    let mut baseline_marked: HashSet<CounterStreamKey> = HashSet::new();
    events
        .iter()
        .map(|event| {
            let mut event = event.clone();
            if let Some(root) = &root {
                adopt_producer(&mut event, root);
            }
            let Some(key) = counter_stream_key(&event).cloned() else {
                return event;
            };
            let decision = decisions
                .entry(key.clone())
                .or_insert_with(|| decide_stream(&key, &linked, streams, starts_inside, has_native))
                .clone();
            match decision {
                StreamDecision::Keep => {}
                StreamDecision::Continue(target) => set_counter_stream_key(&mut event, target),
                StreamDecision::Unknown => {
                    let already_known = native_identity(&event)
                        .and_then(|id| seen_native.get(&id))
                        .is_some();
                    if !already_known && baseline_marked.insert(key) {
                        mark_missing_initial_baseline(&mut event);
                    }
                }
            }
            event
        })
        .collect()
}

#[derive(Clone)]
enum StreamDecision {
    Keep,
    Continue(CounterStreamKey),
    Unknown,
}

fn decide_stream(
    key: &CounterStreamKey,
    linked: &BTreeSet<String>,
    streams: &ExistingStreams,
    starts_inside: bool,
    has_native: bool,
) -> StreamDecision {
    if streams.keys.contains(key) {
        return StreamDecision::Keep;
    }
    let mut targets: Vec<CounterStreamKey> = linked
        .iter()
        .filter(|producer| **producer != key.producer_instance_id)
        .map(|producer| CounterStreamKey {
            producer_instance_id: producer.clone(),
            ..key.clone()
        })
        .filter(|candidate| streams.keys.contains(candidate))
        .collect();
    match targets.len() {
        1 => StreamDecision::Continue(targets.remove(0)),
        0 if has_native && streams.shapes.contains(&stream_shape(key)) => StreamDecision::Unknown,
        0 if starts_inside || linked.is_empty() => StreamDecision::Keep,
        _ => StreamDecision::Unknown,
    }
}

/// 核对 `stream-json` `result` 汇总：同一结果可能先以总用量、后以分模型明细导入。
///
/// 本批次某结果的模型组成与已有记录不同时，按结果整体比较用量合计：一致则整组
/// 视为已写入，返回其 `ingest_event_id`；不一致则报原生事件冲突。模型组成相同时
/// 仍逐条按原生身份比较。
fn repeated_result_summaries(
    events: &[EventEnvelope],
    seen_results: &HashMap<String, Vec<EventEnvelope>>,
) -> Result<HashSet<String>, String> {
    let mut incoming: BTreeMap<String, Vec<&EventEnvelope>> = BTreeMap::new();
    for event in events {
        if let Some(group) = result_summary_group(event) {
            incoming.entry(group).or_default().push(event);
        }
    }
    let mut skipped = HashSet::new();
    for (group, batch) in incoming {
        let Some(existing) = seen_results.get(&group) else {
            continue;
        };
        let models = |items: &mut dyn Iterator<Item = &EventEnvelope>| -> BTreeSet<String> {
            items
                .filter_map(|event| match &event.payload {
                    EventPayload::RequestCompleted { model_id, .. } => Some(model_id.clone()),
                    _ => None,
                })
                .collect()
        };
        if models(&mut existing.iter()) == models(&mut batch.iter().copied()) {
            continue;
        }
        if usage_totals(existing.iter()) != usage_totals(batch.iter().copied()) {
            return Err(format!(
                "原生事件冲突: `{}` 所属的 result 汇总与已有记录的模型组成不同，用量合计也不一致（请核对是否导入了改动过的日志）",
                batch[0].ingest_event_id
            ));
        }
        skipped.extend(batch.iter().map(|event| event.ingest_event_id.clone()));
    }
    Ok(skipped)
}

/// 构造标准布局的 Run 路径，不访问磁盘。读写已有目录请使用 [`resolve_run_file`]。
pub fn run_file_path(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
) -> PathBuf {
    repos_dir(data_repo_root)
        .join(repo_name)
        .join(Section::Runs.name())
        .join(year_month)
        .join(format!("{run_id}.jsonl"))
}

/// 校验输入并按分类目录的实际拼写定位 Run。取锁和写入共用此路径。
pub fn resolve_run_file(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
) -> Result<PathBuf, String> {
    validate_run_id(run_id)?;
    validate_year_month(year_month)?;
    let repos = repos_dir(data_repo_root);
    let repo = repos.join(repo_key(&repos, repo_name)?);
    let file = Section::Runs
        .dir(data_repo_root, &repo)?
        .join(year_month)
        .join(format!("{run_id}.jsonl"));
    check_record_destination(data_repo_root, &file)?;
    Ok(file)
}

fn lock_for_run(path: &Path, run_id: &str) -> PathBuf {
    path.with_file_name(format!(".{run_id}.jsonl.lock"))
}

/// 构造标准布局的锁路径，不访问磁盘。实际加锁请使用 [`acquire_run_write_lock`]。
pub fn run_write_lock_path(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
) -> PathBuf {
    lock_for_run(
        &run_file_path(data_repo_root, repo_name, year_month, run_id),
        run_id,
    )
}

/// 获取单个 Run JSONL 文件的单写者锁；同一 Run 并发写入立即拒绝。
pub fn acquire_run_write_lock(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
) -> Result<SingleWriterLock, String> {
    let path = resolve_run_file(data_repo_root, repo_name, year_month, run_id)?;
    SingleWriterLock::acquire(&lock_for_run(&path, run_id))
}

/// Visit other Run records under the same repository key, including archives.
///
/// # Errors
/// Returns any layout, read or validation error. Hold the writer lock for the
/// operation that relies on these records until the new batch is committed.
pub fn check_other_run_records(
    data_root: &Path,
    repo: &str,
    target: &Path,
    mut check: impl FnMut(&str) -> Result<(), String>,
) -> Result<(), String> {
    let repos = repos_dir(data_root);
    let repo = repos.join(repo_key(&repos, repo)?);
    let mut layout = ReadLayout::new(&repos);
    let sources = repo_sources(&mut layout, Some(&repo)).map_err(SourceError::into_message)?;
    for file in sources.runs.into_iter().filter(|file| file != target) {
        let contents = fs::read_to_string(&file)
            .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
        check(&contents)?;
    }
    Ok(())
}

/// 将 `prepare_events_for_run_file` 校验通过的事件通过同目录临时文件原子替换落盘。
pub fn commit_prepared_run_append(
    prepared: &PreparedRunAppend,
) -> Result<AppendBatchStats, String> {
    if !prepared.to_write.is_empty() {
        let mut buf = if prepared.path.exists() {
            fs::read(&prepared.path)
                .map_err(|err| format!("读取已有 JSONL {} 失败: {err}", prepared.path.display()))?
        } else {
            Vec::new()
        };
        let previous = buf.last().copied();
        prepared.serialize_into(&mut buf, previous)?;
        write_bytes_atomic(&prepared.path, &buf)?;
    }
    Ok(prepared.stats())
}

impl PreparedRunAppend {
    fn serialize_into(&self, buf: &mut Vec<u8>, previous: Option<u8>) -> Result<(), String> {
        if !self.to_write.is_empty() && previous.is_some_and(|c| c != b'\n') {
            buf.push(b'\n');
        }
        for event in &self.to_write {
            serde_json::to_writer(&mut *buf, event)
                .map_err(|err| format!("序列化事件失败: {err}"))?;
            buf.push(b'\n');
        }
        Ok(())
    }

    fn stats(&self) -> AppendBatchStats {
        AppendBatchStats {
            path: self.path.clone(),
            written: self.to_write.len(),
            skipped_duplicates: self.skipped_duplicates,
            skipped_native_duplicates: self.skipped_native_duplicates,
        }
    }
}

/// 将一批已脱敏事件按 `ingest_event_id` 幂等追加写入 `data/v1/repos/<repo>/runs/<YYYY-MM>/<run_id>.jsonl`（带单写者锁与原子替换）。
pub fn append_events_to_run_file(
    data_repo_root: &Path,
    repo_name: &str,
    year_month: &str,
    run_id: &str,
    events: &[EventEnvelope],
) -> Result<AppendBatchStats, String> {
    let _lock = acquire_run_write_lock(data_repo_root, repo_name, year_month, run_id)?;
    let prepared =
        prepare_events_for_run_file(data_repo_root, repo_name, year_month, run_id, events)?;
    commit_prepared_run_append(&prepared)
}

fn pr_file_path(prs: &Path, number: u64) -> PathBuf {
    prs.join(thousand_bucket(number))
        .join(format!("pr-{number}.json"))
}

fn record_dir(root: &Path, key: &str, recorded: &str) -> Result<PathBuf, String> {
    let repos = repos_dir(root);
    let dir = repos.join(repo_key(&repos, key)?);
    fs::create_dir_all(&dir)
        .map_err(|err| format!("创建仓库目录 {} 失败: {err}", dir.display()))?;
    // 并发创建目录时，以实际落盘的拼写为准。
    if recorded != repo_key(&repos, key)? {
        return Err(format!("记录的 repo 与仓库目录 {} 不一致", dir.display()));
    }
    Ok(dir)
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

/// 回填沿用读取时的仓库键与编号校验，并保留核验过的原文供原子替换前复核。
fn previous_pr(root: &Path, path: &Path) -> Result<Option<String>, String> {
    match fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("无法核对 {}，{err}", path.display())),
        Ok(meta) if !meta.is_file() => return Err(format!("{} 不是普通 PR 文件", path.display())),
        Ok(_) => {}
    }
    let content = fs::read_to_string(path)
        .map_err(|err| format!("无法读取原 PR 记录 {}，{err}", path.display()))?;
    let repos = repos_dir(root);
    parse_pr_source(&mut ReadLayout::new(&repos), path, &content)
        .map_err(|err| format!("无法确认原记录的 repo 和 pr_number，拒绝替换。{err}"))?;
    Ok(Some(content))
}

/// 将 PR 逐提交映射记录写入 `data/v1/repos/<repo>/prs/<thousand-bucket>/pr-<n>.json`。
pub fn write_pr_sync_file(
    data_repo_root: &Path,
    repo_name: &str,
    record: &PrSyncRecord,
) -> Result<PathBuf, String> {
    let dir = record_dir(data_repo_root, repo_name, &record.repo)?;
    let prs = Section::Prs.dir(data_repo_root, &dir)?;
    let path = pr_file_path(&prs, record.pr_number);
    check_record_destination(data_repo_root, &path)?;
    let original = previous_pr(data_repo_root, &path)?;
    let text =
        serde_json::to_string_pretty(record).map_err(|err| format!("序列化 PR 记录失败: {err}"))?;
    replace_verified(
        &path,
        format!("{text}\n").as_bytes(),
        original.as_deref().map(str::as_bytes),
    )?;
    Ok(path)
}

/// 将无 PR 工作项闭环记录写入 `data/v1/repos/<repo>/tasks/<thousand-bucket>/task-<n>.json`。
pub fn write_task_closure_file(
    data_repo_root: &Path,
    repo_name: &str,
    issue_number: u64,
    record: &TaskClosureRecord,
) -> Result<PathBuf, String> {
    let bucket = thousand_bucket(issue_number);
    let repo = record_dir(data_repo_root, repo_name, &record.repo)?;
    let dir = Section::Tasks.dir(data_repo_root, &repo)?.join(bucket);
    let path = dir.join(format!("task-{issue_number}.json"));
    check_record_destination(data_repo_root, &path)?;
    fs::create_dir_all(&dir).map_err(|err| format!("创建 tasks 目录失败: {err}"))?;
    let text = serde_json::to_string_pretty(record)
        .map_err(|err| format!("序列化 Task 记录失败: {err}"))?;
    fs::write(&path, format!("{text}\n")).map_err(|err| format!("写入 Task 记录失败: {err}"))?;
    Ok(path)
}

fn thousand_bucket(number: u64) -> String {
    let low = (number / 1000) * 1000;
    let high = u128::from(low) + 999;
    format!("{low:04}-{high:04}")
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
    /// SDK/价目表估算成本汇总（仅纳入未抑制的 Run，绝不含私人实付账单）。
    pub estimated_cost_usd: Option<f64>,
    /// 运行级 API 耗时汇总（如 Claude Code `result.duration_api_ms`），与单次请求延迟严格分离。
    pub run_api_duration_ms: Option<u64>,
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
    /// 同一 Run 内以不同 `ingest_event_id` 重复写入、内容一致的原生事件（汇总时只计一次）。
    pub duplicate_native_events: Vec<NativeEventIssue>,
    /// 同一 Run 内原生身份相同、内容不一致的事件（汇总时全部不计）。
    pub native_event_conflicts: Vec<NativeEventIssue>,
    /// 同一 Run 内不同事件共用请求或工具实体 ID、未计入汇总的事件。
    pub entity_id_collisions: Vec<NativeEventIssue>,
}

/// 某个 Run 中按原生身份识别出的问题事件数。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NativeEventIssue {
    pub run_id: String,
    pub task_id: Option<String>,
    /// 重复时为未计入的副本数；冲突时为未计入的全部事件数。
    pub events: u64,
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

/// Run 内按“同一日志”关联的 producer 并查集。
#[derive(Default)]
struct ProducerGroups {
    parent: HashMap<(String, String), String>,
}

impl ProducerGroups {
    fn find(&mut self, run: &str, producer: &str) -> String {
        let mut current = producer.to_string();
        while let Some(next) = self.parent.get(&(run.to_string(), current.clone())) {
            if *next == current {
                break;
            }
            current = next.clone();
        }
        current
    }

    fn union(&mut self, run: &str, a: &str, b: &str) {
        let a = self.find(run, a);
        let b = self.find(run, b);
        if a != b {
            let (root, child) = if a < b { (a, b) } else { (b, a) };
            self.parent.insert((run.to_string(), child), root);
        }
    }
}

/// 已登记的计数流初始基线（见 [`TelemetryDb::seed_counter_baseline`]）。
fn seeded_baseline(
    conn: &Connection,
    key: &CounterStreamKey,
) -> Result<Option<NormalizedUsage>, String> {
    let key_json =
        serde_json::to_string(key).map_err(|err| format!("序列化计数流键失败: {err}"))?;
    conn.query_row(
        "SELECT input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                    output_tokens, reasoning_output_tokens
             FROM counter_stream_baselines WHERE stream_key_json = ?1",
        params![key_json],
        |row| {
            Ok(NormalizedUsage {
                input_tokens: row.get::<_, Option<i64>>(0)?.map(|v| v as u64),
                cache_read_input_tokens: row.get::<_, Option<i64>>(1)?.map(|v| v as u64),
                cache_write_input_tokens: row.get::<_, Option<i64>>(2)?.map(|v| v as u64),
                output_tokens: row.get::<_, Option<i64>>(3)?.map(|v| v as u64),
                reasoning_output_tokens: row.get::<_, Option<i64>>(4)?.map(|v| v as u64),
            })
        },
    )
    .map(Some)
    .or_else(|err| match err {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        err => Err(format!("查询计数流基线失败: {err}")),
    })
}

/// 核对旧数据中同一 `stream-json` `result` 的多个版本（总用量与分模型明细）。
///
/// 按 producer 区分版本。模型组成不同而用量合计一致时，只计一个版本：优先取分模型
/// 明细，其次取 producer 最小者，其余记为 `duplicate`；合计不一致时全部记为
/// `conflict`。结果与行序无关。
pub(crate) fn result_summary_issues(events: &[EventEnvelope]) -> HashMap<&str, &'static str> {
    type Versions<'a> = BTreeMap<&'a str, Vec<&'a EventEnvelope>>;
    let mut groups: BTreeMap<(&str, String), Versions<'_>> = BTreeMap::new();
    for event in events {
        if let (Some(group), Some(producer)) =
            (result_summary_group(event), provenance_producer(event))
        {
            groups
                .entry((event.run_id.as_str(), group))
                .or_default()
                .entry(producer)
                .or_default()
                .push(event);
        }
    }
    let mut issues = HashMap::new();
    for versions in groups.into_values() {
        let models = |items: &[&EventEnvelope]| -> BTreeSet<String> {
            items
                .iter()
                .filter_map(|event| match &event.payload {
                    EventPayload::RequestCompleted { model_id, .. } => Some(model_id.clone()),
                    _ => None,
                })
                .collect()
        };
        let shapes: BTreeSet<BTreeSet<String>> =
            versions.values().map(|items| models(items)).collect();
        if shapes.len() < 2 {
            continue;
        }
        let totals: BTreeSet<[u64; 5]> = versions
            .values()
            .map(|items| usage_totals(items.iter().copied()))
            .collect();
        let keep = if totals.len() == 1 {
            let unknown_only: BTreeSet<String> = ["unknown".to_string()].into();
            versions
                .iter()
                .find(|(_, items)| models(items) != unknown_only)
                .or_else(|| versions.iter().next())
                .map(|(producer, _)| *producer)
        } else {
            None
        };
        for (producer, items) in &versions {
            if Some(*producer) == keep {
                continue;
            }
            let kind = if keep.is_some() {
                "duplicate"
            } else {
                "conflict"
            };
            for event in items {
                issues.insert(event.ingest_event_id.as_str(), kind);
            }
        }
    }
    issues
}

/// 返回本批次中原生身份相同、但内容不一致的 `(run_id, 原生身份)`。
fn conflicting_native_events(events: &[EventEnvelope]) -> HashSet<(&str, String)> {
    let mut first: HashMap<(&str, String), &EventEnvelope> = HashMap::new();
    let mut conflicted = HashSet::new();
    for event in events {
        let Some(identity) = native_identity(event) else {
            continue;
        };
        let key = (event.run_id.as_str(), identity);
        match first.get(&key) {
            Some(previous) if !equivalent_events(previous, event) => {
                conflicted.insert(key);
            }
            Some(_) => {}
            None => {
                first.insert(key, event);
            }
        }
    }
    conflicted
}

/// 本地派生的 SQLite 索引库（不入 Git，随时可由 JSONL 重建；同时持久化累计计数流基线）。
pub struct TelemetryDb {
    conn: Connection,
}

#[derive(Clone)]
struct UsageObservation {
    observed: NormalizedUsage,
    complete: NormalizedUsage,
}

impl From<NormalizedUsage> for UsageObservation {
    fn from(usage: NormalizedUsage) -> Self {
        Self {
            complete: usage.clone(),
            observed: usage,
        }
    }
}

impl TelemetryDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| format!("创建数据库目录失败: {err}"))?;
        }
        let conn = Connection::open(path).map_err(|err| format!("打开 SQLite 失败: {err}"))?;
        let db = Self { conn };
        db.init_schema()?;
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|err| format!("创建内存库失败: {err}"))?;
        let db = Self { conn };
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
                CREATE TABLE IF NOT EXISTS native_events (
                    run_id TEXT NOT NULL,
                    native_identity TEXT NOT NULL,
                    event_json TEXT NOT NULL,
                    PRIMARY KEY (run_id, native_identity)
                );
                CREATE TABLE IF NOT EXISTS native_event_issues (
                    ingest_event_id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    kind TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS producer_links (
                    run_id TEXT NOT NULL,
                    producer TEXT NOT NULL,
                    parent TEXT NOT NULL,
                    PRIMARY KEY (run_id, producer)
                );
                CREATE TABLE IF NOT EXISTS counter_stream_baselines (
                    stream_key_json TEXT PRIMARY KEY,
                    input_tokens INTEGER,
                    cache_read_input_tokens INTEGER,
                    cache_write_input_tokens INTEGER,
                    output_tokens INTEGER,
                    reasoning_output_tokens INTEGER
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
                    source TEXT NOT NULL DEFAULT '',
                    model_id TEXT NOT NULL,
                    effective_effort TEXT,
                    scope TEXT NOT NULL,
                    metric_mode TEXT NOT NULL,
                    completeness TEXT NOT NULL,
                    gap_reason TEXT,
                    missing_initial_baseline INTEGER NOT NULL DEFAULT 0,
                    request_latency_ms INTEGER,
                    run_api_duration_ms INTEGER,
                    cost_usd REAL,
                    input_tokens INTEGER,
                    cache_read_input_tokens INTEGER,
                    cache_write_input_tokens INTEGER,
                    output_tokens INTEGER,
                    reasoning_output_tokens INTEGER,
                    metadata_revision INTEGER NOT NULL DEFAULT 0,
                    producer_instance_id TEXT NOT NULL DEFAULT '',
                    counter_stream_json TEXT,
                    snapshot_json TEXT,
                    baseline_mark INTEGER NOT NULL DEFAULT 0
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
                    gap_reason TEXT
                );
                CREATE TABLE IF NOT EXISTS desktop_usage (
                    run_id TEXT NOT NULL,
                    producer TEXT NOT NULL,
                    revision INTEGER NOT NULL,
                    has_summary INTEGER NOT NULL,
                    completeness TEXT NOT NULL,
                    gap_reason TEXT,
                    input_tokens INTEGER,
                    cache_read_input_tokens INTEGER,
                    cache_write_input_tokens INTEGER,
                    output_tokens INTEGER,
                    reasoning_output_tokens INTEGER,
                    PRIMARY KEY (run_id, producer)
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
                CREATE TEMP VIEW projected_requests AS
                    SELECT r.request_id, r.run_id, r.native_message_id, r.source, r.model_id,
                           r.effective_effort, r.scope, r.metric_mode, r.completeness,
                           r.gap_reason, r.missing_initial_baseline, r.request_latency_ms,
                           r.run_api_duration_ms, r.cost_usd, r.input_tokens, r.cache_read_input_tokens,
                           r.cache_write_input_tokens, r.output_tokens, r.reasoning_output_tokens
                    FROM requests r
                    WHERE NOT (r.source = 'codex_desktop_jsonl' AND r.scope = 'run_self' AND EXISTS (
                        SELECT 1 FROM desktop_usage d WHERE d.run_id = r.run_id
                          AND instr(r.request_id, d.run_id || ':codex_desktop_jsonl:' || d.producer || ':ord:') = 1
                    ))
                    UNION ALL
                    SELECT run_id || ':desktop_usage:' || producer, run_id, NULL,
                           'codex_desktop_jsonl', 'unknown', NULL, 'run_self', 'delta',
                           completeness, gap_reason, COALESCE(instr(gap_reason, 'missing_initial_baseline') > 0, 0),
                           NULL, NULL, NULL, input_tokens, cache_read_input_tokens,
                           cache_write_input_tokens, output_tokens, reasoning_output_tokens
                    FROM desktop_usage WHERE has_summary;
                CREATE TEMP VIEW run_coverage AS
                    WITH gaps AS (
                        SELECT run_id, COALESCE(gap_reason, 'request_' || completeness) AS reason
                        FROM projected_requests WHERE completeness != 'complete'
                          -- 只因缺少初始基线而不完整的快照，重算后所在计数流已有更低的快照时，
                          -- 基线已知，不算缺口。
                          AND NOT (metric_mode = 'cumulative_snapshot'
                                   AND missing_initial_baseline = 0
                                   AND gap_reason = 'missing_initial_baseline')
                        UNION
                        SELECT run_id, COALESCE(gap_reason, 'tool_' || completeness)
                        FROM tool_calls WHERE completeness != 'complete' AND parent_tool_call_id IS NULL
                        UNION
                        SELECT run_id, 'excluded_conflicting_events=' || COUNT(1)
                        FROM native_event_issues WHERE kind IN ('conflict', 'id_collision')
                        GROUP BY run_id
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
            )
            .map_err(|err| format!("初始化 SQLite schema 失败: {err}"))?;
        let has_metadata_revision = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('requests') WHERE name = 'metadata_revision')",
            [],
            |row| row.get::<_, bool>(0),
        ).map_err(|err| format!("检查 SQLite 响应归属版本失败: {err}"))?;
        if !has_metadata_revision {
            self.conn
                .execute(
                    "ALTER TABLE requests ADD COLUMN metadata_revision INTEGER NOT NULL DEFAULT 0",
                    [],
                )
                .map_err(|err| format!("更新 SQLite 响应归属版本失败: {err}"))?;
        }
        Ok(())
    }

    fn persist_baseline(
        &self,
        key: &CounterStreamKey,
        snapshot: &NormalizedUsage,
    ) -> Result<(), String> {
        let key_json =
            serde_json::to_string(key).map_err(|err| format!("序列化计数流键失败: {err}"))?;
        self.conn
            .execute(
                "INSERT INTO counter_stream_baselines (
                    stream_key_json, input_tokens, cache_read_input_tokens,
                    cache_write_input_tokens, output_tokens, reasoning_output_tokens
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                ON CONFLICT(stream_key_json) DO UPDATE SET
                    input_tokens = excluded.input_tokens,
                    cache_read_input_tokens = excluded.cache_read_input_tokens,
                    cache_write_input_tokens = excluded.cache_write_input_tokens,
                    output_tokens = excluded.output_tokens,
                    reasoning_output_tokens = excluded.reasoning_output_tokens",
                params![
                    key_json,
                    snapshot.input_tokens.map(|v| v as i64),
                    snapshot.cache_read_input_tokens.map(|v| v as i64),
                    snapshot.cache_write_input_tokens.map(|v| v as i64),
                    snapshot.output_tokens.map(|v| v as i64),
                    snapshot.reasoning_output_tokens.map(|v| v as i64),
                ],
            )
            .map_err(|err| format!("持久化计数流基线失败: {err}"))?;
        Ok(())
    }

    /// 预先登记某累计计数流的已知初始基线并持久化到 SQLite（不产出净增量）。
    ///
    /// 须在导入该计数流的快照之前登记。
    pub fn seed_counter_baseline(
        &mut self,
        key: CounterStreamKey,
        snapshot: NormalizedUsage,
    ) -> Result<(), String> {
        self.persist_baseline(&key, &snapshot)
    }

    /// 幂等导入一批事件：重复 `ingest_event_id` 静默跳过。
    ///
    /// 累计快照先按原值登记，导入后按 Run 重算：经共同原生事件关联的 producer 共用
    /// 计数流（关联持久保存在派生库中），每条计数流的快照按累计值排序后求差。结果与
    /// 记录行序、分几批导入都无关。
    pub fn ingest_events(&mut self, events: &[EventEnvelope]) -> Result<usize, String> {
        let conflicted = conflicting_native_events(events);
        let result_issues = result_summary_issues(events);
        let mut groups = self.load_producer_groups(events)?;
        self.link_producers(events, &mut groups)?;
        self.save_producer_groups(&groups)?;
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
            if let Some(kind) = result_issues.get(event.ingest_event_id.as_str()) {
                self.record_native_issue(event, kind)?;
                continue;
            }
            // 旧版本可能把同一原生事件以不同 ingest_event_id 写入同一 Run：
            // 内容一致的副本只计一次；内容不一致时全部不计，由 doctor 和任务报告指出。
            if let Some(identity) = native_identity(event) {
                let issue = if conflicted.contains(&(event.run_id.as_str(), identity.clone())) {
                    Some("conflict")
                } else {
                    self.first_native_event(event, &identity)?
                };
                if let Some(kind) = issue {
                    self.record_native_issue(event, kind)?;
                    continue;
                }
            }
            inserted += 1;
            self.apply_event(event)?;
        }
        let runs: BTreeSet<&str> = events.iter().map(|event| event.run_id.as_str()).collect();
        for run in runs {
            self.recompute_counter_streams(run, &mut groups)?;
        }
        Ok(inserted)
    }

    fn load_producer_groups(&self, events: &[EventEnvelope]) -> Result<ProducerGroups, String> {
        let runs: BTreeSet<&str> = events.iter().map(|event| event.run_id.as_str()).collect();
        let mut groups = ProducerGroups::default();
        let mut stmt = self
            .conn
            .prepare("SELECT producer, parent FROM producer_links WHERE run_id = ?1")
            .map_err(|err| format!("准备 producer 关联查询失败: {err}"))?;
        for run in runs {
            let rows = stmt
                .query_map(params![run], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(|err| format!("查询 producer 关联失败: {err}"))?;
            for row in rows {
                let (producer, parent) =
                    row.map_err(|err| format!("读取 producer 关联失败: {err}"))?;
                groups.parent.insert((run.to_string(), producer), parent);
            }
        }
        Ok(groups)
    }

    fn save_producer_groups(&self, groups: &ProducerGroups) -> Result<(), String> {
        for ((run, producer), parent) in &groups.parent {
            self.conn
                .execute(
                    "INSERT OR REPLACE INTO producer_links (run_id, producer, parent)
                     VALUES (?1, ?2, ?3)",
                    params![run, producer, parent],
                )
                .map_err(|err| format!("保存 producer 关联失败: {err}"))?;
        }
        Ok(())
    }

    /// 关联旧版本按不同 producer 写入、实为同一日志的事件。
    ///
    /// 原生事件内容一致的两条记录说明各自的 producer 来自同一日志；同一 producer 的
    /// 事件与其计数流的 producer 也属于同一日志。
    fn link_producers(
        &self,
        events: &[EventEnvelope],
        groups: &mut ProducerGroups,
    ) -> Result<(), String> {
        let mut first: HashMap<(String, String), &EventEnvelope> = HashMap::new();
        for event in events {
            let run = event.run_id.as_str();
            if let (Some(key), Some(producer)) =
                (counter_stream_key(event), provenance_producer(event))
            {
                groups.union(run, producer, &key.producer_instance_id);
            }
            let Some(identity) = native_identity(event) else {
                continue;
            };
            let previous = match first.get(&(run.to_string(), identity.clone())) {
                Some(previous) => Some((*previous).clone()),
                None => {
                    first.insert((run.to_string(), identity.clone()), event);
                    self.registered_native_event(run, &identity)?
                }
            };
            let Some(previous) = previous.filter(|previous| equivalent_events(previous, event))
            else {
                continue;
            };
            if let (Some(a), Some(b)) = (provenance_producer(&previous), provenance_producer(event))
            {
                groups.union(run, a, b);
            }
        }
        Ok(())
    }

    /// 按关联后的计数流重算 Run 内全部累计快照的净增量。
    ///
    /// 每条计数流的快照按累计值升序求差：最低的快照未标记 `missing_initial_baseline`
    /// 时从零起算，否则只建立基线、完整总量未知。重复或较低的快照净增量为 0。
    fn recompute_counter_streams(
        &mut self,
        run_id: &str,
        groups: &mut ProducerGroups,
    ) -> Result<(), String> {
        type Row = (String, CounterStreamKey, NormalizedUsage, bool);
        let rows: Vec<Row> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT request_id, counter_stream_json, snapshot_json, baseline_mark
                     FROM requests WHERE run_id = ?1 AND counter_stream_json IS NOT NULL",
                )
                .map_err(|err| format!("准备累计快照查询失败: {err}"))?;
            let mapped = stmt
                .query_map(params![run_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)? != 0,
                    ))
                })
                .map_err(|err| format!("查询累计快照失败: {err}"))?;
            let mut rows = Vec::new();
            for item in mapped {
                let (request_id, key_json, snapshot_json, mark) =
                    item.map_err(|err| format!("读取累计快照失败: {err}"))?;
                let key: CounterStreamKey = serde_json::from_str(&key_json)
                    .map_err(|err| format!("反序列化计数流键失败: {err}"))?;
                let snapshot: NormalizedUsage = serde_json::from_str(&snapshot_json)
                    .map_err(|err| format!("反序列化累计快照失败: {err}"))?;
                rows.push((request_id, key, snapshot, mark));
            }
            rows
        };
        if rows.is_empty() {
            return Ok(());
        }
        let mut streams: BTreeMap<CounterStreamKey, Vec<Row>> = BTreeMap::new();
        for row in rows {
            let canonical = CounterStreamKey {
                producer_instance_id: groups.find(run_id, &row.1.producer_instance_id),
                ..row.1.clone()
            };
            streams.entry(canonical).or_default().push(row);
        }
        let tx = self
            .conn
            .transaction()
            .map_err(|err| format!("开始累计快照重算事务失败: {err}"))?;
        for (canonical, mut members) in streams {
            members.sort_by(|a, b| {
                let rank = |u: &NormalizedUsage| {
                    (
                        u.input_tokens,
                        u.cache_read_input_tokens,
                        u.cache_write_input_tokens,
                        u.output_tokens,
                        u.reasoning_output_tokens,
                    )
                };
                rank(&a.2).cmp(&rank(&b.2)).then_with(|| a.0.cmp(&b.0))
            });
            let mut differ = CounterStreamDiffer::default();
            let seed = std::iter::once(&canonical)
                .chain(members.iter().map(|row| &row.1))
                .find_map(|key| seeded_baseline(&tx, key).transpose())
                .transpose()?;
            if let Some(seed) = seed {
                differ.seed_baseline(canonical.clone(), seed);
            }
            for (request_id, _, snapshot, mark) in &members {
                let outcome =
                    differ.observe_snapshot_with_baseline_known(canonical.clone(), snapshot, !mark);
                let delta = outcome.delta;
                tx.execute(
                    "UPDATE requests SET input_tokens = ?2, cache_read_input_tokens = ?3,
                        cache_write_input_tokens = ?4, output_tokens = ?5,
                        reasoning_output_tokens = ?6, missing_initial_baseline = ?7
                     WHERE request_id = ?1",
                    params![
                        request_id,
                        delta.input_tokens.map(|v| v as i64),
                        delta.cache_read_input_tokens.map(|v| v as i64),
                        delta.cache_write_input_tokens.map(|v| v as i64),
                        delta.output_tokens.map(|v| v as i64),
                        delta.reasoning_output_tokens.map(|v| v as i64),
                        i64::from(outcome.missing_initial_baseline),
                    ],
                )
                .map_err(|err| format!("更新累计快照净增量失败: {err}"))?;
            }
        }
        tx.commit()
            .map_err(|err| format!("提交累计快照重算失败: {err}"))
    }

    fn registered_native_event(
        &self,
        run_id: &str,
        identity: &str,
    ) -> Result<Option<EventEnvelope>, String> {
        let json: Option<String> = self
            .conn
            .query_row(
                "SELECT event_json FROM native_events WHERE run_id = ?1 AND native_identity = ?2",
                params![run_id, identity],
                |row| row.get(0),
            )
            .map(Some)
            .or_else(|err| match err {
                rusqlite::Error::QueryReturnedNoRows => Ok(None),
                err => Err(format!("查询原生身份失败: {err}")),
            })?;
        json.map(|json| {
            serde_json::from_str(&json).map_err(|err| format!("解析已登记的原生事件失败: {err}"))
        })
        .transpose()
    }

    /// 记录未计入汇总的事件：`duplicate`（重复副本）、`conflict`（原生事件内容冲突）、
    /// `id_collision`（不同事件共用请求或工具实体 ID）。
    fn record_native_issue(&self, event: &EventEnvelope, kind: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT OR IGNORE INTO native_event_issues (ingest_event_id, run_id, kind)
                 VALUES (?1, ?2, ?3)",
                params![event.ingest_event_id, event.run_id, kind],
            )
            .map_err(|err| format!("记录未计入的事件失败: {err}"))?;
        Ok(())
    }

    /// 登记 Run 内首次出现的原生事件；已登记时返回 `duplicate` 或 `conflict`。
    fn first_native_event(
        &self,
        event: &EventEnvelope,
        identity: &str,
    ) -> Result<Option<&'static str>, String> {
        let Some(previous) = self.registered_native_event(&event.run_id, identity)? else {
            let json =
                serde_json::to_string(event).map_err(|err| format!("序列化事件失败: {err}"))?;
            self.conn
                .execute(
                    "INSERT INTO native_events (run_id, native_identity, event_json) VALUES (?1, ?2, ?3)",
                    params![event.run_id, identity, json],
                )
                .map_err(|err| format!("写入原生身份失败: {err}"))?;
            return Ok(None);
        };
        Ok(Some(if equivalent_events(&previous, event) {
            "duplicate"
        } else {
            "conflict"
        }))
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
                run_api_duration_ms,
                usage,
                cost_usd,
                counter_stream,
                provenance,
                ..
            } => {
                if provenance.source == DESKTOP_SOURCE && provenance.scope == MetricScope::RunSelf {
                    let suffix = format!("{DESKTOP_COVERAGE_SUFFIX}{}", event.run_id);
                    if let Some(anchor) = desktop_coverage_confirmation(event) {
                        let gap_id = format!("{}:{anchor}{suffix}", event.run_id);
                        self.conn
                            .execute(
                                "DELETE FROM requests WHERE request_id = ?1 AND run_id = ?2",
                                params![gap_id, event.run_id],
                            )
                            .map_err(|err| format!("确认 Codex Desktop 用量覆盖失败: {err}"))?;
                        return Ok(());
                    }
                    if let Some(summary_id) = request_id.strip_suffix(&suffix) {
                        let anchor = event
                            .ingest_event_id
                            .strip_suffix(&suffix)
                            .unwrap_or(&event.ingest_event_id);
                        let confirmation_id = format!(
                            "{anchor}{DESKTOP_COVERAGE_CONFIRMATION_SUFFIX}{}",
                            event.run_id
                        );
                        let covered = self.conn.query_row(
                            "SELECT EXISTS(SELECT 1 FROM requests WHERE request_id = ?1 AND run_id = ?2)
                                 OR EXISTS(SELECT 1 FROM ingested_events WHERE ingest_event_id = ?3)",
                            params![summary_id, event.run_id, confirmation_id],
                            |row| row.get::<_, bool>(0),
                        ).map_err(|err| format!("查询 Codex Desktop 用量覆盖失败: {err}"))?;
                        if covered {
                            return Ok(());
                        }
                    } else {
                        // The snapshot now belongs to the Run and replaces
                        // its coverage marker in the derived index.
                        self.conn
                            .execute(
                                "DELETE FROM requests WHERE request_id = ?1 AND run_id = ?2",
                                params![format!("{request_id}{suffix}"), event.run_id],
                            )
                            .map_err(|err| format!("更新 Codex Desktop 用量覆盖失败: {err}"))?;
                    }
                }
                if let Some(msg_id) = native_message_id {
                    let producers: Vec<String> = {
                        let mut stmt = self
                            .conn
                            .prepare(
                                "SELECT producer_instance_id FROM requests
                                 WHERE run_id = ?1 AND native_message_id = ?2",
                            )
                            .map_err(|err| format!("查询 native_message_id 失败: {err}"))?;
                        let rows = stmt
                            .query_map(params![event.run_id, msg_id], |row| row.get(0))
                            .map_err(|err| format!("查询 native_message_id 失败: {err}"))?;
                        rows.collect::<Result<_, _>>()
                            .map_err(|err| format!("读取 native_message_id 失败: {err}"))?
                    };
                    if !producers.is_empty() {
                        // 同一日志内的并行工具记录共用消息 ID；来自其他 producer 的同一消息
                        // 说明日志被复制后重复写入，汇总仍只计一次，由 doctor 列出。
                        if event.native_event_id.is_none()
                            && !producers.contains(&provenance.producer_instance_id)
                        {
                            self.record_native_issue(event, "duplicate")?;
                        }
                        return Ok(());
                    }
                }

                let baseline_mark = has_missing_baseline_mark(event);
                let (effective_usage, stream_json, snapshot_json) = match provenance.metric_mode {
                    MetricMode::Delta => (usage.clone(), None, None),
                    MetricMode::CumulativeSnapshot => {
                        let Some(key) = counter_stream else {
                            return Err(format!(
                                "累计快照事件 `{}` 缺少 counter_stream 键",
                                event.ingest_event_id
                            ));
                        };
                        // 净增量由 recompute_counter_streams 按整条计数流重算。
                        (
                            NormalizedUsage::default(),
                            Some(
                                serde_json::to_string(key.as_ref())
                                    .map_err(|err| format!("序列化计数流键失败: {err}"))?,
                            ),
                            Some(
                                serde_json::to_string(usage)
                                    .map_err(|err| format!("序列化累计快照失败: {err}"))?,
                            ),
                        )
                    }
                };
                let missing_initial_baseline = false;

                let metadata_revision =
                    desktop_request_identity(event).map_or(0, |(_, revision)| revision);
                let inserted = self
                    .conn
                    .execute(
                        "INSERT OR IGNORE INTO requests (
                            request_id, run_id, native_message_id, source, model_id, effective_effort,
                            scope, metric_mode, completeness, gap_reason, missing_initial_baseline,
                            request_latency_ms, run_api_duration_ms, cost_usd,
                            input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                            output_tokens, reasoning_output_tokens, metadata_revision,
                            producer_instance_id, counter_stream_json, snapshot_json, baseline_mark
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24)
                        ON CONFLICT(request_id) DO UPDATE SET
                            model_id = excluded.model_id,
                            effective_effort = excluded.effective_effort,
                            completeness = excluded.completeness,
                            gap_reason = excluded.gap_reason,
                            metadata_revision = excluded.metadata_revision
                        WHERE excluded.metadata_revision > requests.metadata_revision",
                        params![
                            request_id,
                            event.run_id,
                            native_message_id,
                            provenance.source,
                            model_id,
                            effort.effective().map(|(val, _)| val),
                            scope_str(provenance.scope),
                            metric_mode_str(provenance.metric_mode),
                            completeness_str(provenance.completeness),
                            provenance.gap_reason,
                            i64::from(missing_initial_baseline),
                            request_latency_ms.map(|v| v as i64),
                            run_api_duration_ms.map(|v| v as i64),
                            cost_usd,
                            effective_usage.input_tokens.map(|v| v as i64),
                            effective_usage.cache_read_input_tokens.map(|v| v as i64),
                            effective_usage.cache_write_input_tokens.map(|v| v as i64),
                            effective_usage.output_tokens.map(|v| v as i64),
                            effective_usage.reasoning_output_tokens.map(|v| v as i64),
                            metadata_revision,
                            provenance.producer_instance_id,
                            stream_json,
                            snapshot_json,
                            i64::from(baseline_mark),
                        ],
                    )
                    .map_err(|err| format!("写入 request_completed 失败: {err}"))?;
                // Codex Desktop 的元数据修订按修订号合并到同一行，不属于实体 ID 冲突。
                if inserted == 0 && provenance.source != DESKTOP_SOURCE {
                    self.record_native_issue(event, "id_collision")?;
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
                        run_id, producer, revision, has_summary, completeness, gap_reason,
                        input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                        output_tokens, reasoning_output_tokens
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
                    ON CONFLICT(run_id, producer) DO UPDATE SET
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
                            provenance.producer_instance_id,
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
                let inserted = self
                    .conn
                    .execute(
                        "INSERT OR IGNORE INTO tool_calls (
                            tool_call_id, run_id, parent_tool_call_id, tool_name, tool_category,
                            status, attempt_count, started_at_ms, ended_at_ms,
                            completeness, gap_reason
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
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
                        ],
                    )
                    .map_err(|err| format!("写入 tool_call_completed 失败: {err}"))?;
                if inserted == 0 {
                    self.record_native_issue(event, "id_collision")?;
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

    fn index_pr(tx: &Transaction<'_>, record: &PrSyncRecord) -> Result<(), String> {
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

    /// 从数据仓目录（`data/v1/repos/<repo>`）全量幂等重建本地 SQLite。
    pub fn load_repo_dir(&mut self, repo_data_dir: &Path) -> Result<usize, String> {
        let (repos, key) = repo_location(repo_data_dir)?;
        let repo_data_dir = repos.join(&key);
        if !repo_data_dir
            .try_exists()
            .map_err(|err| format!("访问 {} 失败: {err}", repo_data_dir.display()))?
        {
            return Ok(0);
        }
        let mut total = 0usize;
        let mut layout = ReadLayout::new(repos);
        let sources =
            repo_sources(&mut layout, Some(&repo_data_dir)).map_err(SourceError::into_message)?;
        for file in sources.runs {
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

        if !sources.records.is_empty() {
            let tx = self
                .conn
                .transaction()
                .map_err(|err| format!("开始 PR 重建事务失败: {err}"))?;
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
                    Ok(rec) if rec.repo == key => Self::index_pr(&tx, &rec)?,
                    // 仓库根目录也可能是上层仓库的编号区间。
                    Ok(_) => {}
                    Err(err) => errors.push(err),
                }
            }
            if !errors.is_empty() {
                // 即使两个源文件都位于错误路径，也列出两者，回滚整批 PR。
                return Err(errors.join("\n"));
            }
            tx.commit()
                .map_err(|err| format!("提交 PR 重建事务失败: {err}"))?;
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
                 FROM requests WHERE NOT (source = ?1 AND scope = 'run_self')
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

        let duplicate_native_events = self.native_event_issues("duplicate")?;
        let native_event_conflicts = self.native_event_issues("conflict")?;
        let entity_id_collisions = self.native_event_issues("id_collision")?;

        Ok(DoctorReport {
            completeness_gaps,
            unresolved_commits,
            missing_rework_rounds,
            duplicate_native_events,
            native_event_conflicts,
            entity_id_collisions,
        })
    }

    fn native_event_issues(&self, kind: &str) -> Result<Vec<NativeEventIssue>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT i.run_id, r.task_id, COUNT(1)
                 FROM native_event_issues i LEFT JOIN runs r ON r.run_id = i.run_id
                 WHERE i.kind = ?1
                 GROUP BY i.run_id ORDER BY i.run_id ASC",
            )
            .map_err(|err| format!("查询原生事件问题失败: {err}"))?;
        stmt.query_map(params![kind], |row| {
            Ok(NativeEventIssue {
                run_id: row.get(0)?,
                task_id: row.get(1)?,
                events: row.get::<_, i64>(2)? as u64,
            })
        })
        .map_err(|err| format!("读取原生事件问题失败: {err}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("解析原生事件问题失败: {err}"))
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
            summary_usage: NormalizedUsage,
        }

        let mut stmt = self
            .conn
            .prepare(
                "SELECT run_id, parent_run_id, role, status, coverage, coverage_reason,
                        run_wall_time_ms, summary_scope,
                        summary_input_tokens, summary_cache_read, summary_cache_write,
                        summary_output_tokens, summary_reasoning, gap_reason
                 FROM run_coverage WHERE task_id = ?1 ORDER BY run_id ASC",
            )
            .map_err(|err| format!("准备 runs 查询失败: {err}"))?;

        let runs: Vec<RunRow> = stmt
            .query_map(params![task_id], |row| {
                let declared_gap: Option<String> = row.get(13)?;
                Ok(RunRow {
                    run_id: row.get(0)?,
                    parent_run_id: row.get(1)?,
                    role: row.get(2)?,
                    status: row.get(3)?,
                    completeness: row.get(4)?,
                    gap_reason: row.get(5)?,
                    missing_usage: has_declared_usage_gap(declared_gap.as_deref()),
                    wall_time_ms: row.get::<_, Option<i64>>(6)?.map(|v| v as u64),
                    summary_scope: row.get(7)?,
                    summary_usage: NormalizedUsage {
                        input_tokens: row.get::<_, Option<i64>>(8)?.map(|v| v as u64),
                        cache_read_input_tokens: row.get::<_, Option<i64>>(9)?.map(|v| v as u64),
                        cache_write_input_tokens: row.get::<_, Option<i64>>(10)?.map(|v| v as u64),
                        output_tokens: row.get::<_, Option<i64>>(11)?.map(|v| v as u64),
                        reasoning_output_tokens: row.get::<_, Option<i64>>(12)?.map(|v| v as u64),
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

        let mut per_run_self_requests: BTreeMap<&str, Vec<UsageObservation>> = BTreeMap::new();
        let mut per_run_tree_requests: BTreeMap<&str, Vec<UsageObservation>> = BTreeMap::new();
        let mut per_run_tree_costs: BTreeMap<&str, f64> = BTreeMap::new();
        let mut per_run_self_costs: BTreeMap<&str, f64> = BTreeMap::new();
        let mut per_run_api_duration_ms: BTreeMap<&str, u64> = BTreeMap::new();
        let mut effort_distribution: BTreeMap<String, usize> = BTreeMap::new();
        let mut single_model_requests = 0usize;
        let mut run_level_usage_summaries = 0usize;
        let mut cumulative_turn_snapshots = 0usize;
        let mut observed_request_latency_count = 0usize;
        let mut run_has_missing_baseline: HashSet<&str> = HashSet::new();
        // 未计入汇总的冲突事件使完整总量、请求数和覆盖状态未知；已确认的用量仍计入观测值。
        let mut run_has_excluded_event: HashSet<&str> = HashSet::new();
        for r in &runs {
            let excluded: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(1) FROM native_event_issues
                     WHERE run_id = ?1 AND kind IN ('conflict', 'id_collision')",
                    params![r.run_id],
                    |row| row.get(0),
                )
                .map_err(|err| format!("查询未计入的冲突事件失败: {err}"))?;
            if excluded > 0 {
                run_has_excluded_event.insert(r.run_id.as_str());
            }
        }

        for r in &runs {
            let mut rstmt = self
                .conn
                .prepare(
                    "SELECT source, native_message_id, scope, metric_mode, missing_initial_baseline,
                            model_id, COALESCE(effective_effort, 'unspecified'),
                            request_latency_ms, run_api_duration_ms, cost_usd,
                            input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                            output_tokens, reasoning_output_tokens, gap_reason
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
                    let cost_usd: Option<f64> = row.get(9)?;
                    let observed = NormalizedUsage {
                        input_tokens: row.get::<_, Option<i64>>(10)?.map(|v| v as u64),
                        cache_read_input_tokens: row.get::<_, Option<i64>>(11)?.map(|v| v as u64),
                        cache_write_input_tokens: row.get::<_, Option<i64>>(12)?.map(|v| v as u64),
                        output_tokens: row.get::<_, Option<i64>>(13)?.map(|v| v as u64),
                        reasoning_output_tokens: row.get::<_, Option<i64>>(14)?.map(|v| v as u64),
                    };
                    let usage = match (source.as_str(), scope.as_str()) {
                        (DESKTOP_SOURCE, "run_self") => {
                            let gap_reason: Option<String> = row.get(15)?;
                            UsageObservation {
                                complete: complete_summary_usage(&observed, gap_reason.as_deref()),
                                observed,
                            }
                        }
                        (DESKTOP_SOURCE, "request") => UsageObservation {
                            observed: observed.observed_lower_bound(),
                            complete: observed,
                        },
                        _ => observed.into(),
                    };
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
                        cost_usd,
                        usage,
                    ))
                })
                .map_err(|err| format!("查询 requests 失败: {err}"))?;
            for item in rows {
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
                    cost_usd,
                    usage,
                ) = item.map_err(|err| format!("读取 requests 失败: {err}"))?;
                let is_cumulative = metric_mode == "cumulative_snapshot";
                let desktop_summary = source == DESKTOP_SOURCE && scope == "run_self";
                let is_run_level_summary = desktop_summary
                    || (scope == "run_tree"
                        && (source == "claude_code_stream_json" || native_message_id.is_none()));
                if is_cumulative {
                    cumulative_turn_snapshots += 1;
                } else if is_run_level_summary {
                    run_level_usage_summaries += 1;
                } else {
                    single_model_requests += 1;
                    if request_latency_ms.is_some() {
                        observed_request_latency_count += 1;
                    }
                }
                if let Some(api_ms) = run_api_duration_ms {
                    let entry = per_run_api_duration_ms
                        .entry(r.run_id.as_str())
                        .or_insert(0);
                    if api_ms > *entry {
                        *entry = api_ms;
                    }
                }
                if missing_baseline {
                    run_has_missing_baseline.insert(r.run_id.as_str());
                }
                if !desktop_summary {
                    *effort_distribution
                        .entry(format!("{model_id}[{effort}]"))
                        .or_insert(0) += 1;
                }
                if scope == "run_tree" {
                    per_run_tree_requests
                        .entry(r.run_id.as_str())
                        .or_default()
                        .push(usage);
                    if let Some(cost) = cost_usd {
                        *per_run_tree_costs.entry(r.run_id.as_str()).or_insert(0.0) += cost;
                    }
                } else {
                    per_run_self_requests
                        .entry(r.run_id.as_str())
                        .or_default()
                        .push(usage);
                    if let Some(cost) = cost_usd {
                        *per_run_self_costs.entry(r.run_id.as_str()).or_insert(0.0) += cost;
                    }
                }
            }
        }

        // 按树形自顶向下遍历，确保父节点 `run_tree` 在子节点/孙节点之前判定并抑制整棵子树。
        let run_by_id: HashMap<&str, &RunRow> =
            runs.iter().map(|r| (r.run_id.as_str(), r)).collect();
        let mut visit_order: Vec<&str> = Vec::with_capacity(runs.len());
        let mut visited: HashSet<&str> = HashSet::new();
        let mut queue: std::collections::VecDeque<&str> = runs
            .iter()
            .filter(|r| {
                r.parent_run_id
                    .as_deref()
                    .is_none_or(|p| !run_ids.contains(p))
            })
            .map(|r| r.run_id.as_str())
            .collect();
        while let Some(id) = queue.pop_front() {
            if visited.insert(id) {
                visit_order.push(id);
                if let Some(children) = children_of.get(id) {
                    for &c in children {
                        queue.push_back(c);
                    }
                }
            }
        }
        for r in &runs {
            if visited.insert(r.run_id.as_str()) {
                visit_order.push(r.run_id.as_str());
            }
        }

        let run_has_self_detail = |id: &str| -> bool {
            if per_run_self_requests.get(id).is_some_and(|v| !v.is_empty()) {
                return true;
            }
            run_by_id.get(id).is_some_and(|r| {
                r.summary_scope.as_deref() == Some("run_self")
                    && (r.summary_usage.input_tokens.is_some()
                        || r.summary_usage.output_tokens.is_some())
            })
        };
        let run_has_tree_summary = |r: &RunRow| -> bool {
            per_run_tree_requests
                .get(r.run_id.as_str())
                .is_some_and(|v| !v.is_empty())
                || (r.summary_scope.as_deref() == Some("run_tree")
                    && (r.summary_usage.input_tokens.is_some()
                        || r.summary_usage.output_tokens.is_some()))
        };

        let mut usages_to_sum: Vec<UsageObservation> = Vec::new();
        let mut suppressed_descendants: HashSet<&str> = HashSet::new();
        let mut included_run_ids: HashSet<&str> = HashSet::new();
        let mut uncertain_coverage = false;
        let mut coverage_warnings: Vec<String> = Vec::new();

        for id in visit_order {
            if suppressed_descendants.contains(id) {
                continue;
            }
            let r = run_by_id[id];
            let descendants = collect_descendants(id, &children_of);
            let any_desc_has_detail = descendants.iter().any(|d| run_has_self_detail(d));
            let all_desc_have_detail = !descendants.is_empty()
                && descendants
                    .iter()
                    .all(|d| run_has_self_detail(d) || run_has_tree_summary(run_by_id[d]));

            let has_self_reqs = per_run_self_requests.get(id).is_some_and(|v| !v.is_empty());

            if has_self_reqs && (descendants.is_empty() || all_desc_have_detail) {
                usages_to_sum.extend(per_run_self_requests[id].iter().cloned());
                included_run_ids.insert(id);
                continue;
            }

            if run_has_tree_summary(r) && (descendants.is_empty() || !all_desc_have_detail) {
                if let Some(tree_reqs) = per_run_tree_requests.get(id)
                    && !tree_reqs.is_empty()
                {
                    usages_to_sum.extend(tree_reqs.iter().cloned());
                } else {
                    usages_to_sum.push(r.summary_usage.clone().into());
                }
                included_run_ids.insert(id);
                if any_desc_has_detail {
                    uncertain_coverage = true;
                    coverage_warnings.push(format!(
                        "partial_subtree_coverage: run `{id}` 的 run_tree 汇总已覆盖部分后代明细，已抑制全部后代避免双计"
                    ));
                }
                suppressed_descendants.extend(descendants);
                continue;
            }

            if has_self_reqs {
                usages_to_sum.extend(per_run_self_requests[id].iter().cloned());
                included_run_ids.insert(id);
                if !descendants.is_empty() && !all_desc_have_detail {
                    uncertain_coverage = true;
                    coverage_warnings.push(format!(
                        "incomplete_subtree: run `{id}` 存在缺少用量的后代节点"
                    ));
                }
                continue;
            }

            if r.summary_scope.as_deref() == Some("run_self")
                && (r.summary_usage.input_tokens.is_some()
                    || r.summary_usage.output_tokens.is_some())
            {
                usages_to_sum.push(r.summary_usage.clone().into());
                included_run_ids.insert(id);
            }
        }

        let sum_opt = |extract: fn(&NormalizedUsage) -> Option<u64>| -> Option<u64> {
            let mut acc: Option<u64> = None;
            for u in &usages_to_sum {
                if let Some(v) = extract(&u.observed) {
                    acc = Some(acc.unwrap_or(0) + v);
                }
            }
            acc
        };

        // 被排除的事件即使所在 Run 没有其他用量，也使任务的完整总量与请求数未知；
        // 只有已由祖先 run_tree 汇总覆盖的后代不受影响。
        let any_included_excluded_event = run_has_excluded_event
            .iter()
            .any(|id| !suppressed_descendants.contains(id));
        if any_included_excluded_event {
            uncertain_coverage = true;
            coverage_warnings.push(
                "excluded_conflicting_events: 存在内容冲突或实体 ID 冲突而未计入的事件，完整总量与请求数未知（仅输出已观测值）".to_string(),
            );
        }
        let any_included_missing_baseline = included_run_ids
            .iter()
            .any(|id| run_has_missing_baseline.contains(id));
        let missing_task_usage = runs
            .iter()
            .any(|run| run.missing_usage && !suppressed_descendants.contains(run.run_id.as_str()));
        let totals_unknown =
            missing_task_usage || any_included_missing_baseline || any_included_excluded_event;

        let observed_input_tokens = sum_opt(|u| u.input_tokens);
        let observed_output_tokens = sum_opt(|u| u.output_tokens);
        if any_included_missing_baseline {
            uncertain_coverage = true;
            coverage_warnings.push(
                "missing_initial_baseline: 存在缺失初始基线的累计流，完整总量保持未知（仅输出已观测增量）".to_string(),
            );
        }
        let full_total = |field: fn(&NormalizedUsage) -> Option<u64>| -> Option<u64> {
            if totals_unknown || usages_to_sum.is_empty() {
                return None;
            }
            usages_to_sum.iter().map(|u| field(&u.complete)).sum()
        };
        let input_tokens = full_total(|u| u.input_tokens);
        let output_tokens = full_total(|u| u.output_tokens);
        let cache_read_input_tokens = full_total(|u| u.cache_read_input_tokens);
        let cache_write_input_tokens = full_total(|u| u.cache_write_input_tokens);
        let reasoning_output_tokens = full_total(|u| u.reasoning_output_tokens);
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

        let mut estimated_cost_usd: Option<f64> = None;
        let mut run_api_duration_ms: Option<u64> = None;
        for &id in &included_run_ids {
            if let Some(&cost) = per_run_tree_costs
                .get(id)
                .or_else(|| per_run_self_costs.get(id))
            {
                estimated_cost_usd = Some(estimated_cost_usd.unwrap_or(0.0) + cost);
            }
            if let Some(&api_ms) = per_run_api_duration_ms.get(id) {
                run_api_duration_ms = Some(run_api_duration_ms.unwrap_or(0) + api_ms);
            }
        }

        let request_count_known = single_model_requests > 0
            && run_level_usage_summaries == 0
            && cumulative_turn_snapshots == 0
            && !runs.iter().any(|run| run.missing_usage)
            && !any_included_excluded_event;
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
            run_api_duration_ms,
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

fn collect_descendants<'a>(
    root: &'a str,
    children_of: &HashMap<&'a str, Vec<&'a str>>,
) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    let mut stack: Vec<&'a str> = children_of.get(root).cloned().unwrap_or_default();
    while let Some(node) = stack.pop() {
        if seen.insert(node) {
            out.push(node);
            if let Some(kids) = children_of.get(node) {
                stack.extend(kids.iter().copied());
            }
        }
    }
    out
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
