# Harness Adapter Guide

Versioned adapters translate raw harness logs or telemetry streams into normalized, redacted `schema_version = 2` `EventEnvelope` records (see architecture section 6).

## 1. Existing Adapters

### 1.1 `codex_cli_jsonl` (`src/adapters/codex.rs`, `adapter_version = "codex-jsonl-0.3"`)

Parses Codex CLI JSONL event logs (`turn.started`, `turn.completed`, `item.started`, `item.completed`).

- **Cumulative token snapshots**: `turn.completed` emits session-cumulative usage, so the adapter marks `metric_mode = cumulative_snapshot`, `scope = session_total`, and attaches a full `CounterStreamKey` scoped by `(source, source_anchor, counter_start_time)`. A thread keeps one counter across model and reasoning-effort changes, so the key carries no model or effort dimension; each request still records its own model. The upstream thread owns the counter; the Run and ART session are attribution only, so one counter spans Runs and worktrees.
- **Entity ID reuse across restarts**: Codex reuses `item.id` (e.g., `item_0`) across `item.started`/`item.completed` and resets numbering on process restart.
  - `ingest_event_id` is anchored to `(source, source_anchor, execution, logical_record_ordinal)`—strictly decoupled from `native_item_id`. The anchor comes from `thread.started.thread_id`; a log without it needs `--source-anchor`.
  - One thread can hold several executions (`exec`, then `exec resume`), and each stdout log counts records from 0. Stdout names no execution, so every import needs `--execution-id`: one stable value per execution output, reused when that output is replayed or copied. Only its digest is published.
  - `request_id` and `tool_call_id` are `{run_id}:` plus the record key, so they use the same anchor, execution and ordinal.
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
checks usage from the same upstream session across Runs of the target
repository. The session's source anchor identifies it on any path, machine
or producer. If later evidence invalidates a published summary or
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

For a given Run and source anchor, each import joins its selected range with the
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

Keep the same lower bound and source on retries. An unfinished last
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
source, the public source anchor and the ordinal. The anchor is a digest of
the upstream session ID, read from `session_meta` or from a response's own
`session_id`, so the session ID itself stays private. A `thread_id` is checked
for consistency but never anchors records, so a late `session_meta` cannot move
responses that a shorter prefix already identified. A log without a session ID
needs `--source-anchor`. Session metadata, account details, messages, call arguments and result
bodies are excluded. Source parse errors omit the raw input and filename.

### 1.2 Claude Code (`src/adapters/claude_code.rs`, `adapter_version = "claude-code-0.4"`)

Parses flat OTel / SDK records (`claude_code_otel`) and CLI stream JSONL
(`claude_code_stream_json`). The latter can include a final `result`
summary for the run tree. Keep summaries separate from individual requests.

