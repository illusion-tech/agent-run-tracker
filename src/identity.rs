//! Typed record identities and the claims they make.
//!
//! `ingest_event_id` is the one canonical encoding of a [`RecordKey`]. Every
//! adapter builds identities through this module, and the writer, the rule
//! set, the catalog and the projection decode them through it, so no entry
//! point parses or formats an identity on its own.
//!
//! Encoding: the source, then `:`-separated segments defined by the source's
//! grammar. A segment that carries upstream text escapes `%` and `:`; numbers
//! are canonical decimal. [`RecordKey::decode`] accepts exactly the values
//! that [`RecordKey::encode`] produces.

use std::fmt;

use crate::run_id::validate_run_id;
use crate::schema::{EventEnvelope, EventPayload, MetricMode};

pub const CODEX_CLI: &str = "codex_cli_jsonl";
pub const CODEX_DESKTOP: &str = "codex_desktop_jsonl";
pub const CLAUDE_TRANSCRIPT: &str = "claude_code_transcript";
/// Claude Code log events exported through OpenTelemetry (OTLP).
pub const CLAUDE_OTLP: &str = "claude_code_otlp";
/// Events of a Claude Code cloud session, as the platform keeps them.
pub const CLAUDE_EVENTS: &str = "claude_code_session_events";
pub const ANTIGRAVITY: &str = "antigravity_transcript";
/// MiniMax Code (MCode) 本地会话日志。
pub const MCODE_SESSION: &str = "minimax_code_session_jsonl";
/// ZCode 本地会话库（`<data-dir>/db/db.sqlite`）的用量表。
pub const ZCODE_SESSION: &str = "zcode_session_store";
/// OpenCode 本地会话库（`opencode.db`）的会话、消息与 part。
pub const OPENCODE_SESSION: &str = "opencode_session_store";
/// Canonical accounting source for every GitHub Copilot observation channel.
pub const COPILOT_SESSION: &str = "copilot_session";
pub const ART_CLI: &str = "art_cli";
/// Desktop entry surface. Its native logs never identify this host.
pub const T3_DESKTOP: &str = "t3tools/t3code/desktop";
/// Namespace of anchor evidence. No source carries this name.
pub const ANCHOR_EVIDENCE: &str = "anchor_evidence";
/// Sources that ART no longer writes or reads: Claude Code stream-json and
/// flat OTel records. Records of them that earlier versions wrote stay in
/// their Run files, count as missing usage of their Run and are never read
/// as usage (`docs/sources/claude_code_transcript.md`, retired sources).
pub const RETIRED_SOURCES: [&str; 2] = ["claude_code_stream_json", "claude_code_otel"];

/// The retired source of a record, if it has one: the record belongs to
/// that source, or is anchor evidence for a record of it.
pub fn retired_source(ingest_event_id: &str) -> Option<&'static str> {
    let mut id = ingest_event_id;
    while let Some(rest) = id
        .strip_prefix(ANCHOR_EVIDENCE)
        .and_then(|rest| rest.strip_prefix(':'))
    {
        id = rest;
    }
    let source = id.split_once(':').map_or(id, |(source, _)| source);
    RETIRED_SOURCES
        .iter()
        .copied()
        .find(|retired| *retired == source)
}

/// Why a value is not a record identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdentityError(String);

impl fmt::Display for IdentityError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<IdentityError> for String {
    fn from(err: IdentityError) -> Self {
        err.0
    }
}

fn invalid(what: impl fmt::Display) -> IdentityError {
    IdentityError(format!("记录身份不合规: {what}"))
}

/// A published digest: a fixed prefix and 32 lowercase hex digits.
fn is_digest(prefix: &str, value: &str) -> bool {
    value.strip_prefix(prefix).is_some_and(|hex| {
        hex.len() == 32 && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    })
}

/// The namespace in which a source digests its anchors: its own name,
/// unless its logs describe the upstream sessions of another source. The
/// OTel logs and the platform events of a Claude Code session share the
/// anchor of its transcript, so the data repository can keep one session to
/// one source
/// (`docs/architecture.md` section 6.2).
pub fn anchor_namespace(source: &str) -> &str {
    if matches!(source, CLAUDE_OTLP | CLAUDE_EVENTS) {
        CLAUDE_TRANSCRIPT
    } else {
        source
    }
}

/// Public form of a source anchor: `src_` and 32 lowercase hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicAnchor(String);

impl serde::Serialize for PublicAnchor {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> serde::Deserialize<'de> for PublicAnchor {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(serde::de::Error::custom)
    }
}

impl PublicAnchor {
    /// The anchor of an upstream conversation, thread or session ID, in
    /// the source's anchor namespace.
    pub fn derive(source: &str, native: &str) -> Self {
        Self(crate::schema::public_source_anchor(
            anchor_namespace(source),
            native,
        ))
    }

