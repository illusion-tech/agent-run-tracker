//! 公开 JSONL/JSON 数据仓校验器（供 `art validate` 与数据仓 PR CI 调用）。
//!
//! 严格按两阶段校验：
//! 1. 先解析原始 `serde_json::Value`，执行禁止键名扫描与显式字段白名单校验（防止未知或禁止字段在强类型反序列化时被忽略）；
//! 2. 再反序列化为强类型结构体，校验 `schema_version`、文件名一致性、Token 子集不变量与全局 `ingest_event_id` 唯一性。

use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde_json::Value;

use crate::identity;
use crate::layout::{
    ReadLayout, Section, SourceError, is_pr_source, repo_location, repo_sources, repos_dir,
    run_source_repo,
};
use crate::redaction::{
    check_raw_public_event_json, check_raw_public_pr_json, check_raw_public_task_json,
};
use crate::rules::{AnchorRegistry, ClaimRegistry, RunChecker, record_violations};
use crate::run_id::validate_run_id;
use crate::schema::{EventEnvelope, EventPayload, SCHEMA_VERSION, TaskClosureRecord};
use crate::store::parse_pr_source;
use crate::work_item::{DATASETS_FILE, Datasets, parse_work_item, work_item_violation};

/// The datasets of the data repository and the work items their records
/// name.
struct WorkItems {
    /// The declaration; `None` when the data repository has none, and the
    /// whole check is off when it is invalid.
    datasets: Result<Option<Datasets>, ()>,
    /// The datasets that hold records, so that each undeclared one is
    /// reported once.
    seen: std::collections::BTreeSet<String>,
}

impl WorkItems {
    fn load(root: &Path, report: &mut ValidationReport) -> Self {
        let datasets = Datasets::load(root).map_err(|err| report.errors.push(err));
        Self {
            datasets,
            seen: std::collections::BTreeSet::new(),
        }
    }

    /// Note a record of dataset `key`.
    fn record(&mut self, key: &str) {
        self.seen.insert(key.to_owned());
    }

    /// Why `task_id` cannot be a work item of dataset `key`. An undeclared
    /// dataset is reported once, by [`Self::finish`].
    fn check(&mut self, key: &str, task_id: &str) -> Option<crate::rules::Violation> {
        self.record(key);
        match &self.datasets {
            Ok(datasets) => work_item_violation(datasets.as_ref(), key, task_id)
                .filter(|violation| violation.code != "dataset_undeclared"),
            Err(()) => parse_work_item(task_id)
                .err()
                .map(|message| crate::rules::Violation {
                    code: "invalid_work_item",
                    message,
                }),
        }
    }

    /// Report each dataset that holds records and is not declared.
    fn finish(self, report: &mut ValidationReport) {
        let Ok(datasets) = self.datasets else {
            return;
        };
        for key in self.seen {
            if datasets.as_ref().and_then(|d| d.work_items(&key)).is_none() {
                report.errors.push(format!(
                    "{DATASETS_FILE}: 数据集 `{key}` 有记录但未声明工作项所属的仓库，例如 \"{key}\": {{\"work_items\": \"gh:<owner>/<repo>\"}} (dataset_undeclared)"
                ));
            }
        }
    }
}

#[derive(Debug, Default)]
pub struct ValidationReport {
    pub files_checked: usize,
    pub events_checked: usize,
    pub errors: Vec<String>,
    /// Findings that break no rule but change what a report can state, such
    /// as records of a retired source.
    pub notices: Vec<String>,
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
    let mut work_items = WorkItems::load(root, &mut report);
    let mut ownership = crate::execution::Ownership::default();
    let mut claims = ClaimRegistry::default();
    let mut ledger = crate::codex_meter::Ledger::default();
    let mut graphs = std::collections::BTreeMap::<String, crate::attribution::Graph>::new();
    let mut anchors = AnchorRegistry::default();
    // A Run has one file, in any repository or month.
    let mut run_files: std::collections::HashMap<String, std::path::PathBuf> =
        std::collections::HashMap::new();

