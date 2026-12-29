# Harness, Runtime and Model Registries

ART carries separate registries for harnesses, execution runtimes and
models, and a list of public reference prices for the models. They are the one
source of this data for `art` and for every project that checks IDs, such as
LaneFlow's `Harness` / `Model` commit trailers. No consumer keeps a registry or
registrations of its own.

An ID that a person or an agent declares is never free text: it must be
registered, exactly as the registry spells it. A case variant, a display name,
an alias or a hint is never accepted in its place. A check never rewrites a
value; it can only point to candidates that the declarer must verify.

The data belongs to the `agent-run-registry` crate of this repository:

| File in `registry/data/` | Content |
| --- | --- |
| `harness-registry.json` | [Harness IDs](#2-harness-registry) and hints |
| `runtime-registry.json` | [Execution engine IDs](#25-runtime-ids) and hints |
| `model-registry.json` | [Model IDs](#3-model-registry) and aliases |
| `pricelist.json` | [Public reference prices](#4-public-reference-pricelist-pricelistjson) |

The files are versioned with ART, embedded in the build and read without network
access, so every check of one release sees the same data. A registration or a
price reaches a consumer through the next ART release that the consumer adopts.

## 1. Where IDs Are Checked

| Value | Declared or observed | Check |
| --- | --- | --- |
| `art run start --harness`, `art run restore --harness` | Declared | Rejected before any write unless the harness registry holds the exact ID. |
| `harness_id` of a Run's `run_started` record | Declared at `run start` | `art validate` fails a Run that names an unregistered harness (`unregistered_harness`). |
| `art run start --runtime` and `root_runtime_declared` | Declared for the root agent | Both start and validation require an exact runtime ID. |
| `run_registration` | Worktree transfer or retrospective session receipt | The new Run uses an exact registered harness and an optional registered root runtime. A session anchor cannot select a model or prove measured usage. |
| `t3_run` | A launch in an explicit T3 task interval | Each measured launch must agree with its Run's root engine and provider instance. A measured owner change ends a segment. Antigravity planner witnesses can constrain other imports without measuring additional work. |
| `planner_origin` | Opaque Antigravity tool and user-input references | One tool identifies one native step. Mapped T3 messages and selected steps must share an input interval. One interval cannot identify different launches across imports. |
| `planner_binding` | A verified Antigravity response and optional ACP send | Bind the response to a single step in its session. A send cannot identify two launches. |
| `hosted_member` | An independent launch or T3 activity item matched to a native request | The declared engine must match the selected reader and the native key. Only root work is constrained by the root declaration. |
| `codex_meter` | A verified direct `openai/codex/cli` process running `openai/codex` 0.179.0 | Both native formats can describe one process. Its primary source establishes neither a different entry surface nor a provider model. |
| `codex_sampling` | Configuration and client selection on a bound Codex 0.179.0 or 0.180.0 request | Resolve each layer independently. A missing selection stays unknown even if the adapter found a turn model. |
| `member_change` | Independent evidence for a fixed request or tool attempt | Check the original owner, target Run and declared dataset. Reassignment never substitutes an engine, provider model or commit identity. |
| `backfill_import` | Verified JSONL import | Receipt and record digests bind measurements to one retrospective registration. They declare no model or amount. |
| `work_result` | Independent observation of an output or handoff | Resolve the original members and any other endpoint in the declared dataset. A verdict cannot change the executing agent or establish a provider model. |
| `gemini_response` | A GenerateContent response matched to one Antigravity planner step | Resolve `modelVersion` through the embedded registry. Retain disagreements and withhold the disputed estimate. |
| `planner_usage` | Later usage for a bound Antigravity step | Check the subject and any predecessor. A usage revision cannot establish a model or change the runtime. |
| `run_inventory` | Independent enumeration of a closed Run | Check the root, interval and active sets after explicit supersessions. Inventory membership cannot supply usage or execution identity. |
| `outcome` | A bound request or a scoped tool attempt | Only the matching runtime and subject support a result. A result cannot establish a model, entry surface or usage. |
| `openai_response` | A provider receipt for one bound response | Canonicalize the reported model through the embedded registry. Different canonical IDs at this layer withhold model attribution and reference pricing for that request. |
| Model name in a request record (`raw_model_id`) | Observed: what the upstream log wrote | Never rejected. Reports name the model by the registry (architecture section 3.4) and list `unregistered_models`; `art report doctor` lists them as models to register. |
| A consumer's own value, such as a commit trailer | Declared | Strict lookup: the exact ID, or an error with candidates. Whether to reject is the consumer's decision. |

A strict lookup reports candidates from case-insensitive matches of
registered IDs, from hints (harnesses and runtimes) and from aliases and model names
without their lab (models). It lists every candidate and never picks one.

### Query the embedded registries

```sh
art --json registry lookup --harness "MiniMax Code" --model MiniMax-M4
art --json registry lookup --runtime Codex
art --json registry check --harness t3tools/t3code/desktop --runtime openai/codex
art --json registry check --harness minimax/minimax-code/desktop --model minimax/MiniMax-M4
```

`lookup` finds candidates, here from a harness hint and a model short name.
`check` accepts only exact IDs. Verify the actual session before you use a
candidate. Each command accepts the three options separately or together and needs no
worktree, ART configuration, a data repository or a network connection. Compare
`registry_version` with the release that the consuming project pins.

- Only the match `exact` is valid for a declaration.
- `lookup` reports all strict suggestions in ID order. Where an alias also
  matches a short name, the reason is `alias` and both sets of IDs are included.
- Without suggestions, `lookup` can search a fragment of an ID or of a harness
  display name. A fragment of a family name never selects a model.
- For harnesses, `harness.adapters` lists the readers that this build ships for
  each candidate ID, possibly none. It comes from the
  [capability query](cli-design.md#log-ingestion-art-ingest). It neither affects
  registration nor probes the local machine.

See the [CLI output](cli-design.md#registry).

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

An execution engine uses `publisher/product`, with the same slug, hint,
display name and dated HTTPS source rules as a harness. Check its own
registry. A model vendor, a file format or a harness ID alone gives no
evidence of which runtime executed a request. The registered engines are
`anthropic/claude-code`, `google/antigravity` and `openai/codex`. Adding a source combination requires
a separate reader and capability check.

In reports, `metric_coverage.harness` counts Runs with an identified
entry point. `runtime` counts measurements with a known execution engine.
`model` counts attributable measurements. For hosted requests use
`provider_model` to check provider-reported evidence. A configured or
requested model alone cannot supply a missing provider identity. The
registry does not assign unaccounted usage to any model.

For T3 Code Desktop use `t3tools/t3code/desktop` only after verifying the
actual surface. The hints `T3 Code` and `T3 Code Desktop` require confirmation.
No web surface is registered for this product. Commit trailers keep their
existing meaning and spelling.

Check the reader separately with `ingest capabilities`. For this surface
`guarded_import.launch_versions` advertises versions 1, 3 and 4 for Codex
and versions 1 and 2 for Antigravity. Check `timeline.schema_version`
for version 5 across all three engines. Claude Code uses `ingest t3`
exclusively on this host. The numbers describe private
launch formats. They are independent of the registry and public event
schema versions. For mixed Codex ranges check for
`guarded_import.native_tools = "scoped_attempts"` in addition to the
launch version. For cross-source call identity check
`guarded_import.desktop_call = "codex-desktop-tools-1"`.
Consumers must join each such digest to its native attempt before
checking uniqueness within the provider instance, session and thread.
For version 4 check `guarded_import.turn_evidence`
before [selecting a Codex turn](cli-design.md#select-a-codex-turn-from-t3).
The reader needs a projection of the host activity and an explicit
native file. Check `sampling_versions`, `history_versions` and
`code_mode.runtime_version` independently under `guarded_import`. For
Antigravity with ACP receipts check `timeline.acp_log_index`. Session
discovery stays disabled.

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
