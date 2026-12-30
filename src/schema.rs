//! 对应 `docs/design/agent-run-telemetry.md`（`schema_version = 1`）的强类型数据契约。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::copilot::{FieldEvidenceValue, FieldSemantic, KeyScheme, PrimaryMeter, UnitKind};

/// PR and Task record contract version.
pub const SCHEMA_VERSION: u32 = 1;

/// Run event contract version. v2 derives identity from upstream facts only;
/// v3 links work items through `task_linked` records and drops the session
/// that `run_started` named.
pub const EVENT_SCHEMA_VERSION: u32 = 3;

/// What to do with records of event schema `version`, which ART no longer
/// reads.
pub fn upgrade_hint(version: u32) -> &'static str {
    if version == 2 {
        "v2 记录按 docs/architecture.md §6.7 转换为 v3"
    } else {
        "请从原始日志重新采集该 Run"
    }
}

/// Public form of a source anchor: the upstream conversation, thread or
/// session ID, or an explicit `--source-anchor`. Only a digest is published,
/// so native IDs stay private while every machine derives the same value.
pub fn public_source_anchor(source: &str, native: &str) -> String {
    public_digest("src_", b"art-source-anchor-v2", source, native)
}

/// Public form of an execution stream ID: one run of a harness command that
/// appends to an upstream thread. A resumed thread has several of them.
pub fn public_execution_id(source: &str, execution: &str) -> String {
    public_digest("exe_", b"art-execution-v2", source, execution)
}

/// Public form of a value that a transcript coverage proof names, such as
/// a subagent ID (`agt_`) or the root of a compacted segment (`seg_`): a
/// digest, so the native ID stays private.
pub fn public_coverage_digest(prefix: &str, value: &str) -> String {
    public_digest(
        prefix,
        b"art-transcript-coverage-v1",
        "claude_code_transcript",
        value,
    )
}

/// An engine version as a coverage proof states it: three canonical decimal
/// numbers joined by dots, such as `2.1.353`.
pub fn engine_version(text: &str) -> Option<(u64, u64, u64)> {
    let mut parts = text.split('.').map(|part| {
        let value: u64 = part.parse().ok()?;
        (value.to_string() == part).then_some(value)
    });
    let version = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(version)
}

/// The text form of an engine version in a coverage proof.
pub fn format_engine_version((major, minor, patch): (u64, u64, u64)) -> String {
    format!("{major}.{minor}.{patch}")
}

/// An entry point and engine version as a coverage proof states it,
/// `<entrypoint>@<x.y.z>`: the entry point is 1 to 32 lowercase letters,
/// digits or hyphens.
pub fn engine_entry(text: &str) -> Option<(&str, (u64, u64, u64))> {
    let (entry, version) = engine_label(text)?;
    Some((entry, version?))
}

/// A Claude Code engine version: major, minor and patch.
pub type EngineVersion = (u64, u64, u64);

/// An entry point and engine as a coverage proof names them,
/// `<entrypoint>@<x.y.z>`, where either part may be `unknown`: the version
/// is `None` when unknown. `None` when the text is neither.
pub fn engine_label(text: &str) -> Option<(&str, Option<EngineVersion>)> {
    let (entry, version) = text.split_once('@')?;
    let valid = (1..=32).contains(&entry.len())
        && entry
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    valid.then_some(())?;
    if version == "unknown" {
        return Some((entry, None));
    }
    Some((entry, Some(engine_version(version)?)))
}

/// The `cov_` digest that a transcript coverage proof's identity carries:
/// the Run, the anchor and the proof as published, so every machine that
/// reads the record derives the same identity from it.
pub fn coverage_proof_digest(run_id: &str, anchor: &str, proof: &CoverageProof) -> String {
    let body = serde_json::to_string(proof).unwrap_or_default();
    public_digest(
        "cov_",
        b"art-transcript-coverage-proof-v1",
        "claude_code_transcript",
        &format!("{run_id}\0{anchor}\0{body}"),
    )
}

