# Architecture & Data Flow

This document describes the internal architecture of `agent-run-tracker` (`art`), its storage invariants, deduplication pipeline, redaction gate, and Git rebase backfill mechanism.

## 1. Module Layout

The workspace also holds `registry/`, the `agent-run-registry` crate: the
harness and model registries, their integrity rules and strict lookup
([Harness and Model Registries](registry.md)).

```text
src/
├── main.rs            # `art` CLI entry point, clap definitions, terminal renderers, exit codes
├── config.rs          # User config (~/.config/art/config.json) & worktree active-run pointer
├── run_id.rs          # Strict `run_<26-char lowercase Crockford Base32 ULID>` generator & validator
├── schema.rs          # Event contract types (EventEnvelope, EventPayload, NormalizedUsage, Provenance, etc.)
├── usage.rs           # Usage bounds and the field constraints of each source
├── identity.rs        # Typed record identities, their canonical encoding and the claims they make
├── rules.rs           # The record and data-repo rules shared by the writer and `validate`
├── redaction.rs       # Public-repo redaction scanner (forbidden keys, paths, secrets, billed_actual)
├── dedup.rs           # Tool active-union intervals
├── adapters/
│   ├── codex.rs       # Codex format detection and CLI event mapping
│   ├── codex/         # Desktop event mapping and token accounting
│   ├── claude_code.rs # Claude Code entry: recognizes a session transcript
│   ├── claude_transcript.rs # Claude Code session transcript mapping
│   ├── claude_otlp.rs # Claude Code OTel log events (OTLP/JSON lines)
│   ├── antigravity.rs # Antigravity transcript JSONL
│   ├── mcode.rs       # MiniMax Code session log mapping
│   └── zcode.rs       # ZCode session store: usage tables, read-only
├── git_sync.rs        # Deterministic two-step PR -> main SHA backfill (supports SHA-1 & SHA-256)
├── git_dir.rs         # Git directory and HEAD discovery, asking Git outside the default rules
├── write.rs           # The data-repo write transaction: locks, staging, claims, append
├── catalog.rs         # Rebuildable local catalog of Run files, claims and anchors
├── store.rs           # SQLite projection: atomic batch application, rebuild and queries
├── store/breakdown/   # Work item distribution groups and Run interval calculations
├── store/compare/     # Local cohort validation, assignment and coverage
├── coverage.rs        # How the usage records of a Task add up in reports
├── cache_file.rs      # Ownership of the local SQLite caches
├── cache_layouts.rs   # Earlier cache layouts, generated from the Git history of ART
├── counter.rs         # Pure attribution of cumulative counter growth to readings
├── layout.rs          # Data-repo layout, business repos and section directories
├── model.rs           # Canonical model IDs of reports, from the model registry
├── fs_atomic.rs       # Atomic file replacement and the operating-system ingest lock
├── baseline.rs        # Append-only check of a data repository against a Git baseline commit
├── work_item.rs       # Work item IDs and the dataset declaration of a data repository
├── publish.rs         # Publication of a work item or Run to the remote of a data repository
└── validate.rs        # Full data-repository validator over the shared rule set
```

## 2. Core Storage Invariant: JSONL Is the Sole Source of Truth

```text
Harness logs / CLI lifecycle
        │
        ▼ (parse + normalize + redaction gate)
data/v1/repos/<repo>/
├── runs/YYYY-MM/<run_id>.jsonl        ◀── Append-only source of truth (Git-tracked)
├── prs/<thousand-bucket>/pr-<n>.json  ◀── PR commit mapping records (Git-tracked)
├── tasks/<thousand-bucket>/task-<n>.json
└── tasks/<thousand-bucket>/links-<n>.json  ◀── Optional verified scopes
        │
        ▼ (idempotent ingestion / `art sync rebuild`)
Local SQLite cache (telemetry.db)      ◀── Derived index only (.gitignore'd, disposable)
```

- **No cloud database**: All persistent data lives as plain append-only JSONL and small JSON files in a Git repository.
- **Disposable SQLite cache**: `TelemetryDb` can be deleted and rebuilt at any time via `art sync rebuild`, producing identical aggregates.
- **Idempotency, write-ahead registration & conflict detection (`ingest_event_id`)**: Every event carries a globally unique `ingest_event_id`. Each default ingest source file is assigned an opaque `prod_<ulid>` persisted in local `producers.json` (never in the public data repo). Ingestion executes strictly in three stages: (1) in-memory parse, redaction, and full `EventEnvelope` conflict check (`prepare_events_for_run_file`), (2) write-ahead persistence of `producers.json`, and (3) JSONL append (`commit_prepared_run_append`). This guarantees that an unwritable config directory aborts before writing any JSONL bytes, an unwritable data repo preserves the reserved `prod_<ulid>` for retry, identical replays are skipped idempotently, and same-key collisions with differing content fail closed with exit code `2`.

## 3. Deduplication & Aggregation Rules

### 3.1 Cumulative Counter Streams (`counter.rs` + `store.rs`)

When an adapter emits `metric_mode = cumulative_snapshot`, each event carries a 7-tuple `CounterStreamKey`:
`(source, source_anchor, scope, owner_id, metric_name, dimensions_canonical, counter_start_time)`. See section 6.3.

- Only dimensions that start a new upstream counter separate streams. A Codex thread keeps the same counter across model and reasoning-effort changes.
- `TelemetryDb` keeps every raw reading in the SQLite `counter_observations` table and recomputes the shares of each affected stream with the attribution model in section 6.3, writing back only the shares that changed.
- **Equivalence invariant**: Incremental ingestion across process restarts must produce the exact same token deltas and `TaskSummary` as a clean `art sync rebuild` from JSONL.

### 3.2 Parallel Tool Calls & Parent/Child Scopes

The Desktop adapter pairs tools and reconciles token counts while reading the
private source. Only the selected deltas enter JSONL. SQLite can rebuild them
without the private session prefix. The temporary `run_coverage` view combines
run declarations with distinct request and tool gaps for all reports.

