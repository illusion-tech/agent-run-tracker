# Architecture & Data Flow

This document describes the internal architecture of `agent-run-tracker` (`art`), its storage invariants, deduplication pipeline, redaction gate, and Git rebase backfill mechanism.

## 1. Module Layout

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
│   ├── claude_code.rs # Claude Code OTel/SDK and stream JSONL
│   └── antigravity.rs # Antigravity transcript JSONL
├── git_sync.rs        # Deterministic two-step PR -> main SHA backfill (supports SHA-1 & SHA-256)
├── git_dir.rs         # Git directory and HEAD discovery, asking Git outside the default rules
├── write.rs           # The data-repo write transaction: locks, staging, claims, append
├── catalog.rs         # Rebuildable local catalog of Run files, claims and anchors
├── store.rs           # SQLite projection: atomic batch application, rebuild and queries
├── observation_unit.rs # Records that disclose one upstream usage together
├── coverage.rs        # How the usage records of a Task add up in reports
├── cache_file.rs      # Ownership of the local SQLite caches
├── cache_layouts.rs   # Earlier cache layouts, generated from the Git history of ART
├── counter.rs         # Pure attribution of cumulative counter growth to readings
├── layout.rs          # Data-repo layout, business repos and section directories
├── fs_atomic.rs       # Atomic file replacement and the operating-system ingest lock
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
└── tasks/<thousand-bucket>/task-<n>.json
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

- Different models or dimensions inside the same session produce distinct stream keys and are **never** subtracted across each other.
- `TelemetryDb` keeps every raw reading in the SQLite `counter_observations` table and recomputes the shares of each affected stream with the attribution model in section 6.3, writing back only the shares that changed.
- **Equivalence invariant**: Incremental ingestion across process restarts must produce the exact same token deltas and `TaskSummary` as a clean `art sync rebuild` from JSONL.

### 3.2 Parallel Tool Calls & Parent/Child Scopes

The Desktop adapter pairs tools and reconciles token counts while reading the
private source. Only the selected deltas enter JSONL. SQLite can rebuild them
without the private session prefix. The temporary `run_coverage` view combines
run declarations with distinct request and tool gaps for all reports.

