//! Canonical Copilot identity and evidence merge contracts.
//!
//! Readers may observe Copilot through OTel, the session journal or the SDK,
//! but these rules produce one immutable accounting identity. The types here
//! do not authorize a reader to publish facts: callers must still pass the
//! writer, claim and coverage gates.

use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use crate::identity::COPILOT_SESSION;
use crate::identity::PublicAnchor;

pub mod watch;

/// The OTel reader channel; it is never a public accounting source.
pub const COPILOT_OTEL: &str = "copilot_otel";
/// The persisted session journal reader channel.
pub const COPILOT_SESSION_JOURNAL: &str = "copilot_session_journal";
/// The SDK-controlled live event reader channel.
pub const COPILOT_SDK: &str = "copilot_sdk";

/// A primary meter that may establish canonical accounting facts.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrimaryMeter {
    Otel,
    SessionJournal,
    Sdk,
}

impl PrimaryMeter {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Otel => "otel",
            Self::SessionJournal => "session_journal",
            Self::Sdk => "sdk",
        }
    }
}

/// The fixed key grammar of one primary meter generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyScheme {
    OtelResponseIdV1,
    OtelTraceSpanV1,
    JournalAccountingV1,
    SdkApiCallV1,
}

impl KeyScheme {
    pub const fn meter(self) -> PrimaryMeter {
        match self {
            Self::OtelResponseIdV1 | Self::OtelTraceSpanV1 => PrimaryMeter::Otel,
            Self::JournalAccountingV1 => PrimaryMeter::SessionJournal,
            Self::SdkApiCallV1 => PrimaryMeter::Sdk,
        }
    }

    pub const fn as_str(self) -> &'static str {
        key_scheme_name(self)
    }
}

/// The session-wide immutable primary meter registration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrimaryRegistration {
    anchor: PublicAnchor,
    meter: PrimaryMeter,
    key_scheme: KeyScheme,
}

impl PrimaryRegistration {
    /// # Errors
    /// Rejects a key scheme owned by another meter.
    pub fn new(
        anchor: PublicAnchor,
        meter: PrimaryMeter,
        key_scheme: KeyScheme,
    ) -> Result<Self, CopilotContractError> {
        if key_scheme.meter() != meter {
            return Err(CopilotContractError::new(
                "copilot_primary_key_conflict",
                "primary meter 与 key scheme 不属于同一 generation",
            ));
        }
        Ok(Self {
            anchor,
            meter,
            key_scheme,
        })
    }

    /// # Errors
    /// Rejects a second primary or key scheme for the same source session.
    pub fn compatible_with(&self, other: &Self) -> Result<(), CopilotContractError> {
        if self.anchor != other.anchor {
            return Err(CopilotContractError::new(
                "copilot_session_scope_mismatch",
                "primary registration 的 source session 不一致",
            ));
        }
        if self.meter != other.meter {
            return Err(CopilotContractError::new(
                "copilot_primary_conflict",
                "同一 session 已登记其他 primary meter",
            ));
        }
        if self.key_scheme != other.key_scheme {
            return Err(CopilotContractError::new(
                "copilot_primary_key_conflict",
                "同一 session 已登记其他 key scheme",
            ));
        }
        Ok(())
    }

    pub fn anchor(&self) -> &PublicAnchor {
        &self.anchor
    }

    pub const fn meter(&self) -> PrimaryMeter {
        self.meter
    }

    pub const fn key_scheme(&self) -> KeyScheme {
        self.key_scheme
    }
}

/// Rebuildable, repository-wide primary registrations.
#[derive(Default, Clone, Debug)]
pub struct PrimaryRegistry {
    registrations: BTreeMap<PublicAnchor, PrimaryRegistration>,
}

impl PrimaryRegistry {
    /// Registers a primary once and atomically rejects a second scheme.
    ///
    /// # Errors
    /// Rejects a different primary or key scheme for the same session anchor.
    pub fn register(
        &mut self,
        registration: PrimaryRegistration,
    ) -> Result<(), CopilotContractError> {
        if let Some(held) = self.registrations.get(&registration.anchor) {
            return held.compatible_with(&registration);
        }
        self.registrations
            .insert(registration.anchor.clone(), registration);
        Ok(())
    }

