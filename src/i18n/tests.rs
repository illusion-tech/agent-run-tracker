use super::*;
use fluent_syntax::ast::{Entry, Expression, InlineExpression, Pattern, PatternElement};
use std::collections::{BTreeMap, BTreeSet};

#[test]
fn explicit_selection_then_environment_then_system_preferences() {
    use Lang::*;
    let choose = |flag, env, locales: &[&str]| {
        resolve(flag, env, false, || locales.iter().map(|s| s.to_string()))
    };
    assert_eq!(choose(Some("en"), Some("zh-CN"), &["zh"]), En);
    assert_eq!(choose(Some("zh-CN"), Some("en"), &["en"]), Zh);
    assert_eq!(choose(Some("auto"), Some("zh-CN"), &["en-US"]), En);
    assert_eq!(choose(None, Some("zh-CN"), &["en-US"]), Zh);
    for env in [None, Some(""), Some("auto"), Some("unsupported")] {
        for tag in ["zh", "zh_CN.UTF-8", "zh-Hans", "zh-Hans-CN", "ZH-sg"] {
            assert_eq!(choose(None, env, &["fr-FR", tag, "en"]), Zh);
            assert_eq!(choose(None, env, &["en-GB", tag]), En);
        }
    }
    for locale in ["C", "C.UTF-8", "POSIX"] {
        assert_eq!(choose(None, None, &[locale, "zh-CN"]), En);
    }
    assert_eq!(choose(None, None, &["zh-Hant", "zh-TW", "zh-HK", "ja"]), En);
    assert_eq!(choose(None, None, &[]), En);
    assert_eq!(
        resolve(None, None, true, || std::iter::once("zh".into())),
        En
    );
    assert_eq!(resolve(None, Some("zh-CN"), true, std::iter::empty), Zh);
}

#[test]
fn flag_scan_stops_at_the_option_terminator() {
    assert_eq!(
        requested(["report", "--lang", "en", "--", "--lang=zh-CN"]),
        Ok(Some(LanguageFlag {
            value: "en".into(),
            tokens: 1..3
        }))
    );
    assert_eq!(requested(["--", "--lang=bogus"]), Ok(None));
    assert_eq!(
        requested(["--lang=auto"]),
        Ok(Some(LanguageFlag {
            value: "auto".into(),
            tokens: 0..1
        }))
    );
    for args in [
        &["--lang"][..],
        &["--lang="],
        &["--lang", "--", "en"],
        &["--lang", "en", "run", "--lang=en"],
        &["--lang=zh"],
    ] {
        assert!(requested(args).is_err());
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        assert_eq!(
            requested([OsStr::from_bytes(b"/tmp/\xff"), OsStr::new("--lang=zh-CN")]),
            Ok(Some(LanguageFlag {
                value: "zh-CN".into(),
                tokens: 1..2
            }))
        );
    }
}

fn variables<'a>(pattern: &Pattern<&'a str>, names: &mut BTreeSet<&'a str>) {
    for element in &pattern.elements {
        if let PatternElement::Placeable { expression } = element {
            let inline = match expression {
                Expression::Inline(expr) => expr,
                Expression::Select { selector, variants } => {
                    for variant in variants {
                        variables(&variant.value, names);
                    }
                    selector
                }
            };
            match inline {
                InlineExpression::VariableReference { id } => {
                    names.insert(id.name);
                }
                InlineExpression::StringLiteral { .. } => {}
                _ => panic!("unsupported expression in the terminal catalogs: {inline:?}"),
            }
        }
    }
}

fn check_catalog(lang: Lang) -> BTreeMap<&'static str, BTreeSet<&'static str>> {
    let mut messages = BTreeMap::new();
    for source in lang.resources() {
        let resource = fluent_syntax::parser::parse(source).expect("valid FTL");
        for entry in resource.body {
            let Entry::Message(message) = entry else {
                continue;
            };
            let key = message.id.name;
            assert!(message.attributes.is_empty(), "{key}");
            let mut vars = BTreeSet::new();
            variables(&message.value.expect("message value"), &mut vars);
            for form in ["one", "other"] {
                let mut args = FluentArgs::new();
                for &name in &vars {
                    args.set(name, if name == "form" { form } else { "123" });
                }
                let rendered = lang
                    .lookup(key, Some(&args))
                    .unwrap_or_else(|| panic!("{lang:?} {key}"));
                assert!(!rendered.trim().is_empty(), "{key}");
            }
            // English quantities have a grammatical selector. Chinese needs
            // only the numeric placeholder, which must match in both locales.
            if key.starts_with("qty-") && lang == Lang::En {
                assert!(vars.remove("form"));
            }
            assert!(messages.insert(key, vars).is_none(), "duplicate {key}");
        }
    }
    messages
}

#[test]
fn catalogs_have_matching_keys_and_arguments_and_render_without_fallback() {
    let en = check_catalog(Lang::En);
    let zh = check_catalog(Lang::Zh);
    for key in en.keys().chain(zh.keys()) {
        assert_eq!(en.get(key), zh.get(key), "{key}");
    }
}
