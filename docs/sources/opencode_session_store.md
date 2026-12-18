# `opencode_session_store` (`src/adapters/opencode.rs`, `adapter_version = "opencode-session-store-0.1"`)
The source is `opencode_session_store`: the session store that OpenCode
keeps on the local machine. It is designed in #78, whose measurement and
design are revised by the source review of PR #79 against OpenCode v2.5.1.

## The store

OpenCode keeps one SQLite database per user, `<data-dir>/opencode.db`, which
the engine writes while a session runs. An import opens it read-only, in one
read transaction, so that recognition and the records it publishes are one
state of it. One state is not a settled one: a message still streaming, or a
call that has not ended, may still change (Completion). Two tables always
hold what the adapter reads, and a third holds the parts of a session since
the engine split them out:

| Table | One row is | Columns read |
| --- | --- | --- |
| `session_v2` | one session | `id`, `parent_id`, `fork_session_id`, `fork_boundary`, `version` |
| `session_message` | one message of a session | `id`, `type`, `seq`, `data`, of its `model.id`, `finish`, `error.type`, `tokens` and `time` |
| `session_part` | one part of a message, when the session writes parts in rows | `message_id`, `type`, `data`, of its tool `id`, `name`, `state.status`, `state.error.type` and `time` |

Times are milliseconds since the Unix epoch. Prompts, message text, tool
arguments and results, titles, directories, `metadata`, `share_url`,
`providerID`, `credentialID`, `cost` and error messages are columns or JSON
members the adapter does not read, and never reach a record. The measured store of one
machine holds two layouts of a message's parts, split by the engine version
that wrote the session: sessions up to 2.1.4 hold them inline in the
`content[]` of the message `data`, sessions from 2.4.1 hold them in
`session_part` rows. The item shape is the same in both. A message with rows
in `session_part` reads those; one without reads its inline `content[]`. The
two never hold the same message.

## Recognition and engine

A file belongs to the source when `session_v2` and `session_message` exist
and hold the columns above. A file of the V1 message model of OpenCode 1.x
(`session`, `message` and `part` tables) fails before writes with
`unsupported_opencode_generation`; any other file fails with
`unsupported_opencode_store`. The store of a build of another channel,
`opencode-<channel>.db`, and the preview store `opencode-next.db`, hold
other schemas and are refused the same way: only `opencode.db` is read.

A row that cannot be read as this section maps it, such as a `data` column
that is not JSON, a message ID or call ID that is empty, or a count that is
not a non-negative number, fails before writes with `invalid_opencode_row`.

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
with a parent as `subagent_session`.

A fork is a session of its own too: `fork_session_id` names the session it
was forked from and `fork_boundary` names the message of that session the
fork kept history through. The engine copies that history into the fork under
**new message IDs**, keeping the original `seq`, times and `data`, while the
tool calls it copies keep their original call IDs
(`SessionProjector.projectFork`, OpenCode v2.5.1). A copied history therefore
cannot be recognized by its identity, and importing it again would count its
usage twice and rebind its calls' request links. A copied message is
recognized by its ID: the engine builds it as the fork event's ID plus `_`
and the copied `seq` (`SessionMessage.ID.fromEvent(event.id) + "_" + seq`),
while a message the engine created itself is `msg_` plus an ascending
identifier that holds no underscore. **Copied history is not published**: it
belongs to the Run of the session it was copied from. Only the messages the
fork adds of its own are published. Preview and import report a fork as
`forked_session` and count the copied messages a selection holds as
`copied_history`; a selection that holds only copied history publishes
nothing.

## Mapping

