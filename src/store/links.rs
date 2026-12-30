//! Explicit, work-item scoped repair and retry evidence. All errors crossing
//! the CLI boundary are static codes. The SQLite copy never owns any facts.
mod project;
mod record;
mod sync;

use super::{ExecuteCached, TelemetryDb};
use crate::layout::{self, ReadLayout, Section, thousand_bucket};
use crate::work_item::{Datasets, parse_work_item, work_item_violation};
use project::Evidence;
pub use project::{Candidate, Subtotal, Totals};
use record::Record;
pub(crate) use record::extends;
pub use record::{Decision, Kind, Revocation, Scope, Source, Verdict};
use rusqlite::OptionalExtension;
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
pub(crate) use sync::check_pr;
pub use sync::{SyncResult, sync_links};

type Result<T> = std::result::Result<T, &'static str>;

fn digest(value: &impl Serialize) -> Result<String> {
    let bytes = serde_json::to_vec(value).map_err(|_| "invalid_links")?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

pub(crate) fn named(file: &Path) -> bool {
    file.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.starts_with("links-") && n.ends_with(".json"))
}

pub(crate) fn is_source(file: &Path, raw: &serde_json::Value) -> bool {
    named(file)
        || ["links", "decisions", "revocations"]
            .iter()
            .any(|k| raw.get(k).is_some())
}

fn path_for(tasks: &Path, task: &str) -> Result<PathBuf> {
    let n = parse_work_item(task).map_err(|_| "invalid_task")?.number;
    Ok(tasks
        .join(thousand_bucket(n))
        .join(format!("links-{n}.json")))
}

/// Check the declared dataset and task before reading or writing link evidence.
/// Returns only static codes so diagnostics never quote the declaration.
pub fn check_link_task(root: &Path, repo: &str, task: &str) -> Result<()> {
    let datasets = Datasets::load(root).map_err(|_| "invalid_dataset")?;
    if work_item_violation(datasets.as_ref(), repo, task).is_some() {
        return Err("wrong_task");
    }
    Ok(())
}

fn read_record(
    layout: &mut ReadLayout<'_>,
    root: &Path,
    file: &Path,
    bytes: &[u8],
) -> Result<Record> {
    let record = Record::stored(bytes)?;
    check_link_task(root, &record.repo, &record.task_id)?;
    let source = layout
        .section(&record.repo, Section::Tasks)
        .map_err(|_| "invalid_links_path")?;
    if record.repo != source.key || file != path_for(&source.path, &record.task_id)? {
        return Err("invalid_links_path");
    }
    Ok(record)
}

pub(crate) fn source_key(
    layout: &mut ReadLayout<'_>,
    root: &Path,
    file: &Path,
    bytes: &[u8],
) -> Result<String> {
    Ok(read_record(layout, root, file, bytes)?.repo)
}

#[derive(Debug, Serialize)]
pub struct Entry {
    pub id: String,
    pub kind: Kind,
    pub run: String,
    pub source: Source,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_run: Option<String>,
    pub scope: &'static str,
    pub request_count: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refs: Option<Vec<String>>,
    pub binding: String,
    pub status: &'static str,
    pub verdict: &'static str,
    pub subtotal: Option<Subtotal>,
    pub decisions: Vec<Decision>,
}

#[derive(Debug, Serialize)]
pub struct Report {
    pub task_id: String,
    pub links: Vec<Entry>,
    pub linked: Option<Totals>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub candidates: Option<Vec<Candidate>>,
}

impl TelemetryDb {
    pub(super) fn index_links(
        &self,
        layout: &mut ReadLayout<'_>,
        repos: &Path,
        key: &str,
        file: &Path,
        bytes: &[u8],
    ) -> Result<()> {
        let record = read_record(
            layout,
            layout::data_root_of(repos).ok_or("invalid_dataset")?,
            file,
            bytes,
        )?;
        if record.repo != key {
            return Ok(());
        }
        self.conn
            .execute_cached(
                "INSERT INTO task_links(task_id,record) VALUES(?1,?2)",
                rusqlite::params![
                    record.task_id,
                    serde_json::to_string(&record).map_err(|_| "invalid_links")?
                ],
            )
            .map_err(|_| "index_links_failed")?;
        Ok(())
    }

