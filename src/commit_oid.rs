//! The commit OID that `art run link-commit --oid` records.
//!
//! `art sync pr` maps commits by their full OIDs and the cache backfills a
//! commit link by exact match, so a link must name its commit in full. Inside
//! a Git repository, `--oid` is resolved by Git to the commit it names,
//! abbreviated or not; a name that resolves to no commit, or to more than one,
//! is refused. Outside a repository, where no Git can expand it, only a full
//! SHA-1 (40) or SHA-256 (64) hexadecimal OID is accepted.

use std::path::Path;
use std::process::{Command, Output};

/// The shortest abbreviation that Git resolves.
pub const MIN_ABBREV: usize = 4;
/// Hexadecimal length of a SHA-1 object name.
pub const SHA1_HEX: usize = 40;
/// Hexadecimal length of a SHA-256 object name.
pub const SHA256_HEX: usize = 64;

/// Why `--oid` names no single commit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OidError {
    /// Not 4 to 64 hexadecimal characters.
    Invalid,
    /// The repository has no commit by that name.
    Unknown,
    /// The prefix names more than one commit of the repository.
    Ambiguous,
    /// An abbreviation outside a Git repository, where nothing can expand it.
    AbbreviatedOutsideRepository,
    /// Git could not be run in a repository to resolve it.
    Git(String),
}

impl OidError {
    /// The stable code, as the CLI reports it.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Invalid => "invalid_oid",
            Self::Unknown => "unknown_commit",
            Self::Ambiguous => "ambiguous_oid",
            Self::AbbreviatedOutsideRepository => "abbreviated_oid_outside_repository",
            Self::Git(_) => "oid_resolution_failed",
        }
    }
}

/// Whether `oid` is a full SHA-1 or SHA-256 object name in lowercase
/// hexadecimal, as Git writes one.
pub fn is_full_oid(oid: &str) -> bool {
    matches!(oid.len(), SHA1_HEX | SHA256_HEX)
        && oid.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The full lowercase OID of the commit that `input` names, as seen from
/// `cwd`.
///
/// # Errors
/// See [`OidError`].
pub fn resolve_commit_oid(cwd: &Path, input: &str) -> Result<String, OidError> {
    if !(MIN_ABBREV..=SHA256_HEX).contains(&input.len())
        || !input.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(OidError::Invalid);
    }
    let prefix = input.to_ascii_lowercase();
    // Git that cannot start leaves the directory unknown: only what needs no
    // expansion is accepted then.
    if !git(cwd, &["rev-parse", "--git-dir"]).is_ok_and(|out| out.status.success()) {
        return if is_full_oid(&prefix) {
            Ok(prefix)
        } else {
            Err(OidError::AbbreviatedOutsideRepository)
        };
    }
    let out = git(
        cwd,
        &["rev-parse", "--verify", &format!("{prefix}^{{commit}}")],
    )
    .map_err(|err| OidError::Git(err.to_string()))?;
    if !out.status.success() {
        // Messages are read in the C locale, where Git reports every
        // ambiguous short name as "... is ambiguous".
        return Err(
            if String::from_utf8_lossy(&out.stderr).contains("is ambiguous") {
                OidError::Ambiguous
            } else {
                OidError::Unknown
            },
        );
    }
    let resolved = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase();
    // A ref takes precedence over a short object name in Git, so a branch
    // or tag spelled like the input could name another commit.
    if is_full_oid(&resolved) && resolved.starts_with(&prefix) {
        Ok(resolved)
    } else {
        Err(OidError::Unknown)
    }
}

fn git(cwd: &Path, args: &[&str]) -> std::io::Result<Output> {
    Command::new("git")
        .current_dir(cwd)
        .env("LC_ALL", "C")
        .args(args)
        .output()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_oids_are_lowercase_hex_of_either_length() {
        assert!(is_full_oid(&"a".repeat(SHA1_HEX)));
        assert!(is_full_oid(&"0".repeat(SHA256_HEX)));
        assert!(!is_full_oid(&"A".repeat(SHA1_HEX)));
        assert!(!is_full_oid(&"a".repeat(SHA1_HEX + 1)));
        assert!(!is_full_oid(&"g".repeat(SHA1_HEX)));
        assert!(!is_full_oid("abc1234"));
    }

    #[test]
    fn malformed_input_is_refused_before_git_runs() {
        let missing = Path::new("/nonexistent/art-commit-oid");
        for input in ["", "abc", "xyz1234", "abc 123", "-abcdef", &"a".repeat(65)] {
            assert_eq!(
                resolve_commit_oid(missing, input),
                Err(OidError::Invalid),
                "{input}"
            );
        }
    }
}