- **Observation units**: Records that disclose one upstream usage together form an **observation unit** and count once (section 6.2, Claims). The delta records of one source that name the same upstream message are one unit; the facts of one Claude Code stream summary are another. The projection reconciles each unit whatever the record order.
- **Own usage and tree usage**: Each Run states two kinds of usage. Its **own usage** comes from its `run_self` records. Its **tree usage** comes from its `run_tree` records together with the `run_self` records that they do not already summarize. A source whose `run_tree` records summarize the `run_self` records of the same anchor, such as flat Claude Code OTel records, declares this once in `identity::TreeRecords`; a stream-json summary is narrower: its per-model usage includes the usage of its own turn and no other record, so its tree records summarize only the own records of the same observation unit, which describe one moment; for any other source, `run_tree` and `run_self` records report disjoint usage and add up, as the `result` of an earlier Claude Code turn and the finalized snapshots of a later turn do. A tree record may cover some descendants and miss others, so own usage plus the children and tree usage are alternatives, never parts (`coverage.rs`):
  - **Alternatives, not time.** Coverage proves an exact value only where it holds whatever the records describe; it never compares the times of records to decide what a summary covers. When several descriptions may describe the same usage, they are **alternatives**: the observed value is, per field, the largest lower bound among them, which every legal interpretation exceeds, and the complete value is known only when one description is complete on its own. More records therefore never raise an observed value beyond what every interpretation proves, and a summary of zero changes nothing. What time could prove beyond this is left to a later model of the evidence.
  - **Sessions.** For a source whose tree records summarize the own records of the same anchor, each anchor is decided on its own: a session with only own records or only tree records is what they state; a session with both is unresolved, its observed value the larger of the two, with `session_summary_unresolved`. Sessions are disjoint and add up, so one session's summary never masks a gap inside another, and an anchored session without tree records adds beside the others.
  - **Records without an anchor** cannot be placed in a session. Only an own record and a tree record can describe the same usage: distinct tree records never overlap, nor do distinct own records. Beside a record of the other kind, only bounds that hold however it is placed remain: the sum of all own records, the sum of all tree records and the anchored sessions; no field is exact, with `session_summary_unresolved`. Tree records alone add up whatever sessions they name.
  - **Stream summaries.** The facts of one Claude Code `result` describe one unit (section 6.2). Its per-model deltas include its turn and every message of the unit, so they are complete for it; without them, its turn is its own usage and its top-level messages prove, field by field, a lower bound of it, while running totals or messages of subagents prove only that the unit used more. A running total is never added to a unit: it may span several summaries. Over the whole Task, running totals are reconciled with the deltas of their own session and model before anything adds up: each model of a session used at least what its counter grew and what its per-model deltas state; the models of a session add up, the units of a session add up, and the session used at least both sums; the total cost and the per-model costs of a call are alternatives. Sessions are disjoint and add up, so the deltas of one session never hide what another session's counters prove. A unit or a counter that names no session may belong to any session of its source, or to one no record names: it never adds to a named session. The named sessions add up without it, all units add up because each is a unit of its own, and the sessionless counters prove at least their own growth; the largest of these holds for every placement. A sessionless unit of one model fills, wherever it goes, at most the gap between that model's counter and its deltas in the session it joins, and a gap in a counter of the total cost may take the cost of any model, so what such units state beyond all those gaps adds to the named sessions too; units that state no model may fill any gap and add nothing there. An exact value holds only where each session's own deltas explain its counters, model by model: a sessionless unit may belong to the session or to another, so it never fills the gap, the deltas of one model never fill the gap of another, and units that state no model may be usage of any. A model whose counter proves usage beyond its deltas, while no reading of that model or of the session's total cost states a price, leaves the cost incomplete. A Run whose records state its tree for a metric may already count every Run below it, so for that metric either it or the Runs below it take part in this reconciliation, never both; each such choice holds, so the bound is the largest that any combination proves, and an exact value contradicted under any combination is withdrawn. Only Runs below which units or counters lie have such a choice; beyond a fixed number of combinations the first ones are kept, which always include the one that takes every such Run, with `coverage_choice_truncated`, and the exact values are then unknown. The report's lower bounds are raised to what the sessions prove, and an exact value is withdrawn where a session's counters prove more than its deltas state, or the value lies below what the sessions prove, with `coverage_bounds_conflict`.
  - **One upstream message, one usage.** Copies of a stream can give one message to different units, as when one copy misses the `result` that ended its turn, or names a `result` by its UUID where another gives it an ordinal identity. Within a Run every copy of a message is merged into one usage first: the disclosed categories of all copies are merged field by field and then closed, so categories disclosed apart add up as they would in one record. The candidates of a message are the units that its copies name. It may belong to a candidate only if the unit can count it beside the messages it holds: the unit's exact turn bounds its top-level messages, and its exact per-model deltas, which include the turn and every message, bound all of them. A subagent message adds beside every unit without per-model deltas alike, so among such candidates any proves the same; a unit with per-model deltas counts it without holding it, and a copy that drops the `result` of a turn names a later one for its messages, so every such unit of its session written no later than a unit a copy names is a candidate too. A subagent message that such a unit may hold and that not every candidate's deltas absorb is counted only in ways that hold for every placement, like an ambiguous top-level message. The messages that only one unit may hold go to it together, when they fit its turn together; when they do not, some copy gave the unit a message of another turn, so none of them is trusted there and the unit takes no more. A message that no named unit may hold, like the record of a message whose turn ended without a `result` in its copy, may belong to the turn of any `result` of its session that can still count it, or to a `result` that no copy holds. Top-level messages that every candidate's exact turn absorbs change nothing wherever they go. For every other message no placement is chosen: each unit is counted without it, and the report keeps only what every placement proves, field by field the larger of the units' sum and the sum of all messages, with no exact value. A message that no `result` of its session can count is a request of its own.
  - **A summary with and without its UUID.** A `result` located by its ordinal and one located by its UUID in the same session may be one summary, when one copy of the log shows the UUID and another does not, unless their times tell them apart. Summaries of either kind are distinct among themselves, so each side of such contested summaries proves its sum, the larger one holds and neither is exact; summaries that nothing contests add up. A record of the message from a turn without a `result` stays an observed request with its model and effort, but its usage is counted only through the message.
  - **Runs.** Without tree records, a Run is its own usage plus its children. With tree records and no usage recorded below it, it is its tree usage. With usage recorded below, the tree records may cover any part of it, or none: the two are alternatives, with `partial_subtree_coverage`. A tree record therefore never lowers what the children prove.
  - **Run summaries.** A `run_ended` usage summary states the usage of the Run (`run_self`) or of its tree (`run_tree`) as of the end of the Run. A summary stands for a record only when the record is known to have happened by then: its end is no later than the summary. A start alone proves only that a record began, never that it ended, so a record that states only its start may have happened later; a late start is enough to show that it did. A `run_self` summary stands for the own records of the Run; an own record that may have happened later leaves it unresolved, with `run_summary_unresolved`. A `run_tree` summary stands for the whole tree when no usage is recorded below and no record of the Run may have happened later; otherwise it is one more alternative, with `run_summary_unresolved`.
  - A Run that declares missing usage records leaves every field of its tree unknown.
  - Every Run is checked against the constraints that hold for every source. An exact value below a proven lower bound, which tree records and child records of different sources can produce together, is withdrawn, with `coverage_bounds_conflict`.
  - **Each metric by its own evidence.** Tokens and cost follow the same rules, each by its own records: a record that states no cost neither covers nor hides a cost, so a token summary never erases the cost of a child. A unit that states only its cost adds that cost but no request.
  - **Cost and API duration are ranges.** A cost is a proven lower bound, with an exact value only when every cost is exact. Usage whose cost no record states, such as a model of a summary without a price, leaves the estimate incomplete; usage of a turn or a message is priced by the models of its unit, so a unit with usage and no priced model leaves it incomplete too. A model of a summary that states its price but not its tokens leaves its tokens unknown. API durations of one stream (one source and anchor) are not assumed to add up: upstream states them per summary without saying whether each is an increment or a running total. Over the whole Task, a stream proves the largest duration it states, wherever its summaries are, and is exact only when it states one in one unit; distinct streams add up. A duration without an anchor may belong to any stream, and a `run_tree` duration may include the durations below its Run, so both are counted only in ways that hold for every placement, and leave the value incomplete: for each Run whose `run_tree` duration has durations below it, either it or what lies below counts. Every combination of these choices holds for every placement, with each stream counted once over the whole Task by its largest duration, and the observed value is the largest that any combination proves, so a duration added anywhere never lowers it. The search keeps, for each Run tree, only the outcomes that no other outcome of that tree covers, folding streams that no reading outside the tree shares into their sum. Beyond a fixed number of outcomes per tree it keeps the largest and warns with `coverage_choice_truncated`; the value is then still a lower bound, but may lie below what some combination proves. A Run that declares missing usage records leaves the API duration incomplete too, and so does a stream summary that states no API duration at all; one that states zero does not. The report states both values (`observed_estimated_cost_usd` and `estimated_cost_usd`, `observed_run_api_duration_ms` and `run_api_duration_ms`); a value is `null` without evidence and `0` only when upstream states zero.
