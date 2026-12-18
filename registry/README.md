# agent-run-registry

Canonical harness and model IDs of AI coding agent runs. This crate is the
one source of these IDs for [`agent-run-tracker`](https://github.com/illusion-tech/agent-run-tracker)
(`art`) and for every project that checks them, such as commit trailers that
name the harness and model of a change.

- **Harnesses**: `<publisher>/<product>/<surface>`, such as
  `openai/codex/desktop`, each registered with a display name and dated
  sources, plus hints for display names.
- **Models**: `<lab>/<model>`, such as `anthropic/claude-opus-5-5`: a
  snapshot of the [models.dev](https://models.dev) catalog, local
  registrations with sources, and aliases.
- **Pricelist**: dated public API reference unit prices (`USD` per 1M tokens)
  keyed by registered canonical model ID, with strictly increasing
  `effective_date` entries (`input`, `cache_read`, `cache_write`, `output`).

A declared ID must be registered exactly. `check` accepts only the exact ID
and otherwise lists candidates (case variants, hint or alias targets) that
the declarer verifies; it never accepts or rewrites them.

```rust
let harnesses = agent_run_registry::harnesses()?;
if let Err(unregistered) = harnesses.check("Codex") {
    // `Codex` is a hint: every registered surface of the product.
    assert!(unregistered.candidates.contains(&"openai/codex/cli".to_owned()));
}
```

The registries are embedded in the build and read without network access;
a registry that breaks its integrity rules fails to load. To register a
harness or a model, follow the
[registration rules](https://github.com/illusion-tech/agent-run-tracker/blob/main/docs/registry.md)
and open a pull request; an ID is usable from the release that includes it.

Model data: [models.dev](https://github.com/anomalyco/models.dev) (MIT).
