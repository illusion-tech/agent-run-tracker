# `antigravity_transcript` (`src/adapters/antigravity.rs`, `adapter_version = "antigravity-transcript-0.2"`)

[Source index](../adapters.md#sources) · [Collection steps](../../skills/agent-run-tracker/references/sources/antigravity_transcript.md) · [Identity](identity.md) · [Range rules](ranges.md)

**Antigravity** · One conversation, inclusive step numbers. A planner step can receive usage later. Keep the same step identity on replay.

[Steps](#steps) ·
[Identity](#identity) ·
[Requests](#requests) ·
[Tool calls](#tool-calls) ·
[Later planner usage](#later-planner-usage) ·
[Provider model evidence](#provider-model-evidence) ·
[Ranges](#ranges)

Reads the local JSONL transcripts of Google Antigravity Desktop, CLI and IDE:
`transcript_full.jsonl` or `transcript.jsonl` in
`<app-data-dir>/brain/<conversation-id>/.system_generated/logs/`. A transcript
covers one conversation, and a subagent writes a transcript of its own.

## Steps

Each line is a step with a `step_index`.

| `type` | Use |
| --- | --- |
| `USER_INPUT` | Changes of the configured effort ([Model and effort](#model-and-effort)) |
| `PLANNER_RESPONSE` | One request, and the names of the tools it calls |
| `GENERIC` | The result of one tool call |
| Any other type | Not read |

The adapter pairs the `tool_calls` of a response by position with the `GENERIC`
steps that directly follow it. All records have `metric_mode = delta` and
`scope = run_self`. The transcript names no engine version, so preview reports
none.

For T3 Code Desktop preview an explicitly authorized transcript with
`--harness t3tools/t3code/desktop --runtime google/antigravity`.
Supply the verified native session anchor for a copy outside the original
directory. The reader selects whole request groups, including their tools.
An ACP turn does not establish request count. The preview cannot locate
other sessions or authorize a write.

For [guarded T3 imports](../cli/t3.md#guarded-t3-imports), use inclusive
step bounds and independently observed planner positions and creation
times. Check that a supplied `source` says `MODEL`. Count a failed
request's observed usage too. Version 1 supports request-only selections
with explicit terminal status. For pending work and tool groups,
use [launch version 2](#guarded-planner-outcomes) when available.
Keep the group intact during preview and import.

For a [T3 timeline](../cli/t3.md#collect-a-t3-task-across-engines),
keep the original layout so the reader can verify the ACP session.
A provider-scoped tool ID must occur in exactly one planner slot in the
whole transcript. Distinct calls on the same step select it once.
To check independent step witnesses before registration, use
`ingest t3 --pages --plan`. Each supplied position must name a planner
response with the exact creation time in milliseconds.
If the tool IDs do not survive ACP, use an authorized full transcript
and the server log for that launch. With `--pages`, give each file a
separate `--source` name and set `acpLog` to the log's name. With an
existing v5 projection, supply the log as another `--file` and set
`acpLogIndex` to its zero-based position. ART reads only explicit files.
A local T3 message ending in `message:step-N` locates the native
user interval through the last anchored planner. All anchors must name
planners within that interval. Each native response must have one exact,
ordered `streamGenerateContent` receipt under a single send for this
conversation. Extra server requests contribute nothing. ART rechecks
the log before writing and never publishes its contents. A selection
can still miss writes after the anchor or failed attempts without
response records. With no suitable server log use a separately witnessed
list of planner steps with native creation times or leave the launch
unmeasured. Do not derive a
step from an ACP turn, tool name, neighboring result or time window.

## Identity

The source anchor is the conversation ID, taken from the
`brain/<conversation-id>/` directory of the resolved path, so relative and
absolute paths agree. An explicit `--source-anchor` must match that ID, or the
import fails with `source_anchor_mismatch`. A transcript copied out of this
layout needs one, or the import fails with `missing_source_anchor`.

For a retrospective Run the resolved conversation ID must match the session
in the backfill receipt. The same verified lines under a different conversation
directory fail with `backfill_session_mismatch` before any records are appended.
A copy under the same conversation ID keeps the original request keys.

A record is keyed by the source, the anchor and the step, and a tool call also
by its index. The same step number in two conversations therefore gives two
records, and a repeated import writes nothing. `native_message_id` is null,
because the transcript has no message ID.

## Requests

| Evidence | Field |
| --- | --- |
| `created_at` of the response | `started_at_ms` |
| Earliest start of a paired `GENERIC` step | `ended_at_ms`, and with the start `request_latency_ms` |
| `status`: `DONE`, `COMPLETED`, `SUCCEEDED` or absent | `succeeded` |
| `status`: `ERROR`, `FAILED` | `failed` |
| `status`: `CANCELLED`, `CANCELED` | `cancelled` |
| `status`: `ABORTED` | `aborted` |
| `status`: any other value | `incomplete` |

The end of a request is an approximation from timestamps of about one second. A
response without tool calls, such as the last text of a turn, has no end and no
latency, and has the gap `missing_response_end_timestamp`. A response without
`created_at` has the gap `missing_timestamp`.

### Usage

`input_tokens` of a response counts only fresh input, without the cache:

- The stored `input_tokens` is the fresh input plus `cache_read_tokens` plus
  `cache_write_tokens`. A cache field that the response leaves out adds nothing.
- Without the fresh input, the total stays unknown. Cache reads alone never
  stand for it.
- `cache_write_input_tokens` and `reasoning_output_tokens` stay null when the
  response does not state them.
- A request without known input or output has the gap `missing_usage`.

### Model and effort

`raw_model_id` keeps `model` as written, or `unknown` when it is absent.

- **Configured effort**: the adapter reads the `Model Selection` change in a
  `<USER_SETTINGS_CHANGE>` block of a `USER_INPUT`, such as
  `Gemini 2.5 Pro (High)`. The block must come after the `<USER_REQUEST>`, so
  text that a user pastes has no effect. The effort applies until the next
  change, also to a range that starts later. A selection without a known effort
  clears it.
- **Requested and reported effort**: both stay null. Reports take the effort
  from a known suffix of an unregistered name: `gemini-4-neon-medium` is
  reported as `google/gemini-4-neon[medium]`. A registered name that ends in
  such a word, such as `vispark/vision-medium`, is never split
  ([architecture section 3.4](../architecture/measurements.md#34-model-ids-modelrs)).

## Tool calls

The start is the `Created At` header of the `GENERIC` step, or its `created_at`
without one, and the end is the `Completed At` header. A call without both has
the gap `missing_timestamp`. The adapter reads only these headers and the exit
code, and discards the content and the arguments.

| Evidence in the `GENERIC` step | Status |
| --- | --- |
| `status`: `CANCELLED`, `CANCELED` | `cancelled` |
| `status`: `TIMEOUT`, `TIMED_OUT` | `timed_out` |
| `status`: `ERROR`, `FAILED` | `failed` |
| `Command exited with code N`, not 0, on the first line after `Completed At` | `failed` |
| None of these | `succeeded` |

| Tools | Category |
| --- | --- |
| `read_file`, `view_file`, `view_file_outline`, `view_code_item`, `list_dir` | `file_read` |
| `write_file`, `edit_file`, `write_to_file`, `replace_file_content`, `multi_replace_file_content` | `file_write` |
| `run_command`, `manage_task`, `command_status`, `send_command_input` | `shell_exec` |
| `search_web`, `search_marketplace`, `grep_search`, `find_by_name`, `read_url_content` | `search` |
| `invoke_subagent`, `define_subagent`, `manage_subagents`, `send_message`, `swarm`, `run_workflow` | `subagent_spawn` |
| `call_mcp_tool`, `list_resources`, `read_resource` | `mcp_call` |
| `update_focus`, `update_steps` | `ui_status` |
| Any other tool | `antigravity_tool` |

### Missing results

- **At the end of the file**, the transcript can still be growing. A last
  response with a missing result is deferred with all its calls, so that a later
  import never changes a published record. `--finalize` publishes it. Use it
  only when the session has ended and no line will follow.
- **Before other steps**, a result can no longer arrive. The call is published
  at once.

A call that is published without a result has the status `cancelled`, no times
and the gap `missing_tool_result`. This placeholder does not confirm a
cancellation. It remains unmeasured in `metric_coverage.tool_results`.
An explicit cancelled result counts as a verified outcome.

### Guarded planner outcomes

The direct reader above retains its historical wire format. In a
[guarded T3 launch](../cli/evidence.md#request-outcomes-and-retries) with
private schema version 2, the planner step owns a request and one
initiation per tool slot. Import these even if the tail is incomplete.
The immutable measurement carries a neutral incomplete status. Read the
separate outcome evidence for the actual result. Missing or unrecognized
planner status never implies success.

Match a consecutive `GENERIC` result by a unique `tool_call_id` against
the call's `id`. Multiple updates to one identified call can arrive
as separate steps. Keep distinct states and count each interval once.
A single anonymous result can match a single call.
For multiple anonymous results require an independently verified order
guarantee. Without a unique match retain the original attempts. Missing
results, `IN_PROGRESS`, `PENDING` and `RUNNING` stay pending until
`--finalize`, when unresolved attempts become unknown. A terminal can
arrive later. For `run_command` or `command_status`, a command exit
immediately after the completed header can supply an exit code.
The projected result retains only zero or nonzero. A wrapper marked
`DONE` can still contain a failed command. A specific timeout or
cancellation survives a nonzero exit. Conflicting explicit terminals
remain disputed. A tool outcome is independent of the planner
outcome. The first start across all paired
tools can bound planner latency. Replaying a result adds no time.

For T3, resolve each assistant or reasoning `message:step-N` against
the supplied transcript. A matching `PLANNER_RESPONSE` must share a
user-input interval with every selected step. A `USER_INPUT` between
them blocks preview and write, in either order. An anchor by itself
adds no usage. A missing mapping leaves a unique tool match or verified
explicit step usable. ACP still needs its full message window.

On a later import, ART rechecks previously measured steps of the same
launch that appear in the supplied transcript. A newly visible input
between those steps and the selected steps blocks the import. A response
ID repeated on another step also blocks selection of either step, even
when the second step is outside the requested range. These checks add
no usage for unselected steps.

A T3 match by ACP binds the blinded planner response to its session and
step. Each selected launch requires a distinct send. Check every matching
native tool against the selected response interval. A contradictory tool
match blocks the import. A missing tool match supplies no positive link.
Reuse of a response on a different step or a send on another launch is
rejected even across imports. A `planner_origin` observation preserves
opaque references to the user-input interval and native tool calls when
available. A launch cannot span two user inputs. A tool cannot move to a
different planner step even if a later snapshot omits the response ID.
Explicit step selection must agree with matching tool evidence. The
model still requires separate evidence.

A T3 timeline receipt preserves blinded identifiers for visible planner
steps, responses, tools and input intervals. It also preserves the input
step number when available. If step 2 initially lacked a response ID,
a later transcript can establish it while selecting only step 3.
A third fragment cannot reuse that ID for step 5. Likewise, an input at
step 3 separates steps 2 and 4 even if they arrive in separate files.
These checks apply across Runs and after a rebuild. Only selected
members contribute usage.

## Later planner usage

For guarded version 2 imports, a new native snapshot may supply missing
counters on the same planner step. The adapter checks all non-usage
measurement fields against the first record, including its model and
start time. A changed agent or delegation cannot reuse the binding.
An explicit zero is a known value. Disagreeing counters stay disputed
until the source identifies the earlier reading it corrects. Follow
[the revision procedure](../cli/evidence.md#request-outcomes-and-retries).
The transcript alone supplies no ordering guarantee for corrections.

## Provider model evidence

The transcript alone cannot establish the provider model. Use the separate
[evidence reader](../cli/members.md#work-results-and-handoffs) only when an
independent source ties a planner step to a specific response. In Google's
[GenerateContentResponse](https://aistudio.google.com/api-reference/generate-content),
`responseId` identifies the response and `modelVersion` identifies the model
used. Check the join on the same instance, session and step. Reject a response
linked to two steps or two responses linked to one step. Conflicting model
reports for the same binding withhold attribution. This projection supplies
neither the usage nor the outcome. Keep the raw response and join private.

## Ranges

`--from-step` and `--to-step` select responses by `step_index`, and `--since-ms`
and `--until-ms` by `created_at`. All bounds are inclusive and can be combined.
A selected response brings all its tool calls, even when they lie beyond the
upper bound. With a time bound, a response without `created_at` is not selected.

[Preview](../cli/preview.md#preview-identity-and-selection) reports the first and
last selected response by step and by creation time. Deferred responses and
later tool results do not extend these bounds.
