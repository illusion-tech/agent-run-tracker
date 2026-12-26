//! Canonical harness, runtime and model IDs of AI coding agent runs.
//!
//! The registries are the one source of these IDs for `art` and for
//! every project that checks them. They are embedded in the build and read
//! without network access. A declared ID must be registered exactly: a case
//! variant, a display name, an alias or a hint is only a candidate, and a
//! lookup never rewrites a value. Registration rules: `docs/registry.md` of
//! the `agent-run-tracker` repository.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::LazyLock;

use serde::Deserialize;

/// Version of the embedded registries, even when used outside the ART CLI.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

mod lookup;
mod pricelist;
pub use lookup::{Lookup, MatchKind};
pub use pricelist::{PRICELIST_SCHEMA_VERSION, PriceEntry, PricelistLookup, PricelistRegistry};

const HARNESS_JSON: &str = include_str!("../data/harness-registry.json");
const RUNTIME_JSON: &str = include_str!("../data/runtime-registry.json");
const MODEL_JSON: &str = include_str!("../data/model-registry.json");
const PRICELIST_JSON: &str = include_str!("../data/pricelist.json");

static HARNESSES: LazyLock<Result<HarnessRegistry, RegistryError>> =
    LazyLock::new(|| HarnessRegistry::parse(HARNESS_JSON));
static RUNTIMES: LazyLock<Result<RuntimeRegistry, RegistryError>> =
    LazyLock::new(|| RuntimeRegistry::parse(RUNTIME_JSON));
static MODELS: LazyLock<Result<ModelRegistry, RegistryError>> =
    LazyLock::new(|| ModelRegistry::parse(MODEL_JSON));
static PRICELIST: LazyLock<Result<PricelistRegistry, RegistryError>> =
    LazyLock::new(|| PricelistRegistry::parse(PRICELIST_JSON));

/// The harness registry, or why it cannot be loaded.
pub fn harnesses() -> Result<&'static HarnessRegistry, RegistryError> {
    HARNESSES.as_ref().map_err(Clone::clone)
}

/// Execution engines, independent of entry surface and model.
pub fn runtimes() -> Result<&'static RuntimeRegistry, RegistryError> {
    RUNTIMES.as_ref().map_err(Clone::clone)
}

/// The model registry, or why it cannot be loaded.
pub fn models() -> Result<&'static ModelRegistry, RegistryError> {
    MODELS.as_ref().map_err(Clone::clone)
}

/// The bundled public reference pricelist, or why it cannot be loaded.
pub fn pricelist() -> Result<&'static PricelistRegistry, RegistryError> {
    PRICELIST.as_ref().map_err(Clone::clone)
}

/// A registry that breaks the integrity rules. Every check that needs it
/// fails closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegistryError {
    registry: &'static str,
    message: String,
}

impl RegistryError {
    fn model(message: impl Into<String>) -> Self {
        Self {
            registry: "model",
            message: message.into(),
        }
    }

    fn pricelist(message: impl Into<String>) -> Self {
        Self {
            registry: "pricelist",
            message: message.into(),
        }
    }
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the {} registry is invalid: {}",
            self.registry, self.message
        )
    }
}

impl std::error::Error for RegistryError {}

/// A value that is not a registered ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unregistered {
    /// The value as given.
    pub value: String,
    /// Registered IDs the value may have meant, in ID order: case variants,
    /// hint or alias targets, and (models) IDs whose model part is the
    /// value. Never accepted in its place; the declarer verifies and
    /// chooses.
    pub candidates: Vec<String>,
}

impl fmt::Display for Unregistered {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not a registered ID", self.value)?;
        if !self.candidates.is_empty() {
            write!(f, "; candidates: {}", self.candidates.join(", "))?;
        }
        Ok(())
    }
}

impl std::error::Error for Unregistered {}

