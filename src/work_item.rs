//! Work items and the repositories that datasets declare for them.
//!
//! A work item is a GitHub issue, or a pull request without one, named
//! `gh:<owner>/<repo>#<number>`. A dataset (the repository key under
//! `data/v1/repos`) records only work items of the repository that
//! `data/v1/datasets.json` declares for it, so the declaration travels with
//! the data repository and every reader checks the same thing. The writer
//! and `art validate` call [`work_item_violation`], the one definition of
//! the rule.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;

use serde::Deserialize;

use crate::identity::{ArtCliEvent, RecordKey};
use crate::rules::Violation;
use crate::schema::{EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, SCHEMA_VERSION};

/// The record that links `task_id` to `run_id`. It carries no time, so
/// linking a work item again writes the same record, which the writer skips.
pub fn task_linked(run_id: &str, task_id: &str) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: RecordKey::ArtCli {
            run: run_id.to_owned(),
            event: ArtCliEvent::TaskLinked {
                task_id: task_id.to_owned(),
            },
        }
        .encode(),
        native_event_id: None,
        run_id: run_id.to_owned(),
        recorded_at_ms: None,
        payload: EventPayload::TaskLinked {
            task_id: task_id.to_owned(),
        },
    }
}

/// The declaration of the datasets of a data repository, from its root.
pub const DATASETS_FILE: &str = "data/v1/datasets.json";

/// A parsed work item ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkItem<'a> {
    /// The repository, as `gh:<owner>/<repo>`.
    pub repository: &'a str,
    pub number: u64,
}

/// Parse `gh:<owner>/<repo>#<number>`: GitHub owner and repository names
/// and a positive number without leading zeros.
pub fn parse_work_item(id: &str) -> Result<WorkItem<'_>, String> {
    let malformed = || {
        format!(
            "工作项 `{id}` 不符合 gh:<owner>/<repo>#<number> 写法，例如 gh:illusion-tech/laneflow#1742"
        )
    };
    let (repository, number) = id.split_once('#').ok_or_else(malformed)?;
    parse_repository(repository).map_err(|_| malformed())?;
    let canonical = !number.is_empty()
        && number.bytes().all(|b| b.is_ascii_digit())
        && !number.starts_with('0');
    let number = canonical
        .then(|| number.parse::<u64>().ok())
        .flatten()
        .ok_or_else(malformed)?;
    Ok(WorkItem { repository, number })
}

/// Check `gh:<owner>/<repo>`.
fn parse_repository(repository: &str) -> Result<(), String> {
    let malformed = || format!("仓库 `{repository}` 不符合 gh:<owner>/<repo> 写法");
    let (owner, name) = repository
        .strip_prefix("gh:")
        .and_then(|rest| rest.split_once('/'))
        .ok_or_else(malformed)?;
    let owner_ok = !owner.is_empty()
        && owner.len() <= 39
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && !owner.starts_with('-')
        && !owner.ends_with('-');
    let name_ok = !name.is_empty()
        && name.len() <= 100
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
        && !matches!(name, "." | "..");
    if owner_ok && name_ok {
        Ok(())
    } else {
        Err(malformed())
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    schema_version: u32,
    datasets: BTreeMap<String, Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    work_items: String,
}

/// The repository that each dataset records work items of.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Datasets(BTreeMap<String, String>);

impl Datasets {
    /// Read the declaration of the data repository at `root`; `None` when
    /// it has none.
    ///
    /// # Errors
    /// Fails when the file exists but cannot be read or is not a valid
    /// declaration.
    pub fn load(root: &Path) -> Result<Option<Self>, String> {
        let path = root.join(DATASETS_FILE);
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text)
                .map(Some)
                .map_err(|err| format!("{}: {err} (invalid_datasets)", path.display())),
            Err(err) if err.kind() == ErrorKind::NotFound => Ok(None),
            Err(err) => Err(format!("读取 {} 失败: {err}", path.display())),
        }
    }

    /// Parse a declaration.
    ///
    /// # Errors
    /// Fails on another shape, another `schema_version`, a dataset key that
    /// is no relative repository key, or a repository that is not
    /// `gh:<owner>/<repo>`.
    pub fn parse(text: &str) -> Result<Self, String> {
        let file: File =
            serde_json::from_str(text).map_err(|err| format!("数据集声明无法解析: {err}"))?;
        if file.schema_version != SCHEMA_VERSION {
            return Err(format!(
                "数据集声明的 schema_version {} 不受支持，当前为 {SCHEMA_VERSION}",
                file.schema_version
            ));
        }
        let mut datasets = BTreeMap::new();
        for (key, entry) in file.datasets {
            if key.is_empty()
                || key.contains(['\\', ':'])
                || key.split('/').any(|part| matches!(part, "" | "." | ".."))
            {
                return Err(format!(
                    "数据集键 `{key}` 须为相对仓库键，例如 demo 或 org/demo"
                ));
            }
            parse_repository(&entry.work_items)?;
            datasets.insert(key, entry.work_items);
        }
        Ok(Self(datasets))
    }

    /// The repository, as `gh:<owner>/<repo>`, that dataset `key` records
    /// work items of.
    pub fn work_items(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }
}