    /// # Errors
    /// Rejects any value that is not a published anchor digest.
    pub fn parse(value: &str) -> Result<Self, IdentityError> {
        if is_digest("src_", value) {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid(format_args!(
                "源锚点必须是 src_ 加 32 位小写十六进制摘要，实际为 `{value}`"
            )))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for PublicAnchor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Public form of an execution ID: `exe_` and 32 lowercase hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExecutionDigest(String);

impl ExecutionDigest {
    pub fn derive(source: &str, native: &str) -> Self {
        Self(crate::schema::public_execution_id(source, native))
    }

    /// # Errors
    /// Rejects any value that is not a published execution digest.
    pub fn parse(value: &str) -> Result<Self, IdentityError> {
        if is_digest("exe_", value) {
            Ok(Self(value.to_owned()))
        } else {
            Err(invalid(format_args!(
                "执行实例必须是 exe_ 加 32 位小写十六进制摘要，实际为 `{value}`"
            )))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A record of a Claude Code session transcript, by native ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TranscriptRecord {
    /// A request, by its upstream message.
    Message(String),
    /// A request attempt that no message answered, by its `api-request` ID.
    Attempt(String),
    /// A compaction call, by its upstream request ID.
    CompactRequest(String),
    /// An unanswered compaction without a request ID, by the sent record's UUID.
    CompactAttempt(String),
    /// A tool call, by its native `tool_use` ID.
    Tool(String),
    /// What one import into `run` proves about the range of one transcript
    /// file, by the digest of its content (`cov_`).
    Coverage { run: String, digest: String },
}

/// A record of Claude Code OTel log events, by native ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum OtlpRecord {
    /// A completed request, by its `request_id`.
    Request(String),
    /// A completed request that states no `request_id`, by its
    /// `client_request_id`.
    ClientRequest(String),
    /// A request the engine gave up on, by its `client_request_id`.
    Error(String),
    /// A request the engine gave up on that states no `client_request_id`,
    /// by its `request_id`.
    ErrorRequest(String),
    /// A tool call, by its `tool_use_id`.
    Tool(String),
}

/// A Codex Desktop record at a native ordinal position.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DesktopRecord {
    Position(u64),
    /// Stronger evidence about the single tool attempt at this position.
    ToolUpdate {
        ordinal: u64,
        stage: u64,
    },
    /// A verified branch can reuse ordinals. Its request has a scoped
    /// response identity. The log and local position live in its binding.
    Response(PublicAnchor),
    /// Metadata learned at a later position for the response at `ordinal`.
    Revision {
        ordinal: u64,
        revision: u64,
    },
    /// A summary outside the selected range, kept as a coverage marker.
    Coverage {
        ordinal: u64,
        run: String,
    },
    /// Confirms that a coverage marker of `run` is now covered.
    CoverageConfirmed {
        ordinal: u64,
        run: String,
    },
    /// A replacement usage projection of one Run.
    Usage {
        run: String,
        revision: u64,
    },
}

/// Antigravity records at one step: the planner request, a tool paired
/// with the generic step that completed it, or a tool still without one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AntigravityPart {
    Request,
    Tool { index: u64 },
    DanglingTool { index: u64 },
}

/// MCode 会话日志中的一条记录：请求、工具调用或编排子调用。
/// 记录由上游自己的稳定 ID 锚定，见 [`RecordKey::Mcode`]：会话 anchor 与承载记录的
/// message_id 都不参与身份，压缩重建与 fork 继承的历史因此仍是同一条记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum McodePart {
    /// 一次模型回复，由上游 responseId 锚定。
    Request,
    /// 一次工具调用，由上游 toolCallId 锚定；有无公告都是同一个键。
    Tool,
    /// 编排子调用，由子调用自己的 ID 锚定。
    ChildTool,
    /// 没有自己 ID 的编排子调用，由父工具的调用 ID 与它在结果里的序号锚定。
    ChildToolAt { index: u64 },
}

/// ZCode 会话库用量表中的一条记录：一次请求尝试或一次工具调用。
/// 记录只由上游自己的 ID 锚定，见 [`RecordKey::Zcode`]：会话 anchor 与轮次都不参与。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ZcodePart {
    /// 一次逻辑请求的一次尝试，由逻辑请求 ID 与尝试序号锚定。
    Request { attempt_index: u64 },
    /// 一次工具调用，由上游 toolCallId 锚定。
    Tool,
}

/// OpenCode 会话库中的一条记录：一次模型回复或一次工具调用。
/// 记录只由上游自己的 ID 锚定，见 [`RecordKey::Opencode`]：会话 anchor 与承载记录的
/// 消息都不再参与工具的身份，fork 继承的历史因此仍是同一条记录。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum OpencodePart {
    /// 一次模型回复，由消息 ID 锚定。
    Request,
    /// 一次工具调用，由调用 ID 锚定。
    Tool,
}

/// Digest-only public record identities within one Copilot session anchor.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum CopilotRecord {
    /// The one primary meter registration of this session.
    Primary,
    /// The canonical accounting fact of one actual call attempt.
    Call { call: String },
    /// One strong alias mapping to one canonical call.
    Alias { alias: String },
    /// One immutable semantic field observation of one canonical call.
    FieldEvidence { call: String, evidence: String },
    /// One canonical tool execution, keyed by verified toolCallId.
    Tool { tool: String },
    /// The one Run ownership claim of one start-point unit.
    UnitOwnership { unit: String },
}

/// Lifecycle records that ART itself writes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ArtCliEvent {
    RunStarted,
    RunEnded,
    ExecutionEvidence {
        digest: String,
    },
    /// A work item of the Run, by its ID (`crate::work_item`).
    TaskLinked {
        task_id: String,
    },
    CommitLinked {
        original_oid: String,
    },
}

/// Records of the platform events of a Claude Code session.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum SessionEventRecord {
    /// The usage of one model in one turn, by the ID of the `result` event
    /// that ended the turn.
    Turn { result: String, model: String },
    /// A tool call, by its `tool_use` ID.
    Tool(String),
}

/// The identity of one record in the data repository.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum RecordKey {
    CodexCli {
        anchor: PublicAnchor,
        execution: ExecutionDigest,
        ordinal: u64,
    },
    CodexDesktop {
        anchor: PublicAnchor,
        record: DesktopRecord,
    },
    ClaudeTranscript(TranscriptRecord),
    ClaudeOtlp(OtlpRecord),
    ClaudeEvents(SessionEventRecord),
    Antigravity {
        anchor: PublicAnchor,
        step: u64,
        part: AntigravityPart,
    },
    /// A record of a MiniMax Code session log, anchored by the upstream ID
    /// that survives a compaction rewrite: the response ID of a reply, the
    /// call ID of a tool, the call ID of a child call. Neither the session
    /// anchor nor the message ID that carries the record takes part.
    Mcode {
        native_id: String,
        part: McodePart,
    },
    /// A record of a ZCode session store, keyed by its upstream ID alone:
    /// a request by its logical request ID with the index of its attempt, a
    /// tool call by its call ID. Neither the session anchor nor the turn
    /// takes part.
    Zcode {
        native_id: String,
        part: ZcodePart,
    },
    /// A record of an OpenCode session store, keyed by its upstream ID alone:
    /// a request by its message ID, a tool call by its call ID. Neither the
    /// session anchor nor the message that carries a tool takes part, so a
    /// history a fork copied stays the same record.
    Opencode {
        native_id: String,
        part: OpencodePart,
    },
    /// A canonical Copilot accounting or contract record.
    Copilot {
        anchor: PublicAnchor,
        record: CopilotRecord,
    },
    ArtCli {
        run: String,
        event: ArtCliEvent,
    },
    /// Corroborates the anchor of the record it names.
    AnchorEvidence(Box<RecordKey>),
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '%' => out.push_str("%25"),
            ':' => out.push_str("%3A"),
            _ => out.push(ch),
        }
    }
    out
}