- **Input categories**: Claude Code reports input in three disjoint categories and never an input total. The adapter records only what upstream discloses: `uncached_input_tokens`, `cache_read_input_tokens` and `cache_write_input_tokens`, with `input_tokens` absent. The projection derives the input total under the partition semantics of the source, after a counter has attributed each category (architecture sections 3.2 and 6.3), so a derived total is never attributed as if it had been disclosed.
- **Parallel tool-call deduplication**: Preserves `native_message_id` from `message_id` so the storage layer deduplicates token usage across parallel tool calls sharing one assistant message.
- **Subagent scope isolation**: Maps `includes_subagents = true` to `scope = run_tree` and `false` to `scope = run_self`. In stream JSONL, a `result` and the snapshots of other turns report disjoint usage, so they add up into the tree usage of the Run. A flat OTel `run_tree` record summarizes usage that `run_self` records of the same anchor also report, so it replaces them in the tree usage of that anchor. `TelemetryDb::task_summary` weighs tree usage against own usage plus child Runs field by field (architecture section 3.2).
- **Summary facts**: a stream-json `result` publishes one record per fact it states, each disclosing only what upstream states (architecture section 6.2). Its identity names the fact and the disclosed fields, so copies of one `result` that state more or fewer fields describe the same facts and merge field by field:

  | Upstream field | Upstream meaning | Record |
  | --- | --- | --- |
  | `usage` | token usage of the turn's top-level agent loop | turn record `<locator>:turn:<fields>`, `run_self`, delta; only when it states a token field |
  | `model_usage_since_last_result` | per model token usage and cost since the previous `result` of the process, subagents included | one model record per model, `<locator>:model:<model>:<fields>`, `run_tree`, delta |
  | `modelUsage` | per model running totals of the call, subagents included; restored on resume, reset by `/clear` | one cumulative reading per model, `<locator>:model_total:<model>:<fields>`, metric `claude_code.result.model_usage`, partial with `unknown_initial_baseline` |
  | `total_cost_usd` | running total cost of the call, subagents included | cumulative reading `<locator>:cost_total:<fields>`, metric `claude_code.result.total_cost` |
  | timestamp, `duration_ms`, `duration_api_ms` | when the `result` was written, how long the call took, its API duration | time record `<locator>:time:<fields>`, `run_tree`; `duration_ms` is `run_duration_ms`, never a request latency |
  | the assistant messages of the turn | their last streamed usage | one message record per message, `<locator>:message:<id>:<fields>`: a message of a subagent, which `usage` does not count, `run_tree`; a top-level message, which `usage` counts, `run_self` |

  Deltas and running totals are published side by side as distinct facts. A cumulative reading is owned by the anchor and ordered by when its `result` was written, as any copy of the `result` discloses it, so a running total read by several `result`s of one session counts once. A model record and a model running total state the model their identity names, and a running total reads the counter of that model; the rule set rejects any other (`invalid_unit_record`). The per-model deltas include the turn's usage and its messages and no other record (`identity::TreeRecords::Unit`), so a turn, its messages and its models never count twice, while the finalized snapshots of another turn without a `result` add beside them. Without per-model deltas, a top-level message proves, field by field, a lower bound of the turn, so a field that `usage` leaves undisclosed keeps what the messages streamed. All facts of one `result` share an observation unit claim, and each message record also claims its upstream message: a turn that ends without a `result` (at a conversation reset, or by `--finalize`) publishes the same message under its native ID, so one message is counted once in its Run, and another Run cannot claim it.
- **Conversation reset**: a `conversation_reset` line that names `new_conversation_id` ends one upstream session and starts the one it names. Each part of the stream is parsed as a log of its own session, and the session that was reset is finalized at the reset; an explicit `--source-anchor` applies to the first part. Lines of different sessions without a reset between them remain one log of several sessions and are rejected (`multiple_source_anchors`).
- Reported SDK estimates use `cost_basis = sdk_estimated`. Actual bills must stay private.
- **Entity keys**: `request_id` and `tool_call_id` are `{run_id}:` plus the record's `ingest_event_id`, which carries the source and record kind. An OTel event and a stream-json result with the same native ID therefore never share an entity key; records of one message or tool call still share one claim and merge into one request or tool call (architecture section 6.2).
- **Streaming and `--finalize`**: stream-json assistant snapshots change while a message streams, and a `tool_use` may still receive its result. Both wait for a `result` event. A terminal `result`, successful or not, ends the turn: tool calls still open then become partial records. A `result` is dated by its own evidence only, never by `system.init`, so a copy holding only the `result` is the same record as in the full log. Pass `--finalize` only after the log stops growing: the last snapshot of each message then becomes a partial request, and an open tool becomes a partial record under the same identity as its closed form.
- **Optional session evidence**: a record with a native ID needs no anchor. Its anchor is corroboration only: a replay with and without it is the same record, while two different anchors or different usage conflict. When a replay supplies the anchor of a record first written without one, the writer appends a `source_anchor_evidence` record, so a later, different anchor still conflicts.
- An OTel delta with `message_id` but no `event_id` is keyed by the message, so a trimmed copy of the log finds the same record. Cumulative readings are never keyed by the message, because one message may report several readings.
- A per-request delta that names a message claims it in the whole data repo: two Runs never hold the same message.

### Claude Code session transcript

`src/adapters/claude_transcript.rs`, `adapter_version =
"claude-code-transcript-0.1"`. It is the only Claude Code source LaneFlow
uses: Desktop and the interactive CLI both write it.

Claude Code writes one session transcript per session, plus one file per
subagent under the session's `subagents/` directory. Desktop and the CLI
write the same format. `art ingest claude-code` recognizes it as the
source `claude_code_transcript`, version `claude-code-transcript-0.1`, by
its envelope: `user` and `assistant` records that carry `sessionId`, `uuid`
and `parentUuid`. Whether `api-request` records are present plays no part.
A file that mixes this envelope with stream-json or OTel records fails
before writes with `mixed_transcript_records`, judged record by record:
every transcript record that has a `uuid` also has `sessionId`, so a record
with a `uuid` and no `sessionId` is foreign, as is a `user` or `assistant`
record without the envelope. A record that has neither, such as a file
history entry, belongs to the transcript.

