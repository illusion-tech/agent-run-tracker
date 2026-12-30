# `claude_code_transcript` (`src/adapters/claude_transcript.rs`, `adapter_version = "claude-code-transcript-0.1"`)

The source is `claude_code_transcript`: the session transcript that Claude Code
writes on the local machine. The Desktop app, the interactive CLI and `-p` write
it in the same format, with no setup.

| File | Holds | Adapter version of its records |
| --- | --- | --- |
| `<project>/<session>.jsonl` | The main transcript | `claude-code-transcript-0.1` |
| `<project>/<session>/subagents/agent-*.jsonl` | One subagent per file | `claude-code-transcript-0.1` |
| `<project>/<session>/subagents/model-calls/calls.jsonl.record` | The [compaction log](#compaction-calls), first observed on engine 2.1.340 | `claude-code-transcript-0.2` |

For a [T3 task interval](../cli-design.md#collect-a-t3-task-across-engines)
use `ingest t3` and the explicitly authorized main file. With `--pages`,
bind that file by name and include all local activity references for
the launch. Name a separately authorized compaction log with
`compactionLog` in the binding. Message, block and tool identifiers can
link an assistant response to one T3 launch. The transcript reader
combines repeated blocks of that response before projecting usage.
The hosted reader also matches a `srvtoolu_`
identifier to the corresponding server web search. It requires a nonempty
`stop_reason` and a settled request, including for the last message when
the host launch has ended. A running or unterminated tail remains visible
in `pending_requests`. No tool outcome is implied by the match.
A matched subset gives no evidence of whole-file
coverage. Hosted requests have derived message keys and reserve the
corresponding direct claims. Never import the same message through both
paths. Later guarded snapshots can supply missing usage fields on
the same verified message. Zero is evidence. Conflicting amounts remain
disputed. The session's compaction log can join the same import as a second
authorized file, [bound to the launch by its boundary](../cli-design.md#collect-a-t3-task-across-engines).
Check the [workflow rows](../cli-design.md#check-a-workflow-offline) for
`host-delegation`, `native-child`, `compaction` and `defer` separately.
A [delegated T3 thread](../cli-design.md#delegated-claude-code-threads)
uses its own Run with a registered parent. A Claude native subagent
transcript alone qualifies only for a file preview in T3.
The remaining instructions describe direct imports.

Every direct import also writes [coverage proofs](#coverage-proof), which carry
`claude-code-transcript-0.3`.

Import each file separately with `art ingest claude-code`;
`art ingest inspect claude-code` previews an import. The OTel logs that Claude
Code exports are a source of their own
([Claude Code OTel logs](claude_code_otlp.md)), imported with
`art ingest claude-code-otel`. So are the events of a cloud session, which
leaves no transcript on a disk
([Claude Code session events](claude_code_session_events.md)). A session is
imported through one of these sources only.

## Recognition and engine

A file is read as a transcript only when every record belongs to the transcript.
A record belongs to it when it

- has a `type`,
- names no `session_id`, and
- carries `sessionId`, and in a `user` or `assistant` record also `uuid` and
  `parentUuid`.

The file history entries (`file-history-snapshot`, `file-history-delta`) are the
only transcript records without `sessionId`, and they carry no `uuid`.

Every other record is foreign, such as one of a stream-json export, an OTel
export or the log of another harness. A file with a foreign record fails before
writes, and the diagnostic names the offset and `type` of the first one:

| Error | The rest of the file |
| --- | --- |
| `unsupported_claude_code_log` | Holds no transcript record that names its session |
| `mixed_transcript_records` | Holds transcript records that name their session |

Supported engines write no other record without `sessionId`. A record type that
a later engine adds without it therefore fails with a diagnostic that names its
type, rather than being read silently. Whether `api-request` records are present
plays no part. A file that holds only file history entries so far is a
transcript and publishes nothing yet.

The supported range starts at Claude Code engine 2.1.335: ART serves LaneFlow
and supports the engines LaneFlow runs, not every release. A file with any
record that names an older engine in `version`, whatever its type, fails before
writes with `unsupported_engine_version`, since an `api-request` alone is enough
to publish an attempt. A record that names no engine is not checked. Older
engines wrote messages while they streamed and could leave usage short of the
final count, which this contract does not model.

## Session and anchor

The anchor is `sessionId`, and only its digest is published. Subagent files and
the compaction log share the anchor of the parent session.

Each record belongs to the session it names. A file may name several sessions,
and an explicit `--source-anchor` must agree with every one of them
(`source_anchor_mismatch`). Two kinds of session hold records that another
session wrote first:

- **Derived session**, such as a fork. It copies the records of its parent into
  its own file and appends its own. Copied records keep their native IDs, so
  they make the same claims as in the parent's file. A Run of the derived
  session that is not the parent's Run needs a range that leaves the copied
  records out.
- **Continued session**, which goes on after the context of another ran out. Its
  `derived-from` record names the previous session `via` `compact` or `launch`.
  It carries the tail of the previous session into its own file: the carried
  records keep their `uuid`, message IDs and times but name the new `sessionId`.
  They therefore claim the previous session's messages under another anchor, and
  an import that selects them fails with `source_anchor_mismatch` in a Run that
  holds the originals. A carried block may also state zero counters beside the
  reasoning it kept, a usage that contradicts itself. The carried records are
  dated within the previous session's file, so a range that starts at the first
  prompt the new file writes itself leaves them out.

### Engine and entry point

The transcript names the engine that wrote a record in `version` and the entry
point that started the engine in `entrypoint`, such as `claude-desktop`, `cli`
or `sdk-cli` (`-p`).

- For `anthropic/claude-code/desktop`, `harness_version` is the engine version
  from `version`. The engine updates apart from the Desktop app, whose own
  version the transcript never records.
- `art run start` writes `harness_version` once, as given, `unknown` by default.
  The caller reads it before the start from the latest record of the session's
  transcript that names a version, since the task's first request is already
  written then. An import never fills or corrects it, so a rebuild reads the
  same value. An engine that updates during the Run shows only in the `version`
  of the records.
- `entrypoint` names how the engine was started and never decides the harness:
  `harness_id` is the one `art run start` declares. On engine 2.1.353 the
  interactive CLI writes `cli` whether an ordinary terminal or the Desktop app's
  terminal panel starts it, and no transcript field tells the two apart
  ([Measured coverage](#measured-coverage)).

### Session lookup

For `anthropic/claude-code/desktop`,
[session lookup](../cli-design.md#locating-a-session) considers only main
transcripts at `projects/<project>/*.jsonl`. The file must contain a `user` or
`assistant` record of the main chain that names the session; sidechain records
alone are not enough. For a fork that also names another session ID, pass the
file explicitly with `--file`. Lookup finds the file, not the range: set the
bounds separately so that they leave out inherited requests, even where a
continuation has replaced their session IDs.

## Mapping

| Native evidence | Stored data |
| --- | --- |
| `assistant` records sharing one `message.id` | One request, keyed by `message.id`, which is also `native_message_id`. Each record holds one content block and is dated when that block finished streaming. Usage and `stop_reason` come from the records of the message ([Terminal evidence](#terminal-evidence)). |
| `api-request` | Optional. When present, the start of the request whose messages name it in `requestRef`, and `requested_effort` from `params.output_config.effort`. |
| `api-request` that no message names | One attempt with unknown usage, status `incomplete` and `gap_reason = "missing_response"`, published once the harness has moved on from it or with `--finalize` ([Unanswered attempts](#unanswered-attempts)). |
| `assistant.effort` | `configured_effort`. `perTurnEffort` stays unmapped until its meaning is known, and `reported_effort` stays `null`. |
| `tool_use` blocks and their `tool_result` | One tool call per `tool_use` ID, with `tool_category = "claude_tool"` and `request_id` set to the request of the message that holds the block. A result with `is_error = true` gives `failed`, any other result `succeeded`. |
| `assistant` with `isApiErrorMessage` or model `<synthetic>` | Not a request: the harness wrote it in place of a response, so no API call produced it. |
| `cost-state` | Not imported. It holds running totals of the process since `startTime` and also counts calls the transcript does not record. Whether a resumed session starts the totals again depends on how it resumes: the samples behind this contract started again, while upstream reports keep the same `startTime` after a normal exit and `--resume`. Either way the totals do not follow requests. |

`request_id` and `tool_call_id` are `{run_id}:` plus the record's
`ingest_event_id`, which carries the source and record kind. The source claims
its own messages, as every source does ([architecture section
6.2](../architecture.md#62-source-anchor-and-record-identity)).

Ordinary records with `isSidechain = true` belong to a subagent that has no
session of its own. They are `run_tree` records of the Run they are imported
into. [Compaction calls](#compaction-calls) have a scope rule of their own.

### Input categories

Claude Code reports input in three disjoint categories and never an input total.
The adapter records only what upstream discloses:

| `message.usage` | Stored field |
| --- | --- |
| `input_tokens`, uncached input only | `uncached_input_tokens` |
| `cache_read_input_tokens` | `cache_read_input_tokens` |
| `cache_creation_input_tokens` | `cache_write_input_tokens` |
| `output_tokens` | `output_tokens` |
| `output_tokens_details.thinking_tokens` | `reasoning_output_tokens` |

`input_tokens` stays absent from the record. The projection derives the input
total under the partition semantics of the source (architecture sections 3.2 and
6.3), so a derived total is never attributed as if it had been disclosed.

### Terminal evidence

A record of the message that states a non-null `stop_reason` is terminal. The
usage of the message is the usage of its last terminal record, and each field
that record states is exact. A record without `stop_reason` is a snapshot.

Every record's usage is a lower bound of the message's usage. When the records
state more than the last terminal record does, `observed_usage` holds the
largest value each field states among them, as disclosed. The projection takes
every field's lower bound from it and derives across fields
(`usage::Bounds::close`), so the record never holds a value that no transcript
record states. Each field is decided on its own: a field the last terminal
record states stays exact beside a field it leaves out.

`gap_reason` names what is missing:

| Gap | Condition |
| --- | --- |
| `missing_usage` | No record states any value, a usage object without values included. No other gap of this table is added |
| `missing_terminal_usage` | The last terminal record leaves out a field that another record states, including no usage at all |
| `terminal_usage_conflict` | The last terminal record states a field below what another record stated. The projection withdraws the exact value of that field. The gap can hold together with `missing_terminal_usage` |
| `missing_terminal_record` | The message has no terminal record; only `--finalize` publishes it |

A message with a terminal record has ended whatever its usage states, so it
completes as any other.

### Completion

A message is complete once it has a terminal record and, after its last block,
the file holds a record that carries `sessionId` and is neither one of its
blocks nor a result of its tools. A record without `sessionId` proves nothing
about the message. The request is published only when its message is complete.

`--finalize` states that the file has stopped growing, so every message not yet
published is published:

- a message with a terminal record, exactly as if a later record had followed
  it;
- a message without one, as a partial request whose usage is known only as lower
  bounds: no exact field, the values of its records in `observed_usage`, and
  `gap_reason = "missing_terminal_record"`.

The request is therefore the same however the log is cut, whether the engine
writes the blocks of a message together or one by one. Supported engines write
them together after the message ends, every block terminal and with the same
usage; that is observed behavior, not a guarantee.

A tool may start, and its result may be written, before the later blocks of its
message. It is published once its result exists and its request is published,
never before the request, so a written tool always has its request. With
`--finalize`, a tool without a result is published with status `unknown`.

### Unanswered attempts

An attempt is an `api-request` that no message names. The harness sends the
requests of a line one at a time, a line being the requests of one `sessionId`
with the same `agentId` and `querySource`. An attempt is complete once a later
`api-request` of the same session shows that the harness no longer waits for it:

- one whose `base` is the attempt's `id`, whether it sends the same request
  again or another one; or
- the next one of the attempt's line, when it has no `base` and so starts a new
  chain.

Any other later request proves nothing: one whose `base` the file does not hold,
one of another line that has no `base`, and any request of another session. A
fork copies an attempt that the parent session may still answer, and the answer
is written only to the parent's file.

Moving on completes the attempt but proves no outcome, so its status is
`incomplete`. Only evidence that names the attempt could make it `failed` or
`cancelled`, and the transcript holds none: a `system` record with
`subtype = api_error` has no request ID, so it proves neither completion nor
outcome.

The rule rests on every transcript of engines 2.1.335 to 2.1.345 on one machine,
about 9,070 requests, nearly all of Desktop sessions and 24 of terminal runs.
Each `base` was the request before it on the line. No response was written after
the next request in any of 8,980 requests that name a `base` and 63 that start a
new chain within their session. If a response did follow, the attempt would
count as one extra request of unknown usage, and no usage would count twice.

### Request times

A request ends when its last block finished streaming, the latest timestamp
among its records. That is the end this metric measures, not the end of the
response. It starts at its `api-request`, and `request_latency_ms` is the
difference.

Without that record the start and the latency stay `null`, and the request is
partial with `gap_reason = "missing_request_start"`. A file without any
`api-request` is imported the same way.

## Compaction calls

The engine can write the context compactions of a session to
`<project>/<session>/subagents/model-calls/calls.jsonl.record`. Look for that
file beside the main transcript and the subagent files, and preview and import
it with `--file` and the same session's Run bounds. The file name plays no part
in parsing or identity, and session lookup finds only the main transcript.

The [observations in
#119](https://github.com/illusion-tech/agent-run-tracker/issues/119) cover 62
calls in ten sessions on engines 2.1.340, 2.1.341, 2.1.345 and 2.1.347. The
earliest observed version is 2.1.340. Sessions compacted only on 2.1.337 or
earlier had no such file. Availability on other versions is not verified. A
later count in [#179](https://github.com/illusion-tech/agent-run-tracker/issues/179)
covers 133 ended calls in 24 sessions, up to engine 2.1.355.

- **Pairing**: each `attachment` with `attachment.type = model_call` and
  `attachment.source = compact` carries either `sent` or `came`. `parentUuid`
  leads from `came` to an earlier `sent` of the same `sessionId`, directly or
  through any number of `user` records. Interleaved calls can finish in any
  order. The two timestamps give the start, the end and the elapsed time.
- **Record order**: in every log counted in #179 each record follows its parent;
  4 calls had no `user` record in between, 128 had one and 1 had two. ART needs
  less: the `sent` and the `user` records come before the `came`, and a `user`
  record comes after the `user` record it names as its parent. The `sent` can
  follow its `user` records: `U1` with parent `S`, `U2` with parent `U1`, the
  `sent` `S`, then a `came` with parent `U2` is a pair.
- **Selection**: the `sent` timestamp selects the whole call, including a `came`
  beyond the upper bound. A paired call is published immediately, even at the
  end of the file. Until `came` arrives, a selected `sent` counts toward
  `pending_requests`, even with `--finalize`. Import the same range again once
  it is written, with `--run` if the Run has ended.
- **Model, effort and usage**: `sent.model` and `sent.output_config.effort` give
  the raw model and the requested effort. An answered `came` requires a request
  ID, a stop reason and all four usage counts, which map to the same fields as
  message usage. ART stores only these facts, never message content, request
  parameters or other keys of the usage object.
- **Unanswered calls**: a `came` with `isAnswered = false` gives an `incomplete`
  request, or an `aborted` one when `isAborted = true`, with the gap
  `missing_response`. Counts it discloses are kept, undisclosed counts stay
  unknown, and absent usage adds `missing_usage`.
- **Identity**: `came.requestId` identifies the request (`compact_req`). An
  unanswered call without it uses the `uuid` of the `sent` record
  (`compact_attempt`). Both bind `native_event_id` and leave `native_message_id`
  empty. The same records read from another path add no usage.
- **Scope**: the calls are `run_self` deltas. `agentId = model-calls` with
  `isSidechain = true` marks the session's compaction log and names no child
  agent. This agrees with the scope of an OTel request without `agent_id`.
- **Errors**: another call source (`unsupported_model_call_source`), a malformed
  record or one without a valid timestamp (`invalid_model_call`), and a `came`
  that does not lead to exactly one `sent` still without an answer
  (`unpaired_model_call`), such as through a missing, circular or ambiguous
  link, fail before any write, with or without bounds. The diagnostic gives a
  byte offset and does not echo the payload.

Validators of ART releases before 0.8.0 reject these records. Upgrade the
readers and the validator of the data repository before you share them. The main
and subagent records keep `claude-code-transcript-0.1` and need no migration.

## Range import

`art ingest claude-code` and `art ingest inspect claude-code` take the bounds of
[Range import](ranges.md). A range whose `--since-ms` is after its `--until-ms`
fails with `inverted_range`.

[Preview](../cli-design.md#preview-identity-and-selection) reports its request
bounds by the start points below. It checks `version` across the attempt and
message records of each published request, or on both records of a compaction
call, and conflicting versions give a null engine version. Requests that are
pending or out of range add no evidence.

### Unit and start point

A range selects whole requests. A request takes with it its `api-request`, every
record of its message and every tool whose `tool_use` block that message holds,
with its result. An unanswered attempt and a compaction call are each a unit of
their own.

| Unit | Start point |
| --- | --- |
| Request with an `api-request` | The `timestamp` of the `api-request` |
| Request without one | The earliest `timestamp` among the records of its message |
| Unanswered attempt | The `timestamp` of its `api-request` |
| Compaction call | The `timestamp` of its `sent` record |

With bounds, an import fails with `missing_range_timestamp` when any unit of the
file has no start.

A usage that contradicts itself, such as reasoning above the output it belongs
to, is a fault of its unit. It fails the import before writes with
`contradicted_usage` when that unit is selected. A range that leaves the carried
records of a continued session out therefore imports the session's own requests.

Apply the bounds separately to each file of the session. In the file of a
[derived or continued session](#session-and-anchor), a range that starts after
the copied or carried records leaves them out.

### Pending units

A selected unit is pending while its request, or any of its tools, is not yet
published. A tool may follow its request, so successive imports of one range can
publish a unit in parts. A result written before its message is complete waits
with it: until then the unit counts one pending request and one pending tool. Of
the unanswered attempts of a line, only the last stays pending while the session
grows. Each attempt keeps its own start point, whichever range holds the next
request.

Preview and import report the selected units still pending as `pending_requests`
and `pending_tools`. They report `pending_tail_only: true` when everything
pending in the selection belongs to the last unit of the file, the one whose
start no other unit of the file follows. A pending unit in the middle of a file,
or a range that stops before a later unit, is no tail.

### Ending a Run

A Run ends according to what the last import of each of its files and ranges
reported:

| Last reports | End |
| --- | --- |
| Nothing pending in any file and range, even when a range selected nothing | Needs no declaration |
| Nothing pending or only the tail in every file and range, each read at the file's current content, and a tail in at least one | `--completeness partial --gap-reason uncollected_tail` |
| All ranges confirmed, only tools pending | `--completeness partial --gap-reason pending_tool_result` |
| Other pending requests, stale or unconfirmed records | `--completeness partial --gap-reason missing_response_records` |

[`art run end`](../cli-design.md#run-lifecycle-art-run) checks the end against
the imports recorded in the worktree. It refuses `uncollected_tail` unless they
show the tail pending and nothing else. Use separate codes for missing
requests and missing tool results when both occur.

- `pending_tool_result` identifies a confirmed range with pending tools.
  It cannot discharge a pending request. It leaves independent token
  evidence intact. The range count alone does not identify an attempt,
  so it cannot be cleared by a later unrelated tool result.
- `run finalize --allow-partial` records `missing_tool_result` for tool gaps.
  It adds `missing_response_records` for missing model responses or unread
  ranges. An explicit missing-response declaration remains in force.

- `missing_response_records` leaves the exact totals of the Run and its tree
  unknown in every report and in a rebuild from the JSONL, whatever other Runs
  of the work item state. The declaration stays after the units are published.
- `uncollected_tail` fits a Run that imports its own session: it ends while the
  request that runs the import is still in flight. The reason also covers the
  requests that the Run makes after the import, up to its end, which are not
  collected either. `run_ended` records it beside `missing_response_records`, so
  the exact totals stay unknown too. If that confirmed tail also holds
  pending tools, `run end` retains `pending_tool_result` alongside the
  response gap. Completed tool intervals then prove a lower bound. A
  tail without additional gaps appears separately in doctor and summary.
- What was the tail of an earlier content may sit in the middle of a later one,
  so a range read at an earlier content counts only once it is imported again.
  For this check the import records its counts and the flag for the file and
  range in the worktree that ran it, with the digest of the content it read.

### Ending after the session stops

A Run can defer its end instead with
[`art run defer`](../cli-design.md#run-lifecycle-art-run), which closes each
recorded range at a cutoff, by default that moment. Once the session has stopped
writing, `art run finalize` imports each range again with `--finalize`. The
request that ran the deferral has its response by then, so the range leaves
nothing pending and nothing that only `--finalize` publishes without a terminal
record, and the Run ends as `complete`. A request started before the deferral
stays in its range when its result comes later, since a range selects by start.
Whether the totals of the Run are then exact depends on its
[coverage proofs](#report-rule).

Defer when something will run `finalize` after the session, such as a hook at
the end of the session or the next session in the repository. End in the
session, with `uncollected_tail`, when nothing will, when the transcript will
not be readable on this machine later, or when the records must be published at
once.

### Collecting the range of an ended Run

Name the Run and its month:

```sh
art --data-repo <DATA_REPO> --repo <REPO> ingest claude-code \
  --file <TRANSCRIPT> --run <RUN_ID> --year-month <YYYY-MM> \
  --since-ms <START> --until-ms <END>
```

## Coverage proof

Each import of a transcript file writes one `transcript_coverage` record, a
proof, for each session the file names, beside the records it publishes. A proof
states, in counts and digests only, what the import selected and what it found
there. It states no usage. A report reads the proofs of a Run to decide whether
its records hold every Agent work call of the Run
([architecture section 3.6](../architecture.md#36-what-a-runs-usage-counts)).

- A proof carries `adapter_version = "claude-code-transcript-0.3"`, the anchor
  of its session, `scope = run_self` and no gap.
- A preview writes no proof. `art run finalize` writes the proofs of each range
  it imports again, with the records of the range.
- An import whose selection or result differs writes a new proof beside the
  earlier ones. One that gives the same proof writes nothing, whatever the file
  is called. A proof of another Run is a record of its own.
- `art ingest claude-code` counts new proofs in `events_written`, so an import
  that only leaves units pending still writes one.

ART releases before 0.9.1 reject `transcript_coverage` records. Move the
[pinned release](../cli-design.md#pinned-release) of the data repository to
0.9.1 or later before you publish a Run that holds one.

### Fields of every proof

| Field | States |
| --- | --- |
| `file` | Which file the import read: `main`, `subagent` or `compaction` |
| `since_ms`, `until_ms` | The bounds of the import, `null` for a bound it did not set |
| `finalize` | Whether the import used `--finalize` |
| `cutoff` | Whether `art run finalize` made the import, closing a range of a deferred Run at the Run's cutoff. `until_ms` is then the cutoff, and `finalize` is `true` |
| `replaces_until_ms` | With `cutoff`, the upper bound of the range it closes, as the import before the deferral selected it: never earlier than `until_ms`, and `null` when that range had none. `null` for any other import |
| `after_cutoff` | `true` when an import other than `art run finalize` read a range that the Run already held closed at its cutoff: before the import read the file, the Run had a proof with `cutoff` of the same file, session and bounds. Absent otherwise. A proof carries no time, so only this field tells such an import from one before the deferral with the same bounds |
| `requests` | The request records it published for the session, unanswered attempts and compaction calls included, whether or not the Run already held them, each as the `req_` digest of its identity |
| `pending_requests` | The number of selected requests of the session that it left pending, such as a reply that has its terminal record but nothing after it yet. A pending request that names no session counts for every session of the file |

The import judges from the records which file it read:

- a file with [compaction calls](#compaction-calls) is the compaction log;
- a file whose `user` and `assistant` records are all sidechain records of one
  `agentId` is a subagent file;
- any other file is a main transcript.

### Main transcript

| Field | States |
| --- | --- |
| `unanswered_attempts` | The number of [unanswered attempts](#unanswered-attempts) among the published requests |
| `launched_agents` | The subagents that selected requests launched, as `agt_` digests: the `agentId` that `toolUseResult` names on the result of a tool whose message the range selects |
| `launches` | Each launch that a selected request made, as the `gen_` digest of the subagent's ID and the launch's place, from 1, among that subagent's launch results in the file. The same result carried over twice counts once. A resumed subagent has one launch for each result |
| `finished_launches` | The end of each of those launches that reports `status = completed`, as the `fin_` digest of the subagent's ID, the launch's place, the four counts of its `usage` and its `totalToolUseCount`. A launch in the background (`async_launched`), or one that does not report `totalToolUseCount`, has no end here |
| `open_launches` | The number of `Agent` or `Task` calls in selected main-chain messages that have no tool result in the file: a subagent still running, which the file cannot name yet |
| `boundary_segments` | For each selected compaction boundary, the root of the segment it closes, as a `seg_` digest |
| `unrooted_boundaries` | The number of selected boundaries whose root the file does not name, such as one that a continued session carries at its start |
| `session_compacted` | Whether the file holds a boundary of the session at all, in the selection or not. No check reads it |
| `compaction_calls` | The calls of the session's compaction log that start in the selection, answered or not, as `cal_` digests; empty when there are none, `null` when the import cannot tell ([below](#compaction-calls-that-the-import-saw)) |
| `earlier_compaction_calls` | For the `boundary_segments` whose call the log shows before the selection, the calls for the segment that were sent before it ([below](#calls-that-came-before-the-selection)). Absent when there are none |
| `engines` | Each entry point and engine version that the selected messages and boundaries name, as `<entrypoint>@<x.y.z>`, such as `claude-desktop@2.1.353` |

A **compaction boundary** is a main-chain `system` record with
`subtype = compact_boundary`. The range selects it by its `timestamp`; one
without a time counts in every range. Its **segment root** is the latest earlier
record of its session that starts a segment: a `user` record or a boundary with
a null `parentUuid`. A root without a `uuid` ends the segment before it but
names none.

In `engines`, a record without a valid entry point names `unknown@…`. A message
none of whose records names a version, or a boundary without one, names
`…@unknown`. `api-request` records name no entry point and add nothing.

#### Compaction calls that the import saw

The harness can send a compaction call before it writes the boundary, and a call
sent before the first boundary leaves no trace in the main transcript. The
import therefore reads the session's compaction log next to the transcript,
`<session>/subagents/model-calls/calls.jsonl.record`, and lists the calls it
finds. `compaction_calls` is `null` unless all of these hold:

1. **The transcript is where the harness writes the session.** That is
   `<session>.jsonl`, with a session ID of hex digits and dashes, in a directory
   of the harness's `projects` directory. `projects` is in `CLAUDE_CONFIG_DIR`
   when that is set for `art`, and otherwise in `.claude` in the user's home.
   The directory is named after a working directory that the session's records
   name in `cwd`, with every character other than an ASCII letter or digit
   replaced by `-`. A copy elsewhere, even in a directory of the same name, and
   another file of that directory, such as a backup, do not qualify.
2. **A log that exists is the session's own and can be imported.** Every record
   names the session, carries `agentId = model-calls` and `isSidechain = true`,
   and is a call (`model_call` attachment) or a `user` record of the log, with
   at least one call. A log that the import cannot read or that
   `art ingest claude-code` would refuse does not qualify, such as one with a
   record of another format, an invalid call or a `came` whose `sent` is
   missing. Nor does another file in its place, such as a transcript or the log
   of another session.
3. **A log that is missing would have been written.** Every record of the
   session that names an engine names 2.1.340 or later, and at least one names
   an engine. The proof then states an empty list. Earlier engines wrote
   boundaries without the file.
4. **The log still holds what the Run saw.** The log only grows. When an import
   or `art run finalize` reads the transcript into a Run, the log must hold
   every call that the Run's main proofs of the session saw, in their selection
   or before it, whatever their bounds. A log that lost a call, or that has gone since, was moved or
   replaced.
5. **A missing log does not deny an earlier `null`.** When the Run holds a proof
   at the cutoff of the same range that states `null`, a log that is still
   missing does not show what could not be read then.

#### Calls that came before the selection

The harness can compute a summary ahead and write the boundary much later. When
no Run was active as it sent the call, no Run ever holds the call, although the
boundary falls in the range of a later one. A proof therefore states the earlier
calls for each segment for which all of these hold:

- every selected boundary that closes the segment has a time and states
  `compactMetadata.precomputed = true`;
- the log of the previous section holds an answered call for the segment that
  was sent before `since_ms` and answered no later than the boundary;
- no answered call for the segment was sent in the selection. Such a call pairs
  the boundary once it is imported.

`earlier_compaction_calls` then lists every call for the segment that the log
shows before the selection, answered or not. Each states its `cal_` digest
(`call`), the `seg_` digest of the segment (`segment`), when it was sent
(`sent_at_ms`) and whether the log shows its answer (`answered`). The list is
sorted by `call` and holds an answered call for each of its segments.

The calls only pair the boundary. They stay outside the Run: the import writes
no request record for them and states no usage. A proof without `since_ms`, or
whose `compaction_calls` is `null`, lists none, and a proof that lists none
leaves the field out; `art validate` refuses an empty list. ART 0.10.0 and
earlier refuse a record with this field.

A proof states what the log showed, and the report judges whose work the call
is. A range of the session's main transcript that covers `sent_at_ms` holds the
call, whatever its own import could read of the log, and in whatever order the
ranges were imported:

- a range of the same Run: the Run has to import the call, answered or not;
- a range of any Run whose requests are in the session: an answered call pairs
  the boundary only once that Run imports it.

A range without an upper bound covers every call after its start.

Pairing a boundary and holding a call are separate questions. One answered call
for the segment pairs the boundary, whichever Run holds it and whatever other
calls for the segment there are. A call without an answer closed no compaction,
so it never keeps the boundary of another Run unmatched. It stays the matter of
the Run whose range covers it: `compaction_unproven` until that Run imports it,
and then a request with a `missing_response` gap.

### Subagent file

| Field | States |
| --- | --- |
| `agent` | The subagent's ID, as an `agt_` digest |
| `final_replies` | The end of each launch that the import published: for each reply that calls the harness's `SubagentHandback`, the `fin_` digest of the subagent's ID, the reply's place, from 1, among the file's handbacks, its four usage counts and the number of tool calls up to and including it, handbacks not counted |
| `broken_links` | The number of records whose `parentUuid` names no record of the file, over the whole file whatever the selection. The harness writes a subagent's file as one chain from one root, so a copy that lacks its start or middle shows here |
| `continues_after_selection` | Whether the selection has an upper bound and a request of the file starts after it. The subagent then went on working past the selection, and its later requests belong to the range that holds their start. A prompt or other record after the bound is not enough |

A reply without a handback is no end, whatever usage it states. `final_replies`
is therefore empty for a file that has no handback yet, for a selection that
ends before one and for a file without any.

### Compaction log

| Field | States |
| --- | --- |
| `calls` | Each call that the import published, answered or not, as the `cal_` digest of the `uuid` of its `sent` record |
| `compaction_segments` | For each answered call that it published, the root of the segment the call summarized, as a `seg_` digest: the `first` of the first entry of `sent.from.runs` whose `agentId` is absent or `null`. A segment summarized twice appears twice. A call without a root adds nothing |

### Digests and identity

A digest is one of these prefixes followed by 32 hex digits, so native IDs stay
private:

| Prefix | Digest of |
| --- | --- |
| `req_` | The identity of a request record |
| `agt_` | A subagent ID |
| `gen_` | A launch |
| `fin_` | The end of a launch |
| `seg_` | A segment root |
| `cal_` | A compaction call |

Lists are sorted and hold each item once, except `compaction_segments`, which
holds one item for each answered call with a root.

The proofs of different files match by equal digests: a launched subagent and
its file by `agt_`, the end of a launch and the reply that handed its result
back by `fin_`, a compaction boundary and an answered call by `seg_`, and a call
that the main transcript's proof saw and the imported call by `cal_`.

The identity of a proof is
`claude_code_transcript:coverage:<run_id>:cov_<digest>`, the digest of the Run,
the anchor and the proof as published. `art validate` recomputes it, accepts in
each kind of proof only that kind's own fields, and checks the counts against
each other (`transcript_coverage_shape`).

### Report rule

A report derives `transcript_unrecorded_calls` for a Run with transcript
requests unless its proofs pass every check
[below](#what-keeps-a-run-a-lower-bound). With the gap, each request keeps its
exact usage and latency, while the exact totals and the request count of the Run
stay unknown. Passing the checks removes this gap only: a gap that a request or
tool of the Run states, or that the Run declared at its end, stays. A Run that
ended as `complete` and has no gap is complete, with exact totals and an exact
request count.

**Which proofs count.** The checks read the proofs of the sessions whose
requests the Run holds. The file of a fork names its parent session too, and the
proof of that session adds nothing to the Run. Only `selection_pending` reads
the proofs of every session.

**One selection.** The proofs in a Run of one file and session, and of one
subagent, with the same `since_ms` and `until_ms`, whatever `finalize` states,
are read together, so the order of the imports does not matter. A file only
grows, so what any import of it showed holds: every digest that any of the
proofs lists counts, and so does an unanswered attempt, an unrooted boundary or
an unverified engine that any of them states. A launch keeps its place and its
end, so a later launch adds to what an earlier one showed and never withdraws
it.

What can still change comes from the latest import alone: the pending requests,
the launches still running and whether the compaction log could be read. Of the
proofs of one selection, the latest is the first by this order:

1. one with `cutoff` or `after_cutoff`;
2. the one that saw the most requests, published and pending;
3. the one that published the most;
4. one that could read the compaction log;
5. the one that saw the most launches still running.

Among proofs with `cutoff` or `after_cutoff`, any that could tell the compaction
calls settles them, since the range was over by then. Each call it saw still has
to be in the Run.

**A range closed at a cutoff.** A proof with `cutoff` replaces the proofs of the
range it closes: those of the same file, session and `since_ms` in that Run
whose upper bound is its `replaces_until_ms`. A range imported with several
upper bounds that close to the same range has one proof at the cutoff for each
of them.

- A replaced proof still lists the requests it published, which the Run holds.
  Everything else it states of its range gives way: what was pending or running,
  and the launches, ends, boundaries and compaction calls it saw. The proof at
  the cutoff was read once the session had stopped, up to where the Run ends,
  and what starts after the cutoff is no work of the Run.
- A later import of the closed range (`after_cutoff`) is not replaced, even when
  the range had the same bound before. It counts beside the proof at the cutoff.
- Any other range of the session stays as it is, such as one with another lower
  bound, or one imported with `--finalize` and an upper bound beside an open
  range.

**An incomplete subagent file.** A subagent proof with `broken_links` above 0
proves its requests and nothing more: no end, no continuation and no selection.

### What keeps a Run a lower bound

`art report doctor` lists the checks that a Run fails in `coverage_checks`, in
alphabetical order.

| Check | Fails when |
| --- | --- |
| `coverage_proof_missing` | A session of the Run's requests has no proof of its main transcript in the Run |
| `selection_pending` | A proof of any session left requests of that session pending, such as a reply that had nothing after it yet or a compaction call without its `came`. A session whose selected requests are all pending has no request in the Run yet, so every session counts |
| `requests_unproven` | A transcript request of the Run is in no proof of the Run for its session, such as one that an import without a proof wrote. Each request is checked by its digest, so overlapping selections prove nothing twice and cover nothing they do not list |
| `unanswered_attempt` | A main proof counts an unanswered attempt. No measurement has shown whether an unanswered attempt is billed |
| `subagent_unproven` | A launch of a selected request is not proven to its end (below) |
| `compaction_unproven` | A main proof could not tell the calls of its session's compaction log (`compaction_calls` is `null`), or a call that a main proof saw is in no compaction proof of the same session in the Run, such as one written after the log was imported. A call that the proof saw before its selection counts when another main range of the Run covers it |
| `compaction_unmatched` | A boundary segment of a main proof is in no compaction proof of the same session, imported into any Run, and no main proof of the Run shows an answered call for it before the selection, or shows one that the range of a Run covers, or a main proof counts an unrooted boundary. The compaction proof may be in another Run because a precomputed call can fall in an earlier range than its boundary |
| `engine_unverified` | A main proof with requests names an entry point and engine that no measurement verified, or none, or no main proof of the Run names a verified one |

Verified are `sdk-cli` from engine 2.1.352, and `claude-desktop` and `cli` from
2.1.353 ([Measured coverage](#measured-coverage)). An unknown entry point or
engine is not verified. `claude-desktop` stands for the Desktop app's own
sessions only, since a CLI in its terminal panel writes `cli`.

`subagent_unproven` holds when any of these is true:

- a main proof counts a launch still running (`open_launches`);
- a subagent that a main proof names as launched has no proof of its file with
  the same selection, without a broken link, in the Run;
- a launch of the selection reports no end, such as one in the background or one
  relaunched since;
- the end of a launch is in no `final_replies` of an unbroken subagent proof
  with the same selection in the Run.

Each launch is matched by its own end, so a resumed subagent whose launches fall
into two Runs is proven in each. The last condition has one exception, for a
subagent still working past the Run's upper bound: it passes when the subagent's
unbroken proof in the Run states `continues_after_selection` and an import of
its file, into any Run, reached that end. The later requests belong to the range
that holds their start.

### Completing a Run

Import the missing file, or the same file again once it is complete, into the
Run ([Collecting the range of an ended
Run](#collecting-the-range-of-an-ended-run)). Nothing published is ever undone.

| Check | What passes it |
| --- | --- |
| `coverage_proof_missing`, `requests_unproven` | The files of the session, imported again with ART 0.9.1 or later. A Run imported by an earlier release stays a lower bound until then |
| `selection_pending` | The same file with the same bounds, once the pending records are written |
| `subagent_unproven` | The whole file of each launched subagent, with the bounds of the main transcript, once the subagent has handed its result back, and the main transcript again once it holds the result of the launch |
| `compaction_unproven` | The main transcript, read where the harness wrote it, and the compaction log, both with the same bounds as before |
| `compaction_unmatched` | The compaction log, into the Run whose range covers the start of the call and with the bounds of that range. When no Run's range covers it, the main transcript, read where the harness wrote it and beside its compaction log, with the same bounds as before |

Never move the lower bound of the compaction log back to reach a call that was
sent before the Run. That would add usage to the Run that is not its own.

For a subagent still working past the Run's upper bound, import its file into
the Run with the Run's bounds, and import the rest with the next range, up to
the reply that hands its result back.

When the compaction log of a deferred Run was gone at `art run finalize`, put it
back first. Then import the main transcript and the log into the Run with its
`since_ms` and with the cutoff as `--until-ms`.

No import lifts the lower bound of a Run with an unanswered attempt, a launch in
the background, an unrooted boundary or an unverified engine, or of one that
needs a file that is lost or that lacks part of a subagent's chain. A later
release can verify more engines.

## Measured coverage

### Requests in OTel and in the transcript

Three measurements for
[#145](https://github.com/illusion-tech/agent-run-tracker/issues/145) captured
OTel log events through a local receiver, with every content gate off, beside
the transcript files. They matched each OTel `api_request` with the transcript
by `request_id`. Every session ran Haiku as its main model. The per-request data
stays outside the repository.

| Entry | Engine | Sessions |
| --- | --- | --- |
| `-p` (`sdk-cli`) | 2.1.352 | One session with the main loop and a built-in subagent, resumed twice and compacted by hand; two sessions that ran shell commands in automatic mode |
| Desktop (`claude-desktop`) | 2.1.353 | One session in automatic mode with shell commands and a built-in subagent, compacted by hand; one session that compacted automatically twice, both precomputed |
| Interactive CLI (`cli`) | 2.1.353 | One session in an ordinary terminal with a built-in subagent that compacted automatically twice; two sessions started from the Desktop app's terminal panel, compared by their records only |

| `query_source` | OTel requests | In the transcript files | Where |
| --- | ---: | ---: | --- |
| `sdk` | 52 | 52 | Main transcript |
| `repl_main_thread` | 5 | 5 | Main transcript |
| `agent:builtin:general-purpose` | 6 | 6 | Subagent files |
| `compact` | 6 | 6 | Compaction log |
| `agent_classifier` | 4 | 0 | None |
| `prompt_suggestion` | 3 | 0 | None |
| `generate_session_title` | 1 | 0 | None |
| `quota_check` | 1 | 0 | None |

- The transcript files hold the Agent work calls. What they leave out are
  auxiliary calls, which are no part of a Run's usage: about 2 to 4% of the cost
  of a Desktop session and about 1% of the CLI session. `-p` sent none.
- Every matched request carries the same `request_id` and the same four usage
  counts in both. The exception is the two precomputed compactions: two OTel
  `compact` requests and two answered calls with request IDs in the compaction
  log, whose usage was not compared. No transcript request is missing from OTel.
- Every compaction boundary of the automatic sessions paired with its call by
  segment root. The CLI compacts while it waits: its boundaries state no
  `precomputed` and follow their calls by 9 and 13 seconds, and the usage of
  both calls matched OTel.
- A CLI started from the Desktop app's terminal panel writes `cli` in every
  record, as in any other terminal, and only OTel's `terminal.type` tells the
  two apart. Against the Desktop app's own sessions it differs in `entrypoint`
  and in some record types and keys, each seen in one or two sessions.

A measurement covers its entry point from the engine it ran on. That a later
engine of the same entry point writes the same records is an extrapolation,
which ART accepts until a measurement shows otherwise (`VERIFIED_ENTRIES` in the
adapter).

Not measured:

- whether an unanswered attempt is billed: no `api_error` and no unanswered
  attempt occurred;
- a precomputed compaction sent long before its boundary, or computed again;
  recomputed calls of earlier sessions are in their compaction logs;
- sessions whose main model is larger, where the auxiliary share may differ.

### Observations behind the proofs

The proofs also rest on what the harness was observed to write, not on
identifiers that the engine states:

| Observation | Sample |
| --- | --- |
| The final reply of a finished launch is the one that calls `SubagentHandback`: it is the last reply of the file, and only that tool's result follows. The launch reports the usage of that reply, and `totalToolUseCount` is the number of tool calls in the file other than the one handback | All 15 finished launches, engines 2.1.340 to 2.1.353 |
| No two replies of a subagent file have the same four usage counts | 23 files, 255 replies |
| A subagent file is one chain from one root | 23 files, 1,075 records, none broken |
| The harness writes other records between a launch and its result, so the message that launches is complete and published while the subagent runs | All 15 synchronous launches |
| A boundary that a session writes after its first compaction call pairs with an answered call whose `first` is the root before the boundary | 99 boundaries in the 24 local sessions that have a log, engines 2.1.340 to 2.1.355 |
| A precomputed call is answered before its boundary, up to 44 hours earlier (median 26 minutes). Any other call is answered at most 0.2 seconds before it | 89 precomputed boundaries, all from Desktop, 9 of them with several answered calls for the segment; 10 others |
| The directory of a session is named after a working directory that its records name | 82 of 83 transcripts; the other states `null` |
| The compaction log is written with the first call, before any boundary. The earliest `sent` in any log is from 2.1.340. From that engine on, no session wrote a boundary of its own without the log, and one wrote the log for a precomputed call that never became a boundary | 83 local sessions |

- The compaction log names no boundary, and a boundary names no call. A call
  summarizes the segment that starts at its `first`, and the harness closes that
  segment with the next boundary of the chain, so the segment root pairs them.
- Desktop's automatic compaction is precomputed
  (`compactMetadata.precomputed = true`): the call is sent seconds to hours
  before its boundary. It can fall in an earlier range than its boundary, or in
  no Run at all, and one segment can be summarized more than once. Until the
  boundary is written, only the compaction log shows the call.
- When a segment was summarized more than once, an earlier call pairs its
  boundary even if the log lacks the last one. ART relies on the log to hold
  every call that the harness sent; no loss was observed.
- The call of a boundary that a derived session carries over from its parent is
  in the parent's log, so the boundary pairs with nothing in the derived
  session's own.
- No resumed subagent was observed, so whether a later launch counts its tool
  calls from the start of the file is not measured. If it does not, its end
  matches nothing and the launch stays a lower bound.

## Retired sources

Earlier versions also wrote records of the sources `claude_code_stream_json` and
`claude_code_otel`; they could read a transcript as stream-json. ART no longer
writes or reads these sources, and never converts their records or merges them
with others. A retired record is one whose `ingest_event_id` names a retired
source, or anchor evidence for such a record. It stays in its Run file, is never
read as usage and declares that its Run's usage is missing:

- The writer refuses a new retired record (`retired_source`), while a Run file
  that holds some accepts appends as any other.
- `art validate` applies to it only the rules every line obeys (event version,
  redaction, Run, unique identity) and lists it as a notice, not an error.
- It claims only its own identity, joins no anchor and is no counter reading, so
  it never changes a report of its own or of another business repository.
- Its Run has the coverage gap `retired_source`: it is no complete Run, the
  exact totals of its tree are unknown, and the report warns with the number of
  such records and their source.

Nothing needs to be deleted. Importing the main transcript, each subagent file
and any compaction log into the same Run restores the observed usage, and the
retired records keep counting for nothing. A Run whose transcript is lost, or
written by an engine older than 2.1.335, stays as it is: its usage is reported
as unknown, never as a complete zero.

## Acceptance

`tests/transcript.rs`, `tests/transcript_compact.rs`,
`tests/transcript_range.rs`, `tests/transcript_coverage.rs`, `tests/retired.rs`
and `tests/cli_workflow/claude_range.rs` check this contract. They must require
at least the following.

### Adapter

- **Cuts**: a message with two blocks gives the same request count, tokens, end
  and latency when the log is imported whole, cut after the first block and then
  imported whole, and rebuilt into SQLite.
- **Snapshots**: a message whose first block is a snapshot, followed by another
  record and then its terminal block, publishes nothing when the log is cut
  before the terminal block. Once a record outside the message follows, or with
  `--finalize`, it publishes one request with the terminal usage and end, the
  same as a whole import and a rebuild.
- **End of the file**: when the last line is a terminal block, an import without
  `--finalize` publishes nothing for that message. With it, the import publishes
  one request with the usage of the last terminal record, the end of the last
  block and the start that [Request times](#request-times) gives. A stopped file
  that holds only snapshots of the message gives, with `--finalize`, one partial
  request that keeps the observed usage as a lower bound.
- **Engine**: a file that names an engine older than 2.1.335 fails before writes
  with `unsupported_engine_version`, also when an `api-request` is its only
  record, with or without `--finalize`, and when the record is outside the
  range. An `api-request` of 2.1.335 alone gives one unanswered attempt with
  `--finalize`.
- **Unanswered attempts**: an attempt, an `api_error` record that names no
  attempt and a retry that succeeds give one `incomplete` attempt and one
  succeeded request. An unanswered attempt of a subagent is a request attempt,
  not a usage summary of the tree.
- **Completed attempts**: an attempt that a later `api-request` of its session
  names as `base`, with the same `requestDigest`, another one or none, is
  published without `--finalize` as the record that `--finalize` gives, and its
  range holds it even when the later request falls in the next range. So is an
  attempt whose line goes on with a request without `base`. In a chain of
  unanswered attempts, only the last stays pending. A later request whose `base`
  names another attempt, one of another agent or query source without `base`,
  and any of another session leave the attempt pending.
- **Recognition**: a transcript with or without `api-request` records is read as
  one. A stream-json log and a Codex CLI, Codex Desktop or Antigravity log fail
  with `unsupported_claude_code_log`, in preview and import alike. Appended to a
  transcript, each fails with `mixed_transcript_records`, as does one `user` or
  `assistant` record that lacks `sessionId`, `uuid` or `parentUuid`, or one
  record with a `uuid` and no `sessionId`.
- **File history**: a file of file history entries only publishes nothing. An
  entry after the last block of a message is accepted and, without `--finalize`,
  publishes nothing for that message.
- **Tools**: at every cut of a message with a tool, including one right after
  its tool result, a written tool has its request.
- **Lower bound**: a Run with transcript records and no coverage proof reports
  their usage as observed, while its exact totals and request count stay
  unknown, whether imported whole, replayed while growing or rebuilt.
- **Retired records**: a Run of an earlier version with a
  `claude_code_stream_json` tool record, and one with OTel records, their anchor
  evidence and a cumulative reading, active or ended, pass `art validate` with a
  `retired_source` notice. Each reports no usage, no complete Run and the
  `retired_source` warning, in a load and in batches alike. Importing the
  transcript into the same Run writes its request and its tool and reports only
  them; a replay skips both. A transcript of 2.1.334 fails and leaves the Run
  file and its report unchanged. A retired reading in another business
  repository, whatever its shape, changes no report.

### Ranges

- **Equivalence**: one log imported whole, imported in adjacent ranges into one
  Run, and imported range by range after each append gives the same request and
  tool records, the same counts in SQLite and the same reports. Each import adds
  its own [coverage proof](#coverage-proof). Adjacent ranges imported into two
  Runs give each Run exactly the units whose start point its range holds. For
  the same range, `inspect` and import give the same records and pending counts.
- **Bounds**: request A starts at 09:59:58 UTC with its `api-request`, holds a
  tool and ends at 10:00:02; request B starts at 10:00:03. An `--until-ms` one
  millisecond before 10:00:00 selects A with its tool and result, and
  `--since-ms` at 10:00:00 selects B only.
- **Pending request**: while A's reply is not yet written, importing A's range
  publishes nothing for A and reports it pending, and importing B's range never
  publishes A. Importing A's range again with `--run` after A completes
  publishes A once, the same as a whole import of the stopped file with
  `--finalize`. While B's Run is the active one, that import leaves its file
  byte for byte unchanged.
- **Pending tool**: with A's request complete and its tool result not yet
  written, importing A's range publishes the request and reports one pending
  tool. Once the result is written, importing B's range does not publish the
  tool. Importing A's range again publishes only the tool, with A's request
  count still 1, and a replay writes nothing.
- **Result before its message**: when a tool result is written while its message
  is not complete, preview and import publish neither and report one pending
  request and one pending tool. Once a record outside the message follows, both
  are published together.
- **Declared gap**: a pending unit still counts when a later import of another
  file, or of another range of the same file, reports nothing pending, and the
  Run ends as `missing_response_records`. Beside a Run of the same work item
  with complete usage, the exact totals and request count of the work item stay
  unknown before and after the unit is published, while the observed totals grow
  by its usage, in a report and in a rebuild alike. Only importing the unit's
  own range again clears its count. A range that selects nothing, in a Run ended
  without a declaration, leaves the totals of the work item exact.
- **Tail**: with A complete and B, the last unit of the file, in flight, preview
  and import report one pending request with `pending_tail_only: true`, and the
  Run ends as `uncollected_tail`; `art report doctor` lists it in
  `lower_bound_runs`. After the file grows with C, a range that stops before C
  leaves B's tool pending with `pending_tail_only: false`. The reason is refused
  while the whole-file record holds the earlier content, and again once the
  whole file, imported again, shows B's tool in the middle, until both ranges
  are imported again with only the tail pending. Pending units in two requests
  are no tail, and pending units in the middle refuse `complete`.
- **Derived session**: a file that holds the parent's A and its own B fails as a
  whole import into the child's Run with `record_owned_by_other_run` when the
  parent's Run holds A, and writes nothing. A range that selects only B
  succeeds.
- **Continued session**: a file whose carried block states zero output beside
  its reasoning fails as a whole import with `contradicted_usage`. A range that
  starts at the file's own first prompt imports its own requests.
