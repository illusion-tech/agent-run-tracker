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
        | "preview_changed"
        | "registration_selection_changed"
        | "member_scope_changed"
        | "publication_scope_changed"
        | "write_conflict" => "preview",
        "merge_authorization_required" | "overwrite_authorization_required" => "authorize",
        "no_active_run"
        | "active_run_exists"
        | "active_run_mismatch"
        | "active_run_ended"
        | "handoff_pending"
        | "run_already_ended"
        | "run_status_mismatch"
        | "run_not_ended"
        | "run_not_found"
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
        "invalid_session_selector" => return Some("invalid_session_selector"),
        "late_run_registration" => return Some("late_run_registration"),
        "link_record_rewritten" => return Some("link_record_rewritten"),
        _ => {}
    }
    let (_, tag) = message.strip_suffix(')')?.rsplit_once(" (")?;
    [
        "invalid_datasets",
        "dataset_undeclared",
        "work_item_elsewhere",
        "run_without_work_item",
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
        "finalize_incomplete",
        "finalize_unstable",
        "copilot_hook_no_calls",
        "copilot_session_owner_conflict",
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
        "copilot_missing_chat",
        "copilot_multiple_source_sessions",
        "invalid_run_id",
    ]
    .into_iter()
    .find(|&known| known == tag)
}

impl CliError {
    pub(super) fn invalid_run_id(message: String) -> Self {
        Self::Validation(message).coded("invalid_run_id")
    }

    pub(super) fn invalid_month(message: String) -> Self {
        Self::Validation(message).coded("invalid_year_month")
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
