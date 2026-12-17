//! Locale selection and embedded terminal messages. No repository state is read.
//! Machine output and persisted records never go through this module.
#[cfg(test)]
mod tests;

use fluent_bundle::{FluentArgs, FluentResource, concurrent::FluentBundle};
use std::{env, ffi::OsStr, sync::LazyLock};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Lang {
    En,
    Zh,
}

type Bundle = FluentBundle<FluentResource>;
static EN: LazyLock<Bundle> = LazyLock::new(|| Lang::En.bundle());
static ZH: LazyLock<Bundle> = LazyLock::new(|| Lang::Zh.bundle());

macro_rules! catalog {
    ($locale:literal) => {
        [
            include_str!(concat!("../locales/", $locale, "/help.ftl")),
            include_str!(concat!("../locales/", $locale, "/cli.ftl")),
            include_str!(concat!("../locales/", $locale, "/report.ftl")),
            include_str!(concat!("../locales/", $locale, "/errors.ftl")),
        ]
    };
}

// Pass exact, already formatted values. Converting u64 counters to Fluent's f64
// would lose precision and reformatting IDs or command fragments is unsafe.
macro_rules! msg {
    ($lang:expr, $key:expr, $($name:ident = $value:expr),+ $(,)?) => {{
        let mut args = fluent_bundle::FluentArgs::new();
        $(args.set(stringify!($name), ($value).to_string());)+
        $lang.message($key, Some(&args))
    }};
}

pub(crate) fn padded(s: &str, width: usize, right: bool) -> String {
    use unicode_width::UnicodeWidthStr;
    let pad = " ".repeat(width.saturating_sub(s.width()));
    if right {
        format!("{pad}{s}")
    } else {
        format!("{s}{pad}")
    }
}

mod diagnostics;

impl Lang {
    pub(crate) fn field(self, key: &str, width: usize, value: impl std::fmt::Display) {
        println!("  {}: {value}", padded(&self.text(key), width, false));
    }
    fn resources(self) -> [&'static str; 4] {
        match self {
            Self::En => catalog!("en"),
            Self::Zh => catalog!("zh-CN"),
        }
    }

    fn bundle(self) -> Bundle {
        let id: unic_langid::LanguageIdentifier = match self {
            Self::En => "en",
            Self::Zh => "zh-CN",
        }
        .parse()
        .expect("valid embedded language tag");
        let mut bundle = Bundle::new_concurrent(vec![id]);
        // Both supported languages are LTR. Keep CLI arguments copyable.
        bundle.set_use_isolating(false);
        for source in self.resources() {
            let resource = FluentResource::try_new(source.to_owned()).expect("valid embedded FTL");
            bundle
                .add_resource(resource)
                .expect("unique message identifiers");
        }
        bundle
    }

    pub(crate) fn has(self, key: &str) -> bool {
        let bundle = match self {
            Self::En => &*EN,
            Self::Zh => &*ZH,
        };
        bundle.has_message(key)
    }
    fn lookup(self, key: &str, args: Option<&FluentArgs<'_>>) -> Option<String> {
        let bundle = match self {
            Self::En => &*EN,
            Self::Zh => &*ZH,
        };
        let pattern = bundle.get_message(key)?.value()?;
        let mut errors = Vec::new();
        let value = bundle.format_pattern(pattern, args, &mut errors);
        errors.is_empty().then(|| value.into_owned())
    }

    pub(crate) fn message(self, key: &str, args: Option<&FluentArgs<'_>>) -> String {
        self.lookup(key, args)
            .or_else(|| Self::En.lookup(key, args))
            .unwrap_or_else(|| key.to_owned())
    }

    pub(crate) fn text(self, key: &str) -> String {
        self.message(key, None)
    }

    pub(crate) fn resolve(flag: Option<&str>) -> Self {
        let setting = env::var("ART_LANG").ok();
        let c_locale = cfg!(unix)
            && ["LC_ALL", "LC_MESSAGES", "LANG"]
                .into_iter()
                .filter_map(|k| env::var(k).ok())
                .find(|s| !s.is_empty())
                .is_some_and(|s| matches!(s.split('.').next(), Some("C" | "POSIX")));
        resolve(flag, setting.as_deref(), c_locale, sys_locale::get_locales)
    }
}

fn resolve<I: Iterator<Item = String>>(
    flag: Option<&str>,
    setting: Option<&str>,
    c_locale: bool,
    system: impl FnOnce() -> I,
) -> Lang {
    match flag.or(setting) {
        Some("en") => return Lang::En,
        Some("zh-CN") => return Lang::Zh,
        _ => {}
    }
    if c_locale {
        return Lang::En;
    }
    system()
        .find_map(|s| {
            let locale = s
                .split(['.', '@'])
                .next()?
                .replace('_', "-")
                .to_ascii_lowercase();
            match locale.as_str() {
                "zh" | "zh-cn" | "zh-sg" | "zh-hans" => Some(Lang::Zh),
                "c" | "posix" | "en" => Some(Lang::En),
                tag if tag.starts_with("zh-hans-") => Some(Lang::Zh),
                tag if tag.starts_with("en-") => Some(Lang::En),
                _ => None,
            }
        })
        .unwrap_or(Lang::En)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct LanguageFlag {
    pub(crate) value: String,
    // Positions in the argument list, excluding argv[0].
    pub(crate) tokens: std::ops::Range<usize>,
}

// clap may return help or an error before a typed Cli exists. Read only the
// language flag, keeping all other arguments as native OsStrings.
pub(crate) fn requested<I: IntoIterator<Item = impl AsRef<OsStr>>>(
    args: I,
) -> Result<Option<LanguageFlag>, ()> {
    let mut selected = None;
    let mut it = args
        .into_iter()
        .take_while(|a| a.as_ref() != "--")
        .enumerate();
    while let Some((index, arg)) = it.next() {
        let (code, width) = if arg.as_ref() == "--lang" {
            let (_, value) = it.next().ok_or(())?;
            (value.as_ref().to_str().ok_or(())?.to_owned(), 2)
        } else if let Some(s) = arg
            .as_ref()
            .to_str()
            .and_then(|s| s.strip_prefix("--lang="))
        {
            (s.to_owned(), 1)
        } else {
            continue;
        };
        if selected.is_some() || !matches!(code.as_str(), "en" | "zh-CN" | "auto") {
            return Err(());
        }
        selected = Some(LanguageFlag {
            value: code,
            tokens: index..index + width,
        });
    }
    Ok(selected)
}