| Native evidence | Stored data |
| --- | --- |
| assistant message | One request, keyed by the message ID, which is also `native_event_id`; there is no `native_message_id`. `time.created` and `time.streamed` are its start and end, and their difference is `request_latency_ms` (`Timing`). `model.id` is `raw_model_id`, as written; `model.providerID` is not read. `scope` is `run_self`, `metric_mode` is a delta, and there is no counter stream. |
| assistant message with `finish` `stop`, `tool-calls` or `length` | A request with status `succeeded`. |
| assistant message with `finish` `error` and `error.type` `aborted` | A request with status `aborted`: the person interrupted the reply. |
| assistant message with `finish` `error` and any other `error.type`, such as `provider.transport` | A request with status `failed`. The error message is not read. |
| assistant message with `error` and a `finish` the contract does not name | A request with status `failed`, as above. |
| assistant message with a `finish` the contract does not name and no error | A request with status `incomplete` and the gap `unknown_request_status`. The engine stamps `stop`, `tool-calls`, `error` and `length`; no measured message is such. |
| assistant message without `finish` | A request still running, or one the engine never settled: pending while the session may still grow, and under `--finalize` published with status `incomplete`, the gap `missing_request_end` and its start time only (Ranges). |
| assistant message with `tokens` | The usage below. |
| assistant message whose `tokens` counts are all zero or absent | Unknown usage (`gap_reason = "missing_usage"`): the engine writes zero for every count a provider left out (`SessionUsage.tokens`), which states nothing. |
| `compaction` message of any `status` | Not read as a request: the message is an operation's evidence, not a call's ([Compaction](#compaction)). |
| `tool` item, inline or in `session_part` | One tool call, keyed by its call ID, which is also `native_event_id` and `native_item_id`; `request_id` is the entity of the request of its message. `time.created` and `time.completed` are its start and end (`Timing`). `tool_name` as written, `attempt_count = 1`, since the engine writes no retry of a call. |
| `tool` item with `state.status` `completed` | A call with status `succeeded`. |
| `tool` item with `state.status` `error` and `state.error.type` `aborted` | A call with status `cancelled`. |
| `tool` item with `state.status` `error` and any other error type | A call with status `failed`. |
| `tool` item with `state.status` `pending` or `running` | Pending while the session may still grow; `--finalize` publishes it with status `unknown`, the gap `missing_tool_result` and no times (Ranges). |
| `tool` item with a `state.status` the contract does not name, or none | A call with status `unknown`, the gap `unknown_tool_status`, and no start and no end. The engine states `pending`, `running`, `completed` and `error`. |
| part of another `type`, or an item of another `type` | Not read: text, reasoning, files and the bookkeeping of the agent loop publish nothing. |

- **Identity**: a record is keyed by its upstream ID alone, a request by its
  message ID and a tool call by its call ID. Neither the session anchor nor
  the message that carries a call takes part. A fork's copied history holds
  new message IDs and is not published (Session), so nothing of it is
  counted twice. An ID is one record in the whole data repository: a record
  belongs to one Run only, and a record owned by another Run is refused
  (`record_owned_by_other_run`). Records with the same identity and the same
  content are one record; different content under one identity fails before
  writes with `conflicting_record`.
- **Usage**: only the output side of a reply is published. The engine stores
  `tokens.output` as the **visible** output, the total minus the reasoning,
  and `tokens.reasoning` beside it (`SessionUsage.tokens` of OpenCode v2.5.1
  takes `Usage.visibleOutputTokens`). The two are disjoint components of the
  total output, so `output_tokens` is their sum and
  `reasoning_output_tokens` is `tokens.reasoning`, published when it is above
  zero (a stored zero is the default of a count a provider left out). A
  message that states only one of the two keeps the total unknown. The
  regression of a reply whose reasoning exceeds its visible output, such as
  `output = 2, reasoning = 8` under a total of 10, is a normal request.
- **Input usage is not published**: the stored input counts are not always
  the provider's metered usage. Before writing, the engine runs
  `contextSizedTokens` (`SessionUsage.record` of OpenCode v2.5.1): when the
  effective context size differs from the prompt, it adds the difference to
  `input` or scales `input` and `cache` to fit. The official tests cover both
  directions: a metered input of 240,000 stored as 120,000 (Anthropic server
  fallback) and 60,000 stored as 250,000 (Google Interactions). The message
  keeps no `contextTokens` flag, so neither an exact value nor a lower bound
  is recoverable. `input_tokens`, `uncached_input_tokens`,
  `cache_read_input_tokens` and `cache_write_input_tokens` therefore stay
  unknown on every request of this source, each request declares the gap
  `input_usage_unproven`, and the stored counts are kept in `raw_usage` as
  numbers only, as evidence of what the store states and not as metered
  usage. The output counts are not touched by that adjustment and are
  published as above. The source declares no input semantics
  ([usage](../architecture.md)).
- **Cost is not published**: the engine writes `cost` either from what the
  provider said it charged (`Usage.cost.source = "provider"`, an actual
  charge) or from the model catalog's estimate, and the message keeps no
  source flag (`SessionUsage.record`). A record therefore states no
  `cost_usd` and no `cost_basis`, and no amount reaches `raw_usage`: an
  actual charge must not pass as an estimate in a public record. A
  recomputation from a price list is a later source version's work.
- **Effort**: the three layers stay null. `model.variant` is `default` on
  every measured message and states no effort, and the store holds no
  service tier.
- **Timing**: a request starts at `time.created` and ends when the provider
  response body ended, `time.streamed`, which the engine writes before it
  settles the tools of the step (`SessionMessage.Assistant.time`). Their
  difference is `request_latency_ms`. `time.completed` comes after the step
  waited for its tools, captured a snapshot and published `Step.Ended`, so
  it is not the latency of a model request: a reply that streamed in 10
  seconds and then ran a tool for 120 states 130 seconds between `created`
  and `completed`. `completed` only confirms that the message has settled
  (Completion). A message without `time.streamed` publishes no end and no
  latency, with the gap `missing_timestamp`. A tool call keeps its own span,
  `time.created` to `time.completed`, which starts when the engine issued
  the call and includes a wait for a free execution slot.
- **Tool category**: the built-in tools record by name as for ZCode: `shell`
  is `shell_exec`, `read` is `file_read`, `write`, `edit` and `patch` are
  `file_write`, `grep`, `glob` and `list` are `search`, `webfetch` and
  `websearch` are `web_fetch`, `subagent` and `task` are `subagent_spawn`,
  and `skill` is `skill_load`. Every other call records as `opencode_tool`
  and keeps its name as written. **What the store cannot prove**: the tool
  item keeps only the effective name of the registry and drops the registry
  namespace (`message-updater.ts` writes `id`, `name`, `state` and `time`; no
  tool record of the measured store carries a namespace), so it holds no
  evidence of where a call outside the built-in catalog came from. The
  official tests show the ambiguity in both directions: the MCP naming entry
  `direct_echo` and `context_7_resolve_library_id` (`McpTool.name`, a single
  underscore) and plain plugin tools named `shell_like` and `plain_typed`
  are indistinguishable shapes in the store. No call is classified as
  `mcp_call` without source evidence, and no name shape stands for one; a
  later source version may classify when the store carries that evidence.
- **Completion**: the parts of a message settle when the reply completes,
  but a call can outlive it: a message states its `finish` when the model
  stream ends, and its calls run afterwards. A call still `running` or
  `pending` is therefore pending even in a finalized message, and a message
  without `finish` holds everything of it back (Ranges). `time.completed`
  marks the message as settled for that judgement; it is not the request's
  end (`Timing`). A message is published once, by the import that first sees
  it settled; a later import of the same range publishes the calls that have
  ended since, and a replay that changes nothing writes nothing.
- **Coverage**: the store does not prove that it holds everything the
  engine counted, and some model requests leave no message at all. The
  call that titles a session and the generate helper bill their usage into
  the session rollups alone (`SessionEvent.UsageRecorded`, `source`
  `title`, `generate` and their kin): no row names them, so no request
  record can. A summary the compaction precomputes in the background bills
  its usage into the rollups when it runs; applied later, that same usage
  joins the cumulative usage of the compaction that reuses it — the same
  spend, not a new call and not a second bill — and unreused it is seen
  only in the rollups. All of this usage is missing from the observed
  totals — one reason the `session_v2` rollups exceed the sums of the
  message rows. A compaction
  message holds the cumulative usage of an operation of zero to several
  calls and publishes none of it at request grain ([Compaction](#compaction)).
  A Run with OpenCode requests therefore has the coverage gap
  `transcript_unrecorded_calls`, as a Run of a session transcript, of
  MiniMax Code or of ZCode: each request that the store names keeps the
  exact usage and latency **its own evidence states** — the total output
  where both components are present ([Usage](#usage)), the latency where
  `time.streamed` is present ([Timing](#timing)) — while the Run's exact
  totals stay unknown and the observed usage is their lower bound.

## Compaction

A compaction is an operation, and its message is an operation's evidence:
the cumulative `tokens` and `cost` of the calls it made, the status of the
operation, the model the summary was applied with and the time the engine
started the operation. It is not call evidence, and the official flows
show one operation holding any number of calls — and a hook supplying
usage without a call at all:

- a hook can supply the summary with **no call at all**, and it may
  declare usage alongside it: `fromHook` accepts `supplied.tokens` and
  bills them. The official test completes a compaction whose request list
  is empty. Even a non-zero `tokens` and `cost` therefore state no engine
  call;
- a first summary that misses the template is followed by a **nudge
  request**, and the message keeps the cumulative usage of both calls;
- a summary generated on **another model** can be held and applied later:
  the official cross-model test shows one call made by the old model while
  the completed message is written with the current `model`.

Four shapes result, and the store cannot tell them apart: a hook with no
usage (0 calls), a hook with usage (0 calls), a plain summary (1 call) and
a nudge retry (2 or more).

What the projection does about it:

- **No request record.** A request record claims one model call. Zero, one
  and several calls are indistinguishable in the store, so a record would
  raise the request lower bound the Run reports in the case that made none,
  and `transcript_unrecorded_calls` cannot retract a record already
  written. Only independent call evidence generates a single model
  request; the store keeps none.
- **Call count, per-call status and the split of the usage stay
  unknown.** The cumulative usage is not published at request grain and
  does not enter the observed totals: it is missing from them. The Run's
  exact totals stay unknown, and the observed usage is a lower bound of
  what the engine spent. Nothing in the message proves a call happened: a
  hook declares
  usage with its summary, so the presence of `tokens` or `cost` separates
  nothing — not a hook from a call, and not one call from two.
- **The model and the time are the operation's.** `model` may name a model
  that generated none of the usage (the held-summary case), and
  `time.created` is when the engine started the operation, which can
  follow the generation a held summary already finished. Neither is a
  request's model or start, and neither is published.

Recording the cumulative usage itself needs a record kind that states an
operation rather than a call. Until an additive event type or per-call
evidence arrives — Claude Code transcripts have the latter: the compaction
calls of a transcript sit in `subagents/model-calls/calls.jsonl.record` as
`model_call` attachments with `source=compact`, their `sent` and `came`
paired per call, which is what the
[Claude Code transcript contract](claude_code_transcript.md) reads — a
compaction stays unrecorded. A `running` compaction is not pending either:
it holds no records to publish.

**Adapter version**: a record keeps the adapter version of the rules that
wrote it, and a record whose shape is unchanged keeps its version with no
migration. This source writes `opencode-session-store-0.1`; compaction
writes no records, so the source has no second version. A future
operation-level record kind would carry its own, and the data repository's
readers and validator upgrade before such records are shared.

## Measured coverage

The contract rests on the store of one Windows x64 machine, read on
2026-12-19 with OpenCode 2.6.4 (sessions written by 2.0.15 to 2.6.4). The
compaction rules rest on the official message model and flows
(`SessionMessage.Compaction`, `SessionCompaction`), not on a measured
compaction: no read has caught one yet. The 2.6.4 schema adds
`credentialID` to the assistant and compaction messages and six tables
beside the three the adapter reads; none is read, and no table holds
per-request usage beside `session_message` — `session_v2` keeps the
session-level rollups, which the adapter does not publish.

Every count below is one read-only transaction taken on 2026-12-19 with
OpenCode 2.6.4, so the denominators agree.

| Measure | Count |
| --- | ---: |
| Sessions; those with a `parent_id`, with `fork_session_id` | 30; 14, 0 |
| Messages | 4,038 (assistant 3,393, idle 264, user 187, synthetic 174, system 13, `model-switched` 6, `location-switched` 1, compaction 0) |
| Assistant messages carrying `tokens` | 3,329 of 3,393 |
| `finish` values: `stop`, `tool-calls`, `error`, `length`, unstamped | 267, 3,061, 63, 1, 1 (sums to 3,393) |
| Errors by `error.type`: `provider.transport`, `aborted` | 59, 4 (sums to the 63 errored) |
| Tool items, in `session_part` rows / inline `content[]` | 725 / 3,918 |
| Tool `state.status`: `completed`, `error`, `running` | 4,554, 88, 1 (sums to the 4,643 tool items) |
| Tool items carrying a registry `namespace` | 0 of 4,643 |
| Assistant `time` shapes: `(created, streamed, completed)`, with `firstToken`, without `streamed`, in flight | 2,868, 517, 7, 1 (sums to 3,393) |
| Messages whose `tokens.input` is below `tokens.cache.read` | every message with a cache read |
| Messages in both layouts at once | 0 |
| v2.5.1 reading (2026-12-13, separate reads): sessions / messages / part rows | 30 / 3,561 / 248 |

The fork rule rests on the official copy implementation
(`projector.ts`), not on a measured fork: the measured store holds none.

## Ranges

[Preview](../cli-design.md#preview-identity-and-selection) reads the
selected session's `session_v2.version`. Its `range.first_seq` and
`range.last_seq` exclude copied history and messages still pending.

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
  stamps when the message is created and never rewrites. A fork keeps the
  `seq` of the history it copied, so a bound never separates a copy from the
  original: the copy is not published whatever the bound names (Session).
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
  still pending as `pending_messages`, every call they leave unpublished as
  `pending_tools`, and the copied messages of a fork as `copied_history`.
  Nothing is declared at `art run end` for pending records alone: a Run that
  holds requests of this source carries `transcript_unrecorded_calls` and
  its totals are lower bounds. A selection that records no request at all —
  only compactions — adds no gap of its own; declare it at the end (`art run
  end --status succeeded --completeness partial --gap-reason
  transcript_unrecorded_calls`).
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
  `length`, each with the status above;
- a reply whose reasoning exceeds its visible output, such as
  `output = 2, reasoning = 8`, to publish the total output 10 and the
  reasoning 8, not to fail;
- a request whose stored input counts come from the two context-sizing
  scenarios of the official tests to publish no input field and to declare
  `input_usage_unproven`, with its stored counts in `raw_usage` only;
- a request without `tokens` to carry `missing_usage` and no usage field;
- a `compaction` of every shape the official flows produce — one whose hook
  supplied the summary with no call, with and without usage declared beside
  it, one whose usage is the cumulative
  total of a nudge retry, one whose summary was generated on another model
  and one still `running` — to publish no request, no tool call and no
  part of its usage, and to leave the Run's request counts and lower
  bounds unchanged;
- no `cost_usd`, no `cost_basis` and no amount in any record;
- a call with `completed`, one with `error` and one with `error` and
  `aborted`, each with its own status, and a call without its end to carry
  no start and no end and the gap `missing_timestamp`;
- a reply whose stream ended long before its tool did to publish the
  request latency the stream states, not the step;
- the real names of the official MCP tests (`direct_echo`,
  `context_7_resolve_library_id`) and of the official plugin tests
  (`shell_like`, `plain_typed`) to keep their names and record as
  `opencode_tool`, with no name shape guessed to stand for an MCP call, and
  a built-in name as its own category;
- a forked session with a copied plain-text history and a copied tool
  history to publish none of the copies and every message the fork added,
  and a replay to write nothing again;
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
