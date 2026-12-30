//! Where this build comes from: `art --version` and `art version`.
//!
//! `build.rs` records the facts; an empty value is unknown and reported as
//! null. They identify a build for checks against a pinned release, such as
//! the telemetry Skill's. They are self-reported and prove nothing against a
//! modified source tree.
use agent_run_tracker::pin::{LocalBuild, PinCheck, PinStatus};
use serde::Serialize;

use crate::i18n::Lang;
use crate::{CliError, GlobalOpts};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct BuildInfo {
    version: &'static str,
    commit: Option<&'static str>,
    commit_date: Option<&'static str>,
    dirty: Option<bool>,
    /// `git`, `crates_io`, `registry`, `package` or `unknown`: a Cargo
    /// package that Cargo downloaded from crates.io, one from another
    /// registry, or another one, such as one that `cargo package` made.
    source: &'static str,
    profile: &'static str,
    target: &'static str,
    rustc: Option<&'static str>,
    registry_version: &'static str,
}

fn known(value: &'static str) -> Option<&'static str> {
    (!value.is_empty()).then_some(value)
}

/// The facts of this binary.
pub(super) fn build() -> BuildInfo {
    BuildInfo {
        version: env!("CARGO_PKG_VERSION"),
        commit: known(env!("ART_BUILD_COMMIT")),
        commit_date: known(env!("ART_BUILD_COMMIT_DATE")),
        dirty: match env!("ART_BUILD_DIRTY") {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        },
        source: env!("ART_BUILD_SOURCE"),
        profile: env!("ART_BUILD_PROFILE"),
        target: env!("ART_BUILD_TARGET"),
        rustc: known(env!("ART_BUILD_RUSTC")),
        registry_version: agent_run_registry::VERSION,
    }
}

impl BuildInfo {
    /// The facts a pin is compared with.
    pub(super) fn local(&self) -> LocalBuild {
        LocalBuild {
            version: self.version.to_owned(),
            source: self.source.to_owned(),
            commit: self.commit.map(str::to_owned),
            dirty: self.dirty,
        }
    }

    /// The version and enough of its origin to tell builds apart:
    /// `0.8.0 (0fc14f4 2026-12-18)`, `0.8.0 (88cb9ef-dirty 2026-12-19)`,
    /// `0.8.0 (crates.io)`, `0.8.0 (registry)`, `0.8.0 (package)` or
    /// `0.8.0 (source unknown)`.
    pub(super) fn short(&self) -> String {
        let origin = match (self.source, self.commit, self.commit_date, self.dirty) {
            ("git", Some(commit), Some(date), Some(dirty)) => {
                let prefix = commit.get(..7).unwrap_or(commit);
                let dirty = if dirty { "-dirty" } else { "" };
                format!("{prefix}{dirty} {date}")
            }
            ("crates_io", ..) => "crates.io".to_owned(),
            ("registry" | "package", ..) => self.source.to_owned(),
            _ => "source unknown".to_owned(),
        };
        format!("{} ({origin})", self.version)
    }

    /// `key: value` lines named like the JSON fields, after the short line.
    fn lines(&self) -> Vec<String> {
        let text = |value: Option<&str>| value.unwrap_or("null").to_owned();
        vec![
            format!("art {}", self.short()),
            format!("version: {}", self.version),
            format!("commit: {}", text(self.commit)),
            format!("commit_date: {}", text(self.commit_date)),
            format!(
                "dirty: {}",
                self.dirty
                    .map_or_else(|| "null".to_owned(), |d| d.to_string())
            ),
            format!("source: {}", self.source),
            format!("profile: {}", self.profile),
            format!("target: {}", self.target),
            format!("rustc: {}", text(self.rustc)),
            format!("registry_version: {}", self.registry_version),
        ]
    }
}

pub(super) fn execute(opts: &GlobalOpts) -> Result<(), CliError> {
    let info = build();
    if opts.json {
        println!("{}", serde_json::to_string(&info).expect("serializable"));
    } else if !opts.quiet {
        println!("{}", info.lines().join("\n"));
    }
    Ok(())
}

/// The first seven characters of a commit ID.
fn short(commit: &str) -> &str {
    commit.get(..7).unwrap_or(commit)
}

/// The result of a pin check in words.
pub(super) fn pin_message(check: &PinCheck, lang: Lang) -> String {
    let local = &check.local;
    let revision = check.revision.as_deref().map(short).unwrap_or_default();
    let reason = check.reason.as_deref().unwrap_or_default();
    let install = check.install.as_deref().unwrap_or_default();
    let Some(pinned) = &check.pinned else {
        return match (check.status, reason) {
            (PinStatus::Invalid, _) => {
                msg!(lang, "pin-invalid", revision = revision, reason = reason)
            }
            (_, "no_remote_head") => msg!(
                lang,
                "pin-no-remote-head",
                remote = check.remote.as_deref().unwrap_or("origin")
            ),
            (_, "ambiguous_remote") => lang.text("pin-ambiguous-remote"),
            (_, "pin_unavailable") => msg!(lang, "pin-unavailable", revision = revision),
            (_, "no_file") => msg!(lang, "pin-absent-file", revision = revision),
            _ => lang.text("pin-absent-remote"),
        };
    };
    match (check.status, reason) {
        (PinStatus::Matched, _) => msg!(lang, "pin-matched", pinned = pinned.version),
        (PinStatus::Mismatched, "commit") => msg!(
            lang,
            "pin-commit",
            local = local.version,
            commit = local.commit.as_deref().map(short).unwrap_or_default(),
            pinned = short(&pinned.commit),
            install = install
        ),
        (PinStatus::Mismatched, "dirty") => msg!(
            lang,
            "pin-dirty",
            pinned = pinned.version,
            install = install
        ),
        (PinStatus::Mismatched, _) => msg!(
            lang,
            "pin-version",
            local = local.version,
            pinned = pinned.version,
            install = install
        ),
        (_, "registry_unverified") => msg!(
            lang,
            "pin-registry",
            local = local.version,
            install = install
        ),
        (_, "package_unverified") => msg!(
            lang,
            "pin-package",
            local = local.version,
            install = install
        ),
        _ => msg!(
            lang,
            "pin-unconfirmed",
            local = local.version,
            install = install
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const COMMIT: &str = "0fc14f4f08566b9cb2ec466fd1ae0a1020ec7a9541f0098b4c5b471e6783f98f";

    fn info(source: &'static str, dirty: Option<bool>) -> BuildInfo {
        let git = source == "git";
        BuildInfo {
            version: "0.8.0",
            commit: git.then_some(COMMIT),
            commit_date: git.then_some("2026-12-18"),
            dirty,
            source,
            profile: "release",
            target: "x86_64-unknown-linux-gnu",
            rustc: Some("rustc 1.100.0"),
            registry_version: "0.8.0",
        }
    }

    #[test]
    fn the_short_line_names_the_origin() {
        assert_eq!(
            info("git", Some(false)).short(),
            "0.8.0 (0fc14f4 2026-12-18)"
        );
        assert_eq!(
            info("git", Some(true)).short(),
            "0.8.0 (0fc14f4-dirty 2026-12-18)"
        );
        assert_eq!(info("crates_io", None).short(), "0.8.0 (crates.io)");
        assert_eq!(info("registry", None).short(), "0.8.0 (registry)");
        assert_eq!(info("package", None).short(), "0.8.0 (package)");
        assert_eq!(info("unknown", None).short(), "0.8.0 (source unknown)");
        // A partial checkout is never presented as a commit.
        assert_eq!(info("git", None).short(), "0.8.0 (source unknown)");
    }

    /// Neither another registry nor a local `cargo package` may claim the
    /// crates.io release of the same name and version.
    #[test]
    fn only_a_crates_io_build_claims_crates_io() {
        for source in ["registry", "package"] {
            let build = info(source, None);
            let json = serde_json::to_value(&build).unwrap();
            assert_eq!(json["source"], source);
            assert!(!build.short().contains("crates"), "{}", build.short());
            assert!(build.lines().iter().all(|line| !line.contains("crates")));
        }
    }

    #[test]
    fn unknown_values_are_null() {
        let json = serde_json::to_value(info("package", None)).unwrap();
        assert_eq!(json["commit"], serde_json::Value::Null);
        assert_eq!(json["commit_date"], serde_json::Value::Null);
        assert_eq!(json["dirty"], serde_json::Value::Null);
        let lines = info("package", None).lines();
        assert!(lines.contains(&"commit: null".to_owned()), "{lines:?}");
        assert!(lines.contains(&"dirty: null".to_owned()), "{lines:?}");
    }

    #[test]
    fn this_build_reports_consistent_facts() {
        let info = build();
        assert!(matches!(info.source, "git" | "package" | "unknown"));
        assert_eq!(info.source == "git", info.commit.is_some());
        assert_eq!(info.commit.is_some(), info.commit_date.is_some());
        assert_eq!(info.commit.is_some(), info.dirty.is_some());
        assert!(!info.profile.is_empty() && !info.target.is_empty());
    }

    #[test]
    fn every_pin_result_has_its_own_message() {
        use agent_run_tracker::pin::{Pin, compare};
        let pin = Pin {
            version: "0.8.0".to_owned(),
            commit: COMMIT.to_owned(),
        };
        let build = |version: &str, source: &str, commit: Option<&str>, dirty| LocalBuild {
            version: version.to_owned(),
            source: source.to_owned(),
            commit: commit.map(str::to_owned),
            dirty,
        };
        let other = "1".repeat(64);
        let checks = [
            compare(
                &pin,
                &build("0.8.0", "git", Some(COMMIT), Some(false)),
                None,
            ),
            compare(&pin, &build("0.9.0", "package", None, None), None),
            compare(
                &pin,
                &build("0.8.0", "git", Some(&other), Some(false)),
                None,
            ),
            compare(&pin, &build("0.8.0", "git", Some(COMMIT), Some(true)), None),
            compare(&pin, &build("0.8.0", "unknown", None, None), None),
            compare(&pin, &build("0.8.0", "package", None, None), None),
            compare(&pin, &build("0.8.0", "registry", None, None), None),
        ];
        let absent = |reason: &str| PinCheck {
            status: PinStatus::Absent,
            reason: Some(reason.to_owned()),
            remote: None,
            revision: Some(COMMIT.to_owned()),
            pinned: None,
            local: build("0.8.0", "package", None, None),
            install: None,
        };
        let mut invalid = absent("duplicate field `version`");
        invalid.status = PinStatus::Invalid;
        let mut no_head = absent("no_remote_head");
        no_head.status = PinStatus::Unconfirmed;
        no_head.remote = Some("upstream".to_owned());
        let mut ambiguous = absent("ambiguous_remote");
        ambiguous.status = PinStatus::Unconfirmed;
        let mut unavailable = absent("pin_unavailable");
        unavailable.status = PinStatus::Unconfirmed;
        let others = [
            absent("no_file"),
            absent("no_remote"),
            no_head,
            invalid,
            ambiguous,
            unavailable,
        ];
        for lang in [Lang::En, Lang::Zh] {
            let texts: Vec<String> = checks
                .iter()
                .chain(&others)
                .map(|check| pin_message(check, lang))
                .collect();
            let mut unique = texts.clone();
            unique.sort();
            unique.dedup();
            assert_eq!(unique.len(), texts.len(), "{texts:#?}");
            assert!(texts[1].contains("0.9.0") && texts[1].contains("--version 0.8.0"));
            assert!(texts[2].contains("1111111") && texts[2].contains("0fc14f4"));
            assert!(texts[5].contains("registry") && texts[5].contains("--version 0.8.0"));
            assert!(texts[6].contains("crates.io") && texts[6].contains("--version 0.8.0"));
            assert!(texts[7].contains("0fc14f4") && texts[9].contains("upstream/HEAD"));
            assert!(texts[9].contains("git remote set-head upstream --auto"));
            assert!(texts[10].contains("duplicate field"));
        }
    }
}
