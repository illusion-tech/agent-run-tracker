//! 公开数据仓强制脱敏检查与显式字段白名单。
//!
//! 规则：
//! 1. 先对原始 JSON（`serde_json::Value`）执行禁止键名、红线模式与显式字段白名单校验，
//!    防止未知/禁止字段在反序列化为强类型结构体时被静默忽略而绕过检查；
//! 2. 公开 JSONL/JSON 数据仓严禁包含对话正文、Prompt、shell 命令参数原文、本机绝对路径、
//!    个人邮箱/密钥以及私人实付账单（`cost_basis == billed_actual`）。

use serde_json::Value;

use crate::schema::{CostBasis, EventEnvelope, EventPayload};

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
    "authorization",
    "cookie",
];

const ENVELOPE_BASE_KEYS: &[&str] = &[
    "schema_version",
    "ingest_event_id",
    "native_event_id",
    "run_id",
    "recorded_at_ms",
    "event_type",
];

const RUN_STARTED_KEYS: &[&str] = &[
    "parent_run_id",
    "role",
    "harness_id",
    "harness_version",
    "base_oid",
    "service_tier",
    "started_at_ms",
    "provenance",
];

const RUN_ENDED_KEYS: &[&str] = &[
    "status",
    "ended_at_ms",
    "run_wall_time_ms",
    "known_wait_time_ms",
    "tool_gaps",
    "provenance",
];

/// Fields that preview builds wrote on `run_ended`, always `null`, before
/// they were removed: no producer ever filled them. A `null` one states
/// nothing and is accepted; any other value is no public field.
const REMOVED_RUN_ENDED_KEYS: &[&str] = &["usage_summary", "raw_usage", "cost_usd", "cost_basis"];

const REQUEST_COMPLETED_KEYS: &[&str] = &[
    "request_id",
    "native_message_id",
    "raw_model_id",
    "effort",
    "status",
    "started_at_ms",
    "ended_at_ms",
    "request_latency_ms",
    "run_api_duration_ms",
    "run_duration_ms",
    "usage",
    "observed_usage",
    "raw_usage",
    "cost_usd",
    "cost_basis",
    "counter_stream",
    "provenance",
];

const TOOL_CALL_COMPLETED_KEYS: &[&str] = &[
    "tool_call_id",
    "native_item_id",
    "request_id",
    "parent_tool_call_id",
    "tool_name",
    "tool_category",
    "status",
    "attempt_count",
    "started_at_ms",
    "ended_at_ms",
    "provenance",
];

const DESKTOP_USAGE_KEYS: &[&str] = &[
    "revision",
    "source_last_ordinal",
    "update",
    "ranges",
    "credits",
    "missing_compaction_responses",
    "usage",
    "provenance",
];

const SOURCE_ANCHOR_EVIDENCE_KEYS: &[&str] = &["record_id", "provenance"];

const COPILOT_PRIMARY_KEYS: &[&str] = &["primary_meter", "key_scheme", "provenance"];

const COPILOT_UNIT_OWNERSHIP_KEYS: &[&str] = &["unit_digest", "unit_kind", "provenance"];

const COPILOT_CALL_ALIAS_KEYS: &[&str] = &[
    "call_digest",
    "alias_namespace",
    "alias_digest",
    "provenance",
];

const COPILOT_FIELD_EVIDENCE_KEYS: &[&str] = &[
    "call_digest",
    "evidence_digest",
    "field",
    "value",
    "provenance",
];

const COPILOT_FIELD_EVIDENCE_VALUE_KEYS: &[&str] = &["kind", "lower_bound", "exact", "value"];

/// A transcript coverage proof: counts and digests only, with the fields of
/// its `file` alone. Each variant is checked before it is read.
const TRANSCRIPT_COVERAGE_MAIN_KEYS: &[&str] = &[
    "file",
    "since_ms",
    "until_ms",
    "finalize",
    "cutoff",
    "replaces_until_ms",
    "after_cutoff",
    "requests",
    "pending_requests",
    "unanswered_attempts",
    "launched_agents",
    "launches",
    "finished_launches",
    "open_launches",
    "boundary_segments",
    "unrooted_boundaries",
    "session_compacted",
    "compaction_calls",
    "earlier_compaction_calls",
    "engines",
    "provenance",
];

