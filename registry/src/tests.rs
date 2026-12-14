use super::*;

fn candidates(result: Result<(), Unregistered>) -> Vec<String> {
    result.expect_err("unregistered").candidates
}

mod harness {
    use super::*;

    fn fixture() -> serde_json::Value {
        serde_json::json!({
            "entries": [
                {
                    "id": "vendor/agent/cli", "display_name": "Agent CLI",
                    "sources": [{"url": "https://example.com/cli", "checked_at": "2026-10-28"}]
                },
                {
                    "id": "vendor/agent/desktop", "display_name": "Agent Desktop",
                    "sources": [{"url": "https://example.com/desktop", "checked_at": "2026-10-28"}]
                }
            ],
            "hints": [
                {"input": "Agent", "candidates": ["vendor/agent/cli", "vendor/agent/desktop"]},
                {"input": "Agent CLI", "candidates": ["vendor/agent/cli"]}
            ]
        })
    }

    fn parse(file: &serde_json::Value) -> Result<HarnessRegistry, RegistryError> {
        HarnessRegistry::parse(&file.to_string())
    }

    #[test]
    fn bundled_registry_accepts_registered_surfaces_individually() {
        let registry = harnesses().expect("valid bundled registry");
        for surface in ["cli", "web", "desktop", "ide-extension"] {
            assert!(registry.check(&format!("openai/codex/{surface}")).is_ok());
        }
        assert!(registry.check("anysphere/cursor/ide").is_ok());
        assert!(registry.check("anysphere/cursor/cli").is_ok());
        assert!(registry.check("anysphere/cursor/ide-extension").is_err());
        assert!(registry.check("deepseek/harness/desktop").is_ok());
        assert!(registry.check("deepseek/harness/cli").is_err());
        assert!(registry.check("minimax/minimax-code/desktop").is_ok());
        for id in registry.ids() {
            assert!(registry.check(id).is_ok(), "{id}");
            assert!(registry.display_name(id).is_some(), "{id}");
        }
    }

    #[test]
    fn bundled_entries_and_hints_are_in_order() {
        let file: serde_json::Value = serde_json::from_str(HARNESS_JSON).unwrap();
        let ids: Vec<&str> = file["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap())
            .collect();
        assert!(ids.is_sorted(), "entries are in ID order");
        let inputs: Vec<&str> = file["hints"]
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["input"].as_str().unwrap())
            .collect();
        assert!(inputs.is_sorted(), "hints are in input order");
    }

    #[test]
    fn aliases_and_case_variants_suggest_but_never_pass() {
        let registry = parse(&fixture()).unwrap();
        for value in ["Agent CLI", "AGENT CLI", "Vendor/Agent/CLI"] {
            assert_eq!(
                candidates(registry.check(value)),
                ["vendor/agent/cli"],
                "{value}"
            );
        }
        assert!(registry.check("vendor/agent/cli").is_ok());
    }

    #[test]
    fn ambiguous_names_list_all_candidates_without_choosing_a_surface() {
        let registry = parse(&fixture()).unwrap();
        assert_eq!(
            candidates(registry.check("Agent")),
            ["vendor/agent/cli", "vendor/agent/desktop"]
        );
    }

    #[test]
    fn unregistered_combinations_and_placeholders_require_registration() {
        let registry = parse(&fixture()).unwrap();
        for value in [
            "vendor/agent/web",
            "vendor/agent",
            "other/agent/cli",
            "unknown",
            "other",
            "New Agent",
            " vendor/agent/cli",
            "vendor/agent/cli ",
        ] {
            assert!(candidates(registry.check(value)).is_empty(), "{value:?}");
        }
    }

    #[test]
    fn malformed_ids_cannot_be_registered() {
        for id in [
            "agent",
            "vendor/agent",
            "vendor/agent/cli/extra",
            "/agent/cli",
            "vendor//cli",
            "vendor/agent/",
            "Vendor/agent/cli",
            "vendor/Agent/cli",
            "vendor/agent/CLI",
            "vendor/agent/tui",
            "vendor/agent/cloud",
            "vendor/agent/api",
            "vendor/agent/other",
            "vendor/agent/unknown",
            "unknown/agent/cli",
            "vendor/other/cli",
            "vendor/agent_/cli",
            "vendor/agent.name/cli",
            "vendor/-agent/cli",
            "vendor/agent-/cli",
            "vendor/agent--name/cli",
            "vendor/age nt/cli",
            "vendor/agent/cli\n",
            "厂商/agent/cli",
        ] {
            let mut file = fixture();
            file["entries"][0]["id"] = id.into();
            file["hints"] = serde_json::json!([]);
            assert!(parse(&file).is_err(), "{id:?}");
        }
    }

