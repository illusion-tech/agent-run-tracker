//! The entry of `art ingest claude-code`.
//!
//! Claude Code is read from its session transcript only, which Desktop and
//! the interactive CLI both write ([`super::claude_transcript`]). Any other
//! log, such as `claude -p --output-format=stream-json` output, flat OTel
//! records or a log of another harness, fails before writes
//! (`docs/sources/claude_code_transcript.md`).

use serde_json::Value;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use super::claude_transcript::{CompactionLog, Parsed, TranscriptFilter};
use crate::schema::EventEnvelope;

/// Parse a whole Claude Code session transcript.
///
/// # Errors
/// As [`parse_claude_code_range`].
pub fn parse_claude_code_jsonl(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    finalize: bool,
    jsonl_content: &str,
) -> Result<Vec<EventEnvelope>, String> {
    let filter = TranscriptFilter {
        finalize,
        ..TranscriptFilter::default()
    };
    parse_claude_code_range(
        run_id,
        producer_instance_id,
        source_anchor,
        &filter,
        jsonl_content,
    )
    .map(|parsed| parsed.events)
}

/// Whether a transcript names its session in any record. One that is empty
/// or holds file history entries only does not yet, so nothing in it tells
/// its session from another.
pub fn names_a_session(jsonl_content: &str) -> bool {
    jsonl_content.lines().any(|raw| {
        let trimmed = raw.trim_start_matches('\u{feff}').trim();
        serde_json::from_str::<Value>(trimmed).is_ok_and(|record| {
            super::claude_transcript::is_transcript_record(&record)
                && super::claude_transcript::names_session(&record)
        })
    })
}

/// Parse a Claude Code session transcript, publishing the requests that
/// `filter` selects and counting those still pending.
///
/// # Errors
/// Rejects a range that ends before it starts, a line that is not JSON, a
/// nonempty log that is not a session transcript, and whatever the
/// transcript adapter rejects.
pub fn parse_claude_code_range(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    filter: &TranscriptFilter,
    jsonl_content: &str,
) -> Result<Parsed, String> {
    parse_claude_code_file(
        run_id,
        producer_instance_id,
        source_anchor,
        filter,
        jsonl_content,
        None,
    )
}

/// As [`parse_claude_code_range`], for the transcript `transcript` where
/// the harness wrote it, as [`native_transcript`] finds it: a main
/// transcript's coverage proof states the calls of its session's
/// compaction log there, or that it has none. Pass `None` for a copy, or a
/// file whose place is not known.
///
/// # Errors
/// As [`parse_claude_code_range`].
pub fn parse_claude_code_file(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    filter: &TranscriptFilter,
    jsonl_content: &str,
    transcript: Option<&Path>,
) -> Result<Parsed, String> {
    parse_file(
        run_id,
        producer_instance_id,
        source_anchor,
        filter,
        jsonl_content,
        transcript,
        None,
    )
}

/// As [`parse_claude_code_file`], for a range that `art run finalize`
/// closes at a deferred Run's cutoff. `seen` holds, by session anchor, the
/// compaction calls that the Run's earlier proofs saw in the session's log:
/// the log only grows, so one that no longer holds each of them, or has
/// gone, has been moved or replaced, and tells nothing.
///
/// # Errors
/// As [`parse_claude_code_range`].
pub fn parse_claude_code_at_cutoff(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    filter: &TranscriptFilter,
    jsonl_content: &str,
    transcript: Option<&Path>,
    seen: &HashMap<String, BTreeSet<String>>,
) -> Result<Parsed, String> {
    parse_file(
        run_id,
        producer_instance_id,
        source_anchor,
        filter,
        jsonl_content,
        transcript,
        Some(seen),
    )
}

