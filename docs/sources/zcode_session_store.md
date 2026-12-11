# `zcode_session_store` (`src/adapters/zcode.rs`, `adapter_version = "zcode-session-store-0.1"`)
The source is `zcode_session_store`: the usage tables of the session store
that ZCode keeps on the local machine. It is designed in #48.

## The store

ZCode has no export of its usage that keeps every request: its per-request
records rotate after a few files, and its event log keeps seven days. It
keeps one SQLite database per user, `<data-dir>/db/db.sqlite`, which the
engine writes while a session runs. An import opens it read-only, in one
read transaction, so that the selection, the reconciliation and the records
it publishes are one state of the store. One state is not a settled one:
whether a row may still change is judged by its turn (Completion). Four
tables hold usage, and the adapter queries no other table and no
column outside this list:

| Table | One row is | Columns read |
| --- | --- | --- |
| `session` | one session | `id`, `version` |
| `turn_usage` | one turn, written when the turn ends | `session_id`, `turn_id`, `status`, `started_at`, `model_request_count`, `tool_call_count`, `input_tokens`, `output_tokens` |
| `model_usage` | one attempt of a logical request | `session_id`, `turn_id`, `logical_request_id`, `attempt_index`, `query_source`, `model_id`, `variant`, `status`, `started_at`, `completed_at`, `duration_ms`, `input_tokens`, `output_tokens`, `reasoning_tokens`, `cache_creation_input_tokens`, `cache_read_input_tokens`, `computed_total_tokens`, `provider_total_tokens`, `retry_count` |
| `tool_usage` | one tool call | `session_id`, `turn_id`, `tool_call_id`, `tool_name`, `side_effect_scope`, `status`, `error_type`, `started_at`, `completed_at`, `duration_ms`, `time_to_first_output_ms` |

A turn is one user prompt and everything the engine did for it. Times are
milliseconds since the Unix epoch.

Prompts, messages, tool arguments and results, titles, directories, error
messages and the provider an account uses are columns of other tables or of
these rows, and never reach a record.

## Recognition and engine

A file belongs to the source when its `schema_migration` table names
`0010_usage_observability`, the migration of engine 0.15.0 that introduced
the three usage tables, and the four tables hold the columns above. Any
other file fails before writes with `unsupported_zcode_store`. The
structure is read from the migration list rather than from a version: on
the measured machine the engine went through eight core versions in four
months.

A row of the selected session that cannot be read as this section maps it,
such as a value of another type where the row should state a time or a
count, an empty `logical_request_id` or `tool_call_id`, or a negative
`attempt_index`, fails before writes with `invalid_zcode_row`.

The engine is named by `session.version`, the core version that wrote the
session, such as `0.18.4`. The store records no version of the Desktop app.
A session row without a version fails before writes with
`missing_engine_version`. The supported range starts at engine 0.16.9, the
oldest whose sessions hold request rows in the measured stores; a session
of an older engine fails before writes with `unsupported_engine_version`.
As for the other sources, `harness_version` is what `art run start`
declares and an import never fills it from the store. For
`z-ai/zcode/desktop` the caller declares the core version.

## Session

The store holds every session of the user, so an import names one:
`--source-anchor` gives its `session.id` and is required
(`missing_source_anchor`), and a value that names no session fails with
`source_anchor_mismatch`. Records of other sessions are not read. Only the
digest of the session is published, in the namespace of this source.

A subagent is a session of its own, and so is any other session that
another one started: `session.parent_id` names the session that started it,
and its requests and tool calls are rows of that session, not of its
parent's. Each session is imported into its own Run. The Run of
a child names the Run of its parent through `art run start --parent`;
nothing in a record states the relation. A session without request rows,
such as a child that ended before it sent one, publishes nothing.

## Mapping

