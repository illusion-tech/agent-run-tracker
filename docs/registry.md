# Harness, Runtime and Model Registries

ART embeds its registries in `agent-run-registry`. Lookup is offline.
The CLI and downstream consumers such as commit validators see the
snapshot in the release they pin. Use the same release locally and in CI.

| Question | Example | Data under `registry/data/` |
| --- | --- | --- |
| Where did the user interact with the agent? | `t3tools/t3code/desktop` | [Harnesses](#2-harness-registry) in `harness-registry.json` |
| Which engine ran the work? | `openai/codex` | [Runtimes](#25-runtime-ids) in `runtime-registry.json` |
| Which model did the provider report? | `openai/gpt-6.3-astra` | [Models](#3-model-registry) in `model-registry.json` |
| Which public rate applied on the request date? | USD per million tokens | [Prices](#4-public-reference-pricelist-pricelistjson) in `pricelist.json` |

## 1. Where IDs Are Checked

### Query the embedded registries

Use `lookup` to find candidates. Verify the actual session before using
`check`. The three identity flags work separately or together.

```sh
art --json registry lookup --harness "T3 Code" --runtime Codex
art --json registry check --harness t3tools/t3code/desktop --runtime openai/codex
art --json registry check --model openai/gpt-6.3-astra
art --json registry pricelist --model openai/gpt-6.3-astra --date 2026-12-29
```

Only `exact` is valid for declarations. A case variant, display name, hint,
alias or short name can produce candidates. ART lists all strict candidates
in ID order. If a model alias also matches a short name, the result reports
`alias` and includes both sets. With no strict suggestions, `lookup` can
search fragments. It never chooses a candidate. See the
[CLI response and exit codes](cli-design.md#registry-discovery-and-checks).

Use `art --json describe registry check` to inspect the accepted arguments
offline. When a supplied ID fails an exact check, the final stderr diagnostic
has `code: "unregistered_id"` and retains the registry version and the results
for **all** supplied fields. Read those results before correcting an ID.
Do not automatically substitute a candidate. A syntax error has
`phase: "parse"` and runs no registry check.

### Declarations and observations

- **Run and commit declarations.** `run start` and `run restore` require an
  exact harness. Validation rejects an unregistered `run_started.harness_id`.
  Check an optional root runtime independently. Consumers decide whether
  to reject a commit trailer. A valid spelling alone proves no execution.
- **Native logs.** Preserve the observed `raw_model_id` even if the model
  is unknown. Reports can resolve an alias or show `unregistered_models`.
  Use `art report doctor` to find missing registrations. Do not substitute
  a family name, configured model or price.
- **Hosted requests.** A registration, file path, inventory or tool result
  cannot prove a provider model. Resolve matched OpenAI and Gemini receipts
  separately. Conflicting provider identities withhold attribution and
  reference pricing. See [request evidence](cli-design.md#independent-request-evidence).
- **Readers.** `harness.adapters` lists candidate readers. A registered
  surface may have none. Query [engine capabilities](adapters.md#hosting-a-native-engine)
  for the source file, selectors and proof needed for a particular import.
  Check the [workflow rows](cli-design.md#check-a-workflow-offline) of
  that source separately. A registry entry cannot establish support for
  a delegation or a particular native version.

## 2. Harness Registry

### 2.1 IDs

A harness ID is `<publisher>/<product>/<surface>`, such as
`openai/codex/desktop`. These IDs are ART's registration convention, not IDs
that a vendor or an external catalog defines.

- `publisher` and `product` are lowercase ASCII letters and digits, with
  single hyphens joining non-empty parts. `unknown` and `other` are never
  used as placeholders.
- The publisher is the publisher of the product, not the lab of a model the
  product calls.
- A new display name or an ordinary software version does not make a new ID.

The surface is one of the following, and each product and surface pair is
registered on its own:

| Surface | Definition | Example |
| --- | --- | --- |
| `cli` | A terminal entry point, including interactive TUIs and non-interactive command-line runs | Running Codex CLI directly in an IDE's terminal is still `openai/codex/cli` |
| `web` | Task interaction in a browser, including a web UI served locally | Using `kimi web` in a browser is `moonshotai/kimi-code/web` |
| `desktop` | The agent of a standalone desktop application | A Codex desktop session is `openai/codex/desktop` |
| `ide-extension` | An agent workflow that joins an IDE through a plugin or extension | Using the Codex extension inside VS Code is `openai/codex/ide-extension` |
| `ide` | The agent workflow built into a complete IDE | Using the built-in agent of the Cursor editor, now the editor of Grok Build, is `anysphere/cursor/ide` |

### 2.2 Choosing the ID

Name the surface of the main session that provides the task interaction and
context integration, not the process that runs a command or the terminal
that runs `git commit`.

- An IDE extension that provides context integration or session control is
  `ide-extension`, even when it shows a TUI. Using an IDE's terminal only as a
  terminal is `cli`.
- A desktop agent that drives a browser tool does not become `web`, and a
  desktop application that uses a CLI service internally does not become
  `cli`.
- Local, remote and cloud execution are where a session runs, independent of
  its surface.

A Run, like a commit, names one harness: the main session it belongs to.
Several IDs are never joined into one value, and the value is not a trace of
every participant. A registry checks names and registrations; it does not
prove which session, model or tool was actually used.

### 2.3 Fields

- `entries`: each entry has a unique `id`, a `display_name` and at least one
  source. A source has an HTTPS `url` and the calendar date `checked_at`
  (`YYYY-MM-DD`) on which the registrant verified that it supports the
  product and the surface. Machines check the structure only and never fetch
  the source.
- `hints`: each hint has an `input` and at least one candidate. Every
  candidate is registered and listed once. Inputs are unique without regard
  to ASCII case and never equal a registered ID in that way. A hint is never
  a valid ID: an ambiguous input such as `Codex` lists every registered
  surface of the product, and the declarer chooses. If the session ran on
  another surface, register that one ([section 2.4](#24-registering-a-harness-or-surface))
  instead of choosing the nearest candidate. The hint `Grok Build`, for
  example, cannot list the Agents Window of that product, which is an
  interface of its own beside the editor and is not registered yet.

### 2.4 Registering a Harness or Surface

1. Verify the product's official documentation or repository and the actual
   surface. External application catalogs, rankings and the ACP Registry can
   lead to a product but do not own its ID; an ACP adapter, a model service
   and a product surface are not interchangeable. A private tool also names
   its publisher, product and surface, with evidence that a maintainer can
   review.
2. Add the full ID to `entries` with its sources and the date checked, in ID
   order. A registered `cli` does not admit the product's `web`, `desktop` or
   `ide-extension`; verify and register each one.
3. Add the hints that display names or earlier spellings need, in input
   order, and review the candidates of the product's ambiguous names when
   adding a surface. Never register another canonical spelling of a surface,
   and never infer a surface from the names in old commits.
4. Run `cargo test --locked -p agent-run-registry` and open a pull request.
   The ID becomes usable with the release that includes it.
5. When a product is renamed or a source stops working, update the sources
   in a pull request and keep the ID. After a rename, also update the display
   name and add hints for the new one. An ID that published Runs name stays
   registered. Removing any other ID also removes or revises the hints that
   name it, and the pull request states the effect on consumers; an ID is
   never silently mapped to another product or surface.

### 2.5 Runtime IDs

A runtime uses `publisher/product` with the same slug, hint, display-name
and dated HTTPS source rules as a harness. Check the runtime registry
independently. Trimming a surface from a harness ID cannot prove which
engine executed a request.

For example, all segments of a T3 Code Desktop task use the harness
`t3tools/t3code/desktop`. When the root engine changes, start a new Run
with its actual runtime. The [adapter guide](adapters.md#hosting-a-native-engine)
lists supported combinations and the capabilities each needs. Adding a
registry entry alone does not add a reader.

For [T3 host pages](cli-design.md#plan-from-host-pages), a named
provider instance needs an independently verified driver. The CLI
checks that driver against the native source. A model label cannot
select a runtime or split a continuing session.

For `openai/codex`, an exact harness and runtime pair still needs
[native turn evidence](sources/codex_desktop_jsonl.md#earlier-disconnects)
for each T3 root turn, including after a disconnect. A native child
sharing the same host and engine needs its own [delegation and history
checks](sources/codex_desktop_jsonl.md#inherited-native-child-history).

In [metric coverage](cli-design.md#effective-coverage), `harness` counts
Runs with an identified entry point. `runtime` and `model` count attributable
measurements. Use `provider_model` to check provider-reported evidence
on hosted requests.

## 3. Model Registry

### 3.1 IDs

A model ID is `<lab>/<model>`, such as `anthropic/claude-opus-5-5`. The lab
is where the model comes from, not the harness that calls it or a service
that resells it.

- IDs keep the case, version and variant that the registry spells. Variants
  such as `pro` and `pro-ultraspeed` are never merged, and no concrete model
  is inferred from a family name such as `GPT-6`.
- An ID has exactly one `/`, a non-empty lab and model, and no whitespace or
  control characters. IDs are unique without regard to ASCII case, across
  the snapshot and local registrations.

### 3.2 Fields

- `source` and `retrieved_at`: the upstream address of the snapshot and the
  UTC time it was retrieved.
- `canonical_ids`: the full top-level IDs of the
  [models.dev](https://models.dev) catalog
  (`https://models.dev/models.json?type=all`), in ID order.
- `local_models`: registrations for models that models.dev does not list yet.
  Each has the full `id` and a `source` that identifies the model: official
  documentation, or evidence that a maintainer accepts. A local registration
  never adds another spelling of a registered model.
- `aliases`: each has an `alias`, its `canonical_id` and a `source`. The
  `canonical_model_id` of the models.dev provider catalog
  (`https://models.dev/catalog.json?type=all`) can support a mapping; a
  prefix that a tool adds is registered alias by alias, never stripped
  globally. An alias is unique and never equals a registered ID, both without
  regard to ASCII case, and names a registered target. In a strict lookup an
  alias is only a candidate, never a valid value; in reports it names the
  model of an observed name (architecture section 3.4).

### 3.3 Registering or Refreshing Models

1. Retrieve `models.json?type=all` and check the model's full top-level ID.
   A refresh replaces `canonical_ids` in ID order and updates
   `retrieved_at`. The registry is reviewed data and never follows a network
   response on its own.
2. When models.dev does not list the model, add a local registration with
   its source. When models.dev lists the same ID later, the refresh removes
   the local registration.
3. When models.dev drops a model, find out why. A model that is still used,
   or that published records name, becomes a local registration with its
   source; it is never mapped to another model. Review the aliases whose
   target disappears.
4. Run `cargo test --locked -p agent-run-registry` and open a pull request.
   The ID becomes usable with the release that includes it.

Data source: [models.dev](https://github.com/anomalyco/models.dev) (MIT).

## 4. Public Reference Pricelist (`pricelist.json`)

The pricelist holds the public API list prices of models, in USD per 1M tokens.
Reports use it to estimate the cost of requests whose log states none
(`cost_basis = pricelist_recomputed`). The estimate is a common reference, not a
bill: subscription use is never charged at these rates.

### 4.1 Schema and Semantics

The top level holds `schema_version` (`1`), `pricelist_version` (a unique
identifier, by convention the date of the update, such as `2026-12-21`),
`currency` (`"USD"`), `unit` (`"per_1m_tokens"`), `note` and a non-empty `models`
map. Unknown fields are errors.

Each key of `models` is a registered canonical model ID. ART resolves tool
prefixes, aliases and effort suffixes, such as `gemini-4-neon-medium`, before it
looks up a price. Each value is a non-empty list of dated entries:

| Field | Meaning |
| --- | --- |
| `effective_date` | First UTC day (`YYYY-MM-DD`) of the price. Dates strictly increase within a model. |
| `input`, `cache_read`, `cache_write`, `output` | USD per 1M tokens, or `null`. `input` is the rate of uncached input, and `output` includes reasoning tokens. |
| `tier` | Label of the public rate that the entry uses, such as `standard`. |
| `source` | HTTPS address of the vendor's price page. |
| `checked_at` | Day on which the entry was last compared with its source. |
| `notes` | Optional. The assumptions behind the entry. |

- **Free or unknown.** `0.0` records a category that the vendor publishes as
  free. `null` records a rate that is unknown or unpublished, and never counts as
  zero for nonzero usage.
- **One rate per category.** An entry has no conditions. Where a vendor charges
  by prompt length, processing speed or cache lifetime, the entry holds the
  standard rate for short prompts and the shortest listed cache lifetime. `tier`
  and `notes` name what is left out, so the estimate of a long prompt can be too
  low.
- **No guess before the first date.** A request older than the first entry of its
  model has no price.

### 4.2 Consumers and Lookup

In Rust, call `agent_run_registry::pricelist()`, then `lookup(model, date)` for
the entry in effect on a day or `timeline(model)` for all entries. On the command
line, use `art registry pricelist [--model <MODEL>] [--date <YYYY-MM-DD>]`.

### 4.3 Adding or Updating Prices

1. Read the price on the vendor's own page. Use the vendor's API price, not the
   price of a reseller, and compare it with the first-party provider in the
   models.dev catalog.
2. For a new model, set `effective_date` to the first day for which a dated source
   shows this price: the vendor's changelog or, failing that, the commit that
   added the price to models.dev. Without such a source, use the day you checked.
3. For a changed price, append an entry with its own `effective_date`. Never edit
   the price of an earlier entry unless it was wrong, because that changes the
   estimates of past requests.
4. For an unchanged price, update `checked_at`, and `source` if the page moved.
5. Set `pricelist_version`, run `cargo test --locked -p agent-run-registry` and
   open a pull request.

## 5. Integrity

Loading a registry fails, and so does every check that needs it, when:

- the file is malformed, has unknown fields or registers nothing;
- an ID is malformed or duplicated, including a case variant, or a harness
  names an unknown surface;
- a harness or runtime has no display name or source, or a source has an invalid URL or
  date;
- a local model registration has no source;
- a hint or an alias is malformed, duplicated, collides with a registered ID
  or names an unregistered one;
- the pricelist has another `schema_version`, `currency` or `unit`, no models, an
  unregistered or repeated model, an `effective_date` that is invalid or does not
  increase, an invalid `checked_at`, a price that is negative or not finite, or a
  malformed `tier` or `source`, such as an HTTPS address without a host.

The registry tests load all bundled registries, so a pull request that breaks
one fails before release. A consumer that cannot load a registry fails closed.

## 6. Releases and Consumers

A registry or price change ships in an ART release, versioned with `art`. A
change of this data alone can be a patch release. A consumer pins the release it
uses, so its local checks and its CI see the same data. A new ID is usable once
the consumer adopts a release that holds it.
