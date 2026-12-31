//! JSONL 事实源写入与本地派生 SQLite（`telemetry.db`）幂等归并查询。

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OptionalExtension, params};
use serde::Serialize;
use serde_json::json;

use crate::adapters::codex::{DESKTOP_SOURCE, desktop_request_identity};
use crate::adapters::mcode::MISSING_REQUEST_END_GAP;
use crate::cache_file;
use crate::catalog::{StreamView, is_damaged};
use crate::copilot::NumericConstraint;
use crate::counter::{Reading, attribute};
use crate::coverage::{RunNode, RunUsage};
use crate::identity::{CLAUDE_TRANSCRIPT, CopilotRecord, DesktopRecord, PublicAnchor, RecordKey};
use crate::layout::{
    ReadLayout, RepoSources, Section, SourceError, is_case_alias, is_pr_source, pr_file_path,
    repo_location, repo_sources, repo_sources_partial,
};
use crate::pricing::{
    BasisCost, CostBasisKey, MissingRateGap, PricelistInfo, PricingGap, ReportedCostBasis,
};
use crate::rules::{Metric, describe, projection_violations};
use crate::schema::{
    Completeness, CostBasis, CounterStreamKey, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload,
    MetricMode, MetricScope, NormalizedUsage, PrSyncRecord, RunStatus, SCHEMA_VERSION,
};
use crate::usage::{self, Bounds, Semantics};

pub mod breakdown;
pub mod compare;
mod details;
pub mod evidence;
pub mod links;
mod measurements;
pub mod members;
mod meter;
pub mod metrics;
pub mod outcomes;
mod reuse;
mod rewrites;
pub mod run_state;
pub mod t3;
mod tool_gaps;
pub use details::{
    ModelEvidence, RunDetail, RunDetails, RunFilter, RunUsageDetail, TokenCounts, TokenEvidence,
};
pub use measurements::RecordKind;
pub use rewrites::{RewriteCandidate, RewriteSummary};
pub use tool_gaps::EndDeclaration;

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
        "{} 第 {line} 行为 schema_version {}，当前仅支持 {EVENT_SCHEMA_VERSION}；{} (unsupported_schema_version)",
        file.display(),
        event.schema_version,
        crate::schema::upgrade_hint(event.schema_version)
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
    for rewrite in &record.commit_rewrites {
        rewrite
            .check_shape()
            .map_err(|err| format!("{}: {err}", file.display()))?;
    }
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
    pub timing: Box<crate::registration::Timing>,
    pub run_id: String,
    /// Immutable end evidence. The flat completeness fields are current.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_declaration: Option<EndDeclaration>,
    /// Root declaration only. This is not attribution of any measurements.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub declared_root_runtime: Option<crate::schema::RootRuntime>,
    /// The work items the Run links, sorted by ID.
    pub task_ids: Vec<String>,
    /// Whether the Run links more than one work item: a report of one of
    /// them lists it whole, and its usage is not split among them.
    pub shared: bool,
    pub role: String,
    pub status: Option<String>,
    pub completeness: Option<String>,
    pub gap_reason: Option<String>,
    pub commit_count: usize,
    pub wall_time_ms: Option<u64>,
}

/// 按 PR 计数，避免同一 PR 的多个提交或 Run 重复计入返工。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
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
    pub metric_coverage: metrics::Coverage,
    pub member_work: members::Report,
    pub outcomes: outcomes::Report,
    #[serde(skip_serializing_if = "evidence::ModelEvidence::is_empty")]
    pub model_evidence: evidence::ModelEvidence,
    pub task_id: String,
    pub total_runs: usize,
    /// Runs that also link other work items. Their usage counts whole here
    /// and in the report of each of those work items.
    pub shared_runs: usize,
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
    /// 完整的 SDK/价目表估算成本（仅纳入未抑制的 Run，绝不含私人实付账单）；证据不能确定完整估算或存在混算口径时为空。
    pub estimated_cost_usd: Option<f64>,
    /// 已观测的估算成本下界；没有任何金额证据或存在混算口径时为空，明确披露为零时为 0。
    pub observed_estimated_cost_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_basis: Option<ReportedCostBasis>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub cost_by_basis: BTreeMap<CostBasisKey, BasisCost>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pricelist_versions: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricelist: Option<PricelistInfo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pricing_gaps: Vec<String>,
    /// 完整的运行级 API 耗时，与单次请求延迟严格分离；
    /// 同一条流有多个读数而上游未说明其关系时为空。
    pub run_api_duration_ms: Option<u64>,
    /// 已观测的运行级 API 耗时下界：每条流取最大的读数，各流相加。
    pub observed_run_api_duration_ms: Option<u64>,
    /// 观测到的逐请求模型调用记录数（仅统计逐请求事件，不把整轮累计快照或运行级汇总算作单次请求）。
    pub single_model_requests: usize,
    /// Distinct observed members and their independent completeness proof.
    pub request_coverage: crate::request_coverage::RequestCounts,
    /// 运行级用量汇总记录数（如 Codex Desktop 的运行用量，不含逐请求证据）。
    pub run_level_usage_summaries: usize,
    /// 累计轮次快照数（`metric_mode = cumulative_snapshot`）。
    pub cumulative_turn_snapshots: usize,
    /// 整轮用量记录数：每轮每个模型一条，不含逐请求证据（如 Claude Code 会话事件）。
    pub turn_usage_records: usize,
    /// 实际模型请求次数是否已知（仅有运行级汇总或累计快照、缺少逐请求证据时为 `false`）。
    pub request_count_known: bool,
    /// 单次模型请求延迟是否已知（仅有运行级 API 耗时时为 `false`）。
    pub request_latency_known: bool,
    /// Requests by canonical model ID and effective effort, as
    /// `model[effort]` (`model::canonical`).
    pub effort_distribution: BTreeMap<String, usize>,
    /// Model IDs of the requests that the model registry does not hold, in
    /// order.
    pub unregistered_models: Vec<String>,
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
    pub request_coverage: crate::request_coverage::RequestCounts,
    pub total_tasks: usize,
    pub pr_rework: PrReworkSummary,
    pub total_runs: usize,
    pub complete_runs: usize,
    /// Runs whose only gaps leave lower bounds: see [`lower_bound_only`].
    pub lower_bound_runs: usize,
    pub failed_or_cancelled_runs: usize,
    pub total_requests: usize,
    pub total_tool_calls: usize,
    pub model_effort_requests: BTreeMap<String, usize>,
    /// Model IDs of the requests that the model registry does not hold
    /// (`model::canonical`), in order.
    pub unregistered_models: Vec<String>,
}

/// 缺口与未解析提交诊断视图（`art report doctor`）。
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DoctorReport {
    pub metric_coverage: metrics::Coverage,
    /// Preserve the evidence behind a changed conclusion, including when
    /// the Run no longer appears under completeness_gaps.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub end_declarations: BTreeMap<String, EndDeclaration>,
    pub member_gaps: members::Gaps,
    #[serde(skip_serializing_if = "evidence::ModelEvidence::is_empty")]
    pub model_evidence: evidence::ModelEvidence,
    pub request_coverage: crate::request_coverage::RequestCounts,
    /// Runs with a gap other than the lower bounds of
    /// [`lower_bound_only`].
    pub completeness_gaps: Vec<CompletenessGap>,
    /// Runs whose only gaps leave their totals lower bounds.
    pub lower_bound_runs: Vec<CompletenessGap>,
    /// Runs without an end that started more than
    /// [`crate::deferred::OPEN_RUN_AFTER_MS`] before the report.
    pub open_runs: Vec<OpenRun>,
    pub unresolved_commits: Vec<UnresolvedCommit>,
    pub missing_rework_rounds: Vec<PrReworkGap>,
    /// Models that requests name and the model registry does not hold, to
    /// register (`docs/registry.md`); in report order.
    pub unregistered_models: Vec<String>,
    pub registry_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pricelist_version: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpriced_models: Vec<String>,
    pub unpriced_missing_timestamp_requests: u64,
    pub unpriced_before_pricelist_requests: u64,
    pub unpriced_missing_rate_requests: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unpriced_missing_rates: Vec<MissingRateGap>,
    pub unpriced_incomplete_usage_requests: u64,
    /// This build compared with the data repository's pinned release
    /// (`crate::pin`); the CLI fills it in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub art_pin: Option<crate::pin::PinCheck>,
}

/// 未采集评审返工轮次的 PR。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PrReworkGap {
    pub repo: String,
    pub pr_number: u64,
    pub task_id: Option<String>,
}

/// Gaps that only make a Run's totals lower bounds: the source cannot prove
/// that it holds every call or tell whose calls a part of its totals is, or
/// the tail of the session was not collected.
const LOWER_BOUND_REASONS: &[&str] = &[
    "codex_compaction_unverified",
    "transcript_unrecorded_calls",
    "otel_delivery_unconfirmed",
    crate::schema::UNSEPARATED_TURN_USAGE,
    crate::pending_state::UNCOLLECTED_TAIL,
];

/// Whether a Run that is not complete misses nothing but lower bounds: it
/// was ended as complete, or as partial with a gap reason, and every reason
/// of its coverage is one of `LOWER_BOUND_REASONS`, or
/// `missing_response_records` beside `uncollected_tail`, which says that the
/// missing responses are only the tail. A Run ended as unknown, or as
/// partial without a reason, has a gap. The reasons are read as recorded:
/// `art run end` checks `uncollected_tail` when it writes it, while
/// `art run restore` copies an earlier declaration.
#[must_use]
pub fn lower_bound_only(
    declared: &str,
    declared_reason: Option<&str>,
    coverage: &str,
    coverage_reason: Option<&str>,
) -> bool {
    let declared_ok = match declared {
        "complete" => true,
        "partial" => declared_reason.is_some_and(|reason| !reason.trim().is_empty()),
        _ => false,
    };
    let reasons: Vec<&str> = coverage_reason
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|reason| !reason.is_empty())
        .collect();
    let tail = reasons.contains(&crate::pending_state::UNCOLLECTED_TAIL);
    coverage != "complete"
        && declared_ok
        && !reasons.is_empty()
        && reasons.iter().all(|reason| {
            LOWER_BOUND_REASONS.contains(reason)
                || (tail && *reason == crate::pending_state::MISSING_RESPONSE_RECORDS)
        })
}

/// A Run that started and never ended.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct OpenRun {
    pub run_id: String,
    pub task_ids: Vec<String>,
    pub started_at_ms: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CompletenessGap {
    pub run_id: String,
    pub task_ids: Vec<String>,
    pub completeness: String,
    pub gap_reason: Option<String>,
    /// The checks that the Claude Code transcript coverage proofs of the
    /// Run do not pass, in order: why it keeps
    /// `transcript_unrecorded_calls`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub coverage_checks: Vec<String>,
}

/// A Run that is not complete, with what it declared.
struct CoverageRow {
    gap: CompletenessGap,
    declared: String,
    declared_reason: Option<String>,
}

