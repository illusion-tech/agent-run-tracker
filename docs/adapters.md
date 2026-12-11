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
`ingest codex --help` for ordinal options. Releases before `v0.3.0` predate
this adapter and can silently accept a Desktop log with zero events.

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
| `token_usage_record` | One request delta per distinct response. Prefer its explicit model, recorded as written in `raw_model_id`, including a provider-qualified name such as `openai/gpt-6.2-sol`. Desktop writes one model as `gpt-…` in some records and `openai/gpt-…` in others; records of one response must agree on the model under that rule, and a replay under the other spelling keeps the record's first spelling. Input includes cache reads and writes. Output includes reasoning. Only input and output contribute to total tokens. |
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

### 1.2 Claude Code (`src/adapters/claude_code.rs`)

Claude Code is imported from its session transcript, described below.
The OTel logs that Claude Code exports are a source of their own
([Claude Code OTel logs](#claude-code-otel-logs)), imported with
`art ingest claude-code-otel`.
`art ingest claude-code` and `art ingest inspect claude-code` read a
file as a transcript only when every record belongs to the transcript
(below). A file with a record of another format, such as a stream-json or
OTel export or a log of another harness, fails before writes with
`unsupported_claude_code_log`, or with `mixed_transcript_records` when
transcript records that name their session are in it too; the diagnostic
names the offset and `type` of the first such record. ART reads no
stream-json records, and OTel logs go through their own command. A
session is imported through one of the two sources.

- **Input categories**: Claude Code reports input in three disjoint categories and never an input total. The adapter records only what upstream discloses: `uncached_input_tokens`, `cache_read_input_tokens` and `cache_write_input_tokens`, with `input_tokens` absent. The projection derives the input total under the partition semantics of the source (architecture sections 3.2 and 6.3), so a derived total is never attributed as if it had been disclosed.
- **Entity keys**: `request_id` and `tool_call_id` are `{run_id}:` plus the record's `ingest_event_id`, which carries the source and record kind.
- **Retired sources**: earlier versions also wrote records of the sources `claude_code_stream_json` and `claude_code_otel`; a transcript could be read as stream-json. ART no longer writes or reads them, and never converts them. A retired record is one whose `ingest_event_id` names a retired source, or anchor evidence for such a record. It stays in its Run file, is never read as usage and declares that its Run's usage is missing:
  - the writer refuses a new retired record (`retired_source`), while a Run file that holds some accepts appends as any other;
  - `art validate` applies to it only the rules every line obeys (event version, redaction, Run, unique identity), and lists it as a notice, not an error;
  - it claims only its own identity, joins no anchor and is no counter reading, so it never changes a report of its own or of another business repository;
  - its Run has the coverage gap `retired_source`: it is no complete Run, its tree's exact totals are unknown, and the report warns with the number of such records and their source.

  Nothing needs to be deleted. Importing the original session transcript and its subagent files into the same Run restores the observed usage, and the retired records keep counting for nothing. A Run whose transcript is lost or written by an engine older than 2.1.335 stays as it is: its usage is reported as unknown, never as a complete zero.

### Claude Code session transcript

`src/adapters/claude_transcript.rs`, `adapter_version =
"claude-code-transcript-0.1"`. Desktop and the interactive CLI both write
it, with no setup.

Claude Code writes one session transcript per session, plus one file per
subagent under the session's `subagents/` directory. Desktop and the CLI
write the same format. `art ingest claude-code` recognizes it as the
source `claude_code_transcript`, version `claude-code-transcript-0.1`,
judged record by record. A record belongs to the transcript when it has a
`type`, names no `session_id` and carries `sessionId`; a `user` or
`assistant` record also carries `uuid` and `parentUuid`. The file history
entries (`file-history-snapshot`, `file-history-delta`) are the only
transcript records without `sessionId`, and they carry no `uuid`. Every
other record is foreign (section 1.2). Supported engines write no other
record without `sessionId`; a record type that a later engine adds without
it fails with a diagnostic naming its type rather than being read
silently. A file that holds only file history entries so far is a
transcript and publishes nothing yet. Whether `api-request` records are
present plays no part.

ART serves LaneFlow and supports the engines LaneFlow runs, not every
release: the supported range starts at Claude Code engine 2.1.335. A file
with any record that names an older engine in `version`, whatever its
type, fails before writes with `unsupported_engine_version`: an
`api-request` alone is enough to publish an attempt. A record that names no
engine is held to nothing. Older engines wrote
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

A session that continues another after its context ran out (its
`derived-from` record names the previous session `via` `compact` or
`launch`) carries the tail of the previous session into its own file
instead: the carried records keep their `uuid`, message IDs and times but
name the new `sessionId`. They therefore claim the previous session's
messages under another anchor, and an import that selects them fails with
`source_anchor_mismatch` in a Run that holds the originals. A carried
block may also state zero counters beside the reasoning it kept, a usage
that contradicts itself. The carried records are dated within the previous
session's file, so a range that starts at the first prompt the new file
writes itself leaves them out.

Every record names the Claude Code engine that wrote it in `version`, and
`entrypoint` names the entry, such as `claude-desktop` or `cli`. The engine
updates apart from the Desktop app, whose own version the transcript never
records. For `anthropic/claude-code/desktop`, `harness_version` is therefore
the engine version from `version`, never the Desktop app version.
`art run start` writes it once, as given, `unknown` by default: the caller
reads it before the start from the latest record of the session's
transcript that names a version, since the task's first request is already
written then. An import never fills or corrects it from the records, so a
rebuild reads the same value. An engine that updates during the Run shows
in the records' own `version`, never in `harness_version`.
`entrypoint` follows the environment that launched the engine: a CLI run
started from a Desktop terminal also writes `claude-desktop`. It therefore
never decides the harness; `harness_id` is the one `art run start`
declares.

| Native evidence | Stored data |
| --- | --- |
| `assistant` records sharing one `message.id` | One request, keyed by `message.id`, which is also `native_message_id`. Each record holds one content block and is dated when that block finished streaming. Usage and `stop_reason` come from the records of the message; upstream `usage.input_tokens` is uncached input only and maps to `uncached_input_tokens`, `cache_creation_input_tokens` maps to `cache_write_input_tokens`, and `cache_read_input_tokens` and `output_tokens` keep their names (section 1.2, input categories). |
| `api-request` | Optional. When present, the start of the request whose messages name it in `requestRef`, and `requested_effort` from `params.output_config.effort`. |
| `assistant.effort` | `configured_effort`. `perTurnEffort` stays unmapped until its meaning is known, and `reported_effort` stays `null`. |
| `tool_use` blocks | One tool call per `tool_use` ID, with `request_id` set to the request of the message that holds the block. A tool may start, and its result may be written, before the later blocks of its message. It is published with that request once its result exists, never before it, so a written tool always has its request; with `--finalize`, a tool without a result is published with status `unknown`. |
| `api-request` that no message names | An attempt with unknown usage and status `incomplete`, published once it is resent or with `--finalize`. A resend is a later `api-request` whose `base` is the attempt's `id` and whose `requestDigest` equals the attempt's: the harness sends the same request again and stops waiting for the attempt. In the transcripts behind this contract, no response follows an attempt after its resend. A resend completes the attempt but proves no outcome. Only evidence that names the attempt makes it `failed` or `cancelled`; a later attempt that is not a resend, or a `system` record with `subtype = api_error` before it, names no attempt and proves no outcome. |
| `assistant` with `isApiErrorMessage` or model `<synthetic>` | Not a request: the harness wrote it in place of a response, so no API call produced it. |
| `cost-state` | Not imported. It holds running totals of the process since `startTime`, and also counts calls the transcript does not record. Whether a resumed session starts the totals again depends on how it resumes: the samples behind this contract started again, while upstream reports keep the same `startTime` after a normal exit and `--resume`. Either way the totals do not follow requests. |

- **Terminal evidence**: a record of the message that states a non-null
  `stop_reason` is terminal, and the usage of the message is the usage of
  its last terminal record. A record without `stop_reason` is a snapshot,
  and its usage is only a lower bound. The request's `usage` is what the
  last terminal record discloses, each field it states exact. Every
  record's usage is a lower bound of the message's, so when the records
  state more than that, `observed_usage` holds the largest value each field
  states among them, as disclosed; the projection takes every field's
  lower bound from it and derives across fields (`usage::Bounds::close`),
  so the record never holds a value it did not see. Each field is decided
  on its own: a field the last terminal record states stays exact beside a
  field it leaves out. Gaps name what is missing:
  `missing_terminal_usage` when the last terminal record leaves out a
  field that a record states, including no usage at all;
  `terminal_usage_conflict` when it states a field below what a record
  stated, whose exact value the projection then withdraws; both when both
  hold; and `missing_usage` when no record states any value, a usage
  object without values included. The message has still ended, so it
  completes as any other.
- **Completion**: a message is complete once it has a terminal record and a
  record that carries `sessionId` and is not one of its blocks or one of
  its tool results follows its last block; a record without `sessionId`
  proves nothing about the message; only then is its request published. With `--finalize`,
  the file has stopped growing, so every message not yet published is
  published: a message with a terminal record as when a later record had
  followed it, with the usage of its last terminal record and the end of
  its last block; a message without one as a partial request whose usage
  is known only as lower bounds: no exact field, and its records' values
  in `observed_usage`, with `gap_reason = "missing_terminal_record"`. The request is therefore the same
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
  is imported the same way.
- **Subagents**: records with `isSidechain = true` belong to a subagent that
  has no session of its own, so they are `run_tree` records of the Run they
  are imported into.
  The session file and each subagent file are imported separately; records
  are keyed by native IDs, so they never collide.
- **Claims**: the source claims its own messages, as every source does
  (architecture section 6.2). Records that an earlier version wrote from
  the same file as stream-json are retired (section 1.2), never merged.
- **Coverage**: the transcript does not record every API call of the
  process, so the usage it yields for a Run is a lower bound. A Run with
  transcript requests has the coverage gap `transcript_unrecorded_calls`:
  each request keeps its exact usage and latency, while the Run's exact
  totals and its request count stay unknown.
- **Ranges**: see [Range import](#range-import) below.

#### Range import

`art ingest claude-code` and `art ingest inspect claude-code` take
`--since-ms` and `--until-ms`, times in milliseconds since the Unix epoch,
both inclusive and each optional, as for Antigravity. Preview and import
apply them alike. Adjacent Runs of one session use bounds that do not
overlap, such as `--until-ms T-1` for the earlier Run and `--since-ms T` for
the later one. The log is never copied or truncated to mark a Run.

- **Unit**: a range selects whole requests. A request takes with it its
  `api-request`, every record of its message and every tool whose
  `tool_use` block that message holds, with its result. An unanswered
  attempt (`api-request` that no message names) is a unit of its own.
- **Start point**: a unit's start point is the `timestamp` of its
  `api-request` when the file holds one, else the earliest `timestamp`
  among the records of its message. A unit is in the range when its start
  point is; its later records follow it whatever their time, so a reply,
  block or tool result dated after the upper bound still belongs to the
  Run whose range holds the start. A ranged import fails before writes with
  `missing_range_timestamp` when a unit's start point has no timestamp.
- **The whole file is read, the selection is written**: recognition of the
  file, the supported engine range, the anchor, the sessions it names, the
  links between records, completion, terminal evidence, usage, end, latency
  and effort are judged on the whole file as for an import without bounds,
  so a range never makes acceptable a file that the whole import rejects
  for what the file is, and a selected unit is the same record that the
  whole import gives. A usage that contradicts itself, such as reasoning
  above the output it belongs to, is a fault of its unit: only a selected
  unit fails the import, before writes, with `contradicted_usage`, so a
  range that leaves a continued session's carried records out imports the
  session's own requests. The checks of the write, duplicates in the target
  Run and records owned by another Run (`record_owned_by_other_run`), apply
  only to the records this import publishes. A derived session's file that copies its parent's
  request A and appends B therefore fails as a whole import into the
  child's Run when the parent's Run holds A, and succeeds with a range that
  selects only B.
- **Pending units**: a selected unit is pending while its request, or any
  of its tools, is not yet published. A request is published once it is
  complete (section
  [Claude Code session transcript](#claude-code-session-transcript),
  completion); each tool is published once its result exists and its
  request is published, never before the request. A tool may therefore
  follow its request, so one unit can be published in parts by successive
  imports of its range, but a result written before the message is
  complete waits with it: until then the unit counts one pending request
  and one pending tool. An unanswered attempt is complete once its resend
  is written, so only the last attempt of a chain of resends stays pending
  while the session grows; the attempt keeps its own start point, whichever
  range holds its resend. `--finalize` keeps its meaning: the file has
  stopped growing, and every selected unit is published in full. Without
  bounds as with them, preview and import report the selected units still
  pending as `pending_requests` and `pending_tools`.
- **A Run that ends with pending units**: a pending unit stays unpublished
  until its range is imported again; the range of a later Run never selects
  it. Its Run therefore holds no record of it, and nothing in the Run would
  show that its usage is short. A pending count speaks only for the file
  and range of the import that reported it: a Run imports its session file
  and each subagent file separately, and may import several ranges of one
  file, so a later import of another file, or of another range of the same
  file, says nothing about units it did not select. A pending unit stays
  pending until an import of the same file whose range holds its start
  point reports it published. A caller that ends a Run while any unit that
  an earlier import into the Run reported pending, in any file and any
  range, has not been reported published since declares the gap with
  `art run end --status <STATUS> --completeness partial --gap-reason missing_response_records`,
  which leaves the exact totals of the Run and its tree unknown in every
  report and in a rebuild from the JSONL, whatever other Runs of the Task
  state. The declaration stays after the units are published: a transcript
  Run's totals are lower bounds in any case (`transcript_unrecorded_calls`).
  A Run that ends with no pending unit needs no declaration, even when its
  range selected nothing.
- **Collecting a range again**: the target Run is chosen as for any
  import, by `--run` or the active Run of the worktree, never by the range.
  Importing the range of a Run that has ended therefore names it, in the
  same data repository, with its month when it differs from the current
  one; without `--run`, the import would write into whichever Run is
  active now:

  ```text
  art --data-repo <DATA_REPO> --repo <REPO> ingest claude-code \
    --file <TRANSCRIPT> --run <RUN_ID> --year-month <YYYY-MM> \
    --since-ms <START> --until-ms <END>
  ```

  Import the range again once its units are complete and their tool
  results written, and at the latest once the session has ended, with
  `--finalize`.
- **Ranges and ownership**: each unit has one start point, so ranges that
  do not overlap select disjoint units, and identities by native IDs keep a
  repeated import of one range idempotent. Ranges that overlap, or share an
  end point, conflict only through a unit that both select: imported into
  one Run, its records are duplicates and skipped; imported into a second
  Run after the first has published any of its records, the second import
  fails with `record_owned_by_other_run` and writes nothing. When the units
  in the shared part are none, both imports succeed.
- **Subagent and derived files**: the same rule applies to each subagent
  file. A session derived from another copies its parent's records, and a
  continued session carries the previous session's tail, with their native
  IDs and times, so a range that starts after the copied or carried
  records leaves them out.
- `art run start` records no position in the log; the caller passes the
  bounds, such as the start and end times of the Run.

**MiniMax Code.** `art ingest mcode` and `art ingest inspect mcode` take
the same bounds and select by the **creation time** of a request:
`message.timestamp` is set when the assistant message object is created, which
is when the request left, and upstream never rewrites it on completion. The log
holds no reply-completion time, so a window drawn around a reply selects
nothing.

- **Unit**: a range selects whole requests. A request takes with it the tool
  calls its assistant message announced and the child calls of their
  results, with their results; the result of a selected tool may lie beyond
  the upper bound and still belongs to it.
- **Start point**: a unit's start point is the creation time of its assistant
  message. A unit is in the range when that creation time is; the tools and the
  child calls follow it whatever their time. A ranged import fails before
  writes with `missing_range_timestamp` when a request has no timestamp.
- **Identity and ranges**: identities are anchored to the upstream stable IDs
  (section 1.4), so a range imported again, or a log that grew between two
  imports, keeps the identity of the records it already published and stays
  idempotent.

Both sources select the requests that **start** in the range; for MiniMax Code
the start point is the creation time of the assistant message, because the log
holds no other time for a request.

Acceptance for range import:

- One log imported whole, imported in adjacent ranges into one Run, and
  imported range by range after each append gives the same records, the
  same request and tool counts in SQLite and the same reports. Adjacent
  ranges imported into two Runs give each Run exactly the units whose start
  point its range holds.
- Request A starts at 09:59:58 UTC with its `api-request`, holds a tool
  and ends at 10:00:02; request B starts at 10:00:03. With the bound at
  10:00:00, `--until-ms` one millisecond before it selects A with its tool
  and its result, and `--since-ms` at it selects B only.
- While A's reply is not yet written, importing A's range publishes nothing
  for A and reports it pending; importing B's range then never publishes A;
  importing A's range again with `--run` after A completes publishes A once,
  the same as a whole import of the stopped file with `--finalize`. While B
  is the active Run, that import leaves B's file byte for byte unchanged.
- A's request is complete and its tool result is not yet written: importing
  A's range publishes the request and reports one pending tool; once the
  result is written, importing B's range does not publish the tool, and
  importing A's range again publishes only the tool, with A's request count
  still 1; a replay writes nothing.
- A Run's session file has a pending request and its subagent file, imported
  after it, has none: the Run is ended as `missing_response_records`, and
  beside a Run of the same Task with complete usage the Task's exact totals
  stay unknown before and after the request is collected again, while the
  observed totals grow by its usage, in a report and in a rebuild alike.
- One file imported into one Run in two ranges: the earlier range has a
  request in flight and reports it pending, the later range selects nothing
  and reports no pending unit. The Run is still ended as
  `missing_response_records`, with the same reports and rebuild as above;
  only importing the earlier range again clears its count.
- A tool result is written while its message is not yet complete: preview
  and import publish neither, and report one pending request and one
  pending tool; once a record outside the message follows, both are
  published together.
- A range whose only unit is pending, with the Run ended as
  `missing_response_records`, beside a Run of the same Task with complete
  usage: the Task's exact totals and request count are unknown, in a
  report and in a rebuild, before and after the unit is published. A range
  that selects nothing, ended without a declaration, leaves the Task's
  totals exact.
- A derived session's file holding the parent's A and its own B: a whole
  import into the child's Run fails with `record_owned_by_other_run` and
  writes nothing, while a range that selects only B succeeds.
- A continued session's file whose carried block states zero output
  beside its reasoning: a whole import fails with `contradicted_usage`,
  and a range that starts at the file's own first prompt imports its own
  requests.
- For the same range, `inspect` and import give the same records and the
  same pending counts.
- A file that holds a record of an engine older than 2.1.335 outside the
  range still fails before writes with `unsupported_engine_version`.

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
  writes with `unsupported_engine_version`, also when an `api-request` is
  its only record, with or without `--finalize`; the same record of 2.1.335
  gives one unanswered attempt with `--finalize`.
- An attempt with evidence that names its failure, an attempt with only its
  `api-request`, and a request that succeeds after a retry give a `failed`
  attempt, an `incomplete` attempt and one succeeded request.
- An attempt followed by its resend is published as an `incomplete`
  attempt without `--finalize`, the same record that `--finalize` gives,
  and its range holds it even when the resend falls in the next range. In
  a chain of unanswered resends, only the last attempt stays pending. A
  later `api-request` with another `requestDigest`, with a `base` that
  names another attempt, or without a digest leaves the attempt pending.
- A transcript with and without `api-request` records is read as a
  transcript. A stream-json log and a Codex CLI, Codex Desktop or
  Antigravity log fail with `unsupported_claude_code_log`, in preview and
  import alike; appended to a transcript, each fails with
  `mixed_transcript_records`, as does one `user` or `assistant` record
  without the envelope or one record with a `uuid` and no `sessionId`. A
  file of file history entries only publishes nothing, and a file history
  entry after the last block of a message is accepted and publishes nothing
  for it without `--finalize`.
- At every cut of a message with a tool, including one right after its
  tool result, a written tool has its request, and a Run with a written
  tool reports its request count as unknown, in SQLite as in the log.
- A Run known only from one transcript request reports that request's
  usage as observed, while its exact totals and request count stay unknown,
  whether imported whole, replayed while growing or rebuilt.
- A subagent attempt that no message answers is a request attempt, not a
  usage summary of the tree.
- Runs that the version before this adapter wrote, active and ended,
  replayed from its actual output (`tests/retired.rs`): one from a
  transcript of one request, one tool of 1,000 ms and 9 output tokens,
  which holds a `claude_code_stream_json` tool record, and one of OTel
  records with their anchor evidence and a cumulative reading. After the
  upgrade each passes `art validate` with a `retired_source` notice and
  reports no usage, no complete Run and the `retired_source` warning, in a
  load and in batches alike. Importing the transcript into the same Run
  writes two records and reports one request, one tool of 1,000 ms and 9
  observed output tokens; a replay skips both. A transcript of 2.1.334
  fails and leaves the Run file and its report unchanged. A retired reading
  in another business repository, whatever its shape, changes no report.

### Claude Code OTel logs

`src/adapters/claude_otlp.rs`, `adapter_version = "claude-code-otlp-0.1"`.
The source is `claude_code_otlp`: the log events that Claude Code exports through
OpenTelemetry. It is not the retired source `claude_code_otel`, which read
flattened records that Claude Code never exports (section 1.2).

#### Capture

Claude Code exports nothing by default and writes no telemetry file of its
own. Telemetry is set per process before the session starts, in the shell
or in the `env` of user or managed settings. Claude Code ignores exporter
variables in a repository's `.claude/settings.json`, and Desktop reads them
only from settings. Each Desktop session runs its own engine process, which
reads them when it starts, so a session that is already running exports
nothing until its process restarts. The source needs log events and the
engine version:

```text
CLAUDE_CODE_ENABLE_TELEMETRY=1
OTEL_METRICS_INCLUDE_VERSION=true
OTEL_LOGS_EXPORTER=otlp
OTEL_EXPORTER_OTLP_LOGS_PROTOCOL=http/json
OTEL_EXPORTER_OTLP_LOGS_ENDPOINT=http://127.0.0.1:4318/v1/logs
```

A local OTLP receiver writes what it receives to a file, and ART reads that
file; an import never listens on a port. Each line of the file is one
`ExportLogsServiceRequest` in the OTLP JSON encoding (`resourceLogs`), the
format the OpenTelemetry Collector's `file` exporter writes. Any protocol
the receiver accepts will do, since the receiver decides the file format.
Lines of other signals (`resourceMetrics`, `resourceSpans`) are skipped
and counted in the diagnostics. The metrics `claude_code.token.usage` and
`claude_code.cost.usage` carry one delta per request but no request
identity, so a replayed batch cannot be told from a new one. Traces are a
beta feature of the engine. Neither is read.

The content gates (`OTEL_LOG_USER_PROMPTS`, `OTEL_LOG_ASSISTANT_RESPONSES`,
`OTEL_LOG_TOOL_DETAILS`, `OTEL_LOG_TOOL_CONTENT`, `OTEL_LOG_RAW_API_BODIES`)
stay off: the source reads none of what they add. Every event also carries
account attributes, such as `user.email`, `user.account_uuid`,
`organization.id` and `user.id`, and Desktop adds `process.owner`, the
local user name, to the resource. The adapter reads none of them, and they
enter no identity, digest or record.

#### Recognition and engine

A log record belongs to the source when its scope is
`com.anthropic.claude_code.events`, its resource names `service.name`
`claude-code` (terminal, `-p` and SDK) or `claude-code-desktop` (Desktop),
and it carries `event.name`, `event.timestamp`, `event.sequence` and
`session.id`. Any other log record is foreign: the import fails before
writes with `unsupported_claude_code_log`, naming the line and the record.
A record of the source without `session.id`, which
`OTEL_METRICS_INCLUDE_SESSION_ID=false` removes, fails with
`missing_session_id`.

The engine is named by the event attribute `app.version`, which
`OTEL_METRICS_INCLUDE_VERSION=true` adds. The resource's `service.version`
is no substitute: the terminal writes the engine version there, while
Desktop writes its own app version (such as `18.57950.2` beside engine
2.1.337). A record of the source without `app.version` fails before writes
with `missing_engine_version`. The supported range starts at engine
2.1.335, as for the transcript: a record of an older engine fails before
writes with `unsupported_engine_version`. As for the transcript,
`harness_version` is what `art run start` declares, and an import never
fills it from the records.

#### Anchor

The anchor is `session.id`. Subagent events carry the `session.id` of
their parent and add `agent_id`. A resumed session (`--resume`) keeps its
`session.id` in a new process, while `/clear` starts a new one in the same
process. A receiver writes every process it serves into one file, so a
file may hold several sessions. An import reads one: `--source-anchor`
names its `session.id` and is required when the file names more than one.
Records of other sessions are not read.

The anchor's digest is taken in the namespace of `claude_code_transcript`,
so the OTel logs and the transcript of one session have the same public
anchor. A session is imported through one of the two sources in the whole
data repository (architecture section 6.2, one source per anchor).

#### Mapping

| Native evidence | Stored data |
| --- | --- |
| `claude_code.api_request` | One request, keyed by `request_id`, else by `client_request_id`, and that ID is also `native_event_id`; no `native_message_id`, since the event names no message. Usage is exact as stated: `input_tokens` (uncached only) maps to `uncached_input_tokens`, `cache_read_tokens` to `cache_read_input_tokens`, `cache_creation_tokens` to `cache_write_input_tokens`, and `output_tokens` keeps its name; `input_tokens` stays absent, as for the transcript (section 1.2, input categories). `model` is `raw_model_id`. `cost_usd` is `cost_usd` with `cost_basis = "sdk_estimated"`. `effort` is `requested_effort`. `duration_ms` is `request_latency_ms`; the request ends at `event.timestamp` and starts `duration_ms` earlier. |
| `claude_code.api_error` | A request with status `failed` and unknown usage (`gap_reason = "missing_usage"`), keyed by `client_request_id`, else by `request_id`. |
| `claude_code.tool_result` | One tool call per `tool_use_id`, which is also `native_event_id`. `request_id`, when the event states it, names the request record of the session that holds it. Upstream leaves it out when the response had no request ID or no API response produced the call; such a tool has no request, and its `request_id` stays `null`. `success` maps to `succeeded` or `failed`; it ends at `event.timestamp` and starts `duration_ms` earlier. `tool_name` as written, `tool_category` as for the transcript, `attempt_count = 1`. |
| `claude_code.tool_decision` with `decision = reject` | One tool call per `tool_use_id` with status `cancelled` and no times: a rejected call has no `tool_result`. |
| `claude_code.tool_decision` with `decision = accept` | Nothing on its own. A tool whose result has not arrived is pending; with `--finalize` it is published with status `unknown`, unless it names a request that is not in the file ([Ranges](#ranges)). |
| `agent_id` on an event | The record is `run_tree`, as a transcript record with `isSidechain = true`; without it the record is `run_self`. |
| Other events | Not imported, among them `user_prompt`, `assistant_response`, `compaction` and `subagent_completed`. |

- **Query source**: `query_source` is not mapped. Every request counts,
  whether the main loop, a subagent, a compaction or an auxiliary call
  sent it. The measured sessions name the main loop `sdk`, a built-in
  subagent `agent:builtin:general-purpose`, a compaction `compact` and, in
  Desktop, a prompt suggestion `prompt_suggestion`. The
  metrics group the same requests as `main`, `subagent` and `auxiliary`,
  so no value list is part of this contract.
- **Retries**: the engine retries a failed attempt on its own. An attempt
  it retried writes no event and states no usage, and the `api_request`
  of the attempt that succeeded reports its own `duration_ms` only. In the
  `-p` session behind this contract, a compaction request that took two
  attempts reported 11,943 ms, while its span measured 29,138 ms.
  `api_error` is written once, after the engine gives up. An OTel request
  is therefore one call that the engine completed or gave up on, never an
  attempt. The same session imported from its transcript counts more
  requests: the transcript also publishes unanswered attempts (section
  1.2).
- **Requests without an ID**: an `api_request` or `api_error` that states
  neither `request_id` nor `client_request_id` cannot be identified across
  imports. It is not published, the diagnostics count it, and the import
  of the session's other records goes on; its usage is missing from a Run
  whose totals are lower bounds in any case (`otel_delivery_unconfirmed`).
- **Duplicates**: an OTLP exporter may send a batch again, and a receiver
  writes what it gets. Records with the same identity and the same content
  are one record, and different content under one identity fails before
  writes with `conflicting_record`.
- **Completion**: Claude Code writes `api_request`, `api_error` and
  `tool_result` once they have happened, so every request is complete when
  it is read. A tool is pending while it was accepted and has no result
  yet, or while its request is not in the file ([Ranges](#ranges)).
- **Delivery**: export is asynchronous. The engine batches events and
  sends them every 5 s by default (`OTEL_LOGS_EXPORT_INTERVAL`) and at a
  normal exit; a batch that fails, or that a process killed before its
  export, is lost, and a resent batch may arrive late or twice. Nothing in
  a file proves that every event of a selection arrived:
  - `event.sequence` numbers the events of one process from 0, but no
    attribute names the process. A process that continues a session after
    another may begin where the earlier one stopped, so a lost first batch
    leaves the numbers contiguous; a process's last batch leaves no hole
    at all; and processes of several sessions interleave in one file.
  - The import therefore never reads the numbers as proof. It checks them
    on the whole file before it selects a session, and reports a number
    that repeats or skips within what looks like one process as a
    suspected loss in the diagnostics, never as a coverage verdict.
- **Coverage**: OTel logs name requests that the transcript does not
  record, so a Run with OTel requests does not have the coverage gap
  `transcript_unrecorded_calls`. It has the coverage gap
  `otel_delivery_unconfirmed` instead: each request keeps its exact usage,
  latency and cost, while the Run's exact totals and its request count
  stay unknown, and its totals are lower bounds. The measured sessions
  show that the engine exports every request it accounts for, not that a
  given file received them. The gap stays until upstream evidence ties
  each event to its process and shows the export of that process
  complete; how ART would then confirm a selection is designed when such
  evidence exists. An attempt the engine retried stays out of the totals
  in any case, as it stays out of the engine's own `cost-state`.

#### Measured coverage

The contract rests on two sessions, each captured through a local receiver
together with its transcript and the `cost-state` the engine wrote when
its process ended:

- **`-p`** (entry `sdk-cli`, engine 2.1.340): read two files in parallel,
  ran a built-in subagent, was resumed four times and compacted once by
  hand, in five processes.
- **Desktop** (entry `claude-desktop`, engine 2.1.337): the same work in
  one new session and one process, compacted once by hand.

All processes of a session wrote one `session.id`, and `event.sequence`
had no gap in any of them.

| Session | Source | Requests | Uncached input | Cache read | Cache write | Output | Cost (USD) |
| --- | --- | ---: | ---: | ---: | ---: | ---: | ---: |
| `-p` | OTel `api_request` | 11 | 2,180 | 265,587 | 51,875 | 3,403 | 0.013110 |
| `-p` | `cost-state` (last) | | 2,180 | 265,587 | 51,875 | 3,403 | 0.013110 |
| `-p` | Transcript messages | 10 | 20 | 233,891 | 51,872 | 1,886 | none |
| Desktop | OTel `api_request` | 12 | 2,688 | 916,050 | 84,485 | 5,128 | 0.027354 |
| Desktop | `cost-state` | | 2,688 | 916,050 | 84,485 | 5,128 | 0.027354 |
| Desktop | Transcript messages | 10 | 22 | 726,101 | 84,460 | 2,842 | none |

In both sessions the OTel totals equal `cost-state` in every field and in
cost. The transcript has no record of the compaction request, nor, in
Desktop, of a prompt suggestion request; every other request carries the
same `requestId` and usage in both sources.

The interactive terminal CLI (entry `cli`) is not yet measured. It must
show the same agreement before the source supports it.

#### Ranges

`--since-ms` and `--until-ms` apply as for the transcript, and preview and
import apply them alike. The unit is a request with every tool whose
`request_id` names it. Its start point is the request's `event.timestamp`.
A tool follows its request whatever its own time. Two states of a tool
without its request are kept apart:

- **No request named**: the event states no `request_id`. The tool is a
  unit of its own, whose start point is its own `event.timestamp`. The
  absence belongs to the event itself, so every copy of the log gives the
  tool the same start point and the same Run.
- **Request named but not in the file**: the tool belongs to no unit yet: no
  range selects it, and its own time never stands in for its request's,
  so the Run it joins does not depend on which part of the log an import
  reads first. Preview and import count it among `pending_tools`, and it
  is published once an import of a file that holds its request selects
  that request. `--finalize` publishes every selected unit in full but
  selects no such tool: a tool whose request never arrives stays
  unpublished, the diagnostics name it, and its Run still has
  `otel_delivery_unconfirmed`.

As for the transcript, the whole session is read and only the selection is
written. Adjacent Runs of one session use bounds that do not overlap.

#### Coverage proof

The independent enumerator of #21 (`tests/enumerator.rs`) was built on the
retired flattened records and no longer exists. Its place is taken by a
recorded `-p` session: its OTLP capture, scrubbed of account attributes
and of other sessions' events, and the totals of the last `cost-state` the
engine wrote, kept under `tests/fixtures/claude_code_otel/`. The transcript
itself names local paths and is not kept. A test imports the capture and requires its totals to
equal those of the last `cost-state`, field by field. `cost-state` stays
out of every import: it is the oracle, never a source.

### 1.3 `antigravity_transcript` (`src/adapters/antigravity.rs`, `adapter_version = "antigravity-transcript-0.2"`)

Parses Google Antigravity Desktop / CLI / IDE local JSONL transcripts (`<app-data-dir>/brain/<conversation-id>/.system_generated/logs/transcript_full.jsonl` or `transcript.jsonl`).

- **Input token normalization**: `PLANNER_RESPONSE.input_tokens` represents uncached fresh input tokens (excluding `cache_read_tokens`). The adapter computes `input_tokens = uncached_input + cache_read_tokens + cache_write_tokens` only when `uncached_input` is present (never promoting `cache_read_tokens` into a complete `input_tokens` total when `input_tokens` is missing), preserves `None` for unsplit fields (`cache_write_input_tokens`, `reasoning_output_tokens`), and marks `completeness = partial` (`gap_reason = "missing_usage"`) whenever either `input_tokens` or `output_tokens` is unknown.
- **Model & effort**: Keeps `PLANNER_RESPONSE.model` as written in `raw_model_id` and records no `requested_effort`. Reports take the effort from a known suffix of an unregistered name (`gemini-4-neon-medium` reports `google/gemini-4-neon[medium]`), while a registered name that ends in such a word, such as `vispark/vision-medium`, is never split (architecture section 3.4). Tracks `<USER_SETTINGS_CHANGE>...</USER_SETTINGS_CHANGE>` blocks (outside `<USER_REQUEST>`) in `USER_INPUT` for `configured_effort` while preserving decimal version numbers (e.g., `Gemini 2.5 Pro (High)`); `reported_effort` remains `None`.
- **Second-level approximate request latency**: For `PLANNER_RESPONSE` turns with `tool_calls`, derives `ended_at_ms` and `request_latency_ms` from the earliest paired `GENERIC` step start timestamp. Final text-only turns without `tool_calls` leave `ended_at_ms` / `request_latency_ms` as `None` and mark `completeness = partial` (`gap_reason = "missing_response_end_timestamp"`).
- **In-flight tail deferral & `--finalize`**: While a transcript is still growing, a trailing `PLANNER_RESPONSE` with missing `GENERIC` tool results is deferred rather than written as an immutable `dangling_tool` (preventing content conflicts or tool double-counting on subsequent re-imports). Pass `--finalize` only when the session has ended/aborted and no further log lines will be appended.
- **Tool calls & `ui_status`**: Pairs `PLANNER_RESPONSE.tool_calls` positionally with following `GENERIC` steps, extracts `Created At` / `Completed At` timestamps and exit status while discarding all content/args, and retains UI status tools (`update_focus`, `update_steps`) under `tool_category = "ui_status"`.
- **Scope & long-session slicing**: Each transcript covers a single conversation (`metric_mode = delta`, `scope = run_self`; subagents write separate transcripts). `--from-step`, `--to-step`, `--since-ms`, and `--until-ms` select `PLANNER_RESPONSE` request groups (including all paired tool calls of matched requests) while preserving earlier `configured_effort` state.
- **Stable event identity**: Anchors `ingest_event_id` to `(SOURCE_NAME, source_anchor, step_index)` and leaves `native_message_id = None` so re-imports are idempotent and multi-source imports into the same run never collide on identical step numbers. The anchor is the conversation ID from the `brain/<conversation-id>/` directory of the resolved path, so relative and absolute paths agree. An explicit `--source-anchor` must match that ID; a copied transcript outside the layout needs one.

### 1.4 `minimax_code_session_jsonl` (`src/adapters/mcode.rs`, `adapter_version = "minimax-code-session-0.3"`)

Parses MiniMax Code (MCode) local session logs: the `messages.jsonl` of a
session directory `<data-dir>/v2/sessions/<YYYY>/<MM>/<DD>/<timestamp>-session_<id>/`,
one JSON message per line, together with the sibling `manifest.json` that
names the session.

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

### 1.5 `zcode_session_store` (`src/adapters/zcode.rs`, `adapter_version = "zcode-session-store-0.1"`)

The source is `zcode_session_store`: the usage tables of the session store
that ZCode keeps on the local machine. It is designed in #48.

#### The store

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

#### Recognition and engine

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

#### Session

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

#### Mapping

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

#### Measured coverage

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

#### Ranges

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

#### Coverage proof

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

## 1.6 Schema v2 Identity Mapping

This table applies the identity model in
[architecture section 6](architecture.md#6-identity-and-write-model-schema-v2).
Identities and counter streams follow it. The sources and range import
entries marked "new" and the summary and revision kinds are still targets.

| Source | Source anchor | Record identity | Counter identity | Range import |
| --- | --- | --- | --- | --- |
| `codex_cli_jsonl` | `thread.started.thread_id` | `turn.completed` and items by `--execution-id` and logical record ordinal | Anchor; start `"0"` | Record ordinals (new) |
| `codex_desktop_jsonl` | Session ID from `session_meta` or a response | Native `ordinal`, or nonblank record count when absent; responses by `response_id` | Anchor, five token fields | `--from-ordinal` / `--to-ordinal` |
| `claude_code_transcript` | `sessionId` | Requests by `message.id`; unanswered attempts by `api-request` ID; tools by `tool_use` ID | None (delta records) | `--since-ms` / `--until-ms` by request start (new) |
| `claude_code_otlp` | `session.id`, digest in the namespace of `claude_code_transcript` | Requests by `request_id`; failed requests by `client_request_id`; tools by `tool_use_id` | None (delta records) | `--since-ms` / `--until-ms` by request event time |
| `antigravity_transcript` | Conversation ID | Native `step_index` | None (delta records) | `--from-step` / `--to-step`, time bounds |
| `minimax_code_session_jsonl` | None published; the session ID in `manifest.json` only checks `--source-anchor` | Requests by `responseId`; tools by `toolCallId`; child calls by `child_tool_call_id`, else the parent call ID and index | None (delta records) | `--since-ms` / `--until-ms` by request creation time |
| `zcode_session_store` | `session.id`, named by `--source-anchor` | Requests by `logical_request_id` and `attempt_index`; tools by `tool_call_id` | None (delta records) | `--since-ms` / `--until-ms` by turn start |

- Codex Desktop metadata refinements become revisions of the response record.
- Without an anchor in the log, `--source-anchor` is required.
- A MiniMax Code record publishes no source anchor and no `native_message_id`:
  the session ID in `manifest.json` only checks that `--source-anchor` names the
  same session, and the identity is the upstream native ID alone, so history a
  fork inherits matches the record of its parent session.
- A ZCode record is keyed by its upstream ID alone and carries the digest of
  its session as its anchor (section 1.5).
- An identity that names a native ID binds it. A transcript request keyed
  by `message.id` carries the same `native_message_id`; a tool keyed by its
  `tool_use` ID carries it in `native_event_id`. A record is located by
  logical ordinal only when the upstream log gives it no native event ID.
- A cumulative counter's `owner_id` is its source anchor.
- A MiniMax Code session log records the model replies of one session, not
  every API call of the process, and a ZCode session store does not prove
  that it holds every request, so a Run that holds their requests has the
  coverage gap `transcript_unrecorded_calls` (sections 1.4 and 1.5).
- `claude_code_stream_json` and `claude_code_otel` are retired sources
  (section 1.2): their records are no usage and mark their Run's usage as
  missing.

## 2. Adding a New Harness Adapter

A Run can name a harness only by its registered ID, so register the
harness first ([Harness and Model Registries](registry.md)). Then use the
following checklist when implementing another adapter.

1. **Create `src/adapters/<harness>.rs`** with explicit constants:
   - `SOURCE_NAME`: stable snake_case identifier (e.g., `"gemini_cli_jsonl"`).
   - `ADAPTER_VERSION`: semver-like string (e.g., `"gemini-cli-0.1"`), bumped whenever mapping semantics change.
2. **Choose `ingest_event_id` carefully**:
   - If the upstream format provides a genuinely globally unique event ID, use it.
   - Otherwise, anchor `ingest_event_id` to `(SOURCE_NAME, source_anchor, logical_record_ordinal)` using `AnchorResolver`. The anchor is the upstream conversation, thread or session ID, or `--source-anchor`. Never use a path, producer, byte offset or random value.
3. **Derive entity primary keys from the record key**: `request_id` and `tool_call_id` are `RecordKey::entity(run_id)`, that is `{run_id}:` plus the key the record describes. Build keys with `identity::RecordKey`; never format them by hand, because free-text segments are escaped and numbers are canonical (architecture section 6.2).
4. **Keep the model name as upstream wrote it** in `raw_model_id`. Never add a provider or rewrite the name: reports derive the canonical model (architecture section 3.4), and the harness does not decide the provider.
5. **Normalize token subsets**:
   - Enforce `cache_read_input_tokens <= input_tokens`, `cache_write_input_tokens <= input_tokens`, and `reasoning_output_tokens <= output_tokens`.
   - Never substitute `0` for unknown/missing metrics—leave them `None`.
6. **Declare accurate `MetricMode` and `MetricScope`**:
   - Use `MetricMode::Delta` for per-request deltas and `MetricMode::CumulativeSnapshot` (with a complete `CounterStreamKey`) for running totals.
   - Distinguish `MetricScope::RunSelf` vs. `MetricScope::RunTree` if the harness spawns subagents.
7. **Strip all sensitive content at parse time**: Never emit prompts, message text, tool arguments, stdout/stderr, absolute paths, secrets, or `billed_actual` costs—`check_public_redaction` will reject them.
8. **Wire into CLI & Tests**:
   - Add the variant to `IngestCommand` and `CliAdapterKind` in `src/main.rs` (supporting both `art ingest <harness>` and `art ingest inspect <harness>`).
   - Add invariant tests in `tests/invariants.rs` covering idempotent re-import, token subset invariants, and redaction compliance.
