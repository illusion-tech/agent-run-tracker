# `opencode_session_store` (`src/adapters/opencode.rs`, `adapter_version = "opencode-session-store-0.1"`)
The source is `opencode_session_store`: the session store that OpenCode
keeps on the local machine. It is designed in #78.

## The store

OpenCode keeps one SQLite database per user, `<data-dir>/opencode.db`, which
the engine writes while a session runs. An import opens it read-only, in one
read transaction, so that recognition and the records it publishes are one
state of the store. One state is not a settled one: a message still
streaming, or a call that has not ended, may still change (Completion). Two
tables always hold what the adapter reads, and a third holds the parts of a
session since the engine split them out:

| Table | One row is | Columns read |
| --- | --- | --- |
| `session_v2` | one session | `id`, `version` |
| `session_message` | one message of a session | `id`, `type`, `seq`, `data`, of its `model.id`, `finish`, `rawFinish`, `error.type`, `cost`, `tokens` and `time` |
| `session_part` | one part of a message, when the session writes parts in rows | `message_id`, `type`, `data`, of its tool `id`, `name`, `state.status`, `state.error.type` and `time` |

Times are milliseconds since the Unix epoch. Prompts, message text, tool
arguments and results, titles, directories, `metadata`, `share_url`,
`providerID` and error messages are columns or JSON members the adapter does
not read, and never reach a record. The measured store of one machine holds
two layouts of a message's parts, split by the engine version that wrote the
session: sessions up to 2.1.4 hold them inline in the `content[]` of the
message `data`, sessions from 2.4.1 hold them in `session_part` rows. The
item shape is the same in both. A message with rows in `session_part` reads
those; one without reads its inline `content[]`. The two never hold the same
message.

## Recognition and engine

A file belongs to the source when `session_v2` and `session_message` exist
and hold the columns above. A file of the V1 message model of OpenCode 1.x
(`session`, `message` and `part` tables) fails before writes with
`unsupported_opencode_generation`; any other file fails with
`unsupported_opencode_store`. The store of a build of another channel,
`opencode-<channel>.db`, and the preview store `opencode-next.db`, hold
other schemas and are refused the same way: only `opencode.db` is read.

A row that cannot be read as this section maps it, such as a `data` column
that is not JSON, a message ID or call ID that is empty, a count that is not
a non-negative number, or a negative cost, fails before writes with
`invalid_opencode_row`. A usage that contradicts itself, such as a reasoning
count above its output, fails before writes with `opencode_usage_mismatch`.

The engine is named by `session_v2.version`, the version that wrote the
session, such as `2.4.6`. A session row without a version fails before
writes with `missing_engine_version`. The supported range starts at 2.0.0,
the first release of the `session_v2` message model; a session of an older
engine fails before writes with `unsupported_engine_version`. As for the
other sources, `harness_version` is what `art run start` declares and an
import never fills it from the store.

## Session

The store holds every session of the user, so an import names one:
`--source-anchor` gives its `ses_…` ID and is required
(`missing_source_anchor`), and a value that names no session fails with
`source_anchor_mismatch`. Records of other sessions are not read. Only the
digest of the session is published, in the namespace of this source.

A subagent is a session of its own: `session_v2.parent_id` names the
session that started it, and its messages and tool calls are rows of that
session, not of its parent's. Each session is imported into its own Run. The
Run of a child names the Run of its parent through `art run start --parent`;
nothing in a record states the relation. Preview and import report a session
with a parent as `subagent_session`. A forked session names its origin in
`fork_session_id`, which the adapter does not read: the history a fork
copied holds the same message and call IDs, so it is the same record
wherever it is imported, and a second import of it is refused as owned by
another Run (`record_owned_by_other_run`).

## Mapping