impl CoverageRow {
    fn lower_bound_only(&self) -> bool {
        lower_bound_only(
            &self.declared,
            self.declared_reason.as_deref(),
            &self.gap.completeness,
            self.gap.gap_reason.as_deref(),
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct UnresolvedCommit {
    pub run_id: String,
    pub original_oid: String,
    pub pr_number: Option<u64>,
    pub unresolved_reason: Option<String>,
    /// Unsuccessful paths containing this Run's link, separate from its PR attribution.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rewrite_candidates: Vec<RewriteCandidate>,
}

/// 本地派生的 SQLite 索引库（不入 Git，随时可由 JSONL 重建；同时持久化累计计数流基线）。
pub struct TelemetryDb {
    conn: Connection,
    /// Counter streams whose observations changed since the last recompute.
    dirty_streams: HashSet<String>,
    /// Rebuilds recompute every stream once, after all files are loaded.
    defer_recompute: bool,
    // Same dataset root for later incremental meter reconciliation.
    meter_context: Option<PathBuf>,
}

/// SQLite cache layout version, tied to the run event schema.
// Layout 37 keeps hosted turn coverage separate from request measurements.
// Layout 38 replays observed T3 launch coverage and missing ordinals.
// Layout 39 reconciles hosted request gaps and tool retry attribution.
// Layout 40 retains the same ownership checks for subsequent incremental imports.
// Layout 41 rechecks Desktop ownership and withholds unproven CLI prefixes.
// Layout 42 verifies shared response prefixes and planner evidence.
// Layout 43 retains direct tool identities and the strongest observed stage.
// Layout 44 checks original tool identities and results across incremental batches.
// Layout 45 retains guarded Codex tool positions for incremental admission.
// Layout 46 also retains untracked tools, suffix aliases and attempt owners.
// Layout 47 also checks scoped attempts against direct calls at other ordinals.
// Layout 48 also retains native attempt scopes for reverse digest checks.
// Layout 49 separates the original end declaration from current tool gaps.
// Layout 50 replays initial gaps and verifies the sources of scoped results.
// Layout 51 keeps the latest direct compaction count and scoped end identities.
// Layout 52 tracks unenumerated gaps and binds each Desktop usage revision.
// Layout 53 binds registration times and cross-Run handoffs to the original Run starts.
// Layout 54 tracks verified import receipts and samples canonical requests.
// Layout 55 refreshes request timing after Codex meter projection.
// Layout 56 keeps failed rewrite candidates on unresolved commit links.
// Layout 57 stamps a projection with its sources. Versions that add records
// without removing the stamp do not open it.
const CACHE_SCHEMA_VERSION: u32 = 57;

/// The fewest hexadecimal digits by which the cache resolves an abbreviated
/// commit link: Git's shortest default abbreviation.
pub const ABBREVIATED_LINK_MIN: usize = 7;
/// The reason the cache gives an abbreviated commit link that no commit of
/// the PR records resolves.
pub const ABBREVIATED_LINK_UNRESOLVED: &str = "abbreviated_oid: no single PR commit attributed to this Run or to the linked PR starts with it";

/// Whether a recorded `original_oid` may abbreviate a longer one:
/// hexadecimal and shorter than a full SHA-256 name. Forty digits are a full
/// SHA-1 name or an abbreviated SHA-256 one; only a longer OID that starts
/// with them tells which.
fn may_abbreviate(oid: &str) -> bool {
    (1..crate::commit_oid::SHA256_HEX).contains(&oid.len())
        && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

// Keep only scoped, public references in the projection. In particular,
// a snapshot with a different record ID may name the same logical request.
const ADMISSION: &str = "execution_admission";
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Admission {
    ownership: crate::execution::Ownership,
    meters: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    compactions: HashMap<PublicAnchor, String>,
    // A local receipt hides the record from ingested_events too. Keep its
    // owner and claim digests, never the event, path or receipt itself.
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    draft_owners: HashSet<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    draft_claims: HashMap<PublicAnchor, String>,
}
impl Admission {
    fn compaction_request(event: &EventEnvelope) -> bool {
        matches!(&event.payload, EventPayload::RequestCompleted {
            native_message_id: None, provenance, ..
        } if provenance.source == CLAUDE_TRANSCRIPT)
            && matches!(
                RecordKey::decode(&event.ingest_event_id),
                Ok(RecordKey::ClaudeTranscript(
                    crate::identity::TranscriptRecord::CompactRequest(_)
                ))
            )
    }

    fn relevant(event: &EventEnvelope) -> bool {
        matches!(
            event.source(),
            Some(crate::identity::CODEX_CLI | crate::identity::CODEX_DESKTOP)
        ) || matches!(
            &event.payload,
            EventPayload::ToolCallCompleted {
                status: crate::schema::ToolStatus::Pending,
                ..
            }
        ) || Self::compaction_request(event)
            || crate::execution::member(event).is_some()
            || crate::codex_meter::fact(event).is_some()
            || crate::observations::planner::origin(event).is_some()
            || crate::observations::planner::binding(event).is_some()
            || crate::outcomes::fact(event).is_some_and(|fact| {
                fact.is_tool()
                    || matches!(
                        fact,
                        crate::outcomes::Fact::T3Run(_) | crate::outcomes::Fact::CodexTurn { .. }
                    )
            })
    }

    fn claim_compaction(&mut self, run: &str, record: &str) -> Result<(), String> {
        if let Some(digest) = crate::identity::claude_compaction_claim(record)
            && self
                .compactions
                .insert(digest, run.to_owned())
                .is_some_and(|owner| owner != run)
        {
            return Err("record_owned_by_other_run".into());
        }
        Ok(())
    }

    // Layout 55 can already contain direct requests from an older reader.
    // Recover their owners before accepting the first compaction batch.
    fn restore_compactions(&mut self, db: &TelemetryDb) -> Result<(), String> {
        let mut stmt = db
            .conn
            .prepare(
                "SELECT request_id FROM requests WHERE source = ?1 AND native_message_id IS NULL",
            )
            .map_err(|e| e.to_string())?;
        let ids = stmt
            .query_map([CLAUDE_TRANSCRIPT], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?;
        for id in ids {
            if let Some((run, record)) = id.map_err(|e| e.to_string())?.split_once(':') {
                self.claim_compaction(run, record)?;
            }
        }
        Ok(())
    }

    fn claim_keys(event: &EventEnvelope) -> impl Iterator<Item = PublicAnchor> {
        crate::identity::claims(event)
            .into_iter()
            .map(|claim| PublicAnchor::derive("art-draft-claim", &claim.key()))
    }

    /// Called only on the verified original prefix, before any visible file.
    fn reserve_draft(&mut self, event: &EventEnvelope) -> Result<(), String> {
        self.observe_native(event)?;
        self.draft_owners.insert(event.run_id.clone());
        for key in Self::claim_keys(event) {
            if self
                .draft_claims
                .insert(key, event.run_id.clone())
                .is_some_and(|owner| owner != event.run_id)
            {
                return Err("record_owned_by_other_run".into());
            }
        }
        Ok(())
    }

    fn observe(&mut self, event: &EventEnvelope) -> Result<(), String> {
        if self.draft_owners.contains(&event.run_id) {
            return Err("run_is_draft".into());
        }
        self.observe_native(event)?;
        // Even sources without a native ledger can claim a record, message
        // or turn. Only pay for these lookups when drafts are outstanding.
        if !self.draft_claims.is_empty()
            && Self::claim_keys(event).any(|key| self.draft_claims.contains_key(&key))
        {
            return Err("record_owned_by_other_run".into());
        }
        Ok(())
    }

    fn observe_native(&mut self, event: &EventEnvelope) -> Result<(), String> {
        if !Self::relevant(event) {
            return Ok(());
        }
        if Self::compaction_request(event) {
            self.claim_compaction(&event.run_id, &event.ingest_event_id)?;
        }
        self.ownership.observe(event)?;
        for (src, anchor) in crate::execution::meter_anchors(event) {
            if let Some(old) = self.meters.insert(anchor.to_string(), src.to_owned())
                && old != src
            {
                return Err(crate::rules::anchor_source_conflict(&anchor, &old, src).to_string());
            }
        }
        Ok(())
    }

    fn finish(&self, db: &TelemetryDb) -> Result<(), String> {
        self.ownership.check()?;
        db.set_state(
            ADMISSION,
            &serde_json::to_string(self).map_err(|e| e.to_string())?,
        )
    }
}

/// `projection_state` key: why context readings could not all be read.
const UNAVAILABLE_CONTEXT: &str = "unavailable_context";
/// `projection_state` key: why a context record was not used.
const INVALID_CONTEXT: &str = "invalid_context";
/// Present for any draft in this data root. Only same-dataset endpoints
/// can witness edges in the local graph, so the map itself may be empty.
const DRAFT_ENDPOINTS: &str = "draft_delegation_endpoints";
type DraftEndpoints = BTreeMap<String, crate::attribution::Header>;

/// Derived tables, cleared when a business repo is loaded again.
const DERIVED_TABLES: &[&str] = &[
    "codex_meter_facts",
    "settled_usage",
    "codex_cli_threads",
    "codex_meter_rows",
    "execution_observations",
    "member_scopes",
    "member_tasks",
    "member_turns",
    "hosted_members",
    "hosted_turns",
    "t3_runs",
    "ingested_events",
    "projection_state",
    "counter_observations",
    "anchor_evidence",
    "runs",
    "run_tasks",
    "requests",
    "tool_calls",
    "desktop_usage",
    "copilot_primary",
    "copilot_unit_ownership",
    "copilot_aliases",
    "copilot_field_evidence",
    "copilot_request_original",
    "copilot_request_field_conflict",
    "pr_reviews",
    "task_links",
    "commit_links",
    "retired_records",
    "transcript_coverage",
    "transcript_coverage_items",
    "transcript_earlier_calls",
    "transcript_requests",
];

/// Remember a model that the registry does not hold. A record that states
/// no model is no unregistered model.
fn note_unregistered(found: &mut BTreeSet<String>, model: &crate::model::ModelId) {
    if !model.registered && model.id != crate::model::UNKNOWN {
        found.insert(model.id.clone());
    }
}

/// Distinct statements that a projection connection keeps prepared. A load
/// alternates between far more than rusqlite's default of 16.
const PREPARED_STATEMENTS: usize = 128;

/// Projection writes repeat a fixed set of statements for every record.
/// Compiling one again costs more than running it.
trait ExecuteCached {
    /// [`Connection::execute`] with a statement kept for the next call.
    /// `sql` must be one of a fixed set, with all values in `params`.
    fn execute_cached(&self, sql: &str, params: impl rusqlite::Params) -> rusqlite::Result<usize>;
}

impl ExecuteCached for Connection {
    fn execute_cached(&self, sql: &str, params: impl rusqlite::Params) -> rusqlite::Result<usize> {
        self.prepare_cached(sql)?.execute(params)
    }
}

/// Drop every table, index, view and trigger of a cache, leaving an empty
/// schema.
pub(crate) fn drop_schema(conn: &Connection) -> Result<(), rusqlite::Error> {
    let objects: Vec<(String, String)> = conn
        .prepare(
            "SELECT type, name FROM sqlite_master
             WHERE type IN ('table', 'view', 'trigger') AND name NOT LIKE 'sqlite_%'",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (kind, name) in objects {
        let name = name.replace('"', "\"\"");
        conn.execute_batch(&format!(
            "DROP {} IF EXISTS \"{name}\";",
            kind.to_uppercase()
        ))?;
    }
    Ok(())
}

struct CounterObservation {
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
    cost_basis: Option<String>,
    share_json: Option<String>,
}

impl CounterObservation {
    fn reading(&self) -> Reading<'_> {
        Reading {
            id: &self.id,
            run_id: &self.run_id,
            order_ms: self.order_ms,
            fresh: self.fresh,
            usage: &self.usage,
        }
    }
}

/// Which files an opener may turn into a projection cache.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Claim {
    /// Also a database without tables, or one of ART from before the mark.
    /// The caller has chosen the path.
    Any,
    /// Only a new or empty file, or one with the mark. A damaged one stays:
    /// other commands may use it, or may have replaced it since.
    NewOrMarked,
}

impl TelemetryDb {
    /// Open a projection cache. Only ART's own damaged caches may be
    /// removed and rebuilt from the Run files. Foreign files are left alone.
    pub fn open(path: &Path) -> Result<Self, String> {
        Self::open_with(path, Duration::from_secs(5), Claim::Any)
    }

    /// Open a cache whose other users may hold it for at most `patience`.
    fn open_with(path: &Path, patience: Duration, claim: Claim) -> Result<Self, String> {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).map_err(|err| format!("创建数据库目录失败: {err}"))?;
        }
        let attempt = || -> Result<Option<Self>, rusqlite::Error> {
            let mut db = Self {
                conn: Connection::open(path).and_then(|conn| {
                    conn.busy_timeout(patience)?;
                    Ok(conn)
                })?,
                dirty_streams: HashSet::new(),
                defer_recompute: false,
                meter_context: None,
            };
            Ok(db.init_schema(claim, path)?.then_some(db))
        };
        match attempt() {
            Ok(Some(db)) => Ok(db),
            Ok(None) => Err(format!(
                "{} 不是 ART 创建的投影缓存，未作改动",
                path.display()
            )),
            Err(err) if claim == Claim::Any && is_damaged(&err) => {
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

    /// Isolated projection for a single-Run preview. Other Runs may
    /// supply predecessor endpoints but contribute no local work.
    pub fn preview_in(repos: &Path) -> Result<Self, String> {
        let mut db = Self::open_in_memory()?;
        db.meter_context = Some(repos.to_path_buf());
        Ok(db)
    }

    pub fn open_in_memory() -> Result<Self, String> {
        let conn = Connection::open_in_memory().map_err(|err| format!("创建内存库失败: {err}"))?;
        let mut db = Self {
            conn,
            dirty_streams: HashSet::new(),
            defer_recompute: false,
            meter_context: None,
        };
        db.init_schema(Claim::Any, Path::new(""))
            .map_err(|err| format!("初始化 SQLite schema 失败: {err}"))?;
        Ok(db)
    }

    /// Create or reset the cache layout. Returns `false`, changing nothing,
    /// when the database is not a projection cache that ART may reset.
    fn init_schema(&mut self, claim: Claim, path: &Path) -> rusqlite::Result<bool> {
        fn current(conn: &Connection) -> rusqlite::Result<bool> {
            let version: u32 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
            let id: i32 = conn.query_row("PRAGMA application_id", [], |row| row.get(0))?;
            Ok(version == CACHE_SCHEMA_VERSION && id == cache_file::PROJECTION)
        }

        self.conn
            .set_prepared_statement_cache_capacity(PREPARED_STATEMENTS);
        // Reopening a current cache only needs a reader. For a reset, take
        // the writer slot before deciding what we own. Another opener may
        // have finished rebuilding and ingested events while we waited.
        let mut tx = self.conn.transaction()?;
        let mut reset = !current(&tx)?;
        if reset {
            tx.rollback()?;
            tx = self
                .conn
                .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            reset = !current(&tx)?;
        }
        if reset {
            // Under the writer slot, so no other opener creates it now. Never
            // open the file here: closing it again would release the locks
            // of this process on Unix. A new database is empty until it is
            // committed.
            if claim == Claim::NewOrMarked {
                let id: i32 = tx.query_row("PRAGMA application_id", [], |row| row.get(0))?;
                let empty = || fs::metadata(path).is_ok_and(|meta| meta.len() == 0);
                if id != cache_file::PROJECTION && !empty() {
                    return Ok(false);
                }
            }
            if !cache_file::ownership(
                &tx,
                cache_file::PROJECTION,
                &crate::cache_layouts::PROJECTION,
            )?
            .may_reset()
            {
                return Ok(false);
            }
            #[cfg(test)]
            reuse::claimed();
            // The cache is derived: an earlier layout leaves nothing behind,
            // whatever tables, indexes, views or triggers it had.
            drop_schema(&tx)?;
            cache_file::mark(&tx, cache_file::PROJECTION)?;
            tx.pragma_update(None, "user_version", CACHE_SCHEMA_VERSION)?;
        }
        tx.execute_batch(
                "
                CREATE TABLE IF NOT EXISTS ingested_events (
                    ingest_event_id TEXT PRIMARY KEY,
                    replay_digest TEXT
                );
                CREATE TABLE IF NOT EXISTS member_scopes (
                    owner TEXT PRIMARY KEY, changed INTEGER NOT NULL, projection TEXT NOT NULL, timing TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS member_tasks (
                    task_id TEXT NOT NULL, owner TEXT NOT NULL, PRIMARY KEY(task_id,owner)
                );
                CREATE TABLE IF NOT EXISTS member_turns (
                    owner TEXT NOT NULL, ordinal INTEGER NOT NULL, task_id TEXT NOT NULL,
                    PRIMARY KEY(owner,ordinal,task_id)
                );
                CREATE TABLE IF NOT EXISTS t3_runs (
                    owner TEXT NOT NULL, ordinal INTEGER NOT NULL, runtime_id TEXT,
                    measured INTEGER NOT NULL, thread TEXT NOT NULL,
                    first INTEGER NOT NULL, last INTEGER NOT NULL
                );
                CREATE INDEX IF NOT EXISTS t3_runs_owner ON t3_runs(owner, ordinal);
                CREATE TABLE IF NOT EXISTS hosted_turns (
                    owner TEXT NOT NULL, native_turn TEXT NOT NULL, closed INTEGER NOT NULL,
                    compaction TEXT
                );
                CREATE TABLE IF NOT EXISTS hosted_members (
                    entity TEXT PRIMARY KEY,
                    owner TEXT NOT NULL,
                    subject TEXT NOT NULL,
                    record_id TEXT NOT NULL UNIQUE,
                    response TEXT UNIQUE,
                    runtime_id TEXT NOT NULL,
                    agent_ref TEXT NOT NULL,
                    UNIQUE(owner,subject)
                );
                CREATE TABLE IF NOT EXISTS codex_meter_facts (
                    owner TEXT NOT NULL, fact TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_meter_run ON codex_meter_facts(owner);
                CREATE TABLE IF NOT EXISTS settled_usage (entity TEXT PRIMARY KEY);
                CREATE TABLE IF NOT EXISTS codex_meter_rows (entity TEXT PRIMARY KEY, subset_only INTEGER NOT NULL);
                CREATE TABLE IF NOT EXISTS execution_observations (
                    owner TEXT NOT NULL,
                    inventory INTEGER NOT NULL,
                    fact TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_observations_run ON execution_observations(owner, inventory);
                CREATE INDEX IF NOT EXISTS idx_child_history ON execution_observations(owner)
                    WHERE inventory=0 AND json_extract(fact, '$.observation')='codex_child_history';
                -- Records of retired sources: never usage, only a usage gap
                -- of their Run.
                CREATE TABLE IF NOT EXISTS retired_records (
                    ingest_event_id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    source TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_retired_records_run ON retired_records(run_id);
                -- Coverage proofs of Claude Code transcript imports: no
                -- usage, read when the gaps of a Run are derived. The
                -- engine is 1 when every entry point and engine the proof
                -- saw is verified, 0 when one is not and NULL when it saw
                -- none. `calls_known` is 0 for a main proof that could not
                -- tell the calls of its session's compaction log, and
                -- `broken` 1 for a subagent proof of a file that misses
                -- part of its chain.
                CREATE TABLE IF NOT EXISTS transcript_coverage (
                    ingest_event_id TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    source_anchor TEXT NOT NULL,
                    file TEXT NOT NULL,
                    agent TEXT,
                    since_ms INTEGER,
                    until_ms INTEGER,
                    cutoff INTEGER NOT NULL,
                    replaces_until_ms INTEGER,
                    after_cutoff INTEGER NOT NULL,
                    published INTEGER NOT NULL,
                    pending INTEGER NOT NULL,
                    unanswered INTEGER NOT NULL,
                    unrooted INTEGER NOT NULL,
                    open_launches INTEGER NOT NULL,
                    calls_known INTEGER NOT NULL,
                    broken INTEGER NOT NULL,
                    continues INTEGER NOT NULL,
                    engine_verified INTEGER
                );
                CREATE INDEX IF NOT EXISTS idx_transcript_coverage_run
                    ON transcript_coverage(run_id, file);
                -- The digests a proof lists: its `request` records; the
                -- `launched` subagents, their `launch`es, the end of each
                -- `finished` launch, the `boundary` segments and the
                -- compaction calls it `saw` of a main transcript; the
                -- `final` reply of each launch of a subagent file; the
                -- `compaction` segments of a log with the number of calls
                -- of each, and each `call`.
                CREATE TABLE IF NOT EXISTS transcript_coverage_items (
                    ingest_event_id TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    digest TEXT NOT NULL,
                    calls INTEGER NOT NULL,
                    PRIMARY KEY (ingest_event_id, kind, digest)
                );
                CREATE INDEX IF NOT EXISTS idx_transcript_coverage_items_digest
                    ON transcript_coverage_items(kind, digest);
                -- The compaction calls that a main proof saw before its
                -- selection, for the segments of its boundaries.
                CREATE TABLE IF NOT EXISTS transcript_earlier_calls (
                    ingest_event_id TEXT NOT NULL,
                    call TEXT NOT NULL,
                    segment TEXT NOT NULL,
                    sent_at_ms INTEGER NOT NULL,
                    answered INTEGER NOT NULL,
                    PRIMARY KEY (ingest_event_id, call)
                );
                -- The `req_` digest of each Claude Code transcript request's
                -- identity, as coverage proofs list them.
                CREATE TABLE IF NOT EXISTS transcript_requests (
                    request_id TEXT PRIMARY KEY,
                    digest TEXT NOT NULL
                );
                -- Facts about the projection itself that change its output,
                -- kept here so that they commit and roll back with it.
                CREATE TABLE IF NOT EXISTS projection_state (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                CREATE TABLE IF NOT EXISTS codex_cli_threads (
                    anchor TEXT PRIMARY KEY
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
                    cost_basis TEXT,
                    share_json TEXT
                );
                CREATE INDEX IF NOT EXISTS counter_observations_by_stream
                    ON counter_observations (stream_key_json);
                CREATE INDEX IF NOT EXISTS counter_observations_by_run
                    ON counter_observations (run_id, fresh);
                CREATE TABLE IF NOT EXISTS anchor_evidence (
                    run_id TEXT NOT NULL,
                    record_id TEXT NOT NULL,
                    source_anchor TEXT NOT NULL,
                    PRIMARY KEY (run_id, record_id)
                );
                CREATE TABLE IF NOT EXISTS runs (
                    run_id TEXT PRIMARY KEY,
                    parent_run_id TEXT,
                    role TEXT NOT NULL,
                    harness_id TEXT NOT NULL,
                    harness_version TEXT NOT NULL,
                    root_runtime_id TEXT,
                    root_runtime_version TEXT,
                    status TEXT,
                    started_at_ms INTEGER,
                    ended_at_ms INTEGER,
                    run_wall_time_ms INTEGER,
                    known_wait_time_ms INTEGER,
                    completeness TEXT,
                    gap_reason TEXT,
                    current_reason TEXT,
                    end_tool_gaps TEXT,
                    hosted_tool_gaps TEXT
                );
                -- The work items each Run links; a Run may link several.
                CREATE TABLE IF NOT EXISTS run_tasks (
                    run_id TEXT NOT NULL,
                    task_id TEXT NOT NULL,
                    PRIMARY KEY (run_id, task_id)
                );
                CREATE INDEX IF NOT EXISTS run_tasks_by_task ON run_tasks (task_id);
                CREATE TABLE IF NOT EXISTS requests (
                    request_id TEXT PRIMARY KEY,
                    native_bounds TEXT,
                    run_id TEXT NOT NULL,
                    native_message_id TEXT,
                    source TEXT NOT NULL DEFAULT '',
                    source_anchor TEXT,
                    -- The canonical Copilot call digest when the request is
                    -- one. Indexed so field refinement reads only the calls
                    -- a batch touched instead of scanning every request.
                    call_digest TEXT,
                    -- The model name as upstream wrote it: reports derive
                    -- the canonical ID (`model::canonical`), so a change of
                    -- those rules needs no rebuild.
                    raw_model_id TEXT NOT NULL,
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
                    cost_basis TEXT,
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
                    started_at_ms INTEGER,
                    recorded_at_ms INTEGER,
                    ended_at_ms INTEGER,
                    metadata_revision INTEGER NOT NULL DEFAULT 0
                );
                CREATE INDEX IF NOT EXISTS requests_by_run ON requests (run_id);
                CREATE INDEX IF NOT EXISTS requests_by_call_digest
                    ON requests (call_digest);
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
                    request_id TEXT,
                    desktop_stage INTEGER
                );
                CREATE TABLE IF NOT EXISTS desktop_usage (
                    run_id TEXT NOT NULL,
                    source_anchor TEXT NOT NULL,
                    revision INTEGER NOT NULL,
                    has_summary INTEGER NOT NULL,
                    -- NULL means an older writer knew of a gap but could not enumerate it.
                    missing_compactions INTEGER,
                    completeness TEXT NOT NULL,
                    gap_reason TEXT,
                    input_tokens INTEGER,
                    cache_read_input_tokens INTEGER,
                    cache_write_input_tokens INTEGER,
                    output_tokens INTEGER,
                    reasoning_output_tokens INTEGER,
                    PRIMARY KEY (run_id, source_anchor)
                );
                CREATE TABLE IF NOT EXISTS copilot_primary (
                    source_anchor TEXT PRIMARY KEY,
                    run_id TEXT NOT NULL,
                    primary_meter TEXT NOT NULL,
                    key_scheme TEXT NOT NULL,
                    ingest_event_id TEXT NOT NULL UNIQUE
                );
                CREATE TABLE IF NOT EXISTS copilot_unit_ownership (
                    source_anchor TEXT NOT NULL,
                    unit_digest TEXT NOT NULL,
                    unit_kind TEXT NOT NULL,
                    run_id TEXT NOT NULL,
                    ingest_event_id TEXT NOT NULL UNIQUE,
                    PRIMARY KEY (source_anchor, unit_digest)
                );
                CREATE TABLE IF NOT EXISTS copilot_aliases (
                    source_anchor TEXT NOT NULL,
                    alias_digest TEXT NOT NULL,
                    alias_namespace TEXT NOT NULL,
                    call_digest TEXT NOT NULL,
                    run_id TEXT NOT NULL,
                    ingest_event_id TEXT NOT NULL UNIQUE,
                    PRIMARY KEY (source_anchor, alias_digest)
                );
                CREATE TABLE IF NOT EXISTS copilot_field_evidence (
                    source_anchor TEXT NOT NULL,
                    call_digest TEXT NOT NULL,
                    evidence_digest TEXT NOT NULL,
                    field TEXT NOT NULL,
                    lower_bound INTEGER,
                    exact INTEGER,
                    text_value TEXT,
                    run_id TEXT NOT NULL,
                    ingest_event_id TEXT NOT NULL UNIQUE,
                    PRIMARY KEY (source_anchor, call_digest, evidence_digest)
                );
                -- The usage a request stated when it was first written.
                -- Refinement recomputes from this immutable row, never from
                -- the already-refined projection, so an incremental import
                -- and a rebuild of the same JSONL produce the same result.
                -- Both the disclosed exact values and the observed lower
                -- bounds are kept: an observed lower bound is evidence about
                -- a field the record did not state exactly.
                CREATE TABLE IF NOT EXISTS copilot_request_original (
                    run_id TEXT NOT NULL,
                    request_id TEXT NOT NULL,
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
                    PRIMARY KEY (run_id, request_id)
                );
                -- A field whose disclosed evidence is irreconcilable. The
                -- state is durable: a later batch must not restore an exact
                -- value that an earlier batch proved contradictory.
                CREATE TABLE IF NOT EXISTS copilot_request_field_conflict (
                    run_id TEXT NOT NULL,
                    request_id TEXT NOT NULL,
                    field TEXT NOT NULL,
                    PRIMARY KEY (run_id, request_id, field)
                );
                CREATE TABLE IF NOT EXISTS task_links (
                    task_id TEXT PRIMARY KEY,
                    record TEXT NOT NULL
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
                    rewrite_candidates TEXT,
                    PRIMARY KEY (run_id, original_oid)
                );
                CREATE TEMP VIEW IF NOT EXISTS projected_requests AS
                    SELECT r.request_id, r.run_id, r.native_message_id, r.source, r.raw_model_id,
                           r.effective_effort, r.scope, r.metric_mode, r.completeness,
                           r.gap_reason, r.missing_initial_baseline, r.request_latency_ms,
                           r.run_api_duration_ms, r.cost_usd, r.input_tokens, r.cache_read_input_tokens,
                           r.cache_write_input_tokens, r.output_tokens, r.reasoning_output_tokens,
                           r.source_anchor, r.lo_input_tokens, r.lo_cache_read_input_tokens,
                           r.lo_cache_write_input_tokens, r.lo_output_tokens,
                           r.lo_reasoning_output_tokens, r.ended_at_ms,
                           r.lo_cost_usd, r.cost_share_nanos, r.cost_share_after,
                           r.uncached_input_tokens, r.lo_uncached_input_tokens,
                           r.cost_basis, r.started_at_ms, r.recorded_at_ms, r.native_bounds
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
                           NULL, NULL, NULL, NULL, NULL,
                           NULL, NULL, NULL, NULL
                    FROM desktop_usage WHERE has_summary;
                -- The proofs of one file and selection in a Run, merged:
                -- the files only grow, so what any import showed holds. A
                -- launch keeps its number and its end, so a later launch
                -- never withdraws what an earlier one showed. What can
                -- still change, the pending requests, the launches still
                -- running and whether the compaction log could be read,
                -- comes from the latest import: the one that saw the most
                -- units and published the most of them; of two such, one
                -- that could read the log, and then one that saw a launch
                -- still running; a proof at a deferred Run's cutoff, read
                -- once the session had stopped, or of a later import of the
                -- same range (`after_cutoff`), before any other. The end of
                -- the range was over by then, so whichever of these could
                -- tell the compaction calls tells them all. A subagent proof of a file that misses part of its chain
                -- proves its requests, nothing more: no end, no
                -- continuation, no selection.
                -- `art run finalize` closes each range of a deferred Run at
                -- the Run's cutoff, and its proofs (`cutoff`) name the range
                -- each replaces: the same file, session and lower bound in
                -- the Run, with the upper bound it was imported with
                -- (`replaces_until_ms`, null for none). A replaced proof
                -- still lists the requests it published, which the Run
                -- holds; everything else it says of its range, what was
                -- pending or running and the launches, ends, boundaries and
                -- calls it saw, past the cutoff too, gives way to the proof
                -- at the cutoff. A later import of the closed range, even
                -- with the bound that range had, is not replaced: it read
                -- the range again. Any other range stays as it is.
                CREATE TEMP VIEW IF NOT EXISTS transcript_current AS
                    SELECT c.*, (c.cutoff = 0 AND c.after_cutoff = 0 AND EXISTS (
                        SELECT 1 FROM transcript_coverage k
                        WHERE k.cutoff = 1 AND k.run_id = c.run_id
                          AND k.source_anchor = c.source_anchor AND k.file = c.file
                          AND k.agent IS c.agent AND k.since_ms IS c.since_ms
                          AND k.replaces_until_ms IS c.until_ms
                    )) AS replaced
                    FROM transcript_coverage c;
                CREATE TEMP VIEW IF NOT EXISTS transcript_decisive AS
                    SELECT run_id, source_anchor, file, agent, since_ms, until_ms,
                           MAX(CASE WHEN pick = 1 THEN pending END) AS pending,
                           MAX(CASE WHEN pick = 1 THEN open_launches END) AS open,
                           COALESCE(
                               MAX(CASE WHEN cutoff OR after_cutoff THEN calls_known END),
                               MAX(CASE WHEN pick = 1 THEN calls_known END)
                           ) AS calls_known,
                           MAX(published) AS published,
                           MAX(unanswered) AS unanswered,
                           MAX(unrooted) AS unrooted,
                           MAX(broken = 0) AS sound,
                           MAX(CASE WHEN broken = 0 THEN continues ELSE 0 END) AS continues,
                           -- Verified only when no proof saw an unverified
                           -- engine and none with requests saw none.
                           CASE
                               WHEN COALESCE(SUM(engine_verified = 0), 0) > 0
                                 OR COALESCE(SUM(published > 0 AND engine_verified IS NULL), 0) > 0
                                   THEN 0
                               WHEN MAX(engine_verified) = 1 THEN 1
                           END AS engine_verified
                    FROM (
                        SELECT c.*, ROW_NUMBER() OVER (
                            PARTITION BY run_id, source_anchor, file, agent, since_ms, until_ms
                            ORDER BY (cutoff OR after_cutoff) DESC,
                                     published + pending DESC, published DESC, calls_known DESC, open_launches DESC, pending DESC
                        ) AS pick
                        FROM transcript_current c
                        WHERE NOT c.replaced
                    )
                    GROUP BY run_id, source_anchor, file, agent, since_ms, until_ms;
                -- Every digest that any proof of a file and selection lists,
                -- but the ends that a subagent file missing part of its
                -- chain states, and of a replaced proof all but its
                -- requests.
                CREATE TEMP VIEW IF NOT EXISTS transcript_items AS
                    SELECT DISTINCT c.run_id, c.source_anchor, c.file, c.agent,
                           c.since_ms, c.until_ms, i.kind, i.digest
                    FROM transcript_current c
                    JOIN transcript_coverage_items i ON i.ingest_event_id = c.ingest_event_id
                    WHERE NOT (i.kind = 'final' AND c.broken = 1)
                      AND (NOT c.replaced OR i.kind = 'request');
                -- The checks of a Run with Claude Code transcript requests
                -- that its coverage proofs do not pass
                -- (`docs/sources/claude_code_transcript.md`, report rule).
                CREATE TEMP VIEW IF NOT EXISTS transcript_checks AS
                    WITH anchors AS (
                        SELECT DISTINCT run_id, source_anchor FROM projected_requests
                        WHERE source = 'claude_code_transcript'
                    ),
                    -- Only the proofs of a session whose requests the Run
                    -- holds: a fork's file names its parent session too.
                    proofs AS (
                        SELECT d.* FROM transcript_decisive d
                        JOIN anchors a ON a.run_id = d.run_id AND a.source_anchor = d.source_anchor
                    ),
                    main AS (SELECT * FROM proofs WHERE file = 'main'),
                    -- The calls that a main proof of the Run saw before its
                    -- selection. The time a call was sent tells whether a
                    -- main selection of the Run (`own`) or of any Run
                    -- (`covered`) holds it after all, whatever the import of
                    -- that selection could read of the log.
                    earlier AS (
                        SELECT c.run_id, c.source_anchor, c.replaced, e.call, e.segment, e.answered,
                               EXISTS (
                                 SELECT 1 FROM main m
                                 WHERE m.source_anchor = c.source_anchor
                                   AND e.sent_at_ms >= COALESCE(m.since_ms, e.sent_at_ms)
                                   AND e.sent_at_ms <= COALESCE(m.until_ms, e.sent_at_ms)
                               ) AS covered,
                               EXISTS (
                                 SELECT 1 FROM main m
                                 WHERE m.source_anchor = c.source_anchor AND m.run_id = c.run_id
                                   AND e.sent_at_ms >= COALESCE(m.since_ms, e.sent_at_ms)
                                   AND e.sent_at_ms <= COALESCE(m.until_ms, e.sent_at_ms)
                               ) AS own
                        FROM transcript_current c
                        JOIN transcript_earlier_calls e ON e.ingest_event_id = c.ingest_event_id
                        JOIN anchors a ON a.run_id = c.run_id AND a.source_anchor = c.source_anchor
                    )
                    -- Every session of the Run's requests has a proof of
                    -- its main transcript in the Run.
                    SELECT a.run_id, 'coverage_proof_missing' AS check_name FROM anchors a
                    WHERE a.source_anchor IS NULL OR NOT EXISTS (
                        SELECT 1 FROM main m
                        WHERE m.run_id = a.run_id AND m.source_anchor = a.source_anchor
                    )
                    UNION
                    -- Every selection was imported whole, nothing pending,
                    -- in any session: one whose requests are all pending
                    -- has none in the Run yet.
                    SELECT run_id, 'selection_pending' FROM transcript_decisive WHERE pending > 0
                    UNION
                    -- Each transcript request of the Run is one that a
                    -- proof of the Run lists for its session.
                    SELECT r.run_id, 'requests_unproven' FROM projected_requests r
                    LEFT JOIN transcript_requests t ON t.request_id = r.request_id
                    WHERE r.source = 'claude_code_transcript' AND NOT EXISTS (
                        SELECT 1 FROM transcript_items i
                        WHERE i.run_id = r.run_id AND i.source_anchor = r.source_anchor
                          AND i.kind = 'request' AND i.digest = t.digest
                    )
                    UNION
                    SELECT run_id, 'unanswered_attempt' FROM main WHERE unanswered > 0
                    UNION
                    -- No launch of the Run's requests is still running
                    -- without a result that names its subagent.
                    SELECT run_id, 'subagent_unproven' FROM main WHERE open > 0
                    UNION
                    -- Each subagent that the Run's requests launched has its
                    -- whole file imported into the Run with the same
                    -- selection.
                    SELECT l.run_id, 'subagent_unproven' FROM transcript_items l
                    JOIN anchors a ON a.run_id = l.run_id AND a.source_anchor = l.source_anchor
                    WHERE l.file = 'main' AND l.kind = 'launched'
                      AND NOT EXISTS (
                        SELECT 1 FROM transcript_decisive s
                        WHERE s.file = 'subagent' AND s.run_id = l.run_id
                          AND s.source_anchor = l.source_anchor AND s.agent = l.digest
                          AND s.since_ms IS l.since_ms AND s.until_ms IS l.until_ms
                          AND s.sound = 1
                      )
                    UNION
                    -- Each launch of the Run's requests finished.
                    SELECT l.run_id, 'subagent_unproven' FROM transcript_items l
                    JOIN anchors a ON a.run_id = l.run_id AND a.source_anchor = l.source_anchor
                    WHERE l.file = 'main' AND l.kind IN ('launch', 'finished')
                    GROUP BY l.run_id, l.source_anchor, l.since_ms, l.until_ms
                    HAVING SUM(l.kind = 'launch') > SUM(l.kind = 'finished')
                    UNION
                    -- The end of each launch is a reply imported from the
                    -- subagent's file into the Run with the same selection;
                    -- or, when that file goes on past the selection's upper
                    -- bound, into any Run.
                    SELECT f.run_id, 'subagent_unproven' FROM transcript_items f
                    JOIN anchors a ON a.run_id = f.run_id AND a.source_anchor = f.source_anchor
                    WHERE f.file = 'main' AND f.kind = 'finished'
                      AND NOT EXISTS (
                        SELECT 1 FROM transcript_items r
                        WHERE r.file = 'subagent' AND r.kind = 'final'
                          AND r.source_anchor = f.source_anchor AND r.digest = f.digest
                          AND (
                            (r.run_id = f.run_id
                             AND r.since_ms IS f.since_ms AND r.until_ms IS f.until_ms)
                            OR EXISTS (
                              SELECT 1 FROM transcript_decisive s
                              WHERE s.file = 'subagent' AND s.run_id = f.run_id
                                AND s.source_anchor = f.source_anchor AND s.agent = r.agent
                                AND s.since_ms IS f.since_ms AND s.until_ms IS f.until_ms
                                AND s.continues = 1
                            )
                          )
                      )
                    UNION
                    -- Each session's compaction log was read where the
                    -- harness writes it, and each call of it that starts in
                    -- a selection of the Run is imported into the Run.
                    SELECT run_id, 'compaction_unproven' FROM main WHERE calls_known = 0
                    UNION
                    SELECT c.run_id, 'compaction_unproven' FROM transcript_items c
                    JOIN anchors a ON a.run_id = c.run_id AND a.source_anchor = c.source_anchor
                    WHERE c.file = 'main' AND c.kind = 'saw'
                      AND NOT EXISTS (
                        SELECT 1 FROM transcript_items p
                        WHERE p.file = 'compaction' AND p.kind = 'call'
                          AND p.run_id = c.run_id AND p.source_anchor = c.source_anchor
                          AND p.digest = c.digest
                      )
                    UNION
                    -- So is each call that a proof of the Run saw before its
                    -- own selection, when another selection of the Run
                    -- covers it.
                    SELECT e.run_id, 'compaction_unproven' FROM earlier e
                    WHERE e.own
                      AND NOT EXISTS (
                        SELECT 1 FROM transcript_items p
                        WHERE p.file = 'compaction' AND p.kind = 'call'
                          AND p.run_id = e.run_id AND p.source_anchor = e.source_anchor
                          AND p.digest = e.call
                      )
                    UNION
                    -- Each boundary in the Run's range pairs with an answered
                    -- compaction call of its session, imported into any Run:
                    -- a precomputed call can start in an earlier range. Or
                    -- a proof of the Run saw its call before the selection,
                    -- and no selection of any Run covers an answered call for
                    -- the segment: it is no Run's work, so none has to hold
                    -- it. A call without an answer closed no compaction. The
                    -- Run that covers it accounts for it, not the boundary's.
                    SELECT b.run_id, 'compaction_unmatched' FROM transcript_items b
                    JOIN anchors a ON a.run_id = b.run_id AND a.source_anchor = b.source_anchor
                    WHERE b.file = 'main' AND b.kind = 'boundary'
                      AND NOT EXISTS (
                        SELECT 1 FROM transcript_items c
                        WHERE c.file = 'compaction' AND c.kind = 'compaction'
                          AND c.source_anchor = b.source_anchor AND c.digest = b.digest
                      )
                      AND (
                        NOT EXISTS (
                          SELECT 1 FROM earlier e
                          WHERE e.run_id = b.run_id AND e.source_anchor = b.source_anchor
                            AND e.segment = b.digest AND NOT e.replaced
                        )
                        OR EXISTS (
                          SELECT 1 FROM earlier e
                          WHERE e.run_id = b.run_id AND e.source_anchor = b.source_anchor
                            AND e.segment = b.digest AND e.covered AND e.answered
                        )
                      )
                    UNION
                    SELECT run_id, 'compaction_unmatched' FROM main WHERE unrooted > 0
                    UNION
                    -- Every main proof with requests saw only entry points
                    -- and engines that a measurement verified, and the Run
                    -- saw at least one.
                    SELECT run_id, 'engine_unverified' FROM main
                    WHERE published > 0 AND engine_verified IS NOT 1
                    UNION
                    SELECT run_id, 'engine_unverified' FROM main
                    GROUP BY run_id
                    HAVING COALESCE(MAX(engine_verified = 1), 0) = 0;
                -- Older CLI identities are blinded in a separate namespace.
                -- On a shared task retain the direct Desktop measurement and
                -- keep the unpaired CLI readings out of the additive report.
                -- A verified process meter and a hosted member carry their
                -- own cross-source claims, including the CLI identity.
                CREATE TEMP VIEW IF NOT EXISTS unpaired_codex AS
                    SELECT c.run_id, c.request_id FROM requests c
                    WHERE c.source='codex_cli_jsonl'
                      AND NOT EXISTS (SELECT 1 FROM codex_cli_threads WHERE anchor=c.source_anchor)
                      AND NOT EXISTS (SELECT 1 FROM codex_meter_rows WHERE entity=c.request_id)
                      AND EXISTS (
                        SELECT 1 FROM projected_requests d
                        WHERE d.source='codex_desktop_jsonl'
                          AND NOT EXISTS (SELECT 1 FROM hosted_members WHERE entity=d.request_id)
                          AND NOT EXISTS (SELECT 1 FROM codex_meter_rows WHERE entity=d.request_id)
                          AND (d.run_id=c.run_id OR EXISTS (
                              SELECT 1 FROM run_tasks a JOIN run_tasks b USING(task_id)
                              WHERE a.run_id=c.run_id AND b.run_id=d.run_id
                          ))
                      );
                CREATE TEMP VIEW IF NOT EXISTS member_turn_gaps AS
                    WITH linked AS (
                        SELECT t.task_id,x.thread,x.ordinal,x.first,x.last,x.measured
                        FROM t3_runs x JOIN member_turns t USING(owner,ordinal) WHERE x.measured
                        UNION ALL
                        SELECT t.task_id,x.thread,x.ordinal,x.first,x.last,0
                        FROM t3_runs x JOIN run_tasks t ON t.run_id=x.owner
                        WHERE NOT x.measured AND (x.first!=x.last OR NOT EXISTS(
                            SELECT 1 FROM t3_runs y WHERE y.owner=x.owner
                            AND y.ordinal=x.ordinal AND y.measured
                        ))
                    ), spans AS (
                        SELECT task_id,thread,MIN(first) lo,MAX(last) hi
                        FROM linked GROUP BY task_id,thread
                    )
                    SELECT s.task_id,s.thread FROM spans s
                    LEFT JOIN t3_runs k ON k.thread=s.thread AND k.measured AND k.ordinal BETWEEN s.lo AND s.hi
                    AND (EXISTS(SELECT 1 FROM member_turns v WHERE v.owner=k.owner AND v.ordinal=k.ordinal AND v.task_id=s.task_id)
                        OR NOT EXISTS(SELECT 1 FROM linked e WHERE e.task_id=s.task_id AND e.thread=s.thread
                                     AND k.ordinal BETWEEN e.first AND e.last))
                    GROUP BY s.task_id,s.thread,s.lo,s.hi
                    HAVING s.hi-s.lo+1 != COUNT(DISTINCT k.ordinal);
                -- Repeated snapshots can name the same missing response. Only
                -- a receipt from the same owner can settle that identity.
                CREATE TEMP VIEW IF NOT EXISTS missing_hosted_compactions AS
                    WITH markers AS (
                        SELECT owner, compaction FROM hosted_turns WHERE compaction IS NOT NULL
                        UNION ALL
                        SELECT e.owner, c.value FROM execution_observations e,
                            json_each(e.fact, '$.compactions') c
                        WHERE e.inventory=0 AND json_extract(e.fact, '$.observation')='codex_child_history'
                    )
                    SELECT t.owner, COUNT(DISTINCT t.compaction) AS missing
                    FROM markers t
                    WHERE NOT EXISTS (
                        SELECT 1 FROM hosted_members m WHERE m.response=t.compaction AND m.owner=t.owner
                    ) GROUP BY t.owner;
                CREATE TEMP VIEW IF NOT EXISTS common_run_gaps AS
                        SELECT run_id, 'ambiguous_usage_overlap' AS reason, request_id
                        FROM unpaired_codex
                        UNION ALL
                        SELECT run_id, reason, request_id FROM (
                            SELECT run_id, request_id,
                                CASE WHEN settled.entity IS NOT NULL THEN
                                    NULLIF(trim(replace(replace(',' || gap_reason || ',', ',missing_usage,', ','), ',missing_terminal_usage,', ','), ','), '')
                                ELSE COALESCE(gap_reason, 'request_' || completeness) END AS reason
                            FROM projected_requests
                            LEFT JOIN settled_usage settled ON settled.entity=request_id
                            WHERE completeness != 'complete'
                        ) WHERE reason IS NOT NULL
                        UNION ALL
                        -- An explicitly observed launch can be filled later. A jump
                        -- between snapshots also leaves a gap until every turn arrives.
                        SELECT DISTINCT g.owner, 'missing_t3_turn', NULL FROM t3_runs g
                        WHERE NOT g.measured AND NOT EXISTS (
                            SELECT 1 FROM t3_runs x WHERE x.thread=g.thread AND x.ordinal=g.ordinal AND x.measured
                            AND (x.owner=g.owner OR EXISTS (
                              SELECT 1 FROM run_tasks a JOIN run_tasks b USING(task_id)
                              WHERE a.run_id=g.owner AND b.run_id=x.owner
                            ))
                        )
                        UNION ALL
                        SELECT DISTINCT r.owner, 'missing_t3_turn', NULL FROM t3_runs r
                        JOIN run_tasks t ON t.run_id=r.owner
                        JOIN (
                            -- Between independent imports another work item can
                            -- own a measured launch. Never borrow its tokens, or
                            -- let it satisfy an explicitly requested task range.
                            WITH linked AS (
                                SELECT a.task_id, x.thread, x.ordinal, x.measured,
                                       x.first, x.last
                                FROM t3_runs x JOIN run_tasks a ON a.run_id=x.owner
                            ), spans AS (
                                SELECT task_id, thread, MIN(first) AS lo, MAX(last) AS hi
                                FROM linked GROUP BY task_id, thread
                            )
                            SELECT s.task_id,s.thread FROM spans s
                            JOIN linked k ON k.thread=s.thread AND k.ordinal BETWEEN s.lo AND s.hi
                            WHERE k.measured AND (k.task_id=s.task_id OR NOT EXISTS (
                                SELECT 1 FROM linked e WHERE e.thread=s.thread
                                AND e.task_id=s.task_id AND k.ordinal BETWEEN e.first AND e.last
                            ))
                            GROUP BY s.task_id,s.thread,s.lo,s.hi
                            HAVING s.hi-s.lo+1 != COUNT(DISTINCT k.ordinal)
                        ) missing ON missing.task_id=t.task_id AND missing.thread=r.thread
                        UNION ALL
                        SELECT DISTINCT owner, 'partial_t3_turn', NULL FROM t3_runs
                        WHERE measured AND runtime_id != 'openai/codex'
                        UNION ALL
                        -- Only the matching closed turn settles an active prefix.
                        SELECT owner, 'uncollected_tail', NULL FROM hosted_turns
                        GROUP BY owner, native_turn HAVING MAX(closed) = 0
                        UNION ALL
                        SELECT owner, 'missing_compaction_response', NULL FROM missing_hosted_compactions
                        UNION ALL
                        -- A coverage-only Desktop revision has no summary row
                        -- in projected_requests. Its gap still applies to the Run.
                        SELECT run_id, gap_reason, NULL FROM desktop_usage
                        WHERE NOT has_summary AND gap_reason IS NOT NULL
                        UNION ALL
                        SELECT run_id, COALESCE(gap_reason, 'tool_' || completeness), NULL
                        FROM tool_calls WHERE completeness != 'complete' AND parent_tool_call_id IS NULL
                        UNION ALL
                        SELECT run_id, hosted_tool_gaps, NULL FROM runs WHERE hosted_tool_gaps IS NOT NULL
                        UNION ALL
                        -- A remote compaction and no compaction can produce
                        -- identical CLI events, even on the next exec resume.
                        SELECT DISTINCT run_id, 'codex_compaction_unverified', NULL
                        FROM projected_requests WHERE source = 'codex_cli_jsonl' AND metric_mode = 'cumulative_snapshot'
                        UNION ALL
                        -- Nothing in an OTel log proves that every exported
                        -- event arrived: its requests are exact, the usage of
                        -- the Run is only a lower bound.
                        SELECT DISTINCT run_id, 'otel_delivery_unconfirmed', NULL
                        FROM projected_requests WHERE source = 'claude_code_otlp'
                        UNION ALL
                        -- Records of a retired source are usage that ART no
                        -- longer reads.
                        SELECT DISTINCT run_id, 'retired_source', NULL FROM retired_records;
                ",
            )?;
        tx.commit()?;
        Ok(true)
    }

    /// Prepare one of two plans, never a cached verdict. A proof can be
    /// pending without a request, and a request can lack a proof. Either
    /// input anywhere in this snapshot can affect another Run's checks.
    fn prepare_coverage(&self, query: &str) -> rusqlite::Result<rusqlite::CachedStatement<'_>> {
        // Outside a transaction a writer could change the inputs between
        // the probe and the query. In that case always use the full plan.
        let checks = if self.conn.is_autocommit()
            || self
                .conn
                .prepare_cached(
                    "SELECT 1 FROM transcript_coverage
                     UNION ALL SELECT 1 FROM requests WHERE source = 'claude_code_transcript'
                     LIMIT 1",
                )?
                .exists([])?
        {
            "SELECT run_id, check_name FROM transcript_checks"
        } else {
            "SELECT NULL, NULL WHERE 0"
        };

        // Both the gap and its named diagnostics use the same checks.
        self.conn.prepare_cached(&format!(
            "WITH checks(run_id, check_name) AS MATERIALIZED ({checks}),
             run_gaps AS (
                 SELECT run_id, reason, request_id FROM common_run_gaps
                 UNION ALL
                 -- These sources cannot prove that they hold every request.
                 -- A Claude Code transcript can, if its coverage checks pass.
                 SELECT DISTINCT run_id, 'transcript_unrecorded_calls', NULL
                 FROM projected_requests
                 WHERE source IN (
                     'minimax_code_session_jsonl',
                     'zcode_session_store',
                     'opencode_session_store',
                     'claude_code_session_events'
                 ) OR (source = 'claude_code_transcript'
                     AND run_id IN (SELECT run_id FROM checks))
             ),
             grouped AS (
                 SELECT run_id, group_concat(DISTINCT reason ORDER BY reason) AS reasons
                 FROM run_gaps GROUP BY run_id
             ),
             run_coverage AS (
                 SELECT r.*,
                     CASE WHEN g.run_id IS NOT NULL THEN 'partial'
                          WHEN r.end_tool_gaps IS NOT NULL AND r.current_reason IS NULL THEN 'complete'
                          ELSE r.completeness END AS coverage,
                     COALESCE(r.current_reason || ',' || g.reasons, r.current_reason, g.reasons)
                         AS coverage_reason
                 FROM runs r LEFT JOIN grouped g ON r.run_id = g.run_id
             )
             {query}"
        ))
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
            .execute_cached(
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
            cost_basis,
            ..
        } = &event.payload
        else {
            return Ok(());
        };
        let key_json = key
            .stream_json()
            .map_err(|err| format!("序列化计数流键失败: {err}"))?;
        // thread.started identifies a thread on both exec and resume. Neither
        // the execution ID nor an absent gap proves a zero origin. Only the
        // separately verified process meter can attest a fresh CLI launch.
        let fresh = key.source != crate::identity::CODEX_CLI
            && !provenance.gap_reason.as_deref().is_some_and(lacks_baseline);
        let changed = self
            .conn
            .execute_cached(
                // A reading first seen as context from another business
                // repository becomes local when its Run is projected here.
                "INSERT INTO counter_observations (
                    ingest_event_id, stream_key_json, request_id, run_id, order_ms, fresh,
                    completeness, gap_reason, input_tokens, cache_read_input_tokens,
                    cache_write_input_tokens, output_tokens, reasoning_output_tokens,
                    uncached_input_tokens, cost_usd, cost_basis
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
                    cost_basis.map(CostBasis::as_str),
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
    fn recompute_dirty_streams(&mut self) -> Result<(), String> {
        let streams: Vec<String> = self.dirty_streams.drain().collect();
        for key_json in streams {
            self.recompute_stream(&key_json)?;
        }
        Ok(())
    }

    fn counter_observations(&self, key_json: &str) -> Result<Vec<CounterObservation>, String> {
        let read_error = |err: rusqlite::Error| format!("读取累计快照失败: {err}");
        let mut stmt = self
            .conn
            .prepare_cached(
                "SELECT ingest_event_id, request_id, run_id, order_ms, fresh, completeness,
                        gap_reason, input_tokens, cache_read_input_tokens,
                        cache_write_input_tokens, output_tokens, reasoning_output_tokens,
                        share_json, uncached_input_tokens, cost_usd, cost_basis
                 FROM counter_observations WHERE stream_key_json = ?1",
            )
            .map_err(read_error)?;
        stmt.query_map(params![key_json], |row| {
            let token = |idx| -> rusqlite::Result<Option<u64>> {
                Ok(row.get::<_, Option<i64>>(idx)?.map(|v| v as u64))
            };
            Ok(CounterObservation {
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
                cost_basis: row.get(15)?,
            })
        })
        .map_err(read_error)?
        .collect::<Result<_, _>>()
        .map_err(read_error)
    }

    fn stream_semantics(key_json: &str) -> Result<Semantics, String> {
        serde_json::from_str::<CounterStreamKey>(key_json)
            .map(|key| Semantics::of(&key.source))
            .map_err(|err| format!("解析计数流键失败: {err}"))
    }

    fn recompute_stream(&self, key_json: &str) -> Result<(), String> {
        let rows = self.counter_observations(key_json)?;
        let readings: Vec<_> = rows.iter().map(CounterObservation::reading).collect();
        let unavailable = self.state(UNAVAILABLE_CONTEXT)?.is_some();
        let invalid = self.state(INVALID_CONTEXT)?.is_some();
        let unseen = unavailable || invalid;
        let semantics = Self::stream_semantics(key_json)?;
        let cost_readings: Vec<Reading<'_>> = rows
            .iter()
            .map(|row| Reading {
                usage: &row.cost,
                ..row.reading()
            })
            .collect();
        let distinct_bases: HashSet<Option<&str>> = rows
            .iter()
            .filter(|row| row.cost.output_tokens.is_some())
            .map(|row| row.cost_basis.as_deref())
            .collect();
        let conflicting_bases = distinct_bases.len() > 1;
        let single_basis = (distinct_bases.len() == 1)
            .then(|| distinct_bases.iter().next().copied().flatten())
            .flatten();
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
        for (((row, share), cost_share), (raw_chain_nanos, raw_chain_after)) in rows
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
            let (bounds, conflicts) = share.bounds().project(semantics);
            let mut uncertain = false;
            for (flag, gap) in [
                (share.missing_initial_baseline, "missing_initial_baseline"),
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
            let cost = (!conflicting_bases)
                .then_some(cost_share.fields[crate::usage::OUTPUT])
                .flatten();
            let cost_exact = cost.and_then(|b| b.exact_value()).map(from_nanos);
            let cost_lo = cost.map(|b| from_nanos(b.lo.saturating_sub(1)));
            let cost_basis = (cost_exact.is_some() || cost_lo.is_some())
                .then_some(single_basis)
                .flatten();
            let (chain_nanos, chain_after) = if conflicting_bases {
                (None, None)
            } else {
                (raw_chain_nanos, raw_chain_after)
            };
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
                cost_basis,
                chain_nanos,
                chain_after,
            ])
            .to_string();
            // Write back only the shares that changed.
            if row.share_json.as_deref() == Some(projected.as_str()) {
                continue;
            }
            self.conn
                .execute_cached(
                    "UPDATE requests SET
                        input_tokens = ?2, cache_read_input_tokens = ?3,
                        cache_write_input_tokens = ?4, output_tokens = ?5,
                        reasoning_output_tokens = ?6, missing_initial_baseline = ?7,
                        completeness = ?8, gap_reason = ?9,
                        lo_input_tokens = ?10, lo_cache_read_input_tokens = ?11,
                        lo_cache_write_input_tokens = ?12, lo_output_tokens = ?13,
                        lo_reasoning_output_tokens = ?14,
                        cost_usd = ?15, lo_cost_usd = ?16,
                        cost_share_nanos = ?17, cost_share_after = ?18,
                        cost_basis = ?19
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
                        cost_basis,
                    ],
                )
                .map_err(|err| format!("更新累计快照净增量失败: {err}"))?;
            self.conn
                .execute_cached(
                    "UPDATE counter_observations SET share_json = ?2 WHERE ingest_event_id = ?1",
                    params![row.id, projected],
                )
                .map_err(|err| format!("记录累计快照份额失败: {err}"))?;
        }
        Ok(())
    }

    /// 幂等导入一批事件，累计快照按独立计数流求差。
    ///
    /// Direct Codex tool updates require the original call in this batch
    /// or an earlier committed batch. Order within a batch is immaterial.
    /// Exact replays are idempotent. Conflicting evidence fails even when
    /// its event ID is already present. Admission and projection commit
    /// or roll back together. A native Codex position can belong to only
    /// one request or tool, including tools imported through T3. A hosted
    /// tool needs its source in this or an earlier committed batch. Direct
    /// positions cannot disambiguate verified suffixes. A guarded call
    /// and its attempts keep one Run even when the position changes.
    /// A guarded locator with a Desktop digest needs the native attempt in
    /// this or a previous batch. The digest identifies one attempt per scope.
    /// A scoped Run end can only replay the same typed declaration, including
    /// its original tool gaps. A different end with that ID aborts the batch.
    /// A Desktop usage revision must match the original evidence except
    /// for the importing producer. A conflict on any revision, including one
    /// superseded by later evidence, aborts the batch with `conflicting_desktop_usage`.
    /// For an inherited Codex child or a parent response it copied, a
    /// repeated request ID must preserve the original evidence except for
    /// the importing producer. A mismatch aborts the batch with `conflicting_history`.
    /// A direct and a hosted Claude compaction with the same request digest
    /// must have the same owning Run, including across committed batches.
    /// A batch naming a draft owner in the loaded snapshot fails atomically
    /// with `run_is_draft`, including exact replays. Other Runs cannot take
    /// the draft's native positions, record, message or turn claims. Reload
    /// the directory after a local disposition or resume to refresh that snapshot.
    pub fn ingest_events(&mut self, events: &[EventEnvelope]) -> Result<usize, String> {
        // Reject the whole batch before projecting any of it.
        for (idx, event) in events.iter().enumerate() {
            admit(event, Path::new("待投影批次"), idx + 1)?;
        }
        self.atomically(|db| {
            if !db.defer_recompute {
                db.forget_sources()?;
            }
            // File rebuilds already filter verified drafts. An incremental
            // batch must use the same snapshot, even after reopening SQLite
            // and even if no event would trigger a delegation check.
            let drafts: Option<DraftEndpoints> = if db.defer_recompute {
                None
            } else {
                db.state(DRAFT_ENDPOINTS)?
                    .map(|raw| serde_json::from_str(&raw))
                    .transpose()
                    .map_err(|e| e.to_string())?
            };
            // During a file rebuild, the caller gathers the very same
            // claims once across all batches, regardless of file order.
            if !db.defer_recompute && (drafts.is_some() || events.iter().any(Admission::relevant)) {
                let mut held: Admission = db
                    .state(ADMISSION)?
                    .map(|raw| serde_json::from_str(&raw))
                    .transpose()
                    .map_err(|e| e.to_string())?
                    .unwrap_or_default();
                // An older endpoint-only snapshot cannot establish ownership.
                if drafts.is_some()
                    && (held.draft_claims.is_empty() || held.draft_owners.is_empty())
                {
                    return Err("draft_admission_missing".into());
                }
                if events.iter().any(|e| held.draft_owners.contains(&e.run_id)) {
                    return Err("run_is_draft".into());
                }
                if held.compactions.is_empty() && events.iter().any(Admission::compaction_request) {
                    held.restore_compactions(db)?;
                }
                for event in events {
                    held.observe(event)?;
                }
                held.finish(db)?;
            }
            db.ingest_batch(events, drafts.unwrap_or_default())
        })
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
        let previous_context = self.meter_context.clone();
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
            self.meter_context = previous_context;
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

    /// End and Desktop revision IDs identify positions in the event history.
    /// Bind the evidence to the ID in the same transaction, including on
    /// rebuild. A newer revision must not hide conflicts on an older one.
    fn register_event(&self, event: &EventEnvelope) -> Result<bool, String> {
        let (digest, conflict) = match &event.payload {
            EventPayload::RunEnded { tool_gaps, .. } => {
                let digest = if tool_gaps.is_empty() {
                    None
                } else {
                    // Scoped ends preserve the complete typed declaration.
                    use sha2::{Digest, Sha256};
                    let mut hash = Sha256::new();
                    serde_json::to_writer(&mut hash, event).map_err(|e| e.to_string())?;
                    Some(format!("{:x}", hash.finalize()))
                };
                (digest, Some("conflicting_run_end"))
            }
            // Desktop revisions require a source anchor. Only the importing
            // producer may differ, even when the missing set is empty.
            EventPayload::DesktopUsage { .. } => (
                Some(crate::execution::record_digest(event).to_string()),
                Some("conflicting_desktop_usage"),
            ),
            _ => (None, None),
        };
        let binding = params![event.ingest_event_id, digest];
        let inserted = self
            .conn
            .execute_cached(
                "INSERT INTO ingested_events (ingest_event_id, replay_digest)
                 VALUES (?1, ?2) ON CONFLICT(ingest_event_id) DO NOTHING",
                binding,
            )
            .map_err(|err| format!("写入幂等键失败: {err}"))?;
        if inserted == 0
            && let Some(conflict) = conflict
        {
            // SQL IS also rejects changing between scoped and unscoped ends
            // in either direction. Two historical unscoped ends retain their
            // existing ID-only replay rule.
            let same: bool = self
                .conn
                .query_row(
                    "SELECT replay_digest IS ?2 FROM ingested_events WHERE ingest_event_id=?1",
                    binding,
                    |row| row.get(0),
                )
                .map_err(|err| err.to_string())?;
            if !same {
                return Err(conflict.into());
            }
        }
        Ok(inserted != 0)
    }

    fn ingest_batch(
        &mut self,
        events: &[EventEnvelope],
        drafts: DraftEndpoints,
    ) -> Result<usize, String> {
        let mut inserted = 0usize;
        let mut scopes = BTreeMap::new();
        let mut replays: BTreeMap<&str, Vec<&EventEnvelope>> = BTreeMap::new();
        let mut tools = tool_gaps::Batch::default();
        let mut hosted_tools = BTreeSet::new();
        // Only the calls this batch touched need refinement. Scanning every
        // Copilot request on every batch is what made a rebuild quadratic.
        let mut affected = BTreeSet::new();
        let mut new_starts = BTreeSet::new();
        // Register each Run before applying its ending and coverage fields.
        let starts =
            |event: &&EventEnvelope| matches!(event.payload, EventPayload::RunStarted { .. });
        for event in events
            .iter()
            .filter(starts)
            .chain(events.iter().filter(|event| !starts(event)))
        {
            if !self.register_event(event)? {
                // The binding or the child's history may arrive later in
                // this batch. Retain every replay until the graph is complete.
                if !self.defer_recompute
                    && matches!(event.payload, EventPayload::RequestCompleted { .. })
                    && event.source() == Some(DESKTOP_SOURCE)
                {
                    replays.entry(&event.run_id).or_default().push(event);
                }
                continue;
            }
            if starts(&event) {
                new_starts.insert(event.run_id.as_str());
            } else if crate::registration::fact(event).is_some()
                && !new_starts.contains(event.run_id.as_str())
            {
                return Err("late_run_registration".into());
            }
            inserted += 1;
            match &event.payload {
                EventPayload::CopilotFieldEvidence { call_digest, .. } => {
                    affected.insert(call_digest.clone());
                }
                EventPayload::RequestCompleted { .. } => {
                    if let Ok(RecordKey::Copilot {
                        record: CopilotRecord::Call { call },
                        ..
                    }) = RecordKey::decode(&event.ingest_event_id)
                    {
                        affected.insert(call.clone());
                    }
                }
                _ => {}
            }
            // The file reader already checks the whole Run before replay.
            if !self.defer_recompute
                && crate::outcomes::fact(event).is_some_and(crate::outcomes::Fact::is_tool)
            {
                hosted_tools.insert(event.run_id.as_str());
            }
            tools.observe(self, event)?;
            self.apply_event(event)?;
            if !scopes.contains_key(&event.run_id) {
                scopes.insert(event.run_id.clone(), self.member_scope(&event.run_id)?);
            }
            scopes
                .get_mut(&event.run_id)
                .expect("loaded scope")
                .observe(event)?;
        }
        if !self.defer_recompute {
            for (id, scope) in &scopes {
                let requests = replays.remove(id.as_str()).unwrap_or_default();
                // A later declaration can also contradict an earlier attempt
                // or a response previously witnessed in a child's history.
                if hosted_tools.contains(id.as_str()) || scope.needs_native_checks() {
                    let changed = scope.changed_requests(&requests);
                    self.check_native_bindings(id, scope, &changed)?;
                }
            }
            // No newly inserted event loaded these Runs. Check their
            // committed bindings without rewriting their projections.
            for (id, requests) in replays {
                let scope = self.member_scope(id)?;
                let changed = scope.changed_requests(&requests);
                if !changed.is_empty() {
                    self.check_native_bindings(id, &scope, &changed)?;
                }
            }
        }
        tools.save(self)?;
        for (owner, scope) in scopes {
            self.save_scope(&owner, &scope)?;
            if scope.has_execution_context() {
                self.refresh_usage_gaps(&owner)?;
                self.refresh_member_turns(&owner, &scope)?;
            }
        }
        if !self.defer_recompute {
            self.check_member_graph(drafts)?;
            self.recompute_dirty_streams()?;
            if events.iter().any(|e| crate::codex_meter::fact(e).is_some()) {
                self.recompute_meters(self.meter_context.as_deref())?;
            }
        }
        self.apply_copilot_field_refinement(&affected)?;
        Ok(inserted)
    }

    fn apply_event(&mut self, event: &EventEnvelope) -> Result<(), String> {
        if let Some(source) = crate::identity::retired_source(&event.ingest_event_id) {
            self.conn
                .execute_cached(
                    "INSERT OR IGNORE INTO retired_records (ingest_event_id, run_id, source)
                     VALUES (?1, ?2, ?3)",
                    params![event.ingest_event_id, event.run_id, source],
                )
                .map_err(|err| format!("写入退役记录失败: {err}"))?;
            return Ok(());
        }
        match &event.payload {
            EventPayload::RunStarted {
                parent_run_id,
                role,
                harness_id,
                harness_version,
                started_at_ms,
                provenance,
                ..
            } => {
                self.conn
                    .execute_cached(
                        "INSERT INTO runs (
                            run_id, parent_run_id, role,
                            harness_id, harness_version, started_at_ms, completeness, gap_reason, current_reason
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8)
                        ON CONFLICT(run_id) DO UPDATE SET
                            parent_run_id = excluded.parent_run_id,
                            role = excluded.role,
                            harness_id = excluded.harness_id,
                            harness_version = excluded.harness_version,
                            started_at_ms = excluded.started_at_ms",
                        params![
                            event.run_id,
                            parent_run_id,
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
            EventPayload::ExecutionEvidence {
                fact: crate::schema::ExecutionFact::HostedMember(m),
            } => {
                let entity = RecordKey::decode(&m.record_id)?.entity(&event.run_id);
                self.conn.execute_cached(
                    "INSERT INTO hosted_members (entity, record_id, response, runtime_id, agent_ref, owner, subject)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    params![
                        entity,
                        m.record_id,
                        m.response.as_ref().map(|r| r.as_str()),
                        m.runtime_id,
                        m.agent_ref,
                        event.run_id,
                        m.subject().as_str(),
                    ],
                ).map_err(|_| "执行归属冲突 (conflicting_host_binding)".to_owned())?;
            }
            EventPayload::ExecutionEvidence {
                fact: crate::schema::ExecutionFact::RootRuntimeDeclared(root),
            } => {
                let updated = self
                    .conn
                    .execute_cached(
                        "UPDATE runs SET root_runtime_id = ?2, root_runtime_version = ?3
                     WHERE run_id = ?1 AND root_runtime_id IS NULL AND started_at_ms = ?4",
                        params![
                            event.run_id,
                            root.runtime_id,
                            root.runtime_version,
                            event.recorded_at_ms
                        ],
                    )
                    .map_err(|err| format!("写入根主体的引擎声明失败: {err}"))?;
                if updated != 1 {
                    return Err(
                        "根主体声明冲突或缺少相符的 Run 起点 (invalid_root_declaration)".into(),
                    );
                }
            }
            EventPayload::ExecutionEvidence {
                fact: crate::schema::ExecutionFact::CodexMeter(f),
            } => {
                self.conn
                    .execute_cached(
                        "INSERT INTO codex_meter_facts (owner, fact) VALUES (?1, ?2)",
                        params![
                            event.run_id,
                            serde_json::to_string(f).map_err(|e| e.to_string())?
                        ],
                    )
                    .map_err(|e| e.to_string())?;
            }
            EventPayload::ExecutionEvidence {
                fact:
                    crate::schema::ExecutionFact::MemberChange(_)
                    | crate::schema::ExecutionFact::WorkResult(_)
                    | crate::schema::ExecutionFact::BackfillImport(_)
                    | crate::schema::ExecutionFact::HostedBackfillImport(_)
                    | crate::schema::ExecutionFact::RunRegistration(_),
            } => {}
            EventPayload::ExecutionEvidence { fact } => {
                if let Some(crate::outcomes::Fact::T3Run(r)) = crate::outcomes::fact(event) {
                    self.conn.execute_cached(
                        "INSERT INTO t3_runs (owner,ordinal,runtime_id,measured,thread,first,last)
                         VALUES (?1,?2,?3,?4,?5,?6,?7)",
                        params![event.run_id, r.ordinal, r.runtime_id, !r.subjects.is_empty(),r.root_thread.as_str(),r.first,r.last]
                    ).map_err(|e|e.to_string())?;
                }
                if let crate::schema::ExecutionFact::Outcome(f) = fact
                    && let crate::outcomes::Fact::CodexTurn {
                        native_turn,
                        closed,
                        compactions,
                        ..
                    } = f.as_ref()
                {
                    let mut insert = self.conn.prepare_cached(
                        "INSERT INTO hosted_turns (owner,native_turn,closed,compaction) VALUES (?1,?2,?3,?4)"
                    ).map_err(|e|e.to_string())?;
                    for marker in compactions
                        .iter()
                        .map(|id| Some(id.as_str()))
                        .chain(compactions.is_empty().then_some(None))
                    {
                        insert
                            .execute(params![event.run_id, native_turn.as_str(), closed, marker])
                            .map_err(|e| e.to_string())?;
                    }
                }
                self.conn.execute_cached(
                    "INSERT INTO execution_observations (owner, inventory, fact) VALUES (?1, ?2, ?3)",
                    params![event.run_id, matches!(fact, crate::schema::ExecutionFact::RunInventory(_)),
                        serde_json::to_string(fact).map_err(|e| e.to_string())?]
                ).map_err(|e| e.to_string())?;
            }
            EventPayload::TaskLinked { task_id } => {
                self.conn
                    .execute_cached(
                        "INSERT OR IGNORE INTO run_tasks (run_id, task_id) VALUES (?1, ?2)",
                        params![event.run_id, task_id],
                    )
                    .map_err(|err| format!("写入工作项关联失败: {err}"))?;
            }
            EventPayload::RunEnded {
                status,
                ended_at_ms,
                run_wall_time_ms,
                known_wait_time_ms,
                provenance,
                ..
            } => {
                self.conn
                    .execute_cached(
                        "UPDATE runs SET
                            status = ?2,
                            ended_at_ms = ?3,
                            run_wall_time_ms = ?4,
                            completeness = ?5,
                            gap_reason = ?6,
                            current_reason = ?6,
                            known_wait_time_ms = ?7
                        WHERE run_id = ?1",
                        params![
                            event.run_id,
                            run_status_str(*status),
                            ended_at_ms,
                            *run_wall_time_ms as i64,
                            completeness_str(provenance.completeness),
                            provenance.gap_reason,
                            known_wait_time_ms.map(|v| v as i64),
                        ],
                    )
                    .map_err(|err| format!("更新 run_ended 失败: {err}"))?;
            }
            EventPayload::RequestCompleted {
                request_id,
                native_message_id,
                raw_model_id,
                effort,
                request_latency_ms,
                run_api_duration_ms,
                run_duration_ms,
                usage,
                observed_usage,
                cost_usd,
                cost_basis,
                counter_stream,
                provenance,
                started_at_ms,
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
                if let Some(stream) = counter_stream.as_deref()
                    && provenance.source == crate::identity::CODEX_CLI
                    && stream.desktop_thread.is_some()
                {
                    self.conn
                        .execute_cached(
                            "INSERT OR IGNORE INTO codex_cli_threads VALUES (?1)",
                            [&stream.source_anchor],
                        )
                        .map_err(|e| e.to_string())?;
                }
                // A record first written without an anchor takes the anchor
                // its evidence carries, whichever arrives first.
                let source_anchor = match &provenance.source_anchor {
                    Some(anchor) => Some(anchor.clone()),
                    None => self.evidence_anchor(&event.run_id, &event.ingest_event_id)?,
                };
                // A transcript request's identity, as coverage proofs name
                // it, for the checks of `transcript_checks`.
                if provenance.source == "claude_code_transcript" {
                    self.conn
                        .execute_cached(
                            "INSERT OR IGNORE INTO transcript_requests (request_id, digest)
                             VALUES (?1, ?2)",
                            params![
                                request_id,
                                crate::schema::public_coverage_digest(
                                    "req_",
                                    &event.ingest_event_id
                                ),
                            ],
                        )
                        .map_err(|err| format!("写入转录请求摘要失败: {err}"))?;
                }
                // Facts keep what the record discloses. They are merged and
                // reconciled on disclosed values, and closed once, when the
                // request is projected (`upsert_request`).
                let fact = RequestFact {
                    request_id: request_id.clone(),
                    run_id: event.run_id.clone(),
                    native_message_id: native_message_id.clone(),
                    source: provenance.source.clone(),
                    source_anchor,
                    raw_model_id: raw_model_id.clone(),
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
                    cost_basis: cost_basis.map(|b| b.as_str().to_owned()),
                    started_at_ms: *started_at_ms,
                    recorded_at_ms: event.recorded_at_ms,
                    // When the request is known to have ended by: its end,
                    // else when it was written. A start alone bounds the
                    // end from below only, so it leaves the end unknown. A
                    // source that declares `missing_request_end` states that
                    // its log has no reply-completion time at all:
                    // `recorded_at_ms` is when the record was written, never
                    // a reply time, so the end stays unknown.
                    ended_at_ms: if declares_gap(
                        provenance.gap_reason.as_deref(),
                        MISSING_REQUEST_END_GAP,
                    ) {
                        *ended_at_ms
                    } else {
                        ended_at_ms.or(event.recorded_at_ms)
                    },
                    bounds: observed_usage.as_ref().map_or_else(
                        || Bounds::disclosed(usage),
                        |observed| Bounds::disclosed(usage).at_least(&Bounds::disclosed(observed)),
                    ),
                    metadata_revision: desktop_request_identity(event)
                        .map_or(0, |(_, revision)| revision),
                };
                match metric {
                    Metric::Delta => self.upsert_request(&fact)?,
                    Metric::Cumulative(key) => {
                        // The share is recomputed from every reading of the
                        // stream once the batch is applied.
                        self.observe_counter(event, key, Some(request_id))?;
                        // A cumulative cost is no cost of the record: its
                        // share is attributed with the stream.
                        self.upsert_request(&RequestFact {
                            bounds: Bounds::default(),
                            cost_usd: None,
                            lo_cost_usd: None,
                            cost_basis: None,
                            ..fact
                        })?;
                    }
                }
            }
            EventPayload::DesktopUsage {
                revision,
                missing_compaction_responses,
                usage,
                provenance,
                ..
            } => {
                let revision =
                    i64::try_from(*revision).map_err(|_| "Codex Desktop 修订序号溢出")?;
                let tokens = usage.as_ref().cloned().unwrap_or_default();
                let missing = if missing_compaction_responses.is_empty()
                    && crate::pending_state::names(
                        provenance.gap_reason.as_deref(),
                        "missing_compaction_response",
                    ) {
                    None
                } else {
                    Some(missing_compaction_responses.len())
                };
                self.conn
                    .execute_cached(
                        "INSERT INTO desktop_usage (
                        run_id, source_anchor, revision, has_summary, completeness, gap_reason,
                        input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                        output_tokens, reasoning_output_tokens, missing_compactions
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
                    ON CONFLICT(run_id, source_anchor) DO UPDATE SET
                        revision = excluded.revision,
                        has_summary = excluded.has_summary,
                        missing_compactions = excluded.missing_compactions,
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
                            tokens.reasoning_output_tokens.map(|v| v as i64),
                            missing,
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
                    .execute_cached(
                        "INSERT INTO tool_calls (
                            tool_call_id, run_id, parent_tool_call_id, tool_name, tool_category,
                            status, attempt_count, started_at_ms, ended_at_ms,
                            completeness, gap_reason, request_id, desktop_stage
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                        ON CONFLICT(tool_call_id) DO UPDATE SET
                            status=excluded.status, ended_at_ms=excluded.ended_at_ms,
                            completeness=excluded.completeness, gap_reason=excluded.gap_reason,
                            desktop_stage=excluded.desktop_stage
                        WHERE excluded.desktop_stage > tool_calls.desktop_stage",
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
                            (provenance.source == crate::identity::CODEX_DESKTOP)
                                .then(|| crate::adapters::codex::tools::stage(event)),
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
            EventPayload::CopilotPrimary {
                primary_meter,
                key_scheme,
                provenance,
            } => {
                let anchor = provenance
                    .source_anchor
                    .as_deref()
                    .ok_or("Copilot primary 缺少 source_anchor")?;
                self.conn
                    .execute_cached(
                        "INSERT INTO copilot_primary (
                            source_anchor, run_id, primary_meter, key_scheme, ingest_event_id
                        ) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            anchor,
                            event.run_id,
                            primary_meter.as_str(),
                            key_scheme.as_str(),
                            event.ingest_event_id,
                        ],
                    )
                    .map_err(|err| format!("索引 Copilot primary 失败: {err}"))?;
            }
            EventPayload::CopilotUnitOwnership {
                unit_digest,
                unit_kind,
                provenance,
            } => {
                let anchor = provenance
                    .source_anchor
                    .as_deref()
                    .ok_or("Copilot ownership 缺少 source_anchor")?;
                self.conn
                    .execute_cached(
                        "INSERT INTO copilot_unit_ownership (
                            source_anchor, unit_digest, unit_kind, run_id, ingest_event_id
                        ) VALUES (?1, ?2, ?3, ?4, ?5)",
                        params![
                            anchor,
                            unit_digest,
                            unit_kind.as_str(),
                            event.run_id,
                            event.ingest_event_id,
                        ],
                    )
                    .map_err(|err| format!("索引 Copilot unit ownership 失败: {err}"))?;
            }
            EventPayload::CopilotCallAlias {
                call_digest,
                alias_namespace,
                alias_digest,
                provenance,
            } => {
                let anchor = provenance
                    .source_anchor
                    .as_deref()
                    .ok_or("Copilot alias 缺少 source_anchor")?;
                self.conn
                    .execute_cached(
                        "INSERT INTO copilot_aliases (
                            source_anchor, alias_digest, alias_namespace,
                            call_digest, run_id, ingest_event_id
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                        params![
                            anchor,
                            alias_digest,
                            alias_namespace,
                            call_digest,
                            event.run_id,
                            event.ingest_event_id,
                        ],
                    )
                    .map_err(|err| format!("索引 Copilot alias 失败: {err}"))?;
            }
            EventPayload::CopilotFieldEvidence {
                call_digest,
                evidence_digest,
                field,
                value,
                provenance,
            } => {
                let anchor = provenance
                    .source_anchor
                    .as_deref()
                    .ok_or("Copilot field evidence 缺少 source_anchor")?;
                self.conn
                    .execute_cached(
                        "INSERT INTO copilot_field_evidence (
                            source_anchor, call_digest, evidence_digest, field,
                            lower_bound, exact, text_value, run_id, ingest_event_id
                        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                        params![
                            anchor,
                            call_digest,
                            evidence_digest,
                            field.as_str(),
                            match value {
                                crate::copilot::FieldEvidenceValue::Numeric {
                                    lower_bound, ..
                                } => sql(*lower_bound),
                                crate::copilot::FieldEvidenceValue::Text { .. } => None,
                            },
                            match value {
                                crate::copilot::FieldEvidenceValue::Numeric { exact, .. } => {
                                    sql(*exact)
                                }
                                crate::copilot::FieldEvidenceValue::Text { .. } => None,
                            },
                            match value {
                                crate::copilot::FieldEvidenceValue::Numeric { .. } => None,
                                crate::copilot::FieldEvidenceValue::Text { value } => Some(value),
                            },
                            event.run_id,
                            event.ingest_event_id,
                        ],
                    )
                    .map_err(|err| format!("索引 Copilot field evidence 失败: {err}"))?;
            }
            // Evidence about an import, not usage: read when a report
            // decides a transcript Run's coverage.
            EventPayload::TranscriptCoverage { proof, provenance } => {
                self.apply_transcript_coverage(event, proof, provenance)?;
            }
            EventPayload::CommitLinked {
                original_oid,
                main_oid,
                pr_number,
                link_role,
                unresolved_reason,
            } => {
                // Git reads hexadecimal digits of either case alike, and an
                // earlier writer recorded `--oid` as given: the cache keys a
                // full OID in lowercase, as PR records hold it, so links of
                // one commit count once.
                let original_oid = crate::commit_oid::normalize_full_oid(original_oid)
                    .map_or(Cow::Borrowed(original_oid.as_str()), Cow::Owned);
                self.conn
                    .execute_cached(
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
        // Reconcile supplements against the disclosed values, before a zero
        // total can imply an otherwise unstated subset.
        let native_bounds = ((fact.source == DESKTOP_SOURCE && fact.scope == "request")
            || matches!(
                fact.source.as_str(),
                crate::identity::CLAUDE_TRANSCRIPT | crate::identity::ANTIGRAVITY
            ))
        .then(|| serde_json::to_string(&fact.bounds).expect("six scalar ranges"));
        let mut fact = fact.clone();
        let (bounds, conflicts) = fact.bounds.project(Semantics::of(&fact.source));
        if !conflicts.is_empty() {
            // The record states fields that contradict each other.
            fact.mark("usage_field_conflict");
        }
        fact.bounds = bounds;
        self.store_projected_request(&fact, native_bounds)
    }

    fn store_projected_request(
        &self,
        fact: &RequestFact,
        native_bounds: Option<String>,
    ) -> Result<(), String> {
        let missing_initial_baseline = fact.gap_reason.as_deref().is_some_and(lacks_baseline);
        let usage = &fact.bounds.exact_usage();
        let lower = &fact.bounds.lower_usage();
        let call_digest = fact
            .request_id
            .strip_prefix(&format!("{}:", fact.run_id))
            .and_then(|record| RecordKey::decode(record).ok())
            .and_then(|key| match key {
                RecordKey::Copilot {
                    record: CopilotRecord::Call { call },
                    ..
                } => Some(call),
                _ => None,
            });
        self.conn
            .execute_cached(
                "INSERT INTO requests (
                    request_id, run_id, native_message_id, source, source_anchor, call_digest,
                    raw_model_id,
                    effective_effort, scope, metric_mode, completeness, gap_reason,
                    missing_initial_baseline, request_latency_ms, run_api_duration_ms, cost_usd,
                    input_tokens, cache_read_input_tokens, cache_write_input_tokens,
                    output_tokens, reasoning_output_tokens,
                    lo_input_tokens, lo_cache_read_input_tokens, lo_cache_write_input_tokens,
                    lo_output_tokens, lo_reasoning_output_tokens, metadata_revision, ended_at_ms,
                    lo_cost_usd, uncached_input_tokens, lo_uncached_input_tokens,
                    cost_basis, started_at_ms, recorded_at_ms, native_bounds
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15,
                          ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29,
                          ?30, ?31, ?32, ?33, ?34, ?35)
                ON CONFLICT(request_id) DO UPDATE SET
                    raw_model_id = excluded.raw_model_id,
                    effective_effort = excluded.effective_effort,
                    completeness = excluded.completeness,
                    gap_reason = excluded.gap_reason,
                    call_digest = excluded.call_digest,
                    metadata_revision = excluded.metadata_revision
                WHERE excluded.metadata_revision > requests.metadata_revision",
                params![
                    fact.request_id,
                    fact.run_id,
                    fact.native_message_id,
                    fact.source,
                    fact.source_anchor,
                    call_digest,
                    fact.raw_model_id,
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
                    fact.lo_cost_usd,
                    sql(usage.uncached_input_tokens),
                    sql(lower.uncached_input_tokens),
                    fact.cost_basis,
                    fact.started_at_ms,
                    fact.recorded_at_ms,
                    native_bounds,
                ],
            )
            .map_err(|err| format!("写入 request_completed 失败: {err}"))?;
        // Preserve the usage the request stated when it was first written,
        // both the disclosed exact values and the observed lower bounds.
        // Refinement recomputes from this row, so a later batch cannot turn
        // an already-refined value into the baseline.
        self.conn
            .execute_cached(
                "INSERT OR IGNORE INTO copilot_request_original
                    (run_id, request_id, input_tokens, cache_read_input_tokens,
                     cache_write_input_tokens, output_tokens, reasoning_output_tokens,
                     lo_input_tokens, lo_cache_read_input_tokens,
                     lo_cache_write_input_tokens, lo_output_tokens,
                     lo_reasoning_output_tokens)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
                params![
                    fact.run_id,
                    fact.request_id,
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
                ],
            )
            .map_err(|err| format!("写入 Copilot 原始用量失败: {err}"))?;
        Ok(())
    }

    /// The fields of one request that carry a durable conflict.
    fn field_conflicts(&self, run_id: &str, request_id: &str) -> Result<BTreeSet<String>, String> {
        self.conn
            .prepare(
                "SELECT field FROM copilot_request_field_conflict
                 WHERE run_id = ?1 AND request_id = ?2",
            )
            .and_then(|mut stmt| {
                stmt.query_map(params![run_id, request_id], |row| row.get(0))
                    .and_then(|rows| rows.collect::<Result<BTreeSet<_>, _>>())
            })
            .map_err(|err| format!("读取 Copilot 字段冲突失败: {err}"))
    }

    /// Record that the disclosed evidence for one field is irreconcilable.
    fn mark_field_conflict(
        &self,
        run_id: &str,
        request_id: &str,
        field: &str,
    ) -> Result<(), String> {
        self.conn
            .execute_cached(
                "INSERT OR IGNORE INTO copilot_request_field_conflict
                    (run_id, request_id, field)
                 VALUES (?1, ?2, ?3)",
                params![run_id, request_id, field],
            )
            .map_err(|err| format!("写入 Copilot 字段冲突失败: {err}"))?;
        Ok(())
    }

    /// Fill unknown Copilot usage fields from public field evidence.
    ///
    /// A field the request already states never changes; a proven lower bound
    /// only rises. Evidence is read in stable evidence order, so the result
    /// does not depend on arrival order.
    ///
    /// A field whose disclosed evidence is irreconcilable stays conflicting
    /// for good: the conflict is durable state, not a per-batch decision, so
    /// a later batch cannot restore an exact value that an earlier batch
    /// proved contradictory. All disclosed lower bounds are kept, including
    /// the ones a conflict withdrew.
    ///
    /// Only `affected` calls are recomputed: a batch with no Copilot evidence
    /// and no new Copilot request costs nothing.
    fn apply_copilot_field_refinement(&self, affected: &BTreeSet<String>) -> Result<(), String> {
        if affected.is_empty() {
            return Ok(());
        }
        let affected_json = serde_json::to_string(affected)
            .map_err(|err| format!("序列化受影响 call 失败: {err}"))?;
        let rows = self
            .conn
            .prepare(
                "SELECT r.run_id, r.request_id, r.source_anchor,
                        o.input_tokens, o.cache_read_input_tokens,
                        o.cache_write_input_tokens, o.output_tokens,
                        o.reasoning_output_tokens,
                        o.lo_input_tokens, o.lo_cache_read_input_tokens,
                        o.lo_cache_write_input_tokens, o.lo_output_tokens,
                        o.lo_reasoning_output_tokens
                 FROM requests r
                 LEFT JOIN copilot_request_original o
                        ON o.run_id = r.run_id AND o.request_id = r.request_id
                 WHERE r.source = 'copilot_session'
                   AND r.call_digest IN (SELECT value FROM json_each(?1))",
            )
            .map_err(|err| format!("读取 Copilot 请求失败: {err}"))?
            .query_map(params![affected_json], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                    row.get::<_, Option<i64>>(4)?,
                    row.get::<_, Option<i64>>(5)?,
                    row.get::<_, Option<i64>>(6)?,
                    row.get::<_, Option<i64>>(7)?,
                    row.get::<_, Option<i64>>(8)?,
                    row.get::<_, Option<i64>>(9)?,
                    row.get::<_, Option<i64>>(10)?,
                    row.get::<_, Option<i64>>(11)?,
                    row.get::<_, Option<i64>>(12)?,
                ))
            })
            .map_err(|err| format!("读取 Copilot 请求失败: {err}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("读取 Copilot 请求失败: {err}"))?;

        for (
            run_id,
            request_id,
            anchor,
            input,
            cache_read,
            cache_write,
            output,
            reasoning,
            lo_input,
            lo_cache_read,
            lo_cache_write,
            lo_output,
            lo_reasoning,
        ) in rows
        {
            let Some(record) = request_id.strip_prefix(&format!("{run_id}:")) else {
                continue;
            };
            let Ok(RecordKey::Copilot {
                record: crate::identity::CopilotRecord::Call { call },
                ..
            }) = RecordKey::decode(record)
            else {
                continue;
            };
            let call_digest = call.as_str();
            if !affected.contains(call_digest) {
                continue;
            }
            let evidence = self
                .conn
                .prepare(
                    "SELECT field, lower_bound, exact FROM copilot_field_evidence
                     WHERE source_anchor = ?1 AND call_digest = ?2
                     ORDER BY evidence_digest",
                )
                .and_then(|mut stmt| {
                    stmt.query_map(params![anchor, call_digest], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, Option<i64>>(1)?,
                            row.get::<_, Option<i64>>(2)?,
                        ))
                    })
                    .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
                })
                .map_err(|err| format!("读取 Copilot field evidence 失败: {err}"))?;

            let mut exact = [None; usage::FIELDS];
            let mut lower = [None; usage::FIELDS];
            set_field(&mut exact, &mut lower, usage::INPUT, input, false);
            set_field(&mut exact, &mut lower, usage::CACHE_READ, cache_read, false);
            set_field(
                &mut exact,
                &mut lower,
                usage::CACHE_WRITE,
                cache_write,
                false,
            );
            set_field(&mut exact, &mut lower, usage::OUTPUT, output, false);
            set_field(&mut exact, &mut lower, usage::REASONING, reasoning, false);
            set_field(&mut exact, &mut lower, usage::INPUT, lo_input, true);
            set_field(
                &mut exact,
                &mut lower,
                usage::CACHE_READ,
                lo_cache_read,
                true,
            );
            set_field(
                &mut exact,
                &mut lower,
                usage::CACHE_WRITE,
                lo_cache_write,
                true,
            );
            set_field(&mut exact, &mut lower, usage::OUTPUT, lo_output, true);
            set_field(&mut exact, &mut lower, usage::REASONING, lo_reasoning, true);

            let mut constraints = [NumericConstraint::unknown(); usage::FIELDS];
            for idx in 0..usage::FIELDS {
                constraints[idx] = match (exact[idx], lower[idx]) {
                    (Some(value), bound) => NumericConstraint {
                        lower_bound: Some(bound.unwrap_or(value).max(value)),
                        exact: Some(value),
                    },
                    (None, Some(bound)) => NumericConstraint::lower_bound(bound),
                    (None, None) => NumericConstraint::unknown(),
                };
            }

            // Durable conflict state. A field that an earlier batch proved
            // contradictory stays contradictory: a later batch may not
            // restore an exact value for it. The conflict is enforced after
            // every merge as well, so no arrival order can recover it.
            let durable_conflicts = self.field_conflicts(&run_id, &request_id)?;
            let mut conflict = false;
            let mut conflicted = [false; usage::FIELDS];
            for (idx, name) in usage::FIELD_NAMES.iter().enumerate() {
                if durable_conflicts.contains(*name) {
                    let bound = constraints[idx].lower_bound.unwrap_or(0);
                    constraints[idx] = NumericConstraint::lower_bound(bound);
                    conflicted[idx] = true;
                    conflict = true;
                }
            }

            for (field, evidence_lower, evidence_exact) in &evidence {
                let Some(idx) = field_index(field) else {
                    continue;
                };
                let constraint = NumericConstraint {
                    lower_bound: evidence_lower.map(|v| u64::try_from(v).unwrap_or(u64::MAX)),
                    exact: evidence_exact.map(|v| u64::try_from(v).unwrap_or(u64::MAX)),
                };
                // Only a value the evidence actually states is evidence about
                // the lower bound. A record that states neither is not zero.
                let disclosed = constraint.exact.or(constraint.lower_bound);
                if let Some(value) = disclosed {
                    constraints[idx] = constraints[idx].at_least_lower_bound(value);
                }
                match constraints[idx].merge(constraint) {
                    Ok(merged) => constraints[idx] = merged,
                    Err(_) => {
                        // Incompatible exact values withdraw the exact value
                        // and keep the larger disclosed lower bound, so the
                        // result no longer depends on arrival order.
                        let bound = constraints[idx]
                            .lower_bound
                            .max(constraint.lower_bound)
                            .unwrap_or(0);
                        constraints[idx] = NumericConstraint::lower_bound(bound);
                        self.mark_field_conflict(&run_id, &request_id, usage::FIELD_NAMES[idx])?;
                        conflicted[idx] = true;
                        conflict = true;
                    }
                }
                if conflicted[idx] {
                    // The durable conflict wins over the merge above.
                    let bound = constraints[idx].lower_bound.unwrap_or(0);
                    constraints[idx] = NumericConstraint::lower_bound(bound);
                }
            }
            // Cross-field constraints (`reasoning <= output`,
            // `cacheRead/cacheWrite <= input`) are the same ones the writer
            // applies, so the refinement cannot admit a state the writer
            // would reject.
            let bounds = Bounds {
                exact: constraints.map(|constraint| constraint.exact),
                lower: constraints.map(|constraint| constraint.lower_bound),
            };
            let (bounds, closed_conflicts) = bounds.close(Semantics::ANY);
            if !closed_conflicts.is_empty() {
                conflict = true;
            }

            self.conn
                .execute_cached(
                    "UPDATE requests SET
                        input_tokens = ?3,
                        cache_read_input_tokens = ?4,
                        cache_write_input_tokens = ?5,
                        output_tokens = ?6,
                        reasoning_output_tokens = ?7,
                        lo_input_tokens = ?8,
                        lo_cache_read_input_tokens = ?9,
                        lo_cache_write_input_tokens = ?10,
                        lo_output_tokens = ?11,
                        lo_reasoning_output_tokens = ?12
                     WHERE run_id = ?1 AND request_id = ?2",
                    params![
                        run_id,
                        request_id,
                        sql(bounds.exact[usage::INPUT]),
                        sql(bounds.exact[usage::CACHE_READ]),
                        sql(bounds.exact[usage::CACHE_WRITE]),
                        sql(bounds.exact[usage::OUTPUT]),
                        sql(bounds.exact[usage::REASONING]),
                        sql(bounds.lower[usage::INPUT]),
                        sql(bounds.lower[usage::CACHE_READ]),
                        sql(bounds.lower[usage::CACHE_WRITE]),
                        sql(bounds.lower[usage::OUTPUT]),
                        sql(bounds.lower[usage::REASONING]),
                    ],
                )
                .map_err(|err| format!("合并 Copilot field evidence 失败: {err}"))?;
            if conflict {
                // The public facts disagree. Keep the request in the report
                // but mark it, so `art validate` names the conflict instead
                // of silently reporting one side. The existing coverage gaps
                // stay: a delivery gap still means the total is unknown.
                self.conn
                    .execute_cached(
                        "UPDATE requests
                         SET gap_reason = CASE
                                WHEN gap_reason IS NULL OR gap_reason = ''
                                    THEN 'usage_field_conflict'
                                WHEN instr(gap_reason, 'usage_field_conflict') > 0
                                    THEN gap_reason
                                ELSE gap_reason || ',usage_field_conflict'
                             END,
                             completeness = 'partial'
                         WHERE run_id = ?1 AND request_id = ?2",
                        params![run_id, request_id],
                    )
                    .map_err(|err| format!("标记 Copilot field evidence 冲突失败: {err}"))?;
            }
        }
        Ok(())
    }

    /// Index a coverage proof for the checks of `transcript_checks`.
    fn apply_transcript_coverage(
        &self,
        event: &EventEnvelope,
        proof: &crate::schema::CoverageProof,
        provenance: &crate::schema::Provenance,
    ) -> Result<(), String> {
        use crate::schema::CoverageProof;
        let error = |err: rusqlite::Error| format!("写入转录覆盖证明失败: {err}");
        let Some(anchor) = provenance.source_anchor.as_deref() else {
            // The writer and `art validate` refuse a proof without anchor.
            return Ok(());
        };
        let count = |n: u64| i64::try_from(n).unwrap_or(i64::MAX);
        let length = |list: &Vec<String>| i64::try_from(list.len()).unwrap_or(i64::MAX);
        let mut row = TranscriptCoverageRow::default();
        let none = Vec::new();
        let mut items: BTreeMap<(&str, &String), i64> = BTreeMap::new();
        let mut earlier: &[crate::schema::EarlierCall] = &[];
        match proof {
            CoverageProof::Main {
                since_ms,
                until_ms,
                cutoff,
                replaces_until_ms,
                after_cutoff,
                requests,
                pending_requests,
                unanswered_attempts,
                launched_agents,
                launches,
                finished_launches,
                open_launches,
                boundary_segments,
                unrooted_boundaries,
                compaction_calls,
                earlier_compaction_calls,
                engines,
                ..
            } => {
                row = TranscriptCoverageRow {
                    file: "main",
                    since_ms: *since_ms,
                    until_ms: *until_ms,
                    cutoff: *cutoff,
                    replaces_until_ms: *replaces_until_ms,
                    after_cutoff: *after_cutoff,
                    published: length(requests),
                    pending: count(*pending_requests),
                    unanswered: count(*unanswered_attempts),
                    unrooted: count(*unrooted_boundaries),
                    open_launches: count(*open_launches),
                    calls_known: compaction_calls.is_some(),
                    engine_verified: engines_verified(engines),
                    ..row
                };
                earlier = earlier_compaction_calls;
                for (kind, list) in [
                    ("request", requests),
                    ("launched", launched_agents),
                    ("launch", launches),
                    ("finished", finished_launches),
                    ("boundary", boundary_segments),
                    ("saw", compaction_calls.as_ref().unwrap_or(&none)),
                ] {
                    for digest in list {
                        *items.entry((kind, digest)).or_default() += 1;
                    }
                }
            }
            CoverageProof::Subagent {
                since_ms,
                until_ms,
                cutoff,
                replaces_until_ms,
                after_cutoff,
                agent,
                requests,
                pending_requests,
                final_replies,
                broken_links,
                continues_after_selection,
                ..
            } => {
                row = TranscriptCoverageRow {
                    file: "subagent",
                    continues: *continues_after_selection,
                    agent: Some(agent.clone()),
                    since_ms: *since_ms,
                    until_ms: *until_ms,
                    cutoff: *cutoff,
                    replaces_until_ms: *replaces_until_ms,
                    after_cutoff: *after_cutoff,
                    published: length(requests),
                    pending: count(*pending_requests),
                    broken: *broken_links > 0,
                    calls_known: true,
                    ..row
                };
                for digest in requests {
                    *items.entry(("request", digest)).or_default() += 1;
                }
                for digest in final_replies {
                    *items.entry(("final", digest)).or_default() += 1;
                }
            }
            CoverageProof::Compaction {
                since_ms,
                until_ms,
                cutoff,
                replaces_until_ms,
                after_cutoff,
                requests,
                pending_requests,
                compaction_segments,
                calls,
                ..
            } => {
                row = TranscriptCoverageRow {
                    file: "compaction",
                    since_ms: *since_ms,
                    until_ms: *until_ms,
                    cutoff: *cutoff,
                    replaces_until_ms: *replaces_until_ms,
                    after_cutoff: *after_cutoff,
                    published: length(requests),
                    pending: count(*pending_requests),
                    calls_known: true,
                    ..row
                };
                for digest in calls {
                    *items.entry(("call", digest)).or_default() += 1;
                }
                for digest in requests {
                    *items.entry(("request", digest)).or_default() += 1;
                }
                for digest in compaction_segments {
                    *items.entry(("compaction", digest)).or_default() += 1;
                }
            }
        }
        self.conn
            .execute_cached(
                "INSERT OR IGNORE INTO transcript_coverage (
                    ingest_event_id, run_id, source_anchor, file, agent, since_ms, until_ms,
                    cutoff, replaces_until_ms, after_cutoff, published, pending, unanswered,
                    unrooted, open_launches, calls_known, broken, continues, engine_verified
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19)",
                params![
                    event.ingest_event_id,
                    event.run_id,
                    anchor,
                    row.file,
                    row.agent,
                    row.since_ms,
                    row.until_ms,
                    row.cutoff,
                    row.replaces_until_ms,
                    row.after_cutoff,
                    row.published,
                    row.pending,
                    row.unanswered,
                    row.unrooted,
                    row.open_launches,
                    row.calls_known,
                    row.broken,
                    row.continues,
                    row.engine_verified,
                ],
            )
            .map_err(error)?;
        for ((kind, digest), calls) in items {
            self.conn
                .execute_cached(
                    "INSERT OR IGNORE INTO transcript_coverage_items (ingest_event_id, kind, digest, calls)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![event.ingest_event_id, kind, digest, calls],
                )
                .map_err(error)?;
        }
        for call in earlier {
            self.conn
                .execute_cached(
                    "INSERT OR IGNORE INTO transcript_earlier_calls (ingest_event_id, call, segment, sent_at_ms, answered)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![event.ingest_event_id, call.call, call.segment, call.sent_at_ms, call.answered],
                )
                .map_err(error)?;
        }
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

    /// Give a record written without an anchor the anchor of its evidence.
    fn apply_anchor_evidence(
        &self,
        run_id: &str,
        record_id: &str,
        anchor: &str,
    ) -> Result<(), String> {
        let error = |err: rusqlite::Error| format!("应用锚点佐证失败: {err}");
        self.conn
            .execute_cached(
                "INSERT OR IGNORE INTO anchor_evidence (run_id, record_id, source_anchor)
                 VALUES (?1, ?2, ?3)",
                params![run_id, record_id, anchor],
            )
            .map_err(error)?;
        if let Ok(key) = RecordKey::decode(record_id) {
            self.conn
                .execute_cached(
                    "UPDATE requests SET source_anchor = ?3
                     WHERE run_id = ?1 AND request_id = ?2 AND source_anchor IS NULL",
                    params![run_id, key.entity(run_id), anchor],
                )
                .map_err(error)?;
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
                .execute_cached(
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
            DesktopRecord::Response(_)
            | DesktopRecord::Usage { .. }
            | DesktopRecord::ToolUpdate { .. } => Ok(false),
        }
    }

    /// 一次同步同时更新 PR 评审记录和该 PR 的全部提交映射。
    pub fn apply_pr_sync(&self, record: &PrSyncRecord) -> Result<(), String> {
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|err| format!("开始 PR 同步事务失败: {err}"))?;
        self.forget_sources()?;
        Self::index_pr(&tx, record)?;
        tx.commit()
            .map_err(|err| format!("提交 PR 同步事务失败: {err}"))
    }

    fn index_pr(tx: &Connection, record: &PrSyncRecord) -> Result<(), String> {
        let pr_number = record.pr_number as i64;
        tx.execute_cached(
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
        // Only a full OID names one commit. A mapping that holds anything
        // else matches nothing here, even a link that holds the same
        // string: an abbreviation resolves only through
        // [`Self::resolve_abbreviated_links`], which asks for PR evidence.
        for mapping in &record.commit_mappings {
            let Some(original_oid) = crate::commit_oid::normalize_full_oid(&mapping.original_oid)
            else {
                continue;
            };
            tx.execute_cached(
                "UPDATE commit_links
                 SET main_oid = ?2, pr_number = ?3, unresolved_reason = ?4
                 WHERE original_oid = ?1",
                params![
                    original_oid,
                    mapping.main_oid,
                    pr_number,
                    mapping.unresolved_reason,
                ],
            )
            .map_err(|err| format!("回填 commit_links.main_oid 失败: {err}"))?;
        }
        Ok(())
    }

    /// Resolve commit links recorded with an abbreviated OID, as `run
    /// link-commit` wrote them before it expanded `--oid`, from the PR
    /// records of the repository. The old writer checked nothing, so a
    /// prefix alone proves nothing: a link resolves only to a commit that
    /// PR evidence ties to it, either its `Agent-Run:` trailer naming the
    /// link's Run (`primary_run_id`) or its PR being the one the link
    /// names. That commit must have a full OID, compared in lowercase, be
    /// the only one across all PR records that starts with the
    /// abbreviation, and the abbreviation
    /// must have at least [`ABBREVIATED_LINK_MIN`] hexadecimal digits. Any
    /// other abbreviated link stays unresolved, with
    /// [`ABBREVIATED_LINK_UNRESOLVED`] unless it already holds a reason.
    ///
    /// Records are never rewritten. In the cache a resolved link takes the
    /// full OID it abbreviates, so it counts once with a full link of the
    /// same commit in the same Run, which it joins. Different commits are
    /// never joined, even when they landed as one.
    ///
    /// It needs every PR record at once, so it runs when the repository is
    /// loaded, after them; [`Self::apply_pr_sync`] matches full OIDs only,
    /// and the cache holds every full OID in lowercase.
    fn resolve_abbreviated_links(
        conn: &Connection,
        records: &[PrSyncRecord],
    ) -> Result<(), String> {
        let links = conn
            .prepare(
                "SELECT run_id, original_oid, pr_number FROM commit_links
                 WHERE main_oid IS NULL ORDER BY run_id, original_oid",
            )
            .and_then(|mut stmt| {
                stmt.query_map([], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, Option<i64>>(2)?,
                    ))
                })?
                .collect::<Result<Vec<_>, _>>()
            })
            .map_err(|err| format!("查询缩写提交关联失败: {err}"))?;
        let mappings: Vec<_> = records
            .iter()
            .flat_map(|record| {
                record.commit_mappings.iter().filter_map(|m| {
                    crate::commit_oid::normalize_full_oid(&m.original_oid)
                        .map(|full| (record.pr_number as i64, full, m))
                })
            })
            .collect();
        let fail = |err: rusqlite::Error| format!("回填缩写提交关联失败: {err}");
        for (run_id, original_oid, linked_pr) in links {
            if !may_abbreviate(&original_oid) {
                continue;
            }
            let prefix = original_oid.to_ascii_lowercase();
            let mut found = mappings
                .iter()
                .filter(|(_, full, _)| full.len() > prefix.len() && full.starts_with(&prefix));
            let resolved = match (found.next(), found.next()) {
                (Some((pr, full, mapping)), None) if prefix.len() >= ABBREVIATED_LINK_MIN => {
                    let attributed = mapping.primary_run_id.as_deref() == Some(run_id.as_str());
                    let named = linked_pr == Some(*pr);
                    ((attributed || named) && linked_pr.is_none_or(|linked| linked == *pr))
                        .then_some((*pr, full, mapping))
                }
                _ => None,
            };
            let Some((pr, full, mapping)) = resolved else {
                // Forty digits that abbreviate nothing are a full SHA-1 OID.
                if prefix.len() != crate::commit_oid::SHA1_HEX {
                    conn.execute_cached(
                        "UPDATE commit_links SET unresolved_reason = ?3
                         WHERE run_id = ?1 AND original_oid = ?2 AND unresolved_reason IS NULL",
                        params![run_id, original_oid, ABBREVIATED_LINK_UNRESOLVED],
                    )
                    .map_err(fail)?;
                }
                continue;
            };
            let joined = conn
                .query_row(
                    "SELECT 1 FROM commit_links WHERE run_id = ?1 AND original_oid = ?2",
                    params![run_id, full],
                    |_| Ok(()),
                )
                .optional()
                .map_err(fail)?
                .is_some();
            if joined {
                // The full link of the same commit already stands for it.
                conn.execute_cached(
                    "DELETE FROM commit_links WHERE run_id = ?1 AND original_oid = ?2",
                    params![run_id, original_oid],
                )
            } else {
                conn.execute_cached(
                    "UPDATE commit_links
                     SET original_oid = ?3, main_oid = ?4, pr_number = ?5, unresolved_reason = ?6
                     WHERE run_id = ?1 AND original_oid = ?2",
                    params![
                        run_id,
                        original_oid,
                        full,
                        mapping.main_oid,
                        pr,
                        mapping.unresolved_reason
                    ],
                )
            }
            .map_err(fail)?;
        }
        Ok(())
    }

    pub fn commit_link_main_oid(
        &self,
        run_id: &str,
        original_oid: &str,
    ) -> Result<(Option<String>, Option<String>), String> {
        let original_oid = crate::commit_oid::normalize_full_oid(original_oid)
            .map_or(Cow::Borrowed(original_oid), Cow::Owned);
        self.conn
            .query_row(
                "SELECT main_oid, unresolved_reason FROM commit_links WHERE run_id = ?1 AND original_oid = ?2",
                params![run_id, original_oid],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|err| format!("查询 commit_links 失败: {err}"))
    }

    fn load_run_files(
        &mut self,
        files: &[PathBuf],
        mut admission: Admission,
        dataset: &str,
        datasets: Option<&crate::work_item::Datasets>,
        inspect: &mut impl FnMut(&EventEnvelope, bool),
    ) -> Result<usize, String> {
        let mut total = 0;
        let mut file_claims = crate::rules::ClaimRegistry::default();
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
                admission.observe(&ev)?;
                if (crate::outcomes::fact(&ev).is_some()
                    || crate::adapters::codex::tools::is_direct(&ev)
                    || Admission::compaction_request(&ev)
                    || crate::observations::planner::binding(&ev).is_some()
                    || crate::observations::planner::origin(&ev).is_some()
                    || crate::execution::member(&ev).is_some())
                    && let Some(problem) = file_claims
                        .insert(&crate::identity::claims(&ev), file)
                        .first()
                {
                    return Err(problem.to_string());
                }
                inspect(&ev, true);
                events.push(ev);
            }
            if events.iter().any(|e| {
                matches!(&e.payload, EventPayload::RunEnded { tool_gaps, .. } if !tool_gaps.is_empty())
                    || crate::observations::host_fact(e).is_some()
                    || crate::outcomes::fact(e).is_some()
                    || crate::attribution::cross_run(e)
                    || crate::codex_meter::fact(e).is_some()
                    || matches!(&e.payload, EventPayload::RunStarted { harness_id, .. }
                        if harness_id == crate::identity::T3_DESKTOP)
            }) {
                let mut checker = crate::rules::RunChecker::new(&events[0].run_id);
                for (i, event) in events.iter().enumerate() {
                    if let Some(problem) = crate::rules::record_violations(event).first() {
                        return Err(format!("{}:{}: {problem}", file.display(), i + 1));
                    }
                    checker.push(i + 1, event);
                }
                if let Some((line, violation)) = checker.finish().first() {
                    return Err(format!("{}:{line}: {violation}", file.display()));
                }
            } else {
                // Direct files otherwise use the per-record projection rules.
                // A supplement still needs its original in this same file.
                crate::adapters::codex::tools::check(events.iter())
                    .map_err(|code| format!("{}: {code}", file.display()))?;
            }
            if events.iter().any(crate::attribution::cross_run) {
                let expected = file.file_stem().and_then(|s| s.to_str());
                for e in &events {
                    if Some(e.run_id.as_str()) != expected {
                        return Err("run_id_mismatch".into());
                    }
                    if let Some(c) = crate::attribution::change(e) {
                        c.check_dataset(dataset, datasets)?;
                    }
                    if let Some(r) = crate::registration::fact(e) {
                        r.check_dataset(dataset, datasets)?;
                        r.check_location(file)?;
                    }
                    if let Some(w) = crate::work::fact(e) {
                        w.check_dataset(dataset, datasets)?;
                    }
                }
            }
            total += self.ingest_events(&events)?;
        }
        admission.finish(self)?;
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
        inspect: &mut impl FnMut(&EventEnvelope, bool),
    ) -> Result<Vec<String>, String> {
        let text = fs::read_to_string(file)
            .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
        let mut invalid = Vec::new();
        for (idx, line) in text.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            // Decode every record: a text filter would miss escaped JSON.
            let ev: EventEnvelope = serde_json::from_str(line).map_err(|err| {
                format!("{} 第 {} 行 JSON 解析失败: {err}", file.display(), idx + 1)
            })?;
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
                    inspect(&ev, false);
                    self.observe_counter(&ev, key, None)?;
                }
                _ => invalid.push(format!(
                    "{} 第 {} 行的累计记录没有有效的计数流键",
                    file.display(),
                    idx + 1
                )),
            }
        }
        Ok(invalid)
    }

    /// 从数据仓目录（`data/v1/repos/<repo>`）重建本地 SQLite。
    ///
    /// The projection is replaced, in one transaction, by the one that the
    /// business repo's current files define: what an earlier load saw never
    /// remains. A failure leaves the previous projection.
    pub fn load_repo_dir(&mut self, repo_data_dir: &Path) -> Result<usize, String> {
        self.atomically(|db| db.reload_repo_dir(repo_data_dir, |_, _| {}))
    }

    /// Rebuild for validation or an explicit sync. Read-only reports may still
    /// diagnose stale selections, but cannot charge them.
    pub fn rebuild_repo_dir(&mut self, dir: &Path) -> Result<usize, String> {
        let sources = reuse::Sources::of(dir);
        self.load_stamped(dir, sources, |db| {
            db.validate_links().map_err(str::to_owned)
        })
    }

    fn reload_repo_dir(
        &mut self,
        repo_data_dir: &Path,
        inspect: impl FnMut(&EventEnvelope, bool),
    ) -> Result<usize, String> {
        self.load_with_pr(repo_data_dir, inspect, None)
    }

    fn load_with_pr(
        &mut self,
        repo_data_dir: &Path,
        mut inspect: impl FnMut(&EventEnvelope, bool),
        replacement: Option<(&PrSyncRecord, &mut RewriteSummary)>,
    ) -> Result<usize, String> {
        for table in DERIVED_TABLES {
            self.conn
                .execute(&format!("DELETE FROM {table}"), [])
                .map_err(|err| format!("清空投影失败: {err}"))?;
        }
        self.dirty_streams.clear();
        let (repos, key) = repo_location(repo_data_dir)?;
        self.meter_context = Some(repos.to_path_buf());
        let repo_data_dir = repos.join(&key);
        let exists = repo_data_dir
            .try_exists()
            .map_err(|err| format!("访问 {} 失败: {err}", repo_data_dir.display()))?;
        let mut layout = ReadLayout::new(repos);
        let mut sources = if exists {
            repo_sources(&mut layout, Some(&repo_data_dir)).map_err(SourceError::into_message)?
        } else {
            RepoSources::default()
        };
        // A new dataset can still receive an incremental batch. Reserve
        // claims across the data root even before its first file exists.
        let mut admission = Admission::default();
        let endpoints = sources.exclude_drafts(&layout, |event| admission.reserve_draft(event))?;
        if !admission.draft_owners.is_empty() {
            self.set_state(
                DRAFT_ENDPOINTS,
                &serde_json::to_string(&endpoints).map_err(|e| e.to_string())?,
            )?;
        }
        if !exists {
            admission.finish(self)?;
            return Ok(0);
        }
        // Project each Run file as it is read. Only counter readings wait for
        // the end, so memory does not grow with the data repository.
        self.defer_recompute = true;
        let datasets = crate::layout::data_root_of(repos)
            .and_then(|root| crate::work_item::Datasets::load(root).ok().flatten());
        let loaded = self.load_run_files(
            &sources.runs,
            admission,
            &key,
            datasets.as_ref(),
            &mut inspect,
        );
        self.defer_recompute = false;
        let total = loaded?;
        self.check_member_graph(endpoints)?;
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
                match self.load_context_readings(file, &streams, &mut inspect) {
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
        self.recompute_meters(Some(repos))?;

        let mut errors = Vec::new();
        let mut linked = Vec::new();
        let mut prs = Vec::new();
        for file in sources.records {
            let text = fs::read_to_string(&file)
                .map_err(|err| format!("读取 {} 失败: {err}", file.display()))?;
            let raw: serde_json::Value = serde_json::from_str(&text)
                .map_err(|err| format!("{}: JSON 语法错误: {err}", file.display()))?;
            if links::is_source(&file, &raw) {
                linked.push((file, text));
                continue;
            }
            if !is_pr_source(&file, &raw) {
                continue;
            }
            match parse_pr_source(&mut layout, &file, &text) {
                Ok(rec) if rec.repo == key => {
                    if replacement
                        .as_ref()
                        .is_some_and(|(pr, _)| pr.pr_number == rec.pr_number)
                    {
                        continue;
                    }
                    Self::index_pr(&self.conn, &rec)?;
                    prs.push(rec);
                }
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
        if let Some((record, _)) = &replacement {
            Self::index_pr(&self.conn, record)?;
            prs.push((*record).clone());
        }
        Self::resolve_abbreviated_links(&self.conn, &prs)?;
        rewrites::project(&self.conn, &prs, replacement)?;
        for (file, text) in linked {
            self.index_links(&mut layout, repos, &key, &file, text.as_bytes())
                .map_err(str::to_owned)?;
        }
        Ok(total)
    }

    /// 列出历史 Run（可按 task_id、status 过滤）。
    pub fn list_runs(
        &self,
        task_filter: Option<&str>,
        status_filter: Option<&str>,
    ) -> Result<Vec<RunListRow>, String> {
        Ok(self
            .run_rows(task_filter, status_filter, RunFilter::default())?
            .into_iter()
            .map(|info| info.row)
            .collect())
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
        self.read_snapshot(|| self.read_global_summary())
    }

    fn read_global_summary(&self) -> Result<GlobalSummary, String> {
        let total_tasks: i64 = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM (
                     SELECT task_id FROM run_tasks UNION SELECT task_id FROM pr_reviews
                 ) WHERE task_id IS NOT NULL AND task_id <> ''",
                [],
                |r| r.get(0),
            )
            .map_err(|err| format!("查询任务数失败: {err}"))?;
        let total_runs: i64 = self
            .conn
            .query_row("SELECT COUNT(1) FROM runs", [], |r| r.get(0))
            .map_err(|err| format!("查询运行数失败: {err}"))?;
        // Exactly one row per non-complete Run, including unknown coverage.
        let gaps = self.coverage_rows()?;
        let complete_runs = total_runs - gaps.len() as i64;
        let lower_bound_runs = gaps.iter().filter(|row| row.lower_bound_only()).count();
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
                "SELECT (SELECT COUNT(1) FROM tool_calls WHERE parent_tool_call_id IS NULL)
                      + (SELECT COUNT(DISTINCT json_extract(fact,'$.call'))
                         FROM execution_observations
                         WHERE inventory=0 AND json_extract(fact,'$.observation')='tool_attempt')",
                [],
                |r| r.get(0),
            )
            .map_err(|err| format!("查询工具数失败: {err}"))?;

        let mut model_effort_requests = BTreeMap::new();
        let mut stmt = self
            .conn
            .prepare(
                "SELECT source, raw_model_id, COALESCE(effective_effort, 'unspecified'), COUNT(1)
                 FROM requests WHERE NOT (source = ?1 AND scope = 'run_self')
                 GROUP BY source, raw_model_id, COALESCE(effective_effort, 'unspecified')",
            )
            .map_err(|err| format!("查询模型档位分布失败: {err}"))?;
        let rows = stmt
            .query_map([DESKTOP_SOURCE], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)? as usize,
                ))
            })
            .map_err(|err| format!("读取模型档位分布失败: {err}"))?;
        let mut unregistered_models = BTreeSet::new();
        for item in rows {
            let (source, raw, eff, count) =
                item.map_err(|err| format!("解析档位分布失败: {err}"))?;
            let model = crate::model::canonical(&source, &raw);
            note_unregistered(&mut unregistered_models, &model);
            // An effort that the model name carries is the requested one,
            // which outranks the configured effort the record states.
            let eff = model.effort.unwrap_or(&eff);
            *model_effort_requests
                .entry(format!("{}[{eff}]", model.id))
                .or_insert(0) += count;
        }

        Ok(GlobalSummary {
            request_coverage: self.repository_requests()?,
            total_tasks: total_tasks as usize,
            pr_rework: self.pr_rework_summary(None)?,
            total_runs: total_runs as usize,
            complete_runs: complete_runs as usize,
            lower_bound_runs,
            failed_or_cancelled_runs: failed_or_cancelled_runs as usize,
            total_requests: model_effort_requests.values().sum(),
            total_tool_calls: total_tool_calls as usize,
            model_effort_requests,
            unregistered_models: unregistered_models.into_iter().collect(),
        })
    }

    /// Project a single Run without borrowing counts or model observations
    /// from the other Runs that establish its T3 interval coverage.
    pub fn run_evidence(
        &self,
        run: &str,
    ) -> Result<
        (
            crate::request_coverage::RequestCounts,
            evidence::ModelEvidence,
        ),
        String,
    > {
        let mut counts = crate::request_coverage::RequestCoverage::default();
        let mut models = evidence::ModelEvidence::default();
        for record in self.measurements(run)? {
            if record.kind == RecordKind::Request {
                counts.observe_entity(&record.request_id);
            }
            models.observe(&record);
        }
        Ok((counts.for_runs(&[self.run_proof(run)?]), models))
    }

    /// Visit member identities without loading or pricing usage for a
    /// second time. Summaries and cumulative readings never name members.
    fn repository_requests(&self) -> Result<crate::request_coverage::RequestCounts, String> {
        let read = || -> rusqlite::Result<_> {
            let mut members = crate::request_coverage::RequestCoverage::default();
            let mut stmt = self.conn.prepare(
                "SELECT request_id FROM requests WHERE metric_mode = 'delta'
                 AND NOT (source = ?1 AND scope = 'run_self')",
            )?;
            let mut rows = stmt.query([DESKTOP_SOURCE])?;
            while let Some(row) = rows.next()? {
                members.observe_entity(&row.get::<_, String>(0)?);
            }
            Ok(members)
        };
        let members = read().map_err(|err| format!("查询请求覆盖失败: {err}"))?;
        let mut stmt = self
            .conn
            .prepare("SELECT run_id, harness_id FROM runs")
            .map_err(|e| e.to_string())?;
        let mut rows = stmt.query([]).map_err(|e| e.to_string())?;
        let mut proofs = Vec::new();
        while let Some(row) = rows.next().map_err(|e| e.to_string())? {
            let harness: String = row.get(1).map_err(|e| e.to_string())?;
            proofs.push(
                if matches!(
                    harness.as_str(),
                    crate::identity::T3_DESKTOP | crate::codex_meter::HARNESS
                ) {
                    self.run_proof(&row.get::<_, String>(0).map_err(|e| e.to_string())?)?
                } else {
                    Default::default()
                },
            );
        }
        if let Some(proof) = proofs.first_mut() {
            proof.missing_turn |= self.missing_member_turn(None)?;
        }
        Ok(members.for_runs(&proofs))
    }

    /// 诊断采集缺口与未解析主干提交（`art report doctor`）。
    /// Every Run that is not complete, with what it declared and its
    /// coverage, in Run ID order.
    fn coverage_rows(&self) -> Result<Vec<CoverageRow>, String> {
        let mut stmt = self
            .prepare_coverage(
                "SELECT r.run_id, (SELECT group_concat(t.task_id, ',' ORDER BY t.task_id)
                                   FROM run_tasks t WHERE t.run_id = r.run_id),
                        COALESCE(r.coverage, 'unknown'), r.coverage_reason,
                        COALESCE(r.completeness, 'unknown'), r.gap_reason,
                        (SELECT group_concat(c.check_name, ',' ORDER BY c.check_name)
                         FROM checks c WHERE c.run_id = r.run_id)
                 FROM run_coverage r
                 WHERE r.coverage IS NULL OR r.coverage != 'complete'
                 ORDER BY r.run_id ASC",
            )
            .map_err(|err| format!("查询缺口失败: {err}"))?;
        let mut rows = stmt
            .query_map([], |row| {
                Ok(CoverageRow {
                    gap: CompletenessGap {
                        run_id: row.get(0)?,
                        task_ids: split_task_ids(row.get(1)?),
                        completeness: row.get(2)?,
                        gap_reason: row.get(3)?,
                        coverage_checks: split_task_ids(row.get(6)?),
                    },
                    declared: row.get(4)?,
                    declared_reason: row.get(5)?,
                })
            })
            .map_err(|err| format!("读取缺口失败: {err}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|err| format!("解析缺口失败: {err}"))?;
        for row in &mut rows {
            self.current_gap_reason(&row.gap.run_id, &mut row.gap.gap_reason)?;
        }
        Ok(rows)
    }

    /// Runs without an end that started before `before_ms`.
    ///
    /// # Errors
    /// Returns a failed query.
    pub fn open_runs(&self, before_ms: i64) -> Result<Vec<OpenRun>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT r.run_id, (SELECT group_concat(t.task_id, ',' ORDER BY t.task_id)
                                   FROM run_tasks t WHERE t.run_id = r.run_id),
                        r.started_at_ms
                 FROM runs r
                 WHERE r.ended_at_ms IS NULL AND r.started_at_ms < ?1
                 ORDER BY r.started_at_ms ASC, r.run_id ASC",
            )
            .map_err(|err| format!("查询未结束的 Run 失败: {err}"))?;
        stmt.query_map([before_ms], |row| {
            Ok(OpenRun {
                run_id: row.get(0)?,
                task_ids: split_task_ids(row.get(1)?),
                started_at_ms: row.get(2)?,
            })
        })
        .map_err(|err| format!("读取未结束的 Run 失败: {err}"))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|err| format!("解析未结束的 Run 失败: {err}"))
    }

    pub fn doctor_report(&self) -> Result<DoctorReport, String> {
        self.read_snapshot(|| self.read_doctor())
    }

    fn read_doctor(&self) -> Result<DoctorReport, String> {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
            });
        let open_runs =
            self.open_runs(now_ms.saturating_sub(crate::deferred::OPEN_RUN_AFTER_MS))?;
        let (lower_bound_runs, completeness_gaps): (Vec<_>, Vec<_>) = self
            .coverage_rows()?
            .into_iter()
            .partition(CoverageRow::lower_bound_only);
        let completeness_gaps = completeness_gaps.into_iter().map(|row| row.gap).collect();
        let lower_bound_runs = lower_bound_runs.into_iter().map(|row| row.gap).collect();

        let mut unres_stmt = self
            .conn
            .prepare(
                "SELECT run_id, original_oid, pr_number,
                    COALESCE(unresolved_reason, CASE WHEN length(original_oid) IN (40,64)
                      AND EXISTS(SELECT 1 FROM run_tasks t JOIN pr_reviews p USING(task_id)
                                 WHERE t.run_id=c.run_id)
                      THEN 'unmapped_commit: check final PR range or supply --rewrite for a rebased link'
                    END), rewrite_candidates
                 FROM commit_links c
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
                    rewrite_candidates: row
                        .get::<_, Option<String>>(4)?
                        .map(|s| serde_json::from_str(&s))
                        .transpose()
                        .map_err(|err| {
                            rusqlite::Error::FromSqlConversionFailure(
                                4,
                                rusqlite::types::Type::Text,
                                Box::new(err),
                            )
                        })?
                        .unwrap_or_default(),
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

        let mut model_stmt = self
            .conn
            .prepare("SELECT DISTINCT source, COALESCE(raw_model_id, '') FROM requests")
            .map_err(|err| format!("查询请求模型失败: {err}"))?;
        let mut unregistered_models = BTreeSet::new();
        for row in model_stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(|err| format!("读取请求模型失败: {err}"))?
        {
            let (source, raw) = row.map_err(|err| format!("解析请求模型失败: {err}"))?;
            note_unregistered(
                &mut unregistered_models,
                &crate::model::canonical(&source, &raw),
            );
        }

        let runs = self.run_rows(None, None, RunFilter::default())?;
        let mut unpriced_models = BTreeSet::new();
        let mut unpriced_missing_timestamp_requests = 0_u64;
        let mut unpriced_before_pricelist_requests = 0_u64;
        let mut unpriced_missing_rate_requests = 0_u64;
        let mut unpriced_missing_rates = BTreeSet::new();
        let mut unpriced_incomplete_usage_requests = 0_u64;
        let mut model_evidence = evidence::ModelEvidence::default();
        let mut member_gaps = members::Gaps::default();
        let mut receipts = Vec::new();
        let mut diagnose =
            |run_id: &str, records: &[measurements::Measurement]| -> Result<(), String> {
                let scope = self.member_scope(run_id)?;
                member_gaps.observe(run_id, &scope);
                receipts.extend(
                    scope
                        .results
                        .into_iter()
                        .map(|obs| (run_id.to_owned(), obs)),
                );
                for record in records {
                    if !record.subset_only
                        && !record
                            .request_id
                            .split_once(':')
                            .is_some_and(|(_, k)| scope.seeds.contains_key(k))
                    {
                        member_gaps.unmeasured_records += 1;
                    }
                    model_evidence.observe(record);
                    if let Some(model) = record
                        .hosted_models
                        .as_ref()
                        .and_then(|m| m.provider_reported.reported())
                    {
                        note_unregistered(&mut unregistered_models, model);
                    }
                    let mut saw_missing_timestamp = false;
                    let mut saw_before_pricelist = false;
                    let mut saw_missing_rate = false;
                    let mut saw_incomplete_usage = false;
                    for gap in &record.pricing_gaps {
                        match gap {
                            PricingGap::ModelNotInPricelist(model_id) => {
                                unpriced_models.insert(model_id.clone());
                            }
                            PricingGap::MissingTimestamp => saw_missing_timestamp = true,
                            PricingGap::BeforeEarliestEffectiveDate => saw_before_pricelist = true,
                            PricingGap::MissingRate(missing) => {
                                saw_missing_rate = true;
                                unpriced_missing_rates.insert(missing.clone());
                            }
                            PricingGap::IncompleteUsage => saw_incomplete_usage = true,
                            PricingGap::UnregisteredOrUnknownModel
                            | PricingGap::MissingProviderModel
                            | PricingGap::ConflictingProviderModels
                            | PricingGap::HistoricalPricelistVersionUnknown => {}
                        }
                    }
                    unpriced_missing_timestamp_requests += u64::from(saw_missing_timestamp);
                    unpriced_before_pricelist_requests += u64::from(saw_before_pricelist);
                    unpriced_missing_rate_requests += u64::from(saw_missing_rate);
                    unpriced_incomplete_usage_requests += u64::from(saw_incomplete_usage);
                }
                Ok(())
            };
        let projection =
            self.read_population(&runs, |run, records| diagnose(&run.row.run_id, records))?;
        // Public Rust callers can project records before a Run start. They
        // still participate in diagnostics, without inventing a Run.
        let mut orphans = self.conn.prepare(
            "SELECT owner FROM member_scopes WHERE NOT EXISTS (SELECT 1 FROM runs WHERE run_id=owner)"
        ).map_err(|e| e.to_string())?;
        for owner in orphans
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| e.to_string())?
        {
            let id = owner.map_err(|e| e.to_string())?;
            diagnose(&id, &self.measurements(&id)?)?;
        }
        let end_declarations = runs
            .iter()
            .filter_map(|run| {
                let end = run.row.end_declaration.as_ref()?;
                (!end.tool_gaps.is_empty()).then(|| (run.row.run_id.clone(), end.clone()))
            })
            .collect();
        let pricelist_version = agent_run_registry::pricelist()
            .ok()
            .map(|pl| pl.pricelist_version().to_owned());

        member_gaps.results = members::analysis::result_gaps(self, receipts)?;
        member_gaps.missing_t3_turn = self.missing_member_turn(None)?;
        let request_coverage = self.repository_requests()?;
        Ok(DoctorReport {
            metric_coverage: projection.evidence.project(
                &projection.proof,
                &request_coverage,
                metrics::Selection::default(),
            ),
            end_declarations,
            member_gaps,
            model_evidence,
            request_coverage,
            completeness_gaps,
            lower_bound_runs,
            open_runs,
            unresolved_commits,
            missing_rework_rounds,
            unregistered_models: unregistered_models.into_iter().collect(),
            registry_version: agent_run_registry::VERSION.to_owned(),
            pricelist_version,
            unpriced_models: unpriced_models.into_iter().collect(),
            unpriced_missing_timestamp_requests,
            unpriced_before_pricelist_requests,
            unpriced_missing_rate_requests,
            unpriced_missing_rates: unpriced_missing_rates.into_iter().collect(),
            unpriced_incomplete_usage_requests,
            art_pin: None,
        })
    }

    // Task and breakdown consume the same projected measurements and the
    // same coverage forest. Each caller can observe a row before cover takes
    // ownership, without a second query or adding up overlapping Run totals.
    fn task_coverage<'a>(
        &self,
        runs: &'a [details::RunInfo],
        mut observe: impl FnMut(&'a details::RunInfo, &measurements::Measurement) -> Result<(), String>,
    ) -> Result<metrics::Projection<'a>, String> {
        self.read_population(runs, |run, records| {
            records.iter().try_for_each(|record| observe(run, record))
        })
    }

    fn read_population<'a>(
        &self,
        runs: &'a [details::RunInfo],
        mut observe: impl FnMut(
            &'a details::RunInfo,
            &[measurements::Measurement],
        ) -> Result<(), String>,
    ) -> Result<metrics::Projection<'a>, String> {
        let mut collector = metrics::Collector::default();
        let mut members = crate::request_coverage::RequestCoverage::default();
        let mut usage = HashMap::<&str, RunUsage>::new();
        let mut nodes = Vec::with_capacity(runs.len());
        let mut counters = measurements::TaskCounters::default();
        let ties = measurements::counter_ties(runs);
        for run in runs {
            let run_id = run.row.run_id.as_str();
            nodes.push(RunNode {
                run_id,
                parent_run_id: run.parent_run_id.as_deref(),
                missing_usage: run.missing_usage,
            });
            let records = self.measurements(run_id)?;
            collector.read(self, run, &records)?;
            observe(run, &records)?;
            for mut record in records {
                record.observe_request(&mut members);
                if ties {
                    counters.collect(run, &mut record);
                }
                usage.entry(run_id).or_default().push(record.row);
            }
        }
        let coverage = counters.cover(self, &nodes, usage)?;
        let (evidence, outcomes) = collector.finish();
        let requests = members.for_runs(runs.iter().map(|run| &run.proof));
        Ok(metrics::Projection {
            proof: coverage,
            requests,
            evidence,
            outcomes,
        })
    }

    /// 按 Task 汇总质量/投入/耗时与覆盖率（严格执行父子作用域互斥与 null 语义保留）。
    pub fn task_summary(&self, task_id: &str) -> Result<TaskSummary, String> {
        self.task_member_summary(task_id, &[task_id.to_owned()], false)
    }

    /// Keep the original task report and its optional member union on
    /// the same SQLite snapshot, including when a cache is shared.
    pub fn task_member_summary(
        &self,
        task_id: &str,
        items: &[String],
        details: bool,
    ) -> Result<TaskSummary, String> {
        self.read_snapshot(|| self.read_task_summary(task_id, items, details))
    }

    /// Let every read see the same content of a shared cache file until the
    /// guard is dropped. An open transaction already does.
    fn snapshot(&self) -> rusqlite::Result<Option<rusqlite::Transaction<'_>>> {
        self.conn
            .is_autocommit()
            .then(|| self.conn.unchecked_transaction())
            .transpose()
    }

    fn read_snapshot<T>(&self, read: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
        let _snapshot = self.snapshot().map_err(|e| e.to_string())?;
        read()
    }

    fn read_task_summary(
        &self,
        task_id: &str,
        items: &[String],
        details: bool,
    ) -> Result<TaskSummary, String> {
        let runs = self.run_rows(Some(task_id), None, RunFilter::default())?;
        let mut effort_distribution: BTreeMap<String, usize> = BTreeMap::new();
        let mut unregistered_models: BTreeSet<String> = BTreeSet::new();
        let mut single_model_requests = 0usize;
        let mut run_level_usage_summaries = 0usize;
        let mut cumulative_turn_snapshots = 0usize;
        let mut turn_usage_records = 0usize;
        let mut run_has_missing_baseline: HashSet<&str> = HashSet::new();
        let mut inferred_initial_output = false;
        let mut pricing_gaps: BTreeSet<String> = BTreeSet::new();

        let mut model_evidence = evidence::ModelEvidence::default();
        let projection = self.task_coverage(&runs, |run, item| {
            model_evidence.observe(item);
            if let Some(m) = item
                .hosted_models
                .as_ref()
                .and_then(|m| m.provider_reported.reported())
            {
                note_unregistered(&mut unregistered_models, m);
            }
            for gap in &item.pricing_gaps {
                pricing_gaps.insert(gap.code());
            }
            match item.kind {
                RecordKind::Summary => run_level_usage_summaries += 1,
                RecordKind::Snapshot => cumulative_turn_snapshots += 1,
                RecordKind::Turn => turn_usage_records += 1,
                RecordKind::Request => {
                    single_model_requests += 1;
                }
            }
            if item.missing_baseline {
                run_has_missing_baseline.insert(run.row.run_id.as_str());
                inferred_initial_output |= item.inferred_initial_output;
            }
            if let Some(model) = &item.model {
                note_unregistered(&mut unregistered_models, model);
                *effort_distribution
                    .entry(format!("{}[{}]", model.id, item.effort))
                    .or_insert(0) += 1;
            }
            Ok(())
        })?;
        let metric_coverage = projection.metrics();
        let metrics::Projection {
            proof: coverage,
            requests: request_coverage,
            evidence,
            outcomes,
        } = projection;
        let observed_request_latency_count = metric_coverage.requests_with_latency.sample.measured;
        let mut coverage_warnings = coverage.warnings;
        for w in coverage.cost_warnings {
            if !coverage_warnings.contains(&w) {
                coverage_warnings.push(w);
            }
        }
        let mut uncertain_coverage =
            !coverage.unmeasured_runs.is_empty() || !coverage_warnings.is_empty();
        if coverage
            .token_runs
            .iter()
            .any(|id| run_has_missing_baseline.contains(id))
        {
            uncertain_coverage = true;
            let message = if inferred_initial_output {
                "missing_initial_baseline: 存在缺失初始基线的累计流，已根据推理量确定部分首段输出增量"
            } else {
                "missing_initial_baseline: 存在缺失初始基线的累计流，缺少基线的字段完整值未知"
            };
            coverage_warnings.push(message.to_string());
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
        for info in &runs {
            let r = &info.row;
            if matches!(
                r.status.as_deref(),
                Some("failed" | "cancelled" | "aborted")
            ) {
                failed_or_cancelled_runs += 1;
            }
            if r.commit_count == 0 {
                no_commit_runs += 1;
            }

            if r.completeness.as_deref() == Some("complete") {
                complete_runs += 1;
            } else {
                uncertain_coverage = true;
                if let Some(reason) = &r.gap_reason {
                    coverage_warnings.push(format!("run `{}`: {reason}", r.run_id));
                }
            }
            let mut retired = self
                .conn
                .prepare_cached(
                    "SELECT source, COUNT(1) FROM retired_records WHERE run_id = ?1
                     GROUP BY source ORDER BY source",
                )
                .map_err(|err| format!("读取退役记录失败: {err}"))?;
            let found = retired
                .query_map(params![r.run_id], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                })
                .and_then(Iterator::collect::<Result<Vec<_>, _>>)
                .map_err(|err| format!("读取退役记录失败: {err}"))?;
            for (source, count) in found {
                coverage_warnings.push(format!(
                    "retired_source: run `{}` 有 {count} 条已退役来源 `{source}` 的记录，不计入用量，该 Run 及其所在树的完整值未知；可从原始会话转录重新采集该 Run",
                    r.run_id
                ));
            }
        }

        let cost_evidence = coverage
            .cost
            .as_ref()
            .map(|c| c.to_evidence(agent_run_registry::pricelist().ok()))
            .unwrap_or_default();
        let run_api_duration_ms = match metric_coverage.run_api_duration_ms.estimate {
            metrics::Estimate::Exact(ms) => Some(ms),
            _ => None,
        };
        let observed_run_api_duration_ms = coverage.api.map(|a| a.lo);

        let request_count_known = if runs
            .iter()
            .any(|r| r.harness_id == crate::identity::T3_DESKTOP || r.proof.requires_manifest)
        {
            request_coverage.request_count_known
        } else {
            single_model_requests > 0
                && run_level_usage_summaries == 0
                && cumulative_turn_snapshots == 0
                && turn_usage_records == 0
                && !runs.iter().any(|run| run.missing_usage)
        };
        let request_latency_known = request_count_known
            && single_model_requests > 0
            && observed_request_latency_count == single_model_requests;
        if single_model_requests == 0 && run_level_usage_summaries + turn_usage_records > 0 {
            coverage_warnings.push("观测到 0 条逐请求记录，实际请求数与单次延迟未知".to_string());
        }

        let run_list: Vec<_> = runs.into_iter().map(|info| info.row).collect();
        let outcomes = outcomes.finish(request_coverage.request_count_known, self.redo(task_id)?);
        let tool_logical_calls = evidence.legacy_calls + outcomes.tools.logical_calls;
        let tool_total_attempts = evidence.legacy_attempts + outcomes.tools.attempts as u64;
        Ok(TaskSummary {
            metric_coverage,
            member_work: self.member_work(items, details, RunFilter::default())?,
            outcomes,
            task_id: task_id.to_string(),
            pr_rework: self.pr_rework_summary(Some(task_id))?,
            total_runs: run_list.len(),
            shared_runs: run_list.iter().filter(|run| run.shared).count(),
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
            estimated_cost_usd: cost_evidence.estimated_cost_usd,
            observed_estimated_cost_usd: cost_evidence.observed_estimated_cost_usd,
            cost_basis: cost_evidence.cost_basis,
            cost_by_basis: cost_evidence.cost_by_basis,
            pricelist_versions: cost_evidence.pricelist_versions,
            pricelist: cost_evidence.pricelist,
            pricing_gaps: {
                pricing_gaps.extend(cost_evidence.pricing_gaps.iter().cloned());
                pricing_gaps.into_iter().collect()
            },
            run_api_duration_ms,
            observed_run_api_duration_ms,
            single_model_requests,
            model_evidence,
            request_coverage,
            run_level_usage_summaries,
            cumulative_turn_snapshots,
            turn_usage_records,
            request_count_known,
            request_latency_known,
            effort_distribution,
            unregistered_models: unregistered_models.into_iter().collect(),
            tool_logical_calls,
            tool_total_attempts,
            tool_cumulative_time_ms: u64::try_from(evidence.cumulative).unwrap_or(u64::MAX),
            tool_active_time_ms: u64::try_from(evidence.active).unwrap_or(u64::MAX),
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
    let (mut files, unreadable) = match located {
        Ok(found) => found,
        Err(_) => {
            let mut layout = ReadLayout::new(repos);
            let all = repo_sources_partial(&mut layout, None).map_err(SourceError::into_message)?;
            (all.runs, all.unreadable)
        }
    };
    if let Some(root) = crate::layout::data_root_of(repos) {
        crate::write::drafts::exclude(root, &mut files, |_| Ok(()))?;
    }
    Ok((files, unreadable))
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

/// Whether a record declares one gap reason. Reasons are a comma-separated
/// list, so a reason is matched as a whole item.
fn declares_gap(gap_reason: Option<&str>, reason: &str) -> bool {
    gap_reason.is_some_and(|reasons| {
        reasons
            .split(',')
            .map(str::trim)
            .any(|declared| declared == reason)
    })
}

fn sql(value: Option<u64>) -> Option<i64> {
    value.map(|v| i64::try_from(v).unwrap_or(i64::MAX))
}

/// Record one field of one Copilot request, as exact or as a lower bound.
fn set_field(
    exact: &mut [Option<u64>; usage::FIELDS],
    lower: &mut [Option<u64>; usage::FIELDS],
    idx: usize,
    value: Option<i64>,
    lower_bound: bool,
) {
    let Some(value) = value else { return };
    let value = u64::try_from(value).unwrap_or(u64::MAX);
    if lower_bound {
        lower[idx] = Some(value);
    } else {
        exact[idx] = Some(value);
    }
}

/// The usage field a Copilot field-evidence row names.
fn field_index(field: &str) -> Option<usize> {
    match field {
        "input_tokens" => Some(usage::INPUT),
        "cache_read_tokens" => Some(usage::CACHE_READ),
        "cache_write_tokens" => Some(usage::CACHE_WRITE),
        "output_tokens" => Some(usage::OUTPUT),
        "reasoning_tokens" => Some(usage::REASONING),
        _ => None,
    }
}

/// What one request record states, as stored for merging.
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
struct RequestFact {
    request_id: String,
    run_id: String,
    native_message_id: Option<String>,
    source: String,
    source_anchor: Option<String>,
    raw_model_id: String,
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
    #[serde(default)]
    cost_basis: Option<String>,
    #[serde(default)]
    started_at_ms: Option<i64>,
    #[serde(default)]
    recorded_at_ms: Option<i64>,
    /// Upstream end of the request, when known.
    ended_at_ms: Option<i64>,
    /// The usage it discloses; closed once, when the request is projected.
    bounds: Bounds,
    metadata_revision: i64,
}

impl RequestFact {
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

/// The work items of a Run as `group_concat` joins them. A work item ID
/// holds no comma.
/// A coverage proof as `transcript_coverage` holds it.
#[derive(Default)]
struct TranscriptCoverageRow {
    file: &'static str,
    agent: Option<String>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    cutoff: bool,
    replaces_until_ms: Option<i64>,
    after_cutoff: bool,
    published: i64,
    pending: i64,
    unanswered: i64,
    unrooted: i64,
    open_launches: i64,
    calls_known: bool,
    broken: bool,
    continues: bool,
    engine_verified: Option<bool>,
}

/// Whether every `<entrypoint>@<x.y.z>` of a main proof is an entry point
/// that a measurement verified, from the engine it was measured on; `None`
/// when the proof names none.
fn engines_verified(engines: &[String]) -> Option<bool> {
    if engines.is_empty() {
        return None;
    }
    Some(engines.iter().all(|entry| {
        crate::schema::engine_entry(entry).is_some_and(|(point, version)| {
            crate::adapters::claude_transcript::VERIFIED_ENTRIES
                .iter()
                .any(|(verified, from)| *verified == point && version >= *from)
        })
    }))
}

fn split_task_ids(joined: Option<String>) -> Vec<String> {
    joined
        .map(|text| text.split(',').map(str::to_owned).collect())
        .unwrap_or_default()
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

#[cfg(test)]
mod tests {
    use super::{DERIVED_TABLES, TelemetryDb};
    use crate::copilot::{COPILOT_SESSION, KeyScheme, PrimaryMeter};
    use crate::identity::{CopilotRecord, PublicAnchor, RecordKey};
    use crate::schema::{
        Completeness, EVENT_SCHEMA_VERSION, EventEnvelope, EventPayload, MetricMode, MetricScope,
        Provenance,
    };

    #[test]
    fn a_failed_schema_build_publishes_neither_markers_nor_partial_tables() {
        for stale in [false, true] {
            let mut db = TelemetryDb {
                conn: rusqlite::Connection::open_in_memory().unwrap(),
                dirty_streams: Default::default(),
                defer_recompute: false,
                meter_context: None,
            };
            if stale {
                crate::cache_file::mark(&db.conn, crate::cache_file::PROJECTION).unwrap();
                db.conn
                    .execute_batch("PRAGMA user_version=999; CREATE TABLE old AS SELECT 42 AS n;")
                    .unwrap();
            }
            let layout = |conn: &rusqlite::Connection| {
                conn.query_row(
                    "SELECT user_version, application_id, (SELECT count(*) FROM sqlite_master)
                     FROM pragma_user_version, pragma_application_id",
                    [],
                    |r| {
                        Ok((
                            r.get::<_, i32>(0)?,
                            r.get::<_, i32>(1)?,
                            r.get::<_, i64>(2)?,
                        ))
                    },
                )
                .unwrap()
            };
            let before = layout(&db.conn);
            // Allow the reset and the first tables, then exhaust the database.
            db.conn.execute_batch("PRAGMA max_page_count=8").unwrap();
            let err = db
                .init_schema(super::Claim::Any, std::path::Path::new(""))
                .unwrap_err();
            assert_eq!(err.sqlite_error_code(), Some(rusqlite::ErrorCode::DiskFull));
            assert_eq!(layout(&db.conn), before);
            if stale {
                let old: i64 = db
                    .conn
                    .query_row("SELECT n FROM old", [], |r| r.get(0))
                    .unwrap();
                assert_eq!(old, 42);
            }
            db.conn
                .execute_batch("PRAGMA max_page_count=10000")
                .unwrap();
            assert!(
                db.init_schema(super::Claim::Any, std::path::Path::new(""))
                    .unwrap()
            );
            assert!(db.list_runs(None, None).unwrap().is_empty());
        }
    }

    #[test]
    fn only_lower_bound_reasons_keep_a_run_out_of_the_gaps() {
        let t = "transcript_unrecorded_calls";
        // Ended as complete: the source's lower bound alone.
        assert!(super::lower_bound_only(
            "complete",
            None,
            "partial",
            Some(t)
        ));
        // The collected session lacks only its tail, recorded with the
        // missing responses it qualifies.
        let tail = format!("missing_response_records,uncollected_tail,{t}");
        assert!(super::lower_bound_only(
            "partial",
            Some("missing_response_records,uncollected_tail"),
            "partial",
            Some(&tail)
        ));
        // Any other reason, a partial Run without a reason, an unknown Run
        // or a complete Run is no lower bound.
        let missing = format!("missing_response_records,{t}");
        assert!(!super::lower_bound_only(
            "partial",
            Some("missing_response_records"),
            "partial",
            Some(&missing)
        ));
        assert!(!super::lower_bound_only(
            "partial",
            None,
            "partial",
            Some(t)
        ));
        assert!(!super::lower_bound_only(
            "unknown",
            None,
            "partial",
            Some(t)
        ));
        assert!(!super::lower_bound_only("complete", None, "complete", None));
        assert!(!super::lower_bound_only(
            "partial",
            Some(" "),
            "partial",
            None
        ));
    }

    /// Every table of the projection is derived and cleared when a business
    /// repo is loaded, so nothing of an earlier load remains.
    #[test]
    fn every_projection_table_is_cleared_on_reload() {
        let db = TelemetryDb::open_in_memory().unwrap();
        let mut tables: Vec<String> = db
            .conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'",
            )
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let mut derived: Vec<String> = DERIVED_TABLES.iter().map(|t| (*t).to_owned()).collect();
        tables.sort();
        derived.sort();
        assert_eq!(tables, derived);
    }

    #[test]
    fn copilot_primary_is_rebuilt_from_public_facts() {
        let anchor = PublicAnchor::derive(COPILOT_SESSION, "private-session");
        let run = crate::run_id::generate_run_id().unwrap();
        let key = RecordKey::Copilot {
            anchor: anchor.clone(),
            record: CopilotRecord::Primary,
        };
        let event = EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: key.encode(),
            native_event_id: None,
            run_id: run.clone(),
            recorded_at_ms: Some(1),
            payload: EventPayload::CopilotPrimary {
                primary_meter: PrimaryMeter::Otel,
                key_scheme: KeyScheme::OtelResponseIdV1,
                provenance: Provenance {
                    source: COPILOT_SESSION.into(),
                    producer_instance_id: "producer".into(),
                    source_anchor: Some(anchor.to_string()),
                    metric_mode: MetricMode::Delta,
                    scope: MetricScope::SessionTotal,
                    completeness: Completeness::Complete,
                    gap_reason: None,
                    adapter_version: "test".into(),
                },
            },
        };
        let mut db = TelemetryDb::open_in_memory().unwrap();
        assert_eq!(db.ingest_events(&[event]).unwrap(), 1);
        let row: (String, String, String) = db
            .conn
            .query_row(
                "SELECT run_id, primary_meter, key_scheme FROM copilot_primary
                 WHERE source_anchor = ?1",
                [anchor.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(row, (run, "otel".into(), "otel_response_id_v1".into()));
    }

    #[test]
    fn copilot_field_evidence_fills_unknown_fields_in_stable_order() {
        use crate::copilot::{
            CopilotCallKey, FieldEvidenceId, FieldEvidenceValue, FieldSemantic, NumericConstraint,
            PrimaryRegistration,
        };
        use crate::schema::{EffortTriple, NormalizedUsage, RunStatus};

        let anchor = PublicAnchor::derive(COPILOT_SESSION, "private-session");
        let run = crate::run_id::generate_run_id().unwrap();
        let registration = PrimaryRegistration::new(
            anchor.clone(),
            PrimaryMeter::Otel,
            KeyScheme::OtelResponseIdV1,
        )
        .unwrap();
        let call = CopilotCallKey::otel_response(&registration, "private-call").unwrap();
        let call_record = RecordKey::Copilot {
            anchor: anchor.clone(),
            record: CopilotRecord::Call {
                call: call.digest().as_str().to_owned(),
            },
        };
        let provenance = |scope: MetricScope, completeness: Completeness| Provenance {
            source: COPILOT_SESSION.into(),
            producer_instance_id: "producer".into(),
            source_anchor: Some(anchor.to_string()),
            metric_mode: MetricMode::Delta,
            scope,
            completeness,
            gap_reason: None,
            adapter_version: "test".into(),
        };
        let envelope = |id: String, payload: EventPayload| EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: id,
            native_event_id: None,
            run_id: run.clone(),
            recorded_at_ms: Some(1),
            payload,
        };
        let primary = envelope(
            RecordKey::Copilot {
                anchor: anchor.clone(),
                record: CopilotRecord::Primary,
            }
            .encode(),
            EventPayload::CopilotPrimary {
                primary_meter: PrimaryMeter::Otel,
                key_scheme: KeyScheme::OtelResponseIdV1,
                provenance: provenance(MetricScope::SessionTotal, Completeness::Complete),
            },
        );
        let request = envelope(
            call_record.encode(),
            EventPayload::RequestCompleted {
                request_id: call_record.entity(&run),
                native_message_id: None,
                raw_model_id: "model".into(),
                effort: EffortTriple::default(),
                status: RunStatus::Succeeded,
                started_at_ms: Some(1),
                ended_at_ms: Some(2),
                request_latency_ms: Some(1),
                run_api_duration_ms: None,
                run_duration_ms: None,
                usage: NormalizedUsage {
                    input_tokens: Some(10),
                    output_tokens: Some(2),
                    ..Default::default()
                },
                observed_usage: None,
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: provenance(MetricScope::Request, Completeness::Partial),
            },
        );
        let evidence = |id: &str, field: FieldSemantic, value: FieldEvidenceValue| {
            let evidence_id = FieldEvidenceId::derive(&call, "journal", id, field);
            envelope(
                RecordKey::Copilot {
                    anchor: anchor.clone(),
                    record: CopilotRecord::FieldEvidence {
                        call: call.digest().as_str().to_owned(),
                        evidence: evidence_id.as_str().to_owned(),
                    },
                }
                .encode(),
                EventPayload::CopilotFieldEvidence {
                    call_digest: call.digest().as_str().to_owned(),
                    evidence_digest: evidence_id.as_str().to_owned(),
                    field,
                    value,
                    provenance: provenance(MetricScope::Request, Completeness::Complete),
                },
            )
        };
        let lower = evidence(
            "lower",
            FieldSemantic::ReasoningTokens,
            FieldEvidenceValue::numeric(NumericConstraint::lower_bound(5)),
        );
        let exact = evidence(
            "exact",
            FieldSemantic::ReasoningTokens,
            FieldEvidenceValue::numeric(NumericConstraint::exact(7)),
        );
        let conflict = evidence(
            "conflict",
            FieldSemantic::InputTokens,
            FieldEvidenceValue::numeric(NumericConstraint::exact(15)),
        );

        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[
            primary.clone(),
            request.clone(),
            lower.clone(),
            exact.clone(),
            conflict.clone(),
        ])
        .unwrap();
        let row: (Option<i64>, Option<i64>, Option<i64>, Option<i64>) = db
            .conn
            .query_row(
                "SELECT reasoning_output_tokens, lo_reasoning_output_tokens,
                        input_tokens, lo_input_tokens
                 FROM requests WHERE run_id = ?1",
                [&run],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            (Some(7), Some(7), None, Some(15)),
            ">=5 plus exact 7 gives exact 7; a conflicting exact input withdraws its exact value but keeps the larger disclosed lower bound"
        );
        let gap: Option<String> = db
            .conn
            .query_row(
                "SELECT gap_reason FROM requests WHERE run_id = ?1",
                [&run],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(
            gap.as_deref(),
            Some("usage_field_conflict"),
            "an incompatible exact value is marked, not silently dropped"
        );

        // The same evidence in another arrival order gives the same projection.
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[primary, request, exact, conflict, lower])
            .unwrap();
        let row: (Option<i64>, Option<i64>, Option<i64>, Option<i64>) = db
            .conn
            .query_row(
                "SELECT reasoning_output_tokens, lo_reasoning_output_tokens,
                        input_tokens, lo_input_tokens
                 FROM requests WHERE run_id = ?1",
                [&run],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(row, (Some(7), Some(7), None, Some(15)));
    }

    #[test]
    fn evidence_without_a_stated_value_is_not_zero() {
        use crate::copilot::{
            CopilotCallKey, FieldEvidenceId, FieldEvidenceValue, FieldSemantic, NumericConstraint,
            PrimaryRegistration,
        };
        use crate::schema::{EffortTriple, NormalizedUsage, RunStatus};

        let anchor = PublicAnchor::derive(COPILOT_SESSION, "private-session");
        let run = crate::run_id::generate_run_id().unwrap();
        let registration = PrimaryRegistration::new(
            anchor.clone(),
            PrimaryMeter::Otel,
            KeyScheme::OtelResponseIdV1,
        )
        .unwrap();
        let call = CopilotCallKey::otel_response(&registration, "private-call").unwrap();
        let call_record = RecordKey::Copilot {
            anchor: anchor.clone(),
            record: CopilotRecord::Call {
                call: call.digest().as_str().to_owned(),
            },
        };
        let provenance = |scope: MetricScope, completeness: Completeness| Provenance {
            source: COPILOT_SESSION.into(),
            producer_instance_id: "producer".into(),
            source_anchor: Some(anchor.to_string()),
            metric_mode: MetricMode::Delta,
            scope,
            completeness,
            gap_reason: None,
            adapter_version: "test".into(),
        };
        let envelope = |id: String, payload: EventPayload| EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: id,
            native_event_id: None,
            run_id: run.clone(),
            recorded_at_ms: Some(1),
            payload,
        };
        let primary = envelope(
            RecordKey::Copilot {
                anchor: anchor.clone(),
                record: CopilotRecord::Primary,
            }
            .encode(),
            EventPayload::CopilotPrimary {
                primary_meter: PrimaryMeter::Otel,
                key_scheme: KeyScheme::OtelResponseIdV1,
                provenance: provenance(MetricScope::SessionTotal, Completeness::Complete),
            },
        );
        let request = envelope(
            call_record.encode(),
            EventPayload::RequestCompleted {
                request_id: call_record.entity(&run),
                native_message_id: None,
                raw_model_id: "model".into(),
                effort: EffortTriple::default(),
                status: RunStatus::Succeeded,
                started_at_ms: Some(1),
                ended_at_ms: Some(2),
                request_latency_ms: Some(1),
                run_api_duration_ms: None,
                run_duration_ms: None,
                usage: NormalizedUsage {
                    input_tokens: Some(10),
                    output_tokens: Some(100),
                    ..Default::default()
                },
                observed_usage: None,
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: provenance(MetricScope::Request, Completeness::Partial),
            },
        );
        // Legal public evidence that states neither an exact value nor a
        // lower bound. It is not zero.
        let empty = |id: &str| {
            let evidence_id =
                FieldEvidenceId::derive(&call, "journal", id, FieldSemantic::ReasoningTokens);
            envelope(
                RecordKey::Copilot {
                    anchor: anchor.clone(),
                    record: CopilotRecord::FieldEvidence {
                        call: call.digest().as_str().to_owned(),
                        evidence: evidence_id.as_str().to_owned(),
                    },
                }
                .encode(),
                EventPayload::CopilotFieldEvidence {
                    call_digest: call.digest().as_str().to_owned(),
                    evidence_digest: evidence_id.as_str().to_owned(),
                    field: FieldSemantic::ReasoningTokens,
                    value: FieldEvidenceValue::numeric(NumericConstraint::unknown()),
                    provenance: provenance(MetricScope::Request, Completeness::Complete),
                },
            )
        };

        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[primary.clone(), request.clone(), empty("empty")])
            .unwrap();
        let row: (Option<i64>, Option<i64>) = db
            .conn
            .query_row(
                "SELECT reasoning_output_tokens, lo_reasoning_output_tokens
                 FROM requests WHERE run_id = ?1",
                [&run],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            (None, None),
            "evidence that states no value leaves the field unknown"
        );

        // An explicit observed zero is a real disclosed value.
        let zero = {
            let evidence_id =
                FieldEvidenceId::derive(&call, "journal", "zero", FieldSemantic::ReasoningTokens);
            envelope(
                RecordKey::Copilot {
                    anchor: anchor.clone(),
                    record: CopilotRecord::FieldEvidence {
                        call: call.digest().as_str().to_owned(),
                        evidence: evidence_id.as_str().to_owned(),
                    },
                }
                .encode(),
                EventPayload::CopilotFieldEvidence {
                    call_digest: call.digest().as_str().to_owned(),
                    evidence_digest: evidence_id.as_str().to_owned(),
                    field: FieldSemantic::ReasoningTokens,
                    value: FieldEvidenceValue::numeric(NumericConstraint::exact(0)),
                    provenance: provenance(MetricScope::Request, Completeness::Complete),
                },
            )
        };
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[primary, request, zero]).unwrap();
        let row: (Option<i64>, Option<i64>) = db
            .conn
            .query_row(
                "SELECT reasoning_output_tokens, lo_reasoning_output_tokens
                 FROM requests WHERE run_id = ?1",
                [&run],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(row, (Some(0), Some(0)), "an observed zero is disclosed");
    }

    #[test]
    fn conflicting_exact_values_never_restore_an_exact_value() {
        use crate::copilot::{
            CopilotCallKey, FieldEvidenceId, FieldEvidenceValue, FieldSemantic, NumericConstraint,
            PrimaryRegistration,
        };
        use crate::schema::{EffortTriple, NormalizedUsage, RunStatus};

        let anchor = PublicAnchor::derive(COPILOT_SESSION, "private-session");
        let run = crate::run_id::generate_run_id().unwrap();
        let registration = PrimaryRegistration::new(
            anchor.clone(),
            PrimaryMeter::Otel,
            KeyScheme::OtelResponseIdV1,
        )
        .unwrap();
        let call = CopilotCallKey::otel_response(&registration, "private-call").unwrap();
        let call_record = RecordKey::Copilot {
            anchor: anchor.clone(),
            record: CopilotRecord::Call {
                call: call.digest().as_str().to_owned(),
            },
        };
        let provenance = |scope: MetricScope, completeness: Completeness| Provenance {
            source: COPILOT_SESSION.into(),
            producer_instance_id: "producer".into(),
            source_anchor: Some(anchor.to_string()),
            metric_mode: MetricMode::Delta,
            scope,
            completeness,
            gap_reason: None,
            adapter_version: "test".into(),
        };
        let envelope = |id: String, payload: EventPayload| EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: id,
            native_event_id: None,
            run_id: run.clone(),
            recorded_at_ms: Some(1),
            payload,
        };
        let primary = envelope(
            RecordKey::Copilot {
                anchor: anchor.clone(),
                record: CopilotRecord::Primary,
            }
            .encode(),
            EventPayload::CopilotPrimary {
                primary_meter: PrimaryMeter::Otel,
                key_scheme: KeyScheme::OtelResponseIdV1,
                provenance: provenance(MetricScope::SessionTotal, Completeness::Complete),
            },
        );
        let request = envelope(
            call_record.encode(),
            EventPayload::RequestCompleted {
                request_id: call_record.entity(&run),
                native_message_id: None,
                raw_model_id: "model".into(),
                effort: EffortTriple::default(),
                status: RunStatus::Succeeded,
                started_at_ms: Some(1),
                ended_at_ms: Some(2),
                request_latency_ms: Some(1),
                run_api_duration_ms: None,
                run_duration_ms: None,
                usage: NormalizedUsage {
                    input_tokens: Some(10),
                    output_tokens: Some(100),
                    ..Default::default()
                },
                observed_usage: None,
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: provenance(MetricScope::Request, Completeness::Partial),
            },
        );
        let evidence = |id: &str, value: NumericConstraint| {
            let evidence_id =
                FieldEvidenceId::derive(&call, "journal", id, FieldSemantic::ReasoningTokens);
            envelope(
                RecordKey::Copilot {
                    anchor: anchor.clone(),
                    record: CopilotRecord::FieldEvidence {
                        call: call.digest().as_str().to_owned(),
                        evidence: evidence_id.as_str().to_owned(),
                    },
                }
                .encode(),
                EventPayload::CopilotFieldEvidence {
                    call_digest: call.digest().as_str().to_owned(),
                    evidence_digest: evidence_id.as_str().to_owned(),
                    field: FieldSemantic::ReasoningTokens,
                    value: FieldEvidenceValue::numeric(value),
                    provenance: provenance(MetricScope::Request, Completeness::Complete),
                },
            )
        };

        // Two batches that disagree: the second must not restore an exact
        // value that the first batch proved contradictory, and it must keep
        // the larger disclosed lower bound.
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[
            primary.clone(),
            request.clone(),
            evidence("five", NumericConstraint::exact(5)),
        ])
        .unwrap();
        db.ingest_events(std::slice::from_ref(&evidence(
            "seven",
            NumericConstraint::exact(7),
        )))
        .unwrap();
        let row: (Option<i64>, Option<i64>) = db
            .conn
            .query_row(
                "SELECT reasoning_output_tokens, lo_reasoning_output_tokens
                 FROM requests WHERE run_id = ?1",
                [&run],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            (None, Some(7)),
            "a conflict keeps the larger disclosed lower bound and no exact value"
        );

        // A third batch still may not restore an exact value.
        db.ingest_events(std::slice::from_ref(&evidence(
            "nine",
            NumericConstraint::exact(9),
        )))
        .unwrap();
        let row: (Option<i64>, Option<i64>) = db
            .conn
            .query_row(
                "SELECT reasoning_output_tokens, lo_reasoning_output_tokens
                 FROM requests WHERE run_id = ?1",
                [&run],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            (None, Some(9)),
            "the durable conflict state survives later evidence"
        );
    }

    #[test]
    fn refinement_keeps_the_observed_lower_bound_from_the_original_record() {
        use crate::copilot::{CopilotCallKey, PrimaryRegistration};
        use crate::schema::{EffortTriple, NormalizedUsage, RunStatus};

        let anchor = PublicAnchor::derive(COPILOT_SESSION, "private-session");
        let run = crate::run_id::generate_run_id().unwrap();
        let registration = PrimaryRegistration::new(
            anchor.clone(),
            PrimaryMeter::Otel,
            KeyScheme::OtelResponseIdV1,
        )
        .unwrap();
        let call = CopilotCallKey::otel_response(&registration, "private-call").unwrap();
        let call_record = RecordKey::Copilot {
            anchor: anchor.clone(),
            record: CopilotRecord::Call {
                call: call.digest().as_str().to_owned(),
            },
        };
        let provenance = |scope: MetricScope, completeness: Completeness| Provenance {
            source: COPILOT_SESSION.into(),
            producer_instance_id: "producer".into(),
            source_anchor: Some(anchor.to_string()),
            metric_mode: MetricMode::Delta,
            scope,
            completeness,
            gap_reason: None,
            adapter_version: "test".into(),
        };
        let envelope = |id: String, payload: EventPayload| EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: id,
            native_event_id: None,
            run_id: run.clone(),
            recorded_at_ms: Some(1),
            payload,
        };
        let primary = envelope(
            RecordKey::Copilot {
                anchor: anchor.clone(),
                record: CopilotRecord::Primary,
            }
            .encode(),
            EventPayload::CopilotPrimary {
                primary_meter: PrimaryMeter::Otel,
                key_scheme: KeyScheme::OtelResponseIdV1,
                provenance: provenance(MetricScope::SessionTotal, Completeness::Complete),
            },
        );
        // The record states input and output exactly, leaves reasoning
        // unstated, and discloses reasoning as an observed lower bound.
        let request = envelope(
            call_record.encode(),
            EventPayload::RequestCompleted {
                request_id: call_record.entity(&run),
                native_message_id: None,
                raw_model_id: "model".into(),
                effort: EffortTriple::default(),
                status: RunStatus::Succeeded,
                started_at_ms: Some(1),
                ended_at_ms: Some(2),
                request_latency_ms: Some(1),
                run_api_duration_ms: None,
                run_duration_ms: None,
                usage: NormalizedUsage {
                    input_tokens: Some(10),
                    output_tokens: Some(100),
                    ..Default::default()
                },
                observed_usage: Some(Box::new(NormalizedUsage {
                    reasoning_output_tokens: Some(9),
                    ..Default::default()
                })),
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: provenance(MetricScope::Request, Completeness::Partial),
            },
        );
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[primary, request]).unwrap();
        let row: (Option<i64>, Option<i64>) = db
            .conn
            .query_row(
                "SELECT reasoning_output_tokens, lo_reasoning_output_tokens
                 FROM requests WHERE run_id = ?1",
                [&run],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(
            row,
            (None, Some(9)),
            "the observed lower bound of the original record must survive the first projection"
        );
    }

    #[test]
    fn refinement_query_uses_the_call_digest_index() {
        let db = TelemetryDb::open_in_memory().unwrap();
        let mut stmt = db
            .conn
            .prepare(
                "EXPLAIN QUERY PLAN
                 SELECT r.run_id, r.request_id, r.source_anchor
                 FROM requests r
                 LEFT JOIN copilot_request_original o
                        ON o.run_id = r.run_id AND o.request_id = r.request_id
                 WHERE r.source = 'copilot_session'
                   AND r.call_digest IN (SELECT value FROM json_each('[]'))",
            )
            .unwrap();
        let plan: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let text = plan.join(" | ");
        assert!(
            text.contains("requests_by_call_digest") || text.contains("SEARCH r"),
            "the refinement must not full-scan requests: {text}"
        );
    }

    #[test]
    fn refinement_is_history_independent_and_keeps_the_delivery_gap() {
        use crate::copilot::{
            CopilotCallKey, FieldEvidenceId, FieldEvidenceValue, FieldSemantic, NumericConstraint,
            PrimaryRegistration,
        };
        use crate::schema::{EffortTriple, NormalizedUsage, RunStatus};

        let anchor = PublicAnchor::derive(COPILOT_SESSION, "private-session");
        let run = crate::run_id::generate_run_id().unwrap();
        let registration = PrimaryRegistration::new(
            anchor.clone(),
            PrimaryMeter::Otel,
            KeyScheme::OtelResponseIdV1,
        )
        .unwrap();
        let call = CopilotCallKey::otel_response(&registration, "private-call").unwrap();
        let call_record = RecordKey::Copilot {
            anchor: anchor.clone(),
            record: CopilotRecord::Call {
                call: call.digest().as_str().to_owned(),
            },
        };
        let provenance = |scope: MetricScope, completeness: Completeness| Provenance {
            source: COPILOT_SESSION.into(),
            producer_instance_id: "producer".into(),
            source_anchor: Some(anchor.to_string()),
            metric_mode: MetricMode::Delta,
            scope,
            completeness,
            // A delivery gap means the complete total is still unknown.
            gap_reason: Some("otel_delivery_unconfirmed".into()),
            adapter_version: "test".into(),
        };
        let envelope = |id: String, payload: EventPayload| EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: id,
            native_event_id: None,
            run_id: run.clone(),
            recorded_at_ms: Some(1),
            payload,
        };
        let primary = envelope(
            RecordKey::Copilot {
                anchor: anchor.clone(),
                record: CopilotRecord::Primary,
            }
            .encode(),
            EventPayload::CopilotPrimary {
                primary_meter: PrimaryMeter::Otel,
                key_scheme: KeyScheme::OtelResponseIdV1,
                provenance: provenance(MetricScope::SessionTotal, Completeness::Complete),
            },
        );
        let request = envelope(
            call_record.encode(),
            EventPayload::RequestCompleted {
                request_id: call_record.entity(&run),
                native_message_id: None,
                raw_model_id: "model".into(),
                effort: EffortTriple::default(),
                status: RunStatus::Succeeded,
                started_at_ms: Some(1),
                ended_at_ms: Some(2),
                request_latency_ms: Some(1),
                run_api_duration_ms: None,
                run_duration_ms: None,
                usage: NormalizedUsage {
                    input_tokens: Some(10),
                    output_tokens: Some(100),
                    ..Default::default()
                },
                observed_usage: None,
                raw_usage: None,
                cost_usd: None,
                cost_basis: None,
                counter_stream: None,
                provenance: provenance(MetricScope::Request, Completeness::Partial),
            },
        );
        let evidence = |id: &str, value: NumericConstraint| {
            let evidence_id =
                FieldEvidenceId::derive(&call, "journal", id, FieldSemantic::ReasoningTokens);
            envelope(
                RecordKey::Copilot {
                    anchor: anchor.clone(),
                    record: CopilotRecord::FieldEvidence {
                        call: call.digest().as_str().to_owned(),
                        evidence: evidence_id.as_str().to_owned(),
                    },
                }
                .encode(),
                EventPayload::CopilotFieldEvidence {
                    call_digest: call.digest().as_str().to_owned(),
                    evidence_digest: evidence_id.as_str().to_owned(),
                    field: FieldSemantic::ReasoningTokens,
                    value: FieldEvidenceValue::numeric(value),
                    provenance: provenance(MetricScope::Request, Completeness::Complete),
                },
            )
        };
        let five = evidence("five", NumericConstraint::exact(5));
        let seven = evidence("seven", NumericConstraint::exact(7));

        // Two batches: the second must not treat the first's projection as
        // the original, and the delivery gap must survive the conflict mark.
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[primary.clone(), request.clone(), five.clone()])
            .unwrap();
        db.ingest_events(std::slice::from_ref(&seven)).unwrap();
        let row: (Option<i64>, Option<i64>, Option<String>) = db
            .conn
            .query_row(
                "SELECT reasoning_output_tokens, lo_reasoning_output_tokens, gap_reason
                 FROM requests WHERE run_id = ?1",
                [&run],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(
            row.0, None,
            "two conflicting exact values withdraw the exact"
        );
        let gap = row.2.unwrap_or_default();
        assert!(
            gap.contains("otel_delivery_unconfirmed"),
            "the delivery gap survives the conflict mark, got {gap}"
        );
        assert!(
            gap.contains("usage_field_conflict"),
            "the conflict is also marked, got {gap}"
        );

        // One batch with the same facts gives the same projection.
        let mut db = TelemetryDb::open_in_memory().unwrap();
        db.ingest_events(&[primary, request, five, seven]).unwrap();
        let single: (Option<i64>, Option<i64>, Option<String>) = db
            .conn
            .query_row(
                "SELECT reasoning_output_tokens, lo_reasoning_output_tokens, gap_reason
                 FROM requests WHERE run_id = ?1",
                [&run],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();
        assert_eq!(single.0, row.0, "one batch and two batches must agree");
        assert_eq!(single.2.unwrap_or_default(), gap, "the gap set must agree");
    }
}
