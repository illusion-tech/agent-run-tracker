//! Machine diagnostics. Only attach static reasons or already public receipt
//! fields, after the command's privacy filter. Human rendering stays separate.
use crate::{CliError, GlobalOpts, Lang, WriteError};
use agent_run_tracker::publish::{Progress, PublishError, Step};
use clap::error::ErrorKind;
use serde_json::{Value, json};
use std::process::ExitCode;

pub(super) const VERSION: u8 = 1;
pub(super) const RETRIES: &[&str] = &[
    "retry",
    "wait",
    "preview",
    "verify_target",
    "authorize",
    "never",
];

fn retry(code: &str) -> &'static str {
    match code {
        "preview_remote_read_failed" => "retry",
        "lock_held"
        | "finalize_unstable"
        | "copilot_hook_no_calls"
        | "run_changed_during_check" => "wait",
        "stale_selection"
        | "checkpoint_replay_required"
        | "checkpoint_source_grew"
        | "preview_changed"
        | "registration_selection_changed"
        | "draft_selection_changed"
        | "member_scope_changed"
        | "publication_scope_changed"
        | "write_conflict" => "preview",
        "merge_authorization_required" | "overwrite_authorization_required" => "authorize",
        "no_active_run"
        | "checkpoint_scope_changed"
        | "checkpoint_run_changed"
        | "checkpoint_source_changed"
        | "checkpoint_source_unreadable"
        | "checkpoint_sources_required"
        | "checkpoint_missing"
        | "checkpoint_unavailable"
        | "active_run_exists"
        | "active_run_mismatch"
        | "active_run_ended"
        | "handoff_pending"
        | "interrupted_start"
        | "run_is_draft"
        | "invalid_draft"
        | "invalid_draft_directory"
        | "draft_deferred"
        | "draft_receipt_failed"
        | "draft_task_link_failed"
        | "draft_receipt_cleanup_failed"
        | "draft_destination_required"
        | "draft_identity_mismatch"
        | "draft_not_found"
        | "draft_not_unlinked"
        | "draft_pending_changed"
        | "draft_record_changed"
        | "draft_release_pending"
        | "draft_target_mismatch"
        | "run_already_ended"
        | "run_status_mismatch"
        | "run_not_ended"
        | "run_not_found"
        | "run_recorded_elsewhere"
        | "run_not_ready"
        | "lock_unverified"
        | "data_repo_required"
        | "data_repo_unavailable"
        | "publish_target_invalid"
        | "missing_member_destination"
        | "member_destination_mismatch"
        | "missing_member_dataset"
        | "member_dataset_changed"
        | "missing_member_endpoint"
        | "unit_branch_tree_mismatch"
        | "base_lookup_failed"
        | "branch_lookup_failed"
        | "fetch_failed"
        | "forge_check_failed"
        | "auto_merge_check_failed"
        | "pr_check_failed"
        | "merge_queue_unknown"
        | "other_base_merge_pending"
        | "push_outcome_unknown"
        | "pr_lookup_failed"
        | "pr_create_outcome_unknown"
        | "pr_not_found_after_create"
        | "pr_head_mismatch"
        | "auto_merge_outcome_unknown"
        | "merge_state_failed"
        | "activation_failed"
        | "pointer_cleanup_failed"
        | "deferred_cleanup_failed"
        | "deferred_run_ended"
        | "deferred_record_conflict"
        | "deferred_source_changed"
        | "deferred_data_repo_mismatch"
        | "deferred_repo_mismatch"
        | "handoff_incomplete"
        | "link_readback_failed"
        | "watch_state_failed"
        | "explicit_target_required" => "verify_target",
        _ => "never",
    }
}

