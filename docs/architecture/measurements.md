# Time, identity and cost

[Architecture](../architecture.md)

Follow a tool attempt, resolve a model and apply the reference rate for the request date.

[3.3 Tool Time Accounting](#33-tool-time-accounting) ·
[3.4 Model IDs (`model.rs`)](#34-model-ids-modelrs) ·
[3.5 Read-Only Pricelist Cost Recomputation (`pricing.rs`)](#35-read-only-pricelist-cost-recomputation-pricingrs) ·
[Which Records Are Priced](#which-records-are-priced) ·
[Price Lookup](#price-lookup) ·
[Pricing of Bounds](#pricing-of-bounds) ·
[Cost Basis](#cost-basis)

## 3.3 Tool Time Accounting

For direct Codex Desktop imports, `tool_call_completed` is the historical
event envelope for one tool observation. Its status can be pending.
Fold the [observations](../sources/identity.md#notes-by-source) by
`tool_call_id` before counting calls, attempts or intervals. An update
keeps its original member, role and work item. The strongest admissible
state wins in either insertion order. Only a verified terminal can supply
an end for a new direct tool. Rebuilding retains any timing already
recorded by older adapters.

`TelemetryDb::ingest_events` checks the whole batch against prior committed
calls before deduplicating event IDs. The initiating record must be in
the same batch or already projected. Each update must improve on that
original. When stages arrive out of order, an intermediate observation
can fill in the history without replacing a stronger result. The same
stage cannot change the terminal status or end time. The projection
retains the call digest, a digest of the immutable initiation fields,
the original and lowest update stages and the terminal outcome, if any.
For a tool without a native ID it retains a digest of the original
record, including the owning Run and excluding the importing producer.
An identical API retry is harmless. A second physical line is invalid.

T3 calls and attempts retain one Run across batches. A native attempt
can have several positions in the same thread and log. After a rollback,
requests and tools use the verified log and ordinal. Two verified logs
can reuse an ordinal. The claim catalog indexes direct tools and verified
suffix positions separately. Each writer checks the opposite index by
thread and ordinal because a direct tool has no verified log identity.
For identified tools the catalog also compares the thread-scoped
call digest across the two import paths. A copied call can move to a
different ordinal. For a T3 import, the catalog joins the attempt's
scope with the locator's digest regardless of record order. This pair
identifies one native attempt across all Runs. Separate provider
instances can use the same digest. The projection checks the same
claims in the transaction that writes the observations.

An identified direct replay with unchanged admissions, credits and
usage can reconcile a result against a separate T3 rollback request.
The binding supplies the ordinal only after the source session, history
boundary, response ID and original record agree. A fork, missing baseline
or subsequent rollback anywhere in the snapshot invalidates this binding.
An unkeyed tool in the same selection must match its original record.
The reader verifies the published token counts at the bound ordinal.

Reports state two durations of tool calls. Both use the top-level calls, those
without a `parent_tool_call_id`, that state both times, as half-open intervals
`[started_at_ms, ended_at_ms)`. An empty or inverted interval counts zero.

- **`tool_cumulative_time_ms`** is the sum of the interval lengths.
- **`tool_active_time_ms`** is the length of the union of the intervals within
  a Run, so parallel tool calls do not inflate it. A work item adds up the
  values of its Runs.

## 3.4 Model IDs (`model.rs`)

A request record keeps the model name as upstream wrote it, in `raw_model_id`,
and nothing derived from it. Records are compared on what they hold (section
6.2), so a derived name would make a new import conflict with an earlier one
whenever the rules or the registry change. Reports derive the model each time
they are built. The projection cache stores the upstream name, so a change of
the rules needs no rebuild.

The provider is a property of the model, not of the harness: Claude Code, Codex
and Antigravity can all reach models of other providers. A report names each
request by `model::canonical(source, raw_model_id)`, which compares names in
ASCII lowercase and takes the first that applies:

1. the ID that the model registry holds under that name;
2. the target of a registered alias, such as `claude-opus-5.5`;
3. the one registered ID whose model part is the name, such as
   `anthropic/claude-opus-5-5` for `claude-opus-5-5`;
4. a name that already names its provider, as written, unregistered;
5. when no registered ID has the name as its model part and only one registered
   provider uses the leading family token of the name (`claude`, `gpt`,
   `kimi`), that provider and the name as written, unregistered;
6. the name as written, unregistered.

A registered model takes the spelling of the registry. An unregistered one
keeps the spelling of upstream, so `Qwen/Qwen2.5-Coder-7B-Instruct` stays as it
is, and two spellings of one unregistered name are two keys. A name may hold
any UTF-8 text. A record that states no model is `unknown`.

Only Antigravity appends an effort level to a model name
(`gemini-4-neon-medium`). Its name is looked up whole first, because a
registered model may itself end in such a word (`vispark/vision-medium`). Only
an unregistered name whose last `-` part is a known effort level is read as
that model and that effort. The adapter records the name only. The report takes
the effort from the name, ahead of the configured effort that the record
states.

Report keys are `model[effort]`. `unregistered_models` lists the models that
the registry does not hold, such as a harness's own name for an internal call
(`codex-auto-review`). Whether such a model is acceptable is the consumer's
decision.

The registry holds canonical IDs taken from models.dev (MIT), local
registrations and aliases, each with its source. The [model registry guide](../registry.md#3-model-registry)
explains registration and snapshot updates. Resolving an ID with a newer
registry can change the report while the recorded value stays intact.

## 3.5 Read-Only Pricelist Cost Recomputation (`pricing.rs`)

Reports estimate the cost of requests that state none from the public
[reference pricelist](../registry.md#4-public-reference-pricelist-pricelistjson).
The computation runs when a report is queried and changes no stored data:

- Published Run files are never rewritten.
- The projection (`CACHE_SCHEMA_VERSION = 52`) stores only the facts of the
  records, such as `cost_basis`, `started_at_ms`, `ended_at_ms` and
  `recorded_at_ms`.
- Version 1 link bindings (`TelemetryDb::binding_measurements`) never read the
  pricelist, and no recomputed cost enters their `breakdown::Amount` hashes.

### Which Records Are Priced

- A record with a native `cost_usd` keeps that value and its `cost_basis`, such
  as `sdk_estimated` or `billed_actual`.
- A `RecordKind::Request` record without a native cost is priced from the
  pricelist. `Snapshot`, `Summary` and `Turn` records without one stay unpriced.
- A T3-bound request needs one unambiguous provider-reported model to
  use that pricelist. A missing or conflicting report contributes no
  estimate, even to the observed amount. Other eligible requests keep
  their amounts. Cost-bearing model groups follow the same attribution.
  Native cost and its original basis still take precedence.

Two kinds of historical v3 records read as `cost_basis = "unknown"`:

- A record with `cost_usd` and `cost_basis: null` stays readable and is never
  upgraded to `sdk_estimated`. The writer and `art validate` still require the
  two fields together.
- A record stamped `cost_basis = "pricelist_recomputed"` states no
  `pricelist_version`. It has the pricing gap
  `historical_pricelist_version_unknown`, so an unverified historical amount
  never blends into the amounts of the bundled pricelist.

### Price Lookup

The model is resolved by `model::canonical`. The date is the UTC date of
`started_at_ms`, else of `ended_at_ms`, else of `recorded_at_ms`. The price is
the entry of `agent_run_registry::pricelist()` in effect on that date. A
request stays unpriced when its model is unregistered or not in the pricelist,
when it states no time, or when no entry is effective on or before that date.
`art report doctor` surfaces the reasons, with `registry_version` and
`pricelist_version`: `unpriced_models`, `unpriced_missing_timestamp_requests`,
`unpriced_before_pricelist_requests`, `unpriced_missing_rate_requests` with
`unpriced_missing_rates`, and `unpriced_incomplete_usage_requests`.

### Pricing of Bounds

Rates apply to `usage::Bounds` under the semantics of the source (section 3.2):

- **Zero and `null`.** Zero tokens cost `0.0` even at a `null` rate, and
  unknown tokens cost `0.0` at a rate of `0.0`. Nonzero or unknown usage at a
  `null` rate leaves `estimated_cost_usd` unknown, and only proven lower bounds
  enter `observed_estimated_cost_usd`. A `null` rate is never treated as `0.0`.
- **Partition.** Uncached input, cache reads, cache writes and output are
  priced directly.
- **Subsets.** When a record omits `uncached_input_tokens`,
  `estimated_cost_usd` stays unknown unless input is `0` or the three input
  rates are equal. `observed_estimated_cost_usd` is a conservative lower bound
  over input, its known categories and output that counts no token twice.

Each request ends in one of three states:

| State | Values |
| --- | --- |
| Exact | An exact cost, including exactly `$0.0` when every active category costs `$0.0` |
| Lower bound | A positive proven lower bound and no exact cost |
| Unpriced | No cost; a request that discloses only unpriced categories never gets a `pricelist_recomputed` lower bound of zero dollars |

Every unresolved reason (`PricingGap`) is kept beside a partial lower bound and
reported in `pricing_gaps`.

### Cost Basis

Amounts with different `cost_basis` values are never silently added together.
An aggregate of several bases reports `cost_basis = "mixed"`, states
`estimated_cost_usd` and `observed_estimated_cost_usd` as `null` in JSON, and
gives the separate totals only in `cost_by_basis`. Runs of a subscription
harness that are priced from the public pricelist always carry
`cost_basis = "pricelist_recomputed"`, never `"billed_actual"`.