fn unescape(segment: &str) -> Result<String, IdentityError> {
    let mut out = String::with_capacity(segment.len());
    let mut rest = segment;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        match rest.get(at..at + 3) {
            Some("%25") => out.push('%'),
            Some("%3A") => out.push(':'),
            _ => return Err(invalid(format_args!("`{segment}` 含非规范转义"))),
        }
        rest = &rest[at + 3..];
    }
    out.push_str(rest);
    if out.is_empty() {
        return Err(invalid("文本段不能为空"));
    }
    Ok(out)
}

fn number(segment: &str) -> Result<u64, IdentityError> {
    let value: u64 = segment
        .parse()
        .map_err(|_| invalid(format_args!("`{segment}` 不是十进制序号")))?;
    if value.to_string() == segment {
        Ok(value)
    } else {
        Err(invalid(format_args!("序号 `{segment}` 不是规范十进制")))
    }
}

fn run_segment(segment: &str) -> Result<String, IdentityError> {
    validate_run_id(segment).map_err(invalid)?;
    Ok(segment.to_owned())
}

impl RecordKey {
    pub fn source(&self) -> &'static str {
        match self {
            Self::CodexCli { .. } => CODEX_CLI,
            Self::CodexDesktop { .. } => CODEX_DESKTOP,
            Self::ClaudeTranscript(_) => CLAUDE_TRANSCRIPT,
            Self::ClaudeOtlp(_) => CLAUDE_OTLP,
            Self::ClaudeEvents(_) => CLAUDE_EVENTS,
            Self::Antigravity { .. } => ANTIGRAVITY,
            Self::Mcode { .. } => MCODE_SESSION,
            Self::Zcode { .. } => ZCODE_SESSION,
            Self::Opencode { .. } => OPENCODE_SESSION,
            Self::Copilot { .. } => COPILOT_SESSION,
            Self::ArtCli { .. } => ART_CLI,
            Self::AnchorEvidence(_) => ANCHOR_EVIDENCE,
        }
    }

    /// The anchor that the identity itself names, if any.
    pub fn anchor(&self) -> Option<&PublicAnchor> {
        match self {
            Self::CodexCli { anchor, .. }
            | Self::CodexDesktop { anchor, .. }
            | Self::Antigravity { anchor, .. }
            | Self::Copilot { anchor, .. } => Some(anchor),
            // MCode 的身份只由上游稳定 ID 决定：会话 anchor 不参与，
            // fork 继承的历史与父会话才是同一条记录。
            // ZCode 同理：记录携带会话摘要，但摘要只是佐证，不参与身份。
            // OpenCode 同理：fork 继承的历史与父会话才是同一条记录。
            Self::ClaudeTranscript(_)
            | Self::ClaudeOtlp(_)
            | Self::ClaudeEvents(_)
            | Self::Mcode { .. }
            | Self::Zcode { .. }
            | Self::Opencode { .. }
            | Self::ArtCli { .. }
            | Self::AnchorEvidence(_) => None,
        }
    }

    /// Whether the record describes one upstream request, or one attempt
    /// of it, rather than usage that a source reports for a whole Run or
    /// Run tree (`docs/architecture.md` section 6.5).
    pub fn names_request(&self) -> bool {
        match self {
            Self::ClaudeTranscript(record) => !matches!(
                record,
                TranscriptRecord::Tool(_) | TranscriptRecord::Coverage { .. }
            ),
            Self::ClaudeOtlp(record) => !matches!(record, OtlpRecord::Tool(_)),
            Self::CodexDesktop { record, .. } => matches!(
                record,
                DesktopRecord::Position(_)
                    | DesktopRecord::Response(_)
                    | DesktopRecord::Revision { .. }
            ),
            Self::CodexCli { .. } => true,
            Self::Antigravity { part, .. } => *part == AntigravityPart::Request,
            Self::Mcode { part, .. } => *part == McodePart::Request,
            Self::Zcode { part, .. } => matches!(part, ZcodePart::Request { .. }),
            Self::Opencode { part, .. } => *part == OpencodePart::Request,
            Self::ClaudeEvents(_) => false,
            Self::Copilot {
                record: CopilotRecord::Call { .. },
                ..
            } => true,
            Self::Copilot { .. } => false,
            Self::ArtCli { .. } | Self::AnchorEvidence(_) => false,
        }
    }

    /// Whether the record states the usage of one model in one turn: a sum
    /// over requests that no record names one by one.
    pub fn names_turn(&self) -> bool {
        matches!(self, Self::ClaudeEvents(SessionEventRecord::Turn { .. }))
    }

    /// The canonical `ingest_event_id`.
    pub fn encode(&self) -> String {
        let segments: Vec<String> = match self {
            Self::CodexCli {
                anchor,
                execution,
                ordinal,
            } => vec![
                anchor.to_string(),
                execution.as_str().to_owned(),
                "rec".into(),
                ordinal.to_string(),
            ],
            Self::CodexDesktop { anchor, record } => {
                let mut out = vec![anchor.to_string()];
                match record {
                    DesktopRecord::Position(ordinal) => {
                        out.extend(["ord".into(), ordinal.to_string()]);
                    }
                    DesktopRecord::ToolUpdate { ordinal, stage } => out.extend([
                        "ord".into(),
                        ordinal.to_string(),
                        "tool".into(),
                        stage.to_string(),
                    ]),
                    DesktopRecord::Response(subject) => {
                        out.extend(["response".into(), subject.to_string()])
                    }
                    DesktopRecord::Revision { ordinal, revision } => out.extend([
                        "ord".into(),
                        ordinal.to_string(),
                        "metadata".into(),
                        revision.to_string(),
                    ]),
                    DesktopRecord::Coverage { ordinal, run } => out.extend([
                        "ord".into(),
                        ordinal.to_string(),
                        "coverage".into(),
                        run.clone(),
                    ]),
                    DesktopRecord::CoverageConfirmed { ordinal, run } => out.extend([
                        "ord".into(),
                        ordinal.to_string(),
                        "coverage-confirmed".into(),
                        run.clone(),
                    ]),
                    DesktopRecord::Usage { run, revision } => {
                        out.extend(["usage".into(), run.clone(), revision.to_string()]);
                    }
                }
                out
            }
            Self::ClaudeTranscript(record) => match record {
                TranscriptRecord::Message(id) => vec!["msg".into(), escape(id)],
                TranscriptRecord::Attempt(id) => vec!["attempt".into(), escape(id)],
                TranscriptRecord::CompactRequest(id) => vec!["compact_req".into(), escape(id)],
                TranscriptRecord::CompactAttempt(id) => vec!["compact_attempt".into(), escape(id)],
                TranscriptRecord::Tool(id) => vec!["tool".into(), escape(id)],
                TranscriptRecord::Coverage { run, digest } => {
                    vec!["coverage".into(), run.clone(), digest.clone()]
                }
            },
            Self::ClaudeOtlp(record) => {
                let (kind, id) = match record {
                    OtlpRecord::Request(id) => ("req", id),
                    OtlpRecord::ClientRequest(id) => ("client_req", id),
                    OtlpRecord::Error(id) => ("error", id),
                    OtlpRecord::ErrorRequest(id) => ("error_req", id),
                    OtlpRecord::Tool(id) => ("tool", id),
                };
                vec![kind.into(), escape(id)]
            }
            Self::ClaudeEvents(record) => match record {
                SessionEventRecord::Turn { result, model } => {
                    vec!["turn".into(), escape(result), escape(model)]
                }
                SessionEventRecord::Tool(id) => vec!["tool".into(), escape(id)],
            },
            Self::Antigravity { anchor, step, part } => {
                let mut out = vec![anchor.to_string(), "step".into(), step.to_string()];
                match part {
                    AntigravityPart::Request => {}
                    AntigravityPart::Tool { index } => {
                        out.extend(["tool".into(), index.to_string()])
                    }
                    AntigravityPart::DanglingTool { index } => {
                        out.extend(["dangling_tool".into(), index.to_string()]);
                    }
                }
                out
            }
            Self::Mcode { native_id, part } => match part {
                McodePart::Request => vec!["resp".into(), escape(native_id)],
                McodePart::Tool => vec!["call".into(), escape(native_id)],
                McodePart::ChildTool => vec!["child".into(), escape(native_id)],
                McodePart::ChildToolAt { index } => vec![
                    "call".into(),
                    escape(native_id),
                    "child".into(),
                    index.to_string(),
                ],
            },
            Self::Zcode { native_id, part } => match part {
                ZcodePart::Request { attempt_index } => {
                    vec!["req".into(), escape(native_id), attempt_index.to_string()]
                }
                ZcodePart::Tool => vec!["tool".into(), escape(native_id)],
            },
            Self::Opencode { native_id, part } => match part {
                OpencodePart::Request => vec!["req".into(), escape(native_id)],
                OpencodePart::Tool => vec!["tool".into(), escape(native_id)],
            },
            Self::Copilot { anchor, record } => {
                let mut out = vec![anchor.to_string()];
                match record {
                    CopilotRecord::Primary => out.push("primary".into()),
                    CopilotRecord::Call { call } => {
                        out.extend(["call".into(), call.clone()]);
                    }
                    CopilotRecord::Alias { alias } => {
                        out.extend(["alias".into(), alias.clone()]);
                    }
                    CopilotRecord::FieldEvidence { call, evidence } => {
                        out.extend([
                            "call".into(),
                            call.clone(),
                            "evidence".into(),
                            evidence.clone(),
                        ]);
                    }
                    CopilotRecord::Tool { tool } => {
                        out.extend(["tool".into(), tool.clone()]);
                    }
                    CopilotRecord::UnitOwnership { unit } => {
                        out.extend(["unit".into(), unit.clone(), "ownership".into()]);
                    }
                }
                out
            }
            Self::ArtCli { run, event } => match event {
                ArtCliEvent::RunStarted => vec![run.clone(), "run_started".into()],
                ArtCliEvent::RunEnded => vec![run.clone(), "run_ended".into()],
                ArtCliEvent::ExecutionEvidence { digest } => {
                    vec![run.clone(), "execution".into(), digest.clone()]
                }
                ArtCliEvent::TaskLinked { task_id } => {
                    vec![run.clone(), "task".into(), escape(task_id)]
                }
                ArtCliEvent::CommitLinked { original_oid } => {
                    vec![run.clone(), "commit".into(), original_oid.clone()]
                }
            },
            Self::AnchorEvidence(record) => vec![record.encode()],
        };
        let mut out = self.source().to_owned();
        for segment in segments {
            out.push(':');
            out.push_str(&segment);
        }
        out
    }

    /// Decode an `ingest_event_id`; the inverse of [`Self::encode`].
    ///
    /// # Errors
    /// Rejects any value outside its source's grammar.
    pub fn decode(value: &str) -> Result<Self, IdentityError> {
        let (source, rest) = value
            .split_once(':')
            .ok_or_else(|| invalid(format_args!("`{value}` 缺少来源前缀")))?;
        if source == ANCHOR_EVIDENCE {
            let record = Self::decode(rest)?;
            if matches!(record, Self::AnchorEvidence(_)) {
                return Err(invalid("锚点佐证不能佐证另一条佐证"));
            }
            return Ok(Self::AnchorEvidence(Box::new(record)));
        }
        let segments: Vec<&str> = rest.split(':').collect();
        let key = match source {
            CODEX_CLI => match segments.as_slice() {
                [anchor, execution, "rec", ordinal] => Self::CodexCli {
                    anchor: PublicAnchor::parse(anchor)?,
                    execution: ExecutionDigest::parse(execution)?,
                    ordinal: number(ordinal)?,
                },
                _ => return Err(grammar(value, "<anchor>:<exe_>:rec:<n>")),
            },
            CODEX_DESKTOP => {
                let (anchor, tail) = segments
                    .split_first()
                    .ok_or_else(|| grammar(value, "<anchor>:…"))?;
                let record = match tail {
                    ["ord", ordinal] => DesktopRecord::Position(number(ordinal)?),
                    ["ord", ordinal, "tool", stage] => DesktopRecord::ToolUpdate {
                        ordinal: number(ordinal)?,
                        stage: number(stage)?,
                    },
                    ["response", subject] => DesktopRecord::Response(PublicAnchor::parse(subject)?),
                    ["ord", ordinal, "metadata", revision] => DesktopRecord::Revision {
                        ordinal: number(ordinal)?,
                        revision: number(revision)?,
                    },
                    ["ord", ordinal, "coverage", run] => DesktopRecord::Coverage {
                        ordinal: number(ordinal)?,
                        run: run_segment(run)?,
                    },
                    ["ord", ordinal, "coverage-confirmed", run] => {
                        DesktopRecord::CoverageConfirmed {
                            ordinal: number(ordinal)?,
                            run: run_segment(run)?,
                        }
                    }
                    ["usage", run, revision] => DesktopRecord::Usage {
                        run: run_segment(run)?,
                        revision: number(revision)?,
                    },
                    _ => {
                        return Err(grammar(
                            value,
                            "<anchor>:ord:<n>[:…] 或 <anchor>:usage:<run>:<n>",
                        ));
                    }
                };
                Self::CodexDesktop {
                    anchor: PublicAnchor::parse(anchor)?,
                    record,
                }
            }
            CLAUDE_TRANSCRIPT => Self::ClaudeTranscript(match segments.as_slice() {
                ["msg", id] => TranscriptRecord::Message(unescape(id)?),
                ["attempt", id] => TranscriptRecord::Attempt(unescape(id)?),
                ["compact_req", id] => TranscriptRecord::CompactRequest(unescape(id)?),
                ["compact_attempt", id] => TranscriptRecord::CompactAttempt(unescape(id)?),
                ["tool", id] => TranscriptRecord::Tool(unescape(id)?),
                ["coverage", run, digest] if is_digest("cov_", digest) => {
                    TranscriptRecord::Coverage {
                        run: run_segment(run)?,
                        digest: (*digest).to_owned(),
                    }
                }
                _ => {
                    return Err(grammar(
                        value,
                        "msg:<id> | attempt:<id> | compact_req:<id> | compact_attempt:<id> | tool:<id> | coverage:<run>:<cov_>",
                    ));
                }
            }),
            CLAUDE_OTLP => Self::ClaudeOtlp(match segments.as_slice() {
                ["req", id] => OtlpRecord::Request(unescape(id)?),
                ["client_req", id] => OtlpRecord::ClientRequest(unescape(id)?),
                ["error", id] => OtlpRecord::Error(unescape(id)?),
                ["error_req", id] => OtlpRecord::ErrorRequest(unescape(id)?),
                ["tool", id] => OtlpRecord::Tool(unescape(id)?),
                _ => {
                    return Err(grammar(
                        value,
                        "req:<id> | client_req:<id> | error:<id> | error_req:<id> | tool:<id>",
                    ));
                }
            }),
            CLAUDE_EVENTS => Self::ClaudeEvents(match segments.as_slice() {
                ["turn", result, model] => SessionEventRecord::Turn {
                    result: unescape(result)?,
                    model: unescape(model)?,
                },
                ["tool", id] => SessionEventRecord::Tool(unescape(id)?),
                _ => return Err(grammar(value, "turn:<result>:<model> | tool:<id>")),
            }),
            ANTIGRAVITY => match segments.as_slice() {
                [anchor, "step", step] => Self::Antigravity {
                    anchor: PublicAnchor::parse(anchor)?,
                    step: number(step)?,
                    part: AntigravityPart::Request,
                },
                [anchor, "step", step, "tool", index] => Self::Antigravity {
                    anchor: PublicAnchor::parse(anchor)?,
                    step: number(step)?,
                    part: AntigravityPart::Tool {
                        index: number(index)?,
                    },
                },
                [anchor, "step", step, "dangling_tool", index] => Self::Antigravity {
                    anchor: PublicAnchor::parse(anchor)?,
                    step: number(step)?,
                    part: AntigravityPart::DanglingTool {
                        index: number(index)?,
                    },
                },
                _ => return Err(grammar(value, "<anchor>:step:<n>[:tool:<i>]")),
            },
            MCODE_SESSION => match segments.as_slice() {
                ["resp", id] => Self::Mcode {
                    native_id: unescape(id)?,
                    part: McodePart::Request,
                },
                ["call", id] => Self::Mcode {
                    native_id: unescape(id)?,
                    part: McodePart::Tool,
                },
                ["child", id] => Self::Mcode {
                    native_id: unescape(id)?,
                    part: McodePart::ChildTool,
                },
                ["call", id, "child", index] => Self::Mcode {
                    native_id: unescape(id)?,
                    part: McodePart::ChildToolAt {
                        index: number(index)?,
                    },
                },
                _ => {
                    return Err(grammar(
                        value,
                        "resp:<id>|call:<id>|child:<id>|call:<id>:child:<i>",
                    ));
                }
            },
            ZCODE_SESSION => match segments.as_slice() {
                ["req", id, attempt] => Self::Zcode {
                    native_id: unescape(id)?,
                    part: ZcodePart::Request {
                        attempt_index: number(attempt)?,
                    },
                },
                ["tool", id] => Self::Zcode {
                    native_id: unescape(id)?,
                    part: ZcodePart::Tool,
                },
                _ => return Err(grammar(value, "req:<id>:<attempt>|tool:<id>")),
            },
            OPENCODE_SESSION => match segments.as_slice() {
                ["req", id] => Self::Opencode {
                    native_id: unescape(id)?,
                    part: OpencodePart::Request,
                },
                ["tool", id] => Self::Opencode {
                    native_id: unescape(id)?,
                    part: OpencodePart::Tool,
                },
                _ => return Err(grammar(value, "req:<id>|tool:<id>")),
            },
            COPILOT_SESSION => {
                let (anchor, tail) = segments
                    .split_first()
                    .ok_or_else(|| grammar(value, "<anchor>:…"))?;
                let record = match tail {
                    ["primary"] => CopilotRecord::Primary,
                    ["call", call] => CopilotRecord::Call {
                        call: copilot_digest(call, "call_")?,
                    },
                    ["alias", alias] => CopilotRecord::Alias {
                        alias: copilot_digest(alias, "alias_")?,
                    },
                    ["call", call, "evidence", evidence] => CopilotRecord::FieldEvidence {
                        call: copilot_digest(call, "call_")?,
                        evidence: copilot_digest(evidence, "evidence_")?,
                    },
                    ["tool", tool] => CopilotRecord::Tool {
                        tool: copilot_digest(tool, "tool_")?,
                    },
                    ["unit", unit, "ownership"] => CopilotRecord::UnitOwnership {
                        unit: copilot_digest(unit, "unit_")?,
                    },
                    _ => {
                        return Err(grammar(
                            value,
                            "<anchor>:primary|call:<digest>|tool:<digest>|alias:<digest>|unit:<digest>:ownership|call:<digest>:evidence:<digest>",
                        ));
                    }
                };
                Self::Copilot {
                    anchor: PublicAnchor::parse(anchor)?,
                    record,
                }
            }
            ART_CLI => match segments.as_slice() {
                [run, "run_started"] => Self::ArtCli {
                    run: run_segment(run)?,
                    event: ArtCliEvent::RunStarted,
                },
                [run, "run_ended"] => Self::ArtCli {
                    run: run_segment(run)?,
                    event: ArtCliEvent::RunEnded,
                },
                [run, "execution", digest] if is_digest("ctx_", digest) => Self::ArtCli {
                    run: run_segment(run)?,
                    event: ArtCliEvent::ExecutionEvidence {
                        digest: (*digest).to_owned(),
                    },
                },
                [run, "task", id] => {
                    let task_id = unescape(id)?;
                    crate::work_item::parse_work_item(&task_id).map_err(invalid)?;
                    Self::ArtCli {
                        run: run_segment(run)?,
                        event: ArtCliEvent::TaskLinked { task_id },
                    }
                }
                [run, "commit", oid]
                    if !oid.is_empty() && oid.bytes().all(|b| b.is_ascii_hexdigit()) =>
                {
                    Self::ArtCli {
                        run: run_segment(run)?,
                        event: ArtCliEvent::CommitLinked {
                            original_oid: (*oid).to_owned(),
                        },
                    }
                }
                _ => {
                    return Err(grammar(
                        value,
                        "<run>:run_started|run_ended|task:<work item>|commit:<oid>",
                    ));
                }
            },
            retired if RETIRED_SOURCES.contains(&retired) => {
                return Err(IdentityError(format!(
                    "来源 `{retired}` 已退役：ART 不再写入它的记录，Claude Code 只从会话转录导入"
                )));
            }
            other => return Err(invalid(format_args!("未知来源 `{other}`"))),
        };
        if key.encode() != value {
            return Err(invalid(format_args!("`{value}` 不是规范编码")));
        }
        Ok(key)
    }

    /// The record whose entity this record describes: a revision describes
    /// the record it revises.
    pub fn described(&self) -> Self {
        match self {
            Self::CodexDesktop {
                anchor,
                record:
                    DesktopRecord::Revision { ordinal, .. } | DesktopRecord::ToolUpdate { ordinal, .. },
            } => Self::CodexDesktop {
                anchor: anchor.clone(),
                record: DesktopRecord::Position(*ordinal),
            },
            other => other.clone(),
        }
    }

    /// The request or tool entity ID of this record in `run_id`.
    pub fn entity(&self, run_id: &str) -> String {
        format!("{run_id}:{}", self.described().encode())
    }
}

