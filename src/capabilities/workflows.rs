//! Offline routes for a single source. A reader can have several routes with
//! different evidence and version gates, even for the same workflow.
use super::{Source, T3};
use crate::{CliError, GlobalOpts, Lang, hosted, run_defer};
use agent_run_tracker::{
    adapters::{claude_events, claude_otlp, claude_transcript, opencode, zcode},
    codex_meter,
    copilot::{COPILOT_OTEL, COPILOT_SESSION_JOURNAL},
    deferred,
    identity::{
        ANTIGRAVITY, CLAUDE_EVENTS, CLAUDE_OTLP, CLAUDE_TRANSCRIPT, CODEX_CLI, CODEX_DESKTOP,
        MCODE_SESSION, OPENCODE_SESSION, ZCODE_SESSION,
    },
    observations::CODEX_HISTORY_VERSIONS,
    schema::{engine_version, format_engine_version},
};
use clap::ValueEnum;
use serde::Serialize;

#[derive(clap::Args)]
pub(crate) struct Query {
    #[arg(long, value_enum)]
    workflow: Option<Workflow>,
    #[arg(long)]
    pub(super) native_version: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, ValueEnum)]
#[serde(rename_all = "kebab-case")]
enum Workflow {
    NativeChild,
    InheritedHistory,
    HostDelegation,
    EngineSwitch,
    Compaction,
    IncrementalReplay,
    Checkpoint,
    Defer,
}

#[derive(Clone, Copy, Debug, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
enum Status {
    RequiresEvidence,
    CheckInput,
    PreviewOnly,
    Unsupported,
    Undeclared,
}

#[derive(Serialize)]
pub(super) struct Route {
    workflow: Workflow,
    status: Status,
    via: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    preview_adapter: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    schema_version: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_versions: Option<String>,
    native_version_match: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    first_observed: Option<String>,
    requires: Vec<&'static str>,
    limits: Vec<&'static str>,
}

impl Query {
    pub(super) fn validate(
        &self,
        harness: &str,
        runtime: Option<&str>,
        opts: &GlobalOpts,
    ) -> Result<(), CliError> {
        if let Some(version) = &self.native_version
            && (engine_version(version).is_none() || (harness == T3 && runtime.is_none()))
        {
            return Err(CliError::Validation(opts.error_text(
                "workflow-version-error",
                "invalid_native_version_query",
            )));
        }
        Ok(())
    }

    pub(super) fn selected(&self) -> bool {
        self.workflow.is_some() || self.native_version.is_some()
    }

