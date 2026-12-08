//! The entry of `art ingest claude-code`.
//!
//! Claude Code is read from its session transcript only, which Desktop and
//! the interactive CLI both write ([`super::claude_transcript`]). Any other
//! nonempty log, such as `claude -p --output-format=stream-json` output or
//! flat OTel records, fails before writes (`docs/adapters.md` section 1.2).

use serde_json::Value;

use crate::schema::EventEnvelope;

/// Parse a Claude Code session transcript.
///
/// # Errors
/// Rejects a line that is not JSON, a nonempty log that is not a session
/// transcript, and whatever the transcript adapter rejects.
pub fn parse_claude_code_jsonl(
    run_id: &str,
    producer_instance_id: &str,
    source_anchor: Option<&str>,
    finalize: bool,
    jsonl_content: &str,
) -> Result<Vec<EventEnvelope>, String> {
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
        return Ok(Vec::new());
    }
    // A transcript that has just started may hold no `user` or `assistant`
    // record yet, only records such as `api-request`; any record of another
    // format makes the log something else.
    let transcript = lines
        .iter()
        .any(|(_, record)| super::claude_transcript::has_envelope(record))
        || !lines
            .iter()
            .any(|(_, record)| super::claude_transcript::is_foreign(record));
    if !transcript {
        return Err(
            "不是 Claude Code 会话转录：art 只读取会话转录，不读取 stream-json 或 OTel 记录 (unsupported_claude_code_log)"
                .into(),
        );
    }
    super::claude_transcript::parse(
        run_id,
        producer_instance_id,
        source_anchor,
        finalize,
        &lines,
    )
}
