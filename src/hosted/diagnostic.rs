//! Only static reasons leave the private evidence reader. Never return
//! parser text, supplied identifiers, paths or database diagnostics.
use crate::{CliError, GlobalOpts, WriteError};
use agent_run_tracker::rules::{RunChecker, record_violations};
use agent_run_tracker::schema::EventEnvelope;
use serde_json::json;

#[derive(Debug, Clone, Copy)]
pub(crate) enum Reason {
    Context,
    Activity,
    Segment,
    Turn,
    Selection,
    Format,
    Version,
    Run,
    Harness,
    Runtime,
    Agent,
    Instance,
    Thread,
    Session,
    Delegation,
    Range,
    History,
    Native,
    Count,
    Position,
    Response,
    Planner,
    Revision,
    Tools,
    Summary,
    Held,
    Changed,
    Claim,
    Overlap,
    Deferred,
    Redaction,
    Inventory,
    Receipt,
    Tool,
    Retry,
    Dataset,
    Identity,
    Task,
    Endpoint,
    Projection,
    Meter,
    MeterVersion,
    MeterExec,
    MeterBaseline,
    MeterRollout,
    Stale,
    Rule(&'static str),
}

impl Reason {
    pub(crate) fn error(self, cli: &GlobalOpts) -> CliError {
        let code = match self {
            Self::Context => "missing_host_context",
            Self::Activity => "unverified_t3_item",
            Self::Segment => "t3_segment_mismatch",
            Self::Turn => "unverified_codex_turn",
            Self::Selection => "missing_host_selection",
            Self::Format => "invalid_evidence_format",
            Self::Version => "unsupported_evidence_version",
            Self::Run => "evidence_run_mismatch",
            Self::Harness => "evidence_harness_mismatch",
            Self::Runtime => "evidence_runtime_mismatch",
            Self::Agent => "evidence_agent_mismatch",
            Self::Instance => "invalid_provider_instance",
            Self::Thread => "evidence_thread_mismatch",
            Self::Session => "evidence_session_mismatch",
            Self::Delegation => "invalid_delegation",
            Self::Range => "evidence_range_mismatch",
            Self::History => "invalid_native_history",
            Self::Native => "invalid_native_input",
            Self::Count => "evidence_request_count_mismatch",
            Self::Position => "evidence_position_mismatch",
            Self::Response => "evidence_response_mismatch",
            Self::Planner => "invalid_planner_evidence",
            Self::Revision => "invalid_usage_revision",
            Self::Tools => "unsupported_hosted_tools",
            Self::Summary => "unsupported_usage_summary",
            Self::Held => "invalid_stored_evidence",
            Self::Changed => "conflicting_evidence",
            Self::Claim => "conflicting_host_claim",
            Self::Overlap => "ambiguous_usage_overlap",
            Self::Deferred => "deferred_run",
            Self::Redaction => "redaction",
            Self::Inventory => "invalid_inventory",
            Self::Receipt => "invalid_provider_receipt",
            Self::Tool => "invalid_tool_evidence",
            Self::Retry => "invalid_request_retry",
            Self::Dataset => "evidence_dataset_mismatch",
            Self::Identity => "invalid_evidence_id",
            Self::Task => "invalid_member_task",
            Self::Endpoint => "missing_work_endpoint",
            Self::Projection => "evidence_projection_failed",
            Self::Meter => "invalid_codex_meter",
            Self::MeterVersion => "unsupported_meter_version",
            Self::MeterExec => "invalid_codex_execution",
            Self::MeterBaseline => "invalid_codex_baseline",
            Self::MeterRollout => "invalid_codex_rollout",
            Self::Stale => "stale_selection",
            Self::Rule(code) => code,
        };
        let message = cli.error_message(format!("执行证据校验失败 ({code})"), |lang| {
            let key = format!("host-{}", code.replace('_', "-"));
            let hint = lang.text(if lang.has(&key) { &key } else { "host-rule" });
            msg!(lang, "operation-failed", code = code, hint = hint)
        });
        CliError::Detailed(WriteError::Validation(message), json!({"code":code}))
    }

