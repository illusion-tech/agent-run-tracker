use super::*;

fn candidates(result: Result<(), Unregistered>) -> Vec<String> {
    result.expect_err("unregistered").candidates
}

#[test]
fn surfaces_and_runtimes_have_independent_catalogs() {
    let hosts = harnesses().unwrap();
    let engines = runtimes().unwrap();
    let t3 = "t3tools/t3code/desktop";
    assert_eq!(hosts.display_name(t3), Some("T3 Code Desktop"));
    assert_eq!(candidates(hosts.check("T3 Code")), [t3]);
    assert!(!hosts.contains("t3tools/t3code/web"));
    assert_eq!(
        engines.ids().collect::<Vec<_>>(),
        [
            "anthropic/claude-code",
            "google/antigravity",
            "openai/codex"
        ]
    );
    assert_eq!(candidates(engines.check("Codex")), ["openai/codex"]);
    assert_eq!(engines.lookup("OPENAI/CODEX").kind, MatchKind::CaseVariant);
    assert!(!engines.contains("openai/codex/cli"));
    assert!(!hosts.contains("openai/codex"));
    for invalid in [
        "openai/codex/cli",
        "openai",
        "unknown/model",
        "OpenAI/codex",
    ] {
        assert!(RuntimeRegistry::parse(&RUNTIME_JSON.replace("openai/codex", invalid)).is_err());
    }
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
    fn a_renamed_product_suggests_only_the_surfaces_that_are_registered() {
        let registry = harnesses().expect("valid bundled registry");
        let ide = "anysphere/cursor/ide";
        assert_eq!(
            registry.display_name(ide),
            Some("Grok Build editor (formerly Cursor)")
        );
        for name in ["Cursor IDE", "Grok Build Editor", "Grok Build IDE"] {
            assert_eq!(candidates(registry.check(name)), [ide], "{name}");
        }
        assert_eq!(
            candidates(registry.check("Grok Build")),
            [ide, "xai/grok-build/cli"]
        );
        // The Agents Window and the web app are surfaces of their own, so
        // their names must not suggest the editor.
        for name in [
            "Grok Build Agents Window",
            "Grok Build Desktop",
            "Grok Build Web",
            "xai/grok-build/desktop",
            "xai/grok-build/web",
        ] {
            assert!(candidates(registry.check(name)).is_empty(), "{name}");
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
            "inclusionai/ling-3.3-flash",
            "tencent/hy4-flash",
            "tencent/hy4.1-flash",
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

mod pricelist {
    use super::*;

    fn model_fixture() -> ModelRegistry {
        ModelRegistry::parse(
            &serde_json::json!({
                "source": "https://example.com/models.json",
                "retrieved_at": "2026-12-03T00:00:00Z",
                "canonical_ids": ["lab/model-a", "lab/model-b"],
                "local_models": [],
                "aliases": []
            })
            .to_string(),
        )
        .unwrap()
    }

    fn pricelist_fixture() -> serde_json::Value {
        serde_json::json!({
            "schema_version": 1,
            "pricelist_version": "2026-12-18",
            "currency": "USD",
            "unit": "per_1m_tokens",
            "note": "Test fixture pricelist",
            "models": {
                "lab/model-a": [
                    {
                        "effective_date": "2026-12-01",
                        "checked_at": "2026-12-18",
                        "input": 3.0,
                        "cache_read": 0.15,
                        "cache_write": 3.0,
                        "output": 15.0,
                        "tier": "standard",
                        "source": "https://example.com/pricing",
                        "notes": "Initial rate"
                    },
                    {
                        "effective_date": "2027-01-12",
                        "checked_at": "2026-12-18",
                        "input": 3.0,
                        "cache_read": 0.15,
                        "cache_write": 3.75,
                        "output": 15.0,
                        "tier": "standard",
                        "source": "https://example.com/pricing"
                    }
                ],
                "lab/model-b": [
                    {
                        "effective_date": "2026-12-05",
                        "checked_at": "2026-12-18",
                        "input": 1.0,
                        "cache_read": 0.0,
                        "cache_write": null,
                        "output": 4.0,
                        "tier": "standard",
                        "source": "https://example.com/pricing-b"
                    }
                ]
            }
        })
    }

    fn parse(file: &serde_json::Value) -> Result<PricelistRegistry, RegistryError> {
        PricelistRegistry::parse_with_models(&file.to_string(), &model_fixture())
    }

    #[test]
    fn bundled_pricelist_loads_and_covers_registered_models() {
        let pl = pricelist().expect("valid bundled pricelist");
        let models = models().expect("valid bundled models");
        assert_eq!(pl.schema_version(), PRICELIST_SCHEMA_VERSION);
        assert_eq!(pl.currency(), "USD");
        assert_eq!(pl.unit(), "per_1m_tokens");
        for model in [
            "anthropic/claude-fable-5-2",
            "anthropic/claude-haiku-5-5",
            "anthropic/claude-opus-5-5",
            "google/gemini-4-neon",
            "google/gemini-helium",
            "minimax/MiniMax-M4",
            "openai/gpt-6.3-astra",
            "zhipuai/glm-5.4",
        ] {
            assert!(models.contains(model), "{model}");
            assert!(pl.timeline(model).is_some(), "{model}");
        }
        let before = pl.lookup("google/gemini-4-neon", "2027-01-11").unwrap();
        assert_eq!(before.entry.effective_date, "2026-12-03");
        assert_eq!(before.entry.cache_write, Some(3.0));
        let on_change = pl.lookup("google/gemini-4-neon", "2027-01-12").unwrap();
        assert_eq!(on_change.entry.effective_date, "2027-01-12");
        assert_eq!(on_change.entry.cache_write, Some(3.75));
        assert!(pl.lookup("google/gemini-4-neon", "2026-12-02").is_none());
        // Gemini Helium is a Gemini 4 model, so the same cache-write change
        // applies from its release price onward.
        let helium = pl.lookup("google/gemini-helium", "2027-01-11").unwrap();
        assert_eq!(helium.entry.effective_date, "2026-12-18");
        assert_eq!(helium.entry.cache_write, Some(1.5));
        let helium = pl.lookup("google/gemini-helium", "2027-01-12").unwrap();
        assert_eq!(helium.entry.cache_write, Some(1.875));
        assert!(pl.lookup("google/gemini-helium", "2026-12-17").is_none());
        let minimax = pl.lookup("minimax/MiniMax-M4", "2026-12-03").unwrap();
        assert_eq!(minimax.entry.cache_write, None);
        // Anthropic lowered the cache-read price of Sonnet 5.5 on 2026-10-07
        // and changed nothing else.
        let before = pl.lookup("anthropic/claude-sonnet-5-5", "2026-10-06");
        let after = pl.lookup("anthropic/claude-sonnet-5-5", "2026-10-07");
        let (before, after) = (before.unwrap().entry, after.unwrap().entry);
        assert_eq!(before.cache_read, Some(0.2));
        assert_eq!(after.cache_read, Some(0.1));
        assert_eq!(
            (before.input, before.cache_write, before.output),
            (after.input, after.cache_write, after.output)
        );
        // A price is never assumed before the day it took effect.
        assert!(pl.lookup("openai/gpt-6.3-astra", "2026-12-10").is_none());
    }

    #[test]
    fn hy41_list_price_applies_only_to_the_new_model_from_its_first_verified_day() {
        let pl = pricelist().unwrap();
        let model = "tencent/hy4.1-flash";
        assert!(pl.lookup(model, "2026-12-23").is_none());
        let price = pl.lookup(model, "2026-12-24").unwrap().entry;
        assert_eq!(price.input, Some(0.07));
        assert_eq!(price.cache_read, Some(0.003));
        assert_eq!(price.cache_write, None);
        assert_eq!(price.output, Some(0.281));
        // Tencent reused an API name. The two canonical IDs stay separate.
        assert!(pl.lookup("tencent/hy4-flash", "2026-12-24").is_none());
    }

    #[test]
    fn lookup_matches_latest_effective_date_or_none_before_first() {
        let pl = parse(&pricelist_fixture()).unwrap();
        assert!(pl.lookup("lab/model-a", "2026-11-30").is_none());
        assert_eq!(
            pl.lookup("lab/model-a", "2026-12-01")
                .unwrap()
                .entry
                .cache_write,
            Some(3.0)
        );
        assert_eq!(
            pl.lookup("lab/model-a", "2027-01-11")
                .unwrap()
                .entry
                .cache_write,
            Some(3.0)
        );
        assert_eq!(
            pl.lookup("lab/model-a", "2027-01-12")
                .unwrap()
                .entry
                .cache_write,
            Some(3.75)
        );
        assert!(pl.lookup("lab/model-a", "not-a-date").is_none());
        assert!(pl.lookup("lab/missing", "2026-12-10").is_none());
    }

    #[test]
    fn invalid_pricelist_fails_closed() {
        let mut wrong_schema = pricelist_fixture();
        wrong_schema["schema_version"] = 2.into();
        assert!(parse(&wrong_schema).is_err());

        let mut wrong_currency = pricelist_fixture();
        wrong_currency["currency"] = "EUR".into();
        assert!(parse(&wrong_currency).is_err());

        let mut wrong_unit = pricelist_fixture();
        wrong_unit["unit"] = "per_1k_tokens".into();
        assert!(parse(&wrong_unit).is_err());

        let mut empty_models = pricelist_fixture();
        empty_models["models"] = serde_json::json!({});
        assert!(parse(&empty_models).is_err());

        let mut unregistered_model = pricelist_fixture();
        unregistered_model["models"]["lab/unregistered"] =
            unregistered_model["models"]["lab/model-b"].clone();
        assert!(parse(&unregistered_model).is_err());

        let mut empty_timeline = pricelist_fixture();
        empty_timeline["models"]["lab/model-b"] = serde_json::json!([]);
        assert!(parse(&empty_timeline).is_err());

        let mut unsorted_dates = pricelist_fixture();
        unsorted_dates["models"]["lab/model-a"]
            .as_array_mut()
            .unwrap()
            .reverse();
        assert!(parse(&unsorted_dates).is_err());

        let mut duplicate_date = pricelist_fixture();
        duplicate_date["models"]["lab/model-a"][1]["effective_date"] = "2026-12-01".into();
        assert!(parse(&duplicate_date).is_err());

        let mut negative_price = pricelist_fixture();
        negative_price["models"]["lab/model-a"][0]["input"] = (-1.0).into();
        assert!(parse(&negative_price).is_err());

        for url in [
            "http://example.com",
            "https://?invalid-no-host",
            "https://#frag",
            "https:///path",
            "https://:443/path",
            "https://user@example.com/path",
            "https://example.com:65536/pricing",
            "https://example.com:0/pricing",
            "https://example.com:0443/pricing",
        ] {
            let mut bad_url = pricelist_fixture();
            bad_url["models"]["lab/model-a"][0]["source"] = url.into();
            assert!(parse(&bad_url).is_err(), "{url}");
        }
        let mut valid_port_url = pricelist_fixture();
        valid_port_url["models"]["lab/model-a"][0]["source"] =
            "https://example.com:443/pricing".into();
        assert!(parse(&valid_port_url).is_ok());

        let mut missing_checked_at = pricelist_fixture();
        missing_checked_at["models"]["lab/model-a"][0]
            .as_object_mut()
            .unwrap()
            .remove("checked_at");
        assert!(parse(&missing_checked_at).is_err());

        let mut bad_checked_at = pricelist_fixture();
        bad_checked_at["models"]["lab/model-a"][0]["checked_at"] = "2026-02-30".into();
        assert!(parse(&bad_checked_at).is_err());

        let mut unknown_field = pricelist_fixture();
        unknown_field["extra"] = true.into();
        assert!(parse(&unknown_field).is_err());

        // Duplicate canonical model key in JSON with distinct valid effective dates
        // must fail rather than silently overwriting the earlier timeline.
        let duplicate_model_json = r#"{
            "schema_version": 1,
            "pricelist_version": "2026-12-18",
            "currency": "USD",
            "unit": "per_1m_tokens",
            "note": "Public list reference rates.",
            "models": {
                "lab/model-a": [
                    {
                        "effective_date": "2026-12-03",
                        "checked_at": "2026-12-18",
                        "input": 3.0,
                        "cache_read": 0.15,
                        "cache_write": 3.0,
                        "output": 15.0,
                        "tier": "standard",
                        "source": "https://example.com/pricing"
                    }
                ],
                "lab/model-a": [
                    {
                        "effective_date": "2027-01-12",
                        "checked_at": "2026-12-18",
                        "input": 3.0,
                        "cache_read": 0.15,
                        "cache_write": 3.75,
                        "output": 15.0,
                        "tier": "standard",
                        "source": "https://example.com/pricing"
                    }
                ]
            }
        }"#;
        let dup_err = PricelistRegistry::parse_with_models(duplicate_model_json, &model_fixture())
            .unwrap_err()
            .to_string();
        assert!(dup_err.contains("duplicate"), "{dup_err}");
    }
}