    pub fn registration(&self, anchor: &PublicAnchor) -> Option<&PrimaryRegistration> {
        self.registrations.get(anchor)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum IdentityNamespace {
    ResponseId,
    AccountingUsage,
    TraceSpan,
    ApiCall,
    ToolCall,
}

/// A published opaque digest used by canonical calls and aliases.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CopilotDigest(String);

impl CopilotDigest {
    fn derive(prefix: &str, parts: &[&str]) -> Self {
        let mut hasher = Sha256::new();
        hasher.update(b"art-copilot-identity-v1");
        for part in parts {
            hasher.update([0]);
            hasher.update(part.as_bytes());
        }
        let digest = hasher.finalize();
        let mut out = String::with_capacity(prefix.len() + 32);
        out.push_str(prefix);
        for byte in &digest[..16] {
            out.push_str(&format!("{byte:02x}"));
        }
        Self(out)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The immutable primary identity of one Copilot call.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CopilotCallKey {
    anchor: PublicAnchor,
    digest: CopilotDigest,
    key_scheme: KeyScheme,
}

/// The immutable primary identity of one Copilot tool execution.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CopilotToolKey {
    anchor: PublicAnchor,
    digest: CopilotDigest,
}

impl CopilotToolKey {
    /// Derives a stable tool key from a verified source-local `toolCallId`.
    pub fn tool_call(
        anchor: &PublicAnchor,
        tool_call_id: &str,
    ) -> Result<Self, CopilotContractError> {
        if tool_call_id.is_empty() {
            return Err(CopilotContractError::new(
                "copilot_missing_tool_identity",
                "verified toolCallId 不能为空",
            ));
        }
        Ok(Self {
            anchor: anchor.clone(),
            digest: CopilotDigest::derive("tool_", &[anchor.as_str(), "tool_call", tool_call_id]),
        })
    }

    pub fn anchor(&self) -> &PublicAnchor {
        &self.anchor
    }

    pub fn digest(&self) -> &CopilotDigest {
        &self.digest
    }
}

impl CopilotCallKey {
    /// Creates an OTel response-ID call key for a registered primary.
    pub fn otel_response(
        registration: &PrimaryRegistration,
        response_id: &str,
    ) -> Result<Self, CopilotContractError> {
        Self::strong(
            registration,
            KeyScheme::OtelResponseIdV1,
            IdentityNamespace::ResponseId,
            &[response_id],
        )
    }

    /// Creates an OTel trace/span call key for a registered primary.
    pub fn otel_trace_span(
        registration: &PrimaryRegistration,
        trace_id: &str,
        span_id: &str,
    ) -> Result<Self, CopilotContractError> {
        Self::strong(
            registration,
            KeyScheme::OtelTraceSpanV1,
            IdentityNamespace::TraceSpan,
            &[trace_id, span_id],
        )
    }

    /// Creates a session-journal accounting call key for a registered primary.
    pub fn journal_accounting(
        registration: &PrimaryRegistration,
        source_session_id: &str,
        usage_id: &str,
    ) -> Result<Self, CopilotContractError> {
        Self::strong(
            registration,
            KeyScheme::JournalAccountingV1,
            IdentityNamespace::AccountingUsage,
            &[source_session_id, usage_id],
        )
    }

    /// Creates an SDK API-call key for a registered primary.
    pub fn sdk_api_call(
        registration: &PrimaryRegistration,
        api_call_id: &str,
    ) -> Result<Self, CopilotContractError> {
        Self::strong(
            registration,
            KeyScheme::SdkApiCallV1,
            IdentityNamespace::ApiCall,
            &[api_call_id],
        )
    }

    fn strong(
        registration: &PrimaryRegistration,
        key_scheme: KeyScheme,
        namespace: IdentityNamespace,
        native: &[&str],
    ) -> Result<Self, CopilotContractError> {
        if registration.key_scheme != key_scheme {
            return Err(CopilotContractError::new(
                "copilot_primary_key_conflict",
                "call identity 未使用已登记的 key scheme",
            ));
        }
        if native.iter().any(|part| part.is_empty()) {
            return Err(CopilotContractError::new(
                "copilot_missing_call_identity",
                "strong call identity 含空字段",
            ));
        }
        let namespace =
            serde_json::to_string(&namespace).expect("serializing an enum variant cannot fail");
        let mut parts = vec![
            registration.anchor.as_str(),
            key_scheme_name(key_scheme),
            namespace.as_str(),
        ];
        parts.extend_from_slice(native);
        Ok(Self {
            anchor: registration.anchor.clone(),
            digest: CopilotDigest::derive("call_", &parts),
            key_scheme,
        })
    }

    pub fn anchor(&self) -> &PublicAnchor {
        &self.anchor
    }

    pub fn digest(&self) -> &CopilotDigest {
        &self.digest
    }

    pub const fn key_scheme(&self) -> KeyScheme {
        self.key_scheme
    }
}

const fn key_scheme_name(scheme: KeyScheme) -> &'static str {
    match scheme {
        KeyScheme::OtelResponseIdV1 => "otel_response_id_v1",
        KeyScheme::OtelTraceSpanV1 => "otel_trace_span_v1",
        KeyScheme::JournalAccountingV1 => "journal_accounting_v1",
        KeyScheme::SdkApiCallV1 => "sdk_api_call_v1",
    }
}

/// A cross-channel strong identity that may point to a canonical call.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct CallAlias {
    namespace: String,
    digest: CopilotDigest,
}

impl CallAlias {
    pub fn response_id(anchor: &PublicAnchor, value: &str) -> Result<Self, CopilotContractError> {
        Self::new_parts("response_id", &[anchor.as_str(), value])
    }

