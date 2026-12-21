# `claude_code_transcript` (`src/adapters/claude_transcript.rs`, `adapter_version = "claude-code-transcript-0.1"`)

The [compaction log](#compaction-calls) uses `claude-code-transcript-0.2`,
and [coverage proofs](#coverage-proof) use `claude-code-transcript-0.3`.

Claude Code is imported from its session transcript, described below. The OTel
logs that Claude Code exports are a source of their own
([Claude Code OTel logs](claude_code_otlp.md)), imported with
`art ingest claude-code-otel`. `art ingest claude-code` and
`art ingest inspect claude-code` read a file as a transcript only when every
record belongs to the transcript (below). A file with a record of another
format, such as a stream-json or OTel export or a log of another harness, fails
before writes with `unsupported_claude_code_log`, or with
`mixed_transcript_records` when transcript records that name their session are
in it too; the diagnostic names the offset and `type` of the first such record.
ART reads no stream-json records, and OTel logs go through their own command. A
session is imported through one of the two sources.

For `anthropic/claude-code/desktop`, [session lookup](../cli-design.md#locating-a-session)
considers only main transcripts at `projects/<project>/*.jsonl`. A file
must contain a primary user or assistant envelope naming the session.
Sidechain records alone are insufficient. If a fork also names another ID,
use the manual workflow below. Set bounds independently to exclude inherited
requests even after a continuation has replaced their session IDs.

- **Input categories**: Claude Code reports input in three disjoint categories and never an input total. The adapter records only what upstream discloses: `uncached_input_tokens`, `cache_read_input_tokens` and `cache_write_input_tokens`, with `input_tokens` absent. The projection derives the input total under the partition semantics of the source (architecture sections 3.2 and 6.3), so a derived total is never attributed as if it had been disclosed.
- **Entity keys**: `request_id` and `tool_call_id` are `{run_id}:` plus the record's `ingest_event_id`, which carries the source and record kind.
- **Retired sources**: earlier versions also wrote records of the sources `claude_code_stream_json` and `claude_code_otel`; a transcript could be read as stream-json. ART no longer writes or reads them, and never converts them. A retired record is one whose `ingest_event_id` names a retired source, or anchor evidence for such a record. It stays in its Run file, is never read as usage and declares that its Run's usage is missing:
  - the writer refuses a new retired record (`retired_source`), while a Run file that holds some accepts appends as any other;
  - `art validate` applies to it only the rules every line obeys (event version, redaction, Run, unique identity), and lists it as a notice, not an error;
  - it claims only its own identity, joins no anchor and is no counter reading, so it never changes a report of its own or of another business repository;
  - its Run has the coverage gap `retired_source`: it is no complete Run, its tree's exact totals are unknown, and the report warns with the number of such records and their source.

  Nothing needs to be deleted. Importing the main transcript, each subagent file and any compaction log into the same Run restores the observed usage, and the retired records keep counting for nothing. A Run whose transcript is lost or written by an engine older than 2.1.335 stays as it is: its usage is reported as unknown, never as a complete zero.

Desktop and the interactive CLI both write it, with no setup.

Claude Code writes a main transcript, one file per subagent under
`<session>/subagents/` and, when available, a separate
[compaction log](#compaction-calls) at
`<session>/subagents/model-calls/calls.jsonl.record` (first observed in
2.1.340). Desktop and the CLI write the same format. `art ingest claude-code` recognizes it as the source
`claude_code_transcript`, judged record by record. A record belongs to the
transcript when it has a `type`, names no `session_id` and carries `sessionId`;
a `user` or `assistant` record also carries `uuid` and `parentUuid`. The file
history entries (`file-history-snapshot`, `file-history-delta`) are the only
transcript records without `sessionId`, and they carry no `uuid`. Every other
record is foreign (the start of this page). Supported engines write no other
record without `sessionId`; a record type that a later engine adds without it
fails with a diagnostic naming its type rather than being read silently. A file
that holds only file history entries so far is a transcript and publishes
nothing yet. Whether `api-request` records are present plays no part.

ART serves LaneFlow and supports the engines LaneFlow runs, not every
release: the supported range starts at Claude Code engine 2.1.335. A file
with any record that names an older engine in `version`, whatever its
type, fails before writes with `unsupported_engine_version`: an
`api-request` alone is enough to publish an attempt. A record that names no
engine is held to nothing. Older engines wrote
messages while they streamed and could leave usage short of the final
count, which this contract does not model.

The anchor is `sessionId` and only its digest is published. Subagent and
compaction files share the parent's session anchor. A file may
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
`entrypoint` names how the engine was started, not the harness: on engine
2.1.353 the interactive CLI writes `cli` whether an ordinary terminal or
the Desktop app's terminal panel starts it (two sessions from the panel,
every record), and no transcript field tells those two apart. It never
decides the harness; `harness_id` is the one `art run start` declares.

| Native evidence | Stored data |
| --- | --- |
| `assistant` records sharing one `message.id` | One request, keyed by `message.id`, which is also `native_message_id`. Each record holds one content block and is dated when that block finished streaming. Usage and `stop_reason` come from the records of the message; upstream `usage.input_tokens` is uncached input only and maps to `uncached_input_tokens`, `cache_creation_input_tokens` maps to `cache_write_input_tokens`, and `cache_read_input_tokens` and `output_tokens` keep their names (the start of this page, input categories). |
| `api-request` | Optional. When present, the start of the request whose messages name it in `requestRef`, and `requested_effort` from `params.output_config.effort`. |
| `assistant.effort` | `configured_effort`. `perTurnEffort` stays unmapped until its meaning is known, and `reported_effort` stays `null`. |
| `tool_use` blocks | One tool call per `tool_use` ID, with `request_id` set to the request of the message that holds the block. A tool may start, and its result may be written, before the later blocks of its message. It is published with that request once its result exists, never before it, so a written tool always has its request; with `--finalize`, a tool without a result is published with status `unknown`. |
| `api-request` that no message names | An attempt with unknown usage and status `incomplete`, published once the harness has moved on from it (**Unanswered attempts** below) or with `--finalize`. Moving on completes the attempt but proves no outcome. Only evidence that names the attempt makes it `failed` or `cancelled`; a `system` record with `subtype = api_error` holds no request ID, so it names no attempt and proves neither completion nor outcome. |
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
- **Unanswered attempts**: the harness sends the requests of a line one at
  a time, a line being the requests of one `sessionId` with the same
  `agentId` and `querySource`. An attempt that no message names is complete
  once a later `api-request` of the same session shows that the harness no
  longer waits for it: one whose `base` is the attempt's `id`, whether it
  sends the same request again or another one, or the next one of the
  attempt's line when that has no `base` and so starts a new chain. Any
  other later request proves nothing: one whose `base` the file does not
  hold, one of another line that has no `base`, and any request of another
  session. A fork copies an attempt that the parent session may still
  answer, and the answer is written only to the parent's file.
  This rests on every transcript of engines 2.1.335 to 2.1.345 on one
  machine, about 9,070 requests: each `base` was the request before it on
  the line, and no response was written after the next request in any of
  8,980 requests that name a `base` and 63 that start a new chain within
  their session. Nearly all of them are Desktop sessions; terminal runs
  account for 24. If a response did follow, the attempt would count as one
  extra request of unknown usage, and no usage would count twice.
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
- **Subagents**: ordinary records with `isSidechain = true` belong to a
  subagent without its own session. They are `run_tree` records of the Run
  they are imported into. [Compaction calls](#compaction-calls) have a
  dedicated scope rule. Import each file separately.
- **Claims**: the source claims its own messages, as every source does
  (architecture section 6.2). Records that an earlier version wrote from the
  same file as stream-json are retired (the start of this page), never merged.
- **Coverage**: the transcript does not record every API call of the
  process. What it leaves out are the harness's auxiliary calls, which are
  no part of a Run's usage (architecture section 3.6,
  [Measured coverage](#measured-coverage)). A Run with transcript requests
  has the coverage gap `transcript_unrecorded_calls` unless its
  [coverage proofs](#coverage-proof) pass every check
  ([Report rule](#report-rule)): each request keeps its exact usage and
  latency, while the Run's exact totals and its request count stay
  unknown.
- **Ranges**: see [Range import](#range-import) below.

## Compaction calls

The engine can write context compactions separately in
`<project>/<session>/subagents/model-calls/calls.jsonl.record`. Check for
that file alongside the main transcript and each subagent file. Preview and
import each file separately with `--file` and the same session's Run bounds.
The file name plays no part in parsing or identity. Session lookup only
finds the main transcript. Use the transcript files or the OTel log for a
session, never both.

Compactions carry `adapter_version = "claude-code-transcript-0.2"`.
Upgrade the data repository's readers and validator before sharing these
records. Older validators reject the new record kinds. The main and
subagent records keep `claude-code-transcript-0.1` and need no migration.

The [observations in #119](https://github.com/illusion-tech/agent-run-tracker/issues/119)
cover 62 calls in ten sessions on engines 2.1.340, 2.1.341, 2.1.345 and
2.1.347. The earliest observed version is 2.1.340. Sessions compacted only
on 2.1.337 or earlier had no such file. Availability on other versions is
unverified. The transcript reader still supports engines from 2.1.335.

- Each `attachment` with `attachment.type = model_call` and
  `attachment.source = compact` carries either `sent` or `came`. Follow
  `parentUuid` from `came` to an earlier `sent` in the same `sessionId`,
  directly or through one `user` record. Interleaved calls can finish in
  any order. The two timestamps give the start, end and elapsed time.
- The `sent` timestamp selects the whole call, including a later `came`
  beyond the upper bound. Until `came` arrives, a selected `sent` counts
  toward `pending_requests` even with `--finalize`. Reimport the same range
  after the write, using `--run` if the Run has ended. A paired call is
  published immediately, even at the end of the file.
- `sent.model` and `sent.output_config.effort` supply the raw model and
  requested effort. An answered `came` requires a request ID, a stop reason
  and all four usage counts. They map to the same fields as message usage.
  ART stores only the selected facts, excluding message content, request
  parameters and arbitrary keys in the usage object.
- With `isAnswered = false`, publish an incomplete request, or an aborted
  request when `isAborted = true`. Keep disclosed counts. A missing response
  adds `missing_response` and absent usage adds `missing_usage`. Undisclosed
  counts stay unknown.
- `came.requestId` identifies the request (`compact_req`). An unanswered
  call without it uses the `sent` record's `uuid` (`compact_attempt`).
  Both bind `native_event_id` and leave `native_message_id` empty. Replaying
  the same records from another path adds no usage.
- These are `run_self` deltas. The pair `agentId = model-calls` and
  `isSidechain = true` identifies the session's compaction log. It gives no
  independent child agent identity. This agrees with the scope of an OTel
  request without `agent_id`. Ordinary subagent records remain `run_tree`.
  The coverage gap `transcript_unrecorded_calls` still applies.
- Unsupported sources (`unsupported_model_call_source`), malformed records
  (`invalid_model_call`) and missing or ambiguous parent links
  (`unpaired_model_call`) fail before any write. The diagnostic gives a
  byte offset without echoing the payload.

## Coverage proof

Each import of a transcript file writes, beside the records it publishes,
one `transcript_coverage` record for each session the file names: what
the import proved about its selection, in counts and digests only. A
proof states no usage. It carries `adapter_version =
"claude-code-transcript-0.3"`, the session's anchor, `scope = run_self`
and no gap. A preview writes none. `art run finalize` writes the proofs of
each range it imports again, closed at the cutoff, with its records.

Every proof states its selection and what the import did with it:

- `since_ms`, `until_ms` and `finalize`: the bounds and option of the
  import, `null` for a bound it did not set;
- `cutoff`: whether `art run finalize` made the import, closing a range
  of a deferred Run at the Run's cutoff, which is then `until_ms`; such a
  proof has `finalize` too;
- `replaces_until_ms`: for such an import, the upper bound of the range
  it closes as the import before the deferral selected it, no earlier
  than `until_ms`, and `null` when that range had none; `null` for any
  other import. With the file, session and `since_ms`, it names the range
  that the proof at the cutoff replaces;
- `after_cutoff`: `true` when another import read a range that the Run
  already held closed at its cutoff: before it read the file, the Run had
  a proof with `cutoff` of the same file, session and bounds. Absent
  otherwise. Proofs carry no time, so this tells such an import from one
  before the deferral with the same bounds;
- `requests`: the request records it published for the session,
  unanswered attempts and compaction calls included, whether or not the
  Run already held them, each as the `req_` digest of its identity, so a
  report can check every request of the Run against them;
- `pending_requests`: the requests of the session in the selection that it
  left pending ([Range import](#range-import)), such as a reply that has
  its terminal record but nothing after it yet. A pending request that
  names no session counts for every session of the file.

The import judges from the records which file it read, and adds:

- **Compaction log**: a file with [compaction calls](#compaction-calls),
  `file = compaction`. `compaction_segments` holds, for each answered call
  that it published, the root of the segment the call summarized: the
  `first` of the first entry of `sent.from.runs` whose `agentId` is absent
  or `null`. A segment summarized twice appears twice; a call without a
  root adds nothing, and an unanswered call adds nothing but its request.
  `calls` holds each call that it published, answered or not, as the
  `cal_` digest of the `uuid` of its `sent` record, so a report can check
  every call that the main transcript's proof saw against them.
- **Subagent file**: every `user` and `assistant` record is a sidechain
  record that names one `agentId`, `file = subagent`. `agent` is that ID,
  and `final_replies` holds the end of each launch that the import
  published: for each reply that calls the harness's `SubagentHandback`,
  the ID, the reply's place among the file's handbacks (from 1), its four
  usage counts and the number of tool calls up to and including it other
  than handbacks. A reply without a handback is no end, whatever usage it
  states; a file still growing, a selection that ends before a handback
  and a file without one all leave it empty. On engines 2.1.340 to 2.1.353,
  in all 15 finished launches observed, the final reply was the one that
  called `SubagentHandback`, its last reply, and only that tool's result
  followed. `broken_links` counts the records whose `parentUuid` names no
  record of the file: the harness writes a subagent's file as one chain
  from one root (23 files, 1075 records, none broken), so a copy that
  lacks its start or middle shows here, while a selection that is empty
  shows none.
  `continues_after_selection` is true when the selection has an upper
  bound and a request of the file starts after it: the subagent went on
  working past the selection, and those later requests belong to the
  range that holds their start. A prompt or other record after the bound
  is not enough.
- **Main transcript**: any other file, `file = main`, with:
  - `unanswered_attempts`, the unanswered attempts among the published
    requests (Unanswered attempts above);
  - `launched_agents`, the subagents that selected requests launched: the
    `agentId` that `toolUseResult` names on a tool result of a tool whose
    message the range selects;
  - `launches`, each launch that a selected request made, as the ID and
    the launch's place among that subagent's launch results in the file
    (from 1; the same result carried over twice counts once). A resumed
    subagent has one launch for each result, and a later launch never
    replaces an earlier one, so every proof of the selection agrees on what
    each launch showed;
  - `finished_launches`, for each of those launches that reports `status =
    completed`, the ID, the launch's place, the four counts of its `usage`
    and its `totalToolUseCount`. On engines 2.1.340 to 2.1.353, in all 15
    finished launches observed, that usage was the subagent's handback
    reply and `totalToolUseCount` the number of tool calls in its file
    other than the one `SubagentHandback`, so it matches the subagent
    file's `final_replies` when the import reached that reply. No subagent
    file of 23 (255 replies) held two replies with the same four counts. No
    resumed subagent was observed, so whether a later launch counts its
    tool calls from the start of the file is not measured: if it does not,
    its end matches nothing. A launch in the background (`async_launched`),
    or one that does not report `totalToolUseCount`, names none;
  - `open_launches`, the calls of `Agent` or `Task` in selected main-chain
    messages that have no tool result in the file: a subagent still
    running, which the file cannot name yet. The harness writes other
    records between the call and its result (all 15 synchronous launches
    observed), so the message itself is complete and published;
  - `boundary_segments`, for each `system` record with `subtype =
    compact_boundary` that the range selects by its `timestamp` (one
    without a time counts in every range), the root of the segment it
    closes: the latest earlier record of its session that starts a
    segment, a `user` record or a boundary with a null `parentUuid`. A
    root without a `uuid` ends the segment before it but names none;
    `unrooted_boundaries` counts the boundaries whose root is not named in
    the file, such as one that a continued session carries at its start;
  - `session_compacted`: whether the file holds a boundary of the session
    at all, in the selection or not, so its compaction log exists;
  - `compaction_calls`: the calls of the session's compaction log,
    `<session>/subagents/model-calls/calls.jsonl.record`, that start in
    the selection, as `cal_` digests of their `sent` records, answered or
    not, as the import read that file next to the transcript. The harness
    writes the file with the first compaction call, before any boundary,
    so a precomputed call sent before the first boundary still shows here.
    It is empty when the file is missing, the transcript sits where the
    harness writes the session, and every record of the session that names
    an engine names 2.1.340 or later. The harness writes the session in a
    directory of its `projects` directory, which is in `CLAUDE_CONFIG_DIR`
    when that is set for `art` and otherwise in `.claude` in the user's
    home, named after a working directory that the session's records name,
    `cwd`, each character other than an ASCII letter or digit replaced by
    `-` (82 of 83 transcripts observed; the other states `null`), as the
    file `<session>.jsonl`. A copy elsewhere, even in a directory of the
    same name, or another file of that directory, such as a backup, is
    not where the harness writes the session. The earliest `sent` in any
    compaction log of 83 local sessions is from 2.1.340: earlier engines
    wrote boundaries without the file. From 2.1.340 on, no session wrote a
    boundary of its own without the file, while one wrote the file for a
    precomputed call that never became a boundary. A derived session's
    boundary carried over from its parent has its call in the parent's
    log, so it pairs with nothing in its own. It is `null` when the import
    cannot tell: a transcript read from elsewhere, such as a copy, a
    session ID other than hex digits and dashes, an earlier engine or none,
    or a log it cannot read or that `art ingest claude-code` would refuse,
    such as one with a record of another format, even valid JSON, a record
    that is no valid call, or a `came` whose `sent` is missing. Nor does a
    log that the import would read but that is not the session's
    compaction log: one with a record other than a call (`model_call`
    attachment) or a `user` record of the log, a record without
    `agentId = model-calls` and `isSidechain = true`, a record of another
    session, or no call at all, such as a transcript or another session's
    log in its place. Only the session's own log states calls, or none in
    the selection. The log only grows: when an import or `art run
    finalize` reads the transcript into a Run, a log that no longer holds
    each call that the Run's main proofs of the session saw, whatever
    their bounds, or that has gone, has been moved or replaced, and the
    proof states `null`. So does one of a range whose proof at the cutoff
    states `null` when there is no log: that nothing is there now does
    not show what could not be read then;
  - `engines`: each entry point and engine version that the selected
    messages and boundaries name, as `<entrypoint>@<x.y.z>`, such as
    `claude-desktop@2.1.353`; a record without a valid entry point names
    `unknown@…`, and a message none of whose records names a version, or
    a boundary without one, names `…@unknown`. `api-request` records name
    no entry point and add nothing.

A digest is `req_` (a request record's identity), `agt_` (a subagent ID),
`gen_` (a launch), `fin_` (the end of a launch), `seg_` (a segment root)
or `cal_` (a compaction call) followed by 32 hex digits, so native IDs stay
private. Lists are sorted and hold each item once, except
`compaction_segments`, which holds one item per call. `art validate` checks each kind for its own
fields before it reads the record, and its counts against each other. The
identity is `claude_code_transcript:coverage:<run_id>:cov_<digest>`, the
digest of the Run, the anchor and the proof as published, which `art
validate` recomputes (`transcript_coverage_shape`). The same import of the
same content therefore writes nothing, even from a copy of the file under
another name; an import whose selection or result differs writes a new
proof beside the earlier ones, and a proof of another Run is a record of
its own. `art ingest claude-code` counts proofs in `events_written` with
the records they accompany.

The compaction log names no boundary, and a boundary names no call. A call
summarizes the segment that starts at its `first`, and the harness closes
that segment with the next boundary of the chain, so a boundary pairs with
an answered call whose `first` is the root before the boundary. On engines
2.1.340 to 2.1.353 every boundary that a session wrote after its first
compaction call paired this way: 61 boundaries in 10 sessions. Desktop's
automatic compaction is precomputed (`compactMetadata.precomputed =
true`): the call is sent seconds to hours before its boundary, so it can
fall in an earlier range than its boundary, and one segment can be
summarized more than once. Nothing in the main transcript marks a
precomputed call in flight: until its boundary is written, only the
compaction log shows it.

### Report rule

A report derives `transcript_unrecorded_calls` for a Run with transcript
requests unless its proofs pass every check below; `art report doctor`
lists the checks a Run misses in `coverage_checks`, in order. The proofs
of one file and selection in a Run are read together: a file only grows,
so what any import of it showed holds, and every digest any of them lists
counts. A launch keeps its number and its end, so a later launch adds to
what an earlier one showed and never withdraws it. What can still change,
the pending requests, the launches still running and whether the
compaction log could be read, comes from the latest import: the one that
saw the most units and published the most of them; of two such, one that
could read the log, then one that saw a launch running. A proof that
`art run finalize` wrote at the cutoff of a deferred Run (`cutoff`)
replaces the proofs of the range it closes: the same file, session and
`since_ms` in that Run, with the upper bound it names
(`replaces_until_ms`, `null` for none), read before the deferral; a
range imported with several upper bounds that close to the same range
has a proof at the cutoff for each. A replaced proof still lists the
requests it published, which the Run holds; everything else it states of
its range, what was pending or running and the launches, ends,
boundaries and compaction calls it saw, gives way to the proof at the
cutoff, read once the session had stopped and up to where the Run ends,
since what starts after the cutoff is no work of the Run. A proof at the
cutoff whose compaction log moved or lost a call the Run saw states
`null`, so the Run keeps its lower bound (`compaction_unproven`). A later
import of the closed range (`after_cutoff`), even with the bound that
range had before, is not replaced: it counts beside the proof at the
cutoff, by the same order. Whichever of them could tell the compaction
calls settles them, since the range was over by then, and each call it
saw still has to be in the Run. Any other range of the session stays as it is, such as one with another
lower bound, or one imported with `--finalize` and an upper bound beside
an open range. A subagent proof whose file misses part of its chain
(`broken_links`) proves its requests and nothing more: no end, no
continuation, no selection. The checks read
only the proofs of a session whose requests the Run holds, apart from
`selection_pending`: a fork's file names its parent session too, whose
proof adds nothing to the Run.

- `coverage_proof_missing`: a session of the Run's requests has no proof
  of its main transcript in the Run. Runs imported before proofs existed
  stay lower bounds, as before.
- `selection_pending`: a proof of any session left requests of that
  session pending, such as a reply that had nothing after it yet or a
  compaction call without its `came`; a session whose selected requests
  are all pending has no request in the Run yet. Import the same file
  with the same selection once it is written.
- `requests_unproven`: a transcript request of the Run is in no proof of
  the Run for its session, such as one an import without a proof wrote.
  Each request is checked by its digest, so selections that overlap
  prove nothing twice and cover nothing they do not list.
- `unanswered_attempt`: a main proof counts an unanswered attempt. No
  measurement has shown whether an unanswered attempt is billed.
- `subagent_unproven`: a main proof counts a launch still running
  (`open_launches`); a subagent that a main proof names as launched has no
  proof of its whole file, without a broken link, in the Run with the same
  selection; a launch of the selection has no end, such as one in the
  background or one relaunched since; or the end of a launch is in no
  `final_replies` of a whole-file proof of that subagent in the Run with
  the same selection. A subagent still working past the Run's upper bound
  passes instead when its whole-file proof in the Run continues after the
  selection and an import of its file, in any Run, reached that end: its
  later requests belong to the range that holds their start. Each launch
  is matched by its own end, so a resumed subagent whose launches fall
  into two Runs is proven in each. A file imported before the subagent
  handed back, with other bounds or into another Run, a copy that lacks
  the start or middle of its chain, and one that only has a prompt or
  other record after the bound all fail it.
- `compaction_unproven`: a main proof could not tell the calls of its
  session's compaction log (`compaction_calls` is `null`), as for a
  transcript read from a copy; or a call that a main proof saw in the log
  is in no compaction proof of the same session in the Run, such as one
  the log held only after an earlier import of it. For a deferred Run
  whose log was gone at `art run finalize`, put the log back and import
  the main transcript and the log into the Run with its `since_ms` and
  the cutoff as `--until-ms`.
- `compaction_unmatched`: a boundary segment of a main proof is in no
  compaction proof of the same session, imported into any Run, since a
  precomputed call can fall in an earlier range than its boundary; or a
  main proof counts a boundary without a named root.
- `engine_unverified`: a main proof with requests names an entry point
  and engine that no measurement verified (`sdk-cli` from 2.1.352,
  `claude-desktop` and `cli` from 2.1.353; Measured coverage below), names
  an unknown one or none, or no main proof of the Run names a verified
  one. A CLI that the Desktop app's terminal panel starts writes `cli`, so
  `claude-desktop` stands for the Desktop app's own sessions only.

Importing a missing file, or the same file again once it is complete,
passes the check it fails; nothing published is ever undone. Every other
source keeps its gaps.

What the checks rest on: a precomputed compaction call that a session
sends before it writes its first boundary leaves no trace in the main
transcript, so the main proof lists the calls that the log held in its
selection, and the Run needs each of them. A main transcript read from
elsewhere cannot tell, and fails. The pairing of boundaries and calls, the
end of a launch at the reply that hands its result back with the usage
and tool count that the launch reports, the single chain of a subagent's
file, the records written between a launch and its result, the directory
the harness names after a session's working directory, and the
compaction log written with the first call rest on the observations
above, not on identifiers that the engine writes. How a resumed launch
counts its tool calls is not measured; if it differs, the launch stays a
lower bound.

Releases before the one that writes proofs reject `transcript_coverage`
records. Release ART and move the data repository's
[pinned release](../cli-design.md#pinned-release) before publishing a Run
that holds one.

## Measured coverage

Three measurements for
[#145](https://github.com/illusion-tech/agent-run-tracker/issues/145)
captured OTel log events through a local receiver, with every content
gate off, beside the transcript files, and matched each OTel
`api_request` with the transcript by `request_id`. Every session ran Haiku
as its main model. The per-request data stays outside the repository.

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

- Every matched request carries the same `request_id` and the same four
  usage counts in both, except the two precomputed compactions: two OTel
  `compact` requests and two answered calls with request IDs in the
  compaction log, whose usage was not compared. No transcript request is
  missing from OTel.
- The transcript files hold the Agent work calls (architecture
  section 3.6); what they leave out are auxiliary calls, about 2 to 4% of
  the cost of a Desktop session and about 1% of the CLI session. `-p` sent
  none.
- Every compaction boundary of the automatic sessions paired with its
  call by segment root (Coverage proof above). The CLI compacts while it
  waits: its boundaries state no `precomputed` and follow their calls by 9
  and 13 seconds, and both calls' usage matched OTel.
- A CLI started from the Desktop app's terminal panel writes `cli` in
  every record, like one in any other terminal, and no transcript field
  tells the two apart; only OTel's `terminal.type` differs. Against the
  Desktop app's own session it differs in `entrypoint` and in some record
  types and keys, each seen in one or two sessions. `claude-desktop`
  therefore names the Desktop app's own sessions, and `cli` covers the
  interactive CLI wherever it runs.
- No `api_error` and no unanswered attempt occurred, so whether an
  unanswered attempt is billed is unknown. No precomputed compaction was
  computed again during the measurement; recomputed calls of earlier
  sessions are in their compaction logs.
- Not measured: sessions whose main model is larger, where the auxiliary
  share may differ, and a precomputed compaction sent long before its
  boundary or computed again. A measurement covers its entry point from
  the engine it ran on; that a later engine of the same entry point writes
  the same records is an extrapolation that ART accepts
  (`VERIFIED_ENTRIES` in the adapter: `sdk-cli` from 2.1.352,
  `claude-desktop` and `cli` from 2.1.353) until a measurement shows
  otherwise.

## Range import

[Preview](../cli-design.md#preview-identity-and-selection) uses the same
start point for its request bounds. It checks `version` across the attempt
and message records of each published request, or both endpoints of a
compaction. Conflicting versions give a null engine version. Out-of-range
and pending requests add no evidence.

`art ingest claude-code` and `art ingest inspect claude-code` take the
bounds of [Range import](ranges.md). Preview and import apply them alike.

- **Unit**: a range selects whole requests. A request takes with it its
  `api-request`, every record of its message and every tool whose
  `tool_use` block that message holds, with its result. An unanswered
  attempt (`api-request` that no message names) is a unit of its own.
- **Start point**: use the `sent` timestamp for a compaction. For other
  requests use the `timestamp` of the `api-request` when present, else the
  earliest `timestamp` among the records of the message. A missing start
  fails ranged import with `missing_range_timestamp`. Compaction records
  require valid timestamps even without bounds (`invalid_model_call`).
- **A fault of a unit**: a usage that contradicts itself, such as reasoning
  above the output it belongs to, is a fault of its unit and fails the
  import, before writes, with `contradicted_usage` when that unit is
  selected, so a range that leaves a continued session's carried records
  out imports the session's own requests.
- **Pending units**: a selected unit is pending while its request, or any of
  its tools, is not yet published. A request is published once it is complete,
  as stated above; each tool is published once its result exists and its
  request is published, never before the request. A tool may therefore follow
  its request, so one unit can be published in parts by successive imports of
  its range, but a result written before the message is complete waits with it:
  until then the unit counts one pending request and one pending tool. An
  unanswered attempt is complete once the next request of its line is
  written, so only the last attempt of a line stays pending while the session
  grows; the attempt keeps its own start point, whichever range holds the
  next request. Preview
  and import report the selected units still pending as `pending_requests` and
  `pending_tools`.
- **A Run that ends with pending units**: a caller that ends a Run while
  any unit that an earlier import into the Run reported pending, in any
  file and any range, has not been reported published since declares the
  gap with
  `art run end --status <STATUS> --completeness partial --gap-reason missing_response_records`,
  which leaves the exact totals of the Run and its tree unknown in every
  report and in a rebuild from the JSONL, whatever other Runs of the Task
  state. The declaration stays after the units are published: a transcript
  Run's totals are lower bounds in any case (`transcript_unrecorded_calls`).
  A Run that ends with no pending unit needs no declaration, even when its
  range selected nothing. `art run end` refuses any other end while the
  records of the worktree hold pending units
  ([`art run end`](../cli-design.md)).
- **The tail of the session**: a Run that imports its own session ends
  while the request that runs the import is still in flight. Preview and
  import report `pending_tail_only: true` when everything pending in the
  selection belongs to the last unit of the file, the one whose start no
  other unit of the file follows; a compaction call's unit starts at its
  `sent` record. The import records its counts and this flag for the file
  and range in the worktree that ran it, with the digest of the content it
  read. When the last import of every file and range of the Run, each at
  the file's current content, reports either nothing pending or only the
  tail, and at least one reports the tail, the Run ends with
  `--completeness partial --gap-reason uncollected_tail` instead of
  `missing_response_records`, and `art run end` refuses the reason
  otherwise ([`art run end`](../cli-design.md)). What was the tail of an
  earlier content may sit in the middle of a later one, so a range read at
  an earlier content counts only once it is imported again. `run_ended`
  records the reason beside `missing_response_records`. The requests the Run
  makes after the import, up to its end, are not collected either; the
  reason covers them, which is why it names the tail and not one request.
  Like `missing_response_records` it leaves the exact totals unknown, but
  `art report doctor` and the summary count the Run apart from the gaps,
  as one that misses nothing but lower bounds. A pending unit in the
  middle of a file, or a range that stops before a later unit, is no tail.
- **Ending after the session stops**: instead of ending in the session, a
  Run can defer its end with `art run defer`, which closes each recorded
  range at that moment. Once the session has stopped writing, `art run
  finalize` imports each range again with `--finalize`: the request that
  ran the deferral has its response by then, so the range leaves nothing
  pending and nothing that only `--finalize` publishes without a terminal
  record, and the Run ends as `complete` ([`art run
  defer`](../cli-design.md)). The range is selected by where each unit
  starts, so a request started before the deferral stays in it when its
  result comes later. Its totals remain lower bounds
  (`transcript_unrecorded_calls`). Defer when something will run
  `finalize` after the session, such as a hook at the end of the session
  or the next session in the repository; end in the session, with
  `uncollected_tail`, when nothing will, when the transcript will not be
  readable on this machine later, or when the records must be published
  at once.
- **Subagent, compaction and derived files**: apply the bounds separately to
  each file. A session derived from another copies its parent's records, and a
  continued session carries the previous session's tail, with their native
  IDs and times, so a range that starts after the copied or carried
  records leaves them out. A derived session's file that copies its
  parent's request A and appends B therefore fails as a whole import into
  the child's Run when the parent's Run holds A, and succeeds with a range
  that selects only B.

To collect the range of a Run that has ended, name the Run:

```text
art --data-repo <DATA_REPO> --repo <REPO> ingest claude-code \
  --file <TRANSCRIPT> --run <RUN_ID> --year-month <YYYY-MM> \
  --since-ms <START> --until-ms <END>
```

Acceptance for range import:

- One log imported whole, imported in adjacent ranges into one Run, and
  imported range by range after each append gives the same request and
  tool records, the same request and tool counts in SQLite and the same
  reports; each import adds its own [coverage proof](#coverage-proof). Adjacent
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
- A is complete and B, the last unit of the file, is in flight: preview
  and import report one pending request with `pending_tail_only: true`, and
  the Run ends as `uncollected_tail`; `art report doctor` lists it in
  `lower_bound_runs`. After the file grows with C, a range that stops
  before C leaves B's tool pending with `pending_tail_only: false`; the
  reason is refused while the whole-file record holds the earlier content,
  and again once the whole file, imported again, shows B's tool in the
  middle, until both ranges are imported again with only the tail pending.
  Pending units in two requests are no tail, and pending units in the
  middle refuse `complete`.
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
- An attempt that a later `api-request` of its session names as `base`,
  with the same `requestDigest`, another one or none, is published as an
  `incomplete` attempt without `--finalize`, the same record that
  `--finalize` gives, and its range holds it even when the later request
  falls in the next range. So is an attempt whose line goes on with a
  request without `base`. In a chain of unanswered attempts, only the last
  stays pending. A later request whose `base` names another attempt, one of
  another agent or query source without `base`, and any of another session
  leave the attempt pending.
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
