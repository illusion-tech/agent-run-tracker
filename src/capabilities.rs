//! Which sources this CLI can inspect, independently of the local machine.
mod workflows;
pub(super) use workflows::Query;

use std::collections::BTreeSet;

use agent_run_tracker::copilot::{COPILOT_OTEL, COPILOT_SESSION_JOURNAL};
use agent_run_tracker::identity::{
    ANTIGRAVITY, CLAUDE_EVENTS, CLAUDE_OTLP, CLAUDE_TRANSCRIPT, CODEX_CLI, CODEX_DESKTOP,
    MCODE_SESSION, OPENCODE_SESSION, ZCODE_SESSION,
};
use serde::Serialize;
use serde_json::json;

use crate::{CliAdapterKind, CliError, GlobalOpts, WriteError, hosted};

#[derive(Serialize)]
struct Range {
    unit: &'static str,
    basis: &'static str,
    start: &'static str,
    end: &'static str,
    inclusive: bool,
}

impl Range {
    const fn millis(unit: &'static str, basis: &'static str) -> Self {
        Self {
            unit,
            basis,
            start: "--since-ms",
            end: "--until-ms",
            inclusive: true,
        }
    }
}

#[derive(Serialize)]
struct Source {
    // A source is available only for the listed surfaces. Never infer one by
    // matching the publisher or by observing a product's CLI on PATH.
    #[serde(skip)]
    harnesses: &'static [&'static str],
    adapter: &'static str,
    source: &'static str,
    format: &'static str,
    required_args: &'static [&'static str],
    ranges: &'static [Range],
    version_source: Option<&'static str>,
    guidance: &'static str,
    pending_fields: &'static [&'static str],
    inspect_only: bool,
}

