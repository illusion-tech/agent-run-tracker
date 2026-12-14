# `minimax_code_session_jsonl` (`src/adapters/mcode.rs`, `adapter_version = "minimax-code-session-0.3"`)
Parses MiniMax Code (MCode) local session logs: the `messages.jsonl` of a
session directory `<data-dir>/v2/sessions/<YYYY>/<MM>/<DD>/<timestamp>-session_<id>/`,
one JSON message per line, together with the sibling `manifest.json` that
names the session.

For `minimax/minimax-code/desktop`, [session lookup](../cli-design.md#locating-a-session)
checks every candidate manifest under the authorized `v2/sessions` root.
Only a unique exact `sessionId` permits reading the adjacent `messages.jsonl`.
Manifest paths are ignored. A caller-supplied ID cannot replace a missing
or unreadable manifest during lookup.

- **Requests**: an `assistant` message is one model reply, with
  `message.model` and `message.usage`. `message.timestamp` is the moment the
  assistant message object was created, which is when the request left: upstream
  sets it before sending the model request and never rewrites it on completion.
  The log therefore holds no reply-completion time, so `started_at_ms` is that
  timestamp while `ended_at_ms` and `request_latency_ms` stay `null` and every
  request carries the `missing_request_end` gap. A completion time is never
  back-derived from neighbouring messages.
- **Terminal state**: `stop` and `toolUse` are successes, `error` records as
  `failed`, `aborted` as `aborted`, and a missing or unknown `stopReason`
  records as `incomplete` with the `unknown_stop_reason` gap.
- **Interrupted replies**: a reply that was cancelled or cut off may keep the
  metering received before the interruption, and usage can still arrive after
  the reply ID, so what the log holds may be the initial all-zero metering.
  A reply whose `stopReason` is not `stop` or `toolUse` is therefore not a
  success, and no exact usage field is published at all: what the record states
  at least goes to `observed_usage` as a lower bound, never as an exact value,
  with the `interrupted_usage_unknown` gap.
- **Token mapping**: `usage.input` is the fresh input that missed the cache
  and does not overlap `usage.cacheRead` or `usage.cacheWrite`, so
  `input_tokens = usage.input + usage.cacheRead + usage.cacheWrite`, with
  `uncached_input_tokens = usage.input`,
  `cache_read_input_tokens = usage.cacheRead` and
  `cache_write_input_tokens = usage.cacheWrite`. The total stays `null` when
  one of the three parts is missing; nothing is guessed. The source declares
  `Input::Partition`, so the projection derives the total from the three
  parts and re-checks it against them.
  `usage.totalTokens` is the upstream's own total (input plus output plus
  cache reads); it stays in `raw_usage` as a raw number.
  `reasoning_output_tokens` stays `null`: the log holds thinking text but no
  thinking token count.
- **Cost**: MCode is a subscription and `usage.cost` is always zero, which is
  neither a private bill nor a public estimate, so `cost_usd` and
  `cost_basis` stay `null` and `raw_usage` holds numbers only.
- **Model and effort**: `raw_model_id` keeps `message.model` as written (for
  example `MiniMax-M4`); no provider prefix, no rewriting. The log has no
  effort field, so all three effort levels stay `null`.
- **Tool calls**: the `toolCall` entries of an assistant message announce the
  calls, and the matching `toolResult` message gives the outcome
  (`isError`) and the result time. The log never states when a call was really
  issued: taking the request creation time for the announcement would count the
  model's generation time as tool time. `started_at_ms` is therefore always
  `null`, `ended_at_ms` is the result time, and the record carries the
  `tool_announcement_time_unknown` gap. An MCode source publishes **no tool
  duration at all**, so it adds nothing to `tool_cumulative_time_ms` or
  `tool_active_time_ms`; the unified rule stays the arithmetic sum of the
  top-level tool durations for the cumulative time and the union of the
  intervals for the active time. `attempt_count` is `1`: the log states no
  retry.
- **Orchestration child calls**: `toolResult.details.ptc.child_calls[]`
  records the calls a parent tool made. A child links to its parent through
  `parent_tool_call_id` and counts as its child, so it never inflates the
  tool time or the logical call count. A child call has no timestamp of its
  own: it keeps `started_at_ms` and `ended_at_ms` as `null`.
