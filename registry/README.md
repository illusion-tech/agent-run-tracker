# agent-run-registry

Use this crate to validate declarations such as Git commit trailers and
to look up public model prices. It embeds the same data as the matching
version of [ART](https://github.com/illusion-tech/agent-run-tracker).
All lookups work offline. For consistent results, pin the same version
in the CLI and the consumer.

```toml
[dependencies]
agent-run-registry = "=0.13.0"
```

## Check an identity

A T3 session can run several engines and models. Check each identifier
independently against evidence from the session.

| Registry | What it identifies | Example |
| --- | --- | --- |
| `harnesses()` | Entry point, including the surface | `t3tools/t3code/desktop` |
| `runtimes()` | Engine executing the work | `openai/codex` |
| `models()` | Model, including its variant | `openai/gpt-6.3-astra` |

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use agent_run_registry::{harnesses, models, runtimes};

    harnesses()?.check("t3tools/t3code/desktop")?;
    runtimes()?.check("openai/codex")?;
    models()?.check("openai/gpt-6.3-astra")?;

    // A display name can suggest several surfaces.
    let hint = harnesses()?.check("Codex").unwrap_err();
    assert!(hint.candidates.iter().any(|id| id == "openai/codex/cli"));
    Ok(())
}
```

Only an exact registered ID passes `check`. An alias, case variant or
hint can suggest candidates. Verify the intended ID before using it.

## Find the rate for the request date

The price list uses USD per million tokens. The date is in UTC. Each
entry gives the effective date, source and separate rates for input,
cache reads, cache writes and output. A missing entry or rate leaves
the relevant cost unknown. For example, this release recognizes
`aleph-alpha/bienenelfe-1` but has no first-party rate for it.

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let prices = agent_run_registry::pricelist()?;
    let price = prices.lookup("tencent/hy4.1-flash", "2026-12-30");
    match price.and_then(|p| p.entry.output) {
        Some(rate) => println!("{rate} USD per million output tokens"),
        None => println!("Output price unknown"),
    }
    Ok(())
}
```

## Update the data

Follow the [registration and pricing rules](https://github.com/illusion-tech/agent-run-tracker/blob/v0.13.0/docs/registry.md)
and open a pull request. New entries become available in the release
that includes them. A registry that fails its integrity checks returns
a load error.

The model catalog comes from [models.dev](https://github.com/anomalyco/models.dev) (MIT).