const EARLIER_CALL_KEYS: &[&str] = &["call", "segment", "sent_at_ms", "answered"];

const TRANSCRIPT_COVERAGE_SUBAGENT_KEYS: &[&str] = &[
    "file",
    "since_ms",
    "until_ms",
    "finalize",
    "cutoff",
    "replaces_until_ms",
    "after_cutoff",
    "agent",
    "requests",
    "pending_requests",
    "final_replies",
    "broken_links",
    "continues_after_selection",
    "provenance",
];

const TRANSCRIPT_COVERAGE_COMPACTION_KEYS: &[&str] = &[
    "file",
    "since_ms",
    "until_ms",
    "finalize",
    "cutoff",
    "replaces_until_ms",
    "after_cutoff",
    "requests",
    "pending_requests",
    "compaction_segments",
    "calls",
    "provenance",
];

const TASK_LINKED_KEYS: &[&str] = &["task_id"];

const COMMIT_LINKED_KEYS: &[&str] = &[
    "original_oid",
    "main_oid",
    "pr_number",
    "link_role",
    "unresolved_reason",
];

const PROVENANCE_KEYS: &[&str] = &[
    "source",
    "producer_instance_id",
    "source_anchor",
    "metric_mode",
    "scope",
    "completeness",
    "gap_reason",
    "adapter_version",
];

const NORMALIZED_USAGE_KEYS: &[&str] = &[
    "input_tokens",
    "uncached_input_tokens",
    "cache_read_input_tokens",
    "cache_write_input_tokens",
    "output_tokens",
    "reasoning_output_tokens",
];

const EFFORT_TRIPLE_KEYS: &[&str] = &["configured_effort", "requested_effort", "reported_effort"];

const COUNTER_STREAM_KEYS: &[&str] = &[
    "desktop_thread",
    "source",
    "source_anchor",
    "scope",
    "owner_id",
    "metric_name",
    "dimensions_canonical",
    "counter_start_time",
];

const PR_SYNC_KEYS: &[&str] = &[
    "schema_version",
    "repo",
    "pr_number",
    "task_id",
    "merged",
    "review_rework_rounds",
    "first_review_passed",
    "commit_mappings",
    "commit_rewrites",
];

const COMMIT_MAPPING_KEYS: &[&str] = &[
    "original_oid",
    "main_oid",
    "primary_run_id",
    "unresolved_reason",
];

const TASK_CLOSURE_KEYS: &[&str] = &[
    "schema_version",
    "repo",
    "task_id",
    "status",
    "note",
    "recorded_at_ms",
];

/// 对原始事件 JSON 执行脱敏扫描与显式字段白名单校验（必须在强类型反序列化之前调用）。
/// Fields of `request_completed` that the versions which wrote records of
/// retired sources also allowed: the whitelist of the last such version is
/// the current one plus these. Records of retired sources keep that shape.
const RETIRED_REQUEST_COMPLETED_KEYS: &[&str] = &["model_id"];

/// Fields of `request_completed` added after the last version that wrote
/// records of retired sources: a record of a retired source never has them.
const REQUEST_COMPLETED_KEYS_SINCE_RETIRED: &[&str] = &["observed_usage"];

/// The redaction scan and field whitelist of a record of a retired source,
/// whose shape is frozen: the whitelist of the last version that wrote such
/// records (see `RETIRED_REQUEST_COMPLETED_KEYS`).
///
/// # Errors
/// Returns the violations found.
pub fn check_raw_frozen_event_json(raw: &Value) -> Result<(), Vec<String>> {
    check_raw_event_json(raw, true)
}

pub fn check_raw_public_event_json(raw: &Value) -> Result<(), Vec<String>> {
    check_raw_event_json(raw, false)
}

