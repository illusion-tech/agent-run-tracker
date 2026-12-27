//! 各 Harness 官方事件流的版本化适配器。

pub mod antigravity;
pub mod claude_code;
pub mod claude_events;
pub mod claude_otlp;
pub mod claude_transcript;
pub mod codex;
pub mod copilot_otel;
pub mod copilot_session;
pub mod mcode;
pub mod opencode;
pub mod preview;
pub mod zcode;

use crate::identity::PublicAnchor;

/// Resolves a log's source anchor from upstream evidence, or from an explicit
/// `--source-anchor` when the log carries none. Never derived from a path,
/// producer or random value.
#[derive(Debug)]
pub(crate) struct AnchorResolver {
    source: &'static str,
    explicit: Option<String>,
    native: Option<String>,
}

impl AnchorResolver {
    pub(crate) fn new(source: &'static str, explicit: Option<&str>) -> Self {
        Self {
            source,
            explicit: explicit.map(str::to_owned),
            native: None,
        }
    }

    /// Record an upstream conversation, thread or session ID.
    ///
    /// # Errors
    /// One log must belong to one upstream source, and an explicit anchor
    /// must agree with the upstream ID.
    pub(crate) fn observe(&mut self, native: &str) -> Result<(), String> {
        if native.is_empty() {
            return Ok(());
        }
        if self.native.as_deref().is_some_and(|seen| seen != native) {
            return Err("同一日志包含多个上游会话，请分别导入 (multiple_source_anchors)".into());
        }
        if self
            .explicit
            .as_deref()
            .is_some_and(|explicit| explicit != native)
        {
            return Err(
                "--source-anchor 与日志中的上游会话 ID 不一致 (source_anchor_mismatch)".into(),
            );
        }
        self.native = Some(native.to_owned());
        Ok(())
    }

    pub(crate) fn alias(&self, source: &str) -> Option<PublicAnchor> {
        self.native
            .as_deref()
            .or(self.explicit.as_deref())
            .filter(|v| !v.is_empty())
            .map(|v| PublicAnchor::derive(source, v))
    }

    /// Public anchor for identities and counter streams.
    ///
    /// # Errors
    /// Fails when neither the log nor the command supplies an anchor.
    pub(crate) fn public(&self) -> Result<PublicAnchor, String> {
        self.native
            .as_deref()
            .or(self.explicit.as_deref())
            .filter(|anchor| !anchor.is_empty())
            .map(|anchor| PublicAnchor::derive(self.source, anchor))
            .ok_or_else(|| {
                "日志未提供上游会话 ID，请使用 --source-anchor 指定 (missing_source_anchor)".into()
            })
    }
}

/// 将 RFC 3339 时间戳（如 `2026-12-03T12:36:58.123Z` 或带 `±HH:MM` 偏移）解析为 Unix 毫秒。
pub fn parse_rfc3339_to_epoch_ms(input: &str) -> Option<i64> {
    let input = input.trim();
    let bytes = input.as_bytes();
    if !input.is_ascii() || bytes.len() < 20 {
        return None;
    }
    let year: i64 = input.get(0..4)?.parse().ok()?;
    if bytes.get(4).copied()? != b'-' {
        return None;
    }
    let month: u32 = input.get(5..7)?.parse().ok()?;
    if bytes.get(7).copied()? != b'-' {
        return None;
    }
    let day: u32 = input.get(8..10)?.parse().ok()?;
    let sep = bytes.get(10).copied()?;
    if sep != b'T' && sep != b't' && sep != b' ' {
        return None;
    }
    let hour: u32 = input.get(11..13)?.parse().ok()?;
    if bytes.get(13).copied()? != b':' {
        return None;
    }
    let minute: u32 = input.get(14..16)?.parse().ok()?;
    if bytes.get(16).copied()? != b':' {
        return None;
    }
    let second: u32 = input.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 60
    {
        return None;
    }

    let mut idx = 19usize;
    let mut millis: i64 = 0;
    if bytes.get(idx).copied() == Some(b'.') {
        idx += 1;
        let frac_start = idx;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            idx += 1;
        }
        let frac = &input[frac_start..idx];
        if frac.is_empty() {
            return None;
        }
        let mut scaled = 0i64;
        for (pos, ch) in frac.bytes().take(3).enumerate() {
            let digit = i64::from(ch - b'0');
            scaled += digit * [100, 10, 1][pos];
        }
        millis = scaled;
    }

    let tz_offset_secs: i64 = match bytes.get(idx).copied()? {
        b'Z' | b'z' => {
            if idx + 1 != bytes.len() {
                return None;
            }
            0
        }
        sign @ (b'+' | b'-') => {
            let rest = input.get(idx + 1..)?;
            let (tz_h, tz_m) = if rest.len() == 5 && rest.as_bytes()[2] == b':' {
                (
                    rest[0..2].parse::<i64>().ok()?,
                    rest[3..5].parse::<i64>().ok()?,
                )
            } else if rest.len() == 4 {
                (
                    rest[0..2].parse::<i64>().ok()?,
                    rest[2..4].parse::<i64>().ok()?,
                )
            } else {
                return None;
            };
            if tz_h > 23 || tz_m > 59 {
                return None;
            }
            let secs = tz_h * 3600 + tz_m * 60;
            if sign == b'+' { secs } else { -secs }
        }
        _ => return None,
    };

    // Howard Hinnant's days_from_civil algorithm (Unix epoch 1970-01-01 = 0).
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;

    let total_secs =
        days * 86_400 + i64::from(hour) * 3600 + i64::from(minute) * 60 + i64::from(second)
            - tz_offset_secs;
    Some(total_secs * 1000 + millis)
}
