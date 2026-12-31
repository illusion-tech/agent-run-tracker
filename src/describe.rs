//! Introspection of the same clap tree used by the dispatcher. clap exposes
//! groups and conflicts, but has no getters for requires or required_unless.
//! Install those constraints and their descriptors in one builder call.
use std::any::TypeId;
use std::path::PathBuf;

use crate::{Cli, CliAdapterKind, CliError, Lang, diagnostic};
use clap::{Arg, ArgAction, Command, CommandFactory, ValueEnum};
use serde_json::{Value, json};

#[derive(Debug, Clone)]
enum Dependency {
    Requires(&'static [&'static str]),
    Unless(&'static str),
}

impl clap::builder::ArgExt for Dependency {}

pub(super) trait Relations {
    fn needs(self, ids: &'static [&'static str]) -> Self;
    fn unless(self, id: &'static str) -> Self;
}

impl Relations for Arg {
    fn needs(self, ids: &'static [&'static str]) -> Self {
        self.requires_all(ids.iter().copied())
            .add(Dependency::Requires(ids))
    }

    fn unless(self, id: &'static str) -> Self {
        self.required_unless_present(id).add(Dependency::Unless(id))
    }
}

// Only behavior beyond clap belongs here. Keep the associations on the
// actual leaf variants, so there is no second tree of commands or options.
#[derive(Debug, Clone, Copy)]
pub(super) enum Access {
    Offline,
    ReadConfig,
    Config,
    ReadRun,
    Readiness,
    Checkpoints,
    Drafts,
    Release,
    Resume,
    Preflight,
    Run,
    LinkCommit,
    Restore,
    Start,
    End,
    Clear,
    List,
    Defer,
    Finalize,
    Register,
    Handoff,
    Source,
    Inspect,
    Reconcile,
    Import,
    Evidence,
    Timeline,
    Watch,
    Hooks,
    Links,
    Sync,
    SyncGit,
    Cache,
    Report,
    TaskReport,
    Compare,
    Doctor,
    Validate,
    Publish,
}