- **Unknown vs. zero**: Missing token fields remain `None` (`null` / `n/a`), never coerced to `0`.
- **Usage bounds**: Each token field is a range: an exact value when the evidence proves it, and always a proven lower bound (`usage::Bounds`). Records hold only what upstream discloses; adapters never derive a field. How fields constrain each other depends on the source, which declares it once (`usage::Semantics::of`):
  - **Partition** (Claude Code): input is exactly uncached input plus cache reads plus cache writes, whether or not a record discloses all three. Three exact categories force the total, the total and two exact categories force the third, and the known categories add up to a lower bound of the total.
  - **Subsets** (Codex, Antigravity): cache reads and cache writes are parts of input that may overlap, so only the larger one bounds the total.
  - In every source reasoning output is part of output.

  `Bounds::close` is the one place that applies these constraints. It raises lower bounds along them, derives the exact values they force, and withdraws any exact value smaller than its proven lower bound, recording the field as a conflict. A closed range therefore never states an exact value below what is proven. Records are merged, reconciled and attributed on disclosed fields first, and closed afterwards, so complementary categories from two records of one unit add up, and a counter attributes each category, never a derived total (section 6.3).
- **One order at every level.** Usage is merged and closed in four levels, each on the result of the one before: a record keeps what it discloses; an evidence unit (the delta records of one message, an observation unit, or a counter share) merges disclosed values and detects conflicts on them before it is closed once; a session decides its tree records against its own records; a Run adds its sessions and weighs them against its children. Every level keeps the closed range, lower bounds included, not only the conflicts it finds. A `run_ended` usage summary is stored with all six disclosed fields, its source and the end of its Run, used whenever any field is disclosed, and closed like a request.
- **Evidence never lowers a bound.** More records, an anchor for a record that had none, or a record that states only a cost never lower an observed value; they can only withdraw exact values. A record that states only the cost of its unit is no evidence about tokens.
- **Report fields**: Every field is decided on its own: a report field is complete when every amount of that field is exact, whatever the other fields; its observed value adds the lower bounds. Cost and API duration follow the same rule.

