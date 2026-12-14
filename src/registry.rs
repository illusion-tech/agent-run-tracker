//! Stateless CLI over the registries embedded in this build.
use agent_run_registry::{
    Lookup, MatchKind, RegistryError, Unregistered, VERSION, harnesses, models,
};
use clap::{Args, Subcommand};
use serde::Serialize;
use serde_json::json;

use crate::{CliError, GlobalOpts, WriteError};

#[derive(Subcommand)]
pub(super) enum Command {
    /// 按规范 ID、提示、别名、短名或片段查候选。查询不替用户选择。
    Lookup(Inputs),
    /// 只接受精确的已登记 ID。任一项不符合时报告所有输入并退出 2。
    Check(Inputs),
}

#[derive(Args)]
#[group(required = true, multiple = true)]
pub(super) struct Inputs {
    /// 执行框架与入口（如 openai/codex/desktop）。
    #[arg(long)]
    harness: Option<String>,
    /// 模型（如 minimax/MiniMax-M4）。
    #[arg(long)]
    model: Option<String>,
}

#[derive(Serialize)]
struct Field<'a> {
    input: &'a str,
    valid: bool,
    #[serde(rename = "match", skip_serializing_if = "Option::is_none")]
    kind: Option<&'static str>,
    candidates: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    refine: Option<&'static str>,
}

impl<'a> Field<'a> {
    fn lookup(input: &'a str, result: Lookup) -> Self {
        let kind = match result.kind {
            MatchKind::Exact => "exact",
            MatchKind::Hint => "hint",
            MatchKind::Alias => "alias",
            MatchKind::ShortName => "short_name",
            MatchKind::CaseVariant => "case_variant",
            MatchKind::Fragment => "fragment",
            MatchKind::Unknown => "unknown",
        };
        Self {
            input,
            valid: result.kind == MatchKind::Exact,
            kind: Some(kind),
            candidates: result.candidates,
            refine: result
                .truncated
                .then_some("结果已截断，请提供更长的名称或完整 ID"),
        }
    }

    fn check(input: &'a str, result: Result<(), Unregistered>) -> Self {
        Self {
            input,
            valid: result.is_ok(),
            kind: None,
            candidates: result.err().map(|e| e.candidates).unwrap_or_default(),
            refine: None,
        }
    }

    fn describe(&self, name: &str) -> String {
        let status = self
            .kind
            .unwrap_or(if self.valid { "valid" } else { "invalid" });
        let mut line = format!("{name} {:?} [{status}]", self.input);
        if !self.candidates.is_empty() {
            line.push_str(&format!("  {}", self.candidates.join(", ")));
        }
        if let Some(hint) = self.refine {
            line.push_str(&format!("  {hint}"));
        }
        line
    }
}

pub(super) fn execute(command: Command, opts: &GlobalOpts) -> Result<(), CliError> {
    let (inputs, strict) = match command {
        Command::Lookup(inputs) => (inputs, false),
        Command::Check(inputs) => (inputs, true),
    };
    let mut report = json!({"ok": true, "registry_version": VERSION});
    let mut lines = vec![format!("agent-run-registry {VERSION}")];
    let mut valid = true;
    let mut add = |key: &str, field: Field<'_>| {
        valid &= field.valid;
        if opts.json {
            report[key] = json!(field);
        } else {
            lines.push(field.describe(key));
        }
    };
    let unavailable = |err: RegistryError| CliError::Runtime(err.to_string());
    if let Some(input) = inputs.harness.as_deref() {
        let registry = harnesses().map_err(unavailable)?;
        add(
            "harness",
            if strict {
                Field::check(input, registry.check(input))
            } else {
                Field::lookup(input, registry.lookup(input))
            },
        );
    }
    if let Some(input) = inputs.model.as_deref() {
        let registry = models().map_err(unavailable)?;
        add(
            "model",
            if strict {
                Field::check(input, registry.check(input))
            } else {
                Field::lookup(input, registry.lookup(input))
            },
        );
    }
    if strict && !valid {
        let reason = if opts.json {
            "请核对未精确登记的 ID，候选仅供参考".to_owned()
        } else {
            lines.join("\n")
        };
        return Err(CliError::Detailed(WriteError::Validation(reason), report));
    }
    if opts.json {
        println!("{report}");
    } else if !opts.quiet {
        println!("{}", lines.join("\n"));
    }
    Ok(())
}
