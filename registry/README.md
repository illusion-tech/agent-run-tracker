# agent-run-registry

Canonical harness, runtime and model IDs of AI coding agent runs, and public reference
prices of the models. This crate is the one source of this data for
[`agent-run-tracker`](https://github.com/illusion-tech/agent-run-tracker)
(`art`) and for every project that checks the IDs, such as commit trailers that
name the harness and model of a change.

- **Harnesses**: `<publisher>/<product>/<surface>`, such as
  `openai/codex/desktop`, each registered with a display name and dated
  sources, plus hints for display names.
- **Runtimes** use `<publisher>/<product>`, such as `openai/codex`. Query
  `agent_run_registry::runtimes()` independently of the harness. The
  registry never derives one ID by trimming another.
- **Models**: `<lab>/<model>`, such as `anthropic/claude-opus-5-5`: a
  snapshot of the [models.dev](https://models.dev) catalog, local
  registrations with sources, and aliases.
- **Pricelist**: public API list prices in USD per 1M tokens (`input`,
  `cache_read`, `cache_write` and `output`) for registered models, each with the
  day it took effect and its source.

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

`pricelist` returns the price in effect on a given day:

```rust
let prices = agent_run_registry::pricelist()?;
if let Some(price) = prices.lookup("anthropic/claude-opus-5-5", "2026-12-21") {
    println!("{:?} USD per 1M output tokens", price.entry.output);
}
```

The data is embedded in the build and read without network access. A file that
breaks its integrity rules fails to load. To register a harness or a model, or to
add a price, follow the
[registration rules](https://github.com/illusion-tech/agent-run-tracker/blob/main/docs/registry.md)
and open a pull request. The data is usable from the release that includes it.

Model data: [models.dev](https://github.com/anomalyco/models.dev) (MIT).