    #[test]
    fn malformed_empty_and_duplicate_registries_fail_closed() {
        for json in ["invalid json", "{}", r#"{"entries":[],"hints":[]}"#] {
            assert!(HarnessRegistry::parse(json).is_err(), "{json}");
        }
        let mut file = fixture();
        let duplicate = file["entries"][0].clone();
        file["entries"].as_array_mut().unwrap().push(duplicate);
        assert!(parse(&file).is_err());
        let mut file = fixture();
        file["unexpected"] = true.into();
        assert!(parse(&file).is_err());
        let mut file = fixture();
        file["entries"][0]["unexpected"] = true.into();
        assert!(parse(&file).is_err());
    }

    #[test]
    fn entries_require_display_names_and_dated_sources() {
        for value in ["", " ", "Name\n"] {
            let mut file = fixture();
            file["entries"][0]["display_name"] = value.into();
            assert!(parse(&file).is_err(), "{value:?}");
        }
        for sources in [
            serde_json::json!([]),
            serde_json::json!([{"url": "", "checked_at": "2026-10-28"}]),
            serde_json::json!([{"url": "https://", "checked_at": "2026-10-28"}]),
            serde_json::json!([{"url": "http://example.com", "checked_at": "2026-10-28"}]),
            serde_json::json!([{"url": "https://example.com/bad url", "checked_at": "2026-10-28"}]),
            serde_json::json!([{"url": "https://example.com", "checked_at": ""}]),
            serde_json::json!([{"url": "https://example.com"}]),
            serde_json::json!([{"url": "https://example.com", "checked_at": "2026-02-29"}]),
        ] {
            let mut file = fixture();
            file["entries"][0]["sources"] = sources.clone();
            assert!(parse(&file).is_err(), "{sources}");
        }
    }

    #[test]
    fn checked_dates_are_real_calendar_dates() {
        for value in ["2026-10-28", "2024-02-29", "2000-02-29"] {
            assert!(valid_date(value), "{value}");
        }
        for value in [
            "2026-2-28",
            "2026-13-01",
            "2026-04-31",
            "2026-01-00",
            "1900-02-29",
            "0000-01-01",
            "二〇二六-10-28",
        ] {
            assert!(!valid_date(value), "{value}");
        }
    }

    #[test]
    fn conflicting_empty_and_unknown_hint_targets_are_rejected() {
        for hint in [
            serde_json::json!({"input": "", "candidates": ["vendor/agent/cli"]}),
            serde_json::json!({"input": "Agent\n", "candidates": ["vendor/agent/cli"]}),
            serde_json::json!({"input": "Agent", "candidates": []}),
            serde_json::json!({"input": "Agent", "candidates": ["vendor/agent/web"]}),
            serde_json::json!({"input": "Agent", "candidates": ["vendor/agent/cli", "vendor/agent/cli"]}),
            serde_json::json!({"input": "VENDOR/AGENT/CLI", "candidates": ["vendor/agent/desktop"]}),
        ] {
            let mut file = fixture();
            file["hints"] = serde_json::json!([hint]);
            assert!(parse(&file).is_err(), "{}", file["hints"]);
        }
        let mut file = fixture();
        file["hints"][1]["input"] = "AGENT".into();
        assert!(parse(&file).is_err());
    }
}

mod model {
    use super::*;

    fn fixture() -> serde_json::Value {
        serde_json::json!({
            "source": "https://models.dev/models.json?type=all",
            "retrieved_at": "2026-10-28T08:28:23Z",
            "canonical_ids": ["lab/model-1", "lab/model-1-fast"],
            "local_models": [],
            "aliases": [{
                "alias": "old-model",
                "canonical_id": "lab/model-1",
                "source": "https://example.com/models"
            }]
        })
    }

    fn parse(file: &serde_json::Value) -> Result<ModelRegistry, RegistryError> {
        ModelRegistry::parse(&file.to_string())
    }

    #[test]
    fn bundled_registry_is_valid_and_preserves_variants() {
        let registry = models().expect("valid bundled registry");
        for id in [
            "anthropic/claude-opus-5-5",
            "openai/gpt-6.1-sol",
            "xiaomi/mimo-v2.6-pro",
            "xiaomi/mimo-v2.6-pro-ultraspeed",
            "minimax/MiniMax-M4",
        ] {
            assert!(registry.check(id).is_ok(), "{id}");
        }
        for (alias, target) in registry.aliases() {
            assert!(registry.check(alias).is_err(), "{alias}");
            assert!(registry.contains(target), "{target}");
        }
    }