fn grammar(value: &str, expected: &str) -> IdentityError {
    invalid(format_args!("`{value}` 不符合格式 {expected}"))
}

fn copilot_digest(value: &str, prefix: &str) -> Result<String, IdentityError> {
    if is_digest(prefix, value) {
        Ok(value.to_owned())
    } else {
        Err(invalid(format_args!(
            "Copilot digest 必须是 {prefix} 加 32 位小写十六进制摘要"
        )))
    }
}

pub(crate) fn valid_copilot_digest(value: &str, prefix: &str) -> bool {
    is_digest(prefix, value)
}

/// A claim a record makes in the whole data repository. A claim belongs to
/// at most one Run file.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Claim {
    Record(String),
    Message {
        source: String,
        message: String,
    },
    /// A turn whose usage records are one per model.
    Turn {
        source: String,
        result: String,
    },
}

impl Claim {
    /// Stable text form, used as the catalog key.
    pub fn key(&self) -> String {
        match self {
            Self::Record(id) => format!("id:{id}"),
            Self::Message { source, message } => format!("msg:{source}:{}", escape(message)),
            Self::Turn { source, result } => format!("turn:{source}:{}", escape(result)),
        }
    }

    /// The record, message or turn named in diagnostics.
    pub fn describe(&self) -> &str {
        match self {
            Self::Record(id) => id,
            Self::Message { message, .. } => message,
            Self::Turn { result, .. } => result,
        }
    }
}

