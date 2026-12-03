//! 公开 JSONL 数据仓校验器（供 `agent-run-tracker validate` 与数据仓 PR CI 调用）。

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use crate::redaction::check_public_redaction;
use crate::run_id::validate_run_id;
use crate::schema::{EventEnvelope, EventPayload, SCHEMA_VERSION};
use crate::store::collect_files_with_ext;

#[derive(Debug, Default)]
pub struct ValidationReport {
    pub files_checked: usize,
    pub events_checked: usize,
    pub errors: Vec<String>,
}

/// 校验数据仓目录下所有 `.jsonl` 文件的 Schema、文件名一致性、Token 子集不变量、脱敏红线与幂等键唯一性。
pub fn validate_data_repo(root: &Path) -> Result<ValidationReport, String> {
    let mut report = ValidationReport::default();
    let data_dir = root.join("data").join("v1");
    if !data_dir.exists() {
        return Ok(report);
    }

    let mut jsonl_files = Vec::new();
    collect_files_with_ext(&data_dir, "jsonl", &mut jsonl_files)?;
    jsonl_files.sort();

    let mut seen_ingest_ids: HashSet<String> = HashSet::new();

    for file in jsonl_files {
        report.files_checked += 1;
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
        for (idx, line) in content.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let line_no = idx + 1;
            let event: EventEnvelope = match serde_json::from_str(line) {
                Ok(ev) => ev,
                Err(err) => {
                    report.errors.push(format!(
                        "{}:{line_no}: JSON 解析失败: {err}",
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
            }
            if let EventPayload::RequestCompleted { usage, .. } = &event.payload
                && let Err(err) = usage.validate_subset_invariants()
            {
                report
                    .errors
                    .push(format!("{}:{line_no}: {err}", file.display()));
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
                    report
                        .errors
                        .push(format!("{}:{line_no}: 脱敏违规: {v}", file.display()));
                }
            }
        }
    }

    Ok(report)
}