pub(super) use agent_run_tracker::identity::T3_DESKTOP as T3;
const CLAUDE: &[&str] = &["anthropic/claude-code/cli", "anthropic/claude-code/desktop"];
const STORE_ARGS: &[&str] = &["--file", "--source-anchor"];
const SOURCES: &[Source] = &[
    Source {
        harnesses: &["openai/codex/cli"],
        adapter: CliAdapterKind::Codex.name(),
        source: CODEX_CLI,
        format: "Codex CLI exec JSONL",
        required_args: &["--file", "--execution-id"],
        ranges: &[],
        version_source: None,
        guidance: "每次 exec 输出使用独立且稳定的 --execution-id，缺 thread.started 时给 --source-anchor。只读整份专用输出。",
        pending_fields: &[],
        inspect_only: false,
    },
    Source {
        harnesses: &["openai/codex/desktop", T3],
        adapter: CliAdapterKind::Codex.name(),
        source: CODEX_DESKTOP,
        format: "Codex Desktop session JSONL",
        required_args: &["--file"],
        ranges: &[Range {
            unit: "record",
            basis: "ordinal",
            start: "--from-ordinal",
            end: "--to-ordinal",
            inclusive: true,
        }],
        version_source: Some("session_meta.payload.cli_version"),
        guidance: "保留区间前缀作为累计基线。缺原生会话身份时给 --source-anchor。区分请求与用量汇总。",
        pending_fields: &["pending_tools", "incomplete_tail"],
        inspect_only: false,
    },
    Source {
        harnesses: &[
            "anthropic/claude-code/cli",
            "anthropic/claude-code/desktop",
            T3,
        ],
        adapter: CliAdapterKind::ClaudeCode.name(),
        source: CLAUDE_TRANSCRIPT,
        format: "Claude Code transcript JSONL",
        required_args: &["--file"],
        ranges: &[Range::millis(
            "request",
            "api-request, first message record or model_call.sent",
        )],
        version_source: Some("version"),
        guidance: "同一会话只选转录或 OTel 之一。转录按请求起点选择，主文件、子代理和压缩文件 calls.jsonl.record 需分别预览并导入。",
        pending_fields: &["pending_requests", "pending_tools"],
        inspect_only: false,
    },
    Source {
        harnesses: CLAUDE,
        adapter: CliAdapterKind::ClaudeCodeOtel.name(),
        source: CLAUDE_OTLP,
        format: "Claude Code OTLP JSON logs",
        required_args: &["--file"],
        ranges: &[Range::millis("request", "api_request event.timestamp")],
        version_source: Some("app.version"),
        guidance: "使用从会话开始采集的 OTel 日志。多会话文件须给 --source-anchor。勿与同会话转录混用。",
        pending_fields: &["pending_requests", "pending_tools", "orphan_tools"],
        inspect_only: false,
    },
    Source {
        harnesses: &["anthropic/claude-code/web"],
        adapter: CliAdapterKind::ClaudeCodeEvents.name(),
        source: CLAUDE_EVENTS,
        format: "Claude Code session events (list_events pages)",
        required_args: &["--file"],
        ranges: &[Range::millis("turn", "result.created_at - duration_ms")],
        version_source: Some("system.init.claude_code_version"),
        guidance: "用于 Claude 项目线程。把 list_events 各页存成一个文件，直到 inspect --turns 不再给出下一页。当前一轮结束后才能导入，事件文件含完整对话，导入后删除。",
        pending_fields: &["pending_requests", "pending_tools"],
        inspect_only: false,
    },
    Source {
        harnesses: &["github/copilot/cli", "github/copilot/desktop"],
        adapter: CliAdapterKind::CopilotOtel.name(),
        source: COPILOT_OTEL,
        format: "GitHub Copilot local OTel file exporter JSONL",
        required_args: &["--file"],
        ranges: &[],
        version_source: Some("resource.attributes.service.version"),
        guidance: "每次导入一个完整会话，须给 --run。文件含多个会话时用 --session 选择。预览只诊断整个文件，不列出将写入的记录。",
        pending_fields: &[],
        inspect_only: false,
    },
    Source {
        harnesses: &["github/copilot/cli", "github/copilot/desktop"],
        adapter: CliAdapterKind::CopilotSession.name(),
        source: COPILOT_SESSION_JOURNAL,
        format: "GitHub Copilot persisted events.jsonl",
        required_args: &["--file"],
        ranges: &[],
        version_source: Some("session.start.data.copilotVersion"),
        guidance: "须给 --run，并先用 copilot-otel 导入同一会话。只核对已导入的记录，不写入任何内容。",
        pending_fields: &[],
        inspect_only: false,
    },
    Source {
        harnesses: &["google/antigravity/desktop", T3],
        adapter: CliAdapterKind::Antigravity.name(),
        source: ANTIGRAVITY,
        format: "Antigravity transcript JSONL",
        required_args: &["--file"],
        ranges: &[
            Range {
                unit: "request_group",
                basis: "step_index",
                start: "--from-step",
                end: "--to-step",
                inclusive: true,
            },
            Range::millis("request_group", "PLANNER_RESPONSE.created_at_ms"),
        ],
        version_source: None,
        guidance: "原生目录之外的副本须给 --source-anchor。缺工具结果的末尾请求组可能推迟到下一次预览。",
        pending_fields: &[],
        inspect_only: false,
    },
    Source {
        harnesses: &["minimax/minimax-code/desktop"],
        adapter: CliAdapterKind::Mcode.name(),
        source: MCODE_SESSION,
        format: "MiniMax Code messages.jsonl",
        required_args: &["--file"],
        ranges: &[Range::millis("request", "message.timestamp")],
        version_source: None,
        guidance: "用相邻 manifest.json 的 sessionId 核对会话。按请求创建时间选择，工具随请求归属。",
        pending_fields: &["pending_tools", "incomplete_tail"],
        inspect_only: false,
    },
    Source {
        harnesses: &["z-ai/zcode/desktop"],
        adapter: CliAdapterKind::Zcode.name(),
        source: ZCODE_SESSION,
        format: "ZCode db.sqlite",
        required_args: STORE_ARGS,
        ranges: &[Range::millis("turn", "user prompt time")],
        version_source: Some("session.version"),
        guidance: "用 --source-anchor 选择会话。按用户提示时间选择整轮，留意尚未结束的轮次。",
        pending_fields: &["open_turns", "pending_tools"],
        inspect_only: false,
    },
    Source {
        harnesses: &[
            "anomalyco/opencode/cli",
            "anomalyco/opencode/desktop",
            "anomalyco/opencode/ide-extension",
            "anomalyco/opencode/web",
        ],
        adapter: CliAdapterKind::Opencode.name(),
        source: OPENCODE_SESSION,
        format: "OpenCode opencode.db",
        required_args: STORE_ARGS,
        ranges: &[Range {
            unit: "message",
            basis: "seq",
            start: "--from-seq",
            end: "--to-seq",
            inclusive: true,
        }],
        version_source: Some("session_v2.version"),
        guidance: "仅适用于可访问的本地会话库。用 --source-anchor 选择会话，工具随消息归属。",
        pending_fields: &["pending_messages", "pending_tools"],
        inspect_only: false,
    },
];

