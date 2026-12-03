//! 公开数据仓强制脱敏检查与红线规则。
//!
//! 公开 JSONL 数据仓严禁包含对话正文、Prompt、shell 命令参数原文、本机绝对路径、
//! 个人邮箱/密钥以及私人实付账单（`cost_basis == BilledActual`）。

use serde_json::Value;

use crate::schema::{CostBasis, EventEnvelope, EventPayload};

/// 对单条事件执行公开仓库脱敏红线校验。
pub fn check_public_redaction(event: &EventEnvelope) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();

    match &event.payload {
        EventPayload::RunEnded {
            cost_basis: Some(CostBasis::BilledActual),
            ..
        }
        | EventPayload::RequestCompleted {
            cost_basis: Some(CostBasis::BilledActual),
            ..
        } => {
            violations.push("公开数据仓不得包含私人实付账单（cost_basis = billed_actual）".into());
        }
        _ => {}
    }

    let serialized = serde_json::to_value(event).unwrap_or(Value::Null);
    scan_json_value(&serialized, "", &mut violations);

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

const FORBIDDEN_KEYS: &[&str] = &[
    "prompt",
    "messages",
    "content",
    "stdout",
    "stderr",
    "command_line",
    "shell_args",
    "args",
    "email",
    "api_key",
    "token_secret",
];

fn scan_json_value(value: &Value, path: &str, violations: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let next_path = if path.is_empty() {
                    k.clone()
                } else {
                    format!("{path}.{k}")
                };
                if FORBIDDEN_KEYS
                    .iter()
                    .any(|forbidden| k.eq_ignore_ascii_case(forbidden))
                {
                    violations.push(format!("字段 `{next_path}` 命中公开仓禁止落盘键名"));
                }
                scan_json_value(v, &next_path, violations);
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                scan_json_value(item, &format!("{path}[{idx}]"), violations);
            }
        }
        Value::String(text) => {
            if looks_like_absolute_path(text) {
                violations.push(format!(
                    "字段 `{path}` 疑似包含本机绝对路径（须使用相对路径或占位符）"
                ));
            }
            if looks_like_secret_token(text) {
                violations.push(format!("字段 `{path}` 疑似包含密钥或凭据前缀"));
            }
        }
        _ => {}
    }
}

fn looks_like_absolute_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    // Windows 盘符绝对路径（如 C:\... 或 E:/...）
    let windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    // 常见 Unix 本机用户/系统绝对路径
    let unix_abs = text.starts_with("/Users/")
        || text.starts_with("/home/")
        || text.starts_with("/root/")
        || text.starts_with("/var/")
        || text.starts_with("/tmp/");
    windows_drive || unix_abs
}

fn looks_like_secret_token(text: &str) -> bool {
    text.starts_with("sk-")
        || text.starts_with("ghp_")
        || text.starts_with("gho_")
        || text.starts_with("github_pat_")
        || text.starts_with("AKIA")
}
