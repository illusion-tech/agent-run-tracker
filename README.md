# agent-run-tracker

Trustworthy CLI for collecting, deduplicating, redacting, and summarizing AI coding agent runs across Git repositories.

Implements the frozen contract defined in [`illusion-tech/laneflow` `docs/design/agent-run-telemetry.md`](https://github.com/illusion-tech/laneflow/blob/main/docs/design/agent-run-telemetry.md) (`schema_version = 1`).

## Capabilities (v0.1 Prototype)

- **Stable Run ID (`run_<26-char lowercase Crockford Base32 ULID>`)**: strictly enforces the 128-bit upper bound (`0`–`7` leading character) and 48-bit millisecond timestamp + 80-bit CSPRNG layout.
- **Versioned Harness Adapters**:
  - `codex_cli_jsonl` (`codex-jsonl-0.1`): handles cumulative `turn.completed` snapshots via full `CounterStreamKey` baseline diffing and separates entity `item_0` lifecycles from persisted `ingest_event_id`.
  - `claude_code_otel` (`claude-code-0.1`): normalizes `input_tokens = uncached + cache_read + cache_creation`, deduplicates parallel tool calls sharing `native_message_id`, and keeps `run_self` and `run_tree` mutually exclusive.
- **Deterministic Rebase SHA Backfill**: two-step `original_oid -> main_oid` mapping from the final queued PR head commit sequence; updates both `primary_author` and `contributing` links and fails closed on ambiguity/squash.
- **Public Dataset Redaction & Validation**: rejects prompts, shell args, absolute paths, secrets, and `billed_actual` costs before writing to a public JSONL repository; SQLite (`telemetry.db`) is strictly a local derived cache rebuildable from JSONL.

## Usage

```bash
# Generate a contract-compliant Run ID
cargo run -- new-id

# Validate a public JSONL data repository
cargo run -- validate /path/to/laneflow-agent-runs

# Rebuild derived SQLite and print Task summary
cargo run -- report /path/to/laneflow-agent-runs/data/v1/repos/laneflow gh:illusion-tech/laneflow#1682
```

## License

Licensed under the [Apache License, Version 2.0](LICENSE).