impl Source {
    // A capability is a supported combination, never proof about a Run.
    fn runtime(&self) -> Option<&'static str> {
        match self.source {
            CODEX_CLI | CODEX_DESKTOP => Some(agent_run_tracker::execution::CODEX),
            ANTIGRAVITY => Some(agent_run_tracker::execution::ANTIGRAVITY_RUNTIME),
            CLAUDE_TRANSCRIPT => Some(agent_run_tracker::execution::CLAUDE),
            _ => None,
        }
    }

    fn accepts(&self, runtime: Option<&str>) -> bool {
        runtime.is_none() || self.runtime() == runtime
    }

    fn identity(&self, harness: &str) -> serde_json::Value {
        let hosted_claude = harness == T3 && self.source == CLAUDE_TRANSCRIPT;
        json!({
            "source":self.source,
            "adapter":if hosted_claude { "t3" } else { self.adapter },
            "runtime_id":if harness != T3 && self.source == CLAUDE_TRANSCRIPT { None } else { self.runtime() },
            "inspect_only":self.inspect_only
        })
    }
}

fn matching_sources(harness: &str, runtime: Option<&str>) -> Vec<&'static Source> {
    sources_for(harness)
        .filter(|s| s.accepts(runtime))
        .collect()
}

pub(super) fn readers(harness: &str, runtime: Option<&str>) -> Vec<serde_json::Value> {
    matching_sources(harness, runtime)
        .iter()
        .map(|s| s.identity(harness))
        .collect()
}

fn sources_for(harness: &str) -> impl Iterator<Item = &'static Source> {
    SOURCES
        .iter()
        .filter(move |s| s.harnesses.contains(&harness))
}

/// The runtime checked by `check_source` for a T3 importer with a launch proof.
pub(super) fn t3_runtime(adapter: &str) -> Option<&'static str> {
    sources_for(T3)
        .find(|s| s.adapter == adapter)
        .and_then(Source::runtime)
}

/// Resolve a reader through the same surface/source relation as capabilities.
/// Shared adapters (Codex) and shared formats (Claude) do not imply shared layouts.
pub(super) fn location(
    harness: &str,
    source: &str,
) -> Result<Option<crate::locate::Layout>, crate::locate::Error> {
    use crate::locate::{Error, Layout};
    if !sources_for(harness).any(|s| s.source == source) {
        return Err(Error::InvalidSource);
    }
    Ok(match (harness, source) {
        ("minimax/minimax-code/desktop", MCODE_SESSION) => Some(Layout::MiniMax),
        ("openai/codex/desktop", CODEX_DESKTOP) => Some(Layout::Codex),
        ("anthropic/claude-code/desktop", CLAUDE_TRANSCRIPT) => Some(Layout::Claude),
        _ => None,
    })
}

/// Registry discovery needs only unique command names for a candidate.
/// The full capability query supplies formats, options and limitations.
pub(super) fn adapters_for(harness: &str) -> BTreeSet<&'static str> {
    sources_for(harness).map(|s| s.adapter).collect()
}

/// The format must be detected by the reader when an adapter accepts more
/// than one. An empty Codex log has no known format.
pub(super) fn preview_format(
    adapter: CliAdapterKind,
    detected: Option<&str>,
) -> Option<(&'static str, Option<&'static str>)> {
    SOURCES
        .iter()
        .find(|s| {
            s.adapter == adapter.name()
                && (!matches!(adapter, CliAdapterKind::Codex) || detected == Some(s.source))
        })
        .map(|s| (s.source, s.ranges.first().map(|r| r.unit)))
}

pub(super) fn check_runtime(id: &str, opts: &GlobalOpts) -> Result<(), CliError> {
    let registry = agent_run_registry::runtimes().map_err(|e| CliError::Runtime(e.to_string()))?;
    registry.check(id).map_err(|err| {
        CliError::Validation(
            opts.error_message(format!("{err} (unregistered_runtime)"), |lang| {
                msg!(lang, "check-runtime", id = id)
            }),
        )
    })
}

