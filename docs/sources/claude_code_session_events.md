# `claude_code_session_events` (`src/adapters/claude_events.rs`, `adapter_version = "claude-code-session-events-0.1"`)

Reads the events that the platform keeps of a Claude Code cloud session, such as
the thread of a Claude project. Such a session leaves no transcript on the disk
of its machine, and its machine is discarded, so neither the
[transcript](claude_code_transcript.md) nor a local store can be read. The
design is recorded in
[#172](https://github.com/illusion-tech/agent-run-tracker/issues/172).

## Capture

`list_events`, a tool of the `claude-code-remote` server that a cloud session
can call, returns the events of a session in pages of at most 100. Without a
cursor it returns the newest events; `before_id` set to the `first_id` of a page
returns the page before it, and `has_more` is present while older events remain.
A session can read its own events and those of the other sessions of its user.

The input is one file with one or more pages, `{"ccr":{"data":[…],…}}`, as the
tool returned them:

- Pages may be in any order and may overlap. An event is read once.
- Text around the pages is skipped. The tool wraps the events of another session
  in a tag.
- A page left out cannot be detected in general. `unmatched_turns` and
  `turn_usage_mismatch` show some cases.
- `kinds` may be used if it keeps `system`, `user`, `assistant` and `result`.

The file must reach back to a `result` before the first selected turn
([Baseline](#baseline)).

The events hold the whole conversation: prompts, replies, tool arguments and
results. Keep the file in the session's own machine and delete it after the
import. Nothing of that text reaches a record or an error message.

## Recognition and engine

A file belongs to the source when it holds an object whose first key is `ccr`
and every such object has the array `ccr.data`. An empty file selects nothing.

The engine is `claude_code_version` of the `system` event `init`, which every
turn has. A build suffix such as `-ccs.sha…` is not part of the version. The
oldest supported engine is 2.1.288, the oldest that was measured.

| Code | Cause |
| --- | --- |
| `unsupported_session_events` | The file holds no page, a page has no `ccr.data`, or an event has no `created_at` |
| `invalid_json` | A page is cut off |
| `invalid_session_event` | A `result` lacks its IDs, `usage`, `modelUsage` or `duration_ms`, or a count is no whole number |
| `conflicting_record` | One event ID has two contents |
| `multiple_source_anchors` | The file holds several sessions and `--source-anchor` names none |
| `source_anchor_mismatch` | No event is of the session that `--source-anchor` names |
| `missing_engine_version` | The file holds a `result` and no `init` |
| `unsupported_engine_version` | An `init` states an older version, or none of three numbers |
| `missing_turn_baseline` | The totals before the first selected turn are unknown ([Baseline](#baseline)) |
| `turn_usage_mismatch` | A selected turn states more usage than its totals grew ([Usage](#usage)) |
| `inverted_range` | `--since-ms` is after `--until-ms` |

Every refusal happens before any write.

## Session

The session is `session_id` of the events. Only its digest is published, in the
namespace of `claude_code_transcript`: a transcript, an OTel log and the events
of one session describe the same session, so the data repository takes it from
one source only (`anchor_source_conflict`).

Subagents are part of the session. Their replies carry `parent_tool_use_id`, and
their usage is in the totals of the turn that ran them.

## Mapping

### Turns

A turn is what lies between two `result` events, and the later one ends it. A
turn starts `duration_ms` before the `created_at` of its `result`. The events of
a request state their input exactly but only a placeholder for their output, so
the source has no usage per request. Its usage record is one turn and one model.

| Native evidence | Stored |
| --- | --- |
| `result` that ends a turn, per model | `RequestCompleted`, metric mode delta, with the usage of the turn |
| `result` without usage and without a request or a compaction before it | None: the engine writes one when a session or a worker starts |
| `uuid` of the `result` | `native_event_id`; there is no `native_message_id` |
| Name of the model in `modelUsage`, without a context window such as `[1m]` | `raw_model_id` |
| Start and end of the turn | `started_at_ms`, `ended_at_ms`; latency and effort stay null |
| `terminal_reason` `aborted_streaming` or `aborted_tools` | Status `cancelled` |
| `subtype` `success` and `is_error` not `true` | Status `succeeded` |
| Any other `result` | Status `failed` |
| `subagent_stats.spawned` above zero, or a reply with `parent_tool_use_id` | Scope `run_tree` for the whole turn |
| Any other turn | Scope `run_self` |

A report counts these records as turns, never as requests: the number of
requests of a Run and their latencies are unknown.

### Usage

`result.usage` is the usage of the main loop in this turn. It leaves out
compactions and subagents. `result.modelUsage` is the running total of the
session per model and includes both. The usage of a turn is therefore the growth
of `modelUsage` since the `result` before it:

| `modelUsage` | Field |
| --- | --- |
| `inputTokens` | `uncached_input_tokens`; `input_tokens` stays null |
| `cacheReadInputTokens` | `cache_read_input_tokens` |
| `cacheCreationInputTokens` | `cache_write_input_tokens` |
| `outputTokens` | `output_tokens` |
| `thinkingTokens` | `reasoning_output_tokens` |
| `costUSD`, when `costBasis` is `list` or absent | `cost_usd` with `cost_basis = "sdk_estimated"`, rounded to 1e-9 |

- **Agent models.** Only a model that a request of the turn names is published:
  a reply of the main loop or of a subagent. For a turn that only compacted the
  context, it is the model of `init`. The engine also calls models for auxiliary
  work, such as the summary of a fetched page. Their growth is no part of the
  usage of a Run ([architecture section
  3.6](../architecture.md#36-what-a-runs-usage-counts)) and is counted in
  `auxiliary_totals`. An auxiliary call to a model that the turn also uses
  cannot be told apart and is included.
- **Check.** Without a compaction and a subagent, the growth equals
  `result.usage`. A growth above it that neither explains can belong to a turn
  that the file lacks. The turn then publishes only `result.usage`, without a
  cost, with the gap `unreconciled_turn`, and counts in `unreconciled_turns`. A
  growth below `result.usage` fails with `turn_usage_mismatch`.
- **Requests.** `begun_message_ids` lists the messages of a turn in newer
  engines. A selected turn with a listed message that the file lacks, or whose
  messages do not add up to the input of `result.usage`, counts in
  `unmatched_turns`. This changes no record.

### Baseline

The totals before a turn are those of the `result` before it. They survive a
restart of the worker, which writes a `result` with the restored totals.

- The first `result` of the file has none before it. Its turn starts at zero
  when its totals equal its own usage, or when it states no totals at all, as
  the first `result` of a session does. Otherwise the import fails with
  `missing_turn_baseline` when that turn is selected. Read one more page, or
  select from the next turn on.
- `/clear` starts the totals again. When a total shrank, or all of them equal
  the usage of the turn alone, the totals count from zero. When a total shrank
  and they do not equal it, the turn publishes only `result.usage`, with the gap
  `unreconciled_turn`.
- A turn that failed can state empty totals, as after a crash. Its usage is
  unknown (`missing_usage`), and the totals before it remain the baseline of the
  next turn.

### Tool calls

| Native evidence | Stored |
| --- | --- |
| `tool_use` block of a reply | `ToolCallCompleted` with its name, category `claude_tool`; the start is the `created_at` of the reply |
| `tool_result` with the same ID in the same turn | The end, and `failed` when `is_error` is `true`, else `succeeded` |
| No `tool_result` in the turn | Status `unknown`, no end, gap `missing_tool_result` |

`request_id` stays null, because no record is a request. A call of a subagent
has the scope `run_tree`. The time of a call can include a wait, such as for a
permission.

### Identity

A usage record is keyed by the `uuid` of its `result` and by its model, a tool
call by its `tool_use` ID.

### Coverage

A Run of this source always has the gap `transcript_unrecorded_calls`, and its
totals are lower bounds: nothing proves that a page is not missing, and the
usage of subagents has not been measured.

## Measured coverage

Measured from 2026-12-21 to 2026-12-23 on five threads of one Claude project,
with sessions from 2026-10-02 on and engines 2.1.288 to 2.1.357.

| Measure | Result |
| --- | --- |
| Turns whose messages add up to the input and cache counts of `result.usage` | 16 of 16 |
| Restarts of a worker after which the totals continued | 4 of 4 |
| Last totals of a thread and the usage that the platform states for it | equal |
| Turn with a compaction | its totals grew by 20,316 / 7,252,640 / 257,872 / 53,082 tokens (input, cache reads, cache writes, output), `result.usage` states 67 / 6,893,670 / 257,872 / 45,350 |
| Usage of a model that no reply names | seen in a turn that fetched five web pages |
| Tool calls with a result in their own turn, in three of the threads | 193 of 193 |
| Threads with a subagent | 0 |

That `modelUsage` includes subagents, that `/clear` resets it and that a crash
can leave it empty is stated by the documentation of the Agent SDK and was not
observed.

## Ranges

`art ingest claude-code-events` and `art ingest inspect claude-code-events` take
the bounds of [Range import](ranges.md).

- **Unit**: a turn, with its usage and its tool calls. Two Runs cannot share a
  turn.
- **Start point**: the start of the turn. Preview and import list the starts of
  all ended turns of the file in `turn_starts_ms`, so that a caller can take the
  bounds from them. The first turn of a Run is the last one that starts at or
  before `art run start`.
- **Open turn**: a turn without a `result` has no usage yet and is never
  published, so the source has no `--finalize`. A selected open turn is reported
  in `pending_requests`, the number of its messages and at least one, in
  `pending_tools`, and as `pending_tail_only`. Its start point is unknown until
  it ends; the selection uses the time of its `init`.
- **End of a Run**: the turn that ends a Run is open while `art run end` runs.
  End it as `partial` with `uncollected_tail`, and import the range again with
  `--run` once the turn has ended. `art run defer` does not take this source,
  because `art run finalize` cannot read the events again.

## Coverage proof

The fixture `tests/fixtures/claude-code-events/session.txt` holds two
overlapping pages of a synthetic session, the newer one first and inside a tag.
Every field that the adapter does not read carries text that must never reach a
record. The tests require:

- **Usage**: the growth of a plain turn, of a turn with a compaction and of a
  turn with a subagent on another model, and records that add up to the last
  totals of the session across a restart of the worker.
- **Auxiliary models**: no record for a model that no request names.
- **Baseline**: a refusal without one, zero for the first turn of a session,
  and only the usage of the turn when totals shrank without an explanation.
- **Failures**: an unknown usage after a crash, `cancelled` after an abort.
- **Open turns**: nothing until the turn has ended, then every record once.
- **Pages**: the same records in any order of the pages and with an event read
  twice.
- **Ranges**: whole turns, for adjacent Runs of one session.
- **One source**: `anchor_source_conflict` for a session whose transcript is
  already recorded.
- **Privacy**: no planted text and no session ID in any record or error.