| Native evidence | Stored data |
| --- | --- |
| assistant message | One request, keyed by the message ID, which is also `native_event_id`; there is no `native_message_id`. `time.created` and `time.completed` are its start and end, and their difference is `request_latency_ms` (`Timing`). `model.id` is `raw_model_id`, as written; `model.providerID` is not read. `scope` is `run_self`, `metric_mode` is a delta, and there is no counter stream. `cost` is `cost_usd` with `cost_basis = sdk_estimated`, an estimate of the client. |
| assistant message with `finish` `stop`, `tool-calls` or `length` | A request with status `succeeded`. |
| assistant message with `finish` `error` and `error.type` `aborted` | A request with status `aborted`: the person interrupted the reply. |
| assistant message with `finish` `error` and any other `error.type`, such as `provider.transport` | A request with status `failed`. The error message is not read. |
| assistant message with `error` and a `finish` the contract does not name | A request with status `failed`, as above. |
| assistant message with a `finish` the contract does not name and no error | A request with status `incomplete` and the gap `unknown_request_status`. The engine stamps `stop`, `tool-calls`, `error` and `length`; no measured message is such. |
| assistant message without `finish` | A request still running, or one the engine never settled: pending while the session may still grow, and under `--finalize` published with status `incomplete`, the gap `missing_request_end` and its start time only (Ranges). |
| assistant message with `tokens` | The usage below. |
| assistant message without `tokens`, such as one that ended in an error | Unknown usage (`gap_reason = "missing_usage"`): the engine stamps tokens once the reply completes, and a failed reply states none. |
| `tool` item, inline or in `session_part` | One tool call, keyed by its call ID, which is also `native_event_id` and `native_item_id`; `request_id` is the entity of the request of its message. `time.created` and `time.completed` are its start and end (`Timing`). `tool_name` as written, `attempt_count = 1`, since the engine writes no retry of a call. |
| `tool` item with `state.status` `completed` | A call with status `succeeded`. |
| `tool` item with `state.status` `error` and `state.error.type` `aborted` | A call with status `cancelled`. |
| `tool` item with `state.status` `error` and any other error type | A call with status `failed`. |
| `tool` item with `state.status` `pending` or `running` | Pending while the session may still grow; `--finalize` publishes it with status `unknown`, the gap `missing_tool_result` and no times (Ranges). |
| `tool` item with a `state.status` the contract does not name, or none | A call with status `unknown`, the gap `unknown_tool_status`, and no start and no end. The engine states `pending`, `running`, `completed` and `error`. |
| part of another `type`, or an item of another `type` | Not read: text, reasoning, files and the bookkeeping of the agent loop publish nothing. |

- **Identity**: a record is keyed by its upstream ID alone, a request by its
  message ID and a tool call by its call ID. Neither the session anchor nor
  the message that carries a call takes part. A history a fork copied
  therefore stays one record (Session). An ID is one record in the whole
  data repository: a record belongs to one Run only, and a record owned by
  another Run is refused (`record_owned_by_other_run`). Records with the
  same identity and the same content are one record; different content under
  one identity fails before writes with `conflicting_record`.
- **Usage**: `tokens.input` is the uncached input of the reply, disjoint
  from `tokens.cache.read` and `tokens.cache.write`, so the source declares
  the partition semantics of Claude Code and MiniMax Code
  ([usage](../architecture.md)): `uncached_input_tokens` is `input`,
  `cache_read_input_tokens` and `cache_write_input_tokens` keep their names,
  and `input_tokens` is the three of them. `tokens.output` and
  `tokens.reasoning` map to `output_tokens` and `reasoning_output_tokens`,
  of which the latter is part of the former. A member the message does not
  state stays unknown, and a count is never guessed. `raw_usage` holds the
  token counts as above and numbers only: a member left out states nothing. The measurement below proves the
  semantics on one provider: per session the message sums equal the token
  rollups `session_v2` keeps, cache reads included, while `input` sums far
  below the cache reads (3.2 M against 339 M in the largest session), which
  cannot hold if `input` included them. The semantics of a provider whose
  `input` includes its cache reads is an open question of #78 and unmeasured.
- **Effort**: the three layers stay null. `model.variant` is `default` on
  every measured message and states no effort, and the store holds no
  service tier.
- **Timing**: a request starts at `time.created` and ends at
  `time.completed`; their difference is `request_latency_ms`. The end
  stamps when the stream closes and can follow `time.streamed` by the
  settlement of the reply; no measured message states an end before its
  start. A call is dated by `time.created` and `time.completed`, which span
  the call from its issue to its end, a wait for a free execution slot
  included: unlike ZCode, the store states no execution start of its own,
  and `ran` is the time the engine began running the call, which this
  version does not read. A request without `time.completed`, or a call that
  has not ended, publishes no end and no latency with the gap
  `missing_timestamp`.
- **Tool category**: the built-in tools record by name as for ZCode:
  `shell` is `shell_exec`, `read` is `file_read`, `write`, `edit` and
  `patch` are `file_write`, `grep`, `glob` and `list` are `search`,
  `webfetch` and `websearch` are `web_fetch`, `subagent` and `task` are
  `subagent_spawn`, and `skill` is `skill_load`. A name that carries `__`,
  the shape in which the engine names a tool of an MCP server, records as
  `mcp_call`; the naming of MCP tools is unmeasured on the machines of the
  measurement below, which hold none. Any other name is `opencode_tool`.
- **Completion**: the parts of a message settle when the reply completes,
  but a call can outlive it: a message states its `finish` when the model
  stream ends, and its calls run afterwards. A call still `running` or
  `pending` is therefore pending even in a finalized message, and a message
  without `finish` holds everything of it back (Ranges). A message is
  published once, by the import that first sees it settled; a later import
  of the same range publishes the calls that have ended since, and a replay
  that changes nothing writes nothing.
- **Coverage**: the store does not prove that it holds everything the
  engine counted: the token rollups of `session_v2` exceed the sums of the
  message rows in the measured sessions that were still running, and
  nothing states that a session holds every request the engine sent. A Run
  with OpenCode requests therefore has the coverage gap
  `transcript_unrecorded_calls`, as a Run of a session transcript, of
  MiniMax Code or of ZCode: each request keeps its exact usage and latency,
  while the Run's exact totals stay unknown and are lower bounds.

