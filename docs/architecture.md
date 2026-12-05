# Architecture & Data Flow

This document describes the internal architecture of `agent-run-tracker` (`art`), its storage invariants, deduplication pipeline, redaction gate, and Git rebase backfill mechanism.

## 1. Module Layout

```text
src/
├── main.rs            # `art` CLI entry point, clap definitions, terminal renderers, exit codes
├── config.rs          # User config (~/.config/art/config.json) & worktree active-run pointer
├── run_id.rs          # Strict `run_<26-char lowercase Crockford Base32 ULID>` generator & validator
├── schema.rs          # Contract v1 types (EventEnvelope, EventPayload, NormalizedUsage, Provenance, etc.)
├── redaction.rs       # Public-repo redaction scanner (forbidden keys, paths, secrets, billed_actual)
├── dedup.rs           # CounterStreamDiffer (cumulative snapshot diffing) & tool active-union intervals
├── adapters/
│   ├── codex.rs       # Codex format detection and CLI event mapping
│   ├── codex/         # Desktop event mapping and token accounting
│   ├── claude_code.rs # Claude Code OTel/SDK and stream JSONL
│   └── antigravity.rs # Antigravity transcript JSONL
├── git_sync.rs        # Deterministic two-step PR -> main SHA backfill (supports SHA-1 & SHA-256)
├── store.rs           # Append-only JSONL writer + derived SQLite cache & query engine
└── validate.rs        # Full data-repository validator (schema, Run ID, redaction, idempotency)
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
- **Idempotency, write-ahead registration & conflict detection (`ingest_event_id`)**: Every event carries a globally unique `ingest_event_id`. Each default ingest source file is assigned an opaque `prod_<ulid>` persisted in local `producers.json` (never in the public data repo). Ingestion executes strictly in three stages: (1) in-memory parse, redaction, and full `EventEnvelope` conflict check (`prepare_events_for_run_file`), (2) write-ahead persistence of `producers.json`, and (3) JSONL append (`commit_prepared_run_append`). This guarantees that an unwritable config directory aborts before writing any JSONL bytes, an unwritable data repo preserves the reserved `prod_<ulid>` for retry, identical replays are skipped idempotently, and same-key collisions with differing content fail closed with exit code `2`. The producer is registered by source path and, in per-bucket files under `producer-contents/`, by per-line content fingerprints of each imported path; a log reuses a producer only when it shares a line-wise prefix with every path already recorded for it, so copies reuse the producer while diverged logs do not. Events with a native event ID are additionally deduplicated within a run by native identity, independent of path and producer. Cumulative snapshots in a head-cut log continue the matching existing counter stream, and a new stream counts from zero only when the import continues the existing data. A single import, repeated imports of a growing log and overlapping head-cut parts thus give the same report. The derived SQLite index counts identical older duplicates once and excludes conflicting copies and colliding entity IDs. It stores producer links proven by shared native events and the raw cumulative snapshots, and after each batch recomputes every counter stream of the affected runs from its snapshots sorted by value: the lowest snapshot sets a known baseline unless it is marked `missing_initial_baseline`. Reports therefore do not depend on row order or on how events are split into batches.

## 3. Deduplication & Aggregation Rules

### 3.1 Cumulative Counter Stream Diffing (`dedup.rs` + `store.rs`)

When an adapter emits `metric_mode = cumulative_snapshot`, each event carries a 7-tuple `CounterStreamKey`:
`(source, producer_instance_id, scope, owner_id, metric_name, dimensions_canonical, counter_start_time)`.

- Different models or dimensions inside the same session produce distinct stream keys and are **never** subtracted across each other.
- `TelemetryDb` persists the latest baseline per `CounterStreamKey` in the SQLite `counter_stream_baselines` table and reloads it on `TelemetryDb::open(...)`.
- **Equivalence invariant**: Incremental ingestion across process restarts must produce the exact same token deltas and `TaskSummary` as a clean `art sync rebuild` from JSONL.

### 3.2 Parallel Tool Calls & Parent/Child Scopes

The Desktop adapter pairs tools and reconciles token counts while reading the
private source. Only the selected deltas enter JSONL. SQLite can rebuild them
without the private session prefix. The temporary `run_coverage` view combines
run declarations with distinct request and tool gaps for all reports.

- **Parallel tool calls**: Multiple tool calls sharing the same `native_message_id` within a run are deduplicated by `(run_id, native_message_id)` so request tokens are counted once.
- **Parent/child mutual exclusion**: If a parent run has child runs with `run_self` request details, the parent's `run_tree` summary is suppressed in task totals to prevent double-counting. If children lack detail, `run_tree` is used and children are suppressed.
- **Unknown vs. zero**: Missing token fields remain `None` (`null` / `n/a`), never coerced to `0`.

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