    pub(super) fn routes(&self, harness: &str, source: &Source) -> Vec<Route> {
        let mut routes = Vec::new();
        for &workflow in Workflow::value_variants() {
            if self.workflow.is_some_and(|w| w != workflow) {
                continue;
            }
            let mut add = |method: Method, requires: &[&'static str], limits: &[&'static str]| {
                routes.push(method.describe(
                    workflow,
                    source,
                    self.native_version.as_deref(),
                    requires,
                    limits,
                ));
            };
            use Method::*;
            use Workflow::*;
            match (workflow, harness == T3, source.source) {
                (Checkpoint, false, CODEX_DESKTOP) => add(
                    Direct,
                    &[
                        "checkpoint_scope",
                        "same_range",
                        "fresh_selection",
                        "verify_sources",
                    ],
                    &["closed_turns"],
                ),
                (Checkpoint, true, CODEX_DESKTOP | ANTIGRAVITY | CLAUDE_TRANSCRIPT) => add(
                    Timeline,
                    &[
                        "checkpoint_scope",
                        "checkpoint_owners",
                        "launch_items",
                        "same_targets",
                        "fresh_selection",
                        "verify_sources",
                    ],
                    if source.source == CODEX_DESKTOP {
                        &["closed_turns"]
                    } else {
                        &["progress_only"]
                    },
                ),
                (Checkpoint, _, _) => add(Unsupported, &[], &["no_checkpoint"]),
                (Defer, false, CLAUDE_TRANSCRIPT) if source.adapter == run_defer::READER => {
                    add(
                        Deferred,
                        &[
                            "active_transcript_only",
                            "linked_work_item",
                            "bound_imports",
                            "stable_cutoff",
                        ],
                        &["finalize_after_stop"],
                    );
                }
                (Defer, _, _) => add(Unsupported, &[], &["direct_transcript_only"]),
                (HostDelegation | EngineSwitch, false, _) => add(Unsupported, &[], &["t3_only"]),
                (InheritedHistory, true, CODEX_DESKTOP) => {
                    add(
                        Launch,
                        &[
                            "native_delegation",
                            "numbered_responses",
                            "both_headers",
                            "subagent_history_start_ordinal",
                        ],
                        &["first_level", "child_only"],
                    );
                }
                (InheritedHistory, false, CODEX_CLI | CODEX_DESKTOP) => {
                    add(Unsupported, &[], &["guarded_history_only"]);
                }
                (NativeChild, true, CODEX_DESKTOP) => {
                    add(
                        Launch,
                        &["native_delegation", "numbered_responses"],
                        &["first_level", "single_header"],
                    );
                    add(
                        Revert,
                        &["native_delegation", "numbered_responses", "revert_history"],
                        &["first_level", "single_header"],
                    );
                }
                (HostDelegation, true, CODEX_DESKTOP) => {
                    add(
                        Launch,
                        &["delegation", "numbered_responses"],
                        &["distinct_host_threads"],
                    );
                    add(
                        Revert,
                        &["delegation", "numbered_responses", "revert_history"],
                        &["distinct_host_threads"],
                    );
                }
                (HostDelegation, true, ANTIGRAVITY) => {
                    add(
                        Launch,
                        &["delegation", "planner_steps", "terminal_status"],
                        &["distinct_host_threads"],
                    );
                    add(
                        Planner,
                        &["delegation", "planner_steps"],
                        &["distinct_host_threads"],
                    );
                }
                (NativeChild, true, ANTIGRAVITY | CLAUDE_TRANSCRIPT) => {
                    add(Inspect, &["child_file"], &["no_native_delegation"])
                }
                (HostDelegation, true, CLAUDE_TRANSCRIPT) => {
                    add(
                        Timeline,
                        &["launch_items", "timeline_delegation", "own_run_with_parent"],
                        &["distinct_host_threads", "claude_launches_only"],
                    );
                }
                (Compaction, true, CLAUDE_TRANSCRIPT) => {
                    add(
                        Timeline,
                        &[
                            "launch_items",
                            "compaction_file_index",
                            "enclosed_answered_calls",
                        ],
                        &["no_file_guarantee", "missing_compactions"],
                    );
                }
                (EngineSwitch, true, CODEX_DESKTOP | ANTIGRAVITY | CLAUDE_TRANSCRIPT) => {
                    add(
                        Timeline,
                        &["launch_items", "run_per_segment"],
                        &["no_delegation"],
                    );
                }
                (IncrementalReplay, true, CODEX_DESKTOP | ANTIGRAVITY | CLAUDE_TRANSCRIPT) => {
                    add(
                        Timeline,
                        &["launch_items", "same_targets", "fresh_selection"],
                        &["manual_batches"],
                    );
                    if source.source == CODEX_DESKTOP {
                        add(
                            Turn,
                            &["completed_item", "same_targets", "fresh_selection"],
                            &["active_prefix"],
                        );
                    }
                    if source.source != CLAUDE_TRANSCRIPT {
                        add(
                            Launch,
                            &["same_launch", "fresh_selection"],
                            &["manual_batches"],
                        );
                        if source.source == CODEX_DESKTOP {
                            add(
                                Revert,
                                &["same_launch", "revert_history", "fresh_selection"],
                                &["manual_batches"],
                            );
                        } else {
                            add(
                                Planner,
                                &["same_launch", "fresh_selection"],
                                &["manual_batches"],
                            );
                        }
                    }
                }
                (Compaction, true, CODEX_DESKTOP) => {
                    add(
                        Turn,
                        &["completed_item", "compaction_response"],
                        &["marker_only"],
                    );
                    add(
                        Timeline,
                        &["launch_items", "compaction_response"],
                        &["marker_only"],
                    );
                    // Only a v1 child with inherited history can carry an unmatched
                    // marker on its launch evidence. Other launches must match every row.
                    add(
                        Launch,
                        &["numbered_responses", "compaction_response"],
                        &["single_header_requires_response", "inherited_marker_gap"],
                    );
                    add(
                        Revert,
                        &[
                            "numbered_responses",
                            "revert_history",
                            "compaction_response",
                        ],
                        &["unmatched_marker_rejected"],
                    );
                }
                (NativeChild, false, CODEX_DESKTOP) => add(
                    Direct,
                    &["child_thread"],
                    &["single_header", "no_delegation"],
                ),
                (NativeChild, false, CODEX_CLI) => {
                    add(Unsupported, &[], &["stdout_no_child_link", "root_only"])
                }
                (NativeChild, false, CLAUDE_TRANSCRIPT | ANTIGRAVITY) => {
                    add(Direct, &["child_file"], &["no_delegation"])
                }
                (NativeChild, false, CLAUDE_OTLP | CLAUDE_EVENTS) => {
                    add(Direct, &["session_tree"], &["tree_scope"])
                }
                (NativeChild, false, ZCODE_SESSION | OPENCODE_SESSION) => {
                    add(Direct, &["child_session"], &["no_delegation"])
                }
                (NativeChild, false, COPILOT_OTEL) => {
                    add(Direct, &["invocation_tree"], &["one_session"])
                }
                (InheritedHistory, false, CLAUDE_TRANSCRIPT) => {
                    add(Direct, &["own_range"], &["exclude_copies"])
                }
                (InheritedHistory, false, OPENCODE_SESSION) => {
                    add(Direct, &["fork_session"], &["skip_copies"])
                }
                (InheritedHistory, false, MCODE_SESSION) => add(
                    Direct,
                    &["stable_response_ids", "separate_run_own_range"],
                    &[
                        "same_run_dedup_only",
                        "unverified_range_gap",
                        "no_delegation",
                    ],
                ),
                (Compaction, false, CLAUDE_TRANSCRIPT) => add(
                    Direct,
                    &["compaction_file", "sent_and_came"],
                    &["no_file_guarantee"],
                ),
                (Compaction, false, CLAUDE_OTLP) => {
                    add(Direct, &["api_request"], &["unclassified_requests"])
                }
                (Compaction, false, COPILOT_OTEL) => add(
                    Direct,
                    &["chat_span"],
                    &["unclassified_requests", "one_session", "diagnostic_preview"],
                ),
                (Compaction, false, CODEX_DESKTOP) => {
                    add(Direct, &["compaction_response"], &["marker_only"])
                }
                (Compaction, false, CODEX_CLI) => add(
                    Meter,
                    &["verified_process", "compaction_response"],
                    &["root_only", "stdout_insufficient"],
                ),
                (Compaction, false, ZCODE_SESSION) => add(Direct, &["compact_request"], &[]),
                (Compaction, false, OPENCODE_SESSION | MCODE_SESSION | CLAUDE_EVENTS) => {
                    add(Unsupported, &[], &["no_separate_request"])
                }
                (IncrementalReplay, false, COPILOT_SESSION_JOURNAL) => {
                    add(Inspect, &[], &["journal_only"])
                }
                (IncrementalReplay, false, COPILOT_OTEL) => {
                    add(Direct, &["same_session"], &["one_session"])
                }
                (IncrementalReplay, false, CODEX_CLI) => {
                    add(Direct, &["same_execution"], &["whole_file"]);
                    add(
                        Meter,
                        &[
                            "verified_process",
                            "same_launch",
                            "same_primary_source",
                            "fresh_selection",
                        ],
                        &["root_only", "manual_batches"],
                    );
                }
                (
                    IncrementalReplay,
                    false,
                    CODEX_DESKTOP | ANTIGRAVITY | CLAUDE_TRANSCRIPT | CLAUDE_OTLP | CLAUDE_EVENTS
                    | MCODE_SESSION | ZCODE_SESSION | OPENCODE_SESSION,
                ) => add(Direct, &["same_range"], &["manual_batches"]),
                _ => add(Undeclared, &[], &[]),
            }
        }
        routes
    }

