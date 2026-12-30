//! The ART release that a data repository pins in `art-version.json`, and
//! whether this build matches it (#138).
//!
//! The file follows the data repository's rules, which its CI applies as
//! well: exactly one JSON object whose `schema_version` is the integer 1,
//! whose `version` is `MAJOR.MINOR.PATCH` without leading zeros and whose
//! `commit` is a full lowercase commit ID, each field appearing once. The
//! check only reports: it never refuses a command, downloads or replaces an
//! executable.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::baseline::GitObjects;

/// The declaration, in the data root.
pub const PIN_FILE: &str = "art-version.json";

/// A valid declaration.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Pin {
    pub version: String,
    pub commit: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPin {
    schema_version: u64,
    version: String,
    commit: String,
}

/// Reads a declaration, or says why it breaks the rules.
pub fn parse(bytes: &[u8]) -> Result<Pin, String> {
    // A derived struct also accepts a JSON array of its fields.
    let first = bytes.iter().find(|byte| !b" \t\r\n".contains(byte));
    if first != Some(&b'{') {
        return Err("expected one JSON object".to_owned());
    }
    let raw: RawPin = serde_json::from_slice(bytes).map_err(|err| err.to_string())?;
    if raw.schema_version != 1 {
        return Err(format!("unknown schema_version {}", raw.schema_version));
    }
    if !is_release_version(&raw.version) {
        return Err(format!(
            "version {:?} is not MAJOR.MINOR.PATCH without leading zeros",
            raw.version
        ));
    }
    if !is_commit_id(&raw.commit) {
        return Err(format!(
            "commit {:?} is not a full lowercase commit ID",
            raw.commit
        ));
    }
    Ok(Pin {
        version: raw.version,
        commit: raw.commit,
    })
}

fn is_release_version(version: &str) -> bool {
    let parts: Vec<&str> = version.split('.').collect();
    parts.len() == 3
        && parts.iter().all(|part| {
            !part.is_empty()
                && part.bytes().all(|byte| byte.is_ascii_digit())
                && (*part == "0" || !part.starts_with('0'))
        })
}

fn is_commit_id(commit: &str) -> bool {
    matches!(commit.len(), 40 | 64)
        && commit
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// What this build reports about itself, as `art --json version` does.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LocalBuild {
    pub version: String,
    /// `git`, `crates_io`, `registry`, `package` or `unknown`.
    pub source: String,
    pub commit: Option<String>,
    pub dirty: Option<bool>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PinStatus {
    /// This build is the pinned release.
    Matched,
    /// This build is another version, another commit or a modified tree.
    Mismatched,
    /// The match cannot be confirmed: where this build of the pinned version
    /// comes from, or which commit the data repository's default branch is.
    Unconfirmed,
    /// The declaration breaks the rules.
    Invalid,
    /// There is no declaration to compare with.
    Absent,
}

impl PinStatus {
    /// The name that JSON uses.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Matched => "matched",
            Self::Mismatched => "mismatched",
            Self::Unconfirmed => "unconfirmed",
            Self::Invalid => "invalid",
            Self::Absent => "absent",
        }
    }
}

/// The comparison of this build with the declaration at one commit of the
/// data repository.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PinCheck {
    pub status: PinStatus,
    /// `mismatched`: `version`, `commit` or `dirty`. `unconfirmed`:
    /// `source_unknown`, `registry_unverified`, `package_unverified`,
    /// `no_remote_head`, `pin_unavailable` or
    /// `ambiguous_remote`. `invalid`: what breaks the rules. `absent`:
    /// `no_remote`, `no_revision` or `no_file`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The remote whose default branch the declaration was read from, for
    /// `art report doctor` and `art run start`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote: Option<String>,
    /// The commit of the data repository the declaration was read from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pinned: Option<Pin>,
    pub local: LocalBuild,
    /// How to install the pinned release, when this build is not it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub install: Option<String>,
}

impl PinCheck {
    /// Whether the user should see the result: a declaration that this build
    /// does not match, or one that breaks the rules.
    pub fn needs_notice(&self) -> bool {
        matches!(
            self.status,
            PinStatus::Mismatched | PinStatus::Unconfirmed | PinStatus::Invalid
        )
    }
}