    fn link_record(&self, task: &str) -> Result<Option<Record>> {
        let text: Option<String> = self
            .conn
            .query_row(
                "SELECT record FROM task_links WHERE task_id=?1",
                [task],
                |r| r.get(0),
            )
            .optional()
            .map_err(|_| "read_failed")?;
        text.map(|s| Record::stored(s.as_bytes())).transpose()
    }

    pub(super) fn link_totals(&self, task: &str, clock: bool) -> Result<Option<Totals>> {
        let Some(record) = self.link_record(task)? else {
            return Ok(None);
        };
        let evidence = Evidence::read(self, &record, None)?;
        Ok(Some(evidence.summarize(&record, clock)))
    }

    pub(crate) fn validate_links(&self) -> Result<()> {
        self.check_link_records(None)
    }

    // Check the resulting dataset, replacing the edited task rather than
    // counting its old claims as well. This allows a revocation to repair a
    // conflict introduced by merging independently valid files.
    fn check_link_records(&self, replacement: Option<&Record>) -> Result<()> {
        let mut reviews = record::Reviews::new();
        if let Some(record) = replacement {
            record.check_graph(&mut reviews)?;
        }
        let mut stmt = self
            .conn
            .prepare("SELECT record FROM task_links WHERE task_id IS NOT ?1")
            .map_err(|_| "read_failed")?;
        let rows = stmt
            .query_map([replacement.map(|r| r.task_id.as_str())], |r| {
                r.get::<_, String>(0)
            })
            .map_err(|_| "read_failed")?;
        for row in rows {
            let record = Record::stored_with_reviews(
                row.map_err(|_| "read_failed")?.as_bytes(),
                &mut reviews,
            )?;
            // A sync binds its own task in the caller. Unrelated stale measurements
            // remain diagnosable and cannot prevent their individual repair.
            if replacement.is_some() {
                continue;
            }
            let evidence = Evidence::read(self, &record, None)?;
            let revoked = record.revoked();
            for link in record.links.iter().filter(|l| !l.revoked(&revoked)) {
                if Some(evidence.binding(link)?) != link.binding {
                    return Err("stale_selection");
                }
            }
        }
        Ok(())
    }

    /// Inspect stored claims. Only a specific Run expands request identities.
    pub fn report_links(&self, task: &str, focus: Option<&str>, clock: bool) -> Result<Report> {
        parse_work_item(task).map_err(|_| "invalid_task")?;
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|_| "read_failed")?;
        let record = self
            .link_record(task)?
            .unwrap_or_else(|| Record::empty(String::new(), task.to_owned()));
        let evidence = Evidence::read(self, &record, focus)?;
        let linked = (!record.links.is_empty()).then(|| evidence.summarize(&record, clock));
        let revoked = record.revoked();
        let mut links = Vec::new();
        for l in record
            .links
            .iter()
            .filter(|l| focus.is_none_or(|id| id == l.run))
        {
            let decisions: Vec<_> = record
                .decisions
                .iter()
                .filter(|d| d.link_id == l.id)
                .cloned()
                .collect();
            let verdict = match decisions.first() {
                None => "unknown",
                Some(d) if decisions.iter().any(|v| v.result != d.result) => "conflict",
                Some(d) if d.result == Verdict::Accepted => "accepted",
                Some(_) => "rejected",
            };
            let status = if l.revoked(&revoked) {
                "revoked"
            } else if linked.as_ref().is_some_and(|s| s.stale.contains(&l.id)) {
                "stale_selection"
            } else {
                "active"
            };
            let (scope, request_count, refs) = match &l.scope {
                Scope::Run {} => ("run", 0, None),
                Scope::Unmeasured {} => ("unmeasured", 0, None),
                Scope::Requests { refs } => ("requests", refs.len(), focus.map(|_| refs.clone())),
            };
            links.push(Entry {
                id: l.id.clone(),
                kind: l.kind,
                run: l.run.clone(),
                source: l.source.clone(),
                previous_run: l.previous_run.clone(),
                scope,
                request_count,
                refs,
                status,
                verdict,
                subtotal: (status == "active").then(|| evidence.subtotal(l, clock)),
                decisions,
                binding: l.binding.clone().ok_or("unbound_link")?,
            });
        }
        let candidates = focus.map(|id| evidence.candidates(id)).transpose()?;
        tx.commit().map_err(|_| "read_failed")?;
        Ok(Report {
            task_id: task.to_owned(),
            links,
            linked,
            candidates,
        })
    }
}