    pub(super) fn print(&self, harness: &str, sources: &[&Source], lang: Lang) {
        if let Some(version) = &self.native_version {
            lang.field("workflow-native", 0, version);
        }
        for source in sources {
            if harness == T3
                && let Some(runtime) = source.runtime()
            {
                lang.field("runtime", 0, runtime);
            }
            println!("{}", source.source);
            for route in self.routes(harness, source) {
                let workflow = route.workflow.to_possible_value().expect("public workflow");
                let status = route.status.to_possible_value().expect("public status");
                let label = lang.text(&format!("workflow-{}", status.get_name()));
                let version = route
                    .schema_version
                    .map_or_else(String::new, |v| format!(" v{v}"));
                println!(
                    "  {} · {}{version} · {label}",
                    workflow.get_name(),
                    route.via
                );
                if let Some(range) = route.native_versions {
                    lang.field("workflow-versions", 0, range);
                }
                if route.native_version_match == Some(false) {
                    println!("    {}", lang.text("wf-native-version-mismatch"));
                    continue;
                }
                if let Some(version) = route.first_observed {
                    lang.field("workflow-observed", 0, version);
                }
                if let Some(adapter) = route.preview_adapter {
                    println!("    art ingest inspect {adapter} --file <FILE>");
                }
                for code in route.requires.iter().chain(&route.limits) {
                    println!(
                        "    {}",
                        lang.text(&format!("wf-{}", code.replace('_', "-")))
                    );
                }
            }
        }
        println!("{}", lang.text("workflow-offline"));
    }
}

// Only these methods can supply a private evidence version. In particular,
// a numbered turn and a launch share a reader but have different gates.
#[derive(Clone, Copy)]
enum Method {
    Direct,
    Inspect,
    Launch,
    Revert,
    Planner,
    Turn,
    Timeline,
    Meter,
    Deferred,
    Unsupported,
    Undeclared,
}