### 3.3 Tool Time Accounting

Tool executions report two distinct durations:
- **`tool_cumulative_time_ms`**: Sum of `(ended_at_ms - started_at_ms)` across all tool calls.
- **`tool_active_time_ms`**: Union of overlapping `[started_at_ms, ended_at_ms]` intervals so parallel tool calls do not inflate active wall time.

## 4. Redaction Gate (`redaction.rs`)

Run events go through `check_public_redaction` before append. In 0.2.1,
`sync pr` and `sync task` write JSON directly. Supply only metadata safe
to share, omit free-text notes and review the resulting diff locally.
`art validate <DATA_REPO>` checks raw run, PR and task records across
the selected root. Checks include the following restrictions.

1. `cost_basis == billed_actual` (private billing figures must never enter a public dataset).
2. Forbidden JSON keys (case-insensitive): `prompt`, `messages`, `content`, `stdout`, `stderr`, `command_line`, `shell_args`, `args`, `email`, `api_key`, `token_secret`.
3. String values matching local absolute paths (Windows drive paths, UNC paths, `/Users/...`, `/home/...`, `/root/...`, `file://...`) or common secret/token patterns (e.g., `sk-...`, `ghp_...`, `gho_...`, `AKIA...`, bearer tokens, private key headers).

## 5. Deterministic Rebase SHA Backfill (`git_sync.rs`)

When a PR is merged via rebase (linear history), commit SHAs change between the PR branch and `main`. `art sync pr` resolves `original_oid -> main_oid` in two deterministic steps:

1. Read the commit list in `--pr-range` (final queued PR head) and `--main-range` (commits landed on `main`).
2. Match commits strictly by `git patch-id --stable` (plus commit position verification):
   - **Exact 1-to-1 match**: Backfills `main_oid` on both `primary_author` and `contributing` commit links.
   - **Squash / ambiguity / unmatched**: Fails closed—leaves `main_oid = null` and records an explicit `unresolved_reason` surfaced by `art report doctor`.
3. Works identically on both SHA-1 (40-hex) and SHA-256 (64-hex) Git repositories.

## 6. Identity and Write Model (Schema v2)

This section is the design tracked by issue #16. Sections 6.1 to 6.5 and
6.8 are implemented. Sections 6.6 and 6.7 are still targets. Where sections
2 and 3 name the producer in an identity or a counter stream, this section
takes precedence.

