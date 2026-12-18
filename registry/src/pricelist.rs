use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{ModelRegistry, RegistryError, clean_text, valid_date};

/// Schema version expected for the bundled public reference pricelist.
pub const PRICELIST_SCHEMA_VERSION: u32 = 1;

const REQUIRED_CURRENCY: &str = "USD";
const REQUIRED_UNIT: &str = "per_1m_tokens";

/// One dated entry in a model's public reference price timeline.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PriceEntry {
    /// First UTC calendar day (`YYYY-MM-DD`) when this entry takes effect.
    pub effective_date: String,
    /// UTC calendar day (`YYYY-MM-DD`) when the listed source was checked.
    pub checked_at: String,
    /// USD per 1M uncached input tokens, or `None` when unknown.
    pub input: Option<f64>,
    /// USD per 1M cache-read input tokens, or `None` when unknown.
    pub cache_read: Option<f64>,
    /// USD per 1M cache-write input tokens, or `None` when unknown.
    pub cache_write: Option<f64>,
    /// USD per 1M output tokens (including reasoning), or `None` when unknown.
    pub output: Option<f64>,
    /// Public reference pricing tier / assumption label.
    pub tier: String,
    /// Authoritative HTTPS source URL for this price entry.
    pub source: String,
    /// Optional human explanation of reference assumptions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
}

/// Result of resolving a model's effective public price on a UTC date.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PricelistLookup<'a> {
    pub canonical_model: &'a str,
    pub pricelist_version: &'a str,
    pub currency: &'a str,
    pub unit: &'a str,
    pub entry: &'a PriceEntry,
}

/// Versioned public reference pricelist embedded in `agent-run-registry`.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PricelistRegistry {
    schema_version: u32,
    pricelist_version: String,
    currency: String,
    unit: String,
    note: String,
    #[serde(deserialize_with = "deserialize_unique_models")]
    models: BTreeMap<String, Vec<PriceEntry>>,
}

fn deserialize_unique_models<'de, D>(
    deserializer: D,
) -> Result<BTreeMap<String, Vec<PriceEntry>>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct UniqueModelsVisitor;

    impl<'de> serde::de::Visitor<'de> for UniqueModelsVisitor {
        type Value = BTreeMap<String, Vec<PriceEntry>>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a map from canonical model ID to price timeline without duplicate keys")
        }

        fn visit_map<A>(self, mut access: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::MapAccess<'de>,
        {
            let mut map = BTreeMap::new();
            while let Some(key) = access.next_key::<String>()? {
                if map.contains_key(&key) {
                    return Err(serde::de::Error::custom(format!(
                        "duplicate model key `{key}` in pricelist"
                    )));
                }
                let entries = access.next_value::<Vec<PriceEntry>>()?;
                map.insert(key, entries);
            }
            Ok(map)
        }
    }

    deserializer.deserialize_map(UniqueModelsVisitor)
}

impl PricelistRegistry {
    /// Parses and validates a pricelist JSON document against the bundled model registry.
    pub fn parse(json: &str) -> Result<Self, RegistryError> {
        let models = crate::models()?;
        Self::parse_with_models(json, models)
    }

    /// Parses and validates a pricelist JSON document against a caller-supplied model registry.
    pub fn parse_with_models(json: &str, models: &ModelRegistry) -> Result<Self, RegistryError> {
        let file: Self = serde_json::from_str(json)
            .map_err(|err| RegistryError::pricelist(format!("cannot parse: {err}")))?;
        file.validate(models)?;
        Ok(file)
    }

    /// Schema version of this pricelist document.
    pub fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// Version identifier reported whenever costs are recomputed from this pricelist.
    pub fn pricelist_version(&self) -> &str {
        &self.pricelist_version
    }

    /// Currency code for all unit prices (`USD`).
    pub fn currency(&self) -> &str {
        &self.currency
    }

    /// Token unit denominator (`per_1m_tokens`).
    pub fn unit(&self) -> &str {
        &self.unit
    }

    /// Global note documenting reference assumptions and scope.
    pub fn note(&self) -> &str {
        &self.note
    }

    /// All canonical models and their strictly ordered effective-date timelines.
    pub fn models(&self) -> &BTreeMap<String, Vec<PriceEntry>> {
        &self.models
    }

    /// Full price timeline for `canonical_model`, if covered by this pricelist.
    pub fn timeline(&self, canonical_model: &str) -> Option<&[PriceEntry]> {
        self.models.get(canonical_model).map(Vec::as_slice)
    }