pub(crate) fn rollout_position(log: &PublicAnchor, ordinal: u64) -> String {
    format!("codex-rollout:{log}:{ordinal}")
}

/// A revision reserves the original response ordinal even without a base
/// row. On a verified branch the binding carries the actual log position.
pub(crate) fn desktop_request_position(event: &EventEnvelope) -> Option<String> {
    if let Some(h) = crate::execution::member(event).and_then(|m| m.history.as_ref()) {
        return Some(rollout_position(&h.log, h.ordinal));
    }
    if !matches!(&event.payload, EventPayload::RequestCompleted { provenance, .. }
        if provenance.source == CODEX_DESKTOP)
    {
        return None;
    }
    let key = RecordKey::decode(&event.ingest_event_id).ok()?;
    match key {
        RecordKey::CodexDesktop {
            record: DesktopRecord::Position(_) | DesktopRecord::Revision { .. },
            ..
        } => Some(key.described().encode()),
        _ => None,
    }
}

pub(crate) fn desktop_tool_claim(call: &str) -> Claim {
    Claim::Message {
        source: "art-desktop-tool".into(),
        message: call.to_owned(),
    }
}

/// The direct reader has the upstream request ID. The hosted reader has
/// already replaced it with the same public digest.
pub(crate) fn claude_compaction_claim(record: &str) -> Option<PublicAnchor> {
    let RecordKey::ClaudeTranscript(TranscriptRecord::CompactRequest(id)) =
        RecordKey::decode(record).ok()?
    else {
        return None;
    };
    Some(PublicAnchor::parse(&id).unwrap_or_else(|_| crate::execution::claude_compaction(&id)))
}