impl Method {
    fn describe(
        self,
        workflow: Workflow,
        source: &Source,
        version: Option<&str>,
        requires: &[&'static str],
        limits: &[&'static str],
    ) -> Route {
        use Status::*;
        let (status, via, schema_version) = match self {
            Self::Direct => (CheckInput, "direct", None),
            Self::Inspect => (PreviewOnly, "inspect", None),
            Self::Launch => (RequiresEvidence, "launch", Some(hosted::LAUNCH)),
            Self::Planner => (RequiresEvidence, "launch", Some(hosted::PLANNER_LAUNCH)),
            Self::Revert => (RequiresEvidence, "launch", Some(hosted::REVERT_LAUNCH)),
            Self::Turn => (RequiresEvidence, "turn", Some(hosted::turn::SCHEMA_VERSION)),
            Self::Timeline => (
                RequiresEvidence,
                "timeline",
                Some(hosted::timeline::SCHEMA_VERSION),
            ),
            Self::Meter => (
                RequiresEvidence,
                "process_meter",
                Some(hosted::meter::SCHEMA_VERSION),
            ),
            Self::Deferred => (RequiresEvidence, "defer", Some(deferred::SCHEMA_VERSION)),
            Self::Unsupported => (Unsupported, "none", None),
            Self::Undeclared => (Undeclared, "none", None),
        };
        let mut route = Route {
            workflow,
            status,
            via,
            schema_version,
            preview_adapter: matches!(self, Self::Inspect).then_some(source.adapter),
            native_versions: None,
            native_version_match: None,
            first_observed: None,
            requires: requires.to_vec(),
            limits: limits.to_vec(),
        };
        if matches!(self, Self::Turn | Self::Timeline) {
            route.requires.push("encoded_launch_id");
            route.limits.push("no_delegate_root");
        }
        if matches!(self, Self::Timeline) {
            match source.source {
                CODEX_DESKTOP => route.requires.push("completed_item"),
                CLAUDE_TRANSCRIPT => route.limits.push("no_native_children"),
                ANTIGRAVITY => route.requires.push("planner_link"),
                _ => unreachable!("only T3 readers have timelines"),
            }
        }
        self.check_version(&mut route, source.source, version);
        route
    }

    fn check_version(self, route: &mut Route, source: &str, version: Option<&str>) {
        if matches!(self, Self::Unsupported | Self::Undeclared) {
            return;
        }
        // The first observed compaction file is not a parser minimum.
        if source == CLAUDE_TRANSCRIPT && route.workflow == Workflow::Compaction {
            route.first_observed = Some(format_engine_version(
                claude_transcript::COMPACTION_LOG_SINCE,
            ));
        }
        let (range, matches) = match (source, self) {
            (CODEX_DESKTOP, Self::Turn | Self::Timeline) => (
                hosted::turn::NUMBERED_VERSIONS.to_owned(),
                version.is_none_or(hosted::turn::numbered_version),
            ),
            (CODEX_DESKTOP, Self::Revert) => (
                CODEX_HISTORY_VERSIONS.join(","),
                version.is_none_or(|v| CODEX_HISTORY_VERSIONS.contains(&v)),
            ),
            (CODEX_CLI, Self::Meter) => (
                codex_meter::VERSION.to_owned(),
                version.is_none_or(|v| v == codex_meter::VERSION),
            ),
            _ => {
                let min = match source {
                    CLAUDE_TRANSCRIPT => claude_transcript::MIN_ENGINE,
                    CLAUDE_OTLP => claude_otlp::MIN_ENGINE,
                    CLAUDE_EVENTS => claude_events::MIN_ENGINE,
                    OPENCODE_SESSION => opencode::MIN_ENGINE,
                    ZCODE_SESSION => zcode::MIN_ENGINE,
                    _ => return,
                };
                (
                    format!(">={}", format_engine_version(min)),
                    version.and_then(engine_version).is_none_or(|v| v >= min),
                )
            }
        };
        route.native_versions = Some(range);
        route.native_version_match = version.map(|_| matches);
        if !matches {
            route.status = Status::Unsupported;
            route.preview_adapter = None;
            route.limits.push("native_version_mismatch");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_codes_have_terminal_guidance_for_every_reader() {
        let query = Query {
            workflow: None,
            native_version: Some("0.0.0".into()),
        };
        for source in super::super::SOURCES {
            for harness in source.harnesses {
                let routes = query.routes(harness, source);
                for &name in Workflow::value_variants() {
                    assert!(
                        routes.iter().any(|r| r.workflow == name),
                        "{harness} {name:?}"
                    );
                }
                for row in routes {
                    for code in row.requires.iter().chain(&row.limits) {
                        let key = format!("wf-{}", code.replace('_', "-"));
                        assert!(Lang::En.has(&key) && Lang::Zh.has(&key), "{key}");
                    }
                }
            }
        }
    }
}