// The old library APIs return strings. Accept only known rule tags, never
// copy an arbitrary suffix (it could be user input) into a machine field.
pub(super) fn rule(message: &str) -> Option<&'static str> {
    // This reader has always put a hint after the tag. Match its entire
    // fixed diagnostic instead of searching arbitrary input for a code.
    if message == agent_run_tracker::adapters::codex::UNSUPPORTED_FORMAT {
        return Some("unsupported_codex_format");
    }
    // The writer and the baseline checker also return bare rule names.
    match message {
        "invalid_run_record" => return Some("invalid_run_record"),
        "run_is_draft" => return Some("run_is_draft"),
        "invalid_draft" => return Some("invalid_draft"),
        "invalid_draft_directory" => return Some("invalid_draft_directory"),
        "draft_identity_mismatch" => return Some("draft_identity_mismatch"),
        "draft_record_changed" => return Some("draft_record_changed"),
        "draft_target_mismatch" => return Some("draft_target_mismatch"),
        "draft_not_unlinked" => return Some("draft_not_unlinked"),
        "missing_member_endpoint" => return Some("missing_member_endpoint"),
        "invalid_session_selector" => return Some("invalid_session_selector"),
        "late_run_registration" => return Some("late_run_registration"),
        "link_record_rewritten" => return Some("link_record_rewritten"),
        _ => {}
    }
    let (_, tag) = message.strip_suffix(')')?.rsplit_once(" (")?;
    [
        "invalid_datasets",
        "dataset_undeclared",
        "datasets_changed",
        "run_file_removed",
        "record_file_removed",
        "run_record_rewritten",
        "layout_differs",
        "late_run_registration",
        "late_root_declaration",
        "unsupported_schema_version",
        "invalid_root_declaration",
        "conflicting_host_binding",
        "unverified_host_selection",
        "work_item_elsewhere",
        "run_without_work_item",
        "run_recorded_elsewhere",
        "pending_units_at_end",
        "work_item_after_end",
        "unregistered_harness",
        "unregistered_runtime",
        "invalid_runtime_version",
        "source_mismatch",
        "data_repo_unavailable",
        "invalid_work_item",
        "record_owned_by_other_run",
        "anchor_source_conflict",
        "redaction",
        "deferred_run_needs_finalize",
        "deferred_record_missing",
        "deferred_record_invalid",
        "deferred_run_outside_cutoff",
        "deferred_data_repo_mismatch",
        "deferred_repo_mismatch",
        "deferred_without_imports",
        "deferred_unsupported_source",
        "deferred_run_ended",
        "deferred_until_before_since",
        "deferred_until_before_written",
        "deferred_import_unbound",
        "deferred_source_changed",
        "deferred_source_unidentified",
        "deferred_record_conflict",
        "finalize_incomplete",
        "finalize_unstable",
        "copilot_hook_no_calls",
        "copilot_session_owner_conflict",
        "copilot_ambiguous_session",
        "uncollected_tail_not_partial",
        "uncollected_tail_unrecorded",
        "uncollected_tail_unconfirmed",
        "uncollected_tail_nothing_pending",
        "uncollected_tail_not_tail",
        "deferred_uncollected_tail",
        "deferred_run_import",
        "conflicting_record",
        "source_anchor_mismatch",
        "copilot_hook_session_mismatch",
        "unsupported_claude_code_log",
        "unsupported_mcode_log",
        "unsupported_session_events",
        "unsupported_engine_version",
        "unsupported_model_call_source",
        "unsupported_opencode_generation",
        "unsupported_opencode_store",
        "unsupported_zcode_store",
        "missing_source_anchor",
        "multiple_source_anchors",
        "missing_engine_version",
        "missing_execution_id",
        "missing_session_id",
        "missing_message_id",
        "missing_response_id",
        "missing_range_timestamp",
        "missing_turn_baseline",
        "invalid_session_event",
        "invalid_opencode_row",
        "invalid_zcode_row",
        "invalid_model_call",
        "invalid_parent_thread",
        "invalid_json",
        "inverted_range",
        "mixed_mcode_records",
        "mixed_transcript_records",
        "mcode_usage_semantics_mismatch",
        "opencode_usage_mismatch",
        "zcode_usage_mismatch",
        "turn_usage_mismatch",
        "ambiguous_usage_overlap",
        "unverified_desktop_tool",
        "conflicting_desktop_tool",
        "invalid_desktop_tool",
        "missing_desktop_tool_identity",
        "missing_desktop_tool",
        "contradicted_usage",
        "duplicate_message_id",
        "duplicate_response_id",
        "duplicate_tool_call_announcement",
        "duplicate_tool_result",
        "incomplete_tail",
        "late_thread_identity",
        "tool_duration_exceeds_span",
        "unconnected_pages",
        "unpaired_model_call",
        "invalid_copilot_chat_span",
        "invalid_copilot_otel_json",
        "invalid_copilot_otel_span",
        "invalid_copilot_session_json",
        "copilot_content_capture",
        "copilot_duplicate_response_id",
        "copilot_duplicate_span_id",
        "copilot_missing_chat",
        "copilot_missing_source_session",
        "copilot_missing_tool_call_id",
        "copilot_missing_tool_name",
        "copilot_missing_usage_record",
        "copilot_multiple_source_sessions",
        "copilot_no_final_chat",
        "copilot_primary_conflict",
        "copilot_primary_missing",
        "copilot_reconciliation_field_conflict",
        "copilot_retired_key_scheme",
        "copilot_secondary_primary_mismatch",
        "copilot_secondary_unmatched_call",
        "copilot_tool_request_conflict",
        "copilot_tool_source_session_mismatch",
        "copilot_unverified_invocation",
        "copilot_unverified_tool_invocation",
        "copilot_unverified_usage_identity",
        "copilot_usage_sequence_gap",
        "invalid_run_id",
    ]
    .into_iter()
    .find(|&known| known == tag)
}

