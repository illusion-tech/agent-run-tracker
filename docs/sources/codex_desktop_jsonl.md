# `codex_desktop_jsonl` (`src/adapters/codex/desktop.rs`, `adapter_version = "codex-desktop-0.1"`)

[Source index](../adapters.md#sources) · [Collection steps](../../skills/agent-run-tracker/references/sources/codex_desktop_jsonl.md) · [Identity](identity.md) · [Range rules](ranges.md)

**Codex Desktop** · Numbered native records, inclusive ordinals. Preserve the original prefix for counter baselines. Reverts and copied history need explicit evidence.

[Input and recognition](#input-and-recognition) ·
[Session and identity](#session-and-identity) ·
[Ranges](#ranges) ·
[Reverted threads](#reverted-threads) ·
[Sampling and tool evidence](#sampling-and-tool-evidence) ·
[Mapping](#mapping) ·
[Usage of a range](#usage-of-a-range) ·
[Checks before an import](#checks-before-an-import) ·
[`desktop_usage` records](#desktop_usage-records) ·
[Privacy](#privacy)

Reads the native session log (rollout) of Codex Desktop, for the harness
`openai/codex/desktop`. It shares the command `art ingest codex` with
[`codex_cli_jsonl`](codex_cli_jsonl.md), and the reader tells the two formats
apart.

The direct reader uses `codex-desktop-tools-1` for tools with a stable native
join key. Other direct records retain `codex-desktop-0.1`.

## Input and recognition

The input is one private session file, with its earlier records. Never truncate
or renumber it: the prefix supplies the context and the cumulative baseline.

- An unrecognized nonempty log fails with `unsupported_codex_format`, and a log
  that mixes CLI and Desktop records fails too. Both fail before any write.
- `--execution-id` applies only to Codex CLI logs and is refused.
- A blank file or an unfinished turn can give zero events.
- The names of models, tools, efforts and the producer must be safe labels, or
  the import fails. A label has at most 128 ASCII letters, digits, `.`, `_` or
  `-`, does not start with `.` and contains neither a secret-like token nor a
  UUID. A model can have one `provider/` prefix.

[Session lookup](../cli/discovery.md#locating-a-session) scans the authorized
`sessions/YYYY/MM/DD/*.jsonl` layout for `session_meta.payload.id` or
`token_usage_record.payload.session_id` on legacy logs. With an explicit
header session and thread, lookup follows the current thread and verifies
the shared session separately. A response thread alone cannot select a log.
Lookup covers the direct Desktop surface only. A Codex CLI log needs `--file`.

## Session and identity

When the header names both a `session_id` and an `id`, the first is the
shared root session and the second is the current thread. The response's
`session_id` and `thread_id` are checked against their respective fields.
The anchor follows the header's `id`, so siblings with the same ordinals
stay separate. Legacy logs keep their session anchor from metadata or
the response. All native identifiers stay private.

- A log without a session ID needs `--source-anchor`.
- When present, the parent thread must be consistent and different from
  the current thread. A late header cannot move an already identified
  response to a different anchor. Parentage alone establishes no delegation.
- A file with two root session IDs fails, and so does a producer ID that
  equals the session or thread ID. A second thread header is admissible
  only in a [verified child history](#inherited-native-child-history).
- A record is keyed by the source, the anchor and its ordinal. Native IDs
  correlate records inside the file. For T3, a separate claim also prevents
  counting the same response under another ordinal on that thread.

A CLI measurement of the same thread blocks an ordinary Desktop
measurement. A header, empty range or tool alone contributes no usage.
Within a guarded selection, repeated copies of a response after a
reconnect require one request witness. Incompatible copies are refused.
For a [hosted backfill](../cli/runs.md#verify-a-t3-backfill), the first
ordinal identifies the request. If another row supplies its model or
effort, the receipt must cover that row and any contributing turn context
as well. An identical repeat that supplies no metadata needs no extra
evidence. Tool outcomes keep their own evidence rules.
Verified revert suffixes distinguish new work at a reused ordinal.
An ordinary aggregate cannot establish a separate contribution to
a hosted selection on that thread, including after an offline merge.

## Ranges

Both bounds are inclusive ordinals. Without bounds the whole session is
selected. Give separate Runs disjoint ranges.

- **Position**: `ordinal` must be on every record and strictly increase, or be
  absent from the whole file. Without it, positions start at 0 and count
  nonblank records.
- **Request**: a response belongs to the range that holds its first record.
- **Tool call**: a call belongs to the range that holds the call. Its result can
  lie beyond the upper bound.
- **What is read**: the whole file. The prefix and the later evidence are read
  before the selected range is projected.

Preview and import report the first and last position of the log, `gap_reasons`,
`pending_tools` and `incomplete_tail`. For a direct import, check
[`native_tools`](#pending-tools-and-the-last-line) for the outcome counts.
[Preview](../cli/preview.md#preview-identity-and-selection) also reports the
engine, `session_meta.payload.cli_version`, when it is consistent. The top-level
ordinals describe the entire log. The ordinals under `range` describe the
complete lines inside the selection, context included. Usage summaries add no
requests to `identity.observed_models`.

For an authorized T3 Code Desktop session, use an explicit file and
`--harness t3tools/t3code/desktop --runtime openai/codex` in the preview.
The native `cli_version` identifies the runtime only. A T3 thread ID cannot
replace a native anchor. Confirm authorization for the prefix and any
out-of-range results the reader needs. No T3 directory lookup or unbound
import is supported. The direct CLI format is a different source.

[Guarded T3 imports](../cli/t3.md#guarded-t3-imports) require native
ordinals and per-request response IDs. A [T3 activity item](../cli/t3.md#select-a-codex-turn-from-t3)
can identify the root turn in a numbered log with `source=vscode`,
`thread_source=user` and identical header session and thread IDs.
The reference version is 0.180.0. Newer stable 0.x versions must pass
the same structural checks. Interrupted turns retain their observed
usage and an open tail. Additional evidence has separate version limits.
Match `assistant_message` to `AgentMessage`, `command_execution` to
`CommandExecution` or `dynamic_tool` to `McpToolCall` by exact native ID.
The [T3 timeline](../cli/t3.md#collect-a-t3-task-across-engines)
applies the same checks independently to each Codex launch. With
`ingest t3 --pages`, bind one completed local `itemId` per measured
launch. Reuse a named source for the same native file across separate
ART Runs on either side of an engine switch. A host completion alone
supplies no token amounts. Require a contiguous
window, a matching root turn and unique response identities. Import
only native request deltas. A compaction's `latest_token_usage_record`
can refer to an earlier request. Never count it as a new response.

A native child under the same host thread also needs matching parent and
child thread references in an independent delegation observation. A
rollback marker, ordinary fork or missing initial baseline blocks this
write path. Unnumbered files and usage summaries also remain outside it.
See [guarded tool joins](#guarded-tool-joins) for calls between requests.

### Inherited native child history

Use the full numbered file and an independently verified
[version 1 launch](../cli/launches.md#import-a-verified-launch). Check for
`guarded_import.native_child_history` first. On builds advertising
[workflow discovery](../cli/discovery.md#check-a-workflow-offline), check
`inherited-history` on the T3 Codex source. The `native-child` row
alone covers the single-header case. A parent's completed
`SubAgentActivity` item of kind `started` can establish a delegation
when the sender, child thread and item ID identify that launch uniquely.
The child's own header alone cannot establish this.

For a first-level child C of root P the following checks apply.

1. At ordinal 0 the child header names C in `id` and P in `session_id`,
   `parent_thread_id` and `forked_from_id`. If present, `thread_source`
   must be `subagent` and `source.subagent.thread_spawn` must identify
   P at depth 1. The copied header at ordinal 1 names P in both `id`
   and `session_id`. It cannot itself have a parent or a fork. Neither
   header may introduce a revert or an exclusive fork position.
2. Ordinals start at zero and are contiguous throughout the complete
   records. The child's `subagent_history_start_ordinal` is the **first
   child position**, at least 2. Select from that ordinal or later.
   For a boundary of 8, a request at 7 belongs to P, a request at 8
   belongs to C, and a request at 9 also belongs to C. Each response
   must identify its session, thread and response ID. A response ID
   cannot cross the boundary. Later records outside the selection must
   agree too.
3. Only the child's records supply its model context, requests, counter
   readings, tools and results. The parent counter supplies no baseline.
   Child requests use their original ordinals and response deltas.
   Import the parent's own file separately, in either order. A copied
   parent request can detect a disagreement but supplies no usage.
   For each copied response, ART checks the original parent request and
   every later native reading in the Run. A reading can fill an unknown
   field. A conflicting count blocks the import in either order.
4. A child compaction marker with an ID contributes no request or tokens.
   The report retains `missing_compaction_response` until a matching
   child response is admitted in that Run. Neither a copied marker nor
   a sibling's response can settle it.

Keep the original file if a check fails. Do not trim or renumber it.
Direct imports, root turn selection and timeline selection cannot
establish the native delegation. Single-header children without a fork
continue to use the ordinary native child checks.

### Late command completions

For a completed T3 Codex turn (v4 or v5), keep the original file through
the latest available results. A native `item_completed` with an item of
type `CommandExecution` can follow `task_complete`. The thread and turn
must match the closed root. Keep the ordinal sequence continuous
through the completion. For a direct command, its item ID must identify one earlier
`function_call` by `call_id` inside that turn. The call must be a native
`shell_command`, `shell` or `exec_command`. Reused IDs, competing
completions and contradictory identity fields invalidate the join.
The T3 anchor must still be inside the turn. The completion cannot
extend the range, allocate another attempt or admit later usage.

The same join applies inside the turn. A notification alone leaves
the outcome unknown. An explicit result or exit code can establish
the outcome. The notification timestamp supplies no execution time.
Conflicting result records retain a tool conflict. Preview again and
confirm on the original Run, even if another turn has started.
If A finishes a command during B and B finishes one during C, each
result is checked against the call in its own closed root. Neither
result changes the integrity checks or the usage of the receiving turn.
Interrupted roots and holes in the sequence still cannot prove ownership.

**Nested commands in Codex 0.180.0 Code Mode.** A script can start a
process whose `exec-` item ID differs from every outer call ID. Use
`--pages` and keep the local `command_execution` with that exact native
ID on the same T3 Run, alongside the selected anchor. ART checks for
the native `unified_exec_startup` item with a process ID and a Code Mode
invocation in the closed turn. Without an exact call match, the preview
reports `unlinked_command_completions` on that turn. The command's
outcome cannot establish the result of a script. No new attempt or
duration enters the Run. The single-item projection alone cannot
verify such a nested command.

If a nested result arrives during the next turn, include both bindings
in the same `--pages` interval with the same named source. ART first
verifies the original launch's own anchor and local activity. It uses
that proof only within the same segment, source snapshot and native
thread. Only the original launch reports the unlinked completion.

If A's nested command finishes during B, an independent, complete C
can still be selected alone, including in a later checkpoint. Missing
activity for A leaves the old result unclaimed. B can close as ordinary
history, but it cannot then prove ownership of another late result in C
or isolate an earlier disconnect. Identity conflicts, references to
interrupted turns and holes in the required sequence still fail verification.

### Earlier disconnects

Suppose root A has no terminal event and you want to select root C.
ART needs an intervening root B in the same session. B must start with
`task_started` and close with a matching `task_complete` or `turn_aborted`
before C starts. The ordinals from B's start through its terminal must
be contiguous. C cannot serve as B.

For A's start and both boundaries of B, `turn_id` must identify the
root itself (`root_turn_id`). A boundary can omit `thread_id`. When
present, it must match the session header. Completed items and usage
must agree with their respective roots and session. Once B starts,
any event, turn context or usage row that refers to A by turn or root
ID disqualifies the selection, even after C closes.

These checks apply to both T3 readers. They leave A unresolved.
Only C's own requests qualify and response IDs shared with any other
turn still fail the selection.

## Reverted threads

For 0.179.0, the [history position](https://github.com/openai/codex/blob/def35dcf1e9d26e96d542cbe87d9db15d088cb6b/codex-rs/protocol/src/protocol.rs#L3603-L3616)
identifies a predecessor log in `thread_id`. Version 0.180.0 also
supports [history base evidence](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/protocol/src/protocol.rs#L3464).
The native thread itself
survives a revert. The [new ordinal sequence](https://github.com/openai/codex/blob/def35dcf1e9d26e96d542cbe87d9db15d088cb6b/codex-rs/rollout/src/ordinal.rs#L23-L32)
starts at the exclusive prefix boundary. Require a separately verified
new rollout ID and a version 3 private launch. Match both exclusive
positions and the predecessor against `session_meta.payload.history_base`.
Preserve the thread in `payload.id`. Only explicit per-response deltas
after the new header qualify. Distinct responses at a reused ordinal
are separate requests. A copied response cannot establish new work.
An unresolved rollback marker, a fork or a cumulative reading remains
outside this path.

## Sampling and tool evidence

For a bound request on `0.179.0` or `0.180.0`, `turn_context.model` supplies
`configured`. An explicit `token_usage_record.model` supplies `requested`.
The client may have fallen back to the turn model before recording this
choice. ART's own fallback cannot establish a sampling choice. An
unrecognized runtime version leaves both evidence layers unknown.
The response ID identifies a possible join and says nothing about the
executing model. See [independent request evidence](../cli/evidence.md#independent-request-evidence)
for provider receipts. Direct imports and their native labels are unchanged.

On a verified thread, the separate [outcome evidence procedure](../cli/evidence.md#request-outcomes-and-retries)
accepts an authorized projection of a native call and its attempts.
Use a stable call ID within the original instance, session and thread.
A rollback can reuse an ordinal and a copied record can move to another
ordinal. Neither change supplies a new call identity. An absent request
association stays absent. The native usage row proves no success, even
if a Run or turn completed.

### Guarded tool joins

When the Codex source advertises `guarded_import.native_tools` as
`scoped_attempts`, the guarded reader accepts a verified request range
containing tool calls. Read the authorized prefix and tail to find the
initiations and their results. Only initiations in the inclusive range
belong to it. Keep the independently verified bounds. An invocation can
precede the first `token_usage_record`. Starting at that usage row would
omit the invocation even if its output is inside the range.
An unfinished last line can wait if the upper bound is
already present. A matching late terminal changes the preview selection
even beyond the bound.

- Join function and custom calls by `call_id` and kind. A matching
  `mcp_tool_call_end` can resolve a function call. Use the stable item ID
  for web search updates. A position alone is insufficient. Preserve
  identified local shell, tool search and image generation attempts as
  unknown where the source lacks a supported result mapping.
- The invocation status describes generation of the call. Ordinary
  output text cannot prove execution. Without an explicit result or
  the versioned Code Mode header below, an output stays unknown.
  A missing output or an explicit running state is pending
  until resolved or finalized. Finalization turns remaining pending
  observations into unknowns. Keep contradictory terminals as a conflict.
- Reuse the original instance, session, thread and call identity.
  The `native` attempt and its positions are separate facts. Re-import
  the original range to add results to a partially closed Run. Never
  reassign a result to the Run that first sees the output.
- A new position in the same verified log can describe the same
  attempt. It cannot move the call to a different Run or rollback log.
  Independent verified logs may use the same ordinal for distinct
  calls. A direct tool lacks that proof and conflicts with a verified
  suffix entry at the same thread and ordinal in either import order.
- For an identified call, `desktop_call` also reserves the digest used
  by the direct reader. Moving the initiation to a different ordinal
  cannot give the other reader a second claim. Older locators without
  that digest still reserve their positions. Preview and reimport the
  verified range into its original Run to add the digest. Within one
  provider instance, native session and thread, the digest can name
  only one native attempt, even if two verified logs use different
  positions for the call.
- Publish only scoped references, positions, states and available timing.
  Do not copy a tool name, argument, command, output or raw identifier.
  A verified thread can identify the agent even when there is no
  association with an individual response.

For Codex 0.180.0 Code Mode, require the native custom `exec` or function
`wait` shapes and a matching output. The runtime [inserts a separate
header](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/tools/code_mode/output.rs#L20-L70)
before script content. Read only that exact first text part or the
header alone. The [runtime state](https://github.com/openai/codex/blob/rust-v0.180.0/codex-rs/core/src/tools/code_mode/mod.rs#L325-L338)
determines success, failure, termination or a live cell. Do not inspect
the script body for these strings. Nested commands and MCP calls have
their own outcomes. A successful script does not certify them.

A yielded script remains pending. A wait that returned a live cell is
a distinct `nonterminal_poll`. Match a later terminal wait to one earlier
yield in the same turn by exact cell ID including generation. Retain
both initiations and resolve the script without deriving an end time
from the wait. Overlapping or conflicting native identities fail the
selection. The ordinary direct reader retains the policy below.

### Pending tools and the last line

An ordinary import persists the initiation immediately. Preview and import
report `native_tools` for the selection, with one attempt per initiation.
The count `attempts` equals `confirmed + pending + unknown`. The top-level
`pending_tools` repeats `pending`. Never add it to `attempts`.

| Native evidence | Classification | What can resolve it |
| --- | --- | --- |
| No result yet or an explicit running state on an identifiable call | `pending` | A matched result |
| Text only or an unmapped result | `unknown` | A matched structured outcome |
| Finalized without a result | `unknown` and `missing_tool_result` | A matched structured outcome |
| Verified success, failure, cancellation or timeout | `confirmed` | A contradictory terminal fails the import |

In `metric_coverage.tool_results.reasons` a finalized missing result can
contribute to both `missing_tool_result` and `unknown_tool_status`. A
matched text output clears only the first reason. The attempt still counts
once. A structured result can establish the outcome.

A web search without an item ID can only be tracked by position. A
nonterminal state alone leaves its outcome unknown. A nonterminal state
and a `success` flag contradict each other, so preview and import reject
the record with or without an ID. Without an ID, the published search
cannot accept a later state change. Replaying the same evidence in the
original Run is safe. Repeating a line in the Run file is invalid.
If a later snapshot gives that search the ID of an earlier call, import
rejects the conflict before writing. A result cannot reuse a recorded
tool's position, even beyond the selected range. A newly appended result
can still resolve the earlier call.

Check both unresolved counts. A successful work outcome can coexist with
incomplete evidence. Use `run end --status succeeded --completeness partial
--gap-reason unresolved_tool_results` in that case. Declare any missing
model responses separately. Use the actual work status.

With a scoped writer, `run_ended.tool_gaps` names each unresolved attempt
by its opaque anchor and preserves whether it was pending, unknown or in
conflict. Check `runs[].end_declaration` and `metric_coverage.tool_results`
after a late import. Only the matched attempt can resolve. A tool result
cannot supply a missing compaction response, request latency or provider
model. A historical end without a list keeps its declaration. Upgrade
readers and validators before publishing [scoped ends](../compatibility.md#metric-coverage-and-end-declarations).

Reimport the original initiation range with the same `--run` and month,
even after the Run ended. A result outside the range can improve the original
call. Importing only the result range cannot claim it. A statusless output
provides no verified end time. The terminal time contributes once when known.

An unrelated T3 request on the same reverted suffix can coexist with a
result for a previously admitted tool. Retain the numbered header and
the original response. The session and thread must be explicit on the
bound response. Any parent it names must match the numbered session
header. An earlier response cannot supply that parent.
The reader checks the rollback boundary, response ID
and token counts. It scans all complete records for a second launch,
a rollback marker or a missing baseline, including after the result.
A fork also invalidates the binding. Other tools without IDs can stay
in the selection if their original evidence is unchanged. This path
cannot add a new tool, request or usage credit.

An unfinished last JSON line sets `incomplete_tail`. Use `--finalize` on
preview and import only after the log stops growing. An unfinished line
then fails. Finalizing an open attempt supplies no evidence of success.

## Mapping

| Native evidence | Stored data |
| --- | --- |
| `turn_context` | The configured effort and the fallback model of its turn |
| `token_usage_record` | One request per distinct response, with a usage delta |
| `event_msg` with `type = token_count` | A cumulative reading of `info.total_token_usage` ([Usage](#usage-of-a-range)) |
| `response_item` with `type = function_call` or `custom_tool_call` | One tool call, joined with its output by `call_id` |
| `response_item` with `type = web_search_call` | One tool call, keyed by its native item ID, or by position without one. The search action stays private, and the start time is unknown. |
| `event_msg` with `type = mcp_tool_call_end` | The outcome of the matching function call. `Err`, or `Ok` with `isError = true`, is a failure. The rest of the result stays private. |
| `local_shell_call`, `tool_search_call`, `image_generation_call` | One tool call with an unknown outcome and the gap `unsupported_tool_type` |

Direct records with `unsupported_tool_type` have no stored call digest,
even when the native item carries an ID. Importing a copy at another
position through T3 can count the same tool twice. Keep these records
on one import path.

### Checkpoint boundaries

[Checkpointed collection](../cli/checkpoints.md#resume-a-checkpointed-collection)
requires explicit inclusive record bounds on each direct import.
Sparse ordinals and an incomplete last record leave a gap. The final
window checks the authorized interval for matching `task_started` and
`task_complete` markers by turn ID. Each closed turn needs its own
usage record. Aborted or still-open turns, an unmatched completion
and usage without a matching open turn prevent
a complete declaration. A record with no turn ID needs exactly one
open turn. A late tool outcome may still settle a selected
call when its range is replayed. T3 uses its own verified launch boundaries.

If ART saved the intent but could not append to the Run, keep the
authorized Desktop file and the original bounds. Check the Run and
`art run checkpoints` before previewing the same batch again.

### Requests

- **Tokens**: input includes cache reads and writes, and output includes
  reasoning. Only input and output add up to the total.
- **Model**: the explicit model of the response comes first, then the model of
  its turn. `raw_model_id` keeps the name as written, including a provider as in
  `openai/gpt-6.2-sol`. Desktop writes one model as `gpt-…` in some records and
  as `openai/gpt-…` in others, and these two spellings count as the same model.
  The record keeps the spelling that Desktop wrote first, also when it is
  imported again under the other one.
- **Effort and latency**: only the configured effort is known. Requested effort,
  reported effort and request latency stay null, and every request has the gap
  `missing_request_latency`.
- **Repeated records**: all records of one response describe one request, at the
  position of the first. That record supplies the fallback context. A later copy
  can add an explicit model or turn, which updates the request's model and
  effort in SQLite whatever the order of the replay. Copies that contradict each
  other in model, turn or usage fail the import.
- **Other gaps**: `missing_response_id`, `missing_model`, `missing_usage` and
  `missing_timestamp`.

### Tool calls

A call and its result are joined before the range is applied, even when the
result comes first in the log. Only a structured outcome sets the status. The
text of a result and the generation status of the call prove no success.

- Updates of one call count once, such as the later states of a web search with
  the same item ID. Two calls with the same `call_id` fail the import.
- A structured outcome survives a later result without one. Two outcomes that
  contradict each other fail preview and import, even when one lies after the
  bound.
- An open call has `status = pending` with `pending_tool_result`. An
  indeterminate result has `status = unknown` with `unknown_tool_status`.
  Absence of a finished result also records `missing_tool_result`.
- A result that lies before its call in time has the gap
  `invalid_tool_interval`.

## Usage of a range

The log states usage twice: per response in `token_usage_record`, and as a
session total in `token_count`. The session counter spans model changes. The
adapter tracks both kinds of evidence for each of the five token fields and
attributes to a range only what they prove:

- **Overlap**: when a later reading covers responses that are already counted,
  only the remaining growth is attributed.
- **Boundary**: an exact reading is the boundary for later increments.
- **Fresh session**: a session is fresh when its log starts at position 0 and
  nothing marks it as resumed. A field that is first disclosed later can then
  start from zero.
- **Resumed session**: a summary has the gap `missing_initial_baseline` where
  the start is unknown. The overlap is calculated in the same way.
- **Cut through an increase**: when growth can belong to either side of a cut,
  both ranges withhold the affected total. Each keeps its own responses and the
  increments confirmed for it.

A value that is not exact is an observed lower bound, and the summary has an
`incomplete_*_tokens` gap for the field:

- A lower bound of cache or reasoning tokens is also one for the parent, input
  or output. The parent takes the largest bound that applies. Each response adds
  its own bounds before the sum.
- A full interval between two readings keeps its confirmed input and output
  growth even when responses in it are incomplete, minus the response bounds
  already counted.
- A reading can catch up with an earlier response after another reading. When a
  field that the response left out can explain the growth, a range must cover
  both the response and the interval to claim the full bound.
- A disclosed parent limits the subset that a response left out, so a range can
  still count the growth beyond the possible overlap.
- The growth of all admitted intervals is pooled, and each possible overlap with
  a response is deducted once.

A summary also has the gap `missing_response_records`, and
`unattributed_snapshot_usage` when part of the growth cannot be attributed. A
Run with a gap for missing usage or response records leaves the coverage of the
whole work item incomplete, and the report keeps the observed usage and request
counts. Timing and tool status gaps do not affect known token totals.

### Context compaction

A compaction response counts once at its first `token_usage_record`. The
adapter matches `compacted.compaction_response_id` to `response_id` privately.
If the immediately preceding and following usage observations are both
`token_count` readings with known input and output and identical values for
all tracked fields, this response is outside the counter. It consumes none of
the later growth, even across range boundaries. A matched response without
those flat readings follows the ordinary overlap rules.
Neither `last_token_usage` nor `thread_token_usage` adds a second charge.

The adapter looks for the response in the **whole file** before applying
the range. A marker with no usable ID may describe retention without a
model call and adds no gap. If a selected marker has a nonblank ID with
no matching record, check the [workflow](../cli/discovery.md#check-a-workflow-offline).

- A T3 launch with a single header (v1) or a revert (v3) rejects the
  selection with `evidence_request_count_mismatch`. Preview again when
  the response is available.
- A verified [child with inherited history](#inherited-native-child-history)
  (v1), a turn (v4) or a timeline (v5) retains `missing_compaction_response`.
- Direct Desktop imports record the gap only for Runs whose ranges
  include the marker.

For direct imports, the latest `desktop_usage` revision retains the gap
even if it carries no usage. Repeated markers for one missing response
count once. A selection naming A, B and A again has two gaps. Finding
A outside the range leaves one. Finding B there clears the last gap.
Neither response adds a request or tokens to the selection.

Reports retain observed lower bounds and leave full tokens, cost
and request count unknown, even if the Run was declared complete. No request
or zero amount is inferred. Later imports recheck every admitted range.
When the response appears the gap can clear, and only the range containing
the first response record counts the request. Published claims still have
to pass the revision checks below.

For example, an ordinary response of 100 input and 10 output is followed by a
compaction of 70 and 8. The counter stays at 100 and 10. When it reaches 130
and 14, the Run has observed 200 and 22. If the intervening ordinary response
is available it supplies the extra 30 and 4. Otherwise a summary supplies the
same growth with `missing_response_records`. The request count then stays
unknown.

The [original observations](https://github.com/illusion-tech/agent-run-tracker/issues/150)
on Desktop 0.171 and 0.177 were checked against three more threads on 0.177.1
and 0.178.0-alpha.5. Each of ten matched compactions increased
`thread_token_usage` by its own usage and left the first following
`token_count.info.total_token_usage` unchanged. Across 2,017 subsequent
readings, the latter counter matched the sum of distinct responses excluding
the matched compactions, including in a thread with eight compactions.
Markers without a matching response were excluded from this check.
A compaction can install a summary without emitting a usage record.
The [loopback check](codex_cli_jsonl.md#context-compaction) reproduced
this behavior. Keep the observed response total as a lower bound until
the missing usage is verified.

## Checks before an import

Preview checks the evidence of the file. An import also checks the published
records of the same upstream session in every Run of the data repository, under
the ingest lock. The source anchor identifies the session on any path, machine
or producer. A refused import changes no Run.

- **Published values must hold.** The import projects the original ranges of
  earlier Runs again with the new evidence. Every published exact value must
  still hold, and every published lower bound must still be supported. This
  includes ranges whose usage comes only from individual responses, and imports
  that select only tools.
- **Keep the original compaction markers.** Removing a reference to a
  missing response from the admitted ranges cannot resolve it. ART refuses
  that import with `ambiguous_usage_overlap`. Retry with the complete
  source, including its original prefix.
- **No usage counts twice.** Usage that another record already counts is refused
  with `ambiguous_usage_overlap`. Try again with more cumulative evidence and
  with bounds that contain the whole affected interval.
- **Known request counts stay known.** A new summary that has only coverage gaps
  invalidates a request count that was known before, so it is refused.
- **Tools are independent.** A range of only tools can be imported while other
  usage in the file is ambiguous, with `--file` or `--located-stdin`, also after
  the log has grown. This holds as long as no published usage or request count
  is invalidated.
- **One owner.** A response claims one request for its Run even when its token
  counts are zero. The position of a call decides which Run owns it.

## `desktop_usage` records

An import joins its range with the ranges of the same session that the Run
already holds, and writes the result as a `desktop_usage` record. These records
carry the adapter version `codex-desktop-0.4`.

- `update = "delta"` appends the newly admitted ranges and counter measurements.
  Without `update`, a record is a full snapshot of the admitted ranges and
  credits.
- A measurement keeps the position of its reading and its token field, so it can
  be checked again when responses arrive and the attribution is recomputed. Zero
  increases and first readings are kept as evidence, and a measured range
  without growth can report zero observed usage.
- Every revision states the net usage and the coverage of all admitted ranges.
  SQLite uses the highest revision, whatever the order of the events. A later
  revision can therefore clear a gap once new evidence explains the interval.
- `missing_compaction_responses` holds all distinct missing responses
  across the admitted ranges, in ascending order of their source-scoped
  opaque anchors. Omit the field when none are missing. Even on a delta,
  the set replaces the previous set. A change to this set alone advances
  the revision. No raw response ID is published.
- Earlier records may give only a reason. Count one extra gap per Run
  while any source still has such a reason. For example, two known missing
  responses plus a historical source mean at least three. Reimport the
  original range of each historical source to append the available evidence.
- The same evidence and selection give the same revision again. Replaying
  it from a different producer is safe. The same Run, source anchor and
  revision must agree on all other evidence, even for an empty missing
  set. A conflict rejects the batch during import or rebuild.

Preview uses only the given range. An import can also use the ranges that the
Run already holds.

## Privacy

Session metadata, account details, messages, call arguments and result bodies
never reach a record. Parse errors contain neither the raw input nor the file
name.
