//! 公开 JSONL/JSON 数据仓校验器（供 `art validate` 与数据仓 PR CI 调用）。
//!
//! 严格按两阶段校验：
//! 1. 先解析原始 `serde_json::Value`，执行禁止键名扫描与显式字段白名单校验（防止未知或禁止字段在强类型反序列化时被忽略）；
//! 2. 再反序列化为强类型结构体，校验 `schema_version`、文件名一致性、Token 子集不变量与全局 `ingest_event_id` 唯一性。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde_json::Value;

use crate::adapters::codex::{
    DESKTOP_SOURCE, desktop_request_identity, desktop_request_with_metadata,
    validate_desktop_usage_history,
};
use crate::dedup::{equivalent_events, message_identity, native_identity, result_summary_group};
use crate::layout::{
    ReadLayout, Section, SourceError, is_pr_source, repo_sources, repos_dir, run_source_repo,
};
use crate::redaction::{
    check_public_redaction, check_raw_public_event_json, check_raw_public_pr_json,
    check_raw_public_task_json,
};
use crate::run_id::validate_run_id;
use crate::schema::{
    DesktopCreditKind, EventEnvelope, EventPayload, MetricMode, MetricScope, SCHEMA_VERSION,
    TaskClosureRecord,
};
use crate::store::parse_pr_source;
use crate::store::result_summary_issues;

#[derive(Debug, Default)]
pub struct ValidationReport {
    pub files_checked: usize,
    pub events_checked: usize,
    pub errors: Vec<String>,
    /// 不影响校验结果的告警，如旧版本以不同 `ingest_event_id` 重复写入的同一原生事件。
    pub warnings: Vec<String>,
}