    pub fn usage_id(
        anchor: &PublicAnchor,
        source_session_id: &str,
        usage_id: &str,
    ) -> Result<Self, CopilotContractError> {
        Self::new_parts(
            "accounting_usage",
            &[anchor.as_str(), source_session_id, usage_id],
        )
    }

    pub fn trace_span(
        anchor: &PublicAnchor,
        trace_id: &str,
        span_id: &str,
    ) -> Result<Self, CopilotContractError> {
        Self::new_parts("trace_span", &[anchor.as_str(), trace_id, span_id])
    }

    fn new_parts(namespace: &str, values: &[&str]) -> Result<Self, CopilotContractError> {
        if values.iter().any(|value| value.is_empty()) {
            return Err(CopilotContractError::new(
                "copilot_missing_alias_identity",
                "strong alias 含空字段",
            ));
        }
        let mut parts = vec![namespace];
        parts.extend_from_slice(values);
        Ok(Self {
            namespace: namespace.to_owned(),
            digest: CopilotDigest::derive("alias_", &parts),
        })
    }

    pub fn namespace(&self) -> &str {
        &self.namespace
    }

    pub fn digest(&self) -> &CopilotDigest {
        &self.digest
    }
}

/// Publicly rebuildable uniqueness of strong aliases within one repository.
#[derive(Default, Clone, Debug)]
pub struct AliasRegistry {
    owners: BTreeMap<CallAlias, CopilotCallKey>,
}

impl AliasRegistry {
    /// Registers an alias without changing either canonical call key.
    ///
    /// # Errors
    /// Rejects an alias that would point to two canonical calls.
    pub fn register(
        &mut self,
        alias: CallAlias,
        call: &CopilotCallKey,
    ) -> Result<(), CopilotContractError> {
        if let Some(owner) = self.owners.get(&alias) {
            if owner != call {
                return Err(CopilotContractError::new(
                    "copilot_alias_conflict",
                    "同一 strong alias 连接到多个 canonical call",
                ));
            }
            return Ok(());
        }
        self.owners.insert(alias, call.clone());
        Ok(())
    }

    pub fn call(&self, alias: &CallAlias) -> Option<&CopilotCallKey> {
        self.owners.get(alias)
    }
}

/// The verified start-point category of one selected ownership unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitKind {
    Interaction,
    Turn,
    AgentInvocation,
}

