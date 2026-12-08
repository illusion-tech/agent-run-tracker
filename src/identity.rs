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
use crate::schema::{CounterStreamKey, EventEnvelope, EventPayload, MetricMode};

pub const CODEX_CLI: &str = "codex_cli_jsonl";
pub const CODEX_DESKTOP: &str = "codex_desktop_jsonl";
pub const CLAUDE_STREAM: &str = "claude_code_stream_json";
pub const CLAUDE_OTEL: &str = "claude_code_otel";
pub const CLAUDE_TRANSCRIPT: &str = "claude_code_transcript";
pub const ANTIGRAVITY: &str = "antigravity_transcript";
pub const ART_CLI: &str = "art_cli";
/// Namespace of anchor evidence. No source carries this name.
pub const ANCHOR_EVIDENCE: &str = "anchor_evidence";

/// How the `run_tree` usage records of a source relate to its `run_self`
/// usage records. Reports build the tree usage of a Run from it
/// (`coverage.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreeRecords {
    /// They report disjoint usage, so they add up.
    Disjoint,
    /// They summarize usage that `run_self` records of the same anchor also
    /// report, so they replace those records in the tree usage.
    Summary,
    /// They summarize the `run_self` records of the same observation unit
    /// only: the per-model usage of a stream-json `result` includes the
    /// usage of its turn's top-level loop, and no other record, such as the
    /// finalized snapshots of a turn that reported no result.
    Unit,
}

impl TreeRecords {
    pub fn of(source: &str) -> Self {
        match source {
            CLAUDE_OTEL => Self::Summary,
            CLAUDE_STREAM => Self::Unit,
            _ => Self::Disjoint,
        }
    }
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

/// Public form of a source anchor: `src_` and 32 lowercase hex digits.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PublicAnchor(String);

impl PublicAnchor {
    /// The anchor of an upstream conversation, thread or session ID.
    pub fn derive(source: &str, native: &str) -> Self {
        Self(crate::schema::public_source_anchor(source, native))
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

/// A record located by a native ID, or by its anchor and logical ordinal.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Locator {
    Native(String),
    Ordinal { anchor: PublicAnchor, ordinal: u64 },
}

impl Locator {
    fn segments(&self) -> Vec<String> {
        match self {
            Self::Native(id) => vec!["id".into(), escape(id)],
            Self::Ordinal { anchor, ordinal } => {
                vec![anchor.to_string(), "rec".into(), ordinal.to_string()]
            }
        }
    }
}

/// A field that a record of a Claude Code stream summary may disclose.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SummaryField {
    Uncached,
    CacheRead,
    CacheWrite,
    Output,
    Reasoning,
    Cost,
    /// When the summary was written: the end of the unit.
    Timestamp,
    /// How long the unit took, as upstream reports it.
    Duration,
    ApiDuration,
}

impl SummaryField {
    /// Every field, in the canonical order of the identity encoding.
    pub const ALL: [Self; 9] = [
        Self::Uncached,
        Self::CacheRead,
        Self::CacheWrite,
        Self::Output,
        Self::Reasoning,
        Self::Cost,
        Self::Timestamp,
        Self::Duration,
        Self::ApiDuration,
    ];
    /// The token fields.
    pub const TOKENS: [Self; 5] = [
        Self::Uncached,
        Self::CacheRead,
        Self::CacheWrite,
        Self::Output,
        Self::Reasoning,
    ];

    const fn letter(self) -> char {
        match self {
            Self::Uncached => 'u',
            Self::CacheRead => 'r',
            Self::CacheWrite => 'w',
            Self::Output => 'o',
            Self::Reasoning => 't',
            Self::Cost => 'c',
            Self::Timestamp => 's',
            Self::Duration => 'd',
            Self::ApiDuration => 'a',
        }
    }

    const fn bit(self) -> u16 {
        1 << self as u16
    }
}

/// The set of fields a record discloses. It is part of the identity, so two
/// copies of a summary that disclose different fields of one fact are two
/// records, merged field by field, while a replay of the same disclosure is
/// the same record.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Disclosed(u16);

impl Disclosed {
    pub fn of(fields: impl IntoIterator<Item = SummaryField>) -> Self {
        Self(fields.into_iter().fold(0, |acc, f| acc | f.bit()))
    }

