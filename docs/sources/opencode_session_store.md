# `opencode_session_store` (`src/adapters/opencode.rs`, `adapter_version = "opencode-session-store-0.1"`)

Reads the session store that OpenCode keeps on the local machine. The rules rest
on the source and the official tests of OpenCode v2.5.1 and on the
[measured store](#measured-coverage). The design is recorded in
[#78](https://github.com/illusion-tech/agent-run-tracker/issues/78).

## The store

OpenCode keeps one SQLite database per user, `<data-dir>/opencode.db`, and
writes it while a session runs. An import opens it read-only and reads it in one
transaction, so recognition and records describe one state of the store. That
state can still change: a message may be streaming, or a call may not have ended
([Completion](#completion)).

| Table | One row is | Columns read |
| --- | --- | --- |
| `session_v2` | one session | `id`, `parent_id`, `fork_session_id`, `version` |
| `session_message` | one message of a session | `id`, `session_id`, `type`, `seq`, and `data` with its `model.id`, `finish`, `error.type`, `tokens`, `time` and the tool items of `content[]` |
| `session_part` | one part of a message | `message_id`, `session_id`, `ordinal`, `type`, and `data` with the tool's `id`, `name`, `state.status`, `state.error.type` and `time` |

Times are milliseconds since the Unix epoch. The adapter does not read any other
column or JSON member, such as prompts, message text, tool arguments and
results, titles, directories, `metadata`, `share_url`, `providerID`,
`credentialID`, `cost` and error messages. None of them reaches a record.

The tool items of a message are in one of two places, depending on the engine
that wrote the session. In the measured store, sessions up to 2.1.4 hold them
inline in the `content[]` of the message, and sessions from 2.4.1 hold them in
`session_part`. The items have the same shape in both. A message with tool rows
in `session_part` uses those rows, any other message uses its `content[]`, and
no measured message has both.

## Recognition and engine

A file belongs to the source when `session_v2` and `session_message` exist with
the columns above and `session_v2.fork_boundary`. The table `session_part` may
be absent, but when it exists it must have its columns too. The file name plays
no part. Stores of other channels, `opencode-<channel>.db`, and the preview
store `opencode-next.db` have other schemas and are refused for that reason.

The engine is `session_v2.version`, the version that wrote the session, such as
`2.4.6`. The oldest supported one is 2.0.0, the first release of the
`session_v2` message model. An import never fills `harness_version` from the
store; `art run start` declares it.

| Code | Cause |
| --- | --- |
| `unsupported_opencode_generation` | The file has the V1 tables `message` and `part` of OpenCode 1.x |
| `unsupported_opencode_store` | The file is any other file without the tables and columns above |
| `missing_engine_version` | The session states no version |
| `unsupported_engine_version` | The version is older than 2.0.0 or does not start with three numbers |
| `missing_source_anchor` | `--source-anchor` is absent |
| `source_anchor_mismatch` | The store has no session with this ID |
| `invalid_opencode_row` | The `data` of a message is not JSON, a published message has an empty ID, one of its token counts is not a non-negative integer, or a published call has no call ID or `data` that is not JSON |
| `conflicting_record` | Two rows have the same ID and different content |

Every refusal happens before any write.

The engine writes a tool item as JSON with its call ID from the moment it
creates it (`message-updater.ts`). An item without either cannot be published,
and leaving it out would publish its message with a call less and nothing that
says so. The import is refused instead, and the error names the message and its
`seq`. Bounds that leave this message out import the rest of the session
([Ranges](#ranges)).

This applies only to a call that the import would publish. A live session is not
refused for a call that is still [pending](#completion): it is counted in
`pending_tools`, whatever it holds. `data` that is not JSON states no status, so
such a call is pending only while its message is.

## Session

The store holds every session of the user, so an import names one with
`--source-anchor`, its `ses_…` ID. Rows of other sessions are not read. Only the
digest of the ID is published, in the namespace of this source.

### Subagent sessions

A subagent is a session of its own, and `session_v2.parent_id` names the session
that started it. Its messages and calls are rows of its own session. Import each
session into its own Run, and name the parent's Run with
`art run start --parent`. No record states the relation. Preview and import
report such a session as `subagent_session`.

### Forks

A fork is also a session of its own, and `fork_session_id` names its origin. The
engine copies the history up to `fork_boundary` into the fork. The copied
messages get **new message IDs** and keep their `seq`, times and `data`, while
the copied calls keep their call IDs (`SessionProjector.projectFork`).

**Copied history is not published.** It belongs to the Run of the original
session. Importing it again would count its usage twice and link its calls to
other requests. Only the messages that the fork adds are published.

The adapter recognizes a copy by its message ID, which ends in `_` and the
copied `seq` (`SessionMessage.ID.fromEvent(event.id) + "_" + seq`). A message
that the engine created itself is `msg_` plus an identifier without an
underscore.

Preview and import report a fork as `forked_session` and count the copied
assistant messages of the selection as `copied_history`. A selection of copied
history alone publishes nothing.

## Mapping

Only `assistant` messages and their tool items become records. A `compaction`
message becomes none ([Compaction](#compaction)), and neither do other message
types or other parts, such as text, reasoning and files.

### Requests

An assistant message is one request, keyed by its message ID, which is also
`native_event_id`. There is no `native_message_id`. `raw_model_id` is `model.id`
as written, or `unknown` when it is absent. The scope is `run_self`, the metric
mode is a delta, and there is no counter stream. Effort stays null:
`model.variant` is `default` on every measured message, and the store has no
service tier.

The first matching row decides the status:

| `finish` and `error.type` of a settled message | Status |
| --- | --- |
| `error.type` is `aborted`, whatever `finish` says | `aborted`: the person interrupted the reply |
| `finish` is `stop`, `tool-calls` or `length` | `succeeded` |
| `finish` is `error` | `failed` |
| Any other or no `finish`, with an `error` | `failed` |
| Any other or no `finish`, without an `error` | `incomplete`, gap `unknown_request_status` |

The engine writes only `stop`, `tool-calls`, `error` and `length`. A message
that has not settled is [pending](#completion).

### Tool calls

A tool item is one tool call, keyed by its call ID, which is also
`native_event_id` and `native_item_id`. `request_id` is the request of its
message, `tool_name` is as written, and `attempt_count` is 1, because the engine
writes no retry of a call.

| `state.status` | Status |
| --- | --- |
| `completed` | `succeeded` |
| `error` with `state.error.type` `aborted` | `cancelled` |
| `error` with any other type | `failed` |
| `streaming`, `running`, `pending` or absent | [Pending](#completion) |
| Any other value | `unknown`, gap `unknown_tool_status`, no times |

The engine writes `streaming`, `running`, `completed` and `error`
(`SessionMessage.ToolState` of 2.0.0, 2.5.1 and 2.6.4). None of these releases
writes `pending`, which is accepted too.

The category follows the built-in name:

| Name | Category |
| --- | --- |
| `shell` | `shell_exec` |
| `read` | `file_read` |
| `write`, `edit`, `patch` | `file_write` |
| `grep`, `glob`, `list` | `search` |
| `webfetch`, `websearch` | `web_fetch` |
| `subagent`, `task` | `subagent_spawn` |
| `skill` | `skill_load` |
| Any other name | `opencode_tool` |

No call is classified as `mcp_call`, because the store does not show where a
tool comes from. It keeps the effective name and drops the namespace of the
registry. In the official tests, the MCP tools `direct_echo` and
`context_7_resolve_library_id` and the plugin tools `shell_like` and
`plain_typed` have names of the same shape.

### Usage

**Output.** The engine stores `tokens.output` as the visible output and
`tokens.reasoning` beside it (`SessionUsage.tokens`). The two do not overlap:

- `output_tokens` is their sum, and it stays unknown when the message states
  only one of them or the sum is 0. A reply with `output = 2` and
  `reasoning = 8` has 10 output tokens.
- `reasoning_output_tokens` is `tokens.reasoning` when it is above 0. The engine
  writes 0 for a count that the provider left out, so a 0 states nothing.
- A message without `tokens`, or with only zero counts, has unknown usage and
  the gap `missing_usage`.

**Input is not published.** The stored input counts are not always the metered
usage. Before the engine stores them, it can fit them to the size of the context
(`contextSizedTokens` in `SessionUsage.record`), and the message does not say
whether it did. The official tests change the value in both directions: a
metered input of 240,000 is stored as 120,000 (Anthropic server fallback), and
60,000 is stored as 250,000 (Google Interactions). So the store proves neither
an exact value nor a lower bound:

- `input_tokens`, `uncached_input_tokens`, `cache_read_input_tokens` and
  `cache_write_input_tokens` stay unknown on every request.
- Every request with usage has the gap `input_usage_unproven`.
- The stored counts stay in `raw_usage`, as evidence of what the store states
  and not as metered usage.

**Cost is not published.** The engine writes `cost` either from the provider's
actual charge or from the estimate of its model catalog, and the message does
not say which. No record has `cost_usd` or `cost_basis`, and no amount reaches
`raw_usage`.

### Timing

A request starts at `time.created` and ends at `time.streamed`, when the body of
the provider's response ended. The difference is `request_latency_ms`. A message
without `time.streamed` has no end and no latency, and has the gap
`missing_timestamp`.

`time.completed` is not the end of a request. The engine writes it after the
step waited for its tools and captured a snapshot. A reply that streamed for 10
seconds and then ran a tool for 120 has 130 seconds between `created` and
`completed`.

A tool call keeps its own span, `time.created` to `time.completed`. The span
starts when the engine issued the call and includes the wait for a free
execution slot. An ended call without both times has no times and the gap
`missing_timestamp`.

### Completion

A message is settled when it states a `finish` or a `time.completed`. Until then
the message and all its calls are pending. A call can outlive its message, so a
call that has not ended is pending even when the message is settled.

The engine creates a call as `streaming` when its arguments start to arrive, and
turns it to `running` when it issues the call (`message-updater.ts`). A call that
is never issued goes from `streaming` straight to `error`. Two cases leave a
`streaming` call behind:

- The engine stopped while the arguments arrived. The message has not settled
  either. When the session resumes, the engine ends the call with `aborted`.
- OpenCode 2.0.0 can settle a message without ending a call whose arguments never
  became complete. It ends the call when the session runs again, unless a
  compaction has completed since: the call then stays `streaming`, and only
  `--finalize` publishes it. 2.5.1 and 2.6.4 end such a call before they settle
  the message, but leave one that 2.0.0 left.

An import skips pending units. A later import of the same range publishes the
messages that have settled and the calls that have ended since.

`--finalize` states that the session will send no more requests. It publishes
what is pending as it stands:

| Pending unit | Published as |
| --- | --- |
| Message with `error.type` `aborted` | `aborted` |
| Message with any other `error` | `failed` |
| Message without an `error` | `incomplete`, gap `missing_request_end` |
| Tool call | `unknown`, gap `missing_tool_result`, no times |

### Identity

A record is keyed by its upstream ID alone: a request by its message ID, a tool
call by its call ID. Neither the session anchor nor the message that carries a
call takes part. An ID is one record in the whole data repository. A record that
another Run owns is refused with `record_owned_by_other_run`, and different
content under one identity with `conflicting_record`.

### Coverage

The store does not prove that it holds every model call, so a Run with OpenCode
requests has the coverage gap `transcript_unrecorded_calls`. Each request keeps
the output and the latency that its own message proves, and the totals of the
Run are lower bounds. This usage is missing from the messages:

- The calls that title a session, the generate helper and similar calls. The
  engine bills them only into the totals of `session_v2`
  (`SessionEvent.UsageRecorded`).
- A summary that a compaction computed in advance and never used, which is also
  only in those totals.
- The usage of every compaction.

The adapter does not publish the session totals. They exceed the sum of the
messages, partly for these reasons.

## Compaction

A compaction message describes an operation, not a model call. It holds the
cumulative `tokens` and `cost` of the operation, its status, the model that the
summary was applied with and the time the operation started. The operation can
have made any number of calls:

| Shape | Calls |
| --- | ---: |
| A hook supplied the summary and stated no usage | 0 |
| A hook supplied the summary and stated usage | 0 |
| A plain summary | 1 |
| A summary that missed the template, followed by a nudge request | 2 or more |

The store does not tell these shapes apart. Even a non-zero `tokens` or `cost`
proves no call, because a hook can state both. The model and the time prove none
either: a summary generated on another model can be held and applied later under
the current model.

Therefore:

- A compaction becomes no request record. A record would claim one call and
  raise the request count even when no call was made.
- Its usage does not enter the observed totals. No record kind states the usage
  of an operation, so it stays unrecorded.
- A `running` compaction is not pending, because it has no record to publish.

## Measured coverage

Measured on 2026-12-19 on one Windows x64 machine with OpenCode 2.6.4, in one
read-only transaction. The sessions were written by 2.0.15 to 2.6.4.

| Measure | Count |
| --- | ---: |
| Sessions; those with a `parent_id`, with `fork_session_id` | 30; 14, 0 |
| Messages | 4,038 (assistant 3,393, idle 264, user 187, synthetic 174, system 13, `model-switched` 6, `location-switched` 1, compaction 0) |
| Assistant messages carrying `tokens` | 3,329 of 3,393 |
| `finish` values: `stop`, `tool-calls`, `error`, `length`, none | 267, 3,061, 63, 1, 1 |
| Errors by `error.type`: `provider.transport`, `aborted` | 59, 4 |
| Tool items, in `session_part` rows / inline `content[]` | 725 / 3,918 |
| Tool `state.status`: `completed`, `error`, `running` | 4,554, 88, 1 |
| Tool items carrying a registry `namespace` | 0 of 4,643 |
| Assistant `time` shapes: `(created, streamed, completed)`, with `firstToken`, without `streamed`, in flight | 2,868, 517, 7, 1 |
| Messages whose `tokens.input` is below `tokens.cache.read` | every message with a cache read |
| Messages in both layouts at once | 0 |

An earlier read on 2026-12-13, with v2.5.1, found 30 sessions, 3,561 messages
and 248 part rows.

The measured store has no fork, no compaction and no `streaming` call. Their
rules rest on the official implementation (`projector.ts`,
`SessionMessage.Compaction`, `SessionCompaction`, `message-updater.ts`). The
schema of 2.6.4 also has `credentialID` on assistant and compaction messages and
six more tables. The adapter reads none of them, and none holds usage per
request.

## Ranges

`art ingest opencode` and `art ingest inspect opencode` take the bounds of
[Range import](ranges.md).

- **Unit**: a message, with every tool call of its own. A call cannot be a unit,
  because the store links it to its message.
- **Start point**: the `seq` of the message, inclusive on both ends. The engine
  writes it when it creates the message and never rewrites it. `seq` only grows
  and can have gaps, so a message falls into exactly one of two adjacent ranges.
- **What is read**: the whole session. The bounds decide only what is published.
- **Pending units**: preview and import report the selected messages that have
  not settled as `pending_messages`, and all calls they leave out as
  `pending_tools` ([Completion](#completion)).

[Preview](../cli-design.md#preview-identity-and-selection) takes the version
from `session_v2.version`. Its `range.first_seq` and `range.last_seq` cover the
published messages only, without copied history and pending messages.

Pending units need no declaration at `art run end`, because every Run with
requests of this source already has `transcript_unrecorded_calls`. A selection
without any request, such as one of only compactions, gets no gap by itself.
Declare it:

```sh
art run end --status succeeded --completeness partial --gap-reason transcript_unrecorded_calls
```

## Coverage proof

The fixture is a synthetic store: SQL statements under
`tests/fixtures/opencode-session/`, from which each test builds the store in a
temporary directory. Every member that the adapter does not read carries text
that must never reach a record. The tests require:

- **Records**: each request and each call exactly once, also after a replay of
  the same range; the same records from both layouts, apart from identity and
  times; and each call linked to the request of its message.
- **Status**: the status above for a request with `stop`, `tool-calls`,
  `length`, `error` with `provider.transport` and `error` with `aborted`; for a
  call with `completed`, `error` and `error` with `aborted`; and for a streaming
  message, a `running` call and a `streaming` call under `--finalize`.
- **Usage**: 10 output tokens for a reply with `output = 2` and `reasoning = 8`;
  no input field and `input_usage_unproven` for the two context-sizing cases of
  the official tests, with the stored counts only in `raw_usage`;
  `missing_usage` for a message without `tokens`; and no cost anywhere.
- **Timing**: the latency of the stream, not of the step, for a reply whose tool
  ended much later; and no times and `missing_timestamp` for a call without its
  end.
- **Categories**: the category of a built-in name, and `opencode_tool` with the
  name kept for the MCP and plugin names of the official tests.
- **Compaction**: no request, no call, no usage and unchanged request counts for
  a hook with and without usage, a nudge retry, a summary of another model and a
  `running` compaction.
- **Forks**: none of the copied messages, with and without tools, and every
  message that the fork added.
- **Completion**: nothing from a streaming message until it settles, and a
  settled message without its `running` or `streaming` call until the call has
  ended; both also when the pending call has no call ID.
- **Ranges**: two adjacent Runs collect each message once.
- **Sessions**: `subagent_session` for a child session.
- **Refusals**: `unsupported_opencode_generation`, `unsupported_opencode_store`,
  `source_anchor_mismatch`, and `invalid_opencode_row` for a settled call without
  a call ID, in both layouts, or whose `data` is not JSON, but not for one in
  copied fork history or outside the bounds.
- **Privacy**: no planted text, no session ID and no other member in any record.