fn public_digest(prefix: &str, domain: &[u8], source: &str, value: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update([0]);
    hasher.update(source.as_bytes());
    hasher.update([0]);
    hasher.update(value.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(prefix.len() + 32);
    out.push_str(prefix);
    for byte in &digest[..16] {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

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
    /// Direct Desktop observed an initiation without a finished result.
    Pending,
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

/// The gap of a usage record of a turn whose running totals can hold calls
/// that are no part of the usage of a Run. `raw_usage` holds what they grew by,
/// `observed_usage` the part that is proven to be the turn's.
pub(crate) const UNSEPARATED_TURN_USAGE: &str = "unseparated_turn_usage";

/// Whether a declared gap reason says that usage records are missing.
#[must_use]
pub fn has_declared_usage_gap(gap_reason: Option<&str>) -> bool {
    gap_reason.is_some_and(|reasons| {
        reasons.split(',').map(str::trim).any(|reason| {
            matches!(
                reason,
                "missing_usage"
                    | "missing_response_records"
                    | "unsupported_harness_adapter"
                    | "otel_delivery_unconfirmed"
                    | "interrupted_usage"
                    | crate::pending_state::UNCOLLECTED_TAIL
            )
        })
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CostBasis {
    SdkEstimated,
    PricelistRecomputed,
    BilledActual,
}

impl CostBasis {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SdkEstimated => "sdk_estimated",
            Self::PricelistRecomputed => "pricelist_recomputed",
            Self::BilledActual => "billed_actual",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "sdk_estimated" => Some(Self::SdkEstimated),
            "pricelist_recomputed" => Some(Self::PricelistRecomputed),
            "billed_actual" => Some(Self::BilledActual),
            _ => None,
        }
    }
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

/// 归一化 Token 用量：只记录上游实际披露的字段（未知必须记 `None`，绝不填 `0`）。
///
/// 加总铁律：`total_tokens = input_tokens + output_tokens`。
/// 缓存与 reasoning 均为子集，严禁与总量再次相加。
///
/// `input_tokens` 只记录上游披露的输入总量；`uncached_input_tokens` 是单独披露
/// 的未缓存输入。未披露的总量不由适配器推导，而由投影在归属之后按来源语义统一
/// 推导（[`crate::usage::Bounds::close`]）。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NormalizedUsage {
    pub input_tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncached_input_tokens: Option<u64>,
    pub cache_read_input_tokens: Option<u64>,
    pub cache_write_input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    pub reasoning_output_tokens: Option<u64>,
}

impl NormalizedUsage {
    pub fn total_tokens(&self) -> Option<u64> {
        Some(self.input_tokens? + self.output_tokens?)
    }

    /// The proven lower bound of each field, under the constraints that hold
    /// for every source.
    pub(crate) fn observed_lower_bound(&self) -> Self {
        crate::usage::Bounds::disclosed(self)
            .project(crate::usage::Semantics::ANY)
            .0
            .lower_usage()
    }

    pub fn validate_subset_invariants(&self) -> Result<(), String> {
        if let (Some(total), Some(uncached), Some(read), Some(write)) = (
            self.input_tokens,
            self.uncached_input_tokens,
            self.cache_read_input_tokens,
            self.cache_write_input_tokens,
        ) && total != uncached + read + write
        {
            return Err(format!(
                "input_tokens ({total}) 必须等于 uncached_input_tokens、cache_read_input_tokens 与 cache_write_input_tokens 之和 ({})",
                uncached + read + write
            ));
        }
        if let (Some(inp), Some(un)) = (self.input_tokens, self.uncached_input_tokens)
            && un > inp
        {
            return Err(format!(
                "uncached_input_tokens ({un}) 不得大于 input_tokens ({inp})"
            ));
        }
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
    /// Provenance only: never part of an identity or counter-stream comparison.
    pub producer_instance_id: String,
    /// Public source anchor (see [`public_source_anchor`]); absent for lifecycle events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_anchor: Option<String>,
    pub metric_mode: MetricMode,
    pub scope: MetricScope,
    pub completeness: Completeness,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap_reason: Option<String>,
    pub adapter_version: String,
}

/// A compaction call that the session's log shows before the selection of a
/// main transcript's proof.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EarlierCall {
    /// The ID of its `sent` record (`cal_`).
    pub call: String,
    /// The root of the segment it summarized (`seg_`).
    pub segment: String,
    /// When it was sent. A range that covers this time holds the call.
    pub sent_at_ms: i64,
    /// Whether the log shows its answer. Only an answered call can be the
    /// one a boundary waited for.
    pub answered: bool,
}

/// What one import of a Claude Code transcript file proves about the range
/// it selected, by file: counts and digests only
/// (`docs/sources/claude_code_transcript.md`, coverage proof). Each states
/// its selection, the request records the import published for the session
/// and the requests it left pending, so a report can tell a selection that
/// is proven whole from one that is not. Lists are sorted, so a proof has
/// one serialization; only `compaction_segments` repeats a digest, once for
/// each call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "file", rename_all = "snake_case")]
pub enum CoverageProof {
    /// The main transcript of a session.
    Main {
        /// The selection: the inclusive bounds and whether the import
        /// finalized the file.
        since_ms: Option<i64>,
        until_ms: Option<i64>,
        finalize: bool,
        /// Whether `art run finalize` made the import, closing a range of a
        /// deferred Run at the Run's cutoff, `until_ms`.
        cutoff: bool,
        /// For such an import, the upper bound of the range it closes, as
        /// the import before the deferral selected it: `null` for none, and
        /// for any other import.
        replaces_until_ms: Option<i64>,
        /// Whether the Run already held a proof that `art run finalize` made
        /// at its cutoff of the same range when another import read it
        /// again. Absent when it did not.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        after_cutoff: bool,
        /// The request records the import published for the session,
        /// unanswered attempts included, as `req_` digests of their
        /// identities: a report checks each request of the Run against them.
        requests: Vec<String>,
        /// Requests of the session in the selection that the import left
        /// pending.
        pending_requests: u64,
        /// The unanswered attempts among the published requests.
        unanswered_attempts: u64,
        /// The subagents that selected requests launched (`agt_`).
        launched_agents: Vec<String>,
        /// Each launch that a selected request made, as the subagent's ID
        /// and the launch's place among that subagent's launches in the
        /// file (`gen_`): a resumed subagent has one for each launch.
        launches: Vec<String>,
        /// For each of those launches that finished, the subagent's ID, the
        /// launch's place, the usage of its final reply and the number of
        /// its tool calls, as the launch reports them (`fin_`).
        finished_launches: Vec<String>,
        /// Agent tool calls of selected requests that have no result in the
        /// file yet: a subagent the file cannot name is still running.
        open_launches: u64,
        /// For each selected `compact_boundary`, the root of the segment it
        /// closes (`seg_`): the first prompt or the boundary before it.
        boundary_segments: Vec<String>,
        /// Selected boundaries whose segment root the file does not hold.
        unrooted_boundaries: u64,
        /// Whether the file holds a compaction boundary of the session, in
        /// the selection or not: its compaction log exists.
        session_compacted: bool,
        /// The compaction calls of the session's compaction log that start in
        /// the selection, by the ID of their `sent` record (`cal_`), when the
        /// import could tell: empty when the transcript sits where the
        /// harness wrote it and the session has no compaction log there.
        /// `None` when the import cannot tell, as for a copy of the
        /// transcript, or a log it cannot read.
        compaction_calls: Option<Vec<String>>,
        /// For each of `boundary_segments` whose summary the harness computed
        /// ahead, from a call sent before the selection: every call for the
        /// segment that the log shows before the selection. They pair the
        /// boundary and are no usage. Absent when there is none.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        earlier_compaction_calls: Vec<EarlierCall>,
        /// The entry points and engine versions that the selected messages
        /// and boundaries name, as `<entrypoint>@<x.y.z>`; `unknown` stands
        /// for a part a record does not name validly.
        engines: Vec<String>,
    },
    /// The file of one subagent.
    Subagent {
        since_ms: Option<i64>,
        until_ms: Option<i64>,
        finalize: bool,
        /// Whether `art run finalize` made the import, closing a range of a
        /// deferred Run at the Run's cutoff, `until_ms`.
        cutoff: bool,
        /// For such an import, the upper bound of the range it closes, as
        /// the import before the deferral selected it: `null` for none, and
        /// for any other import.
        replaces_until_ms: Option<i64>,
        /// Whether the Run already held a proof that `art run finalize` made
        /// at its cutoff of the same range when another import read it
        /// again. Absent when it did not.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        after_cutoff: bool,
        /// The subagent's own ID (`agt_`).
        agent: String,
        requests: Vec<String>,
        pending_requests: u64,
        /// For each reply that hands the subagent's result back and that the
        /// import published, the subagent's ID, the reply's place among the
        /// file's handbacks, its usage and the number of tool calls up to
        /// it (`fin_`): the final reply of each launch.
        final_replies: Vec<String>,
        /// Records whose `parentUuid` names no record of the file: the file
        /// misses part of the subagent's chain.
        broken_links: u64,
        /// Whether a request of the subagent starts after `until_ms`: it
        /// went on working past the selection, whose requests are written.
        continues_after_selection: bool,
    },
    /// The compaction log of a session.
    Compaction {
        since_ms: Option<i64>,
        until_ms: Option<i64>,
        finalize: bool,
        /// Whether `art run finalize` made the import, closing a range of a
        /// deferred Run at the Run's cutoff, `until_ms`.
        cutoff: bool,
        /// For such an import, the upper bound of the range it closes, as
        /// the import before the deferral selected it: `null` for none, and
        /// for any other import.
        replaces_until_ms: Option<i64>,
        /// Whether the Run already held a proof that `art run finalize` made
        /// at its cutoff of the same range when another import read it
        /// again. Absent when it did not.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        after_cutoff: bool,
        requests: Vec<String>,
        pending_requests: u64,
        /// For each answered compaction call that the import published, the
        /// root of the segment it summarized (`seg_`), once per call.
        compaction_segments: Vec<String>,
        /// Each compaction call that the import published, by the ID of its
        /// `sent` record (`cal_`).
        calls: Vec<String>,
    },
}

/// 独立累计计数流键，用于 `metric_mode == CumulativeSnapshot` 的基线求差。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct CounterStreamKey {
    /// Corroborating alias for cross-reader exclusion. Not a dimension.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_thread: Option<crate::identity::PublicAnchor>,
    pub source: String,
    /// Separates independent upstream counters, even with equal session and start time.
    pub source_anchor: String,
    pub scope: String,
    pub owner_id: String,
    pub metric_name: String,
    pub dimensions_canonical: BTreeMap<String, String>,
    pub counter_start_time: String,
}

/// An engine declaration for the root only. Neither descendants nor
/// measurements inherit this declaration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RootRuntime {
    pub runtime_id: String,
    pub runtime_version: Option<String>,
}

impl CounterStreamKey {
    /// Preserve the stream namespace of historical readings.
    pub(crate) fn stream_json(&self) -> serde_json::Result<String> {
        let mut identity = self.clone();
        identity.desktop_thread = None;
        serde_json::to_string(&identity)
    }
}

/// Immutable execution observations. A meter contributes only through its
/// reconciled projection. The variant fixes the subject and evidence basis.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExecutionFact {
    RootRuntimeDeclared(RootRuntime),
    /// A new registration created by an explicit handoff or retrospective receipt.
    RunRegistration(Box<crate::registration::Registration>),
    /// Bind newly imported records to a verified historical interval.
    BackfillImport(crate::registration::BackfillImport),
    /// Selected T3 requests, including exact replays of older measurements.
    HostedBackfillImport(Box<crate::registration::HostedBackfillImport>),
    /// An independently supplied host observation joined to a native record.
    HostedMember(Box<crate::execution::HostedMember>),
    /// Only the native turn configuration and sampling selection.
    CodexSampling(crate::observations::Sampling),
    /// An independently observed provider response for one bound call.
    OpenaiResponse(crate::observations::Response),
    /// A complete upstream enumeration for one closed Run.
    RunInventory(Box<crate::observations::Inventory>),
    /// A generation-bound direct Codex exec or its matched native interval.
    CodexMeter(Box<crate::codex_meter::Fact>),
    /// Independently observed state, tool attempt or retry edge.
    Outcome(Box<crate::outcomes::Fact>),
    /// One atomic, append-only change to fixed members of this Run.
    MemberChange(Box<crate::attribution::Change>),
    /// A scoped delivery, adoption, review or independently evidenced handoff.
    WorkResult(Box<crate::work::Fact>),
    /// An observed planner response identity, without a provider model claim.
    PlannerBinding(Box<crate::observations::planner::Binding>),
    /// Independent native references, including steps without a response ID.
    PlannerOrigin(Box<crate::observations::planner::Origin>),
    /// A separately joined GenerateContent response, never the planner label.
    GeminiResponse(Box<crate::observations::GeminiResponse>),
    /// A later native measurement with an optional upstream predecessor.
    PlannerUsage(Box<crate::observations::planner::PlannerUsage>),
}

impl ExecutionFact {
    /// Bind the canonical fact to its owning Run and the time it was recorded.
    pub fn event(self, run_id: &str, recorded_at_ms: i64) -> EventEnvelope {
        use crate::identity::{ArtCliEvent, RecordKey};
        EventEnvelope {
            schema_version: EVENT_SCHEMA_VERSION,
            ingest_event_id: RecordKey::ArtCli {
                run: run_id.to_owned(),
                event: ArtCliEvent::ExecutionEvidence {
                    digest: self.digest(run_id),
                },
            }
            .encode(),
            native_event_id: None,
            run_id: run_id.to_owned(),
            recorded_at_ms: Some(recorded_at_ms),
            payload: EventPayload::ExecutionEvidence { fact: self },
        }
    }

    pub fn digest(&self, run_id: &str) -> String {
        let body = serde_json::to_string(self).expect("execution facts contain only JSON fields");
        public_digest("ctx_", b"art-execution-evidence-v1", run_id, &body)
    }
}

/// JSONL 中单行不可变事件信封。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EventEnvelope {
    pub schema_version: u32,
    /// 采集事件幂等身份：原生事件 ID，或源锚点加逻辑记录序号；不含 producer 与字节偏移。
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

/// Fields that preview builds wrote on `run_ended`, always `null`, before
/// they were removed: no producer ever filled them. Every reader of a Run
/// file accepts such a `null` field, which states nothing, and rejects any
/// other value, so a value no report reads never passes unnoticed. They are
/// never written.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RemovedRunEndedFields {
    #[serde(default, skip_serializing, deserialize_with = "removed_null")]
    usage_summary: (),
    #[serde(default, skip_serializing, deserialize_with = "removed_null")]
    raw_usage: (),
    #[serde(default, skip_serializing, deserialize_with = "removed_null")]
    cost_usd: (),
    #[serde(default, skip_serializing, deserialize_with = "removed_null")]
    cost_basis: (),
}