### 6.1 Principles

- Event identity derives only from upstream facts. The import path, machine,
  ART producer and import order never change an identity.
- `producer_instance_id` remains provenance metadata. No identity, conflict
  or counter-stream comparison reads it.
- Run JSONL is append-only. The writer skips an identical record and rejects
  a different record under the same identity. It never rewrites a record.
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
the source and the upstream ID. An execution digest is `exe_` followed by 32
lowercase hex digits. Both are distinct types: a plain upstream ID cannot
take their place.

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

#### Claims

Each record makes **claims** in the whole data repo, derived from its
identity by one function:

- its record identity;
- for a per-request delta that names its upstream message, that message.
  Parallel tool records of one message share it within one Run, and two
  Runs never share it. Cumulative readings make no message claim, because
  one message may report several readings;
- for a tool record of a Claude Code source, its `tool_use` ID. Every tool
  record of one call shares it within one Run, and two Runs never share it.
- for a record of a Claude Code stream summary, its observation unit, named
  by the locator of the summary. Every fact of one summary shares the claim
  within one Run, and two Runs never share it.

A message claim and a tool claim name the upstream family, not the source:
the Claude Code sources (`claude_code_stream_json`, `claude_code_otel` and
`claude_code_transcript`) share one family, because they report the same
upstream messages and tool calls under the same native IDs. One message or
tool call imported from several of these sources is therefore one claim,
while each record keeps its own source and identity for provenance.

A claim belongs to at most one Run file in the data repo. The writer checks
claims against the other Run files. `art validate` checks the same claims
across the whole data repo, so two Run files merged from different worktrees
that claim one message fail validation.

The projection treats the delta records of one message claim as one request.
It merges them field by field: a field that only one record discloses is
taken from it, equal values agree, and different values leave the field
unknown with `message_field_conflict`; the larger disclosed value stays its
lower bound. The merge is then closed under the semantics of the source
(section 3.2). The merged request is identified by
the smallest record identity of the group, so line order, batches and
reopening never change it.

Across the Claude Code sources, a field is disclosed only where its source
observes it: a request start only where the source records the start, as
`api-request` does in a transcript, never where an adapter copied the end
into it. A value is either terminal, stated once the message ended, or a
snapshot, which is only a lower bound: a transcript message is terminal
only with a record that states `stop_reason` (adapters section 1.2). Where
a terminal transcript value and a value of another Claude Code source
differ, the transcript value holds, because stream-json states the last
streamed snapshot and, before the transcript source existed, read
transcripts under the wrong grammar. A snapshot value never overrides a
terminal one from any source: it only raises the lower bound, and two
terminal values that still differ follow the conflict rule above. The tool records of one tool claim
merge the same way into one tool call, which points to the request of its
message, whichever record of the message is kept.

A stream summary states a few **facts** once: the token usage of its
turn, the usage and cost of each model since the previous summary, the
running totals of each model and of the cost of the call, and its times. Each record of a summary publishes one fact, and its identity names
the fact and the fields it discloses (`identity::SummaryPart`,
`identity::Disclosed`), for example `<locator>:turn:urwo` or
`<locator>:time:sda`. Copies of one summary that disclose more or fewer
fields of a fact are therefore distinct records of the same fact, never
conflicting contents under one identity. The adapter contract decides which
facts a summary publishes (adapters section 1.2):

- **turn**: the token usage of the turn's top-level agent loop, `run_self`;
- **message**: the last streamed usage of one assistant message of the
  turn, by its native message ID: a message of a subagent, which the turn
  does not count, `run_tree`; a top-level message, which the turn counts,
  `run_self`. A message record claims its upstream message, as the record
  of the same message from a turn that ended without a summary does, so one
  message is counted once in its Run and belongs to one Run only;
- **model**: the token usage and cost of one model since the previous
  summary, subagents included, as a delta, `run_tree`;
- **model total**: the running totals of one model over the call, as a
  cumulative reading of a counter (section 6.3), `run_tree`;
