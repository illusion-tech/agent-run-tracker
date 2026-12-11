# Claude Code session transcript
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

- **Input categories**: Claude Code reports input in three disjoint categories and never an input total. The adapter records only what upstream discloses: `uncached_input_tokens`, `cache_read_input_tokens` and `cache_write_input_tokens`, with `input_tokens` absent. The projection derives the input total under the partition semantics of the source (architecture sections 3.2 and 6.3), so a derived total is never attributed as if it had been disclosed.
- **Entity keys**: `request_id` and `tool_call_id` are `{run_id}:` plus the record's `ingest_event_id`, which carries the source and record kind.
- **Retired sources**: earlier versions also wrote records of the sources `claude_code_stream_json` and `claude_code_otel`; a transcript could be read as stream-json. ART no longer writes or reads them, and never converts them. A retired record is one whose `ingest_event_id` names a retired source, or anchor evidence for such a record. It stays in its Run file, is never read as usage and declares that its Run's usage is missing:
  - the writer refuses a new retired record (`retired_source`), while a Run file that holds some accepts appends as any other;
  - `art validate` applies to it only the rules every line obeys (event version, redaction, Run, unique identity), and lists it as a notice, not an error;
  - it claims only its own identity, joins no anchor and is no counter reading, so it never changes a report of its own or of another business repository;
  - its Run has the coverage gap `retired_source`: it is no complete Run, its tree's exact totals are unknown, and the report warns with the number of such records and their source.

  Nothing needs to be deleted. Importing the original session transcript and its subagent files into the same Run restores the observed usage, and the retired records keep counting for nothing. A Run whose transcript is lost or written by an engine older than 2.1.335 stays as it is: its usage is reported as unknown, never as a complete zero.

`src/adapters/claude_transcript.rs`, `adapter_version =
"claude-code-transcript-0.1"`. Desktop and the interactive CLI both write
it, with no setup.

Claude Code writes one session transcript per session, plus one file per
subagent under the session's `subagents/` directory. Desktop and the CLI write
the same format. `art ingest claude-code` recognizes it as the source
`claude_code_transcript`, version `claude-code-transcript-0.1`, judged record
by record. A record belongs to the transcript when it has a `type`, names no
`session_id` and carries `sessionId`; a `user` or `assistant` record also
carries `uuid` and `parentUuid`. The file history entries
(`file-history-snapshot`, `file-history-delta`) are the only transcript records
without `sessionId`, and they carry no `uuid`. Every other record is foreign
(the start of this page). Supported engines write no other record without
`sessionId`; a record type that a later engine adds without it fails with a
diagnostic naming its type rather than being read silently. A file that holds
only file history entries so far is a transcript and publishes nothing yet.
Whether `api-request` records are present plays no part.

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
| `assistant` records sharing one `message.id` | One request, keyed by `message.id`, which is also `native_message_id`. Each record holds one content block and is dated when that block finished streaming. Usage and `stop_reason` come from the records of the message; upstream `usage.input_tokens` is uncached input only and maps to `uncached_input_tokens`, `cache_creation_input_tokens` maps to `cache_write_input_tokens`, and `cache_read_input_tokens` and `output_tokens` keep their names (the start of this page, input categories). |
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
  (architecture section 6.2). Records that an earlier version wrote from the
  same file as stream-json are retired (the start of this page), never merged.
- **Coverage**: the transcript does not record every API call of the
  process, so the usage it yields for a Run is a lower bound. A Run with
  transcript requests has the coverage gap `transcript_unrecorded_calls`:
  each request keeps its exact usage and latency, while the Run's exact
  totals and its request count stay unknown.
- **Ranges**: see [Range import](#range-import) below.

## Range import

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
