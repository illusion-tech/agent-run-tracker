# `minimax_code_session_jsonl` (`src/adapters/mcode.rs`, `adapter_version = "minimax-code-session-0.3"`)

[Source index](../adapters.md#sources) · [Collection steps](../../skills/agent-run-tracker/references/sources/minimax_code_session_jsonl.md) · [Identity](identity.md) · [Range rules](ranges.md)

**MiniMax Code** · One session manifest and its messages, bounded by time. The reader distinguishes owned requests from inherited messages. Usage remains a lower bound.

Reads the session log of MiniMax Code (MCode): the `messages.jsonl` of a session
directory `<data-dir>/v2/sessions/<YYYY>/<MM>/<DD>/<timestamp>-session_<id>/`,
one JSON message per line. The sibling `manifest.json` names the session.

## Session

- **Lookup.** For `minimax/minimax-code/desktop`,
  [session lookup](../cli/discovery.md#locating-a-session) checks every candidate
  manifest under the authorized `v2/sessions` root. Only a unique manifest with
  the exact `sessionId` permits reading the adjacent `messages.jsonl`. Paths in
  a manifest are ignored. An ID from the caller cannot replace a missing or
  unreadable manifest.
- **Import by file.** `--source-anchor` is optional. It fails with
  `source_anchor_mismatch` when it contradicts the manifest.
- **What is published.** Records have no `source_anchor`, because the session
  takes no part in the [identity](#identity).

## Recognition

A record belongs to the source by its shape, not by its role. Its only keys are
`message_id`, `turn_id`, `message` and, for a compaction summary,
`history_artifact`, and `message` is an object with a text `role`.

| Role | Records |
| --- | --- |
| `assistant` | One request, and the announcements of its tool calls |
| `toolResult` | The result of a tool call, and its child calls |
| Any other role, such as `user`, `custom` and `compactionSummary` | None |

| Code | Cause |
| --- | --- |
| `unsupported_mcode_log` | No record has this shape |
| `mixed_mcode_records` | Some records have this shape, and others do not |
| `missing_message_id` | An `assistant` or `toolResult` record has no `message_id` |
| `duplicate_message_id` | Two records have the same `message_id` and different content; identical copies count once |
| `missing_response_id` | An assistant message has no `responseId` |
| `duplicate_response_id` | Two assistant messages have the same `responseId` |
| `duplicate_tool_call_announcement`, `duplicate_tool_result` | One tool call ID is announced twice or has two results, which cannot be told apart |

Every refusal happens before any write. Any malformed line fails with its
offset, except an [unfinished last line](#pending-tools-and-the-last-line).

## Mapping

### Requests

An assistant message is one model reply.

| Evidence | Field |
| --- | --- |
| `responseId` | `native_event_id`; there is no `native_message_id` |
| `message.model` | `raw_model_id` as written, such as `MiniMax-M4`, or `unknown` when it is absent |
| `message.timestamp` | `started_at_ms` |

- **Times.** Upstream sets `message.timestamp` when it creates the assistant
  message, before it sends the model request, and never rewrites it. The log
  therefore has no completion time. `ended_at_ms` and `request_latency_ms` stay
  null, and every request has the gap `missing_request_end`. A completion time
  is never derived from neighbouring messages. A request without a timestamp
  also has the gap `missing_timestamp`.
- **Effort.** The log has no effort field, so all three levels stay null.
- **Cost.** MCode is a subscription, and `usage.cost` is always zero. That is
  neither a bill nor an estimate, so `cost_usd` and `cost_basis` stay null.

| `stopReason` | Status |
| --- | --- |
| `stop`, `toolUse` | `succeeded` |
| `error` | `failed` |
| `aborted` | `aborted` |
| Any other value, or absent | `incomplete`, gap `unknown_stop_reason` |

### Usage

| Field of `usage` | Field |
| --- | --- |
| `input` | `uncached_input_tokens`: fresh input that missed the cache |
| `cacheRead` | `cache_read_input_tokens` |
| `cacheWrite` | `cache_write_input_tokens` |
| `output` | `output_tokens` |

`input_tokens` is `input + cacheRead + cacheWrite`, because the three do not
overlap. It stays null when one of them is missing. The source declares
`Input::Partition`, so the projection checks the total against its parts again.
`reasoning_output_tokens` stays null: the log has thinking text but no count for
it. A request without `usage` has the gap `missing_usage`. `raw_usage` holds
only the numbers above and `totalTokens`.

**Interrupted replies.** Usage can arrive after the reply ID, so an interrupted
reply can hold the initial zero counts or a partial count. When the status is
not `succeeded`, no exact usage is published. The stated counts go to
`observed_usage` as lower bounds, with the gap `interrupted_usage_unknown`.

**The upstream total.** `usage.totalTokens` is input plus output plus cache
reads, without cache writes. An import checks it for each selected request:

| Case | Result |
| --- | --- |
| `cacheWrite` is above zero, or `input`, `output` or `cacheRead` is missing | Not checked, gap `upstream_total_unverifiable` |
| `cacheWrite` is zero or absent, and the sum differs | The import fails with `mcode_usage_semantics_mismatch` |
| `totalTokens` is absent | Not checked, no gap |

### Tool calls

A `toolCall` entry of an assistant message announces a call, and the
`toolResult` message with the same call ID gives its result. The call ID is
`native_event_id` and `native_item_id`. `attempt_count` is 1, because the log
states no retry.

| Evidence | Status |
| --- | --- |
| Result with `isError: true` | `failed` |
| Any other result | `succeeded` |
| No result | [Pending](#pending-tools-and-the-last-line) |

The log does not say when a call was issued, and the creation time of the
request would count the model's generation as tool time. `started_at_ms` is
therefore always null, `ended_at_ms` is the time of the result, and the record
has the gap `tool_announcement_time_unknown`. This source has no tool duration
and adds nothing to `tool_cumulative_time_ms` or `tool_active_time_ms`.

A result whose call no message announces, as in a truncated copy, is published
under the same identity but without a `request_id`. A result without a call ID
is ignored.

| Name | Category |
| --- | --- |
| `run_code`, `bash`, `shell`, `run_command` | `shell_exec` |
| `read`, `read_file`, `view_file`, `list_dir` | `file_read` |
| `write`, `write_file`, `edit_file` | `file_write` |
| `grep`, `glob`, `search` | `search` |
| `web_fetch`, `web_search` | `web_fetch` |
| `task`, `agent`, `spawn_agent` | `subagent_spawn` |
| `skill` | `skill_load` |
| Any other name | `mcode_tool` |

### Child calls

`toolResult.details.ptc.child_calls[]` lists the calls that a parent tool made.
A child is linked by `parent_tool_call_id` and counts as a child, so it adds
neither to the tool time nor to the logical call count. It has no time of its
own, so both times stay null, with the gap `missing_timestamp`.

| `status` of the child | Status |
| --- | --- |
| `completed`, `succeeded`, `success` | `succeeded`, or `failed` when `is_error` is true |
| `failed`, `error` | `failed` |
| `cancelled`, `canceled` | `cancelled` |
| `timeout`, `timed_out` | `timed_out` |
| Any other value, or absent | `unknown` |

### Identity

A record is keyed by the upstream ID that survives a rewrite of the history:

| Record | Key |
| --- | --- |
| Request | `responseId` |
| Tool call, announced or not | `toolCallId` |
| Child call | `child_tool_call_id`, or without one the parent's call ID and the index of the child |

Neither the session nor the `message_id` takes part. A compaction rebuilds the
history with new message IDs, and a fork or a side chat inherits the parent's
history under its own session ID. Within the same Run, replaying any of
these logs skips replies and tool calls already recorded.

Stable IDs cannot establish which Run owns a request. A full fork selects
both inherited and new requests. A separate Run could claim an unrecorded
parent request. If another Run already owns it, the import fails before
writing with `record_owned_by_other_run`.

For a separate Run, verify that the [range](#range-import) contains only
its own records. Preview and import with the same inclusive `--since-ms`
and `--until-ms` bounds on request creation times (`message.timestamp`).
If the times cannot reliably separate the work, skip the import and record
the gap.

### Pending tools and the last line

- A call without a result is pending while the session can still grow, so that a
  later import never changes a published record. Preview and import count it in
  `pending_tools`. `--finalize` publishes it as `unknown` with the gap
  `missing_tool_result`.
- A last line without a newline that is not complete JSON is still being
  written. The import stops before it and reports `incomplete_tail`. With
  `--finalize`, which states that the log has stopped growing, such a line
  fails. It also fails when it is the only line of the file.

### Coverage

The log records every reply of its session but not every API call of the
process. A Run with its requests therefore has the coverage gap
`transcript_unrecorded_calls`, and its totals are lower bounds.

### Privacy

Message text, thinking, tool arguments, the local paths in `details`, command
arguments, stdout and stderr never reach a record.

## Range import

`art ingest mcode` and `art ingest inspect mcode` take the bounds of
[Range import](ranges.md).

- **Unit**: a request, with the calls that its message announced, their results
  and their child calls. A result can lie beyond the upper bound.
- **Start point**: the creation time of the request, `message.timestamp`,
  inclusive on both ends. The log has no completion time, so a window drawn
  around the end of a reply selects the wrong requests or none.
- **Result without an announcement**: it is selected by its own time.
- **Missing time**: with a bound, a request or a result without an announcement
  that has no timestamp fails the import with `missing_range_timestamp`.

[Preview](../cli/preview.md#preview-identity-and-selection) reports the first and
last selected creation times as `range.first_request_at_ms` and
`range.last_request_at_ms`. A later tool result does not extend them.
`identity.observed_models` shows `message.model`; `MiniMax-M4`, for example,
maps to `minimax/MiniMax-M4`. Neither the `api` field, which names the protocol,
nor the schema version of the manifest identifies the engine, so
`identity.harness_version` is null.
