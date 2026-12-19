//! Where this build comes from: `art --version` and `art version`.
//!
//! `build.rs` records the facts; an empty value is unknown and reported as
//! null. They identify a build for checks against a pinned release, such as
//! the telemetry Skill's. They are self-reported and prove nothing against a
//! modified source tree.
use serde::Serialize;

use crate::{CliError, GlobalOpts};

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct BuildInfo {
    version: &'static str,
    commit: Option<&'static str>,
    commit_date: Option<&'static str>,
    dirty: Option<bool>,
    /// `git`, `package` or `unknown`. A `package` build used a Cargo
    /// package: crates.io's, or one that `cargo package` made locally.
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
    /// The version and enough of its origin to tell builds apart:
    /// `0.8.0 (0fc14f4 2026-12-18)`, `0.8.0 (88cb9ef-dirty 2026-12-19)`,
    /// `0.8.0 (package)` or `0.8.0 (source unknown)`.
    pub(super) fn short(&self) -> String {
        let origin = match (self.source, self.commit, self.commit_date, self.dirty) {
            ("git", Some(commit), Some(date), Some(dirty)) => {
                let prefix = commit.get(..7).unwrap_or(commit);
                let dirty = if dirty { "-dirty" } else { "" };
                format!("{prefix}{dirty} {date}")
            }
            ("package", ..) => "package".to_owned(),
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
        assert_eq!(info("package", None).short(), "0.8.0 (package)");
        assert_eq!(info("unknown", None).short(), "0.8.0 (source unknown)");
        // A partial checkout is never presented as a commit.
        assert_eq!(info("git", None).short(), "0.8.0 (source unknown)");
    }

    /// A local `cargo package` yields the same kind of build as crates.io,
    /// so neither form may claim a published release.
    #[test]
    fn a_package_build_never_claims_crates_io() {
        let package = info("package", None);
        let json = serde_json::to_value(&package).unwrap();
        assert_eq!(json["source"], "package");
        assert!(!package.short().contains("crates"), "{}", package.short());
        assert!(package.lines().iter().all(|line| !line.contains("crates")));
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
}