- **Identity**: `ingest_event_id` is anchored to the upstream ID that survives
  a rewrite of the history: a request by its `responseId`, a tool by its
  `toolCallId` — announced or not, a truncated copy therefore cannot count it
  twice — and a child call by its own `child_tool_call_id`, or by the parent
  call ID and its index when it has none. Neither the session anchor nor the
  `message_id` that carries a record takes part: a compaction rebuild
  regenerates message IDs, and a fork or sidechat inherits the parent's history
  under its own session ID. A record that publishes a request must carry a
  `responseId`: a missing one fails with `missing_response_id`, and the same
  `responseId` twice fails with `duplicate_response_id`. A `message_id` written
  twice is one record written twice when the content is identical (the later one
  is ignored); content that differs fails with `duplicate_message_id`. Records
  publish no `source_anchor` and no `native_message_id`, so inherited history
  is the same record as the parent's instead of a second one; `--source-anchor`
  still fails when it contradicts the session `manifest.json`.
- **Native IDs**: a request publishes its upstream `responseId` as
  `native_event_id`; a tool publishes its own call ID in `native_event_id` and
  `native_item_id`.
- **Records that publish nothing**: the format is judged by the shape of a
  record, not by its role: every record has `message_id`, `turn_id` and
  `message`, and a compaction summary adds `history_artifact`. The role only
  dispatches: `assistant` gives the requests and the tool announcements,
  `toolResult` the results, while `user`, `custom` and `compactionSummary`
  publish no record at all.
- **The upstream total**: `usage.totalTokens` is the upstream's own total
  (input plus output plus cache reads); it stays in `raw_usage` as a raw
  number and is cross-checked against the three parts. With no cache write
  the identity must hold, else the import fails with
  `mcode_usage_semantics_mismatch`; with a cache write (or an unknown one)
  the identity cannot hold, the check is skipped and the request carries the
  `upstream_total_unverifiable` gap.
- **Duplicate call IDs**: the same tool call ID announced twice or given two
  results cannot be told apart, so the import fails
  (`duplicate_tool_call_announcement`, `duplicate_tool_result`).
- **Ranges**: `--since-ms` and `--until-ms` select requests by their
  **creation time** (`message.timestamp`), both inclusive. The tool calls a
  selected request announced, and the child calls of their results, belong to
  it even when the result time lies beyond the upper bound.
- **In-flight tail and `--finalize`**: a call that was announced but has no
  result yet stays pending while the session may still grow, so that a replay
  never changes an already published record. `--finalize` publishes it with
  `status = unknown`. Preview and import report `pending_tools`. The line the
  runtime is still writing has no newline and is not valid JSON: the import
  stops before it and reports `incomplete_tail`; `--finalize` states that the
  log has stopped growing, so such a line is an error there. Any other
  malformed line fails with the offset of the line.
- **Coverage**: the session log records every model reply of that session, not
  every API call of the process: a Run that holds its requests has the
  coverage gap `transcript_unrecorded_calls`, so the Run's exact totals stay
  unknown and only its observed lower bounds are reported.

Content, thinking, tool arguments, the local paths in `details`, command
arguments, stdout and stderr never reach a record.

## Range import

[Preview](../cli-design.md#preview-identity-and-selection) reports the
earliest and latest selected assistant message timestamps in
`range.first_request_at_ms` and `range.last_request_at_ms`. A later tool
result cannot extend them. The raw name in `identity.observed_models` comes
from `message.model` (for example, `MiniMax-M4` maps to
`minimax/MiniMax-M4`). The `api` field identifies the protocol. Neither it
nor the manifest's schema version identifies the engine, so
`identity.harness_version` is null.

`art ingest mcode` and `art ingest inspect mcode` take the bounds of
[Range import](ranges.md) and select by the **creation time** of a request:
`message.timestamp` is set when the assistant message object is created,
which is when the request left, and upstream never rewrites it on
completion. The log holds no reply-completion time, so a window drawn
around a reply selects nothing.

- **Unit**: a range selects whole requests. A request takes with it the tool
  calls its assistant message announced and the child calls of their
  results, with their results; the result of a selected tool may lie beyond
  the upper bound and still belongs to it.
- **Start point**: a unit's start point is the creation time of its
  assistant message. A ranged import fails before writes with
  `missing_range_timestamp` when a request has no timestamp.
- **Identity and ranges**: identities are anchored to the upstream stable
  IDs (above), so a range imported again, or a log that grew between two
  imports, keeps the identity of the records it already published and
  stays idempotent.