ART serves LaneFlow and supports the engines LaneFlow runs, not every
release: the supported range starts at Claude Code engine 2.1.335. A file
whose `user` or `assistant` records name an older engine in `version` fails
before writes with `unsupported_engine_version`. Older engines wrote
messages while they streamed and could leave usage short of the final
count, which this contract does not model.

The anchor is `sessionId`; only its digest is published. A subagent file
keeps the session ID of its parent, so it has the same anchor. A file may
hold records of several sessions: a session derived from another, such as
a fork, copies the records of its parent into its own file and appends its
own. Each record belongs to the session it names, and an explicit
`--source-anchor` must agree with every session the file names. Copied
records keep their native IDs, so they are the same claims as in the
parent's file: a Run of the derived session that is not the parent's Run
needs a range that leaves the copied records out.

Every record names the Claude Code engine that wrote it in `version`, and
`entrypoint` names the entry, such as `claude-desktop` or `cli`. The engine
updates apart from the Desktop app, whose own version the transcript never
records. For `anthropic/claude-code/desktop`, `harness_version` is therefore
the engine version from `version`, never the Desktop app version.
`entrypoint` follows the environment that launched the engine: a CLI run
started from a Desktop terminal also writes `claude-desktop`. It therefore
never decides the harness; `harness_id` is the one `art run start`
declares.

| Native evidence | Stored data |
| --- | --- |
| `assistant` records sharing one `message.id` | One request, keyed by `message.id`, which is also `native_message_id`. Each record holds one content block and is dated when that block finished streaming. Usage and `stop_reason` come from the records of the message; the four input and output categories map as in the stream-json source. |
| `api-request` | Optional. When present, the start of the request whose messages name it in `requestRef`, and `requested_effort` from `params.output_config.effort`. |
| `assistant.effort` | `configured_effort`. `perTurnEffort` stays unmapped until its meaning is known, and `reported_effort` stays `null`. |
| `tool_use` blocks | One tool call per `tool_use` ID, with `request_id` set to the request of the message that holds the block. A tool may start, and its result may be written, before the later blocks of its message. It is published with that request once its result exists, never before it, so a written tool always has its request; with `--finalize`, a tool without a result is published with status `unknown`. |
| `api-request` that no message names | An attempt with unknown usage and status `incomplete`, published with `--finalize`. Only evidence that names the attempt makes it `failed` or `cancelled`; a later attempt for the same turn, or a `system` record with `subtype = api_error` before it, names no attempt and proves no outcome. |
| `assistant` with `isApiErrorMessage` or model `<synthetic>` | Not a request: the harness wrote it in place of a response, so no API call produced it. |
| `cost-state` | Not imported. It holds running totals of the process since `startTime`, restarts on resume, and also counts calls the transcript does not record. |

- **Terminal evidence**: a record of the message that states a non-null
  `stop_reason` is terminal, and the usage of the message is the usage of
  its last terminal record. A record without `stop_reason` is a snapshot,
  and its usage is only a lower bound.
- **Completion**: a message is complete once it has a terminal record and a
  record that carries `sessionId` and is not one of its blocks or one of
  its tool results follows its last block; a record without `sessionId`
  proves nothing about the message; only then is its request published. With `--finalize`,
  the file has stopped growing, so every message not yet published is
  published: a message with a terminal record as when a later record had
  followed it, with the usage of its last terminal record and the end of
  its last block; a message without one as a partial request whose usage
  is the lower bound of its last snapshot. The request is therefore the same
  however the log is cut, whether the engine writes the blocks of a message
  together or one by one. Supported engines write them together after the
  message ends, every block terminal and with the same usage, but that is
  observed behavior, not a guarantee.
- **Time**: a request ends when its last block finished streaming, the
  latest timestamp among its records; that is the end this metric
  measures, not the end of the response. It starts at its `api-request`,
  and `request_latency_ms` is the difference. Without that record the
  start and latency stay `null`, and the request is partial with
  `gap_reason = "missing_request_start"`; a file without any `api-request`
  is imported the same way. `missing_result_event` never applies to this
  source.
- **Subagents**: records with `isSidechain = true` belong to a subagent that
  has no session of its own, so they are `run_tree` records of the Run they
  are imported into, as subagent messages are in the stream-json source.
  The session file and each subagent file are imported separately; records
  are keyed by native IDs, so they never collide.
