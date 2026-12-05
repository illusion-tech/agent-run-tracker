# Harness Adapter Guide

Versioned adapters translate raw harness logs or telemetry streams into normalized, redacted `schema_version = 1` `EventEnvelope` records.

## 1. Existing Adapters

### 1.1 `codex_cli_jsonl` (`src/adapters/codex.rs`, `adapter_version = "codex-jsonl-0.2"`)

Parses Codex CLI JSONL event logs (`turn.started`, `turn.completed`, `item.started`, `item.completed`).

- **Cumulative token snapshots**: `turn.completed` emits session-cumulative usage, so the adapter marks `metric_mode = cumulative_snapshot`, `scope = session_total`, and attaches a full `CounterStreamKey` scoped by `(source, producer_instance_id, session_id, model, counter_start_time)`.
- **Entity ID reuse across restarts**: Codex reuses `item.id` (e.g., `item_0`) across `item.started`/`item.completed` and resets numbering on process restart.
  - `ingest_event_id` is anchored to `(source, producer_instance_id, byte_offset)`—strictly decoupled from `native_item_id`. A CRLF line ending counts as one byte, so an LF log and its CRLF copy get the same offsets.
  - `request_id` and `tool_call_id` are prefixed with `{run_id}:` to prevent primary key collisions across runs sharing a `producer_instance_id`.
- **Token mapping**:
  - `input_tokens` = `usage.input_tokens` (already includes cached tokens in Codex)
  - `cache_read_input_tokens` = `usage.cached_input_tokens`
  - `output_tokens` = `usage.output_tokens`
  - `reasoning_output_tokens` = `usage.reasoning_output_tokens`

### 1.2 Claude Code (`src/adapters/claude_code.rs`, `adapter_version = "claude-code-0.2"`)

Parses flat OTel / SDK records (`claude_code_otel`) and CLI stream JSONL
(`claude_code_stream_json`). The latter can include a final `result.modelUsage`
summary for the run tree. Keep summaries separate from individual requests.

- **Input token normalization**: Claude Code reports `uncached_input_tokens` excluding cache read/creation. The adapter normalizes:
  `input_tokens = uncached_input_tokens + cache_read_input_tokens + cache_creation_input_tokens`
  (preserving `None` if all three are `None`).
- **Parallel tool-call deduplication**: Preserves `native_message_id` from `message_id` so the storage layer deduplicates token usage across parallel tool calls sharing one assistant message.
- **Subagent scope isolation**: Maps `includes_subagents = true` to `scope = run_tree` and `false` to `scope = run_self`, allowing `TelemetryDb::task_summary` to enforce mutual exclusion.
- Reported SDK estimates use `cost_basis = sdk_estimated`. Actual bills must stay private.
- **Native identity**: Events keep the native event UUID or `toolu_…` ID in `native_event_id`. The storage layer deduplicates them within a run by `(source, event kind, native_event_id)`, adding `model_id` only for per-model `result` summaries, so importing the same log from another path, with another producer or after cutting its head adds nothing. OTel cumulative snapshots in a head-cut log continue the existing counter stream from the overlapping snapshot. `request_id` uses the native event ID when present (per model for `result` summaries) instead of the stream position.

### 1.3 `antigravity_transcript` (`src/adapters/antigravity.rs`, `adapter_version = "antigravity-transcript-0.1"`)

Parses Google Antigravity Desktop / CLI / IDE local JSONL transcripts (`<app-data-dir>/brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl` or `transcript.jsonl`).

- **Input token normalization**: `PLANNER_RESPONSE.input_tokens` represents uncached fresh input tokens (excluding `cache_read_tokens`). The adapter computes `input_tokens = uncached_input + cache_read_tokens + cache_write_tokens` only when `uncached_input` is present (never promoting `cache_read_tokens` into a complete `input_tokens` total when `input_tokens` is missing), preserves `None` for unsplit fields (`cache_write_input_tokens`, `reasoning_output_tokens`), and marks `completeness = partial` (`gap_reason = "missing_usage"`) whenever either `input_tokens` or `output_tokens` is unknown.
- **Model & effort normalization**: Splits known effort suffixes (e.g., `gemini-4-neon-medium` -> `model_id = "google/gemini-4-neon"`, `requested_effort = "medium"`) and tracks `<USER_SETTINGS_CHANGE>...</USER_SETTINGS_CHANGE>` blocks (outside `<USER_REQUEST>`) in `USER_INPUT` for `configured_effort` while preserving decimal version numbers (e.g., `Gemini 2.5 Pro (High)`); `reported_effort` remains `None`.
- **Second-level approximate request latency**: For `PLANNER_RESPONSE` turns with `tool_calls`, derives `ended_at_ms` and `request_latency_ms` from the earliest paired `GENERIC` step start timestamp. Final text-only turns without `tool_calls` leave `ended_at_ms` / `request_latency_ms` as `None` and mark `completeness = partial` (`gap_reason = "missing_response_end_timestamp"`).
- **In-flight tail deferral & `--finalize`**: While a transcript is still growing, a trailing `PLANNER_RESPONSE` with missing `GENERIC` tool results is deferred rather than written as an immutable `dangling_tool` (preventing content conflicts or tool double-counting on subsequent re-imports). Pass `--finalize` only when the session has ended/aborted and no further log lines will be appended.
- **Tool calls & `ui_status`**: Pairs `PLANNER_RESPONSE.tool_calls` positionally with following `GENERIC` steps, extracts `Created At` / `Completed At` timestamps and exit status while discarding all content/args, and retains UI status tools (`update_focus`, `update_steps`) under `tool_category = "ui_status"`.
- **Scope & long-session slicing**: Each transcript covers a single conversation (`metric_mode = delta`, `scope = run_self`; subagents write separate transcripts). `--from-step`, `--to-step`, `--since-ms`, and `--until-ms` select `PLANNER_RESPONSE` request groups (including all paired tool calls of matched requests) while preserving earlier `configured_effort` state.
- **Stable event identity**: Anchors `ingest_event_id` to `(SOURCE_NAME, producer_instance_id, step_index)` and leaves `native_message_id = None` so re-imports are idempotent and multi-source imports into the same run never collide on identical step numbers.

## 2. Adding a New Harness Adapter

Use the following checklist when implementing another adapter.

1. **Create `src/adapters/<harness>.rs`** with explicit constants:
   - `SOURCE_NAME`: stable snake_case identifier (e.g., `"gemini_cli_jsonl"`).
   - `ADAPTER_VERSION`: semver-like string (e.g., `"gemini-cli-0.1"`), bumped whenever mapping semantics change.
2. **Choose `ingest_event_id` carefully**:
   - If the upstream format provides a genuinely globally unique event ID, use it and also set `native_event_id`. The storage layer then deduplicates the event within a run independently of the producer. Keep such events' content free of stream positions other than in derived IDs (`ingest_event_id`, `request_id`, `tool_call_id`), which are ignored when comparing native duplicates.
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