/// Harness IDs `<publisher>/<product>/<surface>`, each registered with its
/// display name and dated sources, and hints for display names.
#[derive(Debug)]
pub struct HarnessRegistry {
    entries: Vec<HarnessEntry>,
    hints: Vec<HarnessHint>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HarnessFile {
    entries: Vec<HarnessEntry>,
    hints: Vec<HarnessHint>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HarnessEntry {
    id: String,
    display_name: String,
    sources: Vec<HarnessSource>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HarnessSource {
    url: String,
    checked_at: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct HarnessHint {
    input: String,
    candidates: Vec<String>,
}

/// The surfaces a harness ID can name.
pub const SURFACES: &[&str] = &["cli", "web", "desktop", "ide-extension", "ide"];

impl HarnessRegistry {
    fn parse(json: &str) -> Result<Self, RegistryError> {
        Self::parse_products(json, "harness", valid_harness_id)
    }

    fn parse_products(
        json: &str,
        registry: &'static str,
        valid_id: fn(&str) -> bool,
    ) -> Result<Self, RegistryError> {
        let invalid = |message| RegistryError { registry, message };
        let file: HarnessFile =
            serde_json::from_str(json).map_err(|err| invalid(format!("cannot parse: {err}")))?;
        let mut ids = BTreeSet::new();
        for entry in &file.entries {
            if !valid_id(&entry.id) || !ids.insert(entry.id.as_str()) {
                return Err(invalid(format!(
                    "{registry} ID `{}` is malformed or duplicated",
                    entry.id
                )));
            }
            if !clean_text(&entry.display_name)
                || entry.sources.is_empty()
                || !entry.sources.iter().all(valid_source)
            {
                return Err(invalid(format!(
                    "{registry} `{}` needs a display name and HTTPS sources with YYYY-MM-DD dates",
                    entry.id
                )));
            }
        }
        if ids.is_empty() {
            return Err(invalid(format!("it registers no {registry}")));
        }

        let mut inputs = BTreeSet::new();
        for hint in &file.hints {
            let mut candidates = BTreeSet::new();
            if !clean_text(&hint.input)
                || !inputs.insert(hint.input.to_ascii_lowercase())
                || ids.iter().any(|id| id.eq_ignore_ascii_case(&hint.input))
                || hint.candidates.is_empty()
                || !hint
                    .candidates
                    .iter()
                    .all(|id| ids.contains(id.as_str()) && candidates.insert(id))
            {
                return Err(invalid(format!(
                    "hint `{}` is malformed or conflicts",
                    hint.input
                )));
            }
        }

        let mut entries = file.entries;
        entries.sort_by(|a, b| a.id.cmp(&b.id));
        Ok(Self {
            entries,
            hints: file.hints,
        })
    }

    /// Whether `id` is registered, exactly as given.
    pub fn contains(&self, id: &str) -> bool {
        self.entry(id).is_some()
    }

    /// `Ok` when `value` is registered exactly; else the candidates from
    /// case-insensitive matches of registered IDs and of hint inputs.
    pub fn check(&self, value: &str) -> Result<(), Unregistered> {
        if self.contains(value) {
            return Ok(());
        }
        let mut candidates = BTreeSet::new();
        for entry in &self.entries {
            if entry.id.eq_ignore_ascii_case(value) {
                candidates.insert(entry.id.clone());
            }
        }
        for hint in &self.hints {
            if hint.input.eq_ignore_ascii_case(value) {
                candidates.extend(hint.candidates.iter().cloned());
            }
        }
        Err(Unregistered {
            value: value.to_owned(),
            candidates: candidates.into_iter().collect(),
        })
    }

    /// Registered IDs, in ID order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|entry| entry.id.as_str())
    }

    /// The display name of a registered ID.
    pub fn display_name(&self, id: &str) -> Option<&str> {
        self.entry(id).map(|entry| entry.display_name.as_str())
    }

    fn entry(&self, id: &str) -> Option<&HarnessEntry> {
        self.entries
            .binary_search_by(|entry| entry.id.as_str().cmp(id))
            .ok()
            .map(|index| &self.entries[index])
    }
}

/// Model IDs `<lab>/<model>`: a models.dev snapshot, local registrations
/// with sources, and aliases.
#[derive(Debug)]
pub struct ModelRegistry {
    ids: BTreeSet<String>,
    aliases: Vec<ModelAlias>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelFile {
    source: String,
    retrieved_at: String,
    canonical_ids: Vec<String>,
    local_models: Vec<LocalModel>,
    aliases: Vec<ModelAlias>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LocalModel {
    id: String,
    source: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelAlias {
    alias: String,
    canonical_id: String,
    source: String,
}

impl ModelRegistry {
    fn parse(json: &str) -> Result<Self, RegistryError> {
        let file: ModelFile = serde_json::from_str(json)
            .map_err(|err| RegistryError::model(format!("cannot parse: {err}")))?;
        if file.source.trim().is_empty() || file.retrieved_at.trim().is_empty() {
            return Err(RegistryError::model(
                "it must record its upstream source and retrieval time",
            ));
        }

        let mut ids = BTreeSet::new();
        for id in file.canonical_ids {
            register_model(&mut ids, id)?;
        }
        for model in file.local_models {
            if model.source.trim().is_empty() {
                return Err(RegistryError::model(format!(
                    "local model `{}` has no source",
                    model.id
                )));
            }
            register_model(&mut ids, model.id)?;
        }
        if ids.is_empty() {
            return Err(RegistryError::model("it registers no model"));
        }

        let mut aliases = BTreeSet::new();
        for entry in &file.aliases {
            if !clean_text(&entry.alias)
                || entry.source.trim().is_empty()
                || !aliases.insert(entry.alias.to_ascii_lowercase())
                || ids.iter().any(|id| id.eq_ignore_ascii_case(&entry.alias))
                || !ids.contains(&entry.canonical_id)
            {
                return Err(RegistryError::model(format!(
                    "alias `{}` is malformed or conflicts",
                    entry.alias
                )));
            }
        }

        Ok(Self {
            ids,
            aliases: file.aliases,
        })
    }

    /// Whether `id` is registered, exactly as given.
    pub fn contains(&self, id: &str) -> bool {
        self.ids.contains(id)
    }

    /// `Ok` when `value` is registered exactly; else the candidates from
    /// case-insensitive matches of registered IDs, of their model part
    /// without the lab, and of aliases.
    pub fn check(&self, value: &str) -> Result<(), Unregistered> {
        if self.contains(value) {
            return Ok(());
        }
        let mut candidates = BTreeSet::new();
        for id in &self.ids {
            if id.eq_ignore_ascii_case(value)
                || id
                    .split_once('/')
                    .is_some_and(|(_, name)| name.eq_ignore_ascii_case(value))
            {
                candidates.insert(id.clone());
            }
        }
        for entry in &self.aliases {
            if entry.alias.eq_ignore_ascii_case(value) {
                candidates.insert(entry.canonical_id.clone());
            }
        }
        Err(Unregistered {
            value: value.to_owned(),
            candidates: candidates.into_iter().collect(),
        })
    }

    /// Registered IDs, snapshot and local registrations together, in ID
    /// order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.ids.iter().map(String::as_str)
    }

    /// Registered aliases as `(alias, canonical ID)` pairs. An alias is
    /// never a valid value; reports use it to name an observed model.
    pub fn aliases(&self) -> impl Iterator<Item = (&str, &str)> {
        self.aliases
            .iter()
            .map(|entry| (entry.alias.as_str(), entry.canonical_id.as_str()))
    }
}

fn register_model(ids: &mut BTreeSet<String>, id: String) -> Result<(), RegistryError> {
    let valid = id
        .split_once('/')
        .is_some_and(|(lab, name)| !lab.is_empty() && !name.is_empty() && !name.contains('/'))
        && !id.chars().any(|c| c.is_whitespace() || c.is_control());
    if !valid || ids.iter().any(|known| known.eq_ignore_ascii_case(&id)) {
        return Err(RegistryError::model(format!(
            "model ID `{id}` is malformed or duplicated"
        )));
    }
    ids.insert(id);
    Ok(())
}

fn clean_text(value: &str) -> bool {
    !value.is_empty() && value.trim() == value && !value.chars().any(char::is_control)
}

/// An independent catalog of publisher/product IDs. The product metadata
/// and hint rules are shared with harnesses, never the set of valid IDs.
#[derive(Debug)]
pub struct RuntimeRegistry(HarnessRegistry);

impl RuntimeRegistry {
    fn parse(json: &str) -> Result<Self, RegistryError> {
        HarnessRegistry::parse_products(json, "runtime", |id| {
            id.split_once('/')
                .is_some_and(|(publisher, product)| valid_slug(publisher) && valid_slug(product))
        })
        .map(Self)
    }

    /// Check a declaration without rewriting it.
    pub fn check(&self, value: &str) -> Result<(), Unregistered> {
        self.0.check(value)
    }

    /// Suggest engine IDs for discovery only.
    pub fn lookup(&self, input: &str) -> Lookup {
        self.0.lookup(input)
    }

    /// Registered runtime IDs in canonical order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.0.ids()
    }

    /// Whether this exact execution engine is registered.
    pub fn contains(&self, id: &str) -> bool {
        self.0.contains(id)
    }

    /// The display name of a registered runtime.
    pub fn display_name(&self, id: &str) -> Option<&str> {
        self.0.display_name(id)
    }
}

fn valid_harness_id(id: &str) -> bool {
    let mut parts = id.split('/');
    matches!(
        (parts.next(), parts.next(), parts.next(), parts.next()),
        (Some(publisher), Some(product), Some(surface), None)
            if valid_slug(publisher) && valid_slug(product) && SURFACES.contains(&surface)
    )
}

fn valid_slug(value: &str) -> bool {
    !matches!(value, "unknown" | "other")
        && value.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
        })
}

fn valid_source(source: &HarnessSource) -> bool {
    source.url.strip_prefix("https://").is_some_and(|rest| {
        rest.split('/').next().is_some_and(|host| !host.is_empty())
            && !rest.chars().any(|c| c.is_whitespace() || c.is_control())
    }) && valid_date(&source.checked_at)
}

fn valid_date(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 10
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes
            .iter()
            .enumerate()
            .any(|(i, byte)| i != 4 && i != 7 && !byte.is_ascii_digit())
    {
        return false;
    }
    let year = value[..4].parse::<u32>().unwrap_or_default();
    let month = value[5..7].parse::<u32>().unwrap_or_default();
    let day = value[8..].parse::<u32>().unwrap_or_default();
    let days = match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(400) || (year.is_multiple_of(4) && !year.is_multiple_of(100)) => {
            29
        }
        2 => 28,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    year > 0 && day > 0 && day <= days
}

#[cfg(test)]
mod tests;