/// The claims of one record: its identity, for a per-request delta that names
/// its upstream message, that message, and for the usage of a turn, that turn.
/// Cumulative readings make no message claim, because one message may report
/// several readings.
pub fn claims(event: &EventEnvelope) -> Vec<Claim> {
    let mut out = vec![Claim::Record(event.ingest_event_id.clone())];
    // A retired record is no usage: it claims its own line only.
    if retired_source(&event.ingest_event_id).is_some() {
        return out;
    }
    // A response may describe a native position other than its record ID.
    if let Some(position) = desktop_request_position(event)
        && position != event.ingest_event_id
    {
        out.push(Claim::Record(position));
    }
    if let Some(f) = crate::codex_meter::fact(event) {
        out.extend(f.claims());
    }
    if let Some(f) = crate::outcomes::fact(event) {
        out.extend(f.claims());
    }
    if let Some(call) = crate::adapters::codex::tools::call_key(event) {
        out.push(desktop_tool_claim(call));
    }
    if let Some(origin) = crate::observations::planner::origin(event) {
        for id in origin.tools.iter().chain(&origin.interval) {
            out.push(Claim::Message {
                source: "art-planner-origin".into(),
                message: id.to_string(),
            });
        }
    }
    // A planner response cannot move between Run files. Multiple facts
    // about one response (or send) can coexist inside the same file.
    if let Some((response, send)) = crate::observations::planner::binding(event) {
        out.push(Claim::Message {
            source: "art-gemini-response".into(),
            message: response.to_string(),
        });
        if let Some(send) = send {
            out.push(Claim::Message {
                source: "art-acp-send".into(),
                message: send.to_string(),
            });
        }
    }
    if let Some(response) = crate::execution::member(event).and_then(|m| m.response.as_ref()) {
        out.push(Claim::Message {
            source: CODEX_DESKTOP.to_owned(),
            message: response.to_string(),
        });
    }
    if let EventPayload::RequestCompleted { provenance, .. } = &event.payload
        && provenance.metric_mode == MetricMode::Delta
        && let Some(message) = upstream_message(event)
    {
        // T3 stores digest-only Claude message keys. Reserve the same key on a
        // direct transcript import too, in either arrival order.
        if provenance.source == CLAUDE_TRANSCRIPT && PublicAnchor::parse(&message).is_err() {
            out.push(Claim::Message {
                source: CLAUDE_TRANSCRIPT.into(),
                message: crate::execution::claude_message(&message).to_string(),
            });
        }
        out.push(Claim::Message {
            source: provenance.source.clone(),
            message,
        });
    }
    // A compaction names no message. Both readers reserve its request digest.
    if let Some(digest) = claude_compaction_claim(&event.ingest_event_id) {
        out.push(Claim::Message {
            source: CLAUDE_TRANSCRIPT.into(),
            message: digest.to_string(),
        });
    }
    if let Ok(RecordKey::ClaudeEvents(SessionEventRecord::Turn { result, .. })) =
        RecordKey::decode(&event.ingest_event_id)
    {
        out.push(Claim::Turn {
            source: CLAUDE_EVENTS.to_owned(),
            result,
        });
    }
    out
}