- **cost total**: the running total cost of the call, as a cumulative
  reading, `run_tree`;
- **time**: when the summary was written, how long the unit took
  (`run_duration_ms`) and its API duration, `run_tree`.

A delta and a running total are distinct facts, so a copy that states one
and a copy that states both never conflict, and each kind of evidence is
kept whole: deltas for the units that state them, running totals for the
counters of their session (section 3.2).

The projection merges every disclosure of one fact field by field, with the
same function that the rule set uses (`observation_unit::merge`): a field
that one disclosure states is taken from it, equal values agree, and costs
agree within rounding. Different values of one field leave it unknown, with
`fact_disclosure_conflict`, and the writer and `art validate` reject them
with the same code. The merged fact takes the smallest identity of its
disclosures. The time fact dates every row of its unit: its timestamp is
their end, and `missing_timestamp` holds only when no disclosure states it.

Each projected row has a role. A `request` row is an upstream request.
Every other fact becomes a `summary` row: usage, but no request, so it
counts toward no request count, latency or model statistics. A running
total states no gap of its Run: it never enters the usage of a unit, so
its unknown baseline leaves no Run incomplete. A unit whose
facts state only its times becomes one `unit_facts` row, which carries its
API duration and nothing else. A summary row that discloses no token field,
such as a cumulative reading of cost alone, is no token evidence.

Costs agree when they differ by at most one millionth of a dollar, or one
billionth of the amount when that is larger, since upstream reports them as
floating-point sums of per-model estimates (`observation_unit::costs_agree`).

#### Anchor evidence

A record identified by native IDs may first arrive without an anchor. When a
later import supplies one, the writer appends a `source_anchor_evidence`
record that names the record and its anchor, so a third, different anchor is
rejected whatever arrived first. Evidence is a record like any other: it
makes its own claim and passes the same rules. `art validate` requires it to
name an existing record of its Run with the same source, and to agree with
any anchor that the record carries.

The projection gives such a record the anchor of its evidence, whichever
arrives first, together with the other records of its observation unit. A
record imported without an anchor and imported again with one therefore
joins the records of that anchor, and a summary of that anchor never counts
it twice.

#### Rules

Invariants on records form one rule set, shared by the writer and
`art validate`:

- **Record rules** check one record: event version, redaction, public anchor
  and digest formats, identity decoding, anchor agreement between identity,
  provenance and counter stream, entity binding, kind-specific requirements
  such as an anchor on Desktop usage revisions, and:
  - **cost estimate**: a stated cost is finite and non-negative
    (`invalid_cost`);
  - **summary record shape**: a record of a stream summary discloses
    exactly the fields that its identity names, and only fields its fact
    may state (`invalid_unit_record`); no record of it states an input
    total, which Claude Code never discloses. It names no message, states
    no start time, and is recorded when it ended; its scope and metric mode
    are those of its fact;
  - **counter shape**: a cumulative snapshot carries a counter stream key and
    a delta does not; the key's source equals the provenance source, and its
    `owner_id` equals its anchor (section 6.3). A running total of a Claude
    Code `result` carries exactly the canonical key of its fact in its
    session: metric, dimensions, scope, owner and start included. The
    adapter writes it and the rule set checks it with one function
    (`identity::SummaryPart::counter_stream`);
  - **native binding**: an identity that names a native event ID or message
    ID agrees with the record's `native_event_id` or `native_message_id`, and
    a record of a source that identifies records by native event ID uses
    that ID whenever the record carries one. Locating a record by ordinal is
    allowed only when the upstream log gives it no native ID.
- **Data-repo rules** check records against each other: claim uniqueness,
  evidence targets, revision order, conflicting content under one identity,
  and **fact agreement**: disclosures of one summary fact state no field
  differently (`fact_disclosure_conflict`).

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
   that evidence and never outweighs it. When no reading of the first group
   states it, the growth is unknown, with a lower bound of zero, and the
   field reports `missing_initial_baseline`.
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
pass over the shares. A reading that states no time of its own is ordered by
the time its observation unit discloses in another copy. The projection
closes each share under the semantics
of the source afterwards (section 3.2), so the input total of a Claude Code
share follows from its attributed categories. The proven lower bounds of all
shares never add up to more than the counter reached.