impl Access {
    fn effects(self) -> Value {
        use Access::*;
        let (reads, writes): (&[&str], &[&str]) = match self {
            Offline => (&[], &[]),
            ReadConfig => (&["config"], &[]),
            Config => (&["config", "records"], &["config"]),
            ReadRun | Drafts => (&["config", "worktree", "records", "local_state"], &[]),
            Readiness => (
                &["config", "worktree", "records", "local_state", "sources"],
                &[],
            ),
            Checkpoints => (&["config", "records", "local_state"], &[]),
            Preflight => (
                &["config", "worktree", "records", "local_state", "git"],
                &[],
            ),
            Run => (
                &["config", "worktree", "records"],
                &["records", "local_state"],
            ),
            LinkCommit => (
                &["config", "worktree", "records", "git"],
                &["records", "local_state", "git_objects"],
            ),
            Restore => (&["config", "records"], &["records", "local_state"]),
            Start => (
                &["config", "worktree", "records", "git"],
                &["records", "pointer", "local_state", "git_objects"],
            ),
            End => (
                &["config", "worktree", "records", "local_state", "sources"],
                &["records", "pointer", "local_state"],
            ),
            Resume => (
                &["config", "worktree", "records", "local_state"],
                &["records", "pointer", "local_state"],
            ),
            Clear | Release => (
                &["config", "worktree", "records", "local_state"],
                &["pointer", "local_state"],
            ),
            Defer => (
                &["config", "worktree", "records", "sources", "local_state"],
                &["pointer", "local_state"],
            ),
            Finalize => (
                &["config", "worktree", "records", "sources", "local_state"],
                &["records", "local_state"],
            ),
            Register => (
                &["config", "worktree", "records", "sources", "git"],
                &["records", "local_state"],
            ),
            Handoff => (
                &[
                    "config",
                    "worktree",
                    "records",
                    "sources",
                    "local_state",
                    "git",
                ],
                &["records", "pointer", "local_state"],
            ),
            Source => (&["sources"], &[]),
            Inspect => (&["sources", "records", "worktree", "local_state"], &[]),
            Reconcile => (&["config", "records", "sources"], &["local_state"]),
            Import | Watch => (
                &["config", "worktree", "records", "sources", "local_state"],
                &["records", "local_state"],
            ),
            Evidence => (&["records", "sources"], &["records", "local_state"]),
            Timeline => (
                &["records", "sources", "worktree", "local_state"],
                &["records", "local_state"],
            ),
            Hooks => (&["config", "worktree"], &["hooks"]),
            Links => (&["config", "records", "sources"], &["links", "local_state"]),
            Sync => (&["config", "records"], &["records"]),
            SyncGit => (
                &["config", "records", "git"],
                &["records", "git_objects", "local_state"],
            ),
            Cache => (&["config", "records"], &["cache"]),
            Report | TaskReport | List => (
                &["config", "records", "local_state"],
                &["cache", "local_state"],
            ),
            Compare => (&["config", "records", "sources"], &["cache"]),
            Doctor => (
                &["config", "records", "local_state", "git"],
                &["cache", "local_state", "git_objects"],
            ),
            Validate => (&["config", "records", "git"], &["git_objects"]),
            Publish => (
                &["config", "records", "git"],
                &["git", "remote_branch", "pull_request", "auto_merge"],
            ),
        };
        // Describe the maximum effects without inspecting the caller's clone.
        // Git may contact a remote and store missing objects locally.
        let network = match self {
            SyncGit | Validate | Start | LinkCommit | Doctor => "read",
            Publish => "read_write",
            _ => "none",
        };
        let mut effects = json!({"reads":reads, "writes":writes, "network":network});
        match self {
            Register | Handoff | Evidence | Timeline | Release | Resume => {
                effects["writes_if"] = json!({"present":"expect_selection"})
            }
            Links => effects["writes_if"] = json!({"absent":"dry_run"}),
            Hooks => effects["writes_if"] = json!({"absent":"print"}),
            // Without a chosen cache, these keep one in the local state. The
            // pin check of the doctor is independent of either.
            Report | TaskReport | List => {
                effects["without_db"] = json!({"writes":["local_state"]});
            }
            Doctor => {
                effects["without_db"] = json!({"writes":["local_state","git_objects"]});
            }
            Compare => effects["writes_if"] = json!({"configured":"db"}),
            LinkCommit => {
                // The default reads HEAD. Only an explicit OID is peeled to a commit.
                effects["without_oid"] =
                    json!({"writes":["records","local_state"], "network":"none"});
            }
            Validate => {
                effects["without_base"] =
                    json!({"reads":["config","records"], "writes":[], "network":"none"});
            }
            Publish => {
                effects["writes_if"] = json!({"absent":"dry_run"});
                effects["dry_run"] = json!({"network":"read", "writes":[]});
            }
            _ => {}
        }
        if matches!(self, Timeline) {
            effects["plan"] = json!({"reads":["sources"], "writes":[], "network":"none"});
        }
        effects
    }
}

#[derive(Debug, Clone)]
pub(super) struct Contract {
    access: Access,
    // Build the result shape only for the selected command.
    shape: fn() -> Value,
}

impl clap::builder::CommandExt for Contract {}

impl Contract {
    pub(super) fn new(access: Access, shape: fn() -> Value) -> Self {
        Self { access, shape }
    }

    fn result(&self) -> Value {
        let format = match self.access {
            Access::Watch => "json_lines",
            _ => "object",
        };
        json!({"format":format,"fields":(self.shape)()})
    }
}

macro_rules! receipt {
    ($access:ident; $($name:ident: $kind:ident),+ $(,)?) => {
        crate::describe::Contract::new(crate::describe::Access::$access, || {
            serde_json::json!({$( (stringify!($name)): stringify!($kind)),+})
        })
    };
}

pub(super) fn import() -> Contract {
    receipt!(Import; ok: boolean, run_id: string, adapter: string, producer_id: string,
        events_written: integer, events_skipped_duplicate: integer)
}

pub(super) fn draft(access: Access) -> Contract {
    Contract::new(access, || {
        json!({
            "ok":"boolean", "preview":"boolean", "released":"boolean", "resumed":"boolean",
            "run_id":"string", "year_month":"string", "disposition":"string", "selection":"string",
            "records":"integer", "commits":"integer", "requests":"integer",
            "pending_imports":"integer", "pending_requests":"integer", "pending_tools":"integer",
            "resume_task":"nullable_string"
        })
    })
}