    pub const fn contains(self, field: SummaryField) -> bool {
        self.0 & field.bit() != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn fields(self) -> impl Iterator<Item = SummaryField> {
        SummaryField::ALL
            .into_iter()
            .filter(move |&f| self.contains(f))
    }

    fn encode(self) -> String {
        self.fields().map(SummaryField::letter).collect()
    }

    fn parse(segment: &str) -> Result<Self, IdentityError> {
        let fields: Vec<SummaryField> = segment
            .chars()
            .map(|c| {
                SummaryField::ALL
                    .into_iter()
                    .find(|f| f.letter() == c)
                    .ok_or_else(|| invalid(format_args!("`{segment}` 含未知字段")))
            })
            .collect::<Result<_, _>>()?;
        let set = Self::of(fields);
        if set.is_empty() || set.encode() != segment {
            return Err(invalid(format_args!("字段集 `{segment}` 不是规范编码")));
        }
        Ok(set)
    }
}

/// What a record of a Claude Code stream summary (`result`) describes.
/// Each part is one fact of the summary, disclosed by any number of copies.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SummaryPart {
    /// The token usage of the turn's top-level agent loop, as a delta.
    Turn,
    /// The last streamed usage of one assistant message of the turn, by
    /// its native message ID: a message of a subagent, which the turn does
    /// not count, as `run_tree`; a top-level message, which the turn counts,
    /// as `run_self`.
    Message(String),
    /// The token usage and estimated cost of one model since the previous
    /// summary of the process, subagents included, as a delta.
    Model(String),
    /// The running totals of one model over the call, subagents included,
    /// as a cumulative reading.
    ModelTotal(String),
    /// The estimated cost of the whole call, as a cumulative reading.
    CostTotal,
    /// When the unit was written, how long it took and its API duration.
    Time,
}

impl SummaryPart {
    /// Whether a record of this part may disclose `field`.
    pub fn allows(&self, field: SummaryField) -> bool {
        use SummaryField as F;
        match self {
            Self::Turn | Self::Message(_) => SummaryField::TOKENS.contains(&field),
            Self::Model(_) => SummaryField::TOKENS.contains(&field) || field == F::Cost,
            Self::ModelTotal(_) => {
                SummaryField::TOKENS.contains(&field) || matches!(field, F::Cost | F::Timestamp)
            }
            Self::CostTotal => matches!(field, F::Cost | F::Timestamp),
            Self::Time => matches!(field, F::Timestamp | F::Duration | F::ApiDuration),
        }
    }

    /// Whether records of this part are cumulative readings of a counter.
    pub fn is_cumulative(&self) -> bool {
        matches!(self, Self::ModelTotal(_) | Self::CostTotal)
    }

    /// The canonical counter stream that a record of this part reads in the
    /// session `anchor`: the running totals of one model, or the total cost
    /// of the call. The adapter writes it and the rule set checks it with
    /// this one function. `None` for a part that is no cumulative reading.
    pub fn counter_stream(&self, anchor: &str) -> Option<CounterStreamKey> {
        let mut dims = std::collections::BTreeMap::new();
        let metric = match self {
            Self::ModelTotal(model) => {
                dims.insert("model".to_owned(), model.clone());
                "claude_code.result.model_usage"
            }
            Self::CostTotal => "claude_code.result.total_cost",
            _ => return None,
        };
        Some(CounterStreamKey {
            source: CLAUDE_STREAM.to_owned(),
            source_anchor: anchor.to_owned(),
            scope: "run_tree".to_owned(),
            owner_id: anchor.to_owned(),
            metric_name: metric.to_owned(),
            dimensions_canonical: dims,
            counter_start_time: "0".to_owned(),
        })
    }

    fn segments(&self) -> Vec<String> {
        match self {
            Self::Turn => vec!["turn".into()],
            Self::Message(id) => vec!["message".into(), escape(id)],
            Self::Model(model) => vec!["model".into(), escape(model)],
            Self::ModelTotal(model) => vec!["model_total".into(), escape(model)],
            Self::CostTotal => vec!["cost_total".into()],
            Self::Time => vec!["time".into()],
        }
    }
}

/// A Claude Code record. OTel records never carry a model or a tool.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ClaudeRecord {
    /// An upstream event.
    Event { locator: Locator },
    /// A disclosure of one part of a stream summary (`result`): the part it
    /// describes and the fields it states.
    Summary {
        locator: Locator,
        part: SummaryPart,
        fields: Disclosed,
    },
    /// A per-request delta known only by its upstream message.
    Message(String),
    /// A tool call, by its native `tool_use` ID.
    Tool(String),
}

