# `art` CLI Design

This document specifies the command surface, configuration precedence, worktree-scoped active run state, output contracts, and exit codes for the `art` binary (`agent-run-tracker` v0.2).

> **Contract Boundary**: The normative telemetry data contract (`schema_version = 1`, Run ID format, token normalization, deduplication semantics, and public redaction redlines) is currently maintained upstream in [`illusion-tech/laneflow` `docs/design/agent-run-telemetry.md`](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md). This document covers the `art` CLI product design and avoids duplicating the upstream contract.

## 1. Design Principles

1. **Short, memorable command name**: Package and repository are named `agent-run-tracker`; the installed CLI binary is **`art`** (`[[bin]] name = "art"`).
2. **Worktree-isolated state**: Multiple Git worktrees running parallel agents must never collide. Active run context lives inside `<git-dir>/art/active-run.json` (untracked by Git, automatically isolated per worktree).
3. **Human-first terminal output, script-first `--json`**: Every command supports global `--json` for structured machine consumption and `--quiet` for low-noise scripting.
4. **Fail closed on contract violations**: Invalid Run IDs, redaction violations, or schema mismatches abort writes and return a dedicated validation exit code (`2`).

## 2. Global Options & Configuration Precedence

```text
art [--data-repo <PATH>] [--repo <NAME>] [--json] [--quiet] <COMMAND>
```

Configuration resolution order (highest priority first):

1. Explicit CLI flag (`--data-repo`, `--repo`, `--db`)
2. Environment variables (`ART_DATA_REPO`, `ART_REPO`)
3. Active run context (for run-scoped commands like `run link-commit`, `run end`, `ingest`)
4. User configuration file (`ART_CONFIG` env var if set, otherwise `~/.config/art/config.json`)
5. Built-in fallback (`--repo` defaults to `"laneflow"` if unspecified; `validate` defaults to `.`)

`~/.config/art/config.json` schema:

```json
{
  "default_data_repo": "/path/to/laneflow-agent-runs",
  "default_repo": "laneflow",
  "default_db_path": "/path/to/telemetry.db"
}
```

## 3. Worktree Active Run Pointer

`art run start` writes `<git-dir>/art/active-run.json` resolved via `git rev-parse --git-dir`:

- Stores `run_id`, `session_id`, `task_id`, `role`, `harness_id`, `harness_version`, `started_at_ms`, `year_month`, `repo`, and `data_repo`.
- Subsequent commands (`art run status`, `art ingest codex`, `art ingest claude-code`, `art run link-commit`, `art run end`) automatically bind to this active run unless `--run <RUN_ID>` is explicitly passed.
- `art run end` clears the active pointer when ending the active run (ending another run via `--run` leaves the current worktree pointer untouched).

## 4. Command Tree

### Top-Level Setup & Validation

- `art init --data-repo <PATH> [--repo <NAME>] [--db <PATH>]` — writes user defaults to `~/.config/art/config.json` (or `$ART_CONFIG`).
- `art new-id` — generates a contract-compliant `run_<26-char lowercase Crockford Base32 ULID>`.
- `art validate [DATA_REPO]` — validates all JSONL/JSON records under the target data repository for schema compliance, Run ID syntax, redaction rules, and global `ingest_event_id` uniqueness.

### Run Lifecycle (`art run`)

- `art run start --role <ROLE> --harness <ID> --harness-version <VER> [--task <TASK_ID>] [--parent <RUN_ID>] [--session <ID>] [--year-month <YYYY-MM>]`
  - Roles: `implementation`, `review`, `research`, `verification`, `triage`.
  - Records `run_started` (including current `HEAD` as `base_oid` if inside a Git repo) and sets the worktree active run.
- `art run status` — displays the current worktree active run (or `{"active": null}` with `--json`).
- `art run link-commit [--oid <SHA>] [--role primary-author|contributing] [--pr <N>] [--run <RUN_ID>]`
  - Defaults `--oid` to current `HEAD` and `--role` to `primary-author`.