/// Compares `local` with `pin`. A build of the pinned version that Cargo
/// made from the package it downloaded from crates.io matches. One from
/// another registry, which may serve other files under the same name and
/// version, or from another package, such as a local `cargo package`,
/// cannot be told from another build of that version.
pub fn compare(pin: &Pin, local: &LocalBuild, revision: Option<String>) -> PinCheck {
    let (status, reason) = if local.version != pin.version {
        (PinStatus::Mismatched, Some("version"))
    } else {
        match (local.source.as_str(), &local.commit, local.dirty) {
            ("git", Some(commit), _) if *commit != pin.commit => {
                (PinStatus::Mismatched, Some("commit"))
            }
            ("git", Some(_), Some(false)) => (PinStatus::Matched, None),
            ("git", Some(_), _) => (PinStatus::Mismatched, Some("dirty")),
            ("crates_io", ..) => (PinStatus::Matched, None),
            ("registry", ..) => (PinStatus::Unconfirmed, Some("registry_unverified")),
            ("package", ..) => (PinStatus::Unconfirmed, Some("package_unverified")),
            _ => (PinStatus::Unconfirmed, Some("source_unknown")),
        }
    };
    let install = (status != PinStatus::Matched).then(|| {
        format!(
            "cargo install agent-run-tracker --version {} --locked",
            pin.version
        )
    });
    PinCheck {
        status,
        reason: reason.map(str::to_owned),
        remote: None,
        revision,
        pinned: Some(pin.clone()),
        local: local.clone(),
        install,
    }
}

/// Reads the declaration from the default branch of the shared remote as
/// last fetched: `<remote>/HEAD`, where the remote is `origin`, or the only
/// remote when there is no `origin`. A data repository without any remote
/// has nothing to check. One whose remote cannot be told, or whose
/// `<remote>/HEAD` is not set, cannot be checked, which the user should hear
/// about; no other branch stands in.
pub fn check_remote_head(root: &Path, local: &LocalBuild) -> PinCheck {
    remote_head(root, local, GitObjects::Default)
}

/// Check only the repository at the supplied data root, using objects
/// already present there. Never discover a remote in an enclosing checkout.
pub fn check_remote_head_local(root: &Path, local: &LocalBuild) -> PinCheck {
    remote_head(root, local, GitObjects::LocalDataRoot)
}

fn remote_head(root: &Path, local: &LocalBuild, objects: GitObjects) -> PinCheck {
    let offline = matches!(objects, GitObjects::LocalDataRoot);
    let unchecked = |status, reason: &str, remote| PinCheck {
        status,
        reason: Some(reason.to_owned()),
        remote,
        revision: None,
        pinned: None,
        local: local.clone(),
        install: None,
    };
    if offline {
        match root.join(".git").symlink_metadata() {
            Ok(meta) if meta.is_dir() || meta.is_file() => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return unchecked(PinStatus::Absent, "no_remote", None);
            }
            _ => return unchecked(PinStatus::Unconfirmed, "pin_unavailable", None),
        }
    }
    let text = match objects
        .read(root, &["remote"])
        .ok()
        .and_then(|v| String::from_utf8(v).ok())
    {
        Some(text) => text,
        None if offline => return unchecked(PinStatus::Unconfirmed, "pin_unavailable", None),
        None => String::new(),
    };
    let remotes: Vec<_> = text.lines().collect();
    let remote = match remotes.as_slice() {
        [] => return unchecked(PinStatus::Absent, "no_remote", None),
        [only] => (*only).to_owned(),
        _ if remotes.contains(&"origin") => "origin".to_owned(),
        _ => return unchecked(PinStatus::Unconfirmed, "ambiguous_remote", None),
    };
    let head = format!("refs/remotes/{remote}/HEAD");
    let mut result = check_with(root, &head, local, objects);
    if result.reason.as_deref() == Some("no_revision") {
        let reason = if offline
            && objects
                .read(root, &["rev-parse", "--verify", "--quiet", &head])
                .is_ok()
        {
            "pin_unavailable"
        } else {
            "no_remote_head"
        };
        return unchecked(PinStatus::Unconfirmed, reason, Some(remote));
    }
    result.remote = Some(remote);
    result
}

/// Reads the declaration of the data root `root` at `rev` and compares
/// `local` with it. A missing revision or file is `absent`; nothing fails.
pub fn check(root: &Path, rev: &str, local: &LocalBuild) -> PinCheck {
    check_with(root, rev, local, GitObjects::Default)
}