fn parse_file(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    filter: &TranscriptFilter,
    jsonl_content: &str,
    transcript: Option<&Path>,
    seen: Option<&HashMap<String, BTreeSet<String>>>,
) -> Result<Parsed, String> {
    super::claude_transcript::check_range(filter.since_ms, filter.until_ms)?;
    let mut lines: Vec<(usize, Value)> = Vec::new();
    let mut offset = 0;
    for raw in jsonl_content.split_inclusive('\n') {
        let at = offset;
        offset += raw.len();
        let trimmed = raw.trim_start_matches('\u{feff}').trim();
        if trimmed.is_empty() {
            continue;
        }
        let value: Value = serde_json::from_str(trimmed)
            .map_err(|err| format!("Claude Code JSONL 偏移 {at} 解析失败: {err}"))?;
        lines.push((at, value));
    }
    if lines.is_empty() {
        return Ok(Parsed::default());
    }
    // Every record must belong to the transcript. A log with a record of
    // another format is another log, unless transcript records that name
    // their session show it to be a transcript with foreign records mixed
    // in. A transcript that has just started may hold file history entries
    // only, and publishes nothing yet.
    let foreign = lines
        .iter()
        .find(|(_, record)| !super::claude_transcript::is_transcript_record(record));
    if let Some((at, record)) = foreign {
        let transcript = lines.iter().any(|(_, record)| {
            super::claude_transcript::is_transcript_record(record)
                && super::claude_transcript::names_session(record)
        });
        let kind = super::claude_transcript::kind_of(record);
        return Err(if transcript {
            format!(
                "Claude Code 会话转录中混有其他格式的记录：偏移 {at} 的记录（type {kind}）不属于会话转录 (mixed_transcript_records)"
            )
        } else {
            format!(
                "不是 Claude Code 会话转录：偏移 {at} 的记录（type {kind}）不属于会话转录；art 只读取 Claude Code 会话转录 (unsupported_claude_code_log)"
            )
        });
    }
    // A session keeps its subagent files and compaction log in a directory
    // named after it, next to its transcript, `<session>.jsonl`. Only a
    // session ID of hex digits and dashes names a path. The log's calls are
    // known only where the harness writes the session: its own transcript
    // in its own directory, named after a working directory of the
    // session, with a log that `art ingest claude-code` would import and
    // that is the session's compaction log; and a missing log shows that
    // the session made no compaction call only when an engine that writes
    // the log wrote the session. A copy elsewhere, even in a directory of
    // the same name, another file of that directory, an earlier engine, a
    // transcript or another session's log in its place, or a log that
    // cannot be read or would not be imported, tells nothing.
    let mut cwds: HashMap<&str, HashSet<String>> = HashMap::new();
    let mut engines: HashMap<&str, (u64, u64, u64)> = HashMap::new();
    for (_, record) in &lines {
        let Some(session) = record.get("sessionId").and_then(Value::as_str) else {
            continue;
        };
        if let Some(cwd) = record.get("cwd").and_then(Value::as_str) {
            cwds.entry(session)
                .or_default()
                .insert(project_dir_name(cwd));
        }
        if let Some(version) = super::claude_transcript::engine(record) {
            let earliest = engines.entry(session).or_insert(version);
            *earliest = (*earliest).min(version);
        }
    }
    let dir = transcript.and_then(Path::parent);
    let here = dir.and_then(dir_name);
    let own = transcript
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".jsonl"));
    let read_log = |session: &str| -> CompactionLog {
        let (Some(dir), Some(name)) = (dir, here.as_deref()) else {
            return CompactionLog::Unknown;
        };
        let named = (1..=64).contains(&session.len())
            && session.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        if !named
            || own != Some(session)
            || !cwds.get(session).is_some_and(|names| names.contains(name))
        {
            return CompactionLog::Unknown;
        }
        let path = dir
            .join(session)
            .join("subagents")
            .join("model-calls")
            .join("calls.jsonl.record");
        match std::fs::read_to_string(path) {
            // The log as an import reads it, or nothing.
            Ok(text) => match parse_claude_code_range(
                run_id,
                producer_instance_id,
                None,
                &TranscriptFilter::default(),
                &text,
            ) {
                Ok(_) => text
                    .lines()
                    .map(|line| line.trim_start_matches('\u{feff}').trim())
                    .filter(|line| !line.is_empty())
                    .map(serde_json::from_str::<Value>)
                    .collect::<Result<Vec<_>, _>>()
                    .ok()
                    .filter(|records| {
                        super::claude_transcript::is_compaction_log_of(records, session)
                    })
                    .map_or(CompactionLog::Unknown, CompactionLog::Read),
                Err(_) => CompactionLog::Unknown,
            },
            Err(err)
                if err.kind() == std::io::ErrorKind::NotFound
                    && engines.get(session).is_some_and(|earliest| {
                        *earliest >= super::claude_transcript::COMPACTION_LOG_SINCE
                    }) =>
            {
                CompactionLog::Absent
            }
            Err(_) => CompactionLog::Unknown,
        }
    };
    let compaction_log = |session: &str| -> CompactionLog {
        let log = read_log(session);
        let Some(seen) = seen else {
            return log;
        };
        let mut resolver =
            super::AnchorResolver::new(super::claude_transcript::SOURCE_NAME, source_anchor);
        let anchor = resolver
            .observe(session)
            .and_then(|()| resolver.public())
            .ok();
        let Some(expected) = anchor
            .and_then(|anchor| seen.get(anchor.as_str()))
            .filter(|calls| !calls.is_empty())
        else {
            return log;
        };
        let held: BTreeSet<String> = match &log {
            CompactionLog::Read(records) => {
                super::claude_transcript::compaction_calls_of(records, session)
                    .unwrap_or_default()
                    .into_iter()
                    .collect()
            }
            CompactionLog::Absent => BTreeSet::new(),
            CompactionLog::Unknown => return log,
        };
        if expected.is_subset(&held) {
            log
        } else {
            CompactionLog::Unknown
        }
    };
    super::claude_transcript::parse_with_logs(
        run_id,
        producer_instance_id,
        source_anchor,
        filter,
        &lines,
        &compaction_log,
    )
}