- **Claims**: the source claims its own messages, as every source does
  (architecture section 6.2). A file read earlier as stream-json is imported
  again from its original transcript, not merged with the earlier records.
- **Coverage**: the transcript does not record every API call of the
  process, so the usage it yields for a Run is a lower bound. A Run with
  transcript requests has the coverage gap `transcript_unrecorded_calls`:
  each request keeps its exact usage and latency, while the Run's exact
  totals and its request count stay unknown.
- **Ranges**: identities do not depend on record positions, so a range
  only selects records. The range options are those of the stream-json
  source.

Acceptance for the adapter:

- One message with two blocks gives the same request count, tokens, end
  and latency when the log is imported whole, cut after the first block
  and then imported whole, and rebuilt into SQLite.
- A message whose first block is a snapshot, followed by another record and
  then its terminal block, publishes nothing when the log is cut before the
  terminal block, and one request with the terminal usage and end once a
  record outside the message follows or the whole file is imported with
  `--finalize`, the same as a whole import and a rebuild.
- When the last line of a file is a terminal block: while the file grows,
  an import without `--finalize` publishes nothing for that message; once it
  has stopped, an import with `--finalize` publishes one request with the
  usage of the last terminal record and the end of the last block, its start
  following the time rule. A stopped file that holds only snapshots of the
  message publishes, with `--finalize`, one partial request that keeps the
  observed usage as a lower bound.
- A transcript file that names an engine older than 2.1.335 fails before
  writes with `unsupported_engine_version`.
- An attempt with evidence that names its failure, an attempt with only its
  `api-request`, and a request that succeeds after a retry give a `failed`
  attempt, an `incomplete` attempt and one succeeded request.
- A transcript with and without `api-request` records is read as a
  transcript, a stream-json log as stream-json, and a file mixing both,
  even one `user` or `assistant` record without the envelope or one record
  with a `uuid` and no `sessionId`, fails before writes. A file history
  entry after the last block of a message is accepted and publishes
  nothing for it without `--finalize`.
- At every cut of a message with a tool, including one right after its
  tool result, a written tool has its request, and a Run with a written
  tool reports its request count as unknown, in SQLite as in the log.
- A Run known only from one transcript request reports that request's
  usage as observed, while its exact totals and request count stay unknown,
  whether imported whole, replayed while growing or rebuilt.
- A subagent attempt that no message answers is a request attempt, not a
  usage summary of the tree.

### 1.3 `antigravity_transcript` (`src/adapters/antigravity.rs`, `adapter_version = "antigravity-transcript-0.2"`)

Parses Google Antigravity Desktop / CLI / IDE local JSONL transcripts (`<app-data-dir>/brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl` or `transcript.jsonl`).

- **Input token normalization**: `PLANNER_RESPONSE.input_tokens` represents uncached fresh input tokens (excluding `cache_read_tokens`). The adapter computes `input_tokens = uncached_input + cache_read_tokens + cache_write_tokens` only when `uncached_input` is present (never promoting `cache_read_tokens` into a complete `input_tokens` total when `input_tokens` is missing), preserves `None` for unsplit fields (`cache_write_input_tokens`, `reasoning_output_tokens`), and marks `completeness = partial` (`gap_reason = "missing_usage"`) whenever either `input_tokens` or `output_tokens` is unknown.
- **Model & effort normalization**: Splits known effort suffixes (e.g., `gemini-4-neon-medium` -> `model_id = "google/gemini-4-neon"`, `requested_effort = "medium"`) and tracks `<USER_SETTINGS_CHANGE>...</USER_SETTINGS_CHANGE>` blocks (outside `<USER_REQUEST>`) in `USER_INPUT` for `configured_effort` while preserving decimal version numbers (e.g., `Gemini 2.5 Pro (High)`); `reported_effort` remains `None`.
- **Second-level approximate request latency**: For `PLANNER_RESPONSE` turns with `tool_calls`, derives `ended_at_ms` and `request_latency_ms` from the earliest paired `GENERIC` step start timestamp. Final text-only turns without `tool_calls` leave `ended_at_ms` / `request_latency_ms` as `None` and mark `completeness = partial` (`gap_reason = "missing_response_end_timestamp"`).
- **In-flight tail deferral & `--finalize`**: While a transcript is still growing, a trailing `PLANNER_RESPONSE` with missing `GENERIC` tool results is deferred rather than written as an immutable `dangling_tool` (preventing content conflicts or tool double-counting on subsequent re-imports). Pass `--finalize` only when the session has ended/aborted and no further log lines will be appended.
- **Tool calls & `ui_status`**: Pairs `PLANNER_RESPONSE.tool_calls` positionally with following `GENERIC` steps, extracts `Created At` / `Completed At` timestamps and exit status while discarding all content/args, and retains UI status tools (`update_focus`, `update_steps`) under `tool_category = "ui_status"`.
- **Scope & long-session slicing**: Each transcript covers a single conversation (`metric_mode = delta`, `scope = run_self`; subagents write separate transcripts). `--from-step`, `--to-step`, `--since-ms`, and `--until-ms` select `PLANNER_RESPONSE` request groups (including all paired tool calls of matched requests) while preserving earlier `configured_effort` state.
- **Stable event identity**: Anchors `ingest_event_id` to `(SOURCE_NAME, source_anchor, step_index)` and leaves `native_message_id = None` so re-imports are idempotent and multi-source imports into the same run never collide on identical step numbers. The anchor is the conversation ID from the `brain/<conversation-id>/` directory of the resolved path, so relative and absolute paths agree. An explicit `--source-anchor` must match that ID; a copied transcript outside the layout needs one.

