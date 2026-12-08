//! Canonical model IDs, derived when reports are built.
//!
//! Records keep the model name upstream wrote (`raw_model_id`) and nothing
//! derived from it, so a re-import never conflicts with an earlier one when
//! these rules or the registry change. Reports name each model by
//! [`canonical`]: the canonical ID that the model registry, a snapshot of
//! models.dev that LaneFlow also uses, gives the name, and whether it is
//! registered there. The harness never decides the provider: Claude Code,
//! Codex and Antigravity can all reach models of other providers.

use std::collections::{HashMap, HashSet};
use std::sync::OnceLock;

use serde::Deserialize;

use crate::identity::ANTIGRAVITY;

/// The model registry: canonical IDs of models.dev, local registrations and
/// aliases, each with its source (`docs/architecture.md` section 3.4).
const REGISTRY_JSON: &str = include_str!("../data/model-registry.json");

/// The model name of a record that states none.
pub const UNKNOWN: &str = "unknown";

/// Effort levels that Antigravity appends to a model name, such as
/// `gemini-4-neon-medium`.
pub const ANTIGRAVITY_EFFORT_SUFFIXES: &[&str] = &["minimal", "medium", "xhigh", "high", "low"];

/// The model a report names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelId {
    /// The canonical ID when the registry names the model, else the most
    /// specific name the evidence supports.
    pub id: String,
    /// Whether the registry holds `id`.
    pub registered: bool,
    /// The effort level that the name carried, for an Antigravity name
    /// whose model, without its effort suffix, is what the evidence names.
    pub effort: Option<&'static str>,
}

#[derive(Deserialize)]
struct RegistryFile {
    canonical_ids: Vec<String>,
    #[serde(default)]
    local_models: Vec<LocalModel>,
    #[serde(default)]
    aliases: Vec<Alias>,
}

#[derive(Deserialize)]
struct LocalModel {
    id: String,
}

#[derive(Deserialize)]
struct Alias {
    alias: String,
    canonical_id: String,
}

struct Registry {
    /// Lowercased ID to the ID as the registry spells it.
    ids: HashMap<String, String>,
    /// Lowercased alias to canonical ID.
    aliases: HashMap<String, String>,
    /// Model name without its provider to the IDs that carry it.
    by_name: HashMap<String, Vec<String>>,
    /// Leading family token of a model name to the providers that use it.
    families: HashMap<String, HashSet<String>>,
}

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(|| {
        let file: RegistryFile =
            serde_json::from_str(REGISTRY_JSON).expect("data/model-registry.json is valid");
        let ids: HashMap<String, String> = file
            .canonical_ids
            .into_iter()
            .chain(file.local_models.into_iter().map(|m| m.id))
            .map(|id| (id.to_ascii_lowercase(), id))
            .collect();
        let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
        let mut families: HashMap<String, HashSet<String>> = HashMap::new();
        for (lower, id) in &ids {
            if let Some((provider, name)) = lower.split_once('/') {
                by_name.entry(name.to_owned()).or_default().push(id.clone());
                families
                    .entry(family(name).to_owned())
                    .or_default()
                    .insert(provider.to_owned());
            }
        }
        let aliases = file
            .aliases
            .into_iter()
            .map(|a| (a.alias.to_ascii_lowercase(), a.canonical_id))
            .collect();
        Registry {
            ids,
            aliases,
            by_name,
            families,
        }
    })
}

/// The leading family token of a model name: `gpt` of `gpt-6.2-sol`, `o3`
/// of `o3-mini`.
fn family(name: &str) -> &str {
    name.split(['-', '.', '_', ':', '@']).next().unwrap_or(name)
}

/// Split a known Antigravity effort suffix off a model name, at its last
/// `-`.
pub fn split_antigravity_effort(raw: &str) -> (&str, Option<&'static str>) {
    let trimmed = raw.trim();
    if let Some((base, tail)) = trimmed.rsplit_once('-')
        && !base.is_empty()
        && let Some(&suffix) = ANTIGRAVITY_EFFORT_SUFFIXES
            .iter()
            .find(|suffix| tail.eq_ignore_ascii_case(suffix))
    {
        return (base, Some(suffix));
    }
    (trimmed, None)
}

