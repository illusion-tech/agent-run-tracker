//! Only build a translated command tree for help. Ordinary parsing and JSON
//! diagnostics keep clap's unmodified syntax and error context.
use crate::{Cli, i18n::Lang};
use clap::{Arg, Command, CommandFactory, error::ErrorKind};

fn arg_key(path: &str, arg: &Arg) -> String {
    let id = arg.get_id().as_str().replace('_', "-");
    let scoped = format!("arg-{path}-{id}");
    if Lang::En.has(&scoped) {
        scoped
    } else {
        format!("arg-{id}")
    }
}

// clap mirrors the command tree below its synthesized help commands.
// A mirrored child uses the same key as the command it documents.
fn child_path(path: &str, name: &str) -> String {
    match name {
        "help" => path.to_owned(),
        _ if path == "art" => name.to_owned(),
        _ => format!("{path}-{name}"),
    }
}

pub(super) fn localize(cmd: Command, path: &str, lang: Lang) -> Command {
    let about = if cmd.get_name() == "help" {
        lang.text("help-help")
    } else {
        lang.text(&format!("help-{path}"))
    };
    let mut cmd = cmd
        .about(about)
        .subcommand_help_heading(lang.text("commands"))
        .help_template(format!(
            "{{before-help}}{{about-with-newline}}\n{}: {{usage}}\n\n{{all-args}}{{after-help}}",
            lang.text("usage")
        ))
        .mut_subcommands(|sub| {
            let child = child_path(path, sub.get_name());
            localize(sub, &child, lang)
        })
        .mut_args(|arg| {
            let arg = if arg.get_id() == "lang" {
                arg.hide(false)
            } else {
                arg
            };
            let mut text = lang.text(&arg_key(path, &arg));
            let section = if arg.is_positional() {
                "arguments"
            } else {
                "options"
            };
            let values = arg.get_possible_values();
            if !values.is_empty() && !arg.is_hide_possible_values_set() {
                let list = values
                    .iter()
                    .filter(|v| !v.is_hide_set())
                    .map(|v| v.get_name())
                    .collect::<Vec<_>>()
                    .join(", ");
                text.push_str(&format!(" [{}: {list}]", lang.text("values")));
            }
            if arg.get_action().takes_values()
                && !arg.is_hide_default_value_set()
                && !arg.get_default_values().is_empty()
            {
                let list = arg
                    .get_default_values()
                    .iter()
                    .map(|v| v.to_string_lossy())
                    .collect::<Vec<_>>()
                    .join(", ");
                text.push_str(&format!(" [{}: {list}]", lang.text("default")));
            }
            arg.help(text)
                .help_heading(lang.text(section))
                .hide_default_value(true)
                .hide_possible_values(true)
        });
    if path == "ingest-inspect"
        && let Some(example) = cmd.get_after_help()
    {
        let text = format!("{example}\n{}", lang.text("inspect-safety"));
        cmd = cmd.after_help(text);
    }
    if path == "ingest-t3" {
        let example = r#"{"schema_version":1,"fromOrdinal":1,"toOrdinal":1,"pages":[{"thread":{"threadId":"demo","runCount":1}}],"bindings":[]}"#;
        cmd = cmd.after_help(format!("{}\n{example}", lang.text("t3-plan-example")));
    }
    cmd
}

// A trailing --lang counts as an argument to clap. With no other options
// in the group it replaces v0.7.0's full subcommand help with a short error.
// After private diagnostics have been handled, retry only this error without
// the validated selector. Never dispatch a command or replace other errors.
pub(super) fn json_error(err: &clap::Error, flag: Option<&crate::i18n::LanguageFlag>) -> String {
    if err.kind() == ErrorKind::MissingSubcommand
        && let Some(flag) = flag
    {
        let mut argv: Vec<_> = std::env::args_os().collect();
        argv.drain(flag.tokens.start + 1..flag.tokens.end + 1);
        if let Err(help) = Cli::command().try_get_matches_from(argv)
            && help.kind() == ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
        {
            return help.to_string();
        }
    }
    err.to_string()
}

pub(super) fn display(original: clap::Error, lang: Lang) -> ! {
    // Build first so synthesized help, version and inherited flags are included.
    let mut cmd = Cli::command();
    cmd.build();
    if let Err(translated) = localize(cmd, "art", lang).try_get_matches()
        && translated.kind() == original.kind()
    {
        translated.exit()
    }
    original.exit()
}

pub(super) fn usage_error(err: &clap::Error, lang: Lang) {
    use clap::error::ContextKind;
    let key = match err.kind() {
        ErrorKind::ArgumentConflict => "parse-conflict",
        ErrorKind::MissingRequiredArgument | ErrorKind::TooFewValues => "parse-required",
        ErrorKind::UnknownArgument => "parse-unknown",
        ErrorKind::InvalidSubcommand | ErrorKind::MissingSubcommand => "parse-command",
        ErrorKind::InvalidValue | ErrorKind::ValueValidation | ErrorKind::TooManyValues => {
            "parse-value"
        }
        _ => "parse-invalid",
    };
    let reason = if let Some(clap::error::ContextValue::String(id)) = err.get(ContextKind::Custom) {
        lang.text(id)
    } else {
        lang.text(key)
    };
    let option = err
        .get(ContextKind::InvalidArg)
        .or_else(|| err.get(ContextKind::InvalidSubcommand));
    let detail = match (option, err.get(ContextKind::PriorArg)) {
        (Some(arg), Some(prior)) => format!(" {arg} / {prior}"),
        (Some(arg), None) => format!(" {arg}"),
        _ => String::new(),
    };
    eprintln!("{}: {reason}{detail}", lang.text("error"));
    if let Some(values) = err.get(ContextKind::ValidValue)
        && !values.to_string().is_empty()
    {
        eprintln!("{}: {values}", lang.text("values"));
    }
    if let Some(usage) = err.get(ContextKind::Usage) {
        let text = usage.to_string();
        eprintln!(
            "{}: {}",
            lang.text("usage"),
            text.strip_prefix("Usage: ").unwrap_or(&text)
        );
    }
    eprintln!("{}", lang.text("parse-help"));
}

#[cfg(test)]
#[test]
fn help_covers_the_entire_command_tree() {
    fn check(cmd: &Command, path: &str, lang: Lang) {
        assert!(lang.has(&format!("help-{path}")), "{path}");
        for arg in cmd.get_arguments() {
            let key = arg_key(path, arg);
            assert!(lang.has(&key), "{path}: {key}");
        }
        for child in cmd.get_subcommands() {
            if child.get_name() == "help" {
                assert!(lang.has("help-help"));
            }
            check(child, &child_path(path, child.get_name()), lang);
        }
    }
    let mut cmd = Cli::command();
    cmd.build();
    for lang in [Lang::En, Lang::Zh] {
        check(&cmd, "art", lang);
    }
}
