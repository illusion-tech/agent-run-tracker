//! `run_<26 位小写 Crockford Base32 ULID>` 稳定运行标识的生成与严格校验。
//!
//! 规范要求：
//! - 固定 30 个 ASCII 字节：前缀 `run_`（4 字节）+ 26 字节主体；
//! - 主体仅允许小写 Crockford Base32 字符集 `0123456789abcdefghjkmnpqrstvwxyz`；
//! - 主体首字符仅允许 `0`–`7`，严格拒绝超过 128 位 ULID 上界的编码。

use std::time::{SystemTime, UNIX_EPOCH};

const PREFIX: &str = "run_";
const BODY_LEN: usize = 26;
const TOTAL_LEN: usize = PREFIX.len() + BODY_LEN;
const CROCKFORD_LOWER: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// 生成一个新的 `run_<26 位小写 ULID>`（48 位 UTC 毫秒时间戳 + 80 位密码学安全随机数）。
pub fn generate_run_id() -> Result<String, String> {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|err| format!("系统时钟早于 UNIX_EPOCH: {err}"))?
        .as_millis();
    let timestamp_ms = u64::try_from(millis).map_err(|_| "毫秒时间戳超出 u64 范围".to_string())?;
    let mut rand_bytes = [0u8; 10];
    getrandom::fill(&mut rand_bytes).map_err(|err| format!("无法获取安全随机数: {err}"))?;
    encode_run_id(timestamp_ms, rand_bytes)
}

/// 由 48 位 UTC 毫秒时间戳与 80 位随机字节确定性编码 `run_<ulid>`。
pub fn encode_run_id(timestamp_ms: u64, rand_bytes: [u8; 10]) -> Result<String, String> {
    if timestamp_ms >= (1u64 << 48) {
        return Err("ULID 时间戳超出 48 位上界".to_string());
    }
    let mut value: u128 = u128::from(timestamp_ms) << 80;
    for (idx, byte) in rand_bytes.iter().enumerate() {
        value |= u128::from(*byte) << (72 - idx * 8);
    }

    let mut body = [0u8; BODY_LEN];
    for pos in (0..BODY_LEN).rev() {
        body[pos] = CROCKFORD_LOWER[(value & 0x1F) as usize];
        value >>= 5;
    }

    let mut out = String::with_capacity(TOTAL_LEN);
    out.push_str(PREFIX);
    out.push_str(std::str::from_utf8(&body).expect("Crockford Base32 必为 ASCII"));
    Ok(out)
}

/// 严格校验 `run_id` 是否满足契约 §3.1 语法与 128 位上界。
pub fn validate_run_id(id: &str) -> Result<(), String> {
    let Some(body) = id.strip_prefix(PREFIX) else {
        return Err(format!("`{id}` 必须以 `{PREFIX}` 开头"));
    };
    if body.len() != BODY_LEN {
        return Err(format!(
            "`{id}` 主体长度应为 {BODY_LEN} 字节，实际为 {} 字节",
            body.len()
        ));
    }
    let bytes = body.as_bytes();
    if !matches!(bytes[0], b'0'..=b'7') {
        return Err(format!(
            "`{id}` 主体首字符必须为 `0`–`7`（128 位 ULID 上界），实际为 `{}`",
            bytes[0] as char
        ));
    }
    for (idx, &b) in bytes.iter().enumerate() {
        if !CROCKFORD_LOWER.contains(&b) {
            return Err(format!(
                "`{id}` 第 {} 个主体字符 `{}` 不属于小写 Crockford Base32 字符集",
                idx + 1,
                b as char
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_id_is_valid_and_sortable_by_timestamp() {
        let a = encode_run_id(1_700_000_000_000, [0x01; 10]).expect("encode a");
        let b = encode_run_id(1_700_000_000_001, [0x00; 10]).expect("encode b");
        assert!(validate_run_id(&a).is_ok(), "{a}");
        assert!(validate_run_id(&b).is_ok(), "{b}");
        assert!(a < b, "毫秒递增应满足字典序: {a} < {b}");

        let live = generate_run_id().expect("live id");
        assert_eq!(live.len(), 30);
        assert!(validate_run_id(&live).is_ok(), "{live}");
    }

    #[test]
    fn rejects_overflow_first_char_uppercase_and_excluded_letters() {
        assert!(validate_run_id("run_01kbg8m2q4r6t8v9x0z2b4d6f8").is_ok());
        assert!(validate_run_id("run_7zzzzzzzzzzzzzzzzzzzzzzzzz").is_ok());
        // 首字符 '8' 超出 128 位 ULID 上界
        assert!(validate_run_id("run_80000000000000000000000000").is_err());
        // 大写、排除字母 i/l/o/u、错前缀、错长度均拒绝
        assert!(validate_run_id("run_01KBG8M2Q4R6T8V9X0Z2B4D6F8").is_err());
        assert!(validate_run_id("run_01kbg8m2q4r6t8v9x0z2b4d6fi").is_err());
        assert!(validate_run_id("run_01kbg8m2q4r6t8v9x0z2b4d6fl").is_err());
        assert!(validate_run_id("run_01kbg8m2q4r6t8v9x0z2b4d6fo").is_err());
        assert!(validate_run_id("run_01kbg8m2q4r6t8v9x0z2b4d6fu").is_err());
        assert!(validate_run_id("01kbg8m2q4r6t8v9x0z2b4d6f8").is_err());
        assert!(validate_run_id("run_01kbg8m2").is_err());
    }
}
