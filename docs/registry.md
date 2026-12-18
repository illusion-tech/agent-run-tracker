# Harness and Model Registries

ART carries two registries of canonical IDs: one of harnesses and one of
models. They are the one source of these IDs for `art` and for every project
that checks them, such as LaneFlow's `Harness` / `Model` commit trailers. No
consumer keeps a registry or registrations of its own.

An ID that a person or an agent declares is never free text: it must be
registered, exactly as the registry spells it. A case variant, a display name,
an alias or a hint is never accepted in its place, and a check never rewrites
a value; it can only point to candidates that the declarer must verify.

The registries are `registry/data/harness-registry.json` and
`registry/data/model-registry.json`, in the `agent-run-registry` crate of
this repository. They are versioned with ART, embedded in the build and read
without network access, so every check of one release sees the same data. A
registration reaches a consumer through the next ART release that the
consumer adopts.

## 1. Where IDs Are Checked

| Value | Declared or observed | Check |
| --- | --- | --- |
| `art run start --harness`, `art run restore --harness` | Declared | Rejected before any write unless the harness registry holds the exact ID. |
| `harness_id` of a Run's `run_started` record | Declared at `run start` | `art validate` fails a Run that names an unregistered harness (`unregistered_harness`). |
| Model name in a request record (`raw_model_id`) | Observed: what the upstream log wrote | Never rejected. Reports name the model by the registry (architecture section 3.4) and list `unregistered_models`; `art report doctor` lists them as models to register. |
| A consumer's own value, such as a commit trailer | Declared | Strict lookup: the exact ID, or an error with candidates. Whether to reject is the consumer's decision. |

A strict lookup reports candidates from case-insensitive matches of
registered IDs, from hints (harnesses) and from aliases and model names
without their lab (models). It lists every candidate and never picks one.

### Query the embedded registries

```sh
art --json registry lookup --harness "MiniMax Code" --model MiniMax-M4
art --json registry check --harness minimax/minimax-code/desktop --model minimax/MiniMax-M4
```

The first example finds a harness hint and a model short name. Check the
actual session before using the exact spellings in the second example.
Both commands accept either option alone. Neither needs a worktree, ART
configuration, a data repository or a network connection. Compare
`registry_version` with the release pinned by the consuming project.

Harness lookup also returns `harness.adapters`. Each key is a candidate
ID and each value lists the readers shipped for that entry point, possibly
none. This hint comes from the CLI's [capability query](cli-design.md#log-ingestion-art-ingest).
It never affects registration or probes the local machine.

Only `exact` is valid for a declaration. Lookup reports all strict
suggestions in ID order. Where an alias also matches a short name, the
reason is `alias` and both sets of IDs are included. Without suggestions,
lookup can search a fragment of an ID or harness display name. A fragment
of a family name never selects a model. See the [CLI output](cli-design.md#registry).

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
| `ide-extension` | An agent workflow that joins an IDE through a plugin or extension | Using the Codex extension inside Cursor is `openai/codex/ide-extension` |
| `ide` | The agent workflow built into a complete IDE | Using the Cursor editor's built-in agent is `anysphere/cursor/ide` |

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
  a valid ID: an ambiguous input such as `Codex` lists every surface of the
  product, and the declarer chooses.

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
   in a pull request and keep the ID. An ID that published Runs name stays
   registered. Removing any other ID also removes or revises the hints that
   name it, and the pull request states the effect on consumers; an ID is
   never silently mapped to another product or surface.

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

The bundled pricelist in `registry/data/pricelist.json` provides public API
reference unit prices (`USD` per 1M tokens) as an ecosystem-wide single source of
truth alongside the harness and model registries.

### 4.1 Schema and Semantics

- Top-level fields (`deny_unknown_fields`): `schema_version` (`1`),
  `pricelist_version` (unique version identifier string, e.g. `2026-12-18`),
  `currency` (`"USD"`), `unit` (`"per_1m_tokens"`), `note`, and a non-empty
  `models` map.
- Keys in `models` must be registered canonical model IDs from `ModelRegistry`.
  Tool-specific prefixes, aliases, and effort suffixes (`gemini-4-neon-medium`)
  are resolved beforehand via `model::canonical`.
- Each model maps to a non-empty array of dated entries with strictly increasing
  UTC `effective_date` (`YYYY-MM-DD`) values:
  `input`, `cache_read`, `cache_write`, `output` (`Option<f64>`), `tier`,
  `source` (`https://...` with valid host), `checked_at` (`YYYY-MM-DD`), and
  optional `notes`.
- **Free vs unknown (`0.0` vs `null`)**: `0.0` explicitly records a category that
  is published as free (`$0.00 / 1M`), whereas `null` records an unknown or
  unpublished per-token rate and never acts as `0.0` when pricing non-zero usage.

### 4.2 Consumers and Lookup

Call `agent_run_registry::pricelist()` (`PricelistRegistry::lookup(model, date)`
or `PricelistRegistry::timeline(model)`), or inspect interactively via
`art registry pricelist [--model <MODEL>] [--date <YYYY-MM-DD>]`.

## 5. Integrity

Loading a registry fails, and so does every check that needs it, when:

- the file is malformed, has unknown fields or registers nothing;
- an ID is malformed or duplicated, including a case variant, or a harness
  names an unknown surface;
- a harness has no display name or source, or a source has an invalid URL or
  date;
- a local model registration has no source;
- a hint or an alias is malformed, duplicated, collides with a registered ID
  or names an unregistered one;
- the pricelist has an invalid `schema_version`/`currency`/`unit`, empty
  `models`, an unregistered model key, invalid/non-increasing `effective_date`,
  invalid `checked_at`, negative/non-finite unit price, or malformed
  `tier`/`source` (including hostless HTTPS URLs).

The registry tests load all bundled registries, so a pull request that breaks
one fails before release. A consumer that cannot load a registry fails closed.

## 6. Releases and Consumers

A registry change ships in an ART release, versioned with `art`; a change
of the registries alone can be a patch release. A consumer pins the release
it uses, so its local checks and its CI see the same registries. A new ID
is usable once the consumer adopts a release that holds it.
