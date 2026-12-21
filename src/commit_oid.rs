//! The commit OID that `art run link-commit --oid` records.
//!
//! `art sync pr` maps commits by their full OIDs and the cache backfills a
//! commit link by exact match, so a link must name its commit in full. Git
//! can only say what the object database it reads holds, and a clone or a
//! fork can share a repository's history, its start commit included,
//! without being that repository. So `--oid` is resolved only where Git
//! reads the object database an open Run works in: a worktree of the
//! repository that holds the Run's active pointer, this one or a linked
//! worktree that shares its Git directory, with no environment variable
//! that points Git at another object database. There Git expands an
//! abbreviation and checks a full OID; a name that resolves to no commit,
//! or to more than one, is refused. Anywhere else, inside another
//! repository or outside any, only a full SHA-1 (40) or SHA-256 (64)
//! hexadecimal OID is accepted, as given.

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
    /// An abbreviation in a repository not known to be the Run's: Git there
    /// could expand it to a commit of another repository.
    AbbreviatedUnconfirmedRepository,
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
            Self::AbbreviatedUnconfirmedRepository => "abbreviated_oid_unconfirmed_repository",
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

/// `oid` in lowercase when it is a full object name in hexadecimal of
/// either case, which Git reads alike; `None` for anything else, an
/// abbreviation included.
pub fn normalize_full_oid(oid: &str) -> Option<String> {
    let lower = oid.to_ascii_lowercase();
    is_full_oid(&lower).then_some(lower)
}

/// Environment variables that point Git at another repository or object
/// database than the one its discovery finds on disk.
pub const OBJECT_STORE_ENV: [&str; 4] = [
    "GIT_DIR",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

/// Whether any of [`OBJECT_STORE_ENV`] is set, even empty: Git would then
/// read objects from somewhere that the Git directories on disk do not
/// show, so a checkout cannot be confirmed by them.
pub fn object_store_redirected() -> bool {
    OBJECT_STORE_ENV
        .iter()
        .any(|name| std::env::var_os(name).is_some())
}

/// Whether the checkout of the current directory is known to read the
/// object database the Run works in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Checkout {
    /// A worktree of the checkout's repository, this one or a linked
    /// worktree that shares its Git directory, holds the active pointer of
    /// the Run, which has not ended, and Git reads that repository's object
    /// database as found on disk.
    OfRun,
    /// Nothing ties the checkout to the Run. Shared history proves no
    /// identity: a clone or a fork of the repository holds the commit the
    /// Run started from, and Git there could expand an abbreviation to a
    /// commit of its own.
    Unconfirmed,
}

/// The full lowercase OID of the commit that `input` names, as seen from
/// `cwd`, whose checkout `checkout` may tie to the Run.
///
/// # Errors
/// See [`OidError`].
pub fn resolve_commit_oid(cwd: &Path, input: &str, checkout: Checkout) -> Result<String, OidError> {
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
    if checkout == Checkout::Unconfirmed {
        // Git here can only vouch for this checkout, not for the Run's.
        return if is_full_oid(&prefix) {
            Ok(prefix)
        } else {
            Err(OidError::AbbreviatedUnconfirmedRepository)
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
    fn full_oids_of_either_case_normalize_to_lowercase() {
        let upper = "AB".repeat(SHA256_HEX / 2);
        assert_eq!(normalize_full_oid(&upper), Some(upper.to_ascii_lowercase()));
        assert_eq!(
            normalize_full_oid(&"F".repeat(SHA1_HEX)),
            Some("f".repeat(SHA1_HEX))
        );
        for oid in [
            "ABC1234",
            "",
            &"a".repeat(SHA1_HEX + 1),
            &"G".repeat(SHA1_HEX),
        ] {
            assert_eq!(normalize_full_oid(oid), None, "{oid}");
        }
    }

    #[test]
    fn malformed_input_is_refused_before_git_runs() {
        let missing = Path::new("/nonexistent/art-commit-oid");
        for input in ["", "abc", "xyz1234", "abc 123", "-abcdef", &"a".repeat(65)] {
            assert_eq!(
                resolve_commit_oid(missing, input, Checkout::OfRun),
                Err(OidError::Invalid),
                "{input}"
            );
        }
    }
}