fn check_raw_event_json(raw: &Value, frozen: bool) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();
    scan_json_value(raw, "", &mut violations);

    let Some(obj) = raw.as_object() else {
        violations.push("事件顶层必须是 JSON 对象".into());
        return Err(violations);
    };

    if obj.get("cost_basis").and_then(Value::as_str) == Some("billed_actual") {
        violations.push("公开数据仓不得包含私人实付账单（cost_basis = billed_actual）".into());
    }

    let event_type = obj.get("event_type").and_then(Value::as_str);
    let variant_keys: &[&str] = match event_type {
        Some("run_started") => RUN_STARTED_KEYS,
        Some("run_ended") => RUN_ENDED_KEYS,
        Some("request_completed") => REQUEST_COMPLETED_KEYS,
        Some("desktop_usage") => DESKTOP_USAGE_KEYS,
        Some("tool_call_completed") => TOOL_CALL_COMPLETED_KEYS,
        Some("task_linked") => TASK_LINKED_KEYS,
        Some("execution_evidence") => {
            if obj.get("native_event_id").is_some_and(|v| !v.is_null()) {
                violations.push("执行声明不得包含原生事件 ID".into());
            }
            if let Some(fact) = obj.get("fact") {
                check_object_whitelist(
                    fact,
                    "fact",
                    match fact.get("kind").and_then(Value::as_str) {
                        Some("hosted_member") => crate::execution::MEMBER_KEYS,
                        Some("codex_meter") => crate::codex_meter::KEYS,
                        Some("outcome") => crate::outcomes::KEYS,
                        Some("member_change") => crate::attribution::KEYS,
                        Some("work_result") => crate::work::KEYS,
                        Some("backfill_import") => &["kind", "registration", "records"],
                        Some("hosted_backfill_import") => &[
                            "kind",
                            "registration",
                            "interval",
                            "source_digest",
                            "reader",
                            "records",
                        ],
                        Some("run_registration") => &[
                            "kind",
                            "dataset",
                            "task_id",
                            "year_month",
                            "start",
                            "registered_at_ms",
                            "evidence",
                            "session",
                            "proof",
                            "origin",
                        ],
                        Some("planner_origin") => &["kind", "subject", "interval", "tools"],
                        Some("planner_binding") => &["kind", "subject", "response", "send"],
                        Some("planner_usage") => {
                            &["kind", "subject", "fields", "observed", "revision"]
                        }
                        Some("gemini_response") => &["kind", "subject", "response", "model"],
                        Some("codex_sampling") => &["kind", "subject", "configured", "requested"],
                        Some("openai_response") => &[
                            "kind",
                            "subject",
                            "model",
                            "input_tokens",
                            "output_tokens",
                            "cached_tokens",
                            "reasoning_tokens",
                        ],
                        Some("run_inventory") => &[
                            "kind",
                            "inventory",
                            "supersedes",
                            "root_thread",
                            "started_at_ms",
                            "ended_at_ms",
                            "members",
                        ],
                        _ => &["kind", "runtime_id", "runtime_version"],
                    },
                    &mut violations,
                );
            }
            &["fact"]
        }
        Some("commit_linked") => COMMIT_LINKED_KEYS,
        Some("source_anchor_evidence") => SOURCE_ANCHOR_EVIDENCE_KEYS,
        Some("copilot_primary") => COPILOT_PRIMARY_KEYS,
        Some("copilot_unit_ownership") => COPILOT_UNIT_OWNERSHIP_KEYS,
        Some("copilot_call_alias") => COPILOT_CALL_ALIAS_KEYS,
        Some("copilot_field_evidence") => COPILOT_FIELD_EVIDENCE_KEYS,
        Some("transcript_coverage") => match obj.get("file").and_then(Value::as_str) {
            Some("main") => TRANSCRIPT_COVERAGE_MAIN_KEYS,
            Some("subagent") => TRANSCRIPT_COVERAGE_SUBAGENT_KEYS,
            Some("compaction") => TRANSCRIPT_COVERAGE_COMPACTION_KEYS,
            _ => {
                violations.push(
                    "transcript_coverage 的 `file` 必须是 main、subagent 或 compaction".into(),
                );
                &[]
            }
        },
        Some(other) => {
            violations.push(format!("未知的 event_type `{other}`"));
            &[]
        }
        None => {
            violations.push("缺少字符串字段 `event_type`".into());
            &[]
        }
    };

    if !variant_keys.is_empty() {
        for (key, value) in obj {
            let retired_key = event_type == Some("request_completed")
                && RETIRED_REQUEST_COMPLETED_KEYS.contains(&key.as_str());
            let removed =
                event_type == Some("run_ended") && REMOVED_RUN_ENDED_KEYS.contains(&key.as_str());
            let newer = frozen
                && event_type == Some("request_completed")
                && REQUEST_COMPLETED_KEYS_SINCE_RETIRED.contains(&key.as_str());
            if newer {
                violations.push(format!(
                    "字段 `{key}` 晚于退役来源的最后写入版本，退役请求记录不得包含"
                ));
                continue;
            }
            if ENVELOPE_BASE_KEYS.contains(&key.as_str())
                || variant_keys.contains(&key.as_str())
                || (frozen && retired_key)
                || (removed && value.is_null())
            {
                continue;
            }
            if retired_key {
                violations.push(format!(
                    "字段 `{key}` 由 ART 预览版写入，已不属于公开事件；请按 docs/architecture.md §6.7 重新采集该 Run (preview_record)"
                ));
            } else if removed {
                violations.push(format!(
                    "字段 `{key}` 已从 run_ended 移除，只接受预览版写下的 null"
                ));
            } else {
                violations.push(format!("字段 `{key}` 不在公开事件白名单中"));
            }
        }
    }
    // A retired request record keeps the shape it was written in, where
    // `model_id` was a required string.
    if frozen && event_type == Some("request_completed") {
        for key in RETIRED_REQUEST_COMPLETED_KEYS {
            if !obj.get(*key).is_some_and(Value::is_string) {
                violations.push(format!(
                    "退役请求记录的字段 `{key}` 必须是字符串，与写入时的形态一致"
                ));
            }
        }
    }

    if let Some(responses) = obj.get("missing_compaction_responses")
        && !responses.as_array().is_some_and(|ids| {
            !ids.is_empty()
                && ids.iter().all(|id| {
                    id.as_str()
                        .is_some_and(|s| crate::identity::PublicAnchor::parse(s).is_ok())
                })
        })
    {
        violations.push("missing_compaction_responses 必须是非空的脱敏标识数组".into());
    }
    if let Some(gaps) = obj.get("tool_gaps") {
        match gaps.as_array() {
            Some(items) => {
                for item in items {
                    check_object_whitelist(
                        item,
                        "tool_gaps",
                        &["attempt", "state"],
                        &mut violations,
                    );
                }
            }
            None => violations.push("tool_gaps 必须是数组".into()),
        }
    }
    if let Some(prov) = obj.get("provenance") {
        check_object_whitelist(prov, "provenance", PROVENANCE_KEYS, &mut violations);
    }
    if let Some(usage) = obj
        .get("usage")
        .filter(|value| !value.is_null() || event_type != Some("desktop_usage"))
    {
        check_object_whitelist(usage, "usage", NORMALIZED_USAGE_KEYS, &mut violations);
    }
    if let Some(observed) = obj.get("observed_usage")
        && !observed.is_null()
    {
        check_object_whitelist(
            observed,
            "observed_usage",
            NORMALIZED_USAGE_KEYS,
            &mut violations,
        );
    }
    if let Some(effort) = obj.get("effort") {
        check_object_whitelist(effort, "effort", EFFORT_TRIPLE_KEYS, &mut violations);
    }
    if let Some(cs) = obj.get("counter_stream")
        && !cs.is_null()
    {
        check_object_whitelist(cs, "counter_stream", COUNTER_STREAM_KEYS, &mut violations);
    }
    if let Some(value) = obj.get("value")
        && event_type == Some("copilot_field_evidence")
    {
        check_object_whitelist(
            value,
            "value",
            COPILOT_FIELD_EVIDENCE_VALUE_KEYS,
            &mut violations,
        );
    }
    if let Some(calls) = obj.get("earlier_compaction_calls") {
        // A proof without such a call leaves the field out, so that it has
        // one serialization.
        match calls.as_array().filter(|calls| !calls.is_empty()) {
            Some(calls) => {
                for (idx, call) in calls.iter().enumerate() {
                    check_object_whitelist(
                        call,
                        &format!("earlier_compaction_calls[{idx}]"),
                        EARLIER_CALL_KEYS,
                        &mut violations,
                    );
                }
            }
            None => violations.push(
                "字段 `earlier_compaction_calls` 必须是非空数组；没有这样的调用时应省略该字段"
                    .into(),
            ),
        }
    }
    if let Some(raw_usage) = obj.get("raw_usage")
        && !raw_usage.is_null()
    {
        check_raw_usage_object(raw_usage, &mut violations);
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// 对原始 `prs/<bucket>/pr-<n>.json` 执行脱敏扫描与显式字段白名单校验。
pub fn check_raw_public_pr_json(raw: &Value) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();
    scan_json_value(raw, "", &mut violations);
    check_object_whitelist(raw, "", PR_SYNC_KEYS, &mut violations);
    if let Some(items) = raw.get("commit_rewrites").and_then(Value::as_array) {
        for (idx, item) in items.iter().enumerate() {
            check_object_whitelist(
                item,
                &format!("commit_rewrites[{idx}]"),
                &["run_id", "oids", "kept_base", "unresolved_reason"],
                &mut violations,
            );
        }
    }
    if let Some(mappings) = raw.get("commit_mappings").and_then(Value::as_array) {
        for (idx, item) in mappings.iter().enumerate() {
            check_object_whitelist(
                item,
                &format!("commit_mappings[{idx}]"),
                COMMIT_MAPPING_KEYS,
                &mut violations,
            );
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// 对原始 `tasks/<bucket>/task-<n>.json` 执行脱敏扫描与显式字段白名单校验。
pub fn check_raw_public_task_json(raw: &Value) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();
    scan_json_value(raw, "", &mut violations);
    check_object_whitelist(raw, "", TASK_CLOSURE_KEYS, &mut violations);
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

/// 对单条事件执行公开仓库脱敏红线与白名单校验。
pub fn check_public_redaction(event: &EventEnvelope) -> Result<(), Vec<String>> {
    let mut violations = Vec::new();

    if let EventPayload::RequestCompleted {
        cost_basis: Some(CostBasis::BilledActual),
        ..
    } = &event.payload
    {
        violations.push("公开数据仓不得包含私人实付账单（cost_basis = billed_actual）".into());
    }

    let serialized = serde_json::to_value(event).unwrap_or(Value::Null);
    if let Err(mut raw_errs) = check_raw_public_event_json(&serialized) {
        for err in raw_errs.drain(..) {
            if !violations.contains(&err) {
                violations.push(err);
            }
        }
    }

    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

fn check_object_whitelist(
    value: &Value,
    prefix: &str,
    allowed: &[&str],
    violations: &mut Vec<String>,
) {
    let Some(map) = value.as_object() else {
        violations.push(format!(
            "字段 `{}` 必须是 JSON 对象",
            if prefix.is_empty() { "<root>" } else { prefix }
        ));
        return;
    };
    for key in map.keys() {
        if !allowed.contains(&key.as_str()) {
            let full = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            violations.push(format!("字段 `{full}` 不在公开记录白名单中"));
        }
    }
}

fn check_raw_usage_object(value: &Value, violations: &mut Vec<String>) {
    let Some(map) = value.as_object() else {
        violations.push("字段 `raw_usage` 必须是 JSON 对象或 null".into());
        return;
    };
    for (k, v) in map {
        if !(v.is_number() || v.is_null()) {
            violations.push(format!(
                "字段 `raw_usage.{k}` 仅允许数值或 null（禁止写入自由文本或嵌套结构）"
            ));
        }
    }
}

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
    let windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let unix_abs = text.starts_with("/Users/")
        || text.starts_with("/home/")
        || text.starts_with("/root/")
        || text.starts_with("/var/")
        || text.starts_with("/tmp/")
        || text.starts_with("file://")
        || text.starts_with("\\\\");
    windows_drive || unix_abs
}

pub(crate) fn looks_like_secret_token(text: &str) -> bool {
    text.contains("sk-")
        || text.contains("ghp_")
        || text.contains("gho_")
        || text.contains("github_pat_")
        || text.contains("AKIA")
        || text.contains("-----BEGIN ")
}