impl CliError {
    // Reading existing records through the store is a runtime operation.
    // Only these known record errors can also occur when appending to a Run.
    pub(super) fn projection(message: String) -> Self {
        match rule(&message) {
            Some(
                code @ ("unsupported_schema_version"
                | "invalid_root_declaration"
                | "conflicting_host_binding"
                | "invalid_draft"
                | "invalid_draft_directory"
                | "draft_identity_mismatch"
                | "draft_record_changed"
                | "draft_target_mismatch"
                | "draft_not_unlinked"
                | "missing_member_endpoint"
                | "late_run_registration"),
            ) => Self::Runtime(message).coded(code),
            _ => Self::Runtime(message),
        }
    }

    pub(super) fn invalid_run_id(message: String) -> Self {
        Self::Validation(message).coded("invalid_run_id")
    }

    pub(super) fn invalid_month(message: String) -> Self {
        Self::Validation(message).coded("invalid_year_month")
    }

    pub(super) fn invalid_work_item(message: String) -> Self {
        Self::Validation(message).coded("invalid_work_item")
    }

    fn parts(self) -> (WriteError, Value) {
        match self {
            Self::Runtime(message) => (WriteError::Runtime(message), json!({})),
            Self::Validation(message) => (WriteError::Validation(message), json!({})),
            Self::Detailed(error, fields) => (error, fields),
            Self::Links(code) => {
                let error = match code {
                    "read_failed" | "write_conflict" | "lock_held" | "lock_unverified" => {
                        WriteError::Runtime(code.into())
                    }
                    _ => WriteError::Validation(code.into()),
                };
                (error, json!({"code":code}))
            }
        }
    }

    pub(super) fn details(self, extra: Value) -> Self {
        let (error, mut fields) = self.parts();
        if let (Some(map), Value::Object(extra)) = (fields.as_object_mut(), extra) {
            map.extend(extra);
        }
        Self::Detailed(error, fields)
    }

    pub(super) fn coded(self, code: &'static str) -> Self {
        self.details(json!({"code":code}))
    }

    pub(super) fn partial(self, code: &'static str, steps: Value) -> Self {
        self.details(json!({"code":code, "outcome":"partial", "steps":steps}))
    }

    pub(super) fn checkpoint_failed(self, report: &crate::CommitReport) -> Self {
        self.details(json!({
            "outcome":"partial",
            "events_written":report.written,
            "events_skipped_duplicate":report.skipped_duplicates,
            "steps":{"records":if report.written == 0 {"already_done"} else {"completed"},
                     "checkpoint":"failed"}
        }))
    }

    pub(super) fn target_failure(
        self,
        index: usize,
        total: usize,
        written: usize,
        duplicates: usize,
    ) -> Self {
        if index == 0 {
            return self;
        }
        let (error, mut fields) = self.parts();
        fields["outcome"] = json!("partial");
        // Earlier targets are known, but their subtotal is not a batch
        // total when we could not verify the failed append.
        if fields["steps"]["records"] != "unknown" {
            fields["events_written"] =
                json!(written as u64 + fields["events_written"].as_u64().unwrap_or(0));
            fields["events_skipped_duplicate"] =
                json!(duplicates as u64 + fields["events_skipped_duplicate"].as_u64().unwrap_or(0));
        }
        fields["steps"]["targets"] = json!({
            "completed":index, "failed_index":index, "not_started":total-index-1
        });
        Self::Detailed(error, fields)
    }

    pub(super) fn publication(err: PublishError, progress: &Progress) -> Self {
        let mut fields = err.report.map_or_else(|| json!({}), |r| json!(r));
        if let Some(code) = progress.code {
            fields["code"] = json!(code);
        }
        fields["steps"] = json!(progress);
        if let Some((branch, commit)) = &progress.attempted_push {
            // There was no boolean receipt on push failure in older versions.
            fields["branch"] = json!(branch);
            fields["attempted_commit"] = json!(commit);
            fields["outcome"] = json!("unknown");
        } else if progress.push == Step::Completed
            || progress.pr_create == Step::Completed
            || progress.auto_merge == Step::Completed
        {
            fields["outcome"] = json!("partial");
        } else if [
            progress.pr_create,
            progress.auto_merge,
            progress.local_commit,
            progress.fetch_base,
            progress.fetch_branch,
        ]
        .contains(&Step::Unknown)
        {
            fields["outcome"] = json!("unknown");
        }
        Self::Detailed(err.error, fields)
    }