/// The session transcript `file`, resolved, when it is where the harness
/// wrote it: in a directory of the harness's `projects` directory, which is
/// in `CLAUDE_CONFIG_DIR` when that is set and otherwise in `.claude` in
/// the user's home. A copy anywhere else, even in a directory of the same
/// name, is not; a main transcript's proof also needs the file to be named
/// after its session.
#[must_use]
pub fn native_transcript(file: &Path) -> Option<PathBuf> {
    let roots = match std::env::var_os("CLAUDE_CONFIG_DIR").filter(|dir| !dir.is_empty()) {
        Some(config) => vec![PathBuf::from(config).join("projects")],
        None => ["HOME", "USERPROFILE"]
            .into_iter()
            .filter_map(std::env::var_os)
            .filter(|home| !home.is_empty())
            .map(|home| PathBuf::from(home).join(".claude").join("projects"))
            .collect(),
    };
    native_transcript_in(file, &roots)
}

/// As [`native_transcript`], for the given `projects` directories. Links
/// are resolved: the file is where its content is.
#[must_use]
pub fn native_transcript_in(file: &Path, projects: &[PathBuf]) -> Option<PathBuf> {
    let file = std::fs::canonicalize(file).ok()?;
    let parent = file.parent()?.parent()?;
    projects
        .iter()
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .any(|root| root == parent)
        .then_some(file)
}

/// The name the harness gives the directory of a working directory's
/// sessions: every character but an ASCII letter or digit becomes `-`.
fn project_dir_name(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The last component of a directory, resolved: the transcript of a file
/// named without a directory sits in the current one.
fn dir_name(dir: &Path) -> Option<String> {
    let dir = if dir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        dir
    };
    std::fs::canonicalize(dir)
        .ok()?
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
}