A report's full value counts a field only when every share of that field is
exact, so a field whose baseline is known stays complete while another field
of the same stream reports `missing_initial_baseline`.
Its observed value adds the lower bounds. The result is a function of the
set of readings: line order, file order, import order, batch boundaries,
database reopening and identity spelling never change it.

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
database. The facts of an observation unit are recorded as they arrive and
merged into its rows once, when the batch ends, so the work for a unit
grows with its facts, not with their square.

Loading a business repo replaces the projection with the one its current
files define, in one transaction: the projection is a function of the files
present now, never of what an earlier load saw. Ingesting a batch adds to
the current projection. Both entries apply the same rules, so a load equals
ingesting the same records in any order and in any batches.

### 6.5 Record Kinds and Revisions

The event model separates three kinds of usage record.

- **Request record**: one upstream request.
- **Run usage summary**: usage that an upstream source reports for a whole
  Run, a Run tree or one turn, such as the facts of a Claude Code `result`:
  its turn usage, the messages it streamed and its per-model usage. The facts of one summary form one
  observation unit and count once (section 6.2). The
  report weighs own usage against tree usage following section 3.2.
- **Revision**: a record that supersedes earlier records of the same
  identity. It carries `revision_of` (the record identity) and a monotonic
  `revision` number taken from upstream evidence. The projection uses the
  highest revision. Equal revisions with different content are conflicts.

These kinds replace exemptions keyed by source name.

### 6.6 In-place Range Import

Every adapter imports a bounded range of its upstream log in place, using
upstream positions such as ordinals, steps or record counts. Copying or
truncating a log to mark Run boundaries is unsupported. Disjoint ranges of
one log map to disjoint record identities, so importing them into one or
several Runs never double-counts.

Within one source and source anchor, an adapter describes each piece of
upstream usage by one record only. A Claude Code turn, for example, is
published either as its `result` or, with `--finalize`, as the snapshots
of a turn without a result, never as both.

### 6.7 Schema Version and Existing Data

v2 records use `schema_version = 2`. ART v2 does not read or write v1 run
records and ships no migration tool. Existing Runs are collected again from
their private upstream logs. A Run whose upstream log is no longer available
is listed in the v2 release notes and is not converted. No v1 compatibility
rules remain in the core layer.

The v2 record shape is fixed only when v2 is released. Records written by a
preview build before that, such as a Claude Code `result` whose total
uses the identities `<locator>:unit:cost` or `<locator>:unit:time`, or
whose total carries the cost or the times of its unit, may break a rule of
the released rule set (`invalid_unit_record`). They are not converted either: such a Run
is collected again from its upstream log, like a v1 Run.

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
  one transaction.

**Trust boundary.** The catalog defends against concurrent writers and
ordinary repository operations, not against a local user who forges file
metadata, for example by setting a change time through the native NT
interface. JSONL stays the sole source of truth: `art validate` always
checks the whole data repo without the catalog.

### 6.9 Acceptance

- Importing one log once, after each append, in disjoint ranges, or from a
  copy on another path or machine yields the same report. Request counts in
  JSONL equal those in SQLite.
- For sources with native IDs, re-importing a head-truncated copy or under
  another producer never double-counts. Different content under one identity
  is a conflict.
- Two independent logs count separately, even with the same session and model.
- Rebuild results are independent of line order, batch boundaries and
  database reopening.
- Replaying copies of Claude Code stream logs, whole, as prefixes, with
  lines dropped or with results that lose their UUIDs, in any order, never
  reports more tokens or cost than the logs used, and an exact value equals
  it when every line is in some copy, whatever per-model deltas, running
  totals with or without prices and running total costs the results state;
  a first reading of zero in another session of a parent Run never lowers
  what is observed (`tests/stream_enumerator.rs`).
