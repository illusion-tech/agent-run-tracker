//! Stateless CLI over the registries embedded in this build.
use std::collections::{BTreeMap, BTreeSet};

use agent_run_registry::{
    Lookup, MatchKind, PricelistRegistry, RegistryError, Unregistered, VERSION, harnesses, models,
    pricelist,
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
    #[command(add = receipt!(Offline; ok: boolean, registry_version: string))]
    Lookup(Inputs),
    /// 只接受精确的已登记 ID。任一项不符合时报告所有输入并退出 2。
    #[command(
        after_help = "art --json registry check --harness minimax/minimax-code/desktop --model minimax/MiniMax-M4"
    )]
    #[command(add = receipt!(Offline; ok: boolean, registry_version: string))]
    Check(Inputs),
    /// 查看内置公开参考价格表或按模型/日期查询有效单价。
    #[command(
        after_help = "art --json registry pricelist\nart --json registry pricelist --model google/gemini-4-neon --date 2027-01-12"
    )]
    #[command(add = receipt!(Offline; ok: boolean, registry_version: string, pricelist_version: string, currency: string))]
    Pricelist(PricelistArgs),
}

#[derive(Args)]
pub(super) struct PricelistArgs {
    #[arg(long)]
    model: Option<String>,
    #[arg(long)]
    date: Option<String>,
}

#[derive(Args)]
#[group(required = true, multiple = true)]
pub(super) struct Inputs {
    #[arg(long)]
    harness: Option<String>,
    #[arg(long)]
    runtime: Option<String>,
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
    let unavailable = |err: RegistryError| CliError::Runtime(err.to_string());
    let (inputs, strict) = match command {
        Command::Lookup(inputs) => (inputs, false),
        Command::Check(inputs) => {
            pricelist().map_err(unavailable)?;
            (inputs, true)
        }
        Command::Pricelist(args) => return execute_pricelist(args, opts),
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
    if let Some(input) = inputs.runtime.as_deref() {
        let registry = agent_run_registry::runtimes().map_err(unavailable)?;
        add(
            "runtime",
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
        return Err(
            CliError::Detailed(WriteError::Validation(reason), report).coded("unregistered_id")
        );
    }
    if opts.json {
        println!("{report}");
    } else if !opts.quiet {
        println!("{}", lines.join("\n"));
    }
    Ok(())
}

fn format_price(value: Option<f64>) -> String {
    value.map_or_else(|| "null".to_owned(), |v| v.to_string())
}

fn execute_pricelist(args: PricelistArgs, opts: &GlobalOpts) -> Result<(), CliError> {
    let unavailable = |err: RegistryError| CliError::Runtime(err.to_string());
    let pl = pricelist().map_err(unavailable)?;
    if let Some(date) = args.date.as_deref()
        && !PricelistRegistry::is_valid_date(date)
    {
        return Err(CliError::from(WriteError::Validation(format!(
            "无效日期 `{date}`，期望 YYYY-MM-DD"
        ))));
    }
    if let Some(model) = args.model.as_deref()
        && pl.timeline(model).is_none()
    {
        return Err(CliError::from(WriteError::Validation(format!(
            "公开参考价格表中未收录模型 `{model}`"
        ))));
    }

    let mut report = json!({
        "ok": true,
        "registry_version": VERSION,
        "schema_version": pl.schema_version(),
        "pricelist_version": pl.pricelist_version(),
        "currency": pl.currency(),
        "unit": pl.unit(),
        "note": pl.note(),
    });
    let mut lines = vec![format!(
        "agent-run-registry {VERSION} pricelist_version={} currency={} unit={}",
        pl.pricelist_version(),
        pl.currency(),
        pl.unit()
    )];

    match (args.model.as_deref(), args.date.as_deref()) {
        (Some(model), Some(date)) => {
            let entry = pl.lookup(model, date).map(|found| found.entry.clone());
            report["model"] = json!(model);
            report["date"] = json!(date);
            report["entry"] = json!(entry);
            match entry {
                Some(entry) => lines.push(format!(
                    "model={model} effective_date={} checked_at={} input={} cache_read={} cache_write={} output={} tier={} source={}",
                    entry.effective_date,
                    entry.checked_at,
                    format_price(entry.input),
                    format_price(entry.cache_read),
                    format_price(entry.cache_write),
                    format_price(entry.output),
                    entry.tier,
                    entry.source
                )),
                None => lines.push(format!(
                    "model={model} date={date} entry=none_before_effective_date"
                )),
            }
        }
        (Some(model), None) => {
            let entries = pl.timeline(model).unwrap_or(&[]);
            report["model"] = json!(model);
            report["entries"] = json!(entries);
            for entry in entries {
                lines.push(format!(
                    "model={model} effective_date={} checked_at={} input={} cache_read={} cache_write={} output={} tier={} source={}",
                    entry.effective_date,
                    entry.checked_at,
                    format_price(entry.input),
                    format_price(entry.cache_read),
                    format_price(entry.cache_write),
                    format_price(entry.output),
                    entry.tier,
                    entry.source
                ));
            }
        }
        (None, Some(date)) => {
            let models: BTreeMap<_, _> = pl
                .models()
                .keys()
                .map(|id| {
                    let entry = pl.lookup(id, date).map(|found| found.entry.clone());
                    (id.clone(), entry)
                })
                .collect();
            report["date"] = json!(date);
            report["models"] = json!(models);
            for (id, entry) in &models {
                match entry {
                    Some(entry) => lines.push(format!(
                        "model={id} effective_date={} checked_at={} input={} cache_read={} cache_write={} output={} tier={} source={}",
                        entry.effective_date,
                        entry.checked_at,
                        format_price(entry.input),
                        format_price(entry.cache_read),
                        format_price(entry.cache_write),
                        format_price(entry.output),
                        entry.tier,
                        entry.source
                    )),
                    None => lines.push(format!("model={id} date={date} entry=none")),
                }
            }
        }
        (None, None) => {
            report["models"] = json!(pl.models());
            for (id, entries) in pl.models() {
                for entry in entries {
                    lines.push(format!(
                        "model={id} effective_date={} checked_at={} input={} cache_read={} cache_write={} output={} tier={} source={}",
                        entry.effective_date,
                        entry.checked_at,
                        format_price(entry.input),
                        format_price(entry.cache_read),
                        format_price(entry.cache_write),
                        format_price(entry.output),
                        entry.tier,
                        entry.source
                    ));
                }
            }
        }
    }

    if opts.json {
        println!("{report}");
    } else if !opts.quiet {
        println!("{}", lines.join("\n"));
    }
    Ok(())
}