    #[test]
    fn bundled_snapshot_is_in_order() {
        let file: serde_json::Value = serde_json::from_str(MODEL_JSON).unwrap();
        let ids: Vec<&str> = file["canonical_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| id.as_str().unwrap())
            .collect();
        assert!(ids.is_sorted(), "canonical_ids are in ID order");
    }

    #[test]
    fn aliases_and_case_variants_only_suggest_exact_ids() {
        let registry = parse(&fixture()).unwrap();
        for value in ["old-model", "OLD-MODEL", "LAB/MODEL-1", "model-1"] {
            assert_eq!(
                candidates(registry.check(value)),
                ["lab/model-1"],
                "{value}"
            );
        }
        assert!(registry.check("lab/model-1").is_ok());
        assert!(registry.check("lab/model-1-fast").is_ok());
    }

    #[test]
    fn unknown_and_ambiguous_ids_require_registration() {
        let mut file = fixture();
        file["canonical_ids"]
            .as_array_mut()
            .unwrap()
            .push(serde_json::json!("other/model-1"));
        let registry = parse(&file).unwrap();
        assert_eq!(
            registry.lookup("model-1").candidates,
            ["lab/model-1", "other/model-1"]
        );
        assert_eq!(
            candidates(registry.check("model-1")),
            ["lab/model-1", "other/model-1"]
        );
        for value in ["GPT-6", "lab/new-model", " lab/model-1"] {
            assert!(candidates(registry.check(value)).is_empty(), "{value:?}");
        }
    }

    #[test]
    fn local_registration_requires_source_and_no_duplicate() {
        let mut file = fixture();
        file["local_models"] = serde_json::json!([{
            "id": "local/new-model", "source": "https://example.com/new-model"
        }]);
        let registry = parse(&file).unwrap();
        assert!(registry.check("local/new-model").is_ok());
        file["local_models"][0]["source"] = serde_json::json!("");
        assert!(parse(&file).is_err());
        file["local_models"][0]["source"] = serde_json::json!("https://example.com/new-model");
        file["local_models"][0]["id"] = serde_json::json!("lab/model-1");
        assert!(parse(&file).is_err());
    }

    #[test]
    fn malformed_registry_cannot_be_used() {
        for ids in [
            serde_json::json!([]),
            serde_json::json!(["lab/model-1", "lab/model-1"]),
            serde_json::json!(["lab/model-1", "LAB/MODEL-1"]),
            serde_json::json!(["model-1"]),
            serde_json::json!(["lab/model 1"]),
            serde_json::json!(["/model-1"]),
            serde_json::json!(["lab/"]),
            serde_json::json!(["lab/model/1"]),
        ] {
            let mut file = fixture();
            file["canonical_ids"] = ids.clone();
            file["aliases"] = serde_json::json!([]);
            assert!(parse(&file).is_err(), "{ids}");
        }
        assert!(ModelRegistry::parse("{}").is_err());
        assert!(ModelRegistry::parse("invalid json").is_err());
        for field in ["source", "retrieved_at"] {
            let mut file = fixture();
            file[field] = " ".into();
            assert!(parse(&file).is_err(), "{field}");
        }
        let mut file = fixture();
        file["unexpected"] = true.into();
        assert!(parse(&file).is_err());
    }

    #[test]
    fn conflicting_aliases_cannot_be_used() {
        let mut file = fixture();
        file["aliases"][0]["canonical_id"] = serde_json::json!("lab/unknown");
        assert!(parse(&file).is_err());
        let mut file = fixture();
        let mut second = file["aliases"][0].clone();
        second["alias"] = serde_json::json!("OLD-MODEL");
        second["canonical_id"] = serde_json::json!("lab/model-1-fast");
        file["aliases"].as_array_mut().unwrap().push(second);
        assert!(parse(&file).is_err());
        // An alias never equals a registered ID, also in another case: the
        // ID would shadow the alias's target.
        for alias in ["lab/model-1-fast", "LAB/MODEL-1-FAST", "Lab/Model-1"] {
            let mut file = fixture();
            file["aliases"][0]["alias"] = serde_json::json!(alias);
            assert!(parse(&file).is_err(), "{alias}");
        }
        let mut file = fixture();
        file["aliases"][0]["source"] = serde_json::json!("");
        assert!(parse(&file).is_err());
    }
}