## 1.4 Schema v2 Identity Mapping

This table applies the identity model in
[architecture section 6](architecture.md#6-identity-and-write-model-schema-v2).
Identities and counter streams follow it. The sources and range import
entries marked "new" and the summary and revision kinds are still targets.

| Source | Source anchor | Record identity | Counter identity | Range import |
| --- | --- | --- | --- | --- |
| `codex_cli_jsonl` | `thread.started.thread_id` | `turn.completed` and items by `--execution-id` and logical record ordinal | Anchor; start `"0"` | Record ordinals (new) |
| `codex_desktop_jsonl` | Session ID from `session_meta` or a response | Native `ordinal`, or nonblank record count when absent; responses by `response_id` | Anchor, five token fields | `--from-ordinal` / `--to-ordinal` |
| `claude_code_stream_json` | Native `session_id` | Event `uuid`; summaries by `uuid` and model; tools by `tool_use` ID | None (delta records) | Event positions (new) |
| `claude_code_transcript` | `sessionId` | Requests by `message.id`; unanswered attempts by `api-request` ID; tools by `tool_use` ID | None (delta records) | Event positions (new) |
| `claude_code_otel` | Session attribute | `event_id`, else `message_id`, else logical record ordinal | Anchor and `start_time_unix_nano`, else `"0"` | Event positions (new) |
| `antigravity_transcript` | Conversation ID | Native `step_index` | None (delta records) | `--from-step` / `--to-step`, time bounds |

- The facts of a Claude Code `result` become Run usage summaries, not
  request records.
- Codex Desktop metadata refinements become revisions of the response record.
- Without an anchor in the log, `--source-anchor` is required.
- An identity that names a native ID binds it. A Claude Code event located
  by `uuid` or `event_id` carries the same value in `native_event_id`, and
  an event that carries a `native_event_id` is located by it; an OTel
  record keyed by its message carries no `native_event_id`. A record keyed
  by `message_id` carries the same `native_message_id`. A record is located
  by logical ordinal only when the upstream log gives it no native event ID.
- A cumulative counter's `owner_id` is its source anchor.
- Within one source anchor, each piece of upstream usage has one record: a
  turn's `result` and its finalized snapshots never both enter a Run.

## 2. Adding a New Harness Adapter

Use the following checklist when implementing another adapter.

1. **Create `src/adapters/<harness>.rs`** with explicit constants:
   - `SOURCE_NAME`: stable snake_case identifier (e.g., `"gemini_cli_jsonl"`).
   - `ADAPTER_VERSION`: semver-like string (e.g., `"gemini-cli-0.1"`), bumped whenever mapping semantics change.
2. **Choose `ingest_event_id` carefully**:
   - If the upstream format provides a genuinely globally unique event ID, use it.
   - Otherwise, anchor `ingest_event_id` to `(SOURCE_NAME, source_anchor, logical_record_ordinal)` using `AnchorResolver`. The anchor is the upstream conversation, thread or session ID, or `--source-anchor`. Never use a path, producer, byte offset or random value.
3. **Derive entity primary keys from the record key**: `request_id` and `tool_call_id` are `RecordKey::entity(run_id)`, that is `{run_id}:` plus the key the record describes. Build keys with `identity::RecordKey`; never format them by hand, because free-text segments are escaped and numbers are canonical (architecture section 6.2).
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