    pub(super) fn claim(message: String) -> Self {
        match message.as_str() {
            "conflicting_host_claim" | "conflicting_desktop_tool" => Self::Claim,
            "conflicting_tool_call" => Self::Rule("conflicting_tool_call"),
            "invalid_t3_timeline" => Self::Rule("invalid_t3_timeline"),
            "conflicting_history" => Self::Rule("conflicting_history"),
            "cyclic_history" => Self::Rule("cyclic_history"),
            "ambiguous_usage_overlap" => Self::Overlap,
            "conflicting_response_binding" => Self::Rule("conflicting_response_binding"),
            _ => Self::Held,
        }
    }

    /// Only these exact domain errors can cross the string-based store API.
    pub(super) fn projection(message: String) -> Self {
        const RULES: &[&str] = &[
            "conflicting_response_binding",
            "conflicting_work_scope",
            "missing_work_endpoint",
            "invalid_work_endpoint",
            "invalid_handoff",
            "handoff_cycle",
            "invalid_work_scope",
            "missing_delegation",
            "invalid_delegation",
            "invalid_member_change",
            "unknown_member",
            "unlinked_member_task",
            "stale_member_binding",
            "member_already_bound",
            "unused_delegation",
            "missing_member_endpoint",
            "invalid_member_endpoint",
            "member_delegation_cycle",
            "member_work_item_elsewhere",
            "work_item_elsewhere",
        ];
        RULES
            .iter()
            .copied()
            .find(|&code| code == message)
            .map_or(Self::Projection, Self::Rule)
    }
}

pub(super) fn check_record(event: &EventEnvelope) -> Result<(), Reason> {
    if let Some(v) = record_violations(event).first() {
        return Err(Reason::Rule(v.code));
    }
    Ok(())
}

pub(super) fn check_run(checker: RunChecker) -> Result<(), Reason> {
    if let Some((_, v)) = checker.finish().first() {
        return Err(Reason::Rule(v.code));
    }
    Ok(())
}

// A native file can also fail to read during the locked recheck. Keep
// the original runtime envelope distinct from storage failures.
pub(super) fn read_error(cli: &GlobalOpts) -> CliError {
    CliError::Detailed(
        WriteError::Runtime(cli.error_text(
            "host-read-failed",
            "无法读取指定的原生文件或本地执行证据 (host_input_unreadable)",
        )),
        json!({"code":"host_input_unreadable"}),
    )
}

pub(super) fn page_target_error(error: CliError, cli: &GlobalOpts) -> CliError {
    match error {
        CliError::Validation(_) | CliError::Detailed(WriteError::Validation(_), _) => {
            Reason::Held.error(cli)
        }
        _ => read_error(cli),
    }
}

pub(super) fn page_write_error(error: CliError, cli: &GlobalOpts) -> CliError {
    // A prepared checkpoint already carries a path-free recovery message
    // and a receipt. Keep both when applying the pages error code.
    if let CliError::Detailed(WriteError::Runtime(_), ref fields) = error
        && fields["steps"]["intent"] == "completed"
        && fields["code"].is_null()
    {
        return error.coded("host_write_failed");
    }
    if matches!(error, CliError::Validation(_)) {
        return Reason::Held.error(cli);
    }
    let CliError::Runtime(raw) = error else {
        return error;
    };
    let code = agent_run_tracker::fs_atomic::lock_code(&raw).unwrap_or("host_write_failed");
    let hint = match code {
        "lock_held" => "links-lock-held",
        "lock_unverified" => "host-lock-unverified",
        _ => "host-write-failed",
    };
    let message = cli.error_message(format!("无法写入本地 Run ({code})"), |lang| {
        msg!(
            lang,
            "operation-failed",
            code = code,
            hint = lang.text(hint)
        )
    });
    CliError::Detailed(WriteError::Runtime(message), json!({"code":code}))
}

// Catalog checks in the locked writer report these two violations via
// rules::describe. Hide the owner's path and use the same code as preview.
pub(super) fn write_error(error: CliError, cli: &GlobalOpts) -> CliError {
    match error {
        CliError::Validation(ref text)
            if text.ends_with(" (anchor_source_conflict)")
                || text.ends_with(" (record_owned_by_other_run)") =>
        {
            Reason::Claim.error(cli)
        }
        other => other,
    }
}
