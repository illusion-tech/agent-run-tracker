//! 对应 `docs/design/agent-run-telemetry.md`（`schema_version = 1`）的强类型数据契约。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunRole {
    Implementation,
    Review,
    Research,
    Verification,
    Triage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunStatus {
    Succeeded,
    Failed,
    Cancelled,
    Aborted,
    Incomplete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolStatus {
    Succeeded,
    Failed,
    TimedOut,
    Cancelled,
    /// A call or result was observed without a verifiable execution outcome.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricMode {
    Delta,
    CumulativeSnapshot,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MetricScope {
    Request,
    RunSelf,
    RunTree,
    SessionTotal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Completeness {
    Complete,
    Partial,
    Unknown,
}

pub(crate) fn has_declared_usage_gap(gap_reason: Option<&str>) -> bool {
    gap_reason.is_some_and(|reasons| {
        reasons.split(',').map(str::trim).any(|reason| {
            matches!(
                reason,
                "missing_usage" | "missing_response_records" | "unsupported_harness_adapter"
            )
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostBasis {
    SdkEstimated,
    PricelistRecomputed,
    BilledActual,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommitLinkRole {
    PrimaryAuthor,
    Contributing,
}

/// 三层 Effort 原始配置记录。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffortTriple {
    pub configured_effort: Option<String>,
    pub requested_effort: Option<String>,
    pub reported_effort: Option<String>,
}

impl EffortTriple {
    pub fn effective(&self) -> Option<(&str, &'static str)> {
        if let Some(v) = self.reported_effort.as_deref() {
            Some((v, "reported"))
        } else if let Some(v) = self.requested_effort.as_deref() {
            Some((v, "requested"))
        } else if let Some(v) = self.configured_effort.as_deref() {
            Some((v, "configured"))
        } else {
            None
        }
    }
}

/// 归一化五字段 Token 用量（未知必须记 `None`，绝不填 `0`）。
///
/// 加总铁律：`total_tokens = input_tokens + output_tokens`。
/// 缓存与 reasoning 均为子集，严禁与总量再次相加。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedUsage {
    pub input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
}

impl NormalizedUsage {
    pub fn total_tokens(&self) -> Option<u64> {
        Some(self.input_tokens? + self.output_tokens?)
    }

    pub(crate) fn observed_lower_bound(&self) -> Self {
        Self {
            input_tokens: self.input_tokens.or(self
                .cache_read_input_tokens
                .max(self.cache_write_input_tokens)),
            output_tokens: self.output_tokens.or(self.reasoning_output_tokens),
            ..self.clone()
        }
    }

    pub fn validate_subset_invariants(&self) -> Result<(), String> {
        if let (Some(inp), Some(cr)) = (self.input_tokens, self.cache_read_input_tokens)
            && cr > inp
        {
            return Err(format!(
                "cache_read_input_tokens ({cr}) 不得大于 input_tokens ({inp})"
            ));
        }
        if let (Some(inp), Some(cw)) = (self.input_tokens, self.cache_write_input_tokens)
            && cw > inp
        {
            return Err(format!(
                "cache_write_input_tokens ({cw}) 不得大于 input_tokens ({inp})"
            ));
        }
        if let (Some(out), Some(reas)) = (self.output_tokens, self.reasoning_output_tokens)
            && reas > out
        {
            return Err(format!(
                "reasoning_output_tokens ({reas}) 不得大于 output_tokens ({out})"
            ));
        }
        Ok(())
    }
}

/// 五元溯源与完整度标签。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Provenance {
    pub source: String,
    pub producer_instance_id: String,
    pub metric_mode: MetricMode,
    pub scope: MetricScope,
    pub completeness: Completeness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_reason: Option<String>,
    pub adapter_version: String,
}

/// 独立累计计数流键，用于 `metric_mode == CumulativeSnapshot` 的基线求差。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CounterStreamKey {
    pub source: String,
    pub producer_instance_id: String,
    pub scope: String,
    pub owner_id: String,
    pub metric_name: String,
    pub dimensions_canonical: BTreeMap<String, String>,
    pub counter_start_time: String,
}

/// JSONL 中单行不可变事件信封。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub schema_version: u32,
    /// 采集事件幂等身份（来源无原生唯一 ID 时，由采集期固化的 `producer_instance_id` + 流位置构成）。
    pub ingest_event_id: String,
    /// 原生事件 ID（仅当来源接口提供真正唯一事件 ID 时保留，允许为 `null`）。
    #[serde(default)]
    pub native_event_id: Option<String>,
    pub run_id: String,
    #[serde(default)]
    pub recorded_at_ms: Option<i64>,
    #[serde(flatten)]
    pub payload: EventPayload,
}

/// Inclusive positions in a private Codex Desktop source, without its path or native IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OrdinalRange {
    pub first: u64,
    pub last: u64,
}

impl OrdinalRange {
    pub(crate) fn includes(self, ordinal: u64) -> bool {
        (self.first..=self.last).contains(&ordinal)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TokenField {
    Input,
    Output,
    CacheRead,
    CacheWrite,
    Reasoning,
}

/// Confirmed part of one source counter interval. The producer, snapshot
/// position and field keep its identity when adjacent admissions are joined.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DesktopUsageCredit {
    pub kind: DesktopCreditKind,
    pub field: TokenField,
    pub snapshot: u64,
    pub interval: OrdinalRange,
    pub tokens: u64,
}

impl DesktopUsageCredit {
    pub(crate) fn key(self) -> (DesktopCreditKind, TokenField, u64) {
        (self.kind, self.field, self.snapshot)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopCreditKind {
    /// Attributed usage recorded by earlier revisions.
    Delta,
    /// Measured growth in an original counter interval.
    ResumedGrowth,
    /// An original counter value at a selected position without a full measurement interval.
    CounterReading,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopUsageUpdate {
    #[default]
    Snapshot,
    Delta,
}

impl DesktopUsageUpdate {
    fn is_snapshot(&self) -> bool {
        *self == Self::Snapshot
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event_type", rename_all = "snake_case")]
pub enum EventPayload {
    RunStarted {
        parent_run_id: Option<String>,
        session_id: String,
        task_id: Option<String>,
        role: RunRole,
        harness_id: String,
        harness_version: String,
        base_oid: Option<String>,
        service_tier: Option<String>,
        started_at_ms: i64,
        provenance: Provenance,
    },
    RunEnded {
        status: RunStatus,
        ended_at_ms: i64,
        run_wall_time_ms: u64,
        #[serde(default)]
        known_wait_time_ms: Option<u64>,
        #[serde(default)]
        usage_summary: Option<NormalizedUsage>,
        #[serde(default)]
        raw_usage: Option<Value>,
        #[serde(default)]
        cost_usd: Option<f64>,
        #[serde(default)]
        cost_basis: Option<CostBasis>,
        provenance: Provenance,
    },
    RequestCompleted {
        request_id: String,
        #[serde(default)]
        native_message_id: Option<String>,
        model_id: String,
        raw_model_id: String,
        effort: EffortTriple,
        status: RunStatus,
        #[serde(default)]
        started_at_ms: Option<i64>,
        #[serde(default)]
        ended_at_ms: Option<i64>,
        #[serde(default)]
        request_latency_ms: Option<u64>,
        /// 运行级 API 耗时（如 Claude Code `result.duration_api_ms`），与单次 `request_latency_ms` 严格分离。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_api_duration_ms: Option<u64>,
        usage: NormalizedUsage,
        #[serde(default)]
        raw_usage: Option<Value>,
        #[serde(default)]
        cost_usd: Option<f64>,
        #[serde(default)]
        cost_basis: Option<CostBasis>,
        #[serde(default)]
        counter_stream: Option<Box<CounterStreamKey>>,
        provenance: Provenance,
    },
    /// A replacement projection for one Run and producer's admitted ranges.
    /// The highest revision supplies the totals. Its evidence can extend earlier revisions.
    DesktopUsage {
        revision: u64,
        source_last_ordinal: u64,
        #[serde(default, skip_serializing_if = "DesktopUsageUpdate::is_snapshot")]
        update: DesktopUsageUpdate,
        ranges: Vec<OrdinalRange>,
        credits: Vec<DesktopUsageCredit>,
        usage: Option<NormalizedUsage>,
        provenance: Provenance,
    },
    ToolCallCompleted {
        tool_call_id: String,
        #[serde(default)]
        native_item_id: Option<String>,
        #[serde(default)]
        request_id: Option<String>,
        #[serde(default)]
        parent_tool_call_id: Option<String>,
        tool_name: String,
        tool_category: String,
        status: ToolStatus,
        /// 实际发起的执行尝试总次数，包含首次执行（无重试为 1，重试一次成功为 2）。
        attempt_count: u32,
        #[serde(default)]
        started_at_ms: Option<i64>,
        #[serde(default)]
        ended_at_ms: Option<i64>,
        provenance: Provenance,
    },
    CommitLinked {
        original_oid: String,
        #[serde(default)]
        main_oid: Option<String>,
        #[serde(default)]
        pr_number: Option<u64>,
        link_role: CommitLinkRole,
        #[serde(default)]
        unresolved_reason: Option<String>,
    },
}

/// PR 合入后落盘到 `prs/<bucket>/pr-<n>.json` 的逐提交映射与验收摘要。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrSyncRecord {
    pub schema_version: u32,
    pub repo: String,
    pub pr_number: u64,
    pub task_id: Option<String>,
    pub merged: bool,
    /// 评审返工轮次。字段必须存在，未采集写入 `null`。
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub review_rework_rounds: Option<u32>,
    pub first_review_passed: Option<bool>,
    pub commit_mappings: Vec<CommitOidMapping>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommitOidMapping {
    pub original_oid: String,
    pub main_oid: Option<String>,
    pub primary_run_id: Option<String>,
    #[serde(default)]
    pub unresolved_reason: Option<String>,
}

/// 无 PR 的纯调研/评审工作项闭环记录（落盘至 `tasks/<bucket>/task-<n>.json`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskClosureRecord {
    pub schema_version: u32,
    pub repo: String,
    pub task_id: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub recorded_at_ms: i64,
}