/// A record of a Claude Code session transcript, by native ID.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TranscriptRecord {
    /// A request, by its upstream message.
    Message(String),
    /// A request attempt that no message answered, by its `api-request` ID.
    Attempt(String),
    /// A tool call, by its native `tool_use` ID.
    Tool(String),
}

/// A Codex Desktop record at a native ordinal position.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DesktopRecord {
    Position(u64),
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

/// Lifecycle records that ART itself writes.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ArtCliEvent {
    RunStarted,
    RunEnded,
    CommitLinked { original_oid: String },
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
    ClaudeStream(ClaudeRecord),
    ClaudeOtel(ClaudeRecord),
    ClaudeTranscript(TranscriptRecord),
    Antigravity {
        anchor: PublicAnchor,
        step: u64,
        part: AntigravityPart,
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
            Self::ClaudeStream(_) => CLAUDE_STREAM,
            Self::ClaudeOtel(_) => CLAUDE_OTEL,
            Self::ClaudeTranscript(_) => CLAUDE_TRANSCRIPT,
            Self::Antigravity { .. } => ANTIGRAVITY,
            Self::ArtCli { .. } => ART_CLI,
            Self::AnchorEvidence(_) => ANCHOR_EVIDENCE,
        }
    }

    /// The anchor that the identity itself names, if any.
    pub fn anchor(&self) -> Option<&PublicAnchor> {
        match self {
            Self::CodexCli { anchor, .. }
            | Self::CodexDesktop { anchor, .. }
            | Self::Antigravity { anchor, .. } => Some(anchor),
            Self::ClaudeStream(record) | Self::ClaudeOtel(record) => match record {
                ClaudeRecord::Event {
                    locator: Locator::Ordinal { anchor, .. },
                }
                | ClaudeRecord::Summary {
                    locator: Locator::Ordinal { anchor, .. },
                    ..
                } => Some(anchor),
                _ => None,
            },
            Self::ClaudeTranscript(_) | Self::ArtCli { .. } | Self::AnchorEvidence(_) => None,
        }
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
            Self::ClaudeStream(record) | Self::ClaudeOtel(record) => match record {
                ClaudeRecord::Event { locator } => locator.segments(),
                ClaudeRecord::Summary {
                    locator,
                    part,
                    fields,
                } => {
                    let mut out = locator.segments();
                    out.extend(part.segments());
                    out.push(fields.encode());
                    out
                }
                ClaudeRecord::Message(id) => vec!["msg".into(), escape(id)],
                ClaudeRecord::Tool(id) => vec!["tool".into(), escape(id)],
            },
            Self::ClaudeTranscript(record) => match record {
                TranscriptRecord::Message(id) => vec!["msg".into(), escape(id)],
                TranscriptRecord::Attempt(id) => vec!["attempt".into(), escape(id)],
                TranscriptRecord::Tool(id) => vec!["tool".into(), escape(id)],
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
            Self::ArtCli { run, event } => match event {
                ArtCliEvent::RunStarted => vec![run.clone(), "run_started".into()],
                ArtCliEvent::RunEnded => vec![run.clone(), "run_ended".into()],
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
            CLAUDE_STREAM => Self::ClaudeStream(decode_claude(value, &segments, true)?),
            CLAUDE_OTEL => Self::ClaudeOtel(decode_claude(value, &segments, false)?),
            CLAUDE_TRANSCRIPT => Self::ClaudeTranscript(match segments.as_slice() {
                ["msg", id] => TranscriptRecord::Message(unescape(id)?),
                ["attempt", id] => TranscriptRecord::Attempt(unescape(id)?),
                ["tool", id] => TranscriptRecord::Tool(unescape(id)?),
                _ => return Err(grammar(value, "msg:<id> | attempt:<id> | tool:<id>")),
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
            ART_CLI => match segments.as_slice() {
                [run, "run_started"] => Self::ArtCli {
                    run: run_segment(run)?,
                    event: ArtCliEvent::RunStarted,
                },
                [run, "run_ended"] => Self::ArtCli {
                    run: run_segment(run)?,
                    event: ArtCliEvent::RunEnded,
                },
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
                _ => return Err(grammar(value, "<run>:run_started|run_ended|commit:<oid>")),
            },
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
                record: DesktopRecord::Revision { ordinal, .. },
            } => Self::CodexDesktop {
                anchor: anchor.clone(),
                record: DesktopRecord::Position(*ordinal),
            },
            other => other.clone(),
        }
    }

    /// The observation unit this record discloses together with others, if
    /// any: every record of one Claude Code stream summary, named by the
    /// summary's locator.
    pub fn unit(&self) -> Option<Self> {
        match self {
            Self::ClaudeStream(ClaudeRecord::Summary { locator, .. }) => {
                Some(Self::ClaudeStream(ClaudeRecord::Event {
                    locator: locator.clone(),
                }))
            }
            _ => None,
        }
    }

    /// Whether this is a stream summary unit located by its ordinal in an
    /// anchored log, because upstream gave the summary no UUID. Another copy
    /// may name the same summary by its UUID.
    pub fn is_ordinal_unit(&self) -> bool {
        matches!(
            self,
            Self::ClaudeStream(ClaudeRecord::Event {
                locator: Locator::Ordinal { .. }
            })
        )
    }

    /// The summary part and disclosed fields of a stream summary record.
    pub fn summary(&self) -> Option<(&SummaryPart, Disclosed)> {
        match self {
            Self::ClaudeStream(ClaudeRecord::Summary { part, fields, .. }) => Some((part, *fields)),
            _ => None,
        }
    }

    /// The fact a stream summary record discloses: its identity without the
    /// disclosed fields. Every disclosure of one fact is merged field by
    /// field.
    pub fn fact(&self) -> Option<String> {
        match self {
            Self::ClaudeStream(ClaudeRecord::Summary { locator, part, .. }) => {
                let mut segments = locator.segments();
                segments.extend(part.segments());
                Some(segments.join(":"))
            }
            _ => None,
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

fn decode_claude(
    value: &str,
    segments: &[&str],
    stream: bool,
) -> Result<ClaudeRecord, IdentityError> {
    let summary = |locator: Locator, rest: &[&str]| -> Result<ClaudeRecord, IdentityError> {
        let (part, fields) = match rest {
            [] => return Ok(ClaudeRecord::Event { locator }),
            ["turn", fields] if stream => (SummaryPart::Turn, fields),
            ["message", id, fields] if stream => (SummaryPart::Message(unescape(id)?), fields),
            ["model", model, fields] if stream => (SummaryPart::Model(unescape(model)?), fields),
            ["model_total", model, fields] if stream => {
                (SummaryPart::ModelTotal(unescape(model)?), fields)
            }
            ["cost_total", fields] if stream => (SummaryPart::CostTotal, fields),
            ["time", fields] if stream => (SummaryPart::Time, fields),
            _ => return Err(grammar(value, "Claude 记录")),
        };
        let fields = Disclosed::parse(fields)?;
        if let Some(field) = fields.fields().find(|&f| !part.allows(f)) {
            return Err(invalid(format_args!("`{value}` 的部分不能披露 {field:?}")));
        }
        Ok(ClaudeRecord::Summary {
            locator,
            part,
            fields,
        })
    };
    Ok(match segments {
        ["id", id, rest @ ..] => summary(Locator::Native(unescape(id)?), rest)?,
        ["msg", id] => ClaudeRecord::Message(unescape(id)?),
        ["tool", id] if stream => ClaudeRecord::Tool(unescape(id)?),
        [anchor, "rec", ordinal, rest @ ..] => summary(
            Locator::Ordinal {
                anchor: PublicAnchor::parse(anchor)?,
                ordinal: number(ordinal)?,
            },
            rest,
        )?,
        _ => {
            return Err(grammar(
                value,
                "id:<id> | msg:<id> | tool:<id> | <anchor>:rec:<n>",
            ));
        }
    })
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
    /// An observation unit, named by the identity of its total record.
    Unit(String),
}

impl Claim {
    /// Stable text form, used as the catalog key.
    pub fn key(&self) -> String {
        match self {
            Self::Record(id) => format!("id:{id}"),
            Self::Message { source, message } => format!("msg:{source}:{}", escape(message)),
            Self::Unit(id) => format!("unit:{id}"),
        }
    }

    /// The record or message named in diagnostics.
    pub fn describe(&self) -> &str {
        match self {
            Self::Record(id) | Self::Unit(id) => id,
            Self::Message { message, .. } => message,
        }
    }
}

/// The observation unit claim of a record identity, if it has a unit.
fn unit_claim(id: &str) -> Option<Claim> {
    RecordKey::decode(id)
        .ok()
        .and_then(|key| key.unit())
        .map(|unit| Claim::Unit(unit.encode()))
}

/// The claims of one record: its identity, its observation unit, and for a
/// per-request delta that names its upstream message, that message.
/// Cumulative readings make no message claim, because one message may report
/// several readings.
pub fn claims(event: &EventEnvelope) -> Vec<Claim> {
    let mut out = vec![Claim::Record(event.ingest_event_id.clone())];
    out.extend(unit_claim(&event.ingest_event_id));
    if let EventPayload::RequestCompleted { provenance, .. } = &event.payload
        && provenance.metric_mode == MetricMode::Delta
        && let Some(message) = upstream_message(event)
    {
        out.push(Claim::Message {
            source: provenance.source.clone(),
            message,
        });
    }
    out
}

/// The upstream message a delta record states: the one it names, or the one
/// a message fact of a stream summary describes. The two forms of one
/// message share it, however the turn of the message ended.
pub fn upstream_message(event: &EventEnvelope) -> Option<String> {
    let EventPayload::RequestCompleted {
        native_message_id, ..
    } = &event.payload
    else {
        return None;
    };
    native_message_id.clone().or_else(|| {
        let key = RecordKey::decode(&event.ingest_event_id).ok()?;
        match key.summary()? {
            (SummaryPart::Message(message), _) => Some(message.clone()),
            _ => None,
        }
    })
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
            RecordKey::ClaudeStream(ClaudeRecord::Summary {
                locator: Locator::Native("E:anchor%".into()),
                part: SummaryPart::Model("claude:x".into()),
                fields: Disclosed::of([SummaryField::Uncached, SummaryField::Cost]),
            }),
            RecordKey::ClaudeStream(ClaudeRecord::Summary {
                locator: Locator::Ordinal {
                    anchor: anchor(),
                    ordinal: 3,
                },
                part: SummaryPart::CostTotal,
                fields: Disclosed::of([SummaryField::Cost]),
            }),
            RecordKey::ClaudeStream(ClaudeRecord::Summary {
                locator: Locator::Native("E".into()),
                part: SummaryPart::ModelTotal("m".into()),
                fields: Disclosed::of([SummaryField::Output, SummaryField::Timestamp]),
            }),
            RecordKey::ClaudeStream(ClaudeRecord::Summary {
                locator: Locator::Native("E".into()),
                part: SummaryPart::Message("msg:1".into()),
                fields: Disclosed::of([SummaryField::Output]),
            }),
            RecordKey::ClaudeStream(ClaudeRecord::Summary {
                locator: Locator::Native("E".into()),
                part: SummaryPart::Time,
                fields: Disclosed::of([SummaryField::Timestamp, SummaryField::ApiDuration]),
            }),
            RecordKey::ClaudeStream(ClaudeRecord::Summary {
                locator: Locator::Native("E".into()),
                part: SummaryPart::Turn,
                fields: Disclosed::of(SummaryField::TOKENS),
            }),
            RecordKey::ClaudeStream(ClaudeRecord::Event {
                locator: Locator::Native("E".into()),
            }),
            RecordKey::ClaudeOtel(ClaudeRecord::Message("m".into())),
            RecordKey::ClaudeStream(ClaudeRecord::Tool("toolu_1".into())),
            RecordKey::Antigravity {
                anchor: anchor(),
                step: 4,
                part: AntigravityPart::Tool { index: 0 },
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
        let record = RecordKey::ClaudeOtel(ClaudeRecord::Event {
            locator: Locator::Native("E".into()),
        });
        let native = RecordKey::ClaudeOtel(ClaudeRecord::Event {
            locator: Locator::Native("E:anchor".into()),
        });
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
            format!("{CLAUDE_OTEL}:id:E:anchor"),
            format!("{CLAUDE_OTEL}:id:E%3a"),
            format!("{CLAUDE_OTEL}:tool:t"),
            format!("{CLAUDE_STREAM}:id:E:turn:ou"),
            format!("{CLAUDE_STREAM}:id:E:turn:uc"),
            format!("{CLAUDE_STREAM}:id:E:time:"),
            format!("{CLAUDE_OTEL}:id:E:turn:u"),
            format!("{ANCHOR_EVIDENCE}:{ANCHOR_EVIDENCE}:{CLAUDE_OTEL}:id:E"),
            format!("{ART_CLI}:not-a-run:run_started"),
        ] {
            assert!(RecordKey::decode(&bad).is_err(), "{bad}");
        }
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