pub(crate) fn check_with(
    root: &Path,
    rev: &str,
    local: &LocalBuild,
    objects: GitObjects,
) -> PinCheck {
    let unknown = |status, reason: String, revision| PinCheck {
        status,
        remote: None,
        // The reason may quote the file or Git: keep it on one line.
        reason: Some(
            reason
                .chars()
                .flat_map(|c| {
                    let escaped: Vec<char> = if c.is_control() {
                        c.escape_default().collect()
                    } else {
                        vec![c]
                    };
                    escaped
                })
                .collect(),
        ),
        revision,
        pinned: None,
        local: local.clone(),
        install: None,
    };
    let Some(commit) = objects.commit(root, rev) else {
        return unknown(PinStatus::Absent, "no_revision".to_owned(), None);
    };
    // `./` resolves the path against the data root, inside the repository.
    let spec = format!("{commit}:./{PIN_FILE}");
    let unavailable = || {
        unknown(
            PinStatus::Unconfirmed,
            "pin_unavailable".to_owned(),
            Some(commit.clone()),
        )
    };
    let kind = match objects.read(root, &["cat-file", "-t", &spec]) {
        Ok(kind) => String::from_utf8_lossy(&kind).trim().to_owned(),
        // A missing blob or tree is not evidence that the pin was absent.
        Err(_)
            if !objects
                .read(root, &["ls-tree", "-z", &commit, "--", PIN_FILE])
                .is_ok_and(|entries| entries.is_empty()) =>
        {
            return unavailable();
        }
        Err(_) => return unknown(PinStatus::Absent, "no_file".to_owned(), Some(commit)),
    };
    if kind != "blob" {
        return unknown(
            PinStatus::Invalid,
            format!("{PIN_FILE} is a {kind}, not a file"),
            Some(commit),
        );
    }
    let bytes = match objects.read(root, &["cat-file", "blob", &spec]) {
        Ok(bytes) => bytes,
        Err(_) => return unavailable(),
    };
    match parse(&bytes) {
        Ok(pin) => compare(&pin, local, Some(commit)),
        Err(err) => unknown(PinStatus::Invalid, err, Some(commit)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: &str = "0fc14f4f08566b9cb2ec466fd1ae0a1020ec7a9541f0098b4c5b471e6783f98f";

    fn doc(schema: &str, version: &str, commit: &str, extra: &str) -> Vec<u8> {
        format!(
            "{{\"schema_version\": {schema}, \"version\": {version}, \"commit\": {commit}{extra}}}\n"
        )
        .into_bytes()
    }

    fn valid() -> Vec<u8> {
        doc("1", "\"0.8.0\"", &format!("\"{C}\""), "")
    }

    // The same cases the data repository's CI accepts and rejects.
    #[test]
    fn declarations_follow_the_data_repository_rules() {
        let pin = parse(&valid()).unwrap();
        assert_eq!((pin.version.as_str(), pin.commit.as_str()), ("0.8.0", C));
        let sha1 = format!("\"{}\"", "a".repeat(40));
        assert!(parse(&doc("1", "\"0.8.0\"", &sha1, "")).is_ok());
        assert!(parse(&doc("1", "\"0.0.0\"", &format!("\"{C}\""), "")).is_ok());
        assert!(parse(&doc("1", "\"10.20.30\"", &format!("\"{C}\""), "")).is_ok());

        let commit = format!("\"{C}\"");
        let rejected: Vec<(&str, Vec<u8>)> = vec![
            (
                "version ending in a newline",
                doc("1", "\"0.8.0\\n\"", &commit, ""),
            ),
            (
                "commit ending in a newline",
                doc("1", "\"0.8.0\"", &format!("\"{C}\\n\""), ""),
            ),
            (
                "version ending in a space",
                doc("1", "\"0.8.0 \"", &commit, ""),
            ),
            (
                "duplicate version",
                doc("1", "\"0.8.0\"", &commit, ", \"version\": \"0.9.0\""),
            ),
            (
                "duplicate commit",
                doc("1", "\"0.8.0\"", &commit, &format!(", \"commit\": \"{C}\"")),
            ),
            ("two objects", [valid(), valid()].concat()),
            (
                "extra field",
                doc("1", "\"0.8.0\"", &commit, ", \"repo\": \"x\""),
            ),
            (
                "missing commit",
                br#"{"schema_version": 1, "version": "0.8.0"}"#.to_vec(),
            ),
            ("array", format!("[1, \"0.8.0\", \"{C}\"]").into_bytes()),
            ("schema_version 2", doc("2", "\"0.8.0\"", &commit, "")),
            ("schema_version 1.0", doc("1.0", "\"0.8.0\"", &commit, "")),
            ("schema_version true", doc("true", "\"0.8.0\"", &commit, "")),
            (
                "schema_version string",
                doc("\"1\"", "\"0.8.0\"", &commit, ""),
            ),
            ("schema_version NaN", doc("NaN", "\"0.8.0\"", &commit, "")),
            ("v prefix", doc("1", "\"v0.8.0\"", &commit, "")),
            ("leading zero", doc("1", "\"0.08.0\"", &commit, "")),
            ("pre-release", doc("1", "\"0.8.0-rc.1\"", &commit, "")),
            ("two parts", doc("1", "\"0.8\"", &commit, "")),
            ("number version", doc("1", "0.8", &commit, "")),
            (
                "uppercase commit",
                doc("1", "\"0.8.0\"", &format!("\"{}\"", C.to_uppercase()), ""),
            ),
            ("short commit", doc("1", "\"0.8.0\"", "\"0fc14f4\"", "")),
            (
                "41-digit commit",
                doc("1", "\"0.8.0\"", &format!("\"{}\"", "a".repeat(41)), ""),
            ),
            (
                "byte order mark",
                [b"\xef\xbb\xbf".to_vec(), valid()].concat(),
            ),
            ("not JSON", br#"{"schema_version": 1,"#.to_vec()),
            ("empty", Vec::new()),
        ];
        for (name, bytes) in rejected {
            assert!(parse(&bytes).is_err(), "{name} was accepted");
        }
    }

    #[test]
    fn invalid_utf8_inside_a_string_is_rejected() {
        let mut bytes = valid();
        let at = bytes.windows(5).position(|w| w == b"0.8.0").unwrap();
        bytes[at + 4] = 0xff;
        assert!(parse(&bytes).is_err());
    }

    fn local(version: &str, source: &str, commit: Option<&str>, dirty: Option<bool>) -> LocalBuild {
        LocalBuild {
            version: version.to_owned(),
            source: source.to_owned(),
            commit: commit.map(str::to_owned),
            dirty,
        }
    }

    #[test]
    fn a_build_matches_only_the_pinned_release() {
        let pin = parse(&valid()).unwrap();
        let other = "1".repeat(64);
        let cases = [
            (
                local("0.8.0", "git", Some(C), Some(false)),
                PinStatus::Matched,
                None,
            ),
            (
                local("0.8.0", "crates_io", None, None),
                PinStatus::Matched,
                None,
            ),
            // A mirror or an alternate registry.
            (
                local("0.8.0", "registry", None, None),
                PinStatus::Unconfirmed,
                Some("registry_unverified"),
            ),
            // A local `cargo package` of the same version, wherever it is
            // copied to.
            (
                local("0.8.0", "package", None, None),
                PinStatus::Unconfirmed,
                Some("package_unverified"),
            ),
            (
                local("0.8.0", "git", Some(C), Some(true)),
                PinStatus::Mismatched,
                Some("dirty"),
            ),
            (
                local("0.8.0", "git", Some(&other), Some(false)),
                PinStatus::Mismatched,
                Some("commit"),
            ),
            (
                local("0.8.0", "git", Some(&other), Some(true)),
                PinStatus::Mismatched,
                Some("commit"),
            ),
            (
                local("0.9.0", "git", Some(C), Some(false)),
                PinStatus::Mismatched,
                Some("version"),
            ),
            (
                local("0.9.0", "package", None, None),
                PinStatus::Mismatched,
                Some("version"),
            ),
            (
                local("0.9.0", "unknown", None, None),
                PinStatus::Mismatched,
                Some("version"),
            ),
            (
                local("0.8.0", "unknown", None, None),
                PinStatus::Unconfirmed,
                Some("source_unknown"),
            ),
        ];
        for (build, status, reason) in cases {
            let check = compare(&pin, &build, None);
            assert_eq!(
                (check.status, check.reason.as_deref()),
                (status, reason),
                "{build:?}"
            );
            assert_eq!(check.install.is_some(), status != PinStatus::Matched);
            assert_eq!(check.needs_notice(), status != PinStatus::Matched);
        }
        let check = compare(&pin, &local("0.9.0", "package", None, None), None);
        assert_eq!(
            check.install.as_deref(),
            Some("cargo install agent-run-tracker --version 0.8.0 --locked")
        );
    }
}