    pub(super) fn emit(self, lang: Lang, json_mode: bool) -> ExitCode {
        let (error, fields) = self.parts();
        let (kind, key, exit) = match error {
            WriteError::Validation(_) => ("validation", "validation-error", 2),
            WriteError::Runtime(_) => ("runtime", "error", 1),
        };
        if json_mode {
            let fallback = match &error {
                WriteError::Validation(msg) => rule(msg).unwrap_or("validation_failed"),
                WriteError::Runtime(msg) => {
                    agent_run_tracker::fs_atomic::lock_code(msg).unwrap_or("runtime_error")
                }
            };
            emit_json(fields, kind, "execute", fallback, error.message());
        } else {
            let detail = if fields.get("search_complete").is_some()
                && let Some(status) = fields["status"].as_str()
            {
                msg!(
                    lang,
                    "operation-failed",
                    code = status,
                    hint = lang.text("check-selection")
                )
            } else {
                lang.diagnostic(error.message())
            };
            eprintln!("{}: {detail}", lang.text(key));
        }
        ExitCode::from(exit)
    }
}

pub(super) fn parse(err: &clap::Error, message: &str, ingest: bool) -> ExitCode {
    let code = match err.kind() {
        ErrorKind::UnknownArgument => "unknown_argument",
        ErrorKind::InvalidSubcommand => "invalid_subcommand",
        ErrorKind::MissingSubcommand | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            "missing_subcommand"
        }
        ErrorKind::MissingRequiredArgument => "missing_argument",
        ErrorKind::ArgumentConflict => "argument_conflict",
        ErrorKind::InvalidValue | ErrorKind::ValueValidation | ErrorKind::InvalidUtf8 => {
            "invalid_value"
        }
        ErrorKind::TooFewValues | ErrorKind::TooManyValues | ErrorKind::WrongNumberOfValues => {
            "argument_count"
        }
        _ => "invalid_arguments",
    };
    let fields = if ingest {
        json!({"status":"invalid_arguments"})
    } else {
        json!({})
    };
    emit_json(fields, "validation", "parse", code, message);
    ExitCode::from(2)
}

fn emit_json(mut fields: Value, kind: &str, phase: &str, fallback: &str, message: &str) {
    let code = fields["code"].as_str().unwrap_or(fallback);
    let next = if fields["outcome"] == "partial" || fields["outcome"] == "unknown" {
        "verify_target"
    } else {
        retry(code)
    };
    fields["code"] = json!(code);
    fields["diagnostic_version"] = json!(VERSION);
    fields["ok"] = json!(false);
    fields["kind"] = json!(kind);
    fields["phase"] = json!(phase);
    fields["error"] = json!(message);
    fields["retry"] = json!(next);
    if fields.get("outcome").is_none() {
        fields["outcome"] = json!("failed");
    }
    if fields.get("steps").is_none() {
        fields["steps"] = json!({});
    }
    eprintln!("{fields}");
}

impl GlobalOpts {
    pub(super) fn watch_warning(&self, code: &'static str, count: usize, message: String) {
        if self.json {
            eprintln!(
                "{}",
                json!({"diagnostic_version":VERSION,"warning":code,"count":count,"message":message})
            );
        } else {
            eprintln!("{message}");
        }
    }

    pub(super) fn warning(&self, code: &'static str, message: String) {
        if self.json {
            eprintln!("{}", json!({"diagnostic_version":VERSION,"warning":code}));
        } else {
            eprintln!("{message}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checkpoint_failure_counts_each_durable_target_once() {
        let failure = |written| {
            CliError::Validation("checkpoint".into())
                .coded("checkpoint_unavailable")
                .checkpoint_failed(&crate::CommitReport {
                    path: "private".into(),
                    created: false,
                    written,
                    skipped_duplicates: 2,
                })
        };
        let (_, single) = failure(150).target_failure(0, 1, 0, 0).parts();
        assert_eq!(single["outcome"], "partial");
        assert_eq!(single["events_written"], 150);
        assert_eq!(
            single["steps"],
            json!({"records":"completed","checkpoint":"failed"})
        );
        let (_, multi) = failure(150).target_failure(1, 2, 25, 1).parts();
        assert_eq!(multi["code"], "checkpoint_unavailable");
        assert_eq!(multi["events_written"], 175);
        assert_eq!(multi["events_skipped_duplicate"], 3);
        assert_eq!(multi["steps"]["records"], "completed");
        assert_eq!(multi["steps"]["checkpoint"], "failed");
        assert_eq!(multi["steps"]["targets"]["failed_index"], 1);
        let (_, duplicate) = failure(0).parts();
        assert_eq!(duplicate["steps"]["records"], "already_done");
        assert_eq!(duplicate["events_written"], 0);
    }

    #[test]
    fn a_library_message_cannot_supply_its_own_code_or_retry_instruction() {
        for tag in [
            "private_id",
            "preview_remote_read_failed",
            "merge_authorization_required",
        ] {
            assert_eq!(rule(&format!("untrusted ({tag})")), None);
        }
        assert_eq!(rule("log (unsupported_codex_format) with a hint"), None);
        assert_eq!(
            rule("log (missing_source_anchor)"),
            Some("missing_source_anchor")
        );
    }
}