- **Scope and coverage.** A Run contributes its `run_self` records and independent subagent requests. A `run_tree` record qualifies as an independent request when its decoded native key names one request or attempt, its kind is `request`, its metric mode is `delta` and it has no missing baseline. Ingestion already handles record ownership and replay. Other `run_tree` records may cover descendants. See [Coverage precision checks](#coverage-precision-checks).
  - **Alternative descriptions.** Coverage treats descriptions that may refer to the same usage as alternatives. It takes the largest of their individual lower bounds for each field. Every legal interpretation must meet or exceed this value. An exact value requires a description that is complete on its own. A summary of zero cannot lower the bound. Coverage does not use record timestamps to decide which usage a summary includes.
  - **Runs.** Add independent usage to the sum of the children. If a subtree summary could cover children, add the independent usage only once and take the larger of the summary and the children's lower bounds per field. Overlap can produce `partial_subtree_coverage` and leaves the complete value unknown. Without evidence below the Run, the summary stands on its own alongside independent usage.
  - A Run that declares missing usage records, or holds records of a retired source (section 6.7), leaves every field of its tree unknown.
  - Every Run is checked against the constraints that hold for every source. An exact value below a proven lower bound, which tree records and child records of different sources can produce together, is withdrawn, with `coverage_bounds_conflict`.
  - **Each metric by its own evidence.** Tokens and cost follow the same rules, each by its own records: a record that states no cost neither covers nor hides a cost, so a token summary never erases the cost of a child.
  - **Cost and API duration are ranges.** A cost is a proven lower bound, with an exact value only when every cost is exact. Usage whose cost no record states leaves the estimate incomplete. API durations of one stream (one source and anchor) are not assumed to add up: upstream states them per record without saying whether each is an increment or a running total. Over the whole Task, a stream proves the largest duration it states, wherever its records are, and is exact only when it states one in one record; distinct streams add up. A duration without an anchor may belong to any stream, and a `run_tree` duration may include the durations below its Run, so both are counted only in ways that hold for every placement, and leave the value incomplete: for each Run whose `run_tree` duration has durations below it, either it or what lies below counts. Every combination of these choices holds for every placement, with each stream counted once over the whole Task by its largest duration, and the observed value is the largest that any combination proves, so a duration added anywhere never lowers it. The search keeps, for each Run tree, only the outcomes that no other outcome of that tree covers, folding streams that no reading outside the tree shares into their sum. Beyond a fixed number of outcomes per tree it keeps the largest and warns with `coverage_choice_truncated`; the value is then still a lower bound, but may lie below what some combination proves. A Run that declares missing usage records leaves the API duration incomplete too. The report states both values (`observed_estimated_cost_usd` and `estimated_cost_usd`, `observed_run_api_duration_ms` and `run_api_duration_ms`); a value is `null` without evidence and `0` only when upstream states zero.
- A **missing field** stays unknown (`null` / `n/a`) unless other evidence proves its value.
- **Usage bounds**: Each token field is a range: an exact value when the evidence proves it, and always a proven lower bound (`usage::Bounds`). Records hold only what upstream discloses; adapters never derive a field. A request whose records disclose more than its final usage keeps those values as `observed_usage`, lower bounds only, field by field. How fields constrain each other depends on the source, which declares it once (`usage::Semantics::of`):
  - **Partition** (Claude Code): input is exactly uncached input plus cache reads plus cache writes, whether or not a record discloses all three. Three exact categories force the total, the total and two exact categories force the third, and the known categories add up to a lower bound of the total.
  - **Subsets** (Codex, Antigravity): cache reads and cache writes are parts of input that may overlap, so only the larger one bounds the total. A source that declares nothing, such as `zcode_session_store`, follows these constraints as well ([`zcode_session_store`](sources/zcode_session_store.md)).
  - Reasoning tokens are a nonnegative subset of output for every source. An exact output of zero proves zero reasoning tokens, even when the source omits that field. A lower bound of zero alone gives no such guarantee. Apply this rule after counter attribution and conflict checks, before adding shares. Reading a cached share or a Desktop summary uses the same rule. The original observations keep the fields the source disclosed.
  - A part whose lower bound fills what its exact whole leaves it is exact: reasoning at least the exact output, a category at least the exact input total, or, in a partition, at least the total less the other categories' lower bounds.

  `Bounds::close` combines two steps. `Bounds::project` applies the source constraints after attribution, raises lower bounds, and withdraws exact values contradicted by evidence. In reports, `Bounds::for_report` also uses an eligible resumed reading's output ceiling (section 6.3) and infers zero reasoning for an exact output of zero. These deductions apply to each share before summing, so an omitted field on a zero-output share preserves known reasoning on other shares. Counter attribution uses only disclosed fields.
- **One order at every level.** Usage is merged and closed in four levels, each on the result of the one before: a record keeps what it discloses; a counter share merges disclosed values and detects conflicts on them before it is closed once; a session decides its tree records against its own records; a Run adds its sessions and weighs them against its children. Every level keeps the closed range, lower bounds included, not only the conflicts it finds.
- **Evidence never lowers a bound.** More records, an anchor for a record that had none, or a record that states only a cost never lower an observed value; they can only withdraw exact values. A record that states only a cost is no evidence about tokens.
- **Report fields**: Every field is decided on its own: a report field is complete when every amount of that field is exact, whatever the other fields; its observed value adds the lower bounds. Cost and API duration follow the same rule.

#### Coverage precision checks

[Source tests](../tests/coverage_precision.rs) and [API duration tests](../src/coverage/precision.rs)
measure the coverage rules in [#21](https://github.com/illusion-tech/agent-run-tracker/issues/21).
Run both with the workspace toolchain.

```sh
cargo test --locked --test coverage_precision -- --nocapture
cargo test --locked --lib coverage::precision -- --nocapture
```

The source tests feed generated logs and a captured OTLP session through
the adapters. They enumerate legal counter histories and sum distinct
request deltas directly from the inputs. The minimum across all legal
interpretations is the strongest guaranteed lower bound. A
single possible value proves the exact amount. A field without evidence
remains absent. The tests limit known losses while allowing tighter results.
None of these cases overstated a bound, claimed a false exact value or
replaced missing evidence with zero.

**Codex CLI.** Two Runs read one thread. The first reports (2 input, 1 output)
and the second reports (2 or 3, 1 or 3). Crossing these with a zero or missing
baseline and ordered, tied or absent times gives 24 evidence sets. Each is
queried for either Run alone and both together. For each field independently
(section 6.3), try both orders consistent with that field and its timestamps,
and every integer baseline allowed by the first reading. The 72 reports now
match every minimum, exact value and unknown in this matrix.

| Field | Undetermined | Exact and reported | Exact but omitted | Lower bound shortfall |
| --- | ---: | ---: | ---: | --- |
| Input | 36 | 36 | 0 | 0 |
| Output | 36 | 36 | 0 | 0 |
| Derived total | 42 | 30 | 0 | No separate observed field |

- With a zero baseline, two readings of (2, 1) at the same time leave
  either Run's share uncertain. Their individual lower bounds are (0, 0).
  A Task containing both proves (2, 1) and 3 total. This recovers four
  input counts, four output counts and six totals across the joint reports.
  A missing baseline can still leave the joint sum unknown. Equal readings
  on distinct threads add independently.
- All four zero-output shares in the matrix and the separate (0, 0)
  reading now give exactly zero reasoning tokens. A Run with no reading,
  a resumed reading with only a zero lower bound, and positive output
  without a reasoning count all leave reasoning unknown. Cache subsets
  still follow the same zero rule for exact input.
- Two additional cases check the reasoning constraint within a single Run.
  A resumed reading gives output 1. A reading with baseline evidence gives 3.
  Both give reasoning 1. The first growth includes that token and cannot
  exceed 1, so the report now gives exactly 3 output tokens and 9 total
  (6 input). Changing the first output to 2 permits either 2 or 3 overall.
  The lower bound is then 2 and the exact output and total stay unknown.
  The same checks with missing or tied timestamps exchange execution
  IDs and compare complete Task and Run reports. A CLI check inserts six
  unmetered items between readings and validates both existing bindings.

**Claude Code.** Each generated request is a `RequestCompleted` delta.
The [transcript](sources/claude_code_transcript.md) identifies a message by
`message.id` and the [OTLP](sources/claude_code_otlp.md) samples identify
each API request by `request_id`. A subagent's `run_tree` scope tells us
where the call ran. Its usage belongs to that single call. Distinct requests
add even when they use the same token category or report identical amounts.

The tests match native IDs, scope and amounts to the generated input before
summing that input once per identity. For both sources the writer skips a
replay in the same Run and rejects the same identity in another Run with
`record_owned_by_other_run`. Missing calls can add usage, so
`transcript_unrecorded_calls` and `otel_delivery_unconfirmed` still leave
exact totals and the full request count unknown; a transcript Run drops the
first once its coverage proofs pass every check (section 3.6).

All ten generated parent/child cases now match the independently computed
lower bounds, with no overlap warning. The regression requires equality
for every case, including a missing price and a stated zero.

| Sample | Cases | Observed input | Observed output | Observed cost in USD |
| --- | ---: | --- | --- | --- |
| Transcript with a separate root | 3 | 7, 8, 9 | 10 each | Absent |
| Transcript with matching or different input categories | 2 | 2 each | 2 each | Absent |
| OTLP with zero or one stated price | 3 | 3 each | 3 each | Absent, 0 or 0.25 |
| OTLP with both prices stated | 2 | 3 each | 3 each | 1.00 each |

At `e631634` the priced OTLP pair gave (2, 2) and USD 0.75 because the
report took the larger amount for each field. The subagent's (2, 1) and
the child's (1, 2) now both count, in either price order. The captured OTLP
session agrees with the engine's test-only `cost-state` at 194,152 input
and 2,523 output tokens and USD 0.01111644. Adding an independent child
with (1, 2) and USD 0.25 yields 194,153 input and 2,525 output tokens
and USD 0.26111644 across eight requests. Both recorded-session checks
allow less than one nanodollar of price difference.

**Import order.** A clean JSONL rebuild, one batch, individual records with a
restart, reopening and replay agree on the entire `TaskSummary`, including
warnings. Reversing the input preserves the same invariants within that order.
The only difference between orders is one floating-point step in the captured
OTLP observed cost (about USD 1.73 × 10⁻¹⁸). Summing the five direct prices
and the two subagent prices separately reproduces it. Only the cross-order
comparison allows that single step.

**API duration, report layer only.** Current adapters supply no Run API
duration. OTLP `duration_ms` measures request latency. The independent test
enumerates every parent-or-child selection and counts distinct (stream,
millisecond) pairs. All 256 small two-pair inputs match. To exercise the
256-outcome limit, give each parent its own stream at 2 ms and each leaf
a separate stream at 1 ms. Repeat each parent's stream on the root.

| Pairs | Root reading per stream | Choices | Full bound | Report | Truncation warning |
| ---: | ---: | ---: | ---: | ---: | --- |
| 8 | 2 ms | 256 | 24 ms | 24 ms | No |
| 9 | 1 ms | 512 | 18 ms | 18 ms | Yes |
| 9 | 2 ms | 512 | 27 ms | 22 ms | Yes |

All three exact durations remain unknown. Truncation costs 5 ms only in the
last row. A separate loss needs no truncation. Given two distinct streams
at 1 ms each, place a single unanchored reading on either stream or on a
third. A 1 ms reading leaves the bound at 2 ms. A 2 ms reading raises it
to 3 ms because it can join only one stream. ART reports 2 ms in both
cases. Neither synthetic loss measures the current adapters. The historical
token truncation example and counts from retired Claude sources were not
reproduced under the current contract.

**Remaining priorities.** For counters, preserve the possible owners of each
increment so a query containing all eligible owners can count it once
when the baseline and coverage permit it. Retain the upper limit on the
first growth to identify exact values where possible. These cases support
targeted changes. They give little reason to unify the evidence model or
raise the API search limit while adapters emit no Run API durations.

#### Run detail queries

`TelemetryDb::run_details(task_id, run_id)` reads one work item in a single
SQLite snapshot. A full Run ID selects at most one linked Run. An unrelated
ID and an absent ID both yield no rows. Without an ID the result contains
every linked Run in ID order. Shared Runs retain their sorted task links and
whole measurements. The nine historical list fields are unchanged.

The Run's Harness, start, end and wall time come from its lifecycle records.
A missing end or wall time stays unknown. Timestamps support comparisons
only when the clocks are comparable. The sum of two Run durations can
exceed the elapsed time when the Runs overlap.

- `direct` contains projected non-tree records, including the shares of
  session counters assigned before filtering. `tree_records` contains only
  the additional records marked `run_tree` on that Run. It excludes the
  direct records and separately linked descendant Runs. Tree-only evidence
  leaves direct consumption unknown. An independent subagent request stays
  in `tree_records` even when its delta adds to a child's usage. Use the
  Task coverage calculation for totals across Runs.
- `tokens.exact` gives each proven amount. `tokens.observed` gives lower
  bounds when they differ from the exact fields. Null means unknown and
  zero means a measured zero. A single known side of input plus output can
  bound the total but cannot establish its exact value. Cache and reasoning
  counts are already included in input and output respectively.
- `models` groups evidence by canonical model, effective effort and record
  kind. The record count includes only that kind. Only individual requests
  naming a model support a per-group token breakdown, and gaps still limit
  its precision. A snapshot or summary can identify a model without proving
  who consumed the accumulated tokens. Its model group retains the count
  with null tokens. These groups need not exhaust the Run's usage.

For example, two independent Runs with 9,000 and 1,000 tokens have a Task
total of 10,000 in either order. The details distinguish those allocations
without changing the Task report.

#### Work item distributions

`TelemetryDb::task_breakdown` reads the linked Run rows, synced PRs and
measurements in one SQLite read transaction. Task and Breakdown share
`task_coverage`, which passes each projected record to the caller before
moving it into the coverage forest. All dimensions use that same snapshot.
There is no second pass through the CLI, new event type or new cache table.

The forest determines total input and output. Distribution groups retain
only direct contributions that survive every interpretation. Subagent
requests stay outside the parent's role and model. For example, a direct
parent amount of 12, an independent subagent request of 7 and a direct
child amount of 7 prove 26. The direct records prove 19 assigned tokens
when both groups are known. The request itself proves 7 unassigned tokens.
Replacing the request with a summary that can cover the child proves only
19 overall. Never subtract observed bounds to compute a residual.
For an exact partition, subtract the exact assigned sum from the exact Task
total. An exact zero assigned to named model requests can coexist with a
positive total consisting entirely of counter readings.

The timeline sweeps sorted endpoint pairs over half-open Run intervals.
Accumulate each slice once for positive depth and once for depth at least
two. Depth above two contributes further multiplicity only to extra
coverage. Validate recorded wall times independently of cross-Run clock
comparability. The sum includes all reported values, including conflicts.
One inconsistency invalidates the whole interval comparison. The
[CLI contract](cli-design.md#work-item-breakdown) describes the denominator,
time fields and separately linked subtotals.

[Repair and retry evidence](cli-design.md#repair-and-retry-evidence) lives
outside both the immutable Run stream and the replaceable PR snapshot.
Projection cache v23 adds a derived task-keyed copy. Resolve it against
the same projected requests as Run details after recomputing counters.
The portable reference is `q_` plus the full lowercase SHA-256 of UTF-8
`art:103:v1`, a zero byte, the Run ID, a zero byte and the projected
request ID. It identifies evidence without copying the native ID. The
writer also hashes the normalized claim and selected facts. Version 1
binds the projected bounds and candidate amount before report deductions.
Explicit zero and an undisclosed reasoning count retain distinct bindings
even when both show zero. A tighter output bound can improve a candidate
amount and a whole-Run subtotal without changing the binding, including
after a cache rebuild. A counter remains indivisible.
Neither hash authenticates external evidence. Explicit rebuild validates
bindings before commit. A reporting query can expose stale IDs without
attributing those amounts.

The [cohort query](cli-design.md#comparing-work-items) binds one validated
manifest to a dataset declaration. It checks timestamps during the normal
projection and holds the transaction through selection and measurement.
The manifest stays in memory. Compare reads the projected records of
linked Runs once, retaining the identities of all task links and the
ancestor graph. Each Run with tree records and its descendants form a
single allocation unit, even when their request deltas add. A crossing goes
into the shared or outside pool. Allocation and coverage walk the same
forest. For a malformed parent cycle they start at a member of the cycle,
preferring a covering summary and breaking ties by Run ID. Coverage is
recomputed for each population from the same records.
Compare withholds exact totals for Runs without any covering evidence.
Explicit usage gaps remain gaps even under a tree reading. Direct diagnostic
slices exclude tree records. Tree models and efforts stay separate from
role assignments during plan checks. The acceptance clock and decisions belong to
the external snapshot. The query cannot recover earlier versions of PRs
from a mutable data repository.

### 3.3 Tool Time Accounting

Tool executions report two distinct durations:
- **`tool_cumulative_time_ms`**: Sum of `(ended_at_ms - started_at_ms)` across all tool calls.
- **`tool_active_time_ms`**: Union of overlapping `[started_at_ms, ended_at_ms]` intervals so parallel tool calls do not inflate active wall time.

### 3.4 Model IDs (`model.rs`)

A request record keeps the model name as upstream wrote it, in
`raw_model_id`, and nothing derived from it. Records are compared on what
they hold (section 6.2), so a derived name in a record would make a
re-import conflict with an earlier one whenever the rules or the registry
change. Reports derive the model instead, each time they are built, and
the projection cache stores the upstream name, so a change of the rules
needs no rebuild.

The provider is a property of the model, not of the harness: Claude Code,
Codex and Antigravity can all reach models of other providers. A report
names each request by `model::canonical(source, raw_model_id)`, which
compares names in ASCII lowercase and takes, in order:

1. the ID that the model registry holds under that name, in the registry's
   spelling;
2. the target of a registered alias, such as `claude-opus-5.5`;
3. the one registered ID whose model part is the name, such as
   `anthropic/claude-opus-5-5` for `claude-opus-5-5`;
4. a name that already names its provider, as written, unregistered;
5. when only one registered provider uses the name's leading family token
   (`claude`, `gpt`, `kimi`), that provider and the name as written,
   unregistered;
6. else the name as written, unregistered.

A registered model is named in the registry's spelling; an unregistered one
keeps the spelling upstream wrote, so `Qwen/Qwen2.5-Coder-7B-Instruct` stays
as it is, and two spellings of one unregistered name are two keys. A name
may hold any UTF-8 text.

Only Antigravity appends an effort level to a model name
(`gemini-4-neon-medium`). Its name is looked up whole first, because a
registered model may itself end in such a word (`vispark/vision-medium`);
only an unregistered name whose last `-` part is a known effort level is
read as that model and that effort. The adapter records the name only, and
the report takes the effort from the name, ahead of the configured effort
that the record states. A record that states no model is `unknown`. Report
keys are `model[effort]`, and `unregistered_models` lists the models that
the registry does not hold, such as a harness's own name for an internal
call (`codex-auto-review`); whether such a model is acceptable is the
consumer's decision.

The registry is the model registry of the `agent-run-registry` crate
(`registry/`): canonical IDs taken from models.dev (MIT), local
registrations and aliases, each with its source. [Harness and Model
Registries](registry.md) states how a model is registered and how the
snapshot is refreshed. A registry change changes reports only, never
records.

### 3.5 Read-Only Pricelist Cost Recomputation (`pricing.rs`)

Public reference cost recomputation runs strictly read-only at report query
time (`coverage` / `store::measurements` / report builders):

- **Immutability & binding invariance**: Published Run JSONL files are never
  rewritten, SQLite (`CACHE_SCHEMA_VERSION = 24`) projects only the raw event
  facts (`cost_basis`, `started_at_ms`, `ended_at_ms`, `recorded_at_ms`), and v1
  Task link bindings (`TelemetryDb::binding_measurements`) never read the
  pricelist or include recomputed costs in `breakdown::Amount` hashes. Historical
  v3 JSONL records that carry `cost_usd` with `cost_basis: null` remain readable
  in SQLite projection (`cost_basis = "unknown"` in report queries without
  upgrading to `sdk_estimated`), while write/validate rules still require
  `cost_usd` and `cost_basis` to be paired.
- **Native cost preservation & record kinds**: Records that already carry a
  native `cost_usd` keep their native value and `cost_basis` (e.g.
  `sdk_estimated`, `billed_actual`, or legacy `unknown`), except that
  historical v3 events stamped `cost_basis = "pricelist_recomputed"` store no
  `pricelist_version` and therefore project under `cost_basis = "unknown"` with
  `pricing_gaps = ["historical_pricelist_version_unknown"]` so unverified
  historical amounts never blend into the current bundled pricelist bucket. Only
  `RecordKind::Request` records without native cost attempt pricelist
  recomputation; `Snapshot` and `Summary` records without native cost remain
  unpriced.
- **Date matching & canonicalization**: Requests resolve canonical models via
  `model::canonical`, match
  `effective_date <= utc_date(started_at_ms.or(ended_at_ms).or(recorded_at_ms))`
  in `agent_run_registry::pricelist()`, and stay unpriced if the model,
  timestamp, or an effective entry on/before that date is absent (`report doctor`
  surfaces `registry_version`, `unpriced_models`,
  `unpriced_missing_timestamp_requests`, `unpriced_before_pricelist_requests`,
  `unpriced_missing_rate_requests`/`unpriced_missing_rates`, and
  `unpriced_incomplete_usage_requests`).
- **`usage::Bounds` semantics (`Partition` vs `Subsets`)**:
  - `Input::Partition` (Claude, MiniMax Code): prices `uncached`,
    `cache_read`, `cache_write`, and `output` directly from `Bounds`; `0`
    tokens with a `null` rate yields `0.0` (`0 * null = 0`), `null` tokens with
    a `0.0` rate yields `0.0`, while non-zero or unknown usage paired with a
    `null` rate keeps `estimated_cost_usd` unknown and accumulates only proven
    lower bounds into `observed_estimated_cost_usd`.
  - `Input::Subsets` (Antigravity, Codex): when `uncached_input_tokens` is
    omitted, `estimated_cost_usd` stays unknown unless `input == 0` or all three
    input rates match; `observed_estimated_cost_usd` computes a conservative,
    non-double-counted lower bound across `input`, `cache_read`, and `output`
    without treating `null` rates as `0.0`.
  - **Three pricing states & preserved gaps**: A request produces either an exact
    cost (`Some(exact)`, including exact `$0.0` when all active categories cost
    `$0.0`), a positive proven lower bound (`lo > 0.0`, `exact = None`), or
    unpriced (`None`, never fabricating a zero-dollar `pricelist_recomputed`
    lower bound when only unpriced categories were disclosed). All unresolved
    reasons (`PricingGap` codes) are preserved alongside partial lower bounds and
    surfaced via `pricing_gaps`.
- **Strict `cost_basis` isolation**: Distinct `cost_basis` buckets are never
  silently added together. When an aggregate contains multiple bases, top-level
  `cost_basis` is reported as `"mixed"`, `estimated_cost_usd` and
  `observed_estimated_cost_usd` are explicitly emitted as `null` in JSON, and
  separated totals appear only in `cost_by_basis`. Subscription-harness runs
  recomputed from the public pricelist always carry
  `cost_basis = "pricelist_recomputed"`, never `"billed_actual"`.

### 3.6 What a Run's Usage Counts

A Run's usage is the usage of its Agent work calls. A model call is Agent
work when its output enters the agent's working context: the main loop, a
subagent, whose result returns to its parent, and a compaction, whose
summary replaces the context. A compaction counts whether or not the
harness applies its summary, so a precomputed summary that the harness
computed again counts too. Calls that serve only the harness's interface
or its flow control are no part of a Run, whichever source records them:
titles, prompt suggestions and the classifiers of an automatic permission
mode, among others; the list is open. A side chat (`/btw`) is no part of
the Run either. A fork that continues the work item counts under the range
rules of its source ([Range import](sources/ranges.md)), as any other
session. Reports state the cost of these calls as the estimated cost of
the Agent's work, never as the bill of the account that ran them.

A Run is `complete` when its records prove that they hold every Agent work
call of the Run; its totals and request count are then exact. The
definition is the same for every source. What each source's records prove:

- **Codex.** A Desktop thread writes a `token_usage_record` for each of its
  responses, the response of a compaction included, and that record's
  `thread_token_usage` counts it. ART reads these per-response records
  beside the thread's cumulative readings
  ([`codex_desktop_jsonl`](sources/codex_desktop_jsonl.md)). Local
  rollouts of Desktop 0.171 and 0.177 show one difference: the
  `token_count` reading (`total_token_usage`) does not grow at a
  compaction, though the compaction response has its own record. Whether
  the cumulative usage of Codex CLI (`turn.completed`) includes
  compactions is not verified.
- **Claude Code session transcript.** Measurements on `sdk-cli` 2.1.352
  and on `claude-desktop` and the interactive CLI (`cli`) 2.1.353 found
  every main-loop, subagent and compaction request that OTel reports in
  the transcript files and only auxiliary calls outside them. The matched
  requests had the same usage, except two precomputed compactions whose
  usage was not compared. Each import writes a coverage proof of its
  selection and of what it published. A Run whose proofs show every
  selection proven whole, every transcript request of the Run listed by a
  proof, no unanswered attempt, no launch still running, every launch of
  a subagent ended at a reply imported from its whole file, every
  compaction call they saw imported and every boundary matched, on a
  verified entry point, has no source gap
  ([report rule](sources/claude_code_transcript.md#report-rule)).
  Otherwise it keeps `transcript_unrecorded_calls`, as every Run imported
  before proofs existed does.
- **Claude Code OTel logs.** Every `api_request` is imported, auxiliary
  calls included, since `query_source` is not mapped, and nothing proves
  that every event arrived (`otel_delivery_unconfirmed`): no Run of the
  source is complete, and its observed totals may include calls outside
  its usage ([`claude_code_otlp`](sources/claude_code_otlp.md)).
- **MiniMax Code, ZCode and OpenCode.** Their logs and stores do not prove
  that they hold every request, for reasons of their own, so their Runs
  keep `transcript_unrecorded_calls`
  ([`minimax_code_session_jsonl`](sources/minimax_code_session_jsonl.md),
  [`zcode_session_store`](sources/zcode_session_store.md),
  [`opencode_session_store`](sources/opencode_session_store.md)).

## 4. Redaction Gate (`redaction.rs`)

Run events go through `check_public_redaction` before append. `sync pr`
and `sync task` write JSON directly. Supply only metadata safe
to share, omit free-text notes and review the resulting diff locally.
`art validate <DATA_REPO>` checks raw run, PR and task records across
the selected root. Records of retired sources (section 6.7) are read
against the whitelist they were written under: today's keys and `model_id`
on request records, nothing else, where `model_id` must be a string, as it
was then. Checks include the following restrictions.

1. `cost_basis == billed_actual` (private billing figures must never enter a public dataset).
2. Forbidden JSON keys (case-insensitive): `prompt`, `messages`, `content`, `stdout`, `stderr`, `command_line`, `shell_args`, `args`, `email`, `api_key`, `token_secret`.
3. String values matching local absolute paths (Windows drive paths, UNC paths, `/Users/...`, `/home/...`, `/root/...`, `file://...`) or common secret/token patterns (e.g., `sk-...`, `ghp_...`, `gho_...`, `AKIA...`, bearer tokens, private key headers).

## 5. Deterministic Rebase SHA Backfill (`git_sync.rs`)

When a PR is merged via rebase (linear history), commit SHAs change between the PR branch and `main`. `art sync pr` resolves `original_oid -> main_oid` in two deterministic steps, with content evidence from `git patch-id --stable` and, where that differs, from a replay of the commit:

1. Read the commit list in `--pr-range` (final queued PR head) and `--main-range` (commits landed on `main`).
2. Match commits by `git patch-id --stable` (plus commit position verification):
   - **Exact 1-to-1 match**: Backfills `main_oid` on both `primary_author` and `contributing` commit links.
   - **Different patch-id at the same position**: Rebase drops a hunk the new base already contains, so the landed patch is shorter and its patch-id changes. ART then replays the original commit onto the landed parent with `git merge-tree --write-tree --merge-base=<original_oid^> <main_oid^> <original_oid>` and compares the result with the tree of `main_oid`. Equal trees mean the same change. The merge base must be the parent of that commit: git's own merge base is the fork point of the whole PR, which yields a different tree for later commits of the same PR. Position, `Agent-Run:` trailer and commit message are verified afterwards as for any other pair.
   - **Squash / ambiguity / unmatched / replay not established**: Fails closed—leaves `main_oid = null` and records an explicit `unresolved_reason` (`replay_tree_mismatch`, `replay_conflict`, or `patch_id_mismatch` with `replay unavailable: <reason>`) surfaced by `art report doctor`. `<reason>` is a stable classification with the exit code where it matters, for example `git merge-tree failed with exit code 128`. Git's raw error text may name local absolute paths, so it goes to local stderr only and never into a record.
3. Replay needs `git merge-tree --write-tree` (Git 2.38) and `--merge-base` (Git 2.40). Without them ART falls back to the patch-id judgment and says so in its output and in `unresolved_reason`; it never resolves a commit silently. A replay that cannot be completed at runtime (broken or unwritable object store, unresolvable parent or tree) is counted in `replay.unavailable` as well and also stays unresolved; `replay.supported` tells a missing capability apart from a runtime failure, and the text output states which one occurred. `git merge-tree --write-tree` only writes the resulting tree into the object database and leaves refs, index and working tree untouched.
4. Works identically on both SHA-1 (40-hex) and SHA-256 (64-hex) Git repositories.
5. Commit links match mappings by their full `original_oid`, which `art run link-commit` records since it resolves `--oid` in the Run's repository. The cache compares full OIDs in lowercase, as Git reads hexadecimal digits of either case alike, so a full link an earlier writer recorded in upper case matches its commit; records keep the case they were written in. A mapping whose `original_oid` is not a full OID matches no link, not even one that holds the same string. Links recorded earlier with an abbreviated OID are never rewritten, and their writer checked nothing, so a prefix alone proves nothing. When the cache loads the repository, after all of its PR records, such a link resolves only to a commit that PR evidence ties to it: the mapping's `primary_run_id`, read from the commit's `Agent-Run:` trailer, names the link's Run, or the link names the mapping's PR. That mapping must have a full `original_oid`, be the only one across all PR records that starts with the abbreviation, case aside, belong to the PR the link names if it names one, and the abbreviation must have at least 7 hexadecimal digits, Git's shortest default abbreviation. The link then takes the mapping's full `original_oid`, `main_oid`, PR and `unresolved_reason` in the cache, so a full link of the same commit in the same Run absorbs it and the commit counts once; different original commits are never joined, even when they landed as one. Any other abbreviated link stays unresolved with `abbreviated_oid: no single PR commit attributed to this Run or to the linked PR starts with it`. Forty digits are taken for a full SHA-1 OID unless a longer OID starts with them.

## 6. Identity and Write Model (Schema v3)

This section is the design tracked by issue #16. Sections 6.1 to 6.5 and
6.8 to 6.10 are implemented. Sections 6.6 and 6.7 are still targets. Where sections
2 and 3 name the producer in an identity or a counter stream, this section
takes precedence.

### 6.1 Principles

- Event identity derives only from upstream facts. The import path, machine,
  ART producer and import order never change an identity.
- `producer_instance_id` remains provenance metadata. No identity, conflict
  or counter-stream comparison reads it.
- Run JSONL is append-only. The writer skips an identical record and rejects
  a different record under the same identity. It never rewrites a record.
  A data repository receives Git commits instead: `art validate --base <REV>`
  (`baseline.rs`) is where it checks the rule, against a baseline commit. A
  Run file the commit holds must begin with the records it held, and a Run
  file or PR or task record it holds must stay at its path.
- Work item links preserve the normalized sets of claims, decisions and
  revocations at their original path. The writer checks graph consistency
  across batches and serializes changes with PR replacements.
- Baselines, coverage and deduplication are decided when reading. The result
  is independent of line order, batch boundaries and database reopening.
- Each invariant has one definition. The writer, `art validate` and the
  projection call the same identity codec and the same rule set; no entry
  point carries its own copy of a check.
- Harness-specific rules live in adapters and in the per-source identity
  grammar. The write, rule and projection layers never branch on a `source`
  name.

### 6.2 Source Anchor and Record Identity

Every adapter resolves a **source anchor**: the upstream ID of the
conversation, thread or session that the log belongs to. Each record then has
a **record identity** within that anchor.

| Upstream evidence | Record identity |
| --- | --- |
| Native event ID unique within the source | `(source, kind, native_id)` |
| Native ID that one record splits across models | `(source, kind, native_id, model)` |
| No native event ID | `(source, anchor, kind, logical_ordinal)` |

`logical_ordinal` counts records in the upstream log, or uses a native step or
ordinal number when the source provides one. Byte offsets and line endings
never enter an identity.

If an adapter cannot resolve an anchor from the log, the import requires an
explicit `--source-anchor` value. The adapter never substitutes a local file
path, a producer ID or a random value. An explicit value must agree with the
upstream ID whenever the log or its standard location names one.

When one anchor holds several independent executions whose logs each restart
their ordinals, such as Codex CLI `exec resume`, the execution is part of the
record identity. The source names it, or the import supplies a stable
execution ID; only its digest is published.

The public anchor is `src_` followed by 32 lowercase hex digits, a digest of
the source's anchor namespace and the upstream ID. A source's namespace is
its own name, unless its grammar names the namespace of another source
whose logs describe the same upstream sessions: `claude_code_otlp`
takes that of `claude_code_transcript`, so both give one
session the same anchor. An execution digest is `exe_` followed by 32
lowercase hex digits. Both are distinct types: a plain upstream ID cannot
take their place.

**One source per anchor**: the records that share a public anchor in the
data repository are of one source, anchor evidence counted as the source
of the record it names. The writer checks it against the other Run files
and the Run it writes, `art validate` across the whole data repository,
and both report `anchor_source_conflict`. Two sources that describe one
session record one request under different identities, such as a
transcript message ID and an OTel request ID, so claims cannot catch the
overlap: this rule keeps them from counting one session twice, or from
filling the gaps of one with the other. It holds for existing data
without migration, because every source implemented so far uses its own
namespace.

Two records with the same identity are compared on upstream facts only. The
producer is ignored. A missing anchor is compatible with a known one, because
native IDs already identify the record; two different anchors conflict.

#### Identity encoding

A record identity is a typed value, and `ingest_event_id` is its one
canonical encoding:

- The encoding starts with the source, followed by `:`-separated segments
  that the source's grammar defines, such as `<anchor>:<execution>:rec:<n>`
  for Codex CLI or `<anchor>:step:<n>` for Antigravity.
- A segment that carries upstream text, such as a native ID or a model name,
  escapes `%` as `%25` and `:` as `%3A`. A number is written in canonical
  decimal, without sign or leading zeros.
- Decoding is the inverse of encoding. A value that does not decode under
  its source's grammar, or that does not re-encode to the same text, is not
  an identity. `art validate` and the writer reject it; a parse failure is
  never treated as "no violation".
- The anchor inside an identity must equal the record's provenance anchor.
- A request or tool entity ID is `{run_id}:` followed by the identity of the
  record that describes it. A revision describes the record it revises, so
  it shares that record's entity ID.
- Anchor evidence (below) is encoded as `anchor_evidence:` followed by the
  identity it corroborates. No source is named `anchor_evidence`, so evidence
  never shares a key with an upstream record.
- The records that ART itself writes for a Run are of source `art_cli`:
  `art_cli:<run>:run_started`, `art_cli:<run>:run_ended`,
  `art_cli:<run>:task:<work item>` and `art_cli:<run>:commit:<oid>`. A work
  item segment is escaped as upstream text, so
  `gh:illusion-tech/laneflow#1742` is written
  `gh%3Aillusion-tech/laneflow#1742`, and it must name a work item
  (section 6.5).

#### Claims

Each record makes **claims** in the whole data repo, derived from its
identity by one function:

- its record identity;
- for a per-request delta that names its upstream message, that message.
  Parallel tool records of one message share it within one Run, and two
  Runs never share it. Cumulative readings make no message claim, because
  one message may report several readings.

A message claim names the source and the message: each source claims its
own records, and one upstream log is imported through one source.

A claim belongs to at most one Run file in the data repo. The writer checks
claims against the other Run files. `art validate` checks the same claims
across the whole data repo, so two Run files merged from different worktrees
that claim one message fail validation.

A Run has one file, in one repository and month. The writer opens no new
Run file while a file of the same Run exists elsewhere, and `art validate`
reports two files of one Run, both with `run_recorded_elsewhere`, whatever
records the files hold.

Each source publishes one record per upstream message, so a message claim
belongs to one record.

A transcript message without a terminal record, one that states
`stop_reason`, is a snapshot: even alone, its values are lower bounds and no
exact values ([Claude Code session transcript](sources/claude_code_transcript.md)).

Each projected row is an upstream request or a Run usage summary
(section 6.5); a summary counts toward no request count, latency or model
statistics.

#### Anchor evidence

A record identified by native IDs may first arrive without an anchor. When a
later import supplies one, the writer appends a `source_anchor_evidence`
record that names the record and its anchor, so a third, different anchor is
rejected whatever arrived first. Evidence is a record like any other: it
makes its own claim and passes the same rules. `art validate` requires it to
name an existing record of its Run with the same source, and to agree with
any anchor that the record carries.

The projection gives such a record the anchor of its evidence, whichever
arrives first. A record imported without an anchor and imported again with
one therefore joins the records of that anchor.

#### Rules

Invariants on records form one rule set, shared by the writer and
`art validate`:

- **Record rules** check one record: event version, redaction, public anchor
  and digest formats, identity decoding, anchor agreement between identity,
  provenance and counter stream, entity binding, kind-specific requirements
  such as an anchor on Desktop usage revisions, and:
  - **cost estimate**: a stated cost is finite and non-negative
    (`invalid_cost`);
  - **counter shape**: a cumulative snapshot carries a counter stream key and
    a delta does not; the key's source equals the provenance source, and its
    `owner_id` equals its anchor (section 6.3);
  - **retired sources**: a record of a source ART no longer reads, such as
    `claude_code_stream_json` or `claude_code_otel`, or anchor evidence for
    one, obeys only the rules every line obeys; the writer refuses new ones
    (`retired_source`, section 6.7);
  - **native binding**: an identity that names a native event ID or message
    ID agrees with the record's `native_event_id` or `native_message_id`, and
    a record of a source that identifies records by native event ID uses
    that ID whenever the record carries one. Locating a record by ordinal is
    allowed only when the upstream log gives it no native ID.
- **Data-repo rules** check records against each other: claim uniqueness,
  one source per anchor, evidence targets, revision order and conflicting
  content under one identity.

Every rule runs independently and reports a stable code, so one violation
never hides another. A batch that the writer accepts therefore passes
`art validate`. The projection applies the same record rules, except
redaction, which never changes a projected value, and rejects a batch that
breaks one. It reads usage through one typed view in which a cumulative
reading without a stream key cannot be expressed, so the writer, `validate`
and the projection reach the same verdict on every record.

### 6.3 Counter Identity and Attribution

A cumulative snapshot carries a `CounterStreamKey` without a producer:
`(source, anchor, scope, owner_id, metric_name, dimensions_canonical, counter_start_time)`.

- `owner_id` is the upstream anchor. The Run and ART session are attribution
  only, so one upstream counter continues across Runs and worktrees.
- `anchor` separates independent counters. Two logs with different anchors
  never share a stream, even when session, model and start time match.
- `counter_start_time` is the upstream counter start when the source reports
  one. Otherwise it is `"0"`, and the anchor alone separates streams.
- `dimensions_canonical` holds only dimensions that start a new upstream
  counter. A Codex thread keeps one cumulative counter across model and
  reasoning-effort changes, so its key has no model or effort dimension.
- An adapter writes `missing_initial_baseline` only when the upstream log
  states that a resumed counter lost its earlier readings.

#### Attribution model

Each token field of an upstream counter only grows. Attribution therefore
works field by field, on the readings that disclose that field, and never
compares a reading as a whole:

1. Readings with the same value form one group. Groups are ordered by value.
2. A group's growth is its value minus the value of the previous group. The
   first group's growth is its value when any of its readings states that
   the counter started at zero; a reading that does not say so only lacks
   that evidence and never outweighs it. Otherwise the first growth ranges
   from zero to the first reading. A nonzero range carries the diagnostic
   `missing_initial_baseline` even if another field later proves the growth.
3. The growth goes to the group's earliest reading by upstream time (the
   request end when known, otherwise the recorded time). Other readings of
   the group add zero.
4. When the earliest reading is not unique, because times are equal or
   unknown, and the candidates belong to different Runs, the growth cannot
   be assigned. One candidate of each Run, the one with the smallest
   identity, reports the field as a range from zero to the growth; the
   others add zero. They are marked `partial` with `ambiguous_counter_order`.
   Candidates of one Run share the growth's Run, so the Run total stays
   exact.
5. When upstream time contradicts value order, a reading being earlier than
   a reading of a smaller value, the groups between the two cannot be
   ordered. If their readings belong to one Run, the Run total stays exact.
   Otherwise one reading of each Run involved reports a range from zero to
   the growth over those groups, and the others add zero. Both cases are
   marked `partial` with `counter_order_conflict`.
6. When part of the data repo cannot be read (section 6.3, Scope), readings
   may be missing anywhere in the stream. Every growth is then a range from
   zero to the growth computed from the readable readings, marked `partial`
   with `external_baseline_unavailable`.
7. A context record that breaks a record rule is not used. Its stream then
   follows rule 6, marked `invalid_context_reading`.
8. A reading that omits a field the stream discloses is evidence about
   that field only through its time. The counter grew from one value to the
   next after the last reading of the smaller value and no later than the
   earliest reading of the larger one; readings at the same time have no
   proven order, so both ends of the window are included. The growth
   belongs to the Runs that may have read the larger value first, never to
   a Run that only reported it later. When a reading of any other Run that
   omits the field may lie in the window, it may have seen part of the
   growth without disclosing it: the growth is then a range from zero, and
   the omitting reading's share is a range up to the growth, both marked
   `partial` with `undisclosed_field_growth`. A reading of a value that
   gained no growth stays exactly zero. An omitting reading that may follow
   the last reading of the largest value may have seen growth that no
   reading discloses, so its share has no upper bound. Outside every such
   window an omitting reading saw no growth, and its share is exactly zero.
   Omitting readings are indexed by Run and time, so each window visits
   only the readings that may lie in it.
9. Each conflict region is computed once and looked up per group, so
   attribution stays near-linear in the readings of a stream.

A snapshot states what the counter reached when it was read, not when the
usage happened, so coverage never dates a share by its readings: a share
and a summary of its session are alternatives (section 3.2).

Derived fields are never attributed. A counter attributes the fields that
readings disclose, and a cost reading is attributed the same way in whole
nanodollars. Each reading is rounded to the nearest nanodollar, so the
difference of two can exceed what they state by up to one nanodollar: the
lower bound of a cost share gives it up, so rounding never raises a lower
bound. In a chain of exact shares of one counter, each ending where the next
starts, the readings inside cancel, so coverage lets the chain give up one
nanodollar in all; a share whose predecessor belongs to another Run, or
follows a reading that only sets a baseline, starts a chain of its own. A
share joins the share that ends at the value it starts from only when every
reading of that value belongs to the same Run: the growth between equal
readings is then that Run's too, so the errors of the readings inside
cancel. Readings of different Runs that round to the same nanodollar are
distinct boundaries, and the growth between them may belong to another
Task. The chains are found in one
pass over the shares. The projection
closes each share under the semantics
of the source afterwards (section 3.2), so an input total that the semantics
force follows from its attributed categories. The proven lower bounds of all
shares never add up to more than the counter reached.

For a resumed counter the first output value bounds its first growth
from above. A reasoning count disclosed at that boundary bounds it from
below if the reasoning group proves that entire prefix for the same Run.
The two groups can have different representative records. For example,
without timestamps, adding unrelated log items can move a later reading
from ordinal 4 to 10. Its ID sorts ahead of ordinal 2, but both readings
still state the same cumulative reasoning count.

For reports, ART reuses attribution on the full stream, including context.
It counts the proven reasoning prefix once, on the first output growth.
The reading chosen to carry that growth may differ from the one that
disclosed the prefix. Once the Run is known, all other shares of the
same output value have zero output growth. They therefore have zero
reasoning growth even when a reading omits reasoning and its timestamp.
Conflicting disclosures still prevent this deduction.

A prefix that fills the output ceiling proves the exact output. A
larger ceiling leaves a range. An absent ceiling, uncertain ownership,
unseen growth, conflicting readings or a reasoning increment from
another Run or stream cannot supply this proof. A conflict caused
solely by the representative choice is removed for that record,
preserving other diagnostics. Cached observations, projected shares and
v1 link bindings retain their original values.

A Task can prove the sum of several uncertain shares. For each field,
start with the groups and growth windows of the **full stream**, including
context and Runs outside the Task. An exact increment with several possible
owners contributes once when the selection includes every candidate.
A later reader of the same value need not be present. A missing baseline
still limits the first increment, and a tie alone cannot resolve a conflict,
a possible hidden increment or unavailable context.

Task and Breakdown apply this proof to direct snapshots that no ancestor
summary can cover. They keep the cumulative endpoint of each proven
increment. A snapshot that discloses both output and reasoning separates
growth through those two values from growth after them. In each interval
take the larger of the Task's proven output and reasoning amounts, then
add the disjoint intervals. Without a common boundary the two amounts
may overlap. The same test applies separately to each input subset, since
cache reads and writes may overlap.

For example, after a shared reading of 2 output and 0 reasoning tokens,
a reading of 3 reasoning tokens with no output proves at least 5 output
tokens in all. If the first reading already included 1 reasoning token,
the lower bound is 4. If the whole counter grows by 1 while its subset
provably grows by 2, the Task reports `usage_field_conflict` and withholds
the affected exact total. Surplus output in another interval cannot
resolve that conflict.

Keep the stronger of the interval bound and the original projected lower
bound. Any unresolved growth still prevents an exact sum. A stream counted
jointly contributes its tokens once to the Task.
The original Run shares, model observations, link bindings and
`ambiguous_counter_order` diagnostics stay intact. A snapshot's model
does not acquire the joint usage.

The result depends on the set of readings. Line order, file order, import
order, batch boundaries, database reopening and identity spelling do not
change which candidates the Task includes.

#### Scope

Counter identity is scoped to the data repo, while reports are scoped to a
business repo. A projection of one business repo reads the readings of the
streams it references from the other business repos as **context**. Context
readings take part in attribution, so growth that another business repo saw
first is not counted again, but they add no requests to the report. A
context reading that states no time of its own is ordered by the time its
unit states in another record of the same Run file, as in the business repo
that owns it; that time orders the reading and nothing else. A
business repo without cumulative streams reads nothing outside itself.
The catalog (section 6.8) locates the Run files that hold readings of the
referenced streams, so unrelated Run files are not parsed again; a reader's
view indexes streams to files once, so locating visits each stream once. One function of the
rule set, `rules::counter_class`, decides with the counter rules whether a
record is no reading, a reading of a stream, or a suspect reading whose key
breaks those rules and may belong to any stream; the catalog and the
direct scan both use it on fully decoded events. A suspect reading's file is
located for every stream, and both views read only readings of the
referenced streams and suspect readings. A line that no event decoder
reads is unreadable in both. When the catalog is missing, not ART's or
cannot be read, every readable Run file is scanned instead, with the same
result. Context
records pass the same admission as local ones: event version and the record
rules. Readable readings are always used. When a directory or Run file
cannot be read, the report does not fail; its streams follow rule 6 above,
and records that fail admission follow rule 7. Why context could not be read
or used is part of the projection and is stored with it, so a reopened cache
reports the same gaps.

### 6.4 Write and Projection Transactions

The store has a write layer and a projection layer. Both run in explicit
transactions and share the identity codec and the rule set.

**Write transaction.** The data repo exposes one write entry, and a write
transaction writes exactly one Run file. Appending to one file is atomic,
while appending to several files is not, so the transaction boundary is
the boundary of what can be committed atomically:

- Beginning a transaction names its Run (new, existing, or either), takes
  the data-repo ingest lock, refreshes the local catalog (section 6.8) and
  opens the Run file under its lock. If part of the data repo cannot be
  read, claim uniqueness cannot be proven and the transaction does not
  begin.
- The transaction is the opened Run: its queries and batches need no
  handle, so nothing that names the Run can outlive the transaction or
  reach another one.
- Staging applies the record rules, compares replays with existing records,
  adds anchor evidence, and checks claims against the other Run files.
- Staged batches are private to the transaction. Committing consumes the
  transaction and appends the staged records, verifying that the file still
  holds the content read under the lock. A transaction commits at most
  once. A failed commit leaves the file as it was, so the same operation
  can be retried unchanged.
- Independent transactions exclude each other. A second transaction in the
  same thread fails at once; other threads and processes wait for the lock.

**Projection transaction.** Applying a batch to the SQLite projection is
atomic: idempotency keys, facts, counter readings and the recomputed shares
of the affected streams commit together or not at all. The batch takes the
database write lock when it begins, not when it commits. Any failure,
including a failure of the final commit, rolls the batch back and restores
the set of streams awaiting recomputation, so a retry on the same
connection or after reopening equals one successful import into a new
database.

Loading a business repo replaces the projection with the one its current
files define, in one transaction: the projection is a function of the files
present now, never of what an earlier load saw. Ingesting a batch adds to
the current projection. Both entries apply the same rules, so a load equals
ingesting the same records in any order and in any batches.

### 6.5 Record Kinds and Revisions

The event model separates three kinds of usage record.

- **Request record**: one upstream request.
- **Run usage summary**: usage that an upstream source reports for a whole
  Run or a Run tree, such as a Codex Desktop usage summary. The report weighs
  own usage against tree usage following section 3.2. `run_ended` carries
  no usage or cost: `art run end` states how the Run ended, and
  `art report task` adds up the usage of the Run from its records.
- **Revision**: a record that supersedes earlier records of the same
  identity. It carries `revision_of` (the record identity) and a monotonic
  `revision` number taken from upstream evidence. The projection uses the
  highest revision. Equal revisions with different content are conflicts.

These kinds replace exemptions keyed by source name.

**Coverage proofs.** A `transcript_coverage` record is no usage record: it
states what one import of a Claude Code transcript file read in the range
it selected, in counts and digests only
([coverage proof](sources/claude_code_transcript.md#coverage-proof)). It
claims only its own identity, which names its Run and the digest of what
it states, so importing the same content again writes nothing, while a
file that has grown gets a new proof beside the earlier ones.

**Work item links.** A Run names the work items it works on in
`task_linked` records, one per work item, never in `run_started`. A work
item is a GitHub issue, or a pull request without one, written
`gh:<owner>/<repo>#<number>`. A
Run links one or several work items, declared at the start or added
later, and an ended Run links at least one (`run_without_work_item`).
Links are only added, and only before the end (`work_item_after_end`): the
record carries no time, so linking a work item again writes the same
record, which the writer skips. Reports count a Run of several work items
whole under each of them and once in a summary.

A dataset, the repository key under `data/v1/repos`, records the work
items of one repository. The data repository declares it in
`data/v1/datasets.json`, so every reader checks the same rule without
configuration of its own: a work item of another repository
(`work_item_elsewhere`) fails in the writer, in `art validate` and for the
`task_id` of PR and task records alike, and a dataset without a
declaration (`dataset_undeclared`) takes no record at all, linked or not
(CLI section 4, Work items). The
declaration is maintained by hand and is no record; a change to it is no
appended data (section 6.1).

`run_started` names no session. The harness session that a Run's records
come from is their source anchor (section 6.2), which binds records to a
Run through claims; an ART-generated session ID would state nothing more.

### 6.6 In-place Range Import

Every adapter imports a bounded range of its upstream log in place, using
upstream positions such as ordinals, steps or record counts, or upstream
times, such as the start of each Claude Code request. Copying or
truncating a log to mark Run boundaries is unsupported. Disjoint ranges of
one log map to disjoint record identities, so importing them into one or
several Runs never double-counts.

Within one source and source anchor, an adapter describes each piece of
upstream usage by one record only.

### 6.7 Schema Version and Existing Data

v3 records use `schema_version = 3`. v3 changes only how a Run names its
work items: `run_started` no longer carries `session_id` or `task_id`, and
each work item is a `task_linked` record (section 6.5). Every other record
keeps its v2 shape, so v2 records are converted, not collected again. ART
reads no v2 record and ships no converter; the maintainers of the data
repository convert it once, in a separate copy:

1. Write `data/v1/datasets.json` with the repository of each dataset.
2. In every Run file, set `schema_version` to 3 on every record, records
   of retired sources included, and remove `session_id` and `task_id` from
   `run_started`.
3. For a `task_id` that was not null, insert right after `run_started`
   one record, the `task_id` escaped in its identity as in section 6.2:

   ```json
   {"schema_version":3,"ingest_event_id":"art_cli:<run>:task:<escaped task_id>","native_event_id":null,"run_id":"<run>","recorded_at_ms":null,"event_type":"task_linked","task_id":"<task_id>"}
   ```

   A Run without a work item of its dataset's repository is no record of
   that dataset: move it out of the data repository rather than invent a
   link.
4. Run `art validate` (not `--base`, since every record changes), compare
   the reports with the copy taken before, and only then replace the
   published files in one change.

v2 records used `schema_version = 2`. ART v2 does not read or write v1 run
records and ships no migration tool. Existing Runs are collected again from
their private upstream logs. A Run whose upstream log is no longer available,
or is written by an engine outside the supported range, is listed in the v2
release notes and is not converted. No v1 compatibility rules remain in the
core layer.

A Run is collected again under its original identity, since commit trailers
and PR records name its ID. Work in a separate copy of the data repository:

1. Read the identity and outcome from the v1 `run_started` and `run_ended`:
   the Run ID and month, work item, role, harness and its version,
   parent, `base_oid`, start and end times, status, completeness, gap
   reason and known wait. ART does not read them; the operator does.
2. Delete the v1 Run file, then rebuild the ended Run with
   `art run restore`, which writes `run_started`, the work item links and
   `run_ended` with these values (CLI section 4).
3. Import each private log with `--run` and the log bounds saved for it
   or verified in it, never the Run's start and end: the request that
   started the Run usually began before `started_at_ms`, and a range
   selects a request by its start, so a Run start as the lower bound drops
   that request with nothing pending to show it. A Claude Code transcript
   takes the time of the task's first prompt or verified first request, a
   Codex Desktop log its native ordinals and an Antigravity transcript its
   steps or request times (the Skill's ingestion guide). The Run's start
   and end serve only the restore. Link the Run's commits with
   `art run link-commit --run`.
4. Compare the reports with the copy taken before, explain every
   difference, and only then replace the published Run file.

The v2 record shape is fixed only when v2 is released. Records written by a
preview build before that are not converted either. One such field is
`model_id`, which preview builds wrote on request records of current
sources; `art validate` reports it as `preview_record`. To recover such a
Run, work in a separate copy of the data repository: delete exactly the
lines that `art validate` reports as `preview_record`, each named by its
file and line, collect the Run again from its private upstream log, compare
its reports with the copy taken before, and only then replace the published
Run file. Records of retired sources, below, also carry `model_id` and need
no deletion: they were written under the whitelist of their time, where
`model_id` was a required string, and `art validate` reads them against it
(section 4). Selecting lines by `model_id` alone would delete them too. Preview builds
also wrote `usage_summary`, `raw_usage`, `cost_usd` and `cost_basis` on
`run_ended`, always `null`; every reader of a Run file, `art validate`, the writer,
reports and `sync rebuild`, accepts such a `null` field in place, since it
states nothing, and rejects any other value with its file and line. Records of the retired
sources `claude_code_stream_json` and `claude_code_otel` stay in their Run
files and are never read as usage: they claim only their own identity,
join no anchor and are no counter reading, so no report of any business
repository reads them. Each marks its Run with the usage gap
`retired_source`, so the Run is no complete Run and its tree's exact
totals are unknown; `art validate` lists them as notices. The writer
writes no new one. Collecting the Run again from its original session
transcript restores the observed usage beside them, and nothing is
deleted ([Claude Code session transcript](sources/claude_code_transcript.md), retired sources).

### 6.8 Local State: Ingest Lock and Catalog

Each data repo has a local state directory `.art/` at its root. It ignores
itself through its own `.gitignore`, and nothing in it is published.

- `ingest.lock` serializes write transactions. The lock is an
  operating-system file lock, so it is released when its process exits,
  even after a crash; a stale lock file never blocks later imports.
- `catalog.sqlite` is a rebuildable cache of which Run file holds each
  claim, each source anchor and each counter stream. It is keyed by the Run
  file's path relative to the data repo, stored losslessly as the
  platform's native path bytes. A refresh reparses a Run file when its
  fingerprint changes and forgets files that are no longer listed, so Git
  checkouts, merges and rebases refresh the catalog. A file's fingerprint
  and contents are written in one SQLite transaction.
- The catalog version covers its layout and every rule whose result it
  keeps for an unchanged file: what the claims, anchors and streams of a
  line are, and whether a line can be read. A catalog of another version is
  rebuilt by a writer and not used by a reader, so a rule change never
  leaves results of the old rule behind. A unit test pins what
  representative lines are indexed as under the current version.
- **Only writers change the catalog.** A writer refreshes it while it holds
  the ingest lock, over a complete view of the data repo, when its
  transaction begins; the claims it checks therefore stay as it read them
  until it commits. A Run file that cannot be read, or a line that no event
  decoder reads, fails the write as `art validate` does, and the refresh is
  rolled back. Content alone cannot tell a file caught while it is replaced
  from a real edit, so readers are kept out instead: a reader opens the
  catalog read-only in one transaction, takes the entries of files whose
  fingerprint is unchanged and indexes changed files in memory
  (`catalog::StreamView`). Nothing a reader sees reaches a writer.
- The fingerprint is the file length, modification time, file identity and
  status-change time. On Unix the identity is the inode and the change time
  is `ctime`. On Windows the identity is the volume serial number with the
  128-bit file ID, and the change time is the NTFS `ChangeTime`. Replacing
  a file, by rename or `ReplaceFile`, changes its identity; writing in
  place advances its change time.
- A reader's view lists the parts of the data repo it could not read or
  classify. A projection accepts such an incomplete view and reports the
  affected streams as partial (section 6.3); it opens no lock.
- Damage to the cache never blocks a write. When a writer opening,
  refreshing or querying the catalog finds the SQLite file damaged or not a
  database, it is removed, rebuilt from the Run files and the operation runs
  once more. A reader that finds the catalog unusable scans the Run files.
  The projection cache applies the same rule.
- Only a cache that ART created is removed. Each cache kind writes its own
  SQLite `application_id` (`ARTC` for the catalog, `ARTP` for the
  projection), and recovery reads it from the raw file header, which stays
  readable when other pages are damaged. Any other file at a cache path,
  such as a Run file passed by mistake, keeps its bytes and the caller gets
  an error. Ownership is decided before anything writes, whatever the
  layout version says (`cache_file::ownership`). An unmarked database is
  reset only when it consists of CREATE statements that ART issued for that
  cache kind before it marked its caches, compared as SQLite stores them
  with comments and spacing normalized, so types, keys, constraints and
  generated columns all count, and its tables include every table of at
  least one complete layout. SQLite's own objects, whose names start with
  `sqlite_` in any case, are the only ones left out of the comparison. The statements and table sets come from the
  Git history of ART (`cache_layouts.rs`). The CLI never deletes a `--db` path
  itself: opening applies this rule, and a load replaces the projection in
  one transaction. A cache of ours with another layout version is emptied
  of every table, index, view and trigger before the current layout is
  created, so nothing of an earlier layout remains.

**Trust boundary.** The catalog defends against concurrent writers and
ordinary repository operations, not against a local user who forges file
metadata, for example by setting a change time through the native NT
interface. JSONL stays the sole source of truth: `art validate` always
checks the whole data repo without the catalog.

**Git directory state.** The business repository's Git directories hold
the local state of open Runs. Like the data repo's `.art/`, nothing in them
is published, and each file holds local paths.

- `<git-dir>/art/active-run.json` is the worktree's active pointer. Each
  worktree has its own, so a Run is ended where it started.
- `<git-dir>/art/pending/<RUN_ID>.json` records, per reader, file and range,
  what the last import into an open Run left pending, for `art run end` to
  check a declared end against. It belongs to the worktree that imported
  and goes when the worktree is removed.
- `<git-common-dir>/art/deferred/<RUN_ID>.json` is the deferred record of a
  Run whose end waits until its session stops (`art run defer`). It lives
  in the common directory, so every worktree of the repository reads it
  and it outlives the worktree that wrote it; `art run finalize` imports
  the recorded ranges again and ends the Run in one transaction, and no
  other import of the repository writes into the Run meanwhile. Each
  record has its own lock,
  an operating-system file lock that every end of the Run in the
  repository takes, so one process at a time defers, closes or ends it, and
  a crash leaves no lock behind. The pending records' locks work the same
  way.

### 6.9 Multi-source Merge

Some harnesses expose the same session through several readers: an OTel trace
stream and a persisted event journal. Each is an **observation channel**, never
an accounting source of its own. A channel produces whitelisted evidence; one
canonical merge turns that evidence into at most one counted request, one
counted tool and one Run ownership.

A **primary meter** is the channel whose records become the counted facts of a
session. A **key scheme** is how that meter derives a call identity, such as a
response ID or a trace and span pair; the scheme is fixed with the meter and a
generation that changes it needs a new registration.

- Every counted fact of one session anchor uses one canonical accounting
  source. A channel name is evidence metadata and never changes the anchor
  namespace, so it cannot bypass the one-source-per-anchor rule.
- The first canonical fact registers the session's primary meter and key
  scheme atomically, in the same transaction. Every later Run, worktree and
  overlapping range reuses that registration. A second meter yields
  `copilot_primary_conflict`; a different key scheme yields
  `copilot_primary_key_conflict`. The first release never switches primary
  inside a session.
- A canonical call key, once published, never changes. A strong ID that
  arrives later becomes an alias, never a new entity, and a replay of the old
  key still resolves to the same request.
- A secondary channel may corroborate a fact, detect a conflict, fill an
  unknown field once field refinement is enabled, and report a missing or late
  call. It never adds a request count, a usage delta or a second claim.
- Field refinement merges immutable field evidence, not a local revision
  counter. Each piece of evidence carries a stable ID, a field semantic, a
  value or bound and a knownness; two worktrees may write compatible evidence
  independently; the projection joins them deterministically. `null` becomes a
  value only under this capability, and the merge never rewrites a history
  line, never creates a second request under another key, and never treats a
  private cursor as the only ledger.
- A merge is a meet over bounds, never an overwrite:

  | Existing | New evidence | Result |
  | --- | --- | --- |
  | unknown | unknown | unknown |
  | unknown | lower bound `>=N` | lower bound `>=N` |
  | `>=N` | `>=M` with `M > N` | lower bound `>=M` |
  | `>=N` | exact `M >= N` | exact `M` |
  | exact `N` | `>=M <= N` | exact `N` |
  | exact `N` | `>=M > N` | conflict |
  | exact `N` | exact `M != N` | conflict |
  | same value | same value | corroboration |

  Different semantic fields merge separately even when their numbers match, so
  a requested model and a resolved model that differ are legal.
- A cross-channel join uses only a strong association the generation proves,
  such as a matching `apiCallId` or a verified accounting mapping. An
  interaction ID, a message or event ID, a timestamp, a model or a token tuple
  may rank candidates but never proves two records are one call.
- A whole batch is rejected, or a stable public conflict is recorded, when the
  same native ID carries incompatible constraints for one semantic field, a
  tool ID changes state, an overlapping range disagrees on a usage delta, a
  shutdown aggregate is smaller than the admitted deltas, another Run already
  owns the request, a one-to-one alias connects several calls, or a session
  tries to register a second primary meter or key scheme.

The per-source identity grammar, record keys and the evidence each reader
contributes are on the source pages ([`copilot_otel`](sources/copilot_otel.md),
[`copilot_session_journal`](sources/copilot_session_journal.md)).

### 6.10 Acceptance

- Importing one log once, after each append, in disjoint ranges, or from a
  copy on another path or machine yields the same report. Request counts in
  JSONL equal those in SQLite.
- For sources with native IDs, re-importing a head-truncated copy or under
  another producer never double-counts. Different content under one identity
  is a conflict.
- Two independent logs count separately, even with the same session and model.
- Rebuild results are independent of line order, batch boundaries and
  database reopening.
- A Run that the version before the session transcript adapter wrote
  reports its usage as missing after the upgrade and, once the transcript
  is collected again into it, each request and tool once; a retired record
  in another business repository changes no report (`tests/retired.rs`).

## 7. Publication (`publish.rs`)

`art publish` sends the records of one work item, or of one Run, to the
remote of the data repository. Collecting, ending a Run and `sync` never
publish; a project that does not share its records never calls it.

- **Selection.** A work item selects every Run file of the dataset that
  links it, shared Runs included, with PR, task and link records whose
  `task_id` names it. A Run selects its file. Every selected Run must have
  ended and link a work item. The selected bytes are
  compared, checked and committed. A file is checked at its path through
  the layout, and compared and committed at the path Git tracks, which
  differs where a section links to an archive.
- **The working tree stays.** Several agents may write to one data
  repository, which also holds records not yet published, so publishing
  never changes its branch, index or files. It fetches the baseline branch
  of the remote, adds a detached worktree of that commit in the system
  temporary directory, copies only the files that differ from the baseline
  into it, and removes it afterwards.
- **The baseline decides.** A file equal to the baseline, line ends aside,
  is not published again; when every file is, there is nothing to publish.
  A Run file must extend the records the baseline holds. In the temporary
  worktree, the full validation and the baseline check of section 6.1 run
  on exactly what the commit would hold, so a publication passes the
  checks that the data repository's CI runs, and a rewritten record stops
  it before anything is pushed.
- **One branch per unit.** Through a pull request, a unit always uses the
  same branch, and the open pull request of that branch is reused. Its head
  is fetched before any file is read and is the lease of the push, so a
  publication that lands in between makes the older push fail instead of
  being replaced. Whatever the branch changed since it left the baseline
  must survive: its Run files must be extended by the files published now,
  and its other files must be in the baseline already, so records pushed
  from another clone are never dropped. The branch is reused without a
  push only when it holds exactly what the commit would: every selected
  file as read now, and every other file it changed as the baseline holds
  it. Otherwise the commit is made again on the baseline, so a shared Run
  that reached the baseline through another work item cannot leave the
  branch with an older copy that conflicts.
- **Auto-merge.** It is turned on only while the head of the pull request
  is the commit of the publication. Once on, it stays on for later pushes
  of anyone with write access, so later publications of the unit merge
  too once their checks pass; the report gives the state the forge
  reports, not the one requested.
- **Errors after the push.** Once a commit is pushed, a failure keeps the
  report of what was done, and says when whether a pull request is open is
  not known.
- **No credentials in ART.** `git` pushes and `gh`, behind the `Forge`
  interface, opens pull requests and turns on auto-merge, each with the
  login the user already has; every `gh` call names the host of the
  remote. A dry run fetches nothing and writes nothing,
  locally or remotely; it compares with the remote-tracking branch and says
  whether the remote has moved since.