fn value_type(arg: &Arg) -> &'static str {
    let parser = arg.get_value_parser().type_id();
    if !arg.get_action().takes_values() {
        "flag"
    } else if parser == TypeId::of::<PathBuf>() {
        "path"
    } else if parser == TypeId::of::<u64>() {
        "u64"
    } else if parser == TypeId::of::<u32>() {
        "u32"
    } else if parser == TypeId::of::<usize>() || parser == TypeId::of::<std::num::NonZeroUsize>() {
        "usize"
    } else if parser == TypeId::of::<i64>() {
        "i64"
    } else if parser == TypeId::of::<bool>() {
        "boolean"
    } else {
        "string"
    }
}

// clap expands transitive dependencies before it excuses a missing
// requirement that conflicts with another explicit argument.
fn dependencies<'a>(command: &'a Command, arg: &'a Arg) -> std::collections::BTreeSet<&'a str> {
    let mut result = std::collections::BTreeSet::new();
    let mut pending = vec![arg];
    while let Some(next) = pending.pop() {
        if let Some(Dependency::Requires(ids)) = next.get::<Dependency>() {
            for &id in *ids {
                if arg.get_id() != id && result.insert(id) {
                    pending.push(
                        command
                            .get_arguments()
                            .find(|a| a.get_id() == id)
                            .expect("clap dependency on an existing argument"),
                    );
                }
            }
        }
    }
    result
}

fn argument(tree: &Command, command: &Command, path: &[String], arg: &Arg) -> Value {
    let id = arg.get_id().as_str();
    let range = arg.get_num_args().expect("built argument has arity");
    let mut conflicts = command.get_arg_conflicts_with(arg);
    // clap stores explicit conflicts on the declaring side only.
    for other in command.get_arguments() {
        if command
            .get_arg_conflicts_with(other)
            .iter()
            .any(|a| a.get_id() == id)
        {
            conflicts.push(other);
        }
    }
    let conflicts = conflicts
        .into_iter()
        .map(|a| a.get_id().as_str())
        .collect::<std::collections::BTreeSet<_>>();
    let values = arg.get_possible_values();
    let mut info = json!({
        "id":id, "long":arg.get_long().map(|s|format!("--{s}")),
        "short":arg.get_short().map(|s|format!("-{s}")), "position":arg.get_index(),
        "global":arg.is_global_set(), "required":arg.is_required_set(),
        "repeatable":matches!(arg.get_action(), ArgAction::Append | ArgAction::Count),
        "type":value_type(arg), "min_values":range.min_values(),
        "max_values":(range.max_values()!=usize::MAX).then_some(range.max_values()),
        "values":values.iter().map(|v|v.get_name()).collect::<Vec<_>>(),
        "defaults":arg.get_default_values().iter().map(|v|v.to_string_lossy()).collect::<Vec<_>>(),
        "conflicts_with":conflicts, "requires":[], "required_unless_present":[]
    });
    if let Some(names) = arg.get_value_names().filter(|names| names.len() > 1) {
        info["value_names"] = json!(names.iter().map(|name| name.as_str()).collect::<Vec<_>>());
    }
    match arg.get::<Dependency>() {
        Some(Dependency::Requires(_)) => info["requires"] = json!(dependencies(command, arg)),
        Some(Dependency::Unless(id)) => info["required_unless_present"] = json!([id]),
        None => {}
    }
    if arg.is_global_set() {
        // clap propagates a global flag down from its declaring command.
        // In particular, --pretty is global inside report only.
        let mut ancestor = tree;
        let mut depth = 0;
        for name in path {
            if ancestor
                .get_arguments()
                .any(|a| a.is_global_set() && a.get_id() == id)
            {
                break;
            }
            ancestor = ancestor
                .find_subcommand(name)
                .expect("path from the built tree");
            depth += 1;
        }
        info["scope"] = json!(&path[..depth]);
    }
    if id == "primary_source" {
        info["values"] = json!(crate::hosted::meter::PRIMARY_SOURCES.map(|(name, _)| name));
    }
    if let Some(separator) = arg.get_value_delimiter() {
        info["value_delimiter"] = json!(separator);
    }
    if arg.get_value_parser().type_id() == TypeId::of::<std::num::NonZeroUsize>() {
        info["minimum"] = json!(1);
    }
    // Cross-level checks happen after parsing in check_report_flags.
    if matches!(id, "minify" | "minify_report") {
        info["requires"] = json!(["json"]);
        info["only_for"] = json!(["report"]);
    }
    info
}

