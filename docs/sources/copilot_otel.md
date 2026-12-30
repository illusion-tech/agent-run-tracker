# `copilot_otel` (`src/adapters/copilot_otel.rs`, `adapter_version = "copilot-otel-0.1"`)

[Source index](../adapters.md#sources) · [Collection steps](../../skills/agent-run-tracker/references/sources/copilot_otel.md) · [Identity](identity.md) · [Range rules](ranges.md)

**Copilot OpenTelemetry** · Local JSON lines and a selected session. A growing export can contain overlapping sessions. An OTel file alone cannot prove delivery.

[Capture](#capture) ·
[Recognition](#recognition) ·
[Session and ownership](#session-and-ownership) ·
[Pending units](#pending-units) ·
[Request mapping](#request-mapping) ·
[Tool mapping](#tool-mapping) ·
[Records and identity](#records-and-identity) ·
[Refusals](#refusals) ·
[Inspect](#inspect) ·
[Following a growing file](#following-a-growing-file) ·
[Privacy](#privacy)

Reads the JSON-lines file that the local OpenTelemetry file exporter of GitHub
Copilot writes, one flattened `span` or `metric` object per line. It is the only
Copilot source that writes requests and tool calls. The
[session journal](copilot_session_journal.md) only checks what this source
wrote.

## Capture

Set these variables before the session starts, both for `copilot -p` and for an
interactive CLI session:

```text
COPILOT_OTEL_ENABLED=true
COPILOT_OTEL_EXPORTER_TYPE=file
COPILOT_OTEL_FILE_EXPORTER_PATH=<private-path>/copilot-otel.jsonl
OTEL_INSTRUMENTATION_GENAI_CAPTURE_CONTENT=NO_CONTENT
```

The exporter path enables OTel, and `COPILOT_OTEL_ENABLED` is the explicit
switch. Content capture must stay off: an import refuses a file that carries
[content attributes](#privacy).

The reader accepts the file exporter's flattened lines, not OTLP. The terminal
`result.usage` of `--output-format json` is no substitute, because it holds
fewer token fields than the OTel file.

The Copilot App writes one append-only file over its lifetime, so the file
collects several sessions and several `service.instance.id` values.

## Recognition

A record belongs to Copilot when both names match: the resource attribute
`service.name` is `github-copilot`, and `instrumentationScope.name` is
`github.copilot`. Any other record is counted in `foreign_records` and ignored,
so an export under a custom service or scope name is not read.

| `type` of a Copilot record | Handling |
| --- | --- |
| `span` | Read by its `gen_ai.operation.name` |
| `metric` | Counted in `metrics`, not read |
| Any other value | Counted in `unsupported_records`, not read |

| `gen_ai.operation.name` | Use |
| --- | --- |
| `invoke_agent` | The boundary of an invocation, and the link from a subagent to its parent |
| `chat` | One model API call: one request |
| `execute_tool` | One tool execution: one tool call |
| Any other value, such as `plan` | Counted in `spans`, otherwise ignored |

The reader checks no version. It is verified with Copilot CLI 1.0.125 and
1.0.129 and with Copilot App 2.103.3 (runtime 1.0.126-4), which write the same
line format.
Sanitized samples are in `tests/fixtures/copilot-cli-1.0.125/` and
`tests/fixtures/copilot-app-1.0.126/`.

## Session and ownership

An import takes one whole source session into the Run that `--run` names. There
are no bounds and no `--finalize`.

- `--session` selects one `gen_ai.conversation.id` and drops the spans of every
  other session. Without it, a file with finished `chat` spans of several
  sessions is refused.
- For a [retrospective Run](../cli/runs.md#register-missed-work), the
  retained spans must identify exactly the registered conversation. A
  shared export may contain other sessions within the verified lines.
  Select the registered one with `--session`, including when another
  session has started but has no finished chat yet. A matching line digest
  alone cannot authorize another conversation.
- The source anchor is the digest of `gen_ai.conversation.id`. The ID itself is
  not published.
- The Run is always explicit. The active Run is never used, and `--run` is
  required.
- One session belongs to one Run. An import of the same session into a second
  Run fails with `record_owned_by_other_run`.
- A session that grows can be imported again into the same Run. Records that the
  Run already holds are skipped, and new finished invocations are added.

The unit that a Run claims is the root invocation: an `invoke_agent` span whose
`gen_ai.agent.invocation.root` is `true`. Each `chat` and `execute_tool` span
must lead to exactly one root of the same session:

1. the root in its own trace, or
2. for a subagent trace, the root of the parent trace. The subagent's
   `invoke_agent` span is not a root, and its `parentSpanId` names a span of the
   parent trace, such as the `execute_tool task` span that started it. The
   reader follows one such step, not a chain.

A subagent never makes a Run of its own. The App identifies a subagent only by
`gen_ai.agent.name`, such as `explore`. It writes no `gen_ai.agent.id` and no
agent instance ID, so `agent_definitions` counts the name and `agent_instances`
does not count the subagent.

## Pending units

A span is pending when it has no `endTime`, or when its trace leads to no
verified root. Copilot exports a root span only when its invocation ends, so all
calls of a running invocation are pending. A tool can also be pending
[for the request it names](#request-of-a-tool). An import skips pending spans
and writes the finished invocations of the same file.

A session that the Run does not hold yet needs a finished `chat` span. Without
one the import fails with `copilot_no_final_chat`, also when some of its tools
have finished. [The watcher](#following-a-growing-file) waits instead. A session
that the Run already holds takes finished tools on their own.

Inspect reports `pending_calls`, `pending_tools` and `first_pending_offset`, the
byte offset of the first line that is still needed. The import result does not
list them.

## Request mapping

Each finished `chat` span becomes one `request_completed` record with
`metric_mode = delta`.

| Evidence | Field |
| --- | --- |
| `gen_ai.response.model`, else `gen_ai.request.model`, else `unknown` | `raw_model_id` |
| `gen_ai.usage.input_tokens` | `input_tokens`, which includes cache reads and writes |
| `gen_ai.usage.cache_read.input_tokens` | `cache_read_input_tokens` |
| `gen_ai.usage.cache_write.input_tokens` | `cache_write_input_tokens` |
| `gen_ai.usage.output_tokens` | `output_tokens`, which includes reasoning |
| `gen_ai.usage.reasoning.output_tokens` | `reasoning_output_tokens` |
| `startTime`, `endTime` | Start, end and `request_latency_ms` |
| `parentSpanId` | `scope`: `run_self` when it is the root invocation, else `run_tree` |

Cache and reasoning tokens are subsets and are never added to a total. Uncached
input is not derived. Effort stays null, because no attribute of it is read.

A failed call that was sent still counts as one request, with unknown usage when
the span states none. A compaction call is a `chat` span like any other and
counts as a request. `github.copilot.interaction_id` can repeat over several
calls and never identifies one.

Every request is `partial` with the gap `otel_delivery_unconfirmed`: the file
does not prove that it received every call. With this gap the totals of the Run
are lower bounds
([what a Run's usage counts](../architecture/requests.md#36-what-a-runs-usage-counts)).

### Status of a chat

The first matching row decides.

| Evidence | Status |
| --- | --- |
| No `endTime` | Pending |
| `error.type`, or `status.code = 2` | `failed` |
| `github.copilot.cancelled`, or without it `gen_ai.cancelled`, is `true` | `cancelled` |
| `status.code = 1`, or a non-empty `gen_ai.response.finish_reasons` | `succeeded` |
| None of these | `incomplete` |

## Tool mapping

Each finished `execute_tool` span becomes one `tool_call_completed` record. It
must state `gen_ai.tool.call.id` and `gen_ai.tool.name`.

| Evidence | Field |
| --- | --- |
| `gen_ai.tool.call.id` | The identity of the record, as a digest |
| `gen_ai.tool.name` | `tool_name` |
| `gen_ai.tool.type`, else `unknown` | `tool_category` |
| `github.copilot.model_call.response_id`, `github.copilot.model_call.span_id` | `request_id` |
| `startTime`, `endTime` | Start and end |

A linked tool takes the scope of its request. Any other tool is `run_self` when
its parent is the root invocation, else `run_tree`. A parent span shows the
hierarchy only and never links a tool to a request.

### Request of a tool

A published tool call never changes, so a tool is written only when the request
it names cannot be found any better later. The first matching row decides for
each `model_call` attribute. If one of the two keeps the tool pending, it is
pending.

| The named request | The tool |
| --- | --- |
| A finished `chat` span of the file | Is linked to it |
| A request of this session in the same Run | Is linked to it. Neither the file of that request nor the root of the tool has to be here |
| A pending `chat` span of the file | Is pending until that span has ended |
| Not found, and [an archive cannot be read now](#following-a-growing-file) | Is pending until the archive has been read |
| Not found otherwise | Is written without `request_id`, unless the other attribute leads to a request |

A span ID is unique only within its trace, so a `span_id` names a span of the
tool's own trace. When the two attributes lead to different requests, the import
fails with `copilot_tool_request_conflict`, whether the file or the Run shows
it. A tool call that was published without a request stays without one, also
when its request turns up later in a file or in the Run. Every other change of a
published tool call fails with `conflicting_record`.

### Status of a tool

The first matching row decides. The order differs from that of a chat, and a
finish reason has no meaning for a tool.

| Evidence | Status |
| --- | --- |
| No `endTime` | Pending |
| `github.copilot.cancelled`, or without it `gen_ai.cancelled`, is `true` | `cancelled` |
| `process.exit.code` | `succeeded` when 0, else `failed` |
| `error.type`, or `status.code = 2` | `failed` |
| `status.code = 1` | `succeeded` |
| None of these | `unknown`, `partial` with the gap `interrupted_usage` |

The App writes `status.code = 0` (`UNSET`) and no exit code for successful tools
that are not shell commands, such as `grep`, `view` and `task_complete`. Their
status is therefore `unknown`, not `failed`.

## Records and identity

All records have the source `copilot_session` and carry digests in place of
native IDs.

| Record | One per | Content |
| --- | --- | --- |
| `copilot_primary` | session | OTel is the meter of the session, and the key scheme of its calls |
| `copilot_unit_ownership` | root invocation | The Run owns this invocation |
| `request_completed` | finished `chat` span | See [Request mapping](#request-mapping) |
| `copilot_field_evidence` | field that a call states | Requested model, resolved model and the five token fields |
| `copilot_call_alias` | call with a second identifier | The other identifier of the same call |
| `tool_call_completed` | finished `execute_tool` span | See [Tool mapping](#tool-mapping) |

The first import of a session registers its key scheme, `otel_trace_span_v1`:
`traceId` with `spanId` identifies the call, because every call has both, even a
failed one. `gen_ai.response.id` becomes an alias, which the journal check uses.

`otel_response_id_v1`, with the response ID as the key, is retired. Only builds
before 0.9.1, the first release with this source, registered a session with it.
ART still reads and validates such records and never rewrites them, but every
import of such a session fails with `copilot_retired_key_scheme` before it
writes anything. Continue with a new Copilot session and a new Run.

## Refusals

| Code | Cause |
| --- | --- |
| `invalid_copilot_otel_json` | A line is not JSON |
| `invalid_copilot_otel_span` | A Copilot span has no attributes |
| `invalid_copilot_chat_span` | A `chat` span has no trace ID or span ID |
| `copilot_content_capture` | The file carries content attributes, in any session |
| `copilot_no_final_chat` | The selected session has no finished `chat` span and is not in the Run, or does not exist |
| `copilot_multiple_source_sessions` | Finished `chat` spans name several sessions, and `--session` is absent |
| `backfill_session_mismatch` | The selector or native conversation differs from the backfill registration |
| `unverified_backfill_session` | The retained spans cannot establish one session for backfill |
| `copilot_missing_source_session` | A finished `chat` span states no `gen_ai.conversation.id` |
| `copilot_tool_source_session_mismatch` | A finished tool belongs to another session than the calls |
| `copilot_missing_tool_call_id`, `copilot_missing_tool_name` | A finished tool lacks the attribute |
| `copilot_tool_request_conflict` | The two `model_call` attributes of a tool name different requests |
| `copilot_duplicate_span_id`, `copilot_duplicate_response_id` | One span of a trace, or one response ID, names several calls of the file |
| `copilot_primary_conflict` | The session is registered with another meter or key scheme |
| `copilot_retired_key_scheme` | The session is registered with [`otel_response_id_v1`](#records-and-identity) |

A refused import writes nothing.

## Inspect

`art ingest inspect copilot-otel` accepts `--session` to select a conversation.
It rejects range bounds and `--finalize`. A standalone probe builds no
records. Its `events`, `requests` and `tools` are 0, and empty
`redaction_violations` alone cannot establish that an import is safe.
A [target-bound preview](../cli/preview.md#confirm-a-direct-import) builds
events, checks redaction and supplies a local selection. Use the same
`--session` and `--expect-selection` when confirming. File diagnostics
are in `phase0_copilot_otel`:

| Fields | Meaning |
| --- | --- |
| `records`, `spans`, `metrics`, `foreign_records`, `unsupported_records` | Lines by kind |
| `chat_spans`, `invoke_agent_spans`, `tool_spans` | Spans by operation |
| `source_sessions` | Distinct sessions |
| `response_id_calls`, `trace_span_fallback_calls`, `canonical_call_candidates` | Distinct response IDs, calls without one, and distinct calls |
| `root_invocations`, `subagent_invocations`, `agent_definitions`, `agent_instances` | Invocations and distinct agents |
| `pending_calls`, `pending_tools`, `first_pending_offset` | [Pending units](#pending-units) |
| `error_spans`, `cancelled_spans`, `unknown_spans` | Finished chats and tools by status |
| `repeated_interaction_ids`, `continuation_chats` | Interactions with several calls, and calls that name a previous response |
| `content_attributes` | Content attributes in the file; an import requires 0 |
| `calls` | Per call: status, usage, whether each identifier is present, and `model_resolution` |

`model_resolution` compares the requested with the resolved model without naming
either: `missing`, `requested_only`, `resolved_only`, `same` or `different`.

## Following a growing file

`art copilot watch --file <copilot-otel.jsonl> --run <RUN_ID>` imports the same
records repeatedly. Each round reads the whole file again, imports the session
when it has [something to import](#pending-units), and then saves its state.
`--once` runs a single round.

With `--json`, each completed import writes one stdout line. Recovery
warnings on stderr include a `warning` code and a `count`. If the watcher
fails after an import, retain the earlier receipts. The final
[diagnostic](../cli/diagnostics.md#json-streams-and-failures) gives
`outcome: "partial"` and `imports_completed`, including imports that only
found duplicates. For `watch_state_failed`, check the Run and the private
state before resuming. Saving the state happens after the records commit.

A round without anything to import succeeds. The first round needs a file that
names a session. With [`--hook`](#hooks), so does the first round of each
session. Tools of a new session can finish before its
first `chat` span: the request that issued them may belong to a file that cannot
be read now, or be missing. The watcher keeps the lines of these tools and of
the spans that verify them, and imports the tools together with the first
finished `chat` span of the session.

The state is a file in `.art/copilot-watch/` of the data repository. It holds a
digest that identifies the current file, the committed offset and the Run of
each session. For each session it also lists the files that a later round still
needs: the digest of the file, the offset to read it from, when the watcher
first found it replaced, and why it is kept. For [the end of a
file](#end-of-a-file), it holds which file the last round of each session read
and how far, the digests and lengths of the eight files that were replaced last,
and what the last round of each session found of a replaced file: how far it
read the whole lines, and the length and time of change of each copy. The state
is private and can be rebuilt: deleting it never changes a published record.

A state of an earlier version is read as it is. An earlier version, however, does
not keep what a later one added. ART 0.9.1 writes back only the digest of the
current file, the committed offset, the Run of each session, and the digest and
offset of each file that is still needed. The next round of a later version then
cannot tell that a rotated file has grown, and gives no warning. Never let two
versions write the state of one file in turn: stop the older one everywhere, in
hooks and scheduled rounds too, before the first round of the newer one.

- **Session.** The file must name one session, or `--hook` must name it. There
  is no `--session` option, so a file of several sessions fails with
  `copilot_multiple_source_sessions` without `--hook`.
- **Owner.** A session that the state binds to another Run fails with
  `copilot_session_owner_conflict`.
- **Rotation.** When the file is replaced, the pending units of the old file,
  and its finished tools that wait for a `chat` span, are read from its archive:
  a file in the same directory whose name starts with the same stem and whose
  first line is the same. If there is none, or a file with such a name cannot be
  read, the watcher warns with `pending_recovery_unavailable`, keeps the entry and
  tries again in each round. It repeats a warning only after it had stopped
  waiting for the file. [New lines](#end-of-a-file) of the old file are read from
  the archive as well.
- **Copies.** Of several files with the same first line, the longest is the
  archive if each of the others, however short, is a beginning of it, such as a
  copy from before the rotation. If they differ, or if all are shorter than what
  a round has read, the watcher warns with `rotated_file_ambiguous` and waits as
  for a file that cannot be read. That includes what a round has read since the
  rotation. Leave only the whole file there. A single copy that has all that was
  read cannot be told from the archive while the archive itself is missing, so
  keep copies in another directory.
- **Refused.** If an import would refuse the archive, for example because it
  [holds content](#privacy), the watcher warns with `rotated_file_refused` and
  goes on with the other files. It waits as for a file that cannot be read,
  because a tool may name a request in it. Correct the archive in place and leave
  its other lines as they are; the next round then reads it. Until then, a copy
  that lacks sound lines which a round has read does not take its place.
- **Later files.** The span that [verifies](#session-and-ownership) a unit in an
  archive that cannot be read can be in a later file: the root invocation, or
  the tool that started a subagent. The watcher cannot tell which spans these
  are, also because the archive can have grown after its last round, but each of
  them had started when the archive was replaced. Until every archive can be
  read, it therefore also keeps the current file, and each later file with a
  span of the session whose `startTime` is not after the time at which the
  watcher first found such an archive replaced. This compares the clock of
  Copilot with that of `art`. A span without a `startTime` counts as one from
  before.
- **Lost archives.** A lost archive does not keep the later files whose archives
  can be read and whose spans all have a newer `startTime`. Later files that
  cannot be read are waited for as well, because each can have grown after its
  last round. Of those in which no round found a span that may be needed, a
  session waits for the eight most recent. When it gives up an older one, the
  watcher warns with `pending_recovery_given_up`. If a request then stays
  pending, restore the files, join them with the later ones in order and import
  the result with `art ingest copilot-otel`. Not limited are the entries of lost
  archives with pending units of their own, and of files with spans that state
  no `startTime`.
- **Missing request.** While such an archive cannot be read, a finished tool
  whose [request](#request-of-a-tool) is not found is held, whatever else of the
  session is imported. If the archive is lost for good, import the current file
  with `art ingest copilot-otel`, which does not wait. Do so only then: a tool
  that is written without its request does not get it when the archive comes
  back.
- **Late root.** When the new file names no session, the session comes from the
  archive with pending units, or else from one with new lines of a session that
  had a round before. Several candidates fail with `copilot_ambiguous_session` if
  the new file has any line. With none, the round has nothing to import.
- **No current file.** Copilot creates the next file only when its next process
  starts. Until then no file has the watched name, and a round reads the
  archives alone. If the watched path is a link, the state belongs to the file
  it names, whether or not that exists, and the archives are those beside that
  file. In the first round, a missing file is an error with exit code `1`, and
  one that names no session fails with `copilot_missing_chat`.

### End of a file

Lines can be added to a file between its last round and its rotation, also when
that round had left nothing pending. They can be added after the rotation too: a
Copilot process keeps the file it opened, so it goes on writing to a renamed
file until it ends, while a later process writes to the new one. Each round of a
session therefore reads the archives of these files too:

- the file that the last round of the session read, if it is longer now
- each file that was current after that, as far as a round of any session found
  it and it is among the eight that were replaced last
- each of these files that the session has read since the rotation, whenever it
  has changed and is longer than the whole lines that were read

The first round of a session reads all of these eight files, because the session
can have started in one of them. Each archive is read from its start, since a new
line can need an earlier one: a subagent can end after the invocation that
started it.

- **Unreadable.** The watcher waits for such a file as for one with pending
  units, within the limit for lost archives. A file that was deleted or emptied
  instead of moved counts as lost. This holds for the first round of a session
  too, however late the spans in the other files start: they do not tell when the
  session did.
- **Other sessions.** Without `--hook`, a round imports the session of the
  current file first, and then each other session that had a round for the same
  Run before, if one of these files has new lines of it, or if a file that it
  waits for is back or was corrected. If it waits for several files, they can
  come back in any order. It prints one result per session.
- **Read before.** The watcher does not wait for a file that the session has
  read since its rotation and that has nothing pending, so such a file can be
  deleted once the process that wrote it has ended. Lines that are added to a
  file after eight newer ones were replaced are not found.
- **Unfinished line.** Half a line at the end of a rotated file is left out, and
  is no reason to read an unchanged file again. If the process completes it, a
  later round reads it. In the current file, such a line stops the watcher with
  `invalid_copilot_otel_json`. That round saves no state, so the next start
  reads the line when it is complete.
- **Not found.** No round reads a file that was created and replaced between two
  rounds. With `--hook`, the new lines of a session without a later round are not
  read either, and without `--hook`, those of a session that starts in a file
  after its rotation. Import such a file with `art ingest copilot-otel`, and
  select the session with `--session` if the file holds several.

### Hooks

A hook only triggers a round. It is never a source of facts, because its payload
carries prompts, tool arguments and results, and its tool events have no stable
call ID.

`art copilot watch --hook` reads the event from standard input, takes only
`sessionId` or `session_id` from it, and runs one round for that session. An
event without a session ID acts like `--once`.

| Code | Exit | Cause |
| --- | --- | --- |
| `copilot_hook_session_mismatch` | 2 | The files hold calls, but nothing of this session |
| `copilot_hook_no_calls` | 1 | The files hold no `chat` span yet |

Both apply only until a round has accepted the session. After that, a round that
finds nothing of it succeeds: the session can still be in a renamed file.

`art copilot install-hooks --otel-file <copilot-otel.jsonl> --run <RUN_ID>`
writes the hook configuration. The default event is `sessionEnd`, and `--event`
names others. Every event runs the same single round.

## Privacy

The reader takes only the attributes it knows: identifiers, models, token
counts, times and the evidence of a status. Prompts, responses, system
instructions, tool definitions, tool arguments and results, error messages,
paths and unknown attributes reach no record, diagnostic or error message. The
[redaction gate](../architecture/redaction.md#4-redaction-gate-redactionrs) checks every
record before it is written.

An import refuses the whole file when a Copilot span or one of its events
carries one of these content attributes:

- `gen_ai.input.messages`, `gen_ai.output.messages`, and any key that ends in
  `.input.messages` or `.output.messages`
- `gen_ai.tool.call.arguments`, `gen_ai.tool.call.result`
- `github.copilot.prompt`, `github.copilot.response`

`gen_ai.system_instructions` and `gen_ai.tool.definitions` are not read, but
they do not cause a refusal.

Billing attributes are not read either, and `cost_usd` stays null.
`github.copilot.cost` is a model multiplier and `github.copilot.nano_aiu` is a
GitHub AI unit, so neither is an amount in USD. A root invocation and its calls
can both carry `nano_aiu`, so a sum would count it twice.
