//! 按原身份重建一个已结束的 Run：用于从私有上游日志重新采集 ART 不再读取的旧记录。

use std::path::Path;

use agent_run_tracker::config::UserConfig;
use agent_run_tracker::identity::{ArtCliEvent, RecordKey};
use agent_run_tracker::layout::{repo_key, repos_dir, validate_year_month};
use agent_run_tracker::rules::harness_violation;
use agent_run_tracker::run_id::validate_run_id;
use agent_run_tracker::schema::{
    Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
    Provenance, RunRole,
};
use agent_run_tracker::write::{DataRepo, RunOpen, RunRef};
use serde_json::json;

use super::{
    CliError, GlobalOpts, require_utf8_path, resolve_data_repo, resolve_repo_name, run_data_root,
};
use crate::run_end::Outcome;

/// 原 Run 的身份与起点，全部由调用方从原记录逐项给出。
pub(super) struct Identity {
    pub run_id: String,
    pub year_month: String,
    /// At least one: an ended Run links a work item.
    pub task_ids: Vec<String>,
    pub role: RunRole,
    pub harness_id: String,
    pub harness_version: String,
    pub parent_run_id: Option<String>,
    pub base_oid: Option<String>,
    pub started_at_ms: i64,
}

/// 新建 Run 文件并写入原起点与原终态，不读写任何工作树指针。目标文件已存在时拒绝。
pub(super) fn restore(
    cwd: &Path,
    cfg: &UserConfig,
    cli: &GlobalOpts,
    identity: Identity,
    outcome: Outcome,
    ended_at_ms: i64,
) -> Result<(), CliError> {
    let id = identity.run_id.clone();
    if let Some(violation) = harness_violation(&identity.harness_id) {
        return Err(CliError::Validation(violation.to_string()));
    }
    validate_run_id(&id).map_err(CliError::invalid_run_id)?;
    if let Some(parent) = &identity.parent_run_id {
        validate_run_id(parent).map_err(CliError::invalid_run_id)?;
    }
    validate_year_month(&identity.year_month).map_err(CliError::invalid_month)?;
    let root = run_data_root(cwd, &resolve_data_repo(cli.data_repo.as_deref(), cfg)?)?;
    let repo = repo_key(
        &repos_dir(&root),
        &resolve_repo_name(cli.repo.as_deref(), cfg),
    )?;
    super::check_dataset(&root, &repo, &identity.task_ids)?;
    let started = started_event(&identity);
    let (terminal, ended) = outcome.event_at(cli, &id, identity.started_at_ms, ended_at_ms)?;
    let data = DataRepo::new(&root);
    let mut txn = data.begin(
        RunRef {
            repo: &repo,
            month: &identity.year_month,
            run_id: &id,
        },
        RunOpen::Create,
    )?;
    let path = txn.path().to_path_buf();
    if cli.json {
        require_utf8_path(&path, "Run 记录")?;
    }
    let mut events = vec![started];
    events.extend(
        identity
            .task_ids
            .iter()
            .map(|task| super::task_linked(&id, task)),
    );
    events.push(ended);
    txn.stage(&events)?;
    txn.commit()?;
    if cli.json {
        println!(
            "{}",
            json!({
                "ok": true, "run_id": id, "path": path, "status": terminal.status,
                "started_at_ms": identity.started_at_ms, "ended_at_ms": terminal.ended_at_ms,
                "wall_time_ms": terminal.wall_ms,
            })
        );
    } else if !cli.quiet {
        println!(
            "{}",
            msg!(
                cli.lang,
                "restored",
                run = id,
                status = format!("{:?}", terminal.status)
            )
        );
    }
    Ok(())
}

fn started_event(identity: &Identity) -> EventEnvelope {
    EventEnvelope {
        schema_version: EVENT_SCHEMA_VERSION,
        ingest_event_id: RecordKey::ArtCli {
            run: identity.run_id.clone(),
            event: ArtCliEvent::RunStarted,
        }
        .encode(),
        native_event_id: None,
        run_id: identity.run_id.clone(),
        recorded_at_ms: Some(identity.started_at_ms),
        payload: EventPayload::RunStarted {
            parent_run_id: identity.parent_run_id.clone(),
            role: identity.role,
            harness_id: identity.harness_id.clone(),
            harness_version: identity.harness_version.clone(),
            base_oid: identity.base_oid.clone(),
            service_tier: None,
            started_at_ms: identity.started_at_ms,
            provenance: Provenance {
                source: "art_cli".to_string(),
                producer_instance_id: identity.run_id.clone(),
                source_anchor: None,
                metric_mode: MetricMode::Delta,
                scope: MetricScope::RunSelf,
                completeness: Completeness::Complete,
                gap_reason: None,
                adapter_version: env!("CARGO_PKG_VERSION").to_string(),
            },
        },
    }
}