/// Why dataset `key` cannot hold records: the declaration of the data
/// repository does not name the repository of its work items. Every write
/// to a dataset requires it, with or without a work item.
pub fn dataset_violation(datasets: Option<&Datasets>, key: &str) -> Option<Violation> {
    datasets
        .and_then(|d| d.work_items(key))
        .is_none()
        .then(|| Violation {
            code: "dataset_undeclared",
            message: format!(
                "数据集 `{key}` 未在 {DATASETS_FILE} 中声明工作项所属的仓库，例如 {{\"schema_version\": 1, \"datasets\": {{\"{key}\": {{\"work_items\": \"gh:<owner>/<repo>\"}}}}}}"
            ),
        })
}

/// Why `task_id` cannot be a work item of dataset `key`, given the
/// declaration of the data repository.
pub fn work_item_violation(
    datasets: Option<&Datasets>,
    key: &str,
    task_id: &str,
) -> Option<Violation> {
    let item = match parse_work_item(task_id) {
        Ok(item) => item,
        Err(err) => {
            return Some(Violation {
                code: "invalid_work_item",
                message: err,
            });
        }
    };
    let Some(declared) = datasets.and_then(|d| d.work_items(key)) else {
        return dataset_violation(datasets, key);
    };
    (declared != item.repository).then(|| Violation {
        code: "work_item_elsewhere",
        message: format!(
            "工作项 `{task_id}` 不属于数据集 `{key}` 声明的仓库 `{declared}`；其他仓库的工作项不记入该数据集"
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_items_name_a_repository_and_a_number() {
        let item = parse_work_item("gh:illusion-tech/laneflow#1742").unwrap();
        assert_eq!(item.repository, "gh:illusion-tech/laneflow");
        assert_eq!(item.number, 1742);
        assert!(parse_work_item("gh:a/b.c_d-e#1").is_ok());
        for bad in [
            "issue#42",
            "gh:illusion-tech/laneflow",
            "gh:illusion-tech/laneflow#",
            "gh:illusion-tech/laneflow#0",
            "gh:illusion-tech/laneflow#012",
            "gh:illusion-tech/laneflow#1x",
            "gh:illusion-tech#1",
            "gh:-owner/repo#1",
            "gh:owner/../#1",
            "gh:owner/repo/x#1",
            "GH:owner/repo#1",
            "gh:owner/repo#99999999999999999999999",
        ] {
            assert!(parse_work_item(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_dataset_records_work_items_of_its_repository() {
        let datasets = Datasets::parse(
            r#"{"schema_version": 1, "datasets": {"laneflow": {"work_items": "gh:illusion-tech/laneflow"}}}"#,
        )
        .unwrap();
        let check =
            |key: &str, id: &str| work_item_violation(Some(&datasets), key, id).map(|v| v.code);
        assert_eq!(check("laneflow", "gh:illusion-tech/laneflow#1"), None);
        assert_eq!(
            check("laneflow", "gh:illusion-tech/agent-run-tracker#44"),
            Some("work_item_elsewhere")
        );
        // The declared spelling is the only one.
        assert_eq!(
            check("laneflow", "gh:Illusion-Tech/laneflow#1"),
            Some("work_item_elsewhere")
        );
        assert_eq!(
            check("other", "gh:illusion-tech/laneflow#1"),
            Some("dataset_undeclared")
        );
        assert_eq!(check("laneflow", "laneflow#1"), Some("invalid_work_item"));
        assert_eq!(
            work_item_violation(None, "laneflow", "gh:illusion-tech/laneflow#1").map(|v| v.code),
            Some("dataset_undeclared")
        );
    }

    #[test]
    fn declarations_have_one_shape() {
        for bad in [
            r#"{"schema_version": 2, "datasets": {}}"#,
            r#"{"schema_version": 1, "datasets": {"demo": {"work_items": "illusion-tech/laneflow"}}}"#,
            r#"{"schema_version": 1, "datasets": {"demo": {"work_items": "gh:a/b", "x": 1}}}"#,
            r#"{"schema_version": 1, "datasets": {"../demo": {"work_items": "gh:a/b"}}}"#,
            r#"{"schema_version": 1, "datasets": {}, "note": ""}"#,
            r#"{"schema_version": 1}"#,
        ] {
            assert!(Datasets::parse(bad).is_err(), "{bad}");
        }
        assert!(Datasets::parse(r#"{"schema_version": 1, "datasets": {}}"#).is_ok());
    }
}