    /// Latest price entry for `canonical_model` with `effective_date <= date`.
    ///
    /// Returns `None` if `date` is not a valid `YYYY-MM-DD` date, if the model is
    /// absent, or if `date` precedes the model's earliest entry.
    pub fn lookup(&self, canonical_model: &str, date: &str) -> Option<PricelistLookup<'_>> {
        if !valid_date(date) {
            return None;
        }
        let (canonical_model, entries) = self.models.get_key_value(canonical_model)?;
        let idx = entries
            .partition_point(|entry| entry.effective_date.as_str() <= date)
            .checked_sub(1)?;
        Some(PricelistLookup {
            canonical_model: canonical_model.as_str(),
            pricelist_version: &self.pricelist_version,
            currency: &self.currency,
            unit: &self.unit,
            entry: &entries[idx],
        })
    }

    /// Validates whether `value` is a syntactically valid `YYYY-MM-DD` calendar date.
    pub fn is_valid_date(value: &str) -> bool {
        valid_date(value)
    }

    fn validate(&self, models: &ModelRegistry) -> Result<(), RegistryError> {
        if self.schema_version != PRICELIST_SCHEMA_VERSION {
            return Err(RegistryError::pricelist(format!(
                "unsupported schema_version {} (expected {})",
                self.schema_version, PRICELIST_SCHEMA_VERSION
            )));
        }
        if !clean_text(&self.pricelist_version) {
            return Err(RegistryError::pricelist(
                "pricelist_version must be non-empty clean text",
            ));
        }
        if self.currency != REQUIRED_CURRENCY {
            return Err(RegistryError::pricelist(format!(
                "unsupported currency `{}` (expected `{REQUIRED_CURRENCY}`)",
                self.currency
            )));
        }
        if self.unit != REQUIRED_UNIT {
            return Err(RegistryError::pricelist(format!(
                "unsupported unit `{}` (expected `{REQUIRED_UNIT}`)",
                self.unit
            )));
        }
        if !clean_text(&self.note) {
            return Err(RegistryError::pricelist(
                "note must be non-empty clean text",
            ));
        }
        if self.models.is_empty() {
            return Err(RegistryError::pricelist("it registers no model pricing"));
        }

        for (model_id, entries) in &self.models {
            if !models.contains(model_id) {
                return Err(RegistryError::pricelist(format!(
                    "model `{model_id}` is not a registered canonical model ID"
                )));
            }
            if entries.is_empty() {
                return Err(RegistryError::pricelist(format!(
                    "model `{model_id}` has an empty pricing timeline"
                )));
            }

            let mut prev_date: Option<&str> = None;
            for entry in entries {
                if !valid_date(&entry.effective_date) {
                    return Err(RegistryError::pricelist(format!(
                        "model `{model_id}` has invalid effective_date `{}`",
                        entry.effective_date
                    )));
                }
                if let Some(prev) = prev_date
                    && entry.effective_date.as_str() <= prev
                {
                    return Err(RegistryError::pricelist(format!(
                        "model `{model_id}` timeline is not strictly increasing at `{}`",
                        entry.effective_date
                    )));
                }
                prev_date = Some(&entry.effective_date);

                for (field, value) in [
                    ("input", entry.input),
                    ("cache_read", entry.cache_read),
                    ("cache_write", entry.cache_write),
                    ("output", entry.output),
                ] {
                    if let Some(price) = value
                        && (!price.is_finite() || price < 0.0 || price.is_sign_negative())
                    {
                        return Err(RegistryError::pricelist(format!(
                            "model `{model_id}` @ {} field `{field}` has invalid price `{price}`",
                            entry.effective_date
                        )));
                    }
                }

                if !valid_date(&entry.checked_at) {
                    return Err(RegistryError::pricelist(format!(
                        "model `{model_id}` @ {} has invalid checked_at `{}`",
                        entry.effective_date, entry.checked_at
                    )));
                }
                if !clean_text(&entry.tier) {
                    return Err(RegistryError::pricelist(format!(
                        "model `{model_id}` @ {} has empty or malformed tier",
                        entry.effective_date
                    )));
                }
                if !valid_https_url(&entry.source) {
                    return Err(RegistryError::pricelist(format!(
                        "model `{model_id}` @ {} has invalid HTTPS source `{}`",
                        entry.effective_date, entry.source
                    )));
                }
                if let Some(notes) = &entry.notes
                    && !clean_text(notes)
                {
                    return Err(RegistryError::pricelist(format!(
                        "model `{model_id}` @ {} has malformed notes",
                        entry.effective_date
                    )));
                }
            }
        }

        Ok(())
    }
}

fn valid_https_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else {
        return false;
    };
    if rest.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host = match authority.rsplit_once(':') {
        Some((host, port))
            if !port.is_empty()
                && !port.starts_with('0')
                && port.bytes().all(|b| b.is_ascii_digit())
                && port.parse::<u16>().is_ok() =>
        {
            host
        }
        Some(_) => return false,
        None => authority,
    };
    !host.is_empty()
        && !host.starts_with('.')
        && !host.ends_with('.')
        && !host.starts_with('-')
        && !host.ends_with('-')
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
}