impl UnitKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Interaction => "interaction",
            Self::Turn => "turn",
            Self::AgentInvocation => "agent_invocation",
        }
    }
}

/// A stable, opaque ownership key for one unit start point.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct CopilotUnitKey {
    anchor: PublicAnchor,
    kind: UnitKind,
    digest: CopilotDigest,
}

impl CopilotUnitKey {
    /// # Errors
    /// Rejects an empty unit start identity.
    pub fn new(
        anchor: PublicAnchor,
        kind: UnitKind,
        start_identity: &str,
    ) -> Result<Self, CopilotContractError> {
        if start_identity.is_empty() {
            return Err(CopilotContractError::new(
                "copilot_missing_unit_identity",
                "unit start identity 不能为空",
            ));
        }
        let kind_name = match kind {
            UnitKind::Interaction => "interaction",
            UnitKind::Turn => "turn",
            UnitKind::AgentInvocation => "agent_invocation",
        };
        Ok(Self {
            digest: CopilotDigest::derive("unit_", &[anchor.as_str(), kind_name, start_identity]),
            anchor,
            kind,
        })
    }

    pub fn anchor(&self) -> &PublicAnchor {
        &self.anchor
    }

    pub const fn kind(&self) -> UnitKind {
        self.kind
    }

    pub fn digest(&self) -> &CopilotDigest {
        &self.digest
    }
}

/// Rebuildable ownership of a verified Copilot unit start.
#[derive(Default, Clone, Debug)]
pub struct UnitOwnershipRegistry {
    owners: BTreeMap<CopilotUnitKey, String>,
}

impl UnitOwnershipRegistry {
    /// Claims a unit before delayed response/usage evidence is admitted.
    ///
    /// An absent owner is not inferred from a currently active Run.
    ///
    /// # Errors
    /// Rejects an invalid Run ID or a different owner for the same unit.
    pub fn claim(
        &mut self,
        unit: CopilotUnitKey,
        run_id: &str,
    ) -> Result<(), CopilotContractError> {
        crate::run_id::validate_run_id(run_id).map_err(|_| {
            CopilotContractError::new("invalid_run_id", "Copilot ownership 的 Run ID 不合法")
        })?;
        if let Some(owner) = self.owners.get(&unit) {
            if owner != run_id {
                return Err(CopilotContractError::new(
                    "record_owned_by_other_run",
                    "同一 Copilot unit 已由其他 Run claim",
                ));
            }
            return Ok(());
        }
        self.owners.insert(unit, run_id.to_owned());
        Ok(())
    }

    pub fn owner(&self, unit: &CopilotUnitKey) -> Option<&str> {
        self.owners.get(unit).map(String::as_str)
    }
}

/// A semantic field whose immutable evidence may be merged.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldSemantic {
    InputTokens,
    OutputTokens,
    CacheReadTokens,
    CacheWriteTokens,
    ReasoningTokens,
    RequestedModel,
    ResolvedModel,
}

impl FieldSemantic {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InputTokens => "input_tokens",
            Self::OutputTokens => "output_tokens",
            Self::CacheReadTokens => "cache_read_tokens",
            Self::CacheWriteTokens => "cache_write_tokens",
            Self::ReasoningTokens => "reasoning_tokens",
            Self::RequestedModel => "requested_model",
            Self::ResolvedModel => "resolved_model",
        }
    }

    pub const fn is_numeric(self) -> bool {
        matches!(
            self,
            Self::InputTokens
                | Self::OutputTokens
                | Self::CacheReadTokens
                | Self::CacheWriteTokens
                | Self::ReasoningTokens
        )
    }
}

/// Known value and its exactness for a non-negative integer field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NumericConstraint {
    pub lower_bound: Option<u64>,
    pub exact: Option<u64>,
}

/// The immutable value of one semantic Copilot field.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum FieldEvidenceValue {
    Numeric {
        lower_bound: Option<u64>,
        exact: Option<u64>,
    },
    Text {
        value: String,
    },
}