/// 校验数据仓目录下所有 `.jsonl`、PR `.json` 与 Task `.json` 文件的原始白名单、脱敏红线、Schema 与幂等键唯一性。
pub fn validate_data_repo(root: &Path) -> Result<ValidationReport, String> {
    let mut report = ValidationReport::default();
    let mut data_dir = root.to_path_buf();
    // 只有可读取的目录下缺少 data 或 v1 才算空仓。失效链接和权限错误不能算校验通过。
    for name in ["data", "v1"] {
        fs::read_dir(&data_dir)
            .map_err(|err| format!("无法读取数据仓目录 {}: {err}", data_dir.display()))?;
        data_dir.push(name);
        match fs::symlink_metadata(&data_dir) {
            Ok(_) => {}
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(report),
            Err(err) => return Err(format!("无法访问 {}: {err}", data_dir.display())),
        }
    }

    let repos_dir = repos_dir(root);
    let mut layout = ReadLayout::new(&repos_dir);
    let sources = match repo_sources(&mut layout, None) {
        Ok(sources) => sources,
        Err(SourceError::Read(err)) => return Err(err),
        Err(SourceError::Conflict(err)) => {
            report.errors.push(err);
            return Ok(report);
        }
    };
    let mut seen_ingest_ids: HashSet<String> = HashSet::new();

    for file in sources.runs {
        report.files_checked += 1;
        if let Err(err) = run_source_repo(&mut layout, &file) {
            report.errors.push(err);
        }
        let expected_run_id = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        if let Err(err) = validate_run_id(&expected_run_id) {
            report
                .errors
                .push(format!("{}: 文件名非法: {err}", file.display()));
        }

        let content = fs::read_to_string(&file)
            .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
        let mut desktop_revisions = Vec::new();
        let mut desktop_requests = HashMap::new();
        let mut native_events: HashMap<String, (usize, EventEnvelope)> = HashMap::new();
        let mut messages: HashMap<String, (usize, String)> = HashMap::new();
        let mut result_rows: Vec<(usize, EventEnvelope)> = Vec::new();
        for (idx, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let line_no = idx + 1;

            // 阶段 1：原始 JSON 脱敏与显式字段白名单校验（先于强类型反序列化）
            let raw_val: Value = match serde_json::from_str(line) {
                Ok(v) => v,
                Err(err) => {
                    report.errors.push(format!(
                        "{}:{line_no}: JSON 语法错误: {err}",
                        file.display()
                    ));
                    continue;
                }
            };
            if let Err(violations) = check_raw_public_event_json(&raw_val) {
                for v in violations {
                    report.errors.push(format!(
                        "{}:{line_no}: 原始 JSON 脱敏/白名单违规: {v}",
                        file.display()
                    ));
                }
            }

            // 阶段 2：强类型反序列化与契约不变量校验
            let event: EventEnvelope = match serde_json::from_value(raw_val) {
                Ok(ev) => ev,
                Err(err) => {
                    report.errors.push(format!(
                        "{}:{line_no}: 事件类型校验失败: {err}",
                        file.display()
                    ));
                    continue;
                }
            };
            report.events_checked += 1;

            if event.schema_version != SCHEMA_VERSION {
                report.errors.push(format!(
                    "{}:{line_no}: 不支持的 schema_version {}",
                    file.display(),
                    event.schema_version
                ));
            }
            if event.run_id != expected_run_id {
                report.errors.push(format!(
                    "{}:{line_no}: 事件 run_id `{}` 与文件名 `{expected_run_id}` 不一致",
                    file.display(),
                    event.run_id
                ));
            }
            if !seen_ingest_ids.insert(event.ingest_event_id.clone()) {
                report.errors.push(format!(
                    "{}:{line_no}: 重复的 ingest_event_id `{}`",
                    file.display(),
                    event.ingest_event_id
                ));
            } else if let Some(identity) = native_identity(&event) {
                match native_events.get(&identity) {
                    Some((first, previous)) if equivalent_events(previous, &event) => {
                        report.warnings.push(format!(
                            "{}:{line_no}: 与第 {first} 行是同一原生事件，但 ingest_event_id 不同（汇总只计一次）",
                            file.display()
                        ));
                    }
                    Some((first, _)) => report.errors.push(format!(
                        "{}:{line_no}: 与第 {first} 行是同一原生事件，但内容不一致",
                        file.display()
                    )),
                    None => {
                        native_events.insert(identity, (line_no, event.clone()));
                    }
                }
            }
            if let (Some(message), EventPayload::RequestCompleted { provenance, .. }) =
                (message_identity(&event), &event.payload)
            {
                match messages.get(&message) {
                    Some((first, producer)) if *producer != provenance.producer_instance_id => {
                        report.warnings.push(format!(
                            "{}:{line_no}: 与第 {first} 行是同一消息的请求，但来自不同 producer（日志可能被重复导入，汇总只计一次）",
                            file.display()
                        ));
                    }
                    Some(_) => {}
                    None => {
                        messages
                            .insert(message, (line_no, provenance.producer_instance_id.clone()));
                    }
                }
            }
            if result_summary_group(&event).is_some() {
                result_rows.push((line_no, event.clone()));
            }
            if let EventPayload::RequestCompleted { usage, .. } = &event.payload
                && let Err(err) = usage.validate_subset_invariants()
            {
                report
                    .errors
                    .push(format!("{}:{line_no}: {err}", file.display()));
            }
            if let EventPayload::RequestCompleted {
                request_id,
                provenance,
                ..
            } = &event.payload
                && provenance.source == DESKTOP_SOURCE
                && provenance.scope == MetricScope::Request
            {
                let valid = desktop_request_identity(&event).is_some()
                    && desktop_requests.get(request_id).is_none_or(|old| {
                        desktop_request_with_metadata(old, &event).as_ref() == Some(&event)
                    });
                if valid {
                    desktop_requests
                        .entry(request_id.clone())
                        .or_insert_with(|| event.clone());
                } else {
                    report.errors.push(format!(
                        "{}:{line_no}: Codex Desktop 响应归属修订不一致",
                        file.display()
                    ));
                }
            }
            if let EventPayload::DesktopUsage {
                revision,
                source_last_ordinal,
                ranges,
                credits,
                usage,
                provenance,
                ..
            } = &event.payload
            {
                let producer = &provenance.producer_instance_id;
                let expected = format!(
                    "{DESKTOP_SOURCE}:{producer}:usage:{}:{revision}",
                    event.run_id
                );
                if *revision == 0
                    || i64::try_from(*revision).is_err()
                    || event.ingest_event_id != expected
                    || provenance.source != DESKTOP_SOURCE
                    || provenance.scope != MetricScope::RunSelf
                    || provenance.metric_mode != MetricMode::Delta
                    || ranges
                        .iter()
                        .any(|range| range.first > range.last || range.last > *source_last_ordinal)
                    || ranges
                        .windows(2)
                        .any(|pair| pair[1].first <= pair[0].last.saturating_add(1))
                    || credits.iter().any(|credit| {
                        (credit.kind == DesktopCreditKind::Delta && credit.tokens == 0)
                            || (credit.kind == DesktopCreditKind::CounterReading
                                && (credit.interval.first != credit.snapshot
                                    || credit.interval.last != credit.snapshot))
                            || i64::try_from(credit.tokens).is_err()
                            || !credit.interval.includes(credit.snapshot)
                            || credit.interval.last > *source_last_ordinal
                    })
                {
                    report.errors.push(format!(
                        "{}:{line_no}: Codex Desktop 用量修订或选区无效",
                        file.display()
                    ));
                }
                if let Some(usage) = usage
                    && let Err(err) = usage.validate_subset_invariants()
                {
                    report
                        .errors
                        .push(format!("{}:{line_no}: {err}", file.display()));
                }
            }
            if let EventPayload::ToolCallCompleted { attempt_count, .. } = &event.payload
                && *attempt_count == 0
            {
                report.errors.push(format!(
                    "{}:{line_no}: attempt_count 包含首次执行，必须 >= 1",
                    file.display()
                ));
            }
            if let Err(violations) = check_public_redaction(&event) {
                for v in violations {
                    let msg = format!("{}:{line_no}: 脱敏违规: {v}", file.display());
                    if !report.errors.iter().any(|e| e.ends_with(&v)) {
                        report.errors.push(msg);
                    }
                }
            }
            if matches!(event.payload, EventPayload::DesktopUsage { .. }) {
                desktop_revisions.push(event);
            }
        }
        if let Err(err) = validate_desktop_usage_history(&desktop_revisions) {
            report.errors.push(format!("{}: {err}", file.display()));
        }
        let events: Vec<EventEnvelope> =
            result_rows.iter().map(|(_, event)| event.clone()).collect();
        let issues = result_summary_issues(&events);
        for (line_no, event) in &result_rows {
            match issues.get(event.ingest_event_id.as_str()) {
                Some(&"duplicate") => report.warnings.push(format!(
                    "{}:{line_no}: 同一 result 已有模型组成不同、用量合计一致的另一版本（汇总只计一个版本）",
                    file.display()
                )),
                Some(_) => report.errors.push(format!(
                    "{}:{line_no}: 同一 result 存在模型组成与用量合计都不一致的多个版本",
                    file.display()
                )),
                None => {}
            }
        }
    }

    // 校验 data/v1 下的 prs/**/*.json 与 tasks/**/*.json
    for file in sources.records {
        report.files_checked += 1;
        let content = fs::read_to_string(&file)
            .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
        let raw_val: Value = match serde_json::from_str(&content) {
            Ok(v) => v,
            Err(err) => {
                report
                    .errors
                    .push(format!("{}: JSON 语法错误: {err}", file.display()));
                continue;
            }
        };
        if is_pr_source(&file, &raw_val) {
            if let Err(violations) = check_raw_public_pr_json(&raw_val) {
                for v in violations {
                    report.errors.push(format!(
                        "{}: PR 记录原始 JSON 脱敏/白名单违规: {v}",
                        file.display()
                    ));
                }
            }
            if let Err(err) = parse_pr_source(&mut layout, &file, &content) {
                report.errors.push(err);
            }
        } else {
            if let Err(violations) = check_raw_public_task_json(&raw_val) {
                for v in violations {
                    report.errors.push(format!(
                        "{}: Task 记录原始 JSON 脱敏/白名单违规: {v}",
                        file.display()
                    ));
                }
            }
            match serde_json::from_value::<TaskClosureRecord>(raw_val) {
                Ok(rec) if rec.schema_version != SCHEMA_VERSION => {
                    report.errors.push(format!(
                        "{}: 不支持的 schema_version {}",
                        file.display(),
                        rec.schema_version
                    ));
                }
                Ok(rec) => match layout.section(&rec.repo, Section::Tasks) {
                    Ok(source) => {
                        let tasks_dir = &source.path;
                        if file.ancestors().nth(2) != Some(tasks_dir.as_path()) {
                            report.errors.push(format!(
                                "{}: Task 记录应在 {} 下的编号区间目录内",
                                file.display(),
                                tasks_dir.display()
                            ));
                        }
                    }
                    Err(err) => report.errors.push(format!("{}: {err}", file.display())),
                },
                Err(err) => report
                    .errors
                    .push(format!("{}: Task 记录类型校验失败: {err}", file.display())),
            }
        }
    }

    Ok(report)
}
