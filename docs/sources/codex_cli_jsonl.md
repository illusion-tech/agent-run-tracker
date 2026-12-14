# `codex_cli_jsonl` (`src/adapters/codex.rs`, `adapter_version = "codex-jsonl-0.3"`)
Parses Codex CLI JSONL event logs (`turn.started`, `turn.completed`, `item.started`, `item.completed`).

[Preview](../cli-design.md#preview-identity-and-selection) counts
`turn.completed` models for the whole execution. There is no supported
range selector or engine version field in this format.

- **Cumulative token snapshots**: `turn.completed` emits session-cumulative usage, so the adapter marks `metric_mode = cumulative_snapshot`, `scope = session_total`, and attaches a full `CounterStreamKey` scoped by `(source, source_anchor, counter_start_time)`. A thread keeps one counter across model and reasoning-effort changes, so the key carries no model or effort dimension; each request still records its own model. The upstream thread owns the counter; the Run and ART session are attribution only, so one counter spans Runs and worktrees.
- **Entity ID reuse across restarts**: Codex reuses `item.id` (e.g., `item_0`) across `item.started`/`item.completed` and resets numbering on process restart.
  - `ingest_event_id` is anchored to `(source, source_anchor, execution, logical_record_ordinal)`—strictly decoupled from `native_item_id`. The anchor comes from `thread.started.thread_id`; a log without it needs `--source-anchor`.
  - One thread can hold several executions (`exec`, then `exec resume`), and each stdout log counts records from 0. Stdout names no execution, so every import needs `--execution-id`: one stable value per execution output, reused when that output is replayed or copied. Only its digest is published.
  - `request_id` and `tool_call_id` are `{run_id}:` plus the record key, so they use the same anchor, execution and ordinal.
- **Token mapping**:
  - `input_tokens` = `usage.input_tokens` (already includes cached tokens in Codex)
  - `cache_read_input_tokens` = `usage.cached_input_tokens`
  - `output_tokens` = `usage.output_tokens`
  - `reasoning_output_tokens` = `usage.reasoning_output_tokens`