impl FieldEvidenceValue {
    pub const fn numeric(value: NumericConstraint) -> Self {
        Self::Numeric {
            lower_bound: value.lower_bound,
            exact: value.exact,
        }
    }

    pub fn text(value: &str) -> Result<Self, CopilotContractError> {
        if value.trim().is_empty() || value.chars().any(char::is_control) {
            return Err(CopilotContractError::new(
                "copilot_invalid_text_evidence",
                "text field evidence 不能为空或包含控制字符",
            ));
        }
        Ok(Self::Text {
            value: value.to_owned(),
        })
    }
}

impl NumericConstraint {
    pub const fn unknown() -> Self {
        Self {
            lower_bound: None,
            exact: None,
        }
    }

    pub const fn lower_bound(value: u64) -> Self {
        Self {
            lower_bound: Some(value),
            exact: None,
        }
    }

    pub const fn exact(value: u64) -> Self {
        Self {
            lower_bound: Some(value),
            exact: Some(value),
        }
    }

    /// Raise the lower bound without stating an exact value.
    ///
    /// Evidence that is irreconcilable with the exact value still proves the
    /// value is at least that much, so it must not be dropped.
    #[must_use]
    pub fn at_least_lower_bound(mut self, bound: u64) -> Self {
        self.lower_bound = match self.lower_bound {
            Some(current) => Some(current.max(bound)),
            None => Some(bound),
        };
        self
    }

    /// Deterministically joins compatible evidence constraints.
    ///
    /// # Errors
    /// Rejects incompatible exact values or an exact value below a proven
    /// lower bound.
    pub fn merge(self, other: Self) -> Result<Self, CopilotContractError> {
        let exact = match (self.exact, other.exact) {
            (Some(left), Some(right)) if left != right => {
                return Err(CopilotContractError::new(
                    "copilot_field_evidence_conflict",
                    "同一语义字段的 exact 值不兼容",
                ));
            }
            (Some(value), _) | (_, Some(value)) => Some(value),
            (None, None) => None,
        };
        let lower_bound = max_option(self.lower_bound, other.lower_bound);
        if exact.is_some_and(|value| lower_bound.is_some_and(|bound| value < bound)) {
            return Err(CopilotContractError::new(
                "copilot_field_evidence_conflict",
                "exact 值小于已证明的 lower bound",
            ));
        }
        Ok(Self {
            lower_bound: max_option(lower_bound, exact),
            exact,
        })
    }
}

fn max_option(left: Option<u64>, right: Option<u64>) -> Option<u64> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.max(right)),
        (left, right) => left.or(right),
    }
}

/// Stable identity for one immutable field-evidence record.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FieldEvidenceId(CopilotDigest);

impl FieldEvidenceId {
    pub fn derive(
        call: &CopilotCallKey,
        channel: &str,
        channel_record_id: &str,
        field: FieldSemantic,
    ) -> Self {
        let field = serde_json::to_string(&field).expect("serializing an enum variant cannot fail");
        Self(CopilotDigest::derive(
            "evidence_",
            &[
                call.digest().as_str(),
                channel,
                channel_record_id,
                field.as_str(),
            ],
        ))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

/// One immutable field observation, independent of arrival order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NumericFieldEvidence {
    pub id: FieldEvidenceId,
    pub call: CopilotCallKey,
    pub semantic: FieldSemantic,
    pub value: NumericConstraint,
}

/// Merge all numeric evidence for compatible fields deterministically.
///
/// # Errors
/// Rejects incompatible exact values or bounds.
pub fn merge_numeric_evidence(
    evidence: impl IntoIterator<Item = NumericFieldEvidence>,
) -> Result<BTreeMap<FieldSemantic, NumericConstraint>, CopilotContractError> {
    let mut by_id: BTreeMap<FieldEvidenceId, NumericFieldEvidence> = BTreeMap::new();
    for item in evidence {
        if item.call
            != by_id
                .values()
                .next()
                .map_or_else(|| item.call.clone(), |first| first.call.clone())
        {
            return Err(CopilotContractError::new(
                "copilot_field_entity_mismatch",
                "一次合并只能投影同一个 canonical call",
            ));
        }
        if let Some(held) = by_id.get(&item.id) {
            if held != &item {
                return Err(CopilotContractError::new(
                    "copilot_evidence_identity_conflict",
                    "同一 evidence ID 带有不同内容",
                ));
            }
            continue;
        }
        by_id.insert(item.id.clone(), item);
    }

    let mut merged: BTreeMap<FieldSemantic, NumericConstraint> = BTreeMap::new();
    for item in by_id.into_values() {
        let next = merged
            .entry(item.semantic)
            .or_insert_with(NumericConstraint::unknown)
            .merge(item.value)?;
        merged.insert(item.semantic, next);
    }
    Ok(merged)
}

/// Existence knowledge of calls in one selected source range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExistenceCoverage {
    Unknown,
    LowerBound,
    Complete,
}