/// The upstream message a delta record names.
pub fn upstream_message(event: &EventEnvelope) -> Option<String> {
    let EventPayload::RequestCompleted {
        native_message_id, ..
    } = &event.payload
    else {
        return None;
    };
    native_message_id.clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn anchor() -> PublicAnchor {
        PublicAnchor::derive("s", "a")
    }

    fn samples() -> Vec<RecordKey> {
        let run = crate::run_id::generate_run_id().unwrap();
        let cli = RecordKey::CodexCli {
            anchor: anchor(),
            execution: ExecutionDigest::derive("s", "e"),
            ordinal: 7,
        };
        vec![
            cli.clone(),
            RecordKey::CodexDesktop {
                anchor: anchor(),
                record: DesktopRecord::ToolUpdate {
                    ordinal: 3,
                    stage: 2,
                },
            },
            RecordKey::CodexDesktop {
                anchor: anchor(),
                record: DesktopRecord::Revision {
                    ordinal: 3,
                    revision: 9,
                },
            },
            RecordKey::CodexDesktop {
                anchor: anchor(),
                record: DesktopRecord::Usage {
                    run: run.clone(),
                    revision: 2,
                },
            },
            RecordKey::ClaudeTranscript(TranscriptRecord::Message("msg:1%".into())),
            RecordKey::ClaudeTranscript(TranscriptRecord::Attempt("req_1".into())),
            RecordKey::ClaudeTranscript(TranscriptRecord::CompactRequest("req:1%".into())),
            RecordKey::ClaudeTranscript(TranscriptRecord::CompactAttempt("req:1%".into())),
            RecordKey::ClaudeTranscript(TranscriptRecord::Tool("toolu_1".into())),
            RecordKey::ClaudeTranscript(TranscriptRecord::Coverage {
                run: run.clone(),
                digest: format!("cov_{}", "a".repeat(32)),
            }),
            RecordKey::ClaudeOtlp(OtlpRecord::Request("req_1:%".into())),
            RecordKey::ClaudeOtlp(OtlpRecord::ClientRequest("c-1".into())),
            RecordKey::ClaudeOtlp(OtlpRecord::Error("c-2".into())),
            RecordKey::ClaudeOtlp(OtlpRecord::ErrorRequest("req_2".into())),
            RecordKey::ClaudeOtlp(OtlpRecord::Tool("toolu_2".into())),
            RecordKey::ClaudeEvents(SessionEventRecord::Turn {
                result: "result:1%".into(),
                model: "model:1%".into(),
            }),
            RecordKey::ClaudeEvents(SessionEventRecord::Tool("toolu_3".into())),
            RecordKey::Antigravity {
                anchor: anchor(),
                step: 4,
                part: AntigravityPart::Tool { index: 0 },
            },
            RecordKey::Mcode {
                native_id: "resp_fixture_0001".into(),
                part: McodePart::Request,
            },
            RecordKey::Mcode {
                native_id: "call_fixture_0001".into(),
                part: McodePart::Tool,
            },
            RecordKey::Mcode {
                native_id: "child_fixture_0001".into(),
                part: McodePart::ChildTool,
            },
            RecordKey::Mcode {
                native_id: "call_fixture_0001".into(),
                part: McodePart::ChildToolAt { index: 2 },
            },
            RecordKey::Zcode {
                native_id: "req_fixture_0001".into(),
                part: ZcodePart::Request { attempt_index: 1 },
            },
            RecordKey::Zcode {
                native_id: "req_fixture_0002:%".into(),
                part: ZcodePart::Request { attempt_index: 0 },
            },
            RecordKey::Zcode {
                native_id: "call_fixture_0001".into(),
                part: ZcodePart::Tool,
            },
            RecordKey::Opencode {
                native_id: "msg_fixture_0001".into(),
                part: OpencodePart::Request,
            },
            RecordKey::Opencode {
                native_id: "call_fixture_0001:%".into(),
                part: OpencodePart::Tool,
            },
            RecordKey::Copilot {
                anchor: anchor(),
                record: CopilotRecord::Primary,
            },
            RecordKey::Copilot {
                anchor: anchor(),
                record: CopilotRecord::Call {
                    call: "call_11111111111111111111111111111111".into(),
                },
            },
            RecordKey::Copilot {
                anchor: anchor(),
                record: CopilotRecord::Alias {
                    alias: "alias_22222222222222222222222222222222".into(),
                },
            },
            RecordKey::Copilot {
                anchor: anchor(),
                record: CopilotRecord::FieldEvidence {
                    call: "call_11111111111111111111111111111111".into(),
                    evidence: "evidence_33333333333333333333333333333333".into(),
                },
            },
            RecordKey::Copilot {
                anchor: anchor(),
                record: CopilotRecord::UnitOwnership {
                    unit: "unit_44444444444444444444444444444444".into(),
                },
            },
            RecordKey::Copilot {
                anchor: anchor(),
                record: CopilotRecord::Tool {
                    tool: "tool_55555555555555555555555555555555".into(),
                },
            },
            RecordKey::ArtCli {
                run: run.clone(),
                event: ArtCliEvent::TaskLinked {
                    task_id: "gh:illusion-tech/laneflow#1742".into(),
                },
            },
            RecordKey::ArtCli {
                run,
                event: ArtCliEvent::CommitLinked {
                    original_oid: "abc123".into(),
                },
            },
            RecordKey::AnchorEvidence(Box::new(cli)),
        ]
    }

    #[test]
    fn decoding_inverts_encoding() {
        for key in samples() {
            let text = key.encode();
            assert_eq!(RecordKey::decode(&text), Ok(key), "{text}");
        }
    }

    #[test]
    fn evidence_never_shares_a_key_with_a_native_record() {
        let record = RecordKey::ClaudeTranscript(TranscriptRecord::Message("E".into()));
        let native = RecordKey::ClaudeTranscript(TranscriptRecord::Message("E:anchor".into()));
        assert_ne!(
            RecordKey::AnchorEvidence(Box::new(record)).encode(),
            native.encode()
        );
    }

    #[test]
    fn non_canonical_values_are_rejected() {
        let a = anchor();
        let exe = ExecutionDigest::derive("s", "e");
        for bad in [
            format!("{CODEX_CLI}:{a}:{}:rec:01", exe.as_str()),
            format!("{CODEX_CLI}:{a}:unhashed-execution:rec:1"),
            format!("{a}:{}:rec:1", exe.as_str()),
            format!("{CLAUDE_TRANSCRIPT}:msg:E:anchor"),
            format!("{CLAUDE_TRANSCRIPT}:msg:E%3a"),
            format!("{CLAUDE_TRANSCRIPT}:id:E"),
            format!("{ANCHOR_EVIDENCE}:{ANCHOR_EVIDENCE}:{CLAUDE_TRANSCRIPT}:msg:E"),
            format!("{ART_CLI}:not-a-run:run_started"),
            format!("{MCODE_SESSION}:{a}:ord:01"),
            format!("{MCODE_SESSION}:{a}:ord:1:tool"),
            format!("{MCODE_SESSION}:{a}:tool:1"),
            format!("{MCODE_SESSION}:{a}:msg:"),
            format!("{MCODE_SESSION}:{a}:msg:E%3a"),
            format!("{MCODE_SESSION}:{a}:msg:E:child"),
            format!("{MCODE_SESSION}:{a}:msg:E:tool:01"),
            format!("{MCODE_SESSION}:resp:"),
            format!("{MCODE_SESSION}:call:"),
            format!("{MCODE_SESSION}:msg:E"),
            format!("{MCODE_SESSION}:resp:E:tool:1"),
            format!("{MCODE_SESSION}:call:E:child:01"),
            format!("{ZCODE_SESSION}:req:E:01"),
            format!("{ZCODE_SESSION}:req:E:child"),
            format!("{ZCODE_SESSION}:req:E"),
            format!("{ZCODE_SESSION}:req:"),
            format!("{ZCODE_SESSION}:tool:"),
            format!("{ZCODE_SESSION}:tool:E:1"),
            format!("{ZCODE_SESSION}:call:E"),
            format!("{ZCODE_SESSION}:req:E%3a:0"),
            format!("{OPENCODE_SESSION}:req:"),
            format!("{OPENCODE_SESSION}:tool:"),
            format!("{OPENCODE_SESSION}:req:E:0"),
            format!("{OPENCODE_SESSION}:req:E:tool:1"),
            format!("{OPENCODE_SESSION}:tool:E:1"),
            format!("{OPENCODE_SESSION}:call:E"),
            format!("{OPENCODE_SESSION}:msg:E"),
            format!("{OPENCODE_SESSION}:req:E%3a"),
            OPENCODE_SESSION.to_owned(),
        ] {
            assert!(RecordKey::decode(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_retired_source_names_its_records_and_their_evidence() {
        for retired in RETIRED_SOURCES {
            let err = RecordKey::decode(&format!("{retired}:msg:M")).unwrap_err();
            assert!(err.to_string().contains("已退役"), "{err}");
            for id in [
                format!("{retired}:id:e1"),
                format!("{ANCHOR_EVIDENCE}:{retired}:id:e1"),
                retired.to_owned(),
            ] {
                assert_eq!(retired_source(&id), Some(retired), "{id}");
            }
        }
        for id in [
            format!("{CLAUDE_TRANSCRIPT}:msg:M"),
            format!("{ANCHOR_EVIDENCE}:{CLAUDE_TRANSCRIPT}:msg:M"),
            "claude_code_otelx:id:e1".to_owned(),
        ] {
            assert_eq!(retired_source(&id), None, "{id}");
        }
    }

    #[test]
    fn sources_of_one_claude_code_session_share_an_anchor_namespace() {
        for source in [CLAUDE_OTLP, CLAUDE_EVENTS] {
            assert_eq!(
                PublicAnchor::derive(source, "session"),
                PublicAnchor::derive(CLAUDE_TRANSCRIPT, "session")
            );
        }
        assert_ne!(
            PublicAnchor::derive(CODEX_CLI, "session"),
            PublicAnchor::derive(CODEX_DESKTOP, "session")
        );
    }

    #[test]
    fn a_revision_describes_the_record_it_revises() {
        let revision = RecordKey::CodexDesktop {
            anchor: anchor(),
            record: DesktopRecord::Revision {
                ordinal: 3,
                revision: 9,
            },
        };
        let base = RecordKey::CodexDesktop {
            anchor: anchor(),
            record: DesktopRecord::Position(3),
        };
        assert_eq!(revision.entity("r"), base.entity("r"));
    }
}