fn has_arg(command: &Command, id: &str) -> bool {
    command.get_arguments().any(|a| a.get_id() == id)
}

// A T3 guard binds the range to its evidence. Direct CLI metering also
// takes evidence, but has its own execution ID and range checks.
fn hosted_range(command: &Command) -> Value {
    let mut rule = json!({"if_present":"evidence_file"});
    if let Some(runtime) = crate::capabilities::t3_runtime(command.get_name()) {
        rule["requires_value"]["runtime"] = json!(runtime);
    }
    if has_arg(command, "primary_source") {
        rule["if_absent"] = json!("primary_source");
    }
    if has_arg(command, "counter_start") {
        rule["requires_value"]["counter_start"] = json!("0");
    }
    let excluded = ["execution_id", "since_ms", "until_ms"]
        .into_iter()
        .filter(|id| has_arg(command, id))
        .collect::<Vec<_>>();
    rule["conflicts_with"] = json!(excluded);
    rule
}

fn inspect_constraints(tree: &Command, command: &Command) -> Value {
    let mut constraints = vec![
        json!({"if_present":"turns","requires_value":{"adapter":"claude-code-events"}}),
        json!({"if_present":"evidence_file","requires_explicit":["run","data_repo","repo"]}),
        json!({"if_present":"evidence_file","if_absent":"primary_source",
            "requires_value":{"harness":crate::capabilities::T3}}),
        hosted_range(command),
        json!({"if_present":"primary_source","requires_value":{"adapter":"codex",
            "harness":agent_run_tracker::codex_meter::HARNESS,
            "runtime":agent_run_tracker::execution::CODEX,"counter_start":"0"},
            "conflicts_with":["agent_ref","source_anchor","finalize","since_ms","until_ms",
                "from_step","to_step","from_seq","to_seq"]}),
    ];
    // Inspect takes the union of the importers' range switches. Derive
    // the exclusions from each importer, including whole-file sources.
    let ingest = tree.find_subcommand("ingest").expect("parent of inspect");
    for adapter in CliAdapterKind::value_variants() {
        let import = ingest
            .find_subcommand(adapter.name())
            .expect("adapter importer");
        let excluded = [
            "from_ordinal",
            "to_ordinal",
            "from_step",
            "to_step",
            "from_seq",
            "to_seq",
            "since_ms",
            "until_ms",
            "finalize",
            "evidence_file",
            "session",
        ]
        .into_iter()
        .filter(|id| !has_arg(import, id))
        .collect::<Vec<_>>();
        constraints.push(json!({"if_value":{"adapter":adapter.name()},"conflicts_with":excluded}));
        if has_arg(import, "evidence_file") {
            let runtime = crate::capabilities::t3_runtime(adapter.name())
                .expect("T3 proof importer has a registered runtime");
            constraints.push(
                json!({"if_present":"evidence_file","if_value":{"adapter":adapter.name()},
                "requires_value":{"runtime":runtime}}),
            );
        }
    }
    json!(constraints)
}

