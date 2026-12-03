# Harness Adapter Guide

Versioned adapters translate raw harness logs or telemetry streams into normalized, redacted `schema_version = 1` `EventEnvelope` records.

## 1. Existing Adapters

### 1.1 `codex_cli_jsonl` (`src/adapters/codex.rs`, `adapter_version = "codex-jsonl-0.1"`)

Parses Codex CLI JSONL event logs (`turn.started`, `turn.completed`, `item.started`, `item.completed`).

- **Cumulative token snapshots**: `turn.completed` emits session-cumulative usage, so the adapter marks `metric_mode = cumulative_snapshot`, `scope = session_total`, and attaches a full `CounterStreamKey` scoped by `(source, producer_instance_id, session_id, model, counter_start_time)`.
- **Entity ID reuse across restarts**: Codex reuses `item.id` (e.g., `item_0`) across `item.started`/`item.completed` and resets numbering on process restart.
  - `ingest_event_id` is anchored to `(source, producer_instance_id, byte_offset)`—strictly decoupled from `native_item_id`.
  - `request_id` and `tool_call_id` are prefixed with `{run_id}:` to prevent primary key collisions across runs sharing a `producer_instance_id`.
- **Token mapping**:
  - `input_tokens` = `usage.input_tokens` (already includes cached tokens in Codex)
  - `cache_read_input_tokens` = `usage.cached_input_tokens`
  - `output_tokens` = `usage.output_tokens`
  - `reasoning_output_tokens` = `usage.reasoning_output_tokens`

### 1.2 `claude_code_otel` (`src/adapters/claude_code.rs`, `adapter_version = "claude-code-0.1"`)

Parses Claude Code OTel / Agent SDK JSONL records.

- **Input token normalization**: Claude Code reports `uncached_input_tokens` excluding cache read/creation. The adapter normalizes:
  `input_tokens = uncached_input_tokens + cache_read_input_tokens + cache_creation_input_tokens`
  (preserving `None` if all three are `None`).
- **Parallel tool-call deduplication**: Preserves `native_message_id` from `message_id` so the storage layer deduplicates token usage across parallel tool calls sharing one assistant message.
- **Subagent scope isolation**: Maps `includes_subagents = true` to `scope = run_tree` and `false` to `scope = run_self`, allowing `TelemetryDb::task_summary` to enforce mutual exclusion.
- **Cost basis**: Only records `estimated_cost_usd` with `cost_basis = list_price_estimated` (never `billed_actual`).

## 2. Adding a New Harness Adapter

When implementing an adapter for a new harness (e.g., Antigravity, Cursor, Gemini CLI, OpenCode):

1. **Create `src/adapters/<harness>.rs`** with explicit constants:
   - `SOURCE_NAME`: stable snake_case identifier (e.g., `"gemini_cli_jsonl"`).
   - `ADAPTER_VERSION`: semver-like string (e.g., `"gemini-cli-0.1"`), bumped whenever mapping semantics change.
2. **Choose `ingest_event_id` carefully**:
   - If the upstream format provides a genuinely globally unique event ID, use it.
   - Otherwise, anchor `ingest_event_id` to `(SOURCE_NAME, producer_instance_id, byte_offset_or_seq)` so re-importing the exact same log file is idempotent while a restarted process with a new `producer_instance_id` never collides.
3. **Prefix entity primary keys**: Always prefix `request_id` and `tool_call_id` with `{run_id}:`.
4. **Normalize token subsets**:
   - Enforce `cache_read_input_tokens <= input_tokens`, `cache_write_input_tokens <= input_tokens`, and `reasoning_output_tokens <= output_tokens`.
   - Never substitute `0` for unknown/missing metrics—leave them `None`.
5. **Declare accurate `MetricMode` and `MetricScope`**:
   - Use `MetricMode::Delta` for per-request deltas and `MetricMode::CumulativeSnapshot` (with a complete `CounterStreamKey`) for running totals.
   - Distinguish `MetricScope::RunSelf` vs. `MetricScope::RunTree` if the harness spawns subagents.
6. **Strip all sensitive content at parse time**: Never emit prompts, message text, tool arguments, stdout/stderr, absolute paths, secrets, or `billed_actual` costs—`check_public_redaction` will reject them.
7. **Wire into CLI & Tests**:
   - Add the variant to `IngestCommand` and `CliAdapterKind` in `src/main.rs` (supporting both `art ingest <harness>` and `art ingest inspect <harness>`).
   - Add invariant tests in `tests/invariants.rs` covering idempotent re-import, token subset invariants, and redaction compliance.