/// Knowledge of the selected calls' Run ownership.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttributionCoverage {
    Unknown,
    Partial,
    Exact,
}

/// Delivery state of the selected evidence range.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryCoverage {
    Open,
    Unconfirmed,
    Closed,
}

/// Coverage dimensions kept distinct from `Completeness`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CopilotCoverage {
    pub existence: ExistenceCoverage,
    pub attribution: AttributionCoverage,
    pub terminality_known: bool,
    pub delivery: DeliveryCoverage,
}

impl CopilotCoverage {
    pub const fn request_count_known_complete(&self) -> bool {
        matches!(self.existence, ExistenceCoverage::Complete)
    }

    pub const fn request_totals_eligible_for_exact(&self, all_admitted_fields_exact: bool) -> bool {
        self.request_count_known_complete()
            && matches!(self.attribution, AttributionCoverage::Exact)
            && all_admitted_fields_exact
    }
}

/// A stable Phase 0/1 contract error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CopilotContractError {
    pub code: &'static str,
    pub message: &'static str,
}

impl CopilotContractError {
    const fn new(code: &'static str, message: &'static str) -> Self {
        Self { code, message }
    }
}

impl fmt::Display for CopilotContractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.message, self.code)
    }
}

impl std::error::Error for CopilotContractError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn registration(meter: PrimaryMeter, scheme: KeyScheme) -> PrimaryRegistration {
        PrimaryRegistration::new(
            PublicAnchor::derive(COPILOT_SESSION, "session-a"),
            meter,
            scheme,
        )
        .unwrap()
    }

    #[test]
    fn primary_registration_is_session_wide_and_immutable() {
        let held = registration(PrimaryMeter::Otel, KeyScheme::OtelResponseIdV1);
        let same = registration(PrimaryMeter::Otel, KeyScheme::OtelResponseIdV1);
        assert_eq!(held.compatible_with(&same), Ok(()));
        let conflict = registration(PrimaryMeter::SessionJournal, KeyScheme::JournalAccountingV1);
        assert_eq!(
            held.compatible_with(&conflict).unwrap_err().code,
            "copilot_primary_conflict"
        );
    }

    #[test]
    fn primary_registry_rejects_another_worktree_scheme() {
        let first = registration(PrimaryMeter::Otel, KeyScheme::OtelResponseIdV1);
        let second = registration(PrimaryMeter::SessionJournal, KeyScheme::JournalAccountingV1);
        let mut registry = PrimaryRegistry::default();
        registry.register(first).unwrap();
        assert_eq!(
            registry.register(second).unwrap_err().code,
            "copilot_primary_conflict"
        );
    }

    #[test]
    fn call_keys_are_deterministic_and_never_use_raw_ids_publicly() {
        let primary = registration(PrimaryMeter::Otel, KeyScheme::OtelResponseIdV1);
        let left = CopilotCallKey::otel_response(&primary, "secret-provider-id").unwrap();
        let right = CopilotCallKey::otel_response(&primary, "secret-provider-id").unwrap();
        assert_eq!(left, right);
        assert!(!left.digest().as_str().contains("secret-provider-id"));
    }

    #[test]
    fn a_late_alias_cannot_rekey_or_split_a_call() {
        let primary = registration(PrimaryMeter::Otel, KeyScheme::OtelResponseIdV1);
        let first = CopilotCallKey::otel_response(&primary, "response-1").unwrap();
        let other = CopilotCallKey::otel_response(&primary, "response-2").unwrap();
        let alias = CallAlias::usage_id(primary.anchor(), "session-a", "usage-1").unwrap();
        let mut aliases = AliasRegistry::default();
        aliases.register(alias.clone(), &first).unwrap();
        aliases.register(alias.clone(), &first).unwrap();
        assert_eq!(aliases.call(&alias), Some(&first));
        assert_eq!(
            aliases.register(alias, &other).unwrap_err().code,
            "copilot_alias_conflict"
        );
        assert_eq!(first.key_scheme(), KeyScheme::OtelResponseIdV1);
    }

    #[test]
    fn strong_aliases_are_scoped_to_the_source_session_anchor() {
        let left = PrimaryRegistration::new(
            PublicAnchor::derive(COPILOT_SESSION, "session-a"),
            PrimaryMeter::Otel,
            KeyScheme::OtelResponseIdV1,
        )
        .unwrap();
        let right = PrimaryRegistration::new(
            PublicAnchor::derive(COPILOT_SESSION, "session-b"),
            PrimaryMeter::Otel,
            KeyScheme::OtelResponseIdV1,
        )
        .unwrap();
        let left_alias = CallAlias::response_id(left.anchor(), "provider-id").unwrap();
        let right_alias = CallAlias::response_id(right.anchor(), "provider-id").unwrap();
        assert_ne!(left_alias, right_alias);
    }

    #[test]
    fn delayed_evidence_uses_preclaimed_ownership_not_an_active_run() {
        let first = UnitOwnershipRegistry::default();
        let unit = CopilotUnitKey::new(
            PublicAnchor::derive(COPILOT_SESSION, "session-a"),
            UnitKind::Turn,
            "turn-0",
        )
        .unwrap();
        assert_eq!(first.owner(&unit), None);

        let mut registry = UnitOwnershipRegistry::default();
        let run = crate::run_id::generate_run_id().unwrap();
        registry.claim(unit.clone(), &run).unwrap();
        assert_eq!(registry.owner(&unit), Some(run.as_str()));
    }

    #[test]
    fn numeric_evidence_merges_bounds_without_order_dependence() {
        let primary = registration(PrimaryMeter::Otel, KeyScheme::OtelResponseIdV1);
        let call = CopilotCallKey::otel_response(&primary, "response-1").unwrap();
        let evidence = |id, value| NumericFieldEvidence {
            id: FieldEvidenceId::derive(&call, "journal", id, FieldSemantic::ReasoningTokens),
            call: call.clone(),
            semantic: FieldSemantic::ReasoningTokens,
            value,
        };
        let forward = vec![
            evidence("lower", NumericConstraint::lower_bound(10)),
            evidence("exact", NumericConstraint::exact(15)),
        ];
        let reverse = forward.iter().rev().cloned().collect::<Vec<_>>();
        let merged = NumericConstraint::exact(15);
        assert_eq!(
            merge_numeric_evidence(forward).unwrap()[&FieldSemantic::ReasoningTokens],
            merged
        );
        assert_eq!(
            merge_numeric_evidence(reverse).unwrap()[&FieldSemantic::ReasoningTokens],
            merged
        );
    }

    #[test]
    fn numeric_evidence_rejects_an_exact_value_below_a_bound() {
        assert_eq!(
            NumericConstraint::exact(10)
                .merge(NumericConstraint::lower_bound(15))
                .unwrap_err()
                .code,
            "copilot_field_evidence_conflict"
        );
    }

    #[test]
    fn observation_count_does_not_imply_complete_enumeration() {
        let coverage = CopilotCoverage {
            existence: ExistenceCoverage::LowerBound,
            attribution: AttributionCoverage::Exact,
            terminality_known: true,
            delivery: DeliveryCoverage::Closed,
        };
        assert!(!coverage.request_count_known_complete());
        assert!(!coverage.request_totals_eligible_for_exact(true));
    }
}
