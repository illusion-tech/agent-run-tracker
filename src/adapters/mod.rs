//! 各 Harness 官方事件流的版本化适配器。

pub mod antigravity;
pub mod claude_code;
pub mod codex;

use std::cell::Cell;

thread_local! {
    static LEGACY_CRLF_OFFSETS: Cell<bool> = const { Cell::new(false) };
}

/// 按旧版本的行位置口径（CRLF 计 2 个字节）执行解析，用于识别旧版本写入的事件。
pub fn with_legacy_crlf_offsets<T>(parse: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            LEGACY_CRLF_OFFSETS.with(|flag| flag.set(false));
        }
    }
    LEGACY_CRLF_OFFSETS.with(|flag| flag.set(true));
    let _reset = Reset;
    parse()
}

/// 一行在位置计算中的长度：行尾 `\r\n` 与 `\n` 都按 1 个字节计。
///
/// 只用 LF 换行的日志位置与字节偏移相同，旧 ID 保持不变；同一日志转换为 CRLF
/// 后，各行仍得到相同位置，与 producer 内容指纹的换行口径一致。
/// [`with_legacy_crlf_offsets`] 内按原始字节计。
pub(crate) fn line_span(raw_line: &str) -> usize {
    if raw_line.ends_with("\r\n") && !LEGACY_CRLF_OFFSETS.with(Cell::get) {
        raw_line.len() - 1
    } else {
        raw_line.len()
    }
}

/// 将 RFC 3339 时间戳（如 `2026-12-03T12:36:58.123Z` 或带 `±HH:MM` 偏移）解析为 Unix 毫秒。
pub(crate) fn parse_rfc3339_to_epoch_ms(input: &str) -> Option<i64> {
    let input = input.trim();
    let bytes = input.as_bytes();
    if bytes.len() < 20 {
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
