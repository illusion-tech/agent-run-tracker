# agent-run-tracker (`art`)

Trustworthy CLI (`art`) for collecting, deduplicating, redacting, and summarizing AI coding agent runs across Git repositories.

Implements the frozen contract defined in [`illusion-tech/laneflow` `docs/design/agent-run-telemetry.md`](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md) (`schema_version = 1`).

## Capabilities (v0.2)

- **Short, ergonomic CLI (`art`)**: worktree-scoped active run state in `<git-dir>/art/active-run.json`, user defaults in `~/.config/art/config.json` (overridable via `ART_CONFIG`, `ART_DATA_REPO`, `ART_REPO`, or global `--data-repo` / `--repo`), structured `--json` output, `--quiet` mode, and semantic exit codes (`0` ok, `1` runtime error, `2` contract/redaction validation failure).
- **Stable Run ID (`run_<26-char lowercase Crockford Base32 ULID>`)**: strictly enforces the 128-bit upper bound (`0`–`7` leading character) and 48-bit millisecond timestamp + 80-bit CSPRNG layout.
- **Versioned Harness Adapters**:
  - `codex_cli_jsonl` (`codex-jsonl-0.2`): handles cumulative `turn.completed` snapshots via full `CounterStreamKey` baseline diffing (persisted across restarts in SQLite `counter_stream_baselines`) and separates entity `item_0` lifecycles from persisted `ingest_event_id`.
  - `claude_code_otel` / `claude_code_stream_json` (`claude-code-0.2`): normalizes `input_tokens = uncached + cache_read + cache_creation`, deduplicates parallel tool calls sharing `native_message_id`, and keeps `run_self` and `run_tree` mutually exclusive.
  - `antigravity_transcript` (`antigravity-transcript-0.1`): parses Antigravity local `transcript_full.jsonl` / `transcript.jsonl`, normalizes `input_tokens = uncached + cache_read`, splits canonical `model_id` & `effort`, approximates second-level request latency from paired tool starts, preserves `ui_status` tools, and supports step/time range slicing.
- **Deterministic Rebase SHA Backfill**: two-step `original_oid -> main_oid` mapping from the final queued PR head commit sequence; updates both `primary_author` and `contributing` links and fails closed on ambiguity/squash.
- **Public Dataset Redaction & Validation**: rejects prompts, shell args, absolute paths, secrets, and `billed_actual` costs before writing to a public JSONL repository; SQLite (`telemetry.db`) is strictly a local derived cache rebuildable idempotently from JSONL.

## Command Tree

```text
art [--data-repo <PATH>] [--repo <NAME>] [--json] [--quiet] <COMMAND>

  init                     Write default data_repo / repo / db cache path to user config
  new-id                   Generate a contract-compliant Run ID (run_<ulid>)
  run
    start                  Start a run, write run_started JSONL, set worktree active run
    status                 Show the active run bound to the current Git worktree
    link-commit            Link a Git commit OID (default: HEAD) to the active/specified run
    end                    Record run_ended JSONL and clear the worktree active run
    list                   List runs (filterable by --task / --status)
  ingest
    codex                  Import Codex CLI JSONL log into the active/specified run
    claude-code            Import Claude Code JSONL log into the active/specified run
    antigravity            Import Antigravity transcript JSONL into the active/specified run
    inspect                Dry-run parse & redaction check without writing to disk
  sync
    pr                     Backfill PR -> main SHA mapping into prs/<bucket>/pr-<n>.json
    task                   Record no-PR task closure state into tasks/<bucket>/task-<n>.json
    rebuild                Rebuild local SQLite derived cache from JSONL source of truth
  report
    task <TASK_ID>         Task-level token, effort, tool-time, coverage & run breakdown
    summary                Global cross-task summary and model/effort distribution
    doctor                 Diagnose completeness gaps and unresolved main commits
  validate [DATA_REPO]     Validate JSONL schema, redaction rules, and ingest_event_id uniqueness
```

## Quick Start

```bash
# Install the `art` binary from a local checkout
cargo install --path .

# Configure defaults once
art init --data-repo /path/to/laneflow-agent-runs --repo laneflow

# Typical run lifecycle inside a Git worktree
art run start --task gh:illusion-tech/laneflow#1683 --role implementation --harness openai/codex/cli --harness-version 0.1.0
art ingest inspect codex --file /path/to/codex.jsonl
art ingest codex --file /path/to/codex.jsonl
art run link-commit
art run end --status succeeded

# Sync PR & inspect reports
art sync pr --pr 1686 --pr-range main..feat/1683 --main-range main~1..main --task gh:illusion-tech/laneflow#1683
art report task gh:illusion-tech/laneflow#1683
art report doctor
art validate
```

## Documentation

- [CLI Design (`docs/cli-design.md`)](docs/cli-design.md) — command tree, config precedence, worktree active-run state, `--json` & exit code contracts, v0.3 roadmap.
- [Architecture & Data Flow (`docs/architecture.md`)](docs/architecture.md) — JSONL source-of-truth vs. derived SQLite cache, `counter_stream_baselines` persistence, redaction gate, and rebase SHA backfill.
- [Harness Adapter Guide (`docs/adapters.md`)](docs/adapters.md) — `codex_cli_jsonl` & `claude_code_otel` mappings, deduplication pitfalls, and checklist for adding new harnesses.
- [Upstream Telemetry Contract (`schema_version = 1`)](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md) — normative event schema and redaction redlines maintained in `illusion-tech/laneflow`.

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
