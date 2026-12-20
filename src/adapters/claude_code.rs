//! The entry of `art ingest claude-code`.
//!
//! Claude Code is read from its session transcript only, which Desktop and
//! the interactive CLI both write ([`super::claude_transcript`]). Any other
//! log, such as `claude -p --output-format=stream-json` output, flat OTel
//! records or a log of another harness, fails before writes
//! (`docs/sources/claude_code_transcript.md`).

use serde_json::Value;

use super::claude_transcript::{Parsed, TranscriptFilter};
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

/// As [`parse_claude_code_range`], for a transcript read from
/// `transcript_dir`: a main transcript's coverage proof states whether each
/// session keeps its compaction log there.
///
/// # Errors
/// As [`parse_claude_code_range`].
pub fn parse_claude_code_file(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    filter: &TranscriptFilter,
    jsonl_content: &str,
    transcript_dir: Option<&std::path::Path>,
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
    // named after it, next to its transcript. Only a session ID of hex
    // digits and dashes names a path.
    let compaction_log = |session: &str| {
        transcript_dir.is_some_and(|dir| {
            (1..=64).contains(&session.len())
                && session.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
                && dir
                    .join(session)
                    .join("subagents")
                    .join("model-calls")
                    .join("calls.jsonl.record")
                    .is_file()
        })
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