## Measured coverage

The contract rests on the store of one Windows x64 machine, read on
2026-12-13 with OpenCode 2.5.1 (sessions written by 2.0.15 to 2.4.6): 30
sessions, 3,561 messages and 248 part rows.

| Measure | Count |
| --- | ---: |
| Sessions; those with a `parent_id` | 30; 14 |
| Assistant messages, of which carrying `tokens` | 2,962; 2,905 |
| `finish` values: `stop`, `tool-calls`, `error`, `length`, unstamped | 248, 2,660, 58, 1, 34 |
| Errors by `error.type`: `provider.transport`, `aborted` | 55, 4 |
| Tool items, in `session_part` rows / inline `content[]` | 248 / 3,918 |
| Tool `state.status`: `completed`, `error`, `running` | 3,984, 72, 1 |
| Tool names | `shell` 3,934, `read` 26, `grep` 18, `glob` 6, `write` 4, `webfetch` 4, `websearch` 3, `subagent` 1, `skill` 1 (measured subset) |
| Sessions whose message token sums equal the `session_v2` rollups exactly | 12 of 30; every other session was still running, and each differs only by the messages it held in flight |
| Messages whose `tokens.input` is below `tokens.cache.read` | every message with a cache read |
| Rows with `fork_session_id` | 0 |
| Messages in both layouts at once | 0 |

## Ranges

`art ingest opencode` and `art ingest inspect opencode` take the bounds of
[Range import](ranges.md). Preview and import apply them alike. The unit is
a message.

- **Unit**: a range selects whole messages by `session_message.seq`,
  inclusive on both ends, and each selected message brings every tool call
  of its own. A call cannot be a unit: the store links a call to its
  message, and a message is what the engine settles as one. `seq` is a
  monotonic counter with gaps, so two bounds never overlap and a message
  falls in one range or the other.
- **Start point**: a message is selected by its own `seq`, which the engine
  stamps when the message is created and never rewrites.
- **The whole session is read, the selection is written**: recognition, the
  supported engine range and the session are judged on the whole session, as
  for every source ([Range import](ranges.md)), and a selected message gives
  the same records that the whole import gives.
- **Pending records**: a message without `finish` has not settled, and
  nothing it holds is published while the session may still grow (Completion).
  A call still `pending` or `running` is pending the same way, even in a
  settled message. `--finalize` states that the selected session will send
  no more requests: it publishes a pending message as it stands, with status
  `incomplete`, the gap `missing_request_end` and the start time it has, and
  a call still running with status `unknown`, the gap `missing_tool_result`
  and no times. Before then preview and import count the selected messages
  still pending as `pending_messages` and every call they leave unpublished,
  of pending messages and of settled ones, as `pending_tools`. Nothing is
  declared at `art run end` for them: the Run's totals are lower bounds in
  any case (`transcript_unrecorded_calls`).
- **Collecting a range again**: a later import of the same range publishes
  what was pending: the messages that have settled since and the calls that
  have ended since. A message is pending while it streams, whatever process
  reads the store, so one still running at an import is published by the
  next one.

## Coverage proof

The fixture is a synthetic store: SQL statements under
`tests/fixtures/opencode-session/`, from which each test builds the store in
a temporary directory. Its rows carry text that must never reach a record in
every member the adapter does not read. A test imports the store and
requires:

- each request and each tool call once, and once only after a replay of the
  same range;
- one message with its parts in `session_part` and one with its parts
  inline, the same records bar identity and times from either layout;
- a request and its call to state the request as the call's `request_id`;
- a request with `finish` `stop`, one with `tool-calls`, one with `error`
  and `provider.transport`, one with `error` and `aborted` and one with
  `length`, each with the status and the usage above;
- a request without `tokens` to carry `missing_usage` and no usage field;
- the usage of a request to state the input total as the three input
  categories, with the subsets the message states and none it does not;
- a call with `completed`, one with `error` and one with `error` and
  `aborted`, each with its own status, and a call without its end to carry
  no start and no end and the gap `missing_timestamp`;
- a message still streaming to publish nothing until it settles, then its
  request and its calls, once only after a replay;
- a settled message holding a call still running to publish the request and
  leave the call pending, then to publish the call once it has ended;
- `--finalize` to publish a streaming message as `incomplete` with
  `missing_request_end`, and a running call as `unknown` with
  `missing_tool_result` and no times;
- a bound to select the messages whose `seq` it names and no other, so two
  adjacent Runs collect each message once;
- a child session (`parent_id`) to report `subagent_session`;
- a store of the V1 tables to fail with `unsupported_opencode_generation`,
  a file that is no store to fail with `unsupported_opencode_store`, and a
  session the anchor does not name to fail with `source_anchor_mismatch`;
- no fragment of the planted text, no session ID and no member outside the
  columns above in any record.
