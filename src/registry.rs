//! Stateless CLI over the registries embedded in this build.
use std::collections::{BTreeMap, BTreeSet};

use agent_run_registry::{
    Lookup, MatchKind, RegistryError, Unregistered, VERSION, harnesses, models,
};
use clap::{Args, Subcommand};
use serde::Serialize;
use serde_json::json;

use crate::{CliError, GlobalOpts, WriteError, capabilities};

#[derive(Subcommand)]
pub(super) enum Command {
    /// 查找候选 ID 和各执行入口的适配器。请核对实际使用的入口和模型。
    #[command(
        after_help = "art --json registry lookup --harness \"MiniMax Code\" --model MiniMax-M4\nart --json ingest capabilities --harness minimax/minimax-code/desktop"
    )]
    Lookup(Inputs),
    /// 只接受精确的已登记 ID。任一项不符合时报告所有输入并退出 2。
    #[command(
        after_help = "art --json registry check --harness minimax/minimax-code/desktop --model minimax/MiniMax-M4"
    )]
    Check(Inputs),
}

#[derive(Args)]
#[group(required = true, multiple = true)]
pub(super) struct Inputs {
    #[arg(long)]
    harness: Option<String>,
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
    adapters: Option<BTreeMap<String, BTreeSet<&'static str>>>,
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
            adapters: None,
            refine: result
                .truncated
                .then_some("结果已截断，请提供更长的名称或完整 ID"),
        }
    }

    fn with_adapters(mut self) -> Self {
        self.adapters = Some(
            self.candidates
                .iter()
                .map(|id| (id.clone(), capabilities::adapters_for(id)))
                .collect(),
        );
        self
    }

    fn check(input: &'a str, result: Result<(), Unregistered>) -> Self {
        Self {
            input,
            valid: result.is_ok(),
            kind: None,
            candidates: result.err().map(|e| e.candidates).unwrap_or_default(),
            adapters: None,
            refine: None,
        }
    }

    fn describe(&self, lang: crate::Lang, name: &str) -> String {
        let status = self
            .kind
            .map(str::to_owned)
            .unwrap_or_else(|| lang.text(if self.valid { "valid" } else { "invalid" }));
        let mut line = format!("{} {:?} [{status}]", lang.text(name), self.input);
        if let Some(by_id) = &self.adapters {
            for (id, adapters) in by_id {
                let names = if adapters.is_empty() {
                    lang.text("no-adapters")
                } else {
                    adapters.iter().copied().collect::<Vec<_>>().join(", ")
                };
                line.push_str(&format!("\n  {id}  [{names}]"));
            }
            if !by_id.is_empty() {
                line.push_str(&format!("\n  {}", lang.text("capabilities-hint")));
            }
        } else if !self.candidates.is_empty() {
            line.push_str(&format!("  {}", self.candidates.join(", ")));
        }
        if self.refine.is_some() {
            line.push_str(&format!("  {}", lang.text("refine")));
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
            lines.push(field.describe(opts.lang, key));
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
                Field::lookup(input, registry.lookup(input)).with_adapters()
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