fn description(tree: &Command, command: &Command, path: &[String]) -> Value {
    let arguments = command
        .get_arguments()
        .map(|a| argument(tree, command, path, a))
        .collect::<Vec<_>>();
    let groups = command
        .get_groups()
        .filter_map(|g| {
            let multiple = g.clone().is_multiple();
            if multiple && !g.is_required_set() {
                return None;
            }
            Some(
                json!({"id":g.get_id().as_str(), "required":g.is_required_set(),
            "multiple":multiple, "members":g.get_args().map(|id|id.as_str()).collect::<Vec<_>>()}),
            )
        })
        .collect::<Vec<_>>();
    let children = command
        .get_subcommands()
        .map(Command::get_name)
        .filter(|n| *n != "help")
        .collect::<Vec<_>>();
    let mut value = json!({
        "schema_version":1, "art_version":env!("CARGO_PKG_VERSION"),
        "path":path, "subcommands":children, "arguments":arguments, "groups":groups,
        "requires_policy":"transitive_except_conflicting",
        "diagnostic":{
            "diagnostic_version":diagnostic::VERSION,
            "fields":{"ok":"boolean","kind":"string","error":"string","code":"string",
                "diagnostic_version":"integer","phase":"string","retry":"string",
                "outcome":"string","steps":"object"},
            "exit_codes":{"validation":2,"runtime":1},
            "phases":["parse","execute"],"retry":diagnostic::RETRIES,
            "outcomes":["failed","partial","unknown"],
            "step_states":["not_started","completed","already_done","failed","unknown"]
        }
    });
    if let Some(contract) = command.get::<Contract>() {
        let mut result = contract.result();
        let access = contract.access;
        let mut failure = "empty";
        match access {
            Access::Watch => {
                failure = "prior_receipts";
                value["constraints"] = json!([{"if_value":{"interval_ms":0},
                    "requires_any":["once","hook"]}]);
            }
            Access::End => {
                value["constraints"] = json!([{
                    "if_contains":{"gap_reason":agent_run_tracker::pending_state::UNCOLLECTED_TAIL},
                    "requires_value":{"completeness":"partial"}
                }]);
            }
            Access::Defer => {
                value["constraints"] = json!([{
                    "forbidden_values":{"gap_reason":[agent_run_tracker::pending_state::UNCOLLECTED_TAIL]}
                }]);
            }
            Access::Preflight => {
                value["constraints"] = json!([
                    {"requires_explicit":["data_repo","repo"]},
                    {"if_value":{"harness":crate::capabilities::T3},"requires_explicit":["runtime"]}
                ]);
            }
            Access::Register
            | Access::Handoff
            | Access::Evidence
            | Access::Drafts
            | Access::Release
            | Access::Resume => {
                value["constraints"] = json!([{"requires_explicit":["data_repo","repo"]}]);
            }
            Access::Timeline => {
                value["constraints"] =
                    json!([{"if_absent":"plan","requires_explicit":["data_repo","repo"]}]);
            }
            Access::Validate | Access::Inspect => failure = "optional_receipt",
            Access::Publish => {
                value["diagnostic"]["step_defaults"] =
                    json!(agent_run_tracker::publish::Progress::default());
                value["constraints"] = json!([
                    {"if_present":"auto_merge","requires_value":{"via":"pr"}},
                    {"if_absent":"dry_run","if_files_changed":true,"requires_explicit":["expect_scope"]}
                ]);
            }
            _ => {}
        }
        match access {
            Access::List => result["format"] = json!("array"),
            Access::Handoff | Access::Register => {
                result["variants"] = json!([
                    {"if_absent":"expect_selection","fields":{"selection":"string","scope":"object"}},
                    {"if_present":"expect_selection","fields":{"run_id":"string","task_ids":"array","year_month":"string"}}
                ]);
            }
            Access::Timeline => {
                result["optional_fields"] = json!({"checkpoint_recovery":"object"});
                result["variants"] = json!([
                    {"if_absent":"plan","fields":{"run_id":"string","selection":"string","turns":"array"}},
                    {"if_present":"pages","fields":{"required_runs":"integer","segments":"array","gaps":"array"}},
                    {"if_present":"plan","fields":{"schema_version":"integer"}},
                    {"if_present":"expect_selection","fields":{"events_written":"integer","events_skipped_duplicate":"integer"}}
                ]);
            }
            Access::Evidence => {
                result["variants"] = json!([{"if_present":"expect_selection",
                    "fields":{"events_written":"integer","events_skipped_duplicate":"integer"}}]);
            }
            Access::Import => {
                // A direct confirmation alone does not select hosted mode.
                let mut variants = vec![json!({"if_present":"expect_selection",
                    "fields":{"selection":"string"}})];
                if has_arg(command, "evidence_file") {
                    // Guard::read and Import::ingest check hosted context only
                    // when the caller opts into that mode. Bare imports stay valid.
                    let mut constraints = vec![
                        json!({
                            "if_any_present":["runtime","agent_ref","evidence_file"],
                            "requires_explicit":["data_repo","repo","run","runtime","evidence_file","expect_selection"]
                        }),
                        hosted_range(command),
                    ];
                    if has_arg(command, "primary_source") {
                        constraints.push(json!({"if_present":"primary_source",
                        "requires_value":{"runtime":agent_run_tracker::execution::CODEX,"counter_start":"0"},
                        "conflicts_with":["agent_ref","producer_id","source_anchor","finalize"]}));
                        let producer = result["fields"]
                            .as_object_mut()
                            .unwrap()
                            .remove("producer_id");
                        variants.push(
                            json!({"if_absent":"primary_source","fields":{"producer_id":producer}}),
                        );
                        variants.push(json!({"if_present":"primary_source",
                        "fields":{"metering":"object","dry_run":"boolean"}}));
                    }
                    value["constraints"] = json!(constraints);
                }
                result["variants"] = json!(variants);
            }
            Access::Inspect => {
                result["optional_fields"] = json!({"selection":"string"});
                result["variants"] = json!([
                    {"if_none_present":["turns","primary_source"],
                     "fields":{"identity":"object","range":"object","events":"integer",
                         "requests":"integer","tools":"integer","redaction_violations":"array"}},
                    {"if_present":"turns","fields":{"turns":"array"}},
                    {"if_present":"primary_source","fields":{"metering":"object",
                        "selection":"string","adapter":"string","run_id":"string"}}
                ]);
                value["constraints"] = inspect_constraints(tree, command);
            }
            Access::TaskReport => {
                value["constraints"] = crate::task_fields::constraints();
                let full = result["fields"].take();
                result["fields"] = json!({});
                result["variants"] = json!([
                    {"if_absent":"fields","fields":full},
                    {"if_present":"fields","selected_by":"fields","fields":{}},
                    {"if_present":"limit","fields":{"page":"object"}}
                ]);
            }
            Access::Hooks => {
                let installed = result["fields"].take();
                result["fields"] = json!({});
                result["variants"] = json!([
                    {"if_absent":"print","fields":installed},
                    {"if_present":"print","fields":{"hooks":"object","version":"integer"}}
                ]);
            }
            _ => {}
        }
        value["result"] = result;
        value["effects"] = access.effects();
        value["streams"] = json!({
            "success":{"stdout":value["result"]["format"],"stderr":"warnings"},
            "failure":{"stdout":failure,"stderr":"diagnostic"},
            "partial":{"stdout":if matches!(access,Access::Watch) {"prior_receipts"} else {"empty"},"stderr":"diagnostic"}
        });
    }
    value
}