fn removed_null<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<(), D::Error> {
    if Value::deserialize(deserializer)?.is_null() {
        Ok(())
    } else {
        Err(serde::de::Error::custom(
            "usage_summary、raw_usage、cost_usd、cost_basis 已从 run_ended 移除，只接受预览版写下的 null",
        ))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event_type", rename_all = "snake_case")]
pub enum EventPayload {
    RunStarted {
        parent_run_id: Option<String>,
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
        /// Unresolved attempts observed before this end, in anchor order.
        /// Absent on historical or unscoped declarations.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        tool_gaps: Vec<crate::outcomes::ToolGap>,
        provenance: Provenance,
        /// Fields that preview builds wrote and `run_ended` no longer has.
        #[serde(flatten)]
        removed: RemovedRunEndedFields,
    },
    RequestCompleted {
        request_id: String,
        #[serde(default)]
        native_message_id: Option<String>,
        /// The model name as upstream wrote it. Reports derive the canonical
        /// ID from it ([`crate::model::canonical`]); records hold nothing
        /// derived from it.
        raw_model_id: String,
        effort: EffortTriple,
        status: RunStatus,
        #[serde(default)]
        started_at_ms: Option<i64>,
        #[serde(default)]
        ended_at_ms: Option<i64>,
        #[serde(default)]
        request_latency_ms: Option<u64>,
        /// 运行级 API 耗时，与单次 `request_latency_ms` 严格分离。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_api_duration_ms: Option<u64>,
        /// 运行级耗时，按上游原值保留，与单次 `request_latency_ms` 严格分离。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        run_duration_ms: Option<u64>,
        usage: NormalizedUsage,
        /// What the records of the request state at least, field by field,
        /// when `usage` is not all they disclose: the largest value each
        /// field states among them, as disclosed and not closed. Only lower
        /// bounds; a delta record only.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        observed_usage: Option<Box<NormalizedUsage>>,
        #[serde(default)]
        raw_usage: Option<Box<Value>>,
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
        /// Complete, sorted set for the admitted ranges at this revision, even
        /// on a delta. Earlier writers could state the gap without naming it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        missing_compaction_responses: Vec<crate::identity::PublicAnchor>,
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
    /// A source anchor learned for a record that was first written without
    /// one. Records identified by native IDs need no anchor, so a later import
    /// may corroborate it; any further anchor must agree with this one.
    SourceAnchorEvidence {
        record_id: String,
        provenance: Provenance,
    },
    /// The one immutable primary meter and key grammar of a Copilot session.
    CopilotPrimary {
        primary_meter: PrimaryMeter,
        key_scheme: KeyScheme,
        provenance: Provenance,
    },
    /// One canonical start unit claimed by exactly one ART Run.
    CopilotUnitOwnership {
        unit_digest: String,
        unit_kind: UnitKind,
        provenance: Provenance,
    },
    /// One strong, one-to-one alias of an immutable canonical call.
    CopilotCallAlias {
        call_digest: String,
        alias_namespace: String,
        alias_digest: String,
        provenance: Provenance,
    },
    /// One immutable semantic field observation of a canonical call.
    CopilotFieldEvidence {
        call_digest: String,
        evidence_digest: String,
        field: FieldSemantic,
        value: FieldEvidenceValue,
        provenance: Provenance,
    },
    /// What one import of a Claude Code transcript file proves about the
    /// range it selected: counts and digests only, never usage.
    TranscriptCoverage {
        #[serde(flatten)]
        proof: CoverageProof,
        provenance: Provenance,
    },
    /// A work item that the Run works on. A Run links each of its work items
    /// once, declared at the start or added before its end, and never
    /// removes one.
    TaskLinked {
        task_id: String,
    },
    ExecutionEvidence {
        fact: ExecutionFact,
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

impl EventPayload {
    pub(crate) fn provenance_mut(&mut self) -> Option<&mut Provenance> {
        match self {
            Self::RunStarted { provenance, .. }
            | Self::RunEnded { provenance, .. }
            | Self::RequestCompleted { provenance, .. }
            | Self::DesktopUsage { provenance, .. }
            | Self::SourceAnchorEvidence { provenance, .. }
            | Self::CopilotPrimary { provenance, .. }
            | Self::CopilotUnitOwnership { provenance, .. }
            | Self::CopilotCallAlias { provenance, .. }
            | Self::CopilotFieldEvidence { provenance, .. }
            | Self::TranscriptCoverage { provenance, .. }
            | Self::ToolCallCompleted { provenance, .. } => Some(provenance),
            Self::TaskLinked { .. }
            | Self::CommitLinked { .. }
            | Self::ExecutionEvidence { .. } => None,
        }
    }
}

impl EventPayload {
    pub(crate) fn provenance(&self) -> Option<&Provenance> {
        match self {
            Self::RunStarted { provenance, .. }
            | Self::RunEnded { provenance, .. }
            | Self::RequestCompleted { provenance, .. }
            | Self::DesktopUsage { provenance, .. }
            | Self::SourceAnchorEvidence { provenance, .. }
            | Self::CopilotPrimary { provenance, .. }
            | Self::CopilotUnitOwnership { provenance, .. }
            | Self::CopilotCallAlias { provenance, .. }
            | Self::CopilotFieldEvidence { provenance, .. }
            | Self::TranscriptCoverage { provenance, .. }
            | Self::ToolCallCompleted { provenance, .. } => Some(provenance),
            Self::TaskLinked { .. }
            | Self::CommitLinked { .. }
            | Self::ExecutionEvidence { .. } => None,
        }
    }
}

impl EventEnvelope {
    /// Whether this record can contribute direct Codex usage.
    #[must_use]
    pub fn is_codex_measurement(&self) -> bool {
        matches!(
            self.source(),
            Some(crate::identity::CODEX_CLI | crate::identity::CODEX_DESKTOP)
        ) && matches!(
            self.payload,
            EventPayload::RequestCompleted { .. }
                | EventPayload::DesktopUsage { usage: Some(_), .. }
        )
    }

    /// The source that wrote this record, such as `claude_code_transcript`
    /// or `art_cli`, for a record that names one.
    pub fn source(&self) -> Option<&str> {
        Some(self.payload.provenance()?.source.as_str())
    }

    /// The upstream source anchor this record names, if any.
    pub fn source_anchor(&self) -> Option<&str> {
        self.payload.provenance()?.source_anchor.as_deref()
    }

    /// Evidence that corroborates `self` with the anchor `with` carries.
    pub fn anchor_evidence(&self, with: &Self) -> Option<Self> {
        let provenance = with.payload.provenance()?.clone();
        provenance.source_anchor.as_ref()?;
        let record = crate::identity::RecordKey::decode(&self.ingest_event_id).ok()?;
        Some(Self {
            schema_version: self.schema_version,
            ingest_event_id: crate::identity::RecordKey::AnchorEvidence(Box::new(record)).encode(),
            native_event_id: None,
            run_id: self.run_id.clone(),
            recorded_at_ms: None,
            payload: EventPayload::SourceAnchorEvidence {
                record_id: self.ingest_event_id.clone(),
                provenance,
            },
        })
    }
}

impl EventEnvelope {
    /// The one fact comparison shared by the writer, replay checks and
    /// `validate`. The producer is provenance only. A source anchor on a
    /// record identified by native IDs is optional corroboration: a missing
    /// anchor is compatible with a known one, two different anchors are not.
    pub fn same_record(&self, other: &Self) -> bool {
        let mut left = self.clone();
        let mut right = other.clone();
        let left_anchor = left
            .payload
            .provenance()
            .and_then(|p| p.source_anchor.clone());
        let right_anchor = right
            .payload
            .provenance()
            .and_then(|p| p.source_anchor.clone());
        if let (
            EventPayload::RequestCompleted {
                counter_stream: Some(a),
                ..
            },
            EventPayload::RequestCompleted {
                counter_stream: Some(b),
                ..
            },
        ) = (&mut left.payload, &mut right.payload)
            && (a.desktop_thread.is_none() || b.desktop_thread.is_none())
        {
            a.desktop_thread = None;
            b.desktop_thread = None;
        }
        let compatible = left_anchor.is_none() || right_anchor.is_none();
        for event in [&mut left, &mut right] {
            if let Some(provenance) = event.payload.provenance_mut() {
                provenance.producer_instance_id.clear();
                if compatible {
                    provenance.source_anchor = None;
                }
            }
        }
        left == right
    }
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
    /// Separately verified Run links. These are not extra PR commits.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub commit_rewrites: Vec<CommitRewrite>,
}

/// One Run's full commit names, in rewrite order, ending at a final PR commit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CommitRewrite {
    pub run_id: String,
    pub oids: Vec<String>,
    /// Sources of replay conflicts verified to retain the new parent's files.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_base: Vec<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub unresolved_reason: Option<RewriteFailure>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RewriteFailure {
    RewriteObjectMissing,
    RewriteInvalidCommit,
    RewriteMetadataMismatch,
    RewriteOwnerConflict,
    RewriteAmbiguous,
    RewriteReplayUnavailable,
    RewriteConflict,
    RewriteTreeMismatch,
    RewriteTargetUnresolved,
    RewriteLinkMissing,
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
