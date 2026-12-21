# `zcode_session_store` (`src/adapters/zcode.rs`, `adapter_version = "zcode-session-store-0.1"`)

Reads the usage tables of the session store that ZCode keeps on the local
machine. The design is recorded in
[#48](https://github.com/illusion-tech/agent-run-tracker/issues/48).

## The store

ZCode keeps one SQLite database per user, `<data-dir>/db/db.sqlite`, and writes
it while a session runs. It has no other export that keeps every request: its
per-request records rotate after a few files, and its event log keeps seven
days.

An import opens the database read-only and reads it in one transaction, so
selection, reconciliation and records describe one state of the store. That
state can still change. Whether a row is settled depends on its turn
([Completion](#completion)).

| Table | One row is | Columns read |
| --- | --- | --- |
| `session` | one session | `id`, `version` |
| `turn_usage` | one turn, written when the turn ends | `session_id`, `turn_id`, `status`, `started_at`, `model_request_count`, `tool_call_count`, `input_tokens`, `output_tokens` |
| `model_usage` | one attempt of a logical request | `session_id`, `turn_id`, `logical_request_id`, `attempt_index`, `query_source`, `model_id`, `variant`, `status`, `started_at`, `completed_at`, `duration_ms`, `input_tokens`, `output_tokens`, `reasoning_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `computed_total_tokens`, `provider_total_tokens` |
| `tool_usage` | one tool call | `session_id`, `turn_id`, `tool_call_id`, `tool_name`, `side_effect_scope`, `status`, `error_type`, `started_at`, `completed_at`, `duration_ms`, `time_to_first_output_ms` |

The adapter also reads the `id` column of `schema_migration` and queries nothing
else. A turn is one user prompt and everything the engine did for it. Times are
milliseconds since the Unix epoch.

Prompts, messages, tool arguments and results, titles, directories, error
messages and the provider of an account are in other tables or columns. They
never reach a record.

## Recognition and engine

A file belongs to the source when `schema_migration` names
`0010_usage_observability`, the migration of engine 0.15.0 that introduced the
three usage tables, and the four tables have the columns above and
`model_usage.retry_count`. The migration list decides rather than a version,
because the core version changes often: eight times in four months on the
measured machine.

The engine is `session.version`, the core version that wrote the session, such
as `0.18.4`. The oldest supported one is 0.16.9, the oldest whose sessions have
request rows in the measured stores. The store does not state the version of the
Desktop app. An import never fills `harness_version` from the store;
`art run start` declares it, and for `z-ai/zcode/desktop` it is the core
version.

| Code | Cause |
| --- | --- |
| `unsupported_zcode_store` | The file lacks the migration, a table or a column |
| `missing_engine_version` | The session states no version |
| `unsupported_engine_version` | The version is older than 0.16.9 or does not start with three numbers |
| `missing_source_anchor` | `--source-anchor` is absent |
| `source_anchor_mismatch` | The store has no session with this ID |
| `invalid_zcode_row` | A row of the session has a value of another type, or a published row has an empty `logical_request_id`, an empty `tool_call_id` or a negative `attempt_index` |
| `conflicting_record` | Two rows have the same identity and different content |
| `zcode_usage_mismatch` | A selected request contradicts itself ([Usage](#usage)) |
| `tool_duration_exceeds_span` | The `duration_ms` of a selected call is longer than the time from `started_at` to `completed_at` |

Every refusal happens before any write.

## Session

The store holds every session of the user, so an import names one with
`--source-anchor`, its `session.id`. Rows of other sessions are not read. Only
the digest of the ID is published, in the namespace of this source.

A subagent is a session of its own, and so is any other session that another one
started. The store names the parent in `session.parent_id`, which the adapter
does not read. The requests and calls of a child are rows of its own session.
Import each session into its own Run, and name the parent's Run with
`art run start --parent`. No record states the relation.

A session without request rows, such as a child that ended before it sent one,
publishes no requests.

## Mapping

### Requests

A `model_usage` row is one attempt of a logical request.

| Column | Field |
| --- | --- |
| `logical_request_id`, `#` and `attempt_index` | `native_event_id`; there is no `native_message_id` |
| `model_id` | `raw_model_id` as written, or `unknown` when it is empty |
| `variant` | `requested_effort` as written |
| `started_at`, `completed_at` | Start and end |
| `duration_ms` | `request_latency_ms` |

The scope is `run_self`, the metric mode is a delta, and there is no counter
stream. The store states no cost, so `cost_usd` and `cost_basis` stay null. A
request without `completed_at` or `duration_ms` has a null end or latency and
the gap `missing_timestamp`.

The words of `variant` depend on the model family: `max` and `low` for GLM,
`enabled` and `disabled` for the thinking switch of LongCat. `configured_effort`
and `reported_effort` stay null.

| `status` | Status |
| --- | --- |
| `completed` | `succeeded` |
| `cancelled` | `cancelled` |
| `error` | `failed` |
| Any other value | `incomplete`, gap `unknown_request_status`, no usage |

**Query source.** `query_source` is not published, and every request counts: the
main loop (`main_turn`), a subagent (`subagent`, in the child's own session), a
compaction (`compact`) and the call that writes the session title
(`session_title`). A compaction runs inside its turn. The engine sends a title
call after its turn has ended, so its row always arrives late.

**Retries.** The engine repeats a failed attempt inside a request without a row
for each attempt and only counts them in `retry_count`, which is not published.
One case writes two rows. A compaction whose prompt does not fit the context
window is sent again as the same logical request with a higher `attempt_index`.
The two rows are two records, each with its own status, times and usage.

### Usage

| Column | Field |
| --- | --- |
| `input_tokens` | `input_tokens`: the normalized prompt, cache reads included |
| `cache_read_input_tokens` | `cache_read_input_tokens` |
| `cache_creation_input_tokens` | `cache_write_input_tokens`, only above zero |
| `output_tokens` | `output_tokens` |
| `reasoning_tokens` | `reasoning_output_tokens`, only above zero |

- A zero in `cache_creation_input_tokens` or `reasoning_tokens` is the default
  of a field that the provider left out, not a disclosed zero.
- `uncached_input_tokens` stays absent. The engine derives the input from the
  provider's figures and states no uncached count. The source declares no input
  semantics and follows the constraints that hold for every source.
- When every count is zero, the usage is unknown and the request has the gap
  `missing_usage`, whatever its status. The engine stores zero when the provider
  sent no usage, and a completed request always reads its prompt.
- A failed or cancelled request with a count above zero keeps that usage,
  because the engine counts it in the total of the turn.
- `raw_usage` holds only numbers: the counts above without the undisclosed
  zeros, `computed_total_tokens`, and `provider_total_tokens` when the row
  states it.

An import fails with `zcode_usage_mismatch` when a selected request has a
negative count, more cache reads than input, more reasoning than output, or a
`computed_total_tokens` that is not input plus output. The columns then no
longer mean what this page maps.

### Tool calls

A `tool_usage` row is one tool call, keyed by `tool_call_id`, which is also
`native_event_id` and `native_item_id`. `request_id` and `parent_tool_call_id`
stay null, because the store links a call to its turn and to no request.
`tool_name` is as written. `attempt_count` is 1, because the store states no
retry of a tool.

| `status` and `error_type` | Status |
| --- | --- |
| `completed` | `succeeded` |
| `error` with `tool_timeout` | `timed_out` |
| `error` with `tool_cancelled` or `permission_denied` | `cancelled`: the call was called off, or refused before it ran |
| `error` with `stream_recovery_interrupted_tool` | [Pending](#completion) |
| `error` with any other type | `failed` |
| `cancelled` | `cancelled` |
| `running` | [Pending](#completion) |
| Any other status | `unknown`, gap `unknown_tool_status`, no times |

The engine writes the status `cancelled` when a cancellation ended the call and
nothing settles the row again. A call that is settled again states `error` with
`tool_cancelled`.

The first matching row decides the category:

| Name | Category |
| --- | --- |
| Prefix `mcp__`, or an absent or empty `side_effect_scope`, as for `webReader` and `analyze_image` | `mcp_call`; every built-in tool states a scope |
| `Bash` | `shell_exec` |
| `Read` | `file_read` |
| `Edit`, `Write` | `file_write` |
| `WebFetch`, `WebSearch` | `web_fetch` |
| `Agent` | `subagent_spawn` |
| `Skill` | `skill_load` |
| Any other name | `zcode_tool` |

An `Agent` call states the time that the engine waited for the subagent, or a
few hundred milliseconds when it did not wait. The subagent's own requests and
calls are records of its own session and Run.

### Tool times

A record states the time in which the tool itself ran:

- The start is `time_to_first_output_ms` before `completed_at`. The engine
  writes the two columns in one write, and the first counts back from the end of
  the call to the start of its execution.
- The length is `duration_ms`, and the end is the start plus the length.

`started_at` is when the engine issued the call, and `completed_at` is when its
output was serialized and the hooks after the call had run. Neither bounds the
execution itself.

Some rows do not state where the execution was:

- `completed_at`, `duration_ms` or `time_to_first_output_ms` is absent;
- `time_to_first_output_ms` is below `duration_ms`;
- the status is `error` or `cancelled` and both are zero. The engine writes this
  for a synthetic result. It also leaves both at zero when a real result that
  failed or was called off replaces a synthetic one, so the row looks like a
  call that never ran.

Such a call has no start and no end and the gap `missing_timestamp`, and it is
left out of the tool times. The row is judged as it stands when it is read.
`unplaced_tools` counts every published call without times, including the calls
with an unknown status and the running calls that `--finalize` publishes.

**Waits.** Between the issue of a call and its start lies a wait for a free
execution slot, a permission or a person's answer. The store does not label it,
so it is not published.

- Preview and import report `question_wait_ms`: for each published
  `AskUserQuestion` call with times, the time from its issue to its start,
  sorted by length. It includes a wait for a free slot when other calls were
  issued with the question, so the caller decides whether to declare it with
  `art run end --known-wait-ms`.
- A permission wait is neither reported nor mapped. While a call waits,
  `approval_status` states `requested` and then `allowed`, but the write that
  completes the call sets it back to `none`. The remaining wait looks like a
  wait for a free slot. A refusal is kept, as `permission_denied`.

### Completion

The rows of a turn are settled when the engine ends the turn and writes its
`turn_usage` row with a status other than `running`. Until then the turn is open
and all of it is pending, because the engine can rewrite its rows:

- A compaction request that failed because its media was too large is sent again
  under the same row, which then states the second attempt.
- A tool call that has ended is written once more when the last call of its
  batch has ended, with its running time and possibly another status.

Two kinds of tool rows are pending even in an ended turn:

- A call that is still `running`.
- A call with a synthetic result: `status` `error` with `error_type`
  `stream_recovery_interrupted_tool`. When a model stream breaks, the engine
  waits 250 ms for the read-only calls that it ran during the stream and gives
  each unfinished one this result. The real result replaces it later, whatever
  the state of the turn. Status and type are judged together, because a real
  result that succeeds leaves the type in the row.

An import skips pending units. A later import of the same range publishes the
turns and the calls that have ended since, and a title call that arrived after
its turn.

`--finalize` states that the session will send no more requests. It publishes
what each open turn holds. A `running` call becomes `unknown` with the gap
`missing_tool_result` and no times, and a synthetic result is published as it
stands.

### Identity

A record is keyed by its upstream ID alone: a request by `logical_request_id`
and `attempt_index`, a tool call by `tool_call_id`. Neither the session anchor
nor the turn takes part. The store copies no row from one session into another,
and in the measured stores every ID is unique across sessions. An ID is
therefore one record in the whole data repository. A record that another Run
owns is refused with `record_owned_by_other_run`, and different content under
one identity with `conflicting_record`.

### Coverage and reconciliation

The store does not prove that it holds everything the engine counted: some
completed turns have rows that add up to less than the total of the turn. A Run
with ZCode requests therefore has the coverage gap
`transcript_unrecorded_calls`. Each request keeps its exact usage and latency,
and the totals of the Run are lower bounds.

An import compares each selected turn that has ended with the engine's own total
in `turn_usage`: the number of requests, the sums of input and output tokens,
and the number of tool calls. Like the engine, it leaves out `session_title`
requests and counts compactions. A turn that differs is counted in
`unreconciled_turns`, which changes no record. The comparison is no verdict on
coverage, because nothing states that the total of a turn is complete either.

## Measured coverage

Measured on 2026-12-11 on one Windows machine with Desktop 4.2.0 and engine
0.18.4. The stores hold 205 sessions written by engines 0.16.3 to 0.18.4, with
request rows from 2026-10-14 on. The rows come from several reads on that day,
so their totals differ; "later read" marks the rows of one common read.

| Measure | Count |
| --- | ---: |
| Sessions; subagent children, and those with request rows | 205; 97, 41 |
| Requests, of which `completed`, `cancelled`, `error` | 15,665; 15,571, 61, 33 |
| Requests that ended `cancelled` or `error` with a token count above zero | 0 |
| Requests that ended `completed` with every token count zero | 4, all with the `finish_reason` `other`, a column that is not read |
| Title calls, compactions, other requests | 45, 13, 15,596 |
| Requests with no `turn_id` (later read) | 0 |
| Logical requests; those with more than one row or an `attempt_index` above zero | 15,623; 0 |
| Request rows whose `duration_ms` is their span | all |
| Rows with cache creation above zero | 0 |
| Rows with reasoning tokens above zero | 838, all `LongCat-2.5` |
| Time from the prompt to the first request of a turn: median, longest | 50 ms, 8.2 s |
| Tool calls, of which `completed`, `error`, still running | 17,810; 17,429, 380, 1 |
| Tool call IDs; those in more than one row or session | 17,765; 0 |
| Calls that ended `error` with `tool_cancelled`; rows with status `cancelled` | 43; 0 |
| Tool rows stating `stream_recovery_interrupted_tool` (later read) | 0 |
| Completed tool calls whose `duration_ms` is their span | 0 of 17,449 |
| Completed calls whose start, `time_to_first_output_ms` before `completed_at`, equals the execution start in the conversation store (later read) | 17,789 of 17,789 |
| Completed calls with `time_to_first_output_ms` absent or below `duration_ms` (later read) | 5, all tools of an MCP server |
| Calls that ended in an error with that column below `duration_ms`, and with both zero (later read) | 285, and 99 |
| Error rows with both zero whose execution window in the conversation store is empty (later read) | 99 of 99 |
| Wait from issue to start: median, 90th percentile | 12 ms, 63 ms |
| `AskUserQuestion` at the median: running time, wait | 5 ms, 44 s |
| Calls that waited more than 10 s, in the two sessions with permission prompts | 53 of 847 |
| `Agent` calls that waited for their subagent | 19 of 39 |
| Requests and tool calls of an ended turn that end after it | 45 title calls, and no other |
| Calls before whose start another request started after the latest completed one had ended | 2,364 of 17,820, longest interval 43 hours |
| Turns, of which `completed`, `cancelled`, `error` | 824; 704, 99, 21 |
| Completed turns whose request count equals their rows, compactions counted (later read) | 711 of 711 |
| Completed turns whose input and output sums equal their rows (later read) | 695 of 711 |
| Completed turns whose tool count equals their rows (later read) | 711 of 711 |
| Completed turns that hold a compaction, and those equal to their rows (later read) | 13; 12 |

The conversation store served only to check the times. The adapter does not read
it. It also showed that a permission wait cannot be told from a wait for a slot:
one call without a prompt of its own, issued 4 ms after an approved call, waited
15.6 s beside the 15.5 s of that call.

## Ranges

`art ingest zcode` and `art ingest inspect zcode` take the bounds of
[Range import](ranges.md).

- **Unit**: a turn, with every request and tool call of its own. A request
  cannot be a unit, because the store links a call to its turn and to no
  request, and the times do not show the link either.
- **Start point**: the `started_at` of the `turn_usage` row, the time of the
  user prompt, inclusive on both ends. No request of a turn starts after the
  next turn of its session begins, so a bound inside a turn selects the whole
  turn or none of it.
- **Open turn**: it has no start point yet, because the engine writes that row
  when the turn ends. Preview, import and `--finalize` use the earliest
  `started_at` of its rows instead. That time is later than the prompt, so an
  open turn is not published before `--finalize`: near a bound it could move to
  another Run once it ends.
- **Row without a turn**: a request or a call whose `turn_id` is empty is a unit
  of its own, selected by its own `started_at`. Its request needs no turn to
  end, because the engine writes it once. It is never attached to a turn by its
  time. The title call of a new session can be such a request.
- **What is read**: the whole session. The bounds decide only what is published.
- **Pending units**: preview and import report the selected open turns as
  `open_turns` and the selected calls still pending as `pending_tools`
  ([Completion](#completion)). They need no declaration at `art run end`,
  because the totals of the Run are lower bounds in any case.

[Preview](../cli-design.md#preview-identity-and-selection) takes the version
from `session.version`. Its first and last turn bounds are the start points of
the units that publish records.

## Coverage proof

The fixture is a synthetic store: SQL statements under
`tests/fixtures/zcode-session/`, from which each test builds the store in a
temporary directory. Every column that the adapter does not read carries text
that must never reach a record. The tests require:

- **Records**: each request and each call exactly once, also after a replay of
  the same range.
- **Reconciliation**: rows that equal the `turn_usage` row for every complete
  turn, including one with only a compaction and one with a request and an
  automatic compaction; and `unreconciled_turns` for a turn without a request
  row, a turn with one row missing and a turn whose rows add up to less than its
  total.
- **Usage**: `missing_usage` and no usage field for a cancelled, a failed and a
  completed request with only zero counts, and the stated usage for a failed
  request with a count above zero.
- **Tool times**: only the execution for a call whose span holds a wait; for two
  calls that ran side by side, one followed by a slow hook, an active time equal
  to the time that one of them ran; and no times and a count in `unplaced_tools`
  for a call without `time_to_first_output_ms`.
- **Retries**: two records for a compaction whose first attempt failed and whose
  second succeeded.
- **Open turns**: nothing until the engine ends the turn, then every row once.
- **Stream recovery**: a call with a synthetic result stays pending after its
  turn has ended and is published once after the real result has replaced it. A
  real result that failed with `tool_execution_failed`, or was called off with
  `tool_cancelled` and the status `cancelled`, has no times, counts in
  `unplaced_tools` and gives the same records on a repeated import.
- **Ranges**: a bound inside a turn selects the whole turn or none of it, and a
  title request without a `turn_id` is selected by its own start.
- **Privacy**: no planted text, no session ID and no other column in any record.