    for file in sources.runs {
        report.files_checked += 1;
        let dataset = match run_source_repo(&mut layout, &file).and_then(repo_location) {
            Ok((_, key)) => {
                work_items.record(&key);
                Some(key)
            }
            Err(err) => {
                report.errors.push(err);
                None
            }
        };
        let expected_run_id = file
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        if let Err(err) = validate_run_id(&expected_run_id) {
            report
                .errors
                .push(format!("{}: 文件名非法: {err}", file.display()));
        } else if let Some(first) = run_files.get(&expected_run_id) {
            report.errors.push(format!(
                "{}: Run {expected_run_id} 已有记录文件 {}，同一 Run 只能有一个文件 (run_recorded_elsewhere)",
                file.display(),
                first.display()
            ));
        } else {
            run_files.insert(expected_run_id.clone(), file.clone());
        }

        let content = fs::read_to_string(&file)
            .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
        let mut run = RunChecker::new(&expected_run_id);
        let mut members = crate::attribution::Run::default();
        let mut retired: std::collections::BTreeMap<&str, usize> =
            std::collections::BTreeMap::new();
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
            // A record of a retired source keeps the shape an earlier
            // version wrote: it is checked against the whitelist of that
            // time.
            let frozen = raw_val
                .get("ingest_event_id")
                .and_then(Value::as_str)
                .and_then(identity::retired_source)
                .is_some();
            let checked = if frozen {
                crate::redaction::check_raw_frozen_event_json(&raw_val)
            } else {
                check_raw_public_event_json(&raw_val)
            };
            if let Err(violations) = checked {
                for v in violations {
                    report.errors.push(format!(
                        "{}:{line_no}: 原始 JSON 脱敏/白名单违规: {v}",
                        file.display()
                    ));
                }
            }

            // 阶段 2：强类型反序列化，再执行与写入端共用的规则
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
            if let Some(source) = identity::retired_source(&event.ingest_event_id) {
                *retired.entry(source).or_default() += 1;
            }
            let mut found = record_violations(&event);
            if let Err(err) = ownership.observe(&event) {
                report
                    .errors
                    .push(format!("{}:{line_no}: {err}", file.display()));
            }
            if let Some(f) = crate::codex_meter::fact(&event)
                && let Err(code) = ledger.insert(&event.run_id, f)
            {
                report
                    .errors
                    .push(format!("{}:{line_no}: {code}", file.display()));
            }
            found.extend(claims.insert(&identity::claims(&event), &file));
            if identity::retired_source(&event.ingest_event_id).is_none() {
                for (source, anchor) in crate::execution::meter_anchors(&event) {
                    found.extend(anchors.insert(source, &anchor, &file));
                }
            }
            if let (Some(key), EventPayload::TaskLinked { task_id }) = (&dataset, &event.payload) {
                found.extend(work_items.check(key, task_id));
            }
            if let Some(c) = crate::attribution::change(&event)
                && let Some(key) = &dataset
                && let Err(code) = c.check_dataset(
                    key,
                    work_items.datasets.as_ref().ok().and_then(Option::as_ref),
                )
            {
                report
                    .errors
                    .push(format!("{}:{line_no}: {code}", file.display()));
            }
            if let Some(r) = crate::registration::fact(&event)
                && let Some(key) = &dataset
            {
                if let Err(code) = r.check_dataset(
                    key,
                    work_items.datasets.as_ref().ok().and_then(Option::as_ref),
                ) {
                    report
                        .errors
                        .push(format!("{}:{line_no}: {code}", file.display()));
                }
                if file
                    .parent()
                    .and_then(Path::file_name)
                    .and_then(|s| s.to_str())
                    != Some(&r.year_month)
                {
                    report.errors.push(format!(
                        "{}:{line_no}: registration_month_mismatch",
                        file.display()
                    ));
                }
            }
            if let Some(f) = crate::work::fact(&event)
                && let Some(key) = &dataset
                && let Err(code) = f.check_dataset(
                    key,
                    work_items.datasets.as_ref().ok().and_then(Option::as_ref),
                )
            {
                report
                    .errors
                    .push(format!("{}:{line_no}: {code}", file.display()));
            }
            if let Err(code) = members.observe(&event) {
                report
                    .errors
                    .push(format!("{}:{line_no}: {code}", file.display()));
            }
            run.push(line_no, &event);
            for violation in found {
                // 原始 JSON 阶段已报告的脱敏问题不重复列出。
                if violation.code == "redaction"
                    && report
                        .errors
                        .iter()
                        .any(|e| e.ends_with(&violation.message))
                {
                    continue;
                }
                report
                    .errors
                    .push(format!("{}:{line_no}: {violation}", file.display()));
            }
        }
        if let Some(key) = dataset {
            graphs
                .entry(key)
                .or_default()
                .add(&expected_run_id, &members);
        }
        for (line_no, violation) in run.finish() {
            report
                .errors
                .push(format!("{}:{line_no}: {violation}", file.display()));
        }
        for (source, count) in retired {
            report.notices.push(format!(
                "{}: {count} 条记录属于已退役来源 `{source}`，不计入用量，该 Run 的用量记为缺失；可从原始会话转录重新采集该 Run (retired_source)",
                file.display()
            ));
        }
    }

    // 校验 data/v1 下的 prs/**/*.json 与 tasks/**/*.json
    for graph in graphs.values() {
        if let Err(code) = graph.check() {
            report.errors.push(code.into());
        }
    }
    if let Err(code) = ownership.check() {
        report.errors.push(code.to_owned());
    }
    if let Err(code) = ledger.project() {
        report.errors.push(code.to_owned());
    }
    let mut linked = std::collections::BTreeSet::new();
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
        if crate::store::links::is_source(&file, &raw_val) {
            // Parse the original bytes with deny_unknown_fields at every level.
            // Never forward an unknown field, supplied value or serde diagnostic.
            match crate::store::links::source_key(&mut layout, root, &file, content.as_bytes()) {
                Ok(key) => {
                    linked.insert(key);
                }
                Err(code) => report.errors.push(code.to_owned()),
            }
        } else if is_pr_source(&file, &raw_val) {
            if let Err(violations) = check_raw_public_pr_json(&raw_val) {
                for v in violations {
                    report.errors.push(format!(
                        "{}: PR 记录原始 JSON 脱敏/白名单违规: {v}",
                        file.display()
                    ));
                }
            }
            match parse_pr_source(&mut layout, &file, &content) {
                Ok(record) => {
                    work_items.record(&record.repo);
                    if let Some(violation) = record
                        .task_id
                        .as_deref()
                        .and_then(|task_id| work_items.check(&record.repo, task_id))
                    {
                        report
                            .errors
                            .push(format!("{}: {violation}", file.display()));
                    }
                }
                Err(err) => report.errors.push(err),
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
                        let key = source.key.clone();
                        if let Some(violation) = work_items.check(&key, &rec.task_id) {
                            report
                                .errors
                                .push(format!("{}: {violation}", file.display()));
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
    for key in linked {
        let mut db = crate::store::TelemetryDb::open_in_memory()?;
        if db.load_repo_dir(&repos_dir.join(key)).is_err() {
            report.errors.push("invalid_link_evidence".into());
        } else if let Err(code) = db.validate_links() {
            report.errors.push(code.into());
        }
    }
    work_items.finish(&mut report);

    Ok(report)
}