/// The registered ID of a name: the ID itself, a registered alias, or the
/// one registered ID whose model part is the name; compared in ASCII
/// lowercase and given in the registry's spelling.
fn registered(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let registry = registry();
    if let Some(id) = registry.ids.get(&lower) {
        return Some(id.clone());
    }
    if let Some(id) = registry.aliases.get(&lower)
        && registry.ids.contains_key(&id.to_ascii_lowercase())
    {
        return Some(id.clone());
    }
    match registry.by_name.get(&lower).map(Vec::as_slice) {
        Some([id]) if !lower.contains('/') => Some(id.clone()),
        _ => None,
    }
}

/// The model of a name: its registered ID, else the name as written,
/// with the provider of its family when only one provider uses that family
/// and no registered ID carries the name.
fn resolve(name: &str) -> ModelId {
    if let Some(id) = registered(name) {
        return ModelId {
            id,
            registered: true,
            effort: None,
        };
    }
    let registry = registry();
    let lower = name.to_ascii_lowercase();
    let id = match registry.families.get(family(&lower)) {
        Some(providers)
            if !name.contains('/')
                && providers.len() == 1
                && !registry.by_name.contains_key(&lower) =>
        {
            let provider = providers.iter().next().expect("one provider");
            format!("{provider}/{name}")
        }
        _ => name.to_owned(),
    };
    ModelId {
        id,
        registered: false,
        effort: None,
    }
}

