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

### Codex Desktop

`art ingest codex` also recognizes the native JSONL for `openai/codex/desktop`.
The source is `codex_desktop_jsonl`, version `codex-desktop-0.1`. Check
`ingest codex --help` for ordinal options. The `v0.2.1` release predates this
adapter and can silently accept a Desktop log with zero events.

```sh
art --json ingest inspect codex --file "$log" --from-ordinal "$first" --to-ordinal "$last"
art --json ingest codex --file "$log" --from-ordinal "$first" --to-ordinal "$last"
```

Use one private session file, including its earlier records. Both bounds are
inclusive. Without bounds the entire session is eligible. Save disjoint
ranges for separate Runs. Positions come from strictly increasing `ordinal`
values. If the entire file lacks ordinals, positions start at zero and count
nonblank records. Never truncate or renumber that file. Preview and import
show the first and last positions in the log, `gap_reasons`, `pending_tools`
and `incomplete_tail`. A blank input or an unfinished turn can yield zero
events. An unrecognized nonempty log or a mixture of CLI and Desktop records
fails before writes.

| Native evidence | Stored data |
| --- | --- |
| `turn_context` | Configured effort and the fallback model for the matching turn. Requested and reported effort and request latency remain `null`. |
| `token_usage_record` | One request delta per distinct response. Prefer its explicit model. A bare `gpt-*` model gains the `openai/` prefix in `model_id`. Input includes cache reads and writes. Output includes reasoning. Only input and output contribute to total tokens. |
| `event_msg` with `type = token_count` | A cumulative reading of `info.total_token_usage`. The part attributable to the admitted intervals contributes to the Run usage projection. |
| `response_item` | `function_call` and `custom_tool_call` pair with their corresponding outputs by `call_id`, even out of order. The call position selects the tool. Its result may arrive beyond the upper bound. |
| `response_item` with `type = web_search_call` | A search is associated with its native item ID when present. A record without an ID is counted by position. The search action stays private. Its start time is unknown. |
| `event_msg` with `type = mcp_tool_call_end` | Structured completion evidence for the matching function call. `Err` and `Ok` with `isError = true` indicate failure. Details of the result stay private. |
| Other known native tool calls | Local shell, tool search and image generation are counted with the `unsupported_tool_type` gap. Their outcome stays unknown. |

The adapter reads the prefix and later evidence before projecting the
selected interval. Cumulative readings and distinct responses are tracked
separately for all five token fields. When a later reading accounts for
overlapping responses, the adapter can attribute only the remaining growth.
An exact cumulative reading can establish a boundary for later increments.
The session counter spans model changes.

Repeated response records provide evidence for one request at its first
occurrence. That occurrence supplies the fallback context. Later copies can
complete the attribution with explicit model or turn metadata.
Conflicting explicit metadata fails import. A compatible later refinement
updates the request's model and effort in SQLite independently of replay order.
Calls and terminal results are joined before applying the selected call range,
including results that precede their calls in the log.

In a fresh session, a field disclosed later can still use the session's zero
at the start of the log. When a cumulative increase may belong on either side
of a cut, both slices withhold the affected total and keep their independently
observed responses and confirmed cumulative increments. A cache or reasoning
lower bound also establishes a lower bound for its parent field. The parent
uses the largest applicable bound. A summary with an `incomplete_*_tokens`
gap reports its value for that field as an observed lower bound. Each response
contributes its own parent lower bounds before summation. A full interval between
readings retains confirmed input and output growth even with incomplete
responses, after accounting for the response lower bounds already counted.
A reading can catch up to an earlier response after an intervening snapshot.
When an omitted field could explain the growth, a slice must cover that
response as well as the measured interval to claim the full lower bound.
A disclosed parent bounds its omitted subset, so a slice can still credit
growth beyond the possible overlap. The adapter pools the measured growth
across admitted intervals and deducts each possible response overlap once.
A resumed source flags `missing_initial_baseline` where applicable and uses
the same calculation for its shared overlap budget.

On `ambiguous_usage_overlap`, retry with sufficient cumulative evidence and
bounds that contain the affected usage interval. Malformed input and invalid
usage still fail validation. A usable tool-only range can be imported even
when earlier usage has ambiguous coverage. Before appending, the import also
checks usage from the same private source across Runs of the target repository.
The local producer registry associates the source with its default and
explicit producer IDs. If later evidence invalidates a published summary or
the import would count the same usage again, ART rejects the append before
changing any Run record. Preview checks the source evidence. Import also
checks the published records under the repository's Desktop import lock. It
reprojects an earlier Run's original ranges with the new evidence and verifies
that each published exact value still holds and each published lower bound
is still supported. This includes admissions whose entire usage comes from
individual responses. A new summary with only coverage gaps invalidates
previously known request-count coverage. With no prior usage or request-count
claim to invalidate, independent tool records can still be imported.
A response claims one request in its source and Run even when its input and
output token counts are zero. A tool's source and call position identify its
owning Run. The import verifies published counters and response measurements
when a subsequent Run selects only tools as well.

For a given Run and producer, each import joins its selected range with the
ranges previously admitted to that Run. A `desktop_usage` record with
`update = "delta"` appends newly admitted ranges and counter measurements.
Measurements retain the source snapshot position and token field as responses
arrive and attribution is recomputed. Zero increases and initial readings
preserve evidence for later imports. A measured flat slice can report zero
observed usage. Earlier attributed credits can be
verified against their original measurement intervals. Records without
`update` supply a full snapshot of admitted ranges and credits. Each revision
includes the net usage and coverage for the resulting union. SQLite
rebuilds use the highest revision for reported usage independently of event
order. This also clears temporary gaps when later evidence explains the entire
snapshot interval. Replaying the same evidence and selection reuses the same
revision. Preview uses the supplied slice, while import can also use the target
Run's earlier admissions.

A Run that declares missing usage or response records leaves task-wide coverage
incomplete. The report preserves observed usage and request counts from recorded
Runs. Timing and tool status gaps preserve independently known token totals.

Keep the same lower bound, source and producer on retries. An unfinished last
JSON line or pending tool can be completed by replaying the growing log.
A tool with a join key stays pending if its output has no structured outcome.
Use `--finalize` on both commands after the log stops growing. Missing
outcomes then produce partial records. A truncated JSON line fails finalized
imports.

Only structured result outcomes can establish tool status. The text of a
result and the call's generation status cannot establish success. Tool
updates at the same native identity count once. A structured outcome
survives a result with no outcome. Conflicting terminal evidence aborts both
preview and import, including results after the bound.
Unknown outcomes use `status = unknown` and appear in `report doctor`. **Upgrade
dataset validators before sharing these records.** The public event JSON Schema
also needs the `desktop_usage` event type and nullable `recorded_at_ms` for
events without a source timestamp. Earlier v1 readers reject this event type
and the unknown tool status. Existing v1 records remain readable.

Native IDs are used locally for correlation. Public event identity uses the
source, ART producer and ordinal. Keep ART's generated Session and producer
IDs. Session metadata, account details, messages, call arguments and result
bodies are excluded. Source parse errors omit the raw input and filename.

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