/// Preserve the exact #103 binding. Outcome updates never change this key.
pub(super) fn request_ref(id: &str, entity: &str) -> String {
    format!(
        "q_{:x}",
        Sha256::digest(format!("art:103:v1\0{id}\0{entity}"))
    )
}

#[derive(Default)]
pub(super) struct MemberLinks {
    // Repair participation survives an unknown or indivisible amount.
    pub repair_runs: std::collections::BTreeSet<String>,
    pub repair_requests: std::collections::BTreeSet<String>,
    pub repairs: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    pub redos: std::collections::BTreeMap<String, std::collections::BTreeSet<String>>,
    pub unresolved: usize,
}

#[derive(Default)]
pub(super) struct Redo {
    pub count: usize,
    pub tokens: Option<u64>,
    pub members: Option<std::collections::BTreeMap<String, u64>>,
}

impl TelemetryDb {
    /// Resolve only unchanged, measurable v1 selections. A whole-Run
    /// subtotal is not evidence of each member of a partial selection.
    pub(super) fn link_members(&self, task: &str) -> Result<MemberLinks> {
        let mut out = MemberLinks::default();
        let Some(record) = self.link_record(task)? else {
            return Ok(out);
        };
        let revoked = record.revoked();
        let evidence = Evidence::read(self, &record, None)?;
        for l in &record.links {
            if revoked.contains(l.id.as_str()) {
                continue;
            }
            if l.kind == Kind::Repair && matches!(evidence.issue(l), None | Some("shared_run")) {
                match &l.scope {
                    Scope::Run {} => {
                        out.repair_runs.insert(l.run.clone());
                    }
                    Scope::Requests { refs } => out.repair_requests.extend(refs.iter().cloned()),
                    Scope::Unmeasured {} => {}
                }
            }
            let Some(keys) = evidence.retry_members(l) else {
                out.unresolved += 1;
                continue;
            };
            for key in keys.into_keys() {
                let by_kind = match l.kind {
                    Kind::Repair => &mut out.repairs,
                    Kind::Retry => &mut out.redos,
                };
                by_kind.entry(key).or_default().insert(l.id.clone());
            }
        }
        Ok(out)
    }

    pub(super) fn redo(&self, task: &str) -> Result<Redo> {
        let Some(record) = self.link_record(task)? else {
            return Ok(Redo::default());
        };
        let revoked = record.revoked();
        let links: Vec<_> = record
            .links
            .iter()
            .filter(|l| l.kind == Kind::Retry && !l.revoked(&revoked))
            .collect();
        if links.is_empty() {
            return Ok(Redo::default());
        }
        let evidence = Evidence::read(self, &record, None)?;
        let mut runs = std::collections::BTreeSet::new();
        let mut members = Some(std::collections::BTreeMap::new());
        for link in links {
            if let Some(keys) = evidence.retry_members(link) {
                if let Some(target) = members.as_mut() {
                    target.extend(keys);
                }
            } else {
                members = None;
            }
            if evidence.issue(link) != Some("stale_selection") {
                runs.insert((&link.previous_run, &link.run));
            }
        }
        Ok(Redo {
            count: runs.len(),
            tokens: evidence.summarize(&record, false).retry.amount.tokens,
            members,
        })
    }
}