/// The model that a report names for `raw`, written by `source`.
///
/// In order: a name the registry holds; a registered alias; a name that
/// exactly one registered ID carries; then, unregistered, a name that names
/// its provider, as written; the provider of the name's family when only
/// one provider uses that family; else the name as written. Names are
/// compared in ASCII lowercase; a registered model keeps the spelling of
/// the registry, an unregistered one the spelling upstream wrote.
///
/// Only Antigravity appends an effort level to a model name. Its name is
/// first looked up whole, since a registered model may itself end in such a
/// word (`vispark/vision-medium`); only when it is not registered is a known
/// suffix taken as the effort and the rest as the model.
pub fn canonical(source: &str, raw: &str) -> ModelId {
    let name = raw.trim();
    if name.is_empty() || name.eq_ignore_ascii_case(UNKNOWN) {
        return ModelId {
            id: UNKNOWN.to_owned(),
            registered: false,
            effort: None,
        };
    }
    if let Some(id) = registered(name) {
        return ModelId {
            id,
            registered: true,
            effort: None,
        };
    }
    if source == ANTIGRAVITY
        && let (base, Some(effort)) = split_antigravity_effort(name)
    {
        return ModelId {
            effort: Some(effort),
            ..resolve(base)
        };
    }
    resolve(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(source: &str, raw: &str) -> (String, bool) {
        let model = canonical(source, raw);
        (model.id, model.registered)
    }

    #[test]
    fn a_harness_never_decides_the_provider() {
        for source in ["claude_code_transcript", "codex_cli_jsonl", ANTIGRAVITY] {
            assert_eq!(
                id(source, "claude-opus-5-5"),
                ("anthropic/claude-opus-5-5".into(), true)
            );
            assert_eq!(
                id(source, "gpt-6.2-sol"),
                ("openai/gpt-6.2-sol".into(), true)
            );
            assert_eq!(
                id(source, "gemini-4-neon"),
                ("google/gemini-4-neon".into(), true)
            );
            assert_eq!(id(source, "kimi-k3"), ("moonshotai/kimi-k3".into(), true));
        }
    }

    #[test]
    fn registered_names_and_aliases_give_their_canonical_id() {
        let source = "claude_code_transcript";
        assert_eq!(
            id(source, "anthropic/claude-opus-5-5"),
            ("anthropic/claude-opus-5-5".into(), true)
        );
        assert_eq!(
            id(source, " Claude-Opus-5-5 "),
            ("anthropic/claude-opus-5-5".into(), true)
        );
        assert_eq!(
            id(source, "claude-opus-5.5"),
            ("anthropic/claude-opus-5-5".into(), true)
        );
        assert_eq!(
            id(source, "kimi-code/k3"),
            ("moonshotai/kimi-k3".into(), true)
        );
    }

    #[test]
    fn unregistered_names_keep_what_the_evidence_supports() {
        let source = "codex_desktop_jsonl";
        // A family that one provider uses names the provider.
        assert_eq!(
            id(source, "claude-opus-9"),
            ("anthropic/claude-opus-9".into(), false)
        );
        assert_eq!(id(source, "gpt-9-sol"), ("openai/gpt-9-sol".into(), false));
        // A harness name that no provider uses stays as it is.
        assert_eq!(
            id(source, "codex-auto-review"),
            ("codex-auto-review".into(), false)
        );
        // A name that names an unknown provider stays as it is.
        assert_eq!(
            id(source, "example/model-1"),
            ("example/model-1".into(), false)
        );
        for missing in ["", "  ", "unknown", "Unknown"] {
            assert_eq!(id(source, missing), (UNKNOWN.into(), false));
        }
    }

    #[test]
    fn only_antigravity_names_carry_an_effort_suffix() {
        assert_eq!(
            id(ANTIGRAVITY, "gemini-4-neon-medium"),
            ("google/gemini-4-neon".into(), true)
        );
        assert_eq!(
            id(ANTIGRAVITY, "claude-sonnet-4-5-high"),
            ("anthropic/claude-sonnet-4-5".into(), true)
        );
        assert_eq!(
            id(ANTIGRAVITY, "google/gemini-4-neon-xhigh"),
            ("google/gemini-4-neon".into(), true)
        );
        assert_eq!(split_antigravity_effort("high"), ("high", None));
        assert_eq!(
            id("codex_cli_jsonl", "gemini-4-neon-medium"),
            ("google/gemini-4-neon-medium".into(), false)
        );
    }

    fn effort(source: &str, raw: &str) -> (String, bool, Option<&'static str>) {
        let model = canonical(source, raw);
        (model.id, model.registered, model.effort)
    }

    #[test]
    fn a_registered_name_is_never_split_for_an_effort() {
        // `vispark/vision-medium` is a registered model, not `vision` at
        // `medium`; whole and short, it carries no effort.
        for raw in ["vispark/vision-medium", "vision-medium", "Vision-Medium"] {
            assert_eq!(
                effort(ANTIGRAVITY, raw),
                ("vispark/vision-medium".into(), true, None),
                "{raw}"
            );
        }
        assert_eq!(
            effort(ANTIGRAVITY, "vispark/vision-medium-high"),
            ("vispark/vision-medium".into(), true, Some("high"))
        );
        assert_eq!(
            effort(ANTIGRAVITY, "gemini-4-neon-medium"),
            ("google/gemini-4-neon".into(), true, Some("medium"))
        );
        // An unregistered model keeps the Antigravity convention.
        assert_eq!(
            effort(ANTIGRAVITY, "gemini-9-low"),
            ("google/gemini-9".into(), false, Some("low"))
        );
        // Other harnesses append no effort.
        assert_eq!(
            effort("codex_cli_jsonl", "gemini-9-low"),
            ("google/gemini-9-low".into(), false, None)
        );
    }

    #[test]
    fn any_utf8_name_is_read_without_splitting_a_character() {
        for source in [ANTIGRAVITY, "claude_code_transcript"] {
            for raw in [
                "通义千问",
                "通义千问-高",
                "通义-high",
                "模型-medium",
                "é-low",
            ] {
                let model = canonical(source, raw);
                assert!(!model.id.is_empty(), "{raw}");
            }
        }
        assert_eq!(
            effort(ANTIGRAVITY, "通义-high"),
            ("通义".into(), false, Some("high"))
        );
        assert_eq!(
            effort(ANTIGRAVITY, "通义千问"),
            ("通义千问".into(), false, None)
        );
    }

    #[test]
    fn an_unregistered_name_keeps_the_spelling_upstream_wrote() {
        assert_eq!(
            id("codex_cli_jsonl", "Qwen/Qwen2.5-Coder-7B-Instruct"),
            ("Qwen/Qwen2.5-Coder-7B-Instruct".into(), false)
        );
        assert_eq!(
            id("codex_cli_jsonl", "Claude-Opus-9"),
            ("anthropic/Claude-Opus-9".into(), false)
        );
    }

    #[test]
    fn the_registry_is_well_formed() {
        let registry = registry();
        assert!(registry.ids.len() > 100);
        // No two IDs differ only in case, so a lowercase match is unique.
        let file: RegistryFile = serde_json::from_str(REGISTRY_JSON).unwrap();
        assert_eq!(
            registry.ids.len(),
            file.canonical_ids.len() + file.local_models.len()
        );
        for id in registry.ids.values() {
            assert!(id.split_once('/').is_some(), "{id}");
        }
        for (alias, target) in &registry.aliases {
            assert_eq!(
                registry.ids.get(&target.to_ascii_lowercase()),
                Some(target),
                "{alias} -> {target}"
            );
            assert!(!registry.ids.contains_key(alias), "{alias}");
        }
        // A registered ID keeps the spelling of the registry.
        assert_eq!(
            id("codex_cli_jsonl", "minimax-text-01"),
            ("minimax/MiniMax-Text-01".into(), true)
        );
    }
}