| Native evidence | Stored data |
| --- | --- |
| `model_usage` row | One attempt of a logical request. `native_event_id` is its `logical_request_id`, a `#` and its `attempt_index`; there is no `native_message_id`. `started_at` and `completed_at` are its start and end, and `duration_ms` is `request_latency_ms`. `model_id` is `raw_model_id`, as written. `scope` is `run_self`, `metric_mode` is a delta, and there is no counter stream. The store states no cost, so `cost_usd` and `cost_basis` stay `null`. |
| `model_usage` row with `variant` | `variant` is `requested_effort`, as written: the word depends on the model family, `max` and `low` for GLM and `enabled` and `disabled` for the thinking switch of LongCat. `configured_effort` and `reported_effort` stay `null`. |
| `model_usage` row with `status` `cancelled` or `error` and every token count zero | A request with status `cancelled` or `failed` and unknown usage (`gap_reason = "missing_usage"`): the engine stores zero for an attempt whose provider sent no usage, which states nothing. Its times are kept. The 61 cancelled and 33 error requests of the measured stores are all such. |
| `model_usage` row with `status` `cancelled` or `error` and a token count above zero | A request with status `cancelled` or `failed` and the usage its row states. The engine keeps the usage a provider sends with a failed response and counts it in the turn's total, so it has the standing of the usage of a completed request. No measured row is such. |
| `model_usage` row with `status` `completed` and every token count zero | A request with status `succeeded` and unknown usage (`missing_usage`). A completed request always reads its prompt; the four such rows of the measured stores all state the `finish_reason` `other`, a column the adapter does not read. |
| `model_usage` row in a status the contract does not name | A request with status `incomplete`, no usage and the gap `unknown_request_status`. |
| `tool_usage` row | One tool call, keyed by `tool_call_id`, which is also `native_event_id` and `native_item_id`. The record states the time the tool itself ran: its start is `time_to_first_output_ms` before `completed_at`, its length is `duration_ms` and its end is that much later (Timing). `request_id` and `parent_tool_call_id` stay `null`: the store links a call to its turn and to no request. `tool_name` as written, `attempt_count = 1`, since the store states no retry of a tool. |
| `tool_usage` row with `time_to_first_output_ms` absent or below `duration_ms`, or with `status` `error` or `cancelled` and both zero | A call whose place in time the store does not state: the record has no start and no end, carries the gap `missing_timestamp`, is left out of the tool times, and is counted in `unplaced_tools`. The rule is judged on the row as it stands when it is read. In a later read 5 completed calls are such, all tools of an MCP server, and so is every one of the 384 calls that ended in an error. |
| `tool_usage` row with `status` `running` | Pending while the session may still grow; `--finalize` publishes it with status `unknown`, the gap `missing_tool_result` and no times (Ranges). |
| `tool_usage` row with `status` `error` and `error_type` `stream_recovery_interrupted_tool` | Pending while the session may still grow, in an ended turn too: the engine gave the call a synthetic result when a model stream broke, and the real result replaces it in the row when it lands (Completion). The status is judged together with the error type, since a real result that succeeds leaves the error type in the row. `--finalize` publishes it as it stands. |
| `tool_usage` row with `status` `completed` | A call with status `succeeded`. |
| `tool_usage` row with `status` `error` | `error_type` `tool_timeout` is `timed_out`; `tool_cancelled` and `permission_denied` are `cancelled`, since the call was called off or refused before it ran; anything else is `failed`. |
| `tool_usage` row with `status` `cancelled` | A call with status `cancelled`. The engine writes the status when the error that ended the call is a cancellation and no later settlement writes the row again: a call that is settled again states `error` with `tool_cancelled`, as all 43 such calls of the measured stores do, which hold no row with the status `cancelled`. |
| `tool_usage` row in a status the contract does not name | A call with status `unknown`, the gap `unknown_tool_status`, and no start and no end. The engine states four statuses: `running`, `completed`, `error` and `cancelled`. |

- **Identity**: a record is keyed by its upstream ID alone, a request by
  its `logical_request_id` with `attempt_index` and a tool call by its
  `tool_call_id`. Neither the session anchor nor the turn takes part.
  Both IDs are unique across sessions in the measured stores, 17,765
  call IDs and 15,623 request IDs, none twice and none in two sessions,
  and the store copies no row from one session into another. On every
  measured row `attempt_index` is 0 and a logical request holds one row
  (Retries). An ID is therefore one record in the whole data
  repository: a record belongs to one Run only, and a record owned by
  another Run is refused (`record_owned_by_other_run`).