/// Validate a declared context before opening a file. For a multi-format
/// reader (Codex), check the detected format again after parsing.
pub(super) fn check_source(
    harness: &str,
    runtime: Option<&str>,
    adapter: CliAdapterKind,
    detected: Option<&str>,
    opts: &GlobalOpts,
) -> Result<(), CliError> {
    let registry = agent_run_registry::harnesses().map_err(|e| CliError::Runtime(e.to_string()))?;
    if let Err(err) = registry.check(harness) {
        return Err(CliError::Validation(
            opts.error_message(format!("{err} (unregistered_harness)"), |lang| {
                msg!(lang, "check-harness", id = harness)
            }),
        ));
    }
    if let Some(runtime) = runtime {
        check_runtime(runtime, opts)?;
    }
    if !sources_for(harness).any(|s| {
        s.accepts(runtime)
            && s.adapter == adapter.name()
            && detected.is_none_or(|source| s.source == source)
    }) {
        return Err(CliError::Validation(opts.error_text(
            "source-mismatch",
            "入口、引擎与来源不匹配 (source_mismatch)",
        )));
    }
    Ok(())
}

pub(super) fn execute(
    harness: &str,
    runtime: Option<&str>,
    query: &Query,
    opts: &GlobalOpts,
) -> Result<(), CliError> {
    let registry = agent_run_registry::harnesses().map_err(|e| CliError::Runtime(e.to_string()))?;
    let mut report = json!({
        "art_version": env!("CARGO_PKG_VERSION"),
        "registry_version": agent_run_registry::VERSION,
        "harness_id": harness,
    });
    if let Err(err) = registry.check(harness) {
        report["code"] = json!("unregistered_harness");
        report["candidates"] = json!(err.candidates);
        return Err(CliError::Detailed(
            WriteError::Validation(if opts.json {
                err.to_string()
            } else {
                let mut hint = msg!(opts.lang, "check-harness", id = harness);
                if !err.candidates.is_empty() {
                    hint.push(' ');
                    hint.push_str(&msg!(
                        opts.lang,
                        "candidates",
                        values = err.candidates.join(", ")
                    ));
                }
                hint
            }),
            report,
        ));
    }
    if let Some(runtime) = runtime {
        check_runtime(runtime, opts)?;
        report["runtime_id"] = json!(runtime);
    }
    query.validate(harness, runtime, opts)?;
    let sources = matching_sources(harness, runtime);
    let guidance = "按实际文件格式选来源，先用 art ingest inspect <adapter> 预览相同区间。活动日志不加 --finalize。版本未知可省略 --harness-version。";
    if opts.json {
        // Keep machine guidance in the same language as Source::guidance.
        let timeline = crate::Lang::Zh.text("host-timeline");
        report["ok"] = json!(true);
        report["supported"] = json!(!sources.is_empty());
        report["workflow_schema_version"] = json!(1);
        report["input_checked"] = json!(false);
        if let Some(version) = &query.native_version {
            report["native_version"] = json!(version);
        }
        report["sources"] = sources.iter().map(|s| {
            let mut value = json!(s);
            value["workflows"] = json!(query.routes(harness, s));
            let identity = s.identity(harness);
            value["runtime_id"] = identity["runtime_id"].clone();
            value["adapter"] = identity["adapter"].clone();
            value["version_target"] = json!(s.version_source.map(|_| {
                if harness == T3 { "runtime_version" } else { "harness_version" }
            }));
            if harness == T3 || s.source == CODEX_DESKTOP {
                value["checkpoint"]=json!({
                    "schema_version":crate::checkpoint::SCHEMA_VERSION,
                    "command":if harness==T3 {"ingest t3"}else{"ingest codex"},
                    "unit":if harness==T3 {"launch"}else{"record"},
                    "requires":["--repo","--data-repo","--run","--checkpoint","--expect-selection"],
                    "complete_with_verified_sources":s.source==CODEX_DESKTOP,
                    "ended_owner_replay":harness==T3,
                    "verified_prefix_replay":harness==T3,
                    "resume_after_interruption":harness==T3,
                    "batch_auxiliary_logs":harness==T3 && matches!(s.source,CLAUDE_TRANSCRIPT | ANTIGRAVITY),
                    "recovery":"run checkpoints"
                });
            }
            if harness != T3 && s.source == CODEX_DESKTOP {
                value["direct_tools"] = json!(agent_run_tracker::adapters::codex::DESKTOP_TOOLS_VERSION);
            }
            if harness == T3 {
                value["guarded_import"] = json!({
                    "scope": "bounded_requests",
                    "launch_versions": if s.source == ANTIGRAVITY {
                        json!([hosted::LAUNCH, hosted::PLANNER_LAUNCH])
                    } else {
                        json!([hosted::LAUNCH, hosted::REVERT_LAUNCH, hosted::turn::SCHEMA_VERSION])
                    },
                    "requires": ["--run", "--runtime", "--evidence-file", "--expect-selection","--repo","--data-repo"],
                    "range": if s.source == CODEX_DESKTOP { "ordinal" } else { "step_index" }
                });
                value["timeline"] = json!({
                    "command":"ingest t3", "schema_version":hosted::timeline::SCHEMA_VERSION, "stdin":true,
                    "file_index":"zero_based", "coverage":if s.source == CODEX_DESKTOP {"turn_or_prefix"} else {"matched_requests"},
                    "pages":{"schema_version":1, "stdin":true, "plan":"ingest t3 --pages --plan",
                             "source":"--source NAME PATH"}
                });
                if matches!(s.source, CODEX_DESKTOP | ANTIGRAVITY) {
                    value["guarded_import"]["backfill"] = json!({
                        "receipt": "hosted_backfill_import",
                        "unit": "request_completed",
                        "physical_lines": "one_based_inclusive",
                        "ended_run": "--receipts-only"
                    });
                }
                if s.source == ANTIGRAVITY {
                    value["timeline"]["acp_log_index"] = json!("stream_response_ids");
                }
                if s.source == CLAUDE_TRANSCRIPT {
                    value["guarded_import"] = json!({
                        "scope":"bounded_requests","launch_versions":[hosted::timeline::SCHEMA_VERSION],
                        "requires":["--run","--file","--evidence-file","--expect-selection","--repo","--data-repo"],
                        "range":"activity_items"
                    });
                    value["ranges"]=json!([]);
                    value["required_args"]=json!(["--run","--file","--evidence-file"]);
                    value["guidance"]=json!(timeline);
                    value["timeline"]["compaction_file_index"]=json!("enclosed_answered_calls");
                    value["timeline"]["delegation"]=json!("own_run_with_parent");
                    value["version_target"]=serde_json::Value::Null;
                    value["version_source"]=serde_json::Value::Null;
                }
                if s.source == CODEX_DESKTOP {
                    value["guarded_import"]["native_tools"] = json!("scoped_attempts");
                    value["guarded_import"]["desktop_call"] = json!(agent_run_tracker::adapters::codex::DESKTOP_TOOLS_VERSION);
                    value["guarded_import"]["sampling_versions"] = json!(agent_run_tracker::observations::CODEX_SAMPLING_VERSIONS);
                    value["guarded_import"]["history_versions"] = json!(agent_run_tracker::observations::CODEX_HISTORY_VERSIONS);
                    value["guarded_import"]["native_child_history"] = json!({
                        "schema_version": hosted::LAUNCH, "requires": "native_delegation",
                        "first_inclusive": "subagent_history_start_ordinal"
                    });
                    value["guarded_import"]["code_mode"] = json!({"runtime_version":"0.180.0","results":"script_and_wait","poll":"nonterminal_poll"});
                    value["guarded_import"]["turn_evidence"] = json!({
                        "source": "t3_thread_read", "schema_version": hosted::turn::SCHEMA_VERSION,
                        "stdin": true, "bounds": "native_turn_or_active_prefix",
                        "runtime_version": "0.180.0","compatible_numbered_records": hosted::turn::NUMBERED_VERSIONS,"interrupted_prefix":true,
                        "late_command_completion":true
                    });
                }
                value["integration"] = json!(match s.source {
                    CODEX_DESKTOP => "app_server",
                    ANTIGRAVITY => "acp",
                    CLAUDE_TRANSCRIPT => "agent_sdk",
                    _ => unreachable!(),
                });
            }
            if harness == agent_run_tracker::codex_meter::HARNESS && s.source == CODEX_CLI {
                value["process_meter"] = json!({
                    "runtime_version": agent_run_tracker::codex_meter::VERSION,
                    "scope": "root_thread",
                    "primary_sources": [CODEX_DESKTOP,CODEX_CLI],
                    "requires": ["--repo","--data-repo","--run","--runtime","--evidence-file","--primary-source","--expect-selection"],
                    "exec": ["--execution-id"],
                    "rollout": ["--from-ordinal","--to-ordinal"]
                });
            }
            value["locate"] = match location(harness, s.source) {
                Ok(Some(layout)) => json!({
                    "supported": true, "root": layout.root_hint(),
                    "required_args": ["--harness", "--source", "--sessions-root", "--source-anchor"],
                    "local_output": "--local",
                }),
                _ => json!({"supported": false}),
            };
            value
        }).collect();
        report["harness_version_required"] = json!(false);
        if !sources.is_empty() {
            report["preview"] = if harness == T3 {
                json!(timeline)
            } else {
                json!(guidance)
            };
        }
        println!("{report}");
    } else if !opts.quiet {
        let lang = opts.lang;
        println!(
            "art {} / agent-run-registry {}  {harness}",
            env!("CARGO_PKG_VERSION"),
            agent_run_registry::VERSION
        );
        if sources.is_empty() {
            println!("{}", lang.text("no-sources"));
            return Ok(());
        }
        if query.selected() {
            query.print(harness, &sources, lang);
            return Ok(());
        }
        for s in sources {
            if let Some(engine) = s.runtime()
                && (harness == T3 || s.source != CLAUDE_TRANSCRIPT)
            {
                lang.field("runtime", 0, engine);
            }
            if harness == T3 && s.source == CLAUDE_TRANSCRIPT {
                println!(
                    "{} ({})  art ingest t3 --run <RUN> --file <FILE> --evidence-file -",
                    s.source, s.format
                );
                continue;
            }
            if harness == T3 {
                println!("{}", lang.text("host-preview"));
            }
            println!(
                "{} ({})  art ingest inspect {} {}",
                s.source,
                s.format,
                s.adapter,
                s.required_args.join(" ")
            );
            for r in s.ranges {
                println!(
                    "  {}",
                    msg!(
                        lang,
                        "inclusive",
                        unit = r.unit,
                        basis = r.basis,
                        start = r.start,
                        end = r.end
                    )
                );
            }
            lang.field(
                "version-source",
                0,
                s.version_source.unwrap_or(&lang.text("unknown")),
            );
            if let Ok(Some(layout)) = location(harness, s.source) {
                lang.field("location",0,format_args!("ingest locate --sessions-root {} --source {} --harness {harness} --source-anchor <ID>",layout.root_hint(),s.source));
            } else {
                lang.field("location", 0, lang.text("explicit-file"));
            }
            if !s.pending_fields.is_empty() {
                lang.field("pending", 0, s.pending_fields.join(", "));
            }
            println!(
                "  {}",
                lang.text(&format!("guidance-{}", s.source.replace('_', "-")))
            );
        }
        println!(
            "{}",
            lang.text(if harness == T3 {
                "host-timeline"
            } else {
                "preview-hint"
            })
        );
        println!("{}", lang.text("workflow-hint"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::{CommandFactory, ValueEnum};
    use std::collections::BTreeSet;

    #[test]
    fn declared_sources_agree_with_both_parsers_and_the_registry() {
        let cli = crate::Cli::command();
        let ingest = cli.find_subcommand("ingest").unwrap();
        let inspect = ingest.find_subcommand("inspect").unwrap();
        let registry = agent_run_registry::harnesses().unwrap();
        let mut sources = BTreeSet::new();
        for s in SOURCES {
            assert!(sources.insert(s.source));
            let key = format!("guidance-{}", s.source.replace('_', "-"));
            for text in [
                include_str!("../locales/en/cli.ftl"),
                include_str!("../locales/zh-CN/cli.ftl"),
            ] {
                assert!(text.contains(&format!("\n{key} = ")), "missing {key}");
            }
            assert!(!s.harnesses.is_empty());
            assert!(s.harnesses.iter().all(|id| registry.contains(id)));
            if let Some(id) = s.runtime() {
                assert!(agent_run_registry::runtimes().unwrap().contains(id));
            }
            for flag in s
                .required_args
                .iter()
                .copied()
                .chain(s.ranges.iter().flat_map(|r| [r.start, r.end]))
            {
                let commands = if s.inspect_only {
                    vec![inspect]
                } else {
                    let import = ingest.find_subcommand(s.adapter).unwrap();
                    vec![import, inspect]
                };
                for command in commands {
                    assert!(
                        command
                            .get_arguments()
                            .any(|arg| arg.get_long() == flag.strip_prefix("--")),
                        "{} missing {flag} for {}",
                        command.get_name(),
                        s.source
                    );
                }
            }
        }
        let adapters: BTreeSet<_> = CliAdapterKind::value_variants()
            .iter()
            .map(|kind| kind.to_possible_value().unwrap().get_name().to_owned())
            .collect();
        assert_eq!(
            adapters,
            SOURCES.iter().map(|s| s.adapter.to_owned()).collect()
        );
    }
}