pub(super) fn execute(
    path: &[String],
    lang: Lang,
    json: bool,
    quiet: bool,
) -> Result<(), CliError> {
    let mut tree = Cli::command();
    tree.build();
    let mut command = &tree;
    for name in path {
        command = command
            .find_subcommand(name)
            .filter(|c| c.get_name() != "help")
            .ok_or_else(|| {
                let message = if json {
                    "unknown_command".to_owned()
                } else {
                    lang.text("describe-unknown")
                };
                CliError::Validation(message).coded("unknown_command")
            })?;
    }
    if json {
        println!("{}", description(&tree, command, path));
    } else if !quiet {
        let key = if path.is_empty() {
            "art".into()
        } else {
            path.join("-")
        };
        crate::help::localize(command.clone(), &key, lang)
            .print_help()
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;

    fn check_tree(tree: &Command, cmd: &Command, path: &mut Vec<String>) {
        let info = description(tree, cmd, path);
        let args = info["arguments"].as_array().unwrap();
        assert_eq!(args.len(), cmd.get_arguments().count());
        for (arg, row) in cmd.get_arguments().zip(args) {
            assert_eq!(row["id"], arg.get_id().as_str());
            assert_eq!(row["required"], arg.is_required_set());
            let names: Vec<_> = arg
                .get_possible_values()
                .into_iter()
                .map(|v| v.get_name().to_owned())
                .collect();
            if arg.get_id() == "primary_source" {
                // Meter validation runs after parsing to preserve invalid_codex_meter.
                assert!(names.is_empty());
                assert_eq!(
                    row["values"],
                    json!(["codex_cli_jsonl", "codex_desktop_jsonl"])
                );
            } else {
                assert_eq!(row["values"], json!(names));
            }
            for field in ["requires", "required_unless_present", "conflicts_with"] {
                for other in row[field].as_array().unwrap() {
                    assert!(args.iter().any(|a| a["id"] == *other), "{path:?}: {row}");
                }
            }
        }
        // Dispatch-only conditions must never refer to an option that
        // disappeared from the parser, even when it was global or flattened.
        let exists = |id: &Value| args.iter().any(|a| a["id"] == *id);
        for constraint in info["constraints"]
            .as_array()
            .into_iter()
            .flatten()
            .chain(info["result"]["variants"].as_array().into_iter().flatten())
        {
            for (key, value) in constraint.as_object().unwrap() {
                let valid = match key.as_str() {
                    "if_present" | "if_absent" | "selected_by" | "unique_values" => exists(value),
                    "requires_explicit" | "if_any_present" | "if_none_present"
                    | "conflicts_with" | "requires_any" => {
                        value.as_array().unwrap().iter().all(exists)
                    }
                    "fields" => value.as_object().unwrap().values().all(Value::is_string),
                    "if_files_changed" => value == true && exists(&json!("expect_scope")),
                    "requires_value"
                    | "if_value"
                    | "if_contains"
                    | "forbidden_values"
                    | "exclusive_values"
                    | "requires_exactly_one" => value
                        .as_object()
                        .unwrap()
                        .keys()
                        .all(|id| exists(&json!(id))),
                    _ => false,
                };
                assert!(valid, "{path:?}: {constraint}");
            }
        }
        let children = info["subcommands"].as_array().unwrap();
        if children.is_empty() {
            assert!(info["result"]["fields"].is_object(), "{path:?}");
            assert!(info["effects"]["writes"].is_array(), "{path:?}");
            assert!(info["streams"]["failure"].is_object(), "{path:?}");
        } else {
            assert!(info.get("result").is_none());
            for name in children {
                let name = name.as_str().unwrap();
                path.push(name.to_owned());
                check_tree(tree, cmd.find_subcommand(name).unwrap(), path);
                path.pop();
            }
        }
    }

    #[test]
    fn all_leaves_declare_io_and_every_relation_resolves() {
        let mut tree = Cli::command();
        tree.build();
        check_tree(&tree, &tree, &mut Vec::new());
    }

    #[test]
    fn init_accepts_a_global_dataset_but_requires_its_own_data_directory() {
        let mut tree = Cli::command();
        tree.build();
        let init = tree.find_subcommand("init").unwrap();
        let desc = description(&tree, init, &["init".into()]);
        let arg = |id: &str| {
            desc["arguments"]
                .as_array()
                .unwrap()
                .iter()
                .find(|a| a["id"] == id)
                .unwrap()
        };
        assert_eq!(arg("repo")["global"], true);
        assert_eq!(arg("repo")["defaults"], json!(["laneflow"]));
        assert_eq!(arg("data_repo")["global"], false);
        assert_eq!(arg("data_repo")["required"], true);
        assert!(Cli::try_parse_from(["art", "--data-repo", "data", "init"]).is_err());
        for (args, expected) in [
            (&["art", "init", "--data-repo", "data"][..], "laneflow"),
            (
                &["art", "--repo", "demo", "init", "--data-repo", "data"],
                "demo",
            ),
            (
                &["art", "init", "--data-repo", "data", "--repo", "demo"],
                "demo",
            ),
        ] {
            let crate::Commands::Init { repo, .. } = Cli::try_parse_from(args).unwrap().command
            else {
                panic!("expected init for {args:?}");
            };
            assert_eq!(repo, expected);
        }
    }

    // Exercise the actual parser, including the post-clap format checks.
    // Evaluate the advertised presence rules independently from its verdict.
    #[test]
    fn inspect_range_rules_match_dispatch_for_every_adapter() {
        let mut tree = Cli::command();
        tree.build();
        let inspect = tree
            .find_subcommand("ingest")
            .unwrap()
            .find_subcommand("inspect")
            .unwrap();
        let info = description(&tree, inspect, &["ingest".into(), "inspect".into()]);
        for adapter in CliAdapterKind::value_variants() {
            let name = adapter.name();
            let rule = info["constraints"]
                .as_array()
                .unwrap()
                .iter()
                .find(|rule| rule["if_value"]["adapter"] == name)
                .unwrap();
            for id in [
                "from_ordinal",
                "to_ordinal",
                "from_step",
                "to_step",
                "from_seq",
                "to_seq",
                "since_ms",
                "until_ms",
                "finalize",
                "session",
            ] {
                let arg = inspect.get_arguments().find(|a| a.get_id() == id).unwrap();
                let flag = format!("--{}", arg.get_long().unwrap());
                // The harness check follows the range checks and precedes any
                // source read. A sentinel lets valid ranges stop there.
                let mut argv = vec![
                    "art",
                    "--json",
                    "ingest",
                    "inspect",
                    name,
                    "--file",
                    "absent",
                    "--harness",
                    "unregistered",
                    "--run",
                    crate::INSPECT_RUN,
                    &flag,
                ];
                if arg.get_action().takes_values() {
                    argv.push("1");
                }
                let cli = Cli::try_parse_from(&argv).unwrap();
                let Err(CliError::Validation(msg)) = crate::execute(cli, Lang::En) else {
                    panic!("expected validation before reading the file for {argv:?}");
                };
                let excluded = rule["conflicts_with"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(id));
                assert_eq!(
                    diagnostic::rule(&msg) == Some("unregistered_harness"),
                    !excluded,
                    "{argv:?} {msg}"
                );
            }
        }
    }

    #[test]
    fn declared_constraints_predict_parse_results() {
        let mut tree = Cli::command();
        tree.build();
        for (path, fixed, switches) in [
            (
                "publish",
                "",
                &[
                    "--via pr",
                    "--task x",
                    "--run r",
                    "--merge-method merge",
                    "--auto-merge",
                    "--dry-run",
                    "--expect-scope s",
                ][..],
            ),
            (
                "ingest t3",
                "",
                &[
                    "--run r",
                    "--year-month 2026-01",
                    "--evidence-file f",
                    "--pages",
                    "--plan",
                    "--source a b",
                    "--file log",
                    "--expect-selection s",
                ],
            ),
            (
                "ingest inspect",
                "codex",
                &[
                    "--file f",
                    "--located-stdin",
                    "--source-anchor a",
                    "--sessions-root root",
                    "--harness h",
                    "--runtime r",
                    "--evidence-file e",
                ],
            ),
            (
                "ingest inspect",
                "copilot-otel --file f",
                &[
                    "--run r",
                    "--year-month 2026-01",
                    "--session s",
                    "--turns",
                    "--harness h",
                    "--runtime r",
                    "--evidence-file e",
                ],
            ),
            (
                "run start",
                "",
                &["--harness h", "--runtime r", "--runtime-version 1.0.0"],
            ),
            (
                "run end",
                "--status succeeded",
                &["--run r", "--expect-run r", "--year-month 2026-01"],
            ),
            (
                "ingest codex",
                "--file f",
                &["--run r", "--expect-run r", "--year-month 2026-01"],
            ),
            (
                "registry check",
                "",
                &["--harness h", "--runtime r", "--model m"],
            ),
            (
                "report runs",
                "gh:example/repo#1",
                &[
                    "--failed-or-cancelled",
                    "--incomplete",
                    "--unmeasured",
                    "--json",
                    "--compact",
                    "--pretty",
                    "--minify",
                ],
            ),
        ] {
            let path: Vec<_> = path.split_whitespace().map(str::to_owned).collect();
            let cmd = path
                .iter()
                .fold(&tree, |c, n| c.find_subcommand(n).unwrap());
            let info = description(&tree, cmd, &path);
            let arguments = info["arguments"].as_array().unwrap();
            for mask in 0..(1 << switches.len()) {
                let mut argv = vec!["art"];
                argv.extend(path.iter().map(String::as_str));
                argv.extend(fixed.split_whitespace());
                for (i, flag) in switches.iter().enumerate() {
                    if mask & (1 << i) != 0 {
                        argv.extend(flag.split_whitespace());
                    }
                }
                let present = |id: &Value| {
                    let arg = arguments.iter().find(|a| &a["id"] == id).unwrap();
                    arg["long"]
                        .as_str()
                        .map_or(!fixed.is_empty(), |flag| argv.contains(&flag))
                };
                let predicted = arguments.iter().all(|a| {
                    let unless = a["required_unless_present"].as_array().unwrap();
                    if present(&a["id"]) {
                        a["requires"].as_array().unwrap().iter().all(|id| {
                            let dep = arguments.iter().find(|a| &a["id"] == id).unwrap();
                            present(id)
                                || dep["conflicts_with"]
                                    .as_array()
                                    .unwrap()
                                    .iter()
                                    .any(present)
                        }) && !a["conflicts_with"].as_array().unwrap().iter().any(present)
                    } else {
                        a["required"] == false && (unless.is_empty() || unless.iter().any(present))
                    }
                }) && info["groups"].as_array().unwrap().iter().all(|g| {
                    let count = g["members"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|id| present(id))
                        .count();
                    (g["required"] == false || count > 0) && (g["multiple"] == true || count < 2)
                });
                let parsed = Cli::try_parse_from(&argv).and_then(crate::check_report_flags);
                assert_eq!(predicted, parsed.is_ok(), "{argv:?}");
            }
        }
    }
}