- **Query source**: `query_source` is not mapped. Every request counts,
  whether the main loop (`main_turn`), a subagent (`subagent`, in the
  child's own session), a compaction (`compact`) or the call that writes
  the session title (`session_title`) sent it. A compaction is sent
  inside its turn and counts in the total of the turn; a title call does
  not. A title call carries the `turn_id` of its turn, or none when the
  session had no turn to give it, and follows its turn when it has one.
  The measured stores hold 45 title calls and 13 compactions beside
  15,596 other requests, and no request without a `turn_id`. The engine
  sends a title call once its turn has ended, which is why it always
  arrives late.
- **Retries**: a row is one attempt of a logical request. The engine
  retries an attempt that failed inside a request and counts the
  attempts in `retry_count`, without a row for each: `attempt_index` is
  0 on every row of the measured stores, and each of their 15,623
  logical requests holds one row. One path keeps attempts apart. A
  compaction whose prompt does not fit the context window is sent again
  as the same logical request with `attempt_index` raised, so the
  attempt that failed and the one that succeeded are two rows, each with
  a status, times and usage of its own, and two records. The start of
  each is that of its attempt. `retry_count` is not published.
- **Usage**: `input_tokens` is the prompt as the engine normalized it,
  cache reads included, and maps to `input_tokens`; `cache_read_input_tokens`
  and `output_tokens` keep their names. `uncached_input_tokens` stays
  absent, as for Codex: the engine derives the total from the provider's
  figures and discloses no uncached count of its own. The source declares
  no input semantics and follows the constraints that hold for every
  source. `cache_creation_input_tokens` and `reasoning_tokens` are published
  only when they are not zero: the provider of the measured GLM sessions
  returns `input_tokens`, `cache_read_input_tokens` and `output_tokens` and
  nothing else, so a zero in these two columns is the default of an absent
  field, never a disclosed zero. `raw_usage` holds numbers only: the token
  counts as above, a zero that stands for an absent field left out,
  `computed_total_tokens`, and `provider_total_tokens` when the row states
  it.
- **The engine's total**: `computed_total_tokens` equals input plus output
  on every measured row. A selected request whose total differs from that
  sum fails the import before writes with `zcode_usage_mismatch`, since the
  columns no longer mean what this contract maps.
- **Timing**: a request starts at `started_at` and ends at
  `completed_at`; on every measured row `duration_ms` is their
  difference, and it is what `request_latency_ms` states. A tool call is
  dated three times. `started_at` is when the engine issued the call.
  `completed_at` is when the call ended, once its output was serialized
  and the hooks that follow a call had run. `time_to_first_output_ms`
  counts back from `completed_at` to the start of the tool's own
  execution, and the engine writes the two in one write. The record
  takes that start, `duration_ms` as its length and the point
  `duration_ms` later as its end, so it states the time the tool itself
  ran and nothing else. Checked against the conversation store, which
  this source does not read, the start was exact for all of 17,789
  completed calls of a later read the same day. Between the issue and
  the start lies a wait, for a free slot of execution, a permission
  prompt or a person's answer, which the store does not label. In the
  measured stores the wait is 12 ms at the median and 63 ms at the 90th
  percentile, `AskUserQuestion` runs 5 ms and waits 44 s at the median,
  and in the two guarded sessions it exceeds 10 s for 53 of 847 calls.
  A selected call whose `duration_ms` exceeds its span fails the import
  before writes with `tool_duration_exceeds_span`. A call whose
  `time_to_first_output_ms` is absent or shorter than `duration_ms` has
  no stated place, and so has a call that ended in an error or a
  cancellation with both zero. The engine writes a synthetic result with
  both zero. A real result that fails or is called off after it replaces
  the error type and the end of the row but adds no running time, so the
  row cannot be told from a call that never ran, which states the same
  two zeros. Such a record carries no start and no end, declares the gap
  `missing_timestamp`, and is counted by preview and import in
  `unplaced_tools`, judged on the row as it stands when it is read. A
  request whose row states no `completed_at` or no `duration_ms` publishes
  a null end or a null latency with the same gap. The wait itself is not
  published. Preview and import
  report, as `question_wait_ms`, the time between the issuing of the
  `AskUserQuestion` calls and the start of their execution. It holds a
  wait for a free slot when other calls were issued with the question,
  so the caller decides whether to declare it with
  `art run end --known-wait-ms`. A permission prompt is not
  labelled either. The engine measures the wait and sends it with the
  tool result, but stores neither: while the call waits,
  `approval_status` reads `requested` and then `allowed`, and the write
  that completes the call sets it back to `none`, so it is `none` on
  every completed call. The wait stays in the time before the start,
  where nothing tells it from a wait for a free slot. In the check one
  call, issued 4 ms after an approved call and with no prompt of its
  own, waited 15.6 s beside that call's 15.5 s. Permission waits are
  therefore neither reported nor mapped. A refusal is kept: the call
  ends with `permission_denied`.
- **Tool category**: a name with the prefix `mcp__` is a tool of an MCP
  server whatever its scope, and so is a name without the prefix and
  without a `side_effect_scope`, such as `webReader` and `analyze_image`,
  since every built-in tool states a scope. Both record as `mcp_call`. The
  built-in tools record by name as for MiniMax Code: `Bash` is
  `shell_exec`, `Read` is `file_read`, `Edit` and `Write` are `file_write`,
  `WebFetch` and `WebSearch` are `web_fetch`, `Agent` is `subagent_spawn`
  and `Skill` is `skill_load`. Any other name is `zcode_tool`.
- **A call that starts a subagent**: `Agent` states the time the engine
  waited for the subagent when it waited, and a few hundred milliseconds
  when it did not: of 39 measured calls, 19 waited. The subagent's own
  requests and tool calls are records of its session and of its Run.
- **Completion**: the rows of a turn are settled when the engine ends it
  and writes its `turn_usage` row. Until then it may rewrite them. A
  compaction request that failed because its media was too large for the
  provider is sent again under the same row, which then states the
  second attempt: its status, times and usage replace those of the
  first. A tool call that has ended is written once more when the last
  call of its batch has ended, with its running time and possibly
  another status. One tool row may still change after the row of the
  turn. When a model stream breaks, the engine waits 250 ms for the
  read-only calls it ran during the stream, gives each that has not
  finished a synthetic result and carries on. The real call runs on, and
  when its result lands it replaces the synthetic one in the row,
  whatever the state of the turn by then. The store marks the synthetic
  state: the row states `error` with the `error_type`
  `stream_recovery_interrupted_tool`. Such a row is pending until
  another status or another error type replaces that state (Ranges): a
  real result that succeeds leaves the error type in the row, and one
  that fails or is called off leaves both timing columns zero (Timing).
  In the measured stores no request and no tool call of an ended turn
  ends after the turn, except a call that writes the session title,
  which the engine sends once the turn has ended and writes once, and no
  row states that error type. A turn is therefore published when it has
  ended, an open turn is pending, and so is a call in that state.
- **Duplicates**: records with the same identity and the same content are
  one record, and different content under one identity fails before writes
  with `conflicting_record`.
- **Coverage**: the store does not prove that it holds everything the
  engine counted. In a later read the same day, of 711 completed turns
  every one holds as many request rows as its own total states, and 16
  hold rows whose input and output add up to less than that total. A Run
  with ZCode requests therefore has the coverage gap
  `transcript_unrecorded_calls`, as a Run of a session transcript or of
  MiniMax Code: each request keeps its exact usage and latency, while
  the Run's exact totals stay unknown and are lower bounds.
- **Reconciliation**: `turn_usage` is the engine's own total of a turn.
  An import compares each selected turn that has one with its rows: the
  number of requests, the sums of input and output tokens and the number
  of tool calls, leaving `session_title` requests out as the engine
  does. A compaction is not left out: the engine counts it in the total
  of its turn, and a turn that holds nothing but a manual compaction
  states one request. In the later read all 711 completed turns equal
  their rows in requests and in tool calls, 695 in input and output, and
  of the 13 that hold a compaction 12 do. A turn that differs is counted
  in `unreconciled_turns`; preview and import report the count and
  change no record. The comparison shows what the store holds beside the
  engine's totals. It is no coverage verdict, since nothing states that
  a turn's total is complete either.

## Measured coverage

The contract rests on the stores of one Windows machine, read on
2026-12-11 with Desktop 4.2.0 and engine 0.18.4: 205 sessions, written by
engines 0.16.3 to 0.18.4, with request rows from 2026-10-14 on.

| Measure | Count |
| --- | ---: |
| Sessions; subagent children, and those with request rows | 205; 97, 41 |
| Requests, of which `completed`, `cancelled`, `error` | 15,665; 15,571, 61, 33 |
| Tool calls, of which `completed`, `error`, still running | 17,810; 17,429, 380, 1 |
| Turns, of which `completed`, `cancelled`, `error` | 824; 704, 99, 21 |
| Completed turns whose request count equals their rows, compactions counted (a later read the same day) | 711 of 711 |
| Completed turns whose input and output sums equal their rows (same read) | 695 of 711 |
| Completed turns whose tool count equals their rows (same read) | 711 of 711 |
| Completed turns that hold a compaction, and those equal to their rows (same read) | 13; 12 |
| Request rows whose `duration_ms` is their span | all |
| Completed tool calls whose `duration_ms` is their span | 0 of 17,449 |
| Rows with cache creation above zero | 0 |
| Rows with reasoning tokens above zero | 838, all `LongCat-2.5` |
| Requests that ended `completed` with every token count zero | 4 |
| Requests with `attempt_index` above zero | 0 |
| Requests and tool calls of an ended turn that end after it | 45 title calls, and no other |
| Completed calls whose start, `time_to_first_output_ms` before `completed_at`, equals the execution start the conversation store keeps (same read) | 17,789 of 17,789 |
| Completed calls with `time_to_first_output_ms` absent or below `duration_ms` (same read) | 5, all tools of an MCP server |
| Calls that ended in an error with the column below `duration_ms`, and with both zero (same read) | 285, and 99 |
| Error rows with both zero whose own execution window in the conversation store is empty (same read) | 99 of 99 |
| Tool rows with status `cancelled` (same read) | 0 |
| Tool rows stating `stream_recovery_interrupted_tool` (same read) | 0 |
| Requests with no `turn_id` (same read) | 0 |

## Ranges

`art ingest zcode` and `art ingest inspect zcode` take `--since-ms` and
`--until-ms`, times in milliseconds since the Unix epoch, both inclusive
and each optional, as for the other sources. Preview and import apply them
alike. The unit is a turn.

- **Unit**: a range selects whole turns, and each selected turn brings
  every request and tool call of its own. A request cannot be a unit: the
  store links a tool call to its turn and to no request, and in the
  measured stores another request starts between the end of the latest
  completed one and the start of 2,364 of 17,820 calls, the longest such
  interval being 43 hours.
- **A request with no turn**: a request whose `turn_id` is empty is a
  unit of its own. It is selected by its own `started_at`, published as
  read, and needs no turn to end, since the engine writes it once. It is
  not attached to a turn by its time. The measured machine holds no such
  request. The title call of a new session is sent with the trace of the
  session and none of a turn, so a store can hold one.
- **Start point**: a turn's start point is the `started_at` of its
  `turn_usage` row, the time of the user prompt that began it. The
  engine writes the row when the turn ends. Until then the turn has no
  start point: its first request starts after the prompt, by 50 ms at
  the median and by 8.2 s at most in the measured stores, so a turn
  ranged by the start of its first request would move to another Run
  once it ended. An open turn is therefore pending, and `--finalize`
  takes for it the earliest `started_at` among its rows (Pending
  records). No request of a turn starts after the next turn of its
  session begins. A bound that falls inside a turn therefore selects the
  whole turn or none of it: the turn belongs to the Run whose range
  holds its start, whatever the time of its later records.
- **The whole session is read, the selection is written**: recognition, the
  supported engine range, the session, the reconciliation and the links
  between rows are judged on the whole session as for an import without
  bounds, so a range never makes acceptable a store that the whole import
  rejects for what it is, and a selected turn gives the same records that
  the whole import gives. The checks of the write, duplicates in the target
  Run and records owned by another Run (`record_owned_by_other_run`), apply
  only to the records this import publishes.
- **Pending records**: a turn with no `turn_usage` row has not ended,
  and nothing it holds is published while the session may still grow,
  however complete its rows look: the turn has no start point yet and
  the engine may still rewrite its rows (Completion). A tool row in the
  synthetic state of a stream recovery is pending the same way, in an
  ended turn too: it is published once its real result has replaced the
  synthetic one. `--finalize` states that the selected session will send
  no more requests. It publishes what each open turn holds, with the
  earliest `started_at` among its rows as the turn's start point, a tool
  call still `running` with status `unknown`, the gap `missing_tool_result`
  and no times, and a row still in the synthetic state as it stands.
  Before then preview and import count the selected turns still open as
  `open_turns` and the selected calls still pending as `pending_tools`. A
  bound judges an open turn that has not ended by that same start point.
  Nothing is declared
  at `art run end` for them: the Run's totals are lower bounds in any
  case (`transcript_unrecorded_calls`).
- **Collecting a range again**: the target Run is chosen as for any
  import, by `--run` or the active Run of the worktree, never by the
  range; importing the range of a Run that has ended names it with
  `--run`. Adjacent Runs of one session use bounds that do not overlap.
  A later import of the same range publishes what was pending: the turns
  that have ended since, and a call that writes a session title, which
  the engine sends after its turn has ended. A turn is open while it
  runs, whatever process reads the store, so a turn still running at an
  import is published by the next one.

## Coverage proof

The fixture is a synthetic store: SQL statements under
`tests/fixtures/zcode-session/`, from which each test builds the store in
a temporary directory, together with the turn totals it states. Its tables
and rows carry text that must never reach a record in every column the
adapter does not read. A test imports the store and requires:

- each request and each tool call once, and once only after a replay of
  the same range;
- for every turn whose rows are complete, including one that holds
  nothing but a compaction and one that holds a request and an automatic
  compaction, a request count, an input, an output and a tool count
  equal to its `turn_usage` row;
- a turn with no request row, a turn with one row missing and a turn whose
  rows add up to less than its total, each to be counted in
  `unreconciled_turns`;
- a cancelled request, an error request and a completed request, each
  with every token count zero, to carry `missing_usage` and no usage
  field, and a failed request with a token count above zero to publish
  that usage;
- a tool call whose span holds a wait to publish its execution and its
  own running time only;
- two calls that ran side by side, one followed by a slow hook, to give
  a time they were active together equal to the time one of them ran;
- a call with `time_to_first_output_ms` absent to carry no start and no
  end and to be counted in `unplaced_tools`;
- a compaction request whose first attempt failed and whose second
  succeeded, as two records;
- an open turn to publish nothing until the engine ends it, then every
  row of it, and once only after a replay;
- a call in the synthetic state of a stream recovery to stay pending
  after its turn has ended, then to be published once its real result
  has replaced the synthetic one, and once only after a replay of the
  same range;
- a call whose real result failed with `tool_execution_failed` after a
  synthetic one had taken its place, and one whose real result was
  called off with `tool_cancelled` and leaves the status `cancelled`:
  each read for the first time in its final state, to carry no start and
  no end and to count in `unplaced_tools`, and a repeated import to
  publish the same records;
- a bound inside a turn to select the whole turn or none of it;
- a completed title request with no `turn_id` to be selected by its own
  start in a bounded import and published once only after a replay;
- no fragment of the planted text, no session ID and no column outside the
  table above in any record.
