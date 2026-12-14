//! Discovery always starts with the same exact check a consumer makes.
//! Only an input without any strict candidates can start a broader search.
use crate::{HarnessRegistry, ModelRegistry, Unregistered};

/// The reason for a discovery result. Only `Exact` admits a declaration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MatchKind {
    Exact,
    Hint,
    Alias,
    ShortName,
    CaseVariant,
    Fragment,
    Unknown,
}

/// Registered IDs in ID order. A strict suggestion list is never shortened.
#[derive(Debug, Eq, PartialEq)]
pub struct Lookup {
    pub kind: MatchKind,
    pub candidates: Vec<String>,
    pub truncated: bool,
}

/// Bound only the exploratory search so a short name cannot dump the catalog.
const FRAGMENT_LIMIT: usize = 10;

impl Lookup {
    fn find<'a>(
        input: &str,
        checked: Result<(), Unregistered>,
        reason: impl FnOnce() -> MatchKind,
        entries: impl Iterator<Item = (&'a str, &'a str)>,
    ) -> Self {
        let err = match checked {
            Ok(()) => {
                return Self {
                    kind: MatchKind::Exact,
                    candidates: vec![input.to_owned()],
                    truncated: false,
                };
            }
            Err(err) => err,
        };
        if !err.candidates.is_empty() {
            let kind = if err
                .candidates
                .iter()
                .any(|id| id.eq_ignore_ascii_case(input))
            {
                MatchKind::CaseVariant
            } else {
                reason()
            };
            return Self {
                kind,
                candidates: err.candidates,
                truncated: false,
            };
        }

        let needle = input.to_ascii_lowercase();
        let mut matches = entries
            .filter(|(id, display)| {
                !needle.trim().is_empty()
                    && (id.to_ascii_lowercase().contains(&needle)
                        || display.to_ascii_lowercase().contains(&needle))
            })
            .map(|(id, _)| id.to_owned());
        let candidates: Vec<_> = matches.by_ref().take(FRAGMENT_LIMIT).collect();
        Self {
            kind: if candidates.is_empty() {
                MatchKind::Unknown
            } else {
                MatchKind::Fragment
            },
            candidates,
            truncated: matches.next().is_some(),
        }
    }
}

impl HarnessRegistry {
    /// Find an ID, hint, or fragment of a product ID or display name.
    pub fn lookup(&self, input: &str) -> Lookup {
        Lookup::find(
            input,
            self.check(input),
            || MatchKind::Hint,
            self.entries
                .iter()
                .map(|e| (e.id.as_str(), e.display_name.as_str())),
        )
    }
}

impl ModelRegistry {
    /// Find an ID, alias, short name, or fragment of a model ID.
    /// An explicit alias takes precedence in the description only. Candidates
    /// also include every matching short name, just as in `check`.
    pub fn lookup(&self, input: &str) -> Lookup {
        Lookup::find(
            input,
            self.check(input),
            || {
                if self
                    .aliases()
                    .any(|(name, _)| name.eq_ignore_ascii_case(input))
                {
                    MatchKind::Alias
                } else {
                    MatchKind::ShortName
                }
            },
            self.ids().map(|id| (id, "")),
        )
    }
}