- `art run end --status <STATUS> [--completeness <LEVEL>] [--gap-reason <TEXT>] [--run <RUN_ID>]`
  - Statuses: `succeeded`, `failed`, `cancelled`, `partial`.
  - Completeness: `complete`, `partial`, `estimated`, `missing`.
- `art run list [--task <TASK_ID>] [--status <STATUS>] [--db <PATH>]` — lists historical runs from the derived SQLite index (rebuilt on demand if `--db` is not specified).

### Log Ingestion (`art ingest`)

- `art ingest codex --file <PATH> [--run <RUN_ID>] [--session <ID>] [--producer-id <ID>] [--counter-start <STR>] [--year-month <YYYY-MM>]`
- `art ingest claude-code --file <PATH> [--run <RUN_ID>] [--session <ID>] [--producer-id <ID>] [--year-month <YYYY-MM>]`
- `art ingest antigravity --file <PATH> [--run <RUN_ID>] [--producer-id <ID>] [--from-step <N>] [--to-step <M>] [--since-ms <MS>] [--until-ms <MS>] [--finalize] [--year-month <YYYY-MM>]`
  - `--producer-id` defaults to a fresh opaque `prod_<26-char-ulid>` per `(run_id, adapter, canonical_source_file)`, persisted locally in `producers.json` alongside `config.json` (never written to the public data repo). Multiple distinct log files imported into the same run receive distinct producer IDs, while re-importing the same file automatically reuses its persisted producer ID.
  - Writes are **idempotent and conflict-checked by `ingest_event_id`** at the JSONL layer: events already present in `<run_id>.jsonl` with identical content are skipped (`events_skipped_duplicate`), while a same-key collision with different content fails closed with exit code `2` without mutating disk.
- `art ingest inspect <codex|claude-code|antigravity> --file <PATH>` — dry-run parser and redaction pre-check; prints event/request/tool counts and any redaction violations without writing to disk.

### Synchronization (`art sync`)

- `art sync pr --pr <N> --pr-range <A..B> --main-range <C..D> [--git-repo <PATH>] [--task <TASK_ID>] [--rework-rounds <N>] [--first-review-passed <BOOL>]`
  - Computes two-step `original_oid -> main_oid` mapping and writes `data/v1/repos/<repo>/prs/<thousand-bucket>/pr-<N>.json`.
- `art sync task --issue <N> --task <TASK_ID> [--status closed] [--note <TEXT>]`
  - Records closure metadata for non-PR tasks (e.g., research/review issues) into `data/v1/repos/<repo>/tasks/<thousand-bucket>/task-<N>.json`.
- `art sync rebuild [--db <PATH>]`
  - Deletes and idempotently rebuilds the local SQLite derived cache from JSONL/JSON source files.

### Reporting & Diagnostics (`art report`)

- `art report task <TASK_ID> [--db <PATH>]` — task-level token totals (preserving `n/a` when unknown), model/effort distribution, logical vs. attempt tool counts, cumulative vs. active union tool time, coverage/completeness, and per-run breakdown.
- `art report summary [--db <PATH>]` — cross-task aggregate counts and model/effort request distribution.
- `art report doctor [--db <PATH>]` — lists runs with non-`complete` coverage (`completeness_gaps`) and commit links missing `main_oid` (`unresolved_commits`).

## 5. Exit Code Contract

| Exit Code | Meaning | Typical Causes |
| --- | --- | --- |
| `0` | Success | Command completed cleanly; `validate` found 0 violations |
| `1` | Runtime / I/O / Usage error | Missing config or active run, unreadable file, Git command failure, SQLite I/O error |
| `2` | Contract / Redaction validation failure | `art validate` found violations, invalid `run_id`, forbidden redaction fields/patterns detected |

## 6. Deferred to v0.3

- `art wrap -- <CMD>...`: Automatic subprocess wrapper that starts/ends a run and ingests child harness output on exit.
- `art listen-otel`: Local OTLP/HTTP collector endpoint for real-time streaming from OTel-capable harnesses.
