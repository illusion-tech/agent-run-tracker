# `claude_code_session_events` (`src/adapters/claude_events.rs`, `adapter_version = "claude-code-session-events-0.1"`)

Reads the events that the platform keeps of a Claude Code cloud session, such as
the thread of a Claude project. Such a session leaves no transcript on the disk
of its machine, and its machine is discarded, so neither the
[transcript](claude_code_transcript.md) nor a local store can be read. The
design is recorded in
[#172](https://github.com/illusion-tech/agent-run-tracker/issues/172).

ART releases before 0.11.0 reject these records. Move the version that a data
repository checks with to 0.11.0 or later before you publish a Run that holds one.

## Capture

`list_events`, a tool of the `claude-code-remote` server that a cloud session
can call, returns the events of a session in pages of at most 100. Without a
cursor it returns the newest events. `before_id` returns the page that ends with
the event before the one named, and `has_more` is present while older events
remain. A session can read its own events and those of the other sessions of its
user.

The input is one file with one or more pages, `{"ccr":{"data":[…],…}}`, as the
tool returned them or as the harness saved them, which can be the `text` of a
content block:

- Pages may be in any order and may overlap. An event is read once. Events are
  ordered by their full `created_at`, which is finer than a millisecond, and at
  one time by the order in the pages that hold them.
- Text around the pages is skipped. The tool wraps the events of another session
  in a tag.
- Two pages **connect** when they share an event: an event in both of them, or
  one that they name in `first_id` or `last_id`. Turns can be missing between
  pages that do not connect, and nothing in them would show it. A `before_id` of
  the second event of a page, not the first, returns a page that connects.
- `kinds` may be used only if it keeps `system`, `user`, `assistant` and
  `result`.

The pages of the selected turns must connect with each other and reach back to a
`result` before the first of them ([Baseline](#baseline)).

The events hold the whole conversation: prompts, replies, tool arguments and
results. Keep the file in the session's own machine and delete it after the
import. Nothing of that text reaches a record or an error message.

## Recognition and engine

A file belongs to the source when it holds an object whose first key is `ccr`,
and every such object has the array `ccr.data`. An empty file selects nothing.

The engine is `claude_code_version` of the `system` event `init`, which every
turn has. A build suffix such as `-ccs.sha…` is not part of the version. The
oldest supported engine is 2.1.287, the oldest that was measured.

| Code | Cause |
| --- | --- |
| `unsupported_session_events` | The file holds no page, a page has no `ccr.data`, or an event has no `created_at` |
| `invalid_json` | A page is cut off |
| `invalid_session_event` | A `result` lacks its IDs, `usage`, `modelUsage` or `duration_ms`, or a count is no whole number |
| `conflicting_record` | One event ID has two contents |
| `multiple_source_anchors` | The file holds several sessions and `--source-anchor` names none |
| `source_anchor_mismatch` | No event is of the session that `--source-anchor` names |
| `missing_engine_version` | A selected turn has no `init` near its start ([Turns](#turns)) |
| `unsupported_engine_version` | An `init` states an older version, or none of three numbers |
| `unconnected_pages` | Turns of the range can lie between two pages that do not connect ([Ranges](#ranges)) |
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

Every turn begins with one `system` event `init` and ends with one `result`. A
turn starts `duration_ms` before the `created_at` of its `result`. The events of
a request state their input exactly but only a placeholder for their output, so
the source has no usage per request. Its usage record is one turn and one model.

The `result` lists the messages that the main loop began in the turn
(`begun_message_ids`). Only a listed message is the turn's, with the calls that
it made, the subagents that it launched and their calls. Nothing else proves
that: when the file lacks an `init`, the events of the turn before come just
before those of the turn, and its messages can state the very same counts. An
older engine writes no list. Its turns publish what the `result` states and
nothing of the messages: no tool call, and only the usage of the main loop
([Usage](#usage)).

A turn needs an `init` no more than a second earlier than its start, or one that
only messages of its list follow, and all of them. Otherwise it is refused
(`missing_engine_version`), because its engine is not known. Pages that were read
without some `kinds` can lack it.

A turn can lack its `result`, such as when the worker stopped in it. The next
turn begins at its own `init`, so it takes neither the tool calls nor the usage
of the turn before. Nothing of the interrupted turn is published. It counts in
`interrupted_turns`.

| Native evidence | Stored |
| --- | --- |
| `result` that ends a turn, per model | `RequestCompleted`, metric mode delta, with the usage of the turn |
| `result` without usage that states no request (`num_turns` 0), or that follows neither a request nor a compaction | None: the engine writes one when a session or a worker starts. Its totals are a reading ([Baseline](#baseline)). |
| `uuid` of the `result` | `native_event_id`; there is no `native_message_id` |
| Name of the model in `modelUsage`, without a context window such as `[1m]` | `raw_model_id` |
| Start and end of the turn | `started_at_ms`, `ended_at_ms`; latency and effort stay null |
| `terminal_reason` `aborted_streaming` or `aborted_tools` | Status `cancelled` |
| `subtype` `success` and `is_error` not `true` | Status `succeeded` |
| Any other `result` | Status `failed` |
| `subagent_stats.spawned` above zero, or a reply with `parent_tool_use_id` | Scope `run_tree` for the whole turn |
| Any other turn | Scope `run_self` |

Preview and report count these records as `turn_usage_records`, never as
requests: the number of requests of a Run and their latencies are unknown.

### Usage

`result.usage` is the usage of the main loop in this turn. It leaves out
compactions and subagents. `result.modelUsage` is the running total of the
session per model and includes both. A turn is therefore recorded as the growth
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
  a reply of the main loop or of a subagent. For a turn that made no request in
  the main loop, such as one that only compacted the context, it is the model of
  `init`. The engine also calls models for auxiliary work, such as the summary
  of a fetched page. Their growth is no part of the usage of a Run
  ([architecture section 3.6](../architecture.md#36-what-a-runs-usage-counts))
  and is counted in `auxiliary_totals`.
- **Requests.** The file must hold every message that the turn lists, and their
  input and cache counts must add up to those of `result.usage`. A turn that
  states usage and does not pass counts in `unmatched_turns`. A request that the
  file lacks can name any model, so neither the models of the turn nor a restart
  of the totals is known then. The turn publishes only `result.usage`, as for an
  unproven growth, with the model `unknown`.
- **No list.** A turn that states usage and lists no message, as of an older
  engine, does not pass either. Its model is known only when the totals name one
  model alone, because they count every request of the session. The turn then
  keeps a growth that is exactly `result.usage`, with its cost, and otherwise
  publishes only `result.usage`. With more models in the totals, the model is
  `unknown`.
- **Check.** Without a compaction and a subagent, the growth of the models of
  the main loop equals `result.usage`, and the record states it exactly. A
  growth below it fails with `turn_usage_mismatch`. A growth above it needs a
  compaction or a subagent in the turn.
- **Unseparated growth.** The engine can call a model that the turn uses for
  auxiliary work as well, and the totals do not tell such a call from a
  compaction or a subagent. So the growth of the main model above
  `result.usage`, and any growth of a model that only subagents used, can hold
  more than the usage of the agent. The record of that model then states no
  usage and no cost. It has the gap `unseparated_turn_usage`, the growth in
  `raw_usage` with its `cost_usd`, and in `observed_usage` what is proven:
  `result.usage` for the model of the main loop, nothing for that of a subagent.
  Reports count only `observed_usage`, as a lower bound.
- **Unproven growth.** The growth is not known to be the turn's own in these
  cases:
  1. It is above `result.usage`, and either no compaction or subagent explains it,
     or the main loop used several models, of which nothing tells the shares.
  2. Since the last reading there was an interrupted turn, a failed turn without
     totals, or a reply to the subagent of an earlier turn.
  3. The `init` is more than a second earlier than the start.

  A compaction or a subagent explains nothing in the last two cases. The turn
  keeps the growth only if it is exactly `result.usage`. Otherwise it publishes
  only `result.usage`, without a cost, with the gap `unreconciled_turn`, and counts
  in `unreconciled_turns`. The model of this one record is `unknown` when the main
  loop used several or when the turn did not pass the check of its requests.

### Baseline

The totals before a turn are those of the `result` before it, in the same page
or in pages that connect. A session starts with a `result` with empty totals,
and a worker that restarts writes one with the restored totals.

- A turn without a `result` before it has no baseline, even when its totals
  equal its own usage: another model can hold usage from before it. When it is
  selected, the import fails with `missing_turn_baseline`. Read the page before
  it, or select from the next turn on.
- `/clear` starts the totals again. When the totals of the main loop equal
  `result.usage` and counted something before, the totals of every model count
  from zero. When a total shrank and they do not equal it, the growth is
  unproven ([Usage](#usage)).
- A turn that failed can state empty totals, as after a crash. Its usage is
  unknown (`missing_usage`). The totals before it remain the baseline of the
  next turn, whose growth is then unproven, because it can hold the usage of the
  failed turn.

### Tool calls

| Native evidence | Stored |
| --- | --- |
| `tool_use` block of a reply | `ToolCallCompleted` with its name, category `claude_tool`; the start is the `created_at` of the reply |
| `tool_result` with the same ID in the same turn | The end, and `failed` when `is_error` is `true`, else `succeeded` |
| No `tool_result` in the turn | Status `unknown`, no end, gap `missing_tool_result` |

A call belongs to the turn only if a message that the turn lists made it or
launched the subagent that did ([Turns](#turns)). Without a list, no call is
published.

`request_id` stays null, because no record is a request. A call of a subagent
has the scope `run_tree`. The time of a call can include a wait, such as for a
permission.

### Identity

A usage record is keyed by the `uuid` of its `result` and by its model, a tool
call by its `tool_use` ID. A record of a turn also claims the turn, so one turn
belongs to one Run file whatever models its records name
([Claims](../architecture.md#claims)). Which Run that is does not depend on the
order of the imports ([Ranges](#ranges)).

What a turn publishes depends on its own events and the readings before it, not
on the other pages of a file. A file that lacks some of these events can still
give other records for a turn than a complete file. The writer and `art validate`
therefore refuse two usage records of one turn that hold the same usage
(`turn_usage_conflict`), by what each record covers:

| Usage record | Covers | Can be held beside |
| --- | --- | --- |
| Complete | What the main loop used of one model | Complete records of other models, and records that prove nothing |
| `unseparated_turn_usage` with `observed_usage` | All that the main loop used | Records that prove nothing |
| `unseparated_turn_usage` with `raw_usage` alone | Nothing that a report counts | Both of the above |
| `unreconciled_turn`, `missing_usage` | The whole turn | No other usage record of the turn |

### Coverage

A Run of this source always has the gap `transcript_unrecorded_calls`, and its
totals are never exact: nothing proves that the platform kept every event, and
the usage of subagents has not been measured. They are lower bounds: a report
never counts usage that can be an auxiliary call. These cases leave usage out of
a report:

- A compaction or a subagent. What the totals grew by is in `raw_usage` of the
  record alone ([Usage](#usage)). `unseparated_turn_usage` is a lower-bound gap,
  so a Run that misses nothing else needs no action.
- A subagent outlives its turn. When a later turn holds replies of it, neither
  they nor their usage are published.
- The engine computes a compaction ahead. Its usage is then in the totals of a
  turn before the one that shows the compaction. Nothing in that turn explains
  the growth, so only `result.usage` is published, as `unreconciled_turn`.

## Measured coverage

Measured from 2026-12-21 to 2026-12-23 on five threads of one Claude project,
with sessions from 2026-10-02 on and engines 2.1.287 to 2.1.357.

| Measure | Result |
| --- | --- |
| Turns whose messages add up to the input and cache counts of `result.usage` | 20 of 20 |
| Complete turns with exactly one `init`, before every other event of the engine | 16 of 16 |
| Ended turns whose `result` lists their messages, by the engine of their `init` | 2.1.288: 0 of 2; 2.1.357: 3 of 3, each with exactly the messages of the file |
| Pages whose events are in the order of `created_at`, which has microseconds | 3 of 3 |
| Pages that share an event with the page before them after a `before_id` of their second event | 10 of 10 |
| Sessions whose newest 100 events begin within a turn that has ended | 2 of 3 |
| Restarts of a worker after which the totals continued | 4 of 4 |
| Last totals of a thread and the usage that the platform states for it | equal |
| Turn with a compaction | its totals grew by 20,316 / 7,252,640 / 257,872 / 53,082 tokens (input, cache reads, cache writes, output), `result.usage` states 67 / 6,893,670 / 257,872 / 45,350 |
| Turn before one whose compaction took 0.3 seconds | its totals grew by 2,157 / 373,786 / 441 / 5,723 tokens more than `result.usage` states |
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
- **Start point**: the start of the turn.
- **Run of a turn**: a turn belongs to the Run that was active when it began. If
  none was, as in the turn in which a session starts its first Run, it belongs to
  the first Run that started in it. When one Run ends and the next one starts in
  one turn, the whole turn is therefore the first one's, with the work done for
  the second. A Run that starts and ends in a turn of another Run has no usage of
  its own.
- **Bounds of a Run**: `art ingest inspect claude-code-events --turns` lists the
  turns of a Run, from the newest pages that connect. `--since-ms` takes the
  start of the Run, `--until-ms` its end, if it has one, and
  `--previous-ended-ms` the end of the Run before it in the same session, if
  there was one. The turns are those that ended after the start and began before
  the end, without those that had begun when the Run before it ended. ART cannot
  find that Run itself: no record states the session of a Run that has no
  import yet. The listing refuses no turn. The field `refusal` of a turn is the
  code with which an import that selects it fails.
- **Result of the listing**: `since_ms` and `until_ms` are the bounds that select
  these turns. `since_ms` lies between the start of the first turn and that of
  the turn before it. It stays the same after an open turn has ended, so that a
  later import takes the same range. `read_before_id` is the `before_id` of the
  next page to read. It is null once the file reaches back to a `result` before
  the start of the Run, to a turn of the Run before it, or to the start of the
  session. It is there also when the newest page lies within one long turn, or
  holds no event that this source reads.
- **Pages apart**: an older page that does not connect may stay in the file. A
  turn that lies between it and the pages after it began before the first turn
  that ends in those pages. An import whose range starts later takes the file. A
  range that reaches further back is refused (`unconnected_pages`). The listing
  makes the same check with the bounds that it returns: as long as an import with
  them would fail, the first turn has this `refusal`, and `read_before_id` leads
  to the older page. A listing with a null `read_before_id` and no `refusal`
  gives bounds that an import of the same file takes.
- **Open turn**: a turn without a `result` has no usage yet and is never
  published, so the source has no `--finalize`. A selected open turn is reported
  in `pending_requests`, the number of its messages and at least one, in
  `pending_tools`, and as `pending_tail_only`. Its start point is unknown until
  it ends. The selection uses the time of its `init`.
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
- **Lower bounds**: for a turn with a compaction and an auxiliary call to its own
  model, only `result.usage` in the tokens and the cost of every report, in JSON,
  Pretty and Compact, and no growth of a subagent's model.
- **Auxiliary models**: no record for a model that no request names.
- **Baseline**: a refusal without one, also when the totals equal the turn;
  totals that began again; and only the usage of the turn when totals shrank
  without an explanation. A model that an earlier turn used is not counted again
  for a subagent.
- **Boundaries**: a refusal when a turn can be missing between two pages, and
  none for a range after that gap; no tool call and no usage of a turn without a
  `result` in the next one; and only the usage of the turn after a failed turn
  without totals and for a reply to the subagent of an earlier turn. A
  compaction explains neither, and does not divide a growth between two models
  of the main loop. A turn without an `init` of its own is refused.
- **Missing events**: a synthetic session, with and without lists of messages,
  that lacks any one or two of its events, any three around an interrupted turn
  with the same input just before another one, or any one kind of them. Each turn
  is refused or counts exactly its `result.usage`, also after the whole session
  was imported on top, and no turn has a tool call of another one. A missing
  request of the main loop leaves the model `unknown`, also when the totals seem
  to have begun again.
- **No list**: no tool call; the model and the cost of a turn only when the
  totals name one model; and the same records whatever replies the file lacks.
- **Identity**: every pair of records of the table in [Identity](#identity), and
  no turn in two Runs, in the writer and in the validation.
- **Failures**: an unknown usage after a crash, `cancelled` after an abort.
- **Open turns**: nothing until the turn has ended, then every record once.
- **Pages**: the same records in any order of the pages, with an event read
  twice, from content blocks, and with a reply and a `result` of one millisecond
  on two pages.
- **Ranges**: whole turns, for adjacent Runs of one session. The listing leads
  from the newest page of a long session to the turns of a Run and no further,
  also from a page within one long turn. A turn in which one Run ended and the
  next one started goes to the first, in both orders of their imports, and the
  second gets its later turns. For any older page beside the newest pages and
  Runs at every place, an import takes the bounds of a listing that refuses
  nothing and gives its turns, and following `read_before_id` leads to it.
- **Counts**: the same `turn_usage_records` in the preview and in the report, and
  no requests.
- **One source**: `anchor_source_conflict` for a session whose transcript is
  already recorded.
- **Privacy**: no planted text and no session ID in any record or error.
