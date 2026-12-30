# Import only this run

Ordinary discovery and preview work without an active Run. For a direct
import, verify the active Run of the business worktree. If its pointer is missing or
names another Run, follow
[saved-run recovery](reconciliation.md#recover-a-saved-run). Keep paths, session
IDs and local diagnostics private.

## Choose a reader

Use the [checked harness ID](../SKILL.md#check-identity-offline). For
T3 Code Desktop, go directly to [hosted requests](#hosted-t3-requests).
The table below is for direct imports.

```sh
art --json ingest capabilities --harness "$harness"
```

Read `supported`, then choose the `sources` entry that matches the actual format
of the file, not only the harness name: several formats can share a harness or
an adapter. Check its `required_args`, `ranges`, `guidance`, `version_source` and
`pending_fields`. An adapter name such as `mcode` is an argument to ART and needs
no executable of that name.

If the file is unknown and the source has `locate.supported: true`,
[locate the session](locating.md). Otherwise the import needs `--file`. Never
substitute a different session. If the source, the session boundary or the
cumulative baseline cannot be established, skip the import and record the gap.

Read the page of the source before the first preview. It says where the file is,
how to select this Run in it, and which commands to use.

| `art ingest` | Source |
| --- | --- |
| `codex` | [Codex CLI event JSONL](sources/codex_cli_jsonl.md) |
| `codex` | [Codex Desktop native session JSONL](sources/codex_desktop_jsonl.md) |
| `claude-code` | [Claude Code session transcript](sources/claude_code_transcript.md) |
| `claude-code-otel` | [Claude Code OTel logs](sources/claude_code_otlp.md) |
| `claude-code-events` | [Claude Code session events](sources/claude_code_session_events.md), for a cloud session such as a Claude project thread |
| `copilot-otel` | [GitHub Copilot OTel logs](sources/copilot_otel.md) |
| `copilot-session` | [GitHub Copilot session journal](sources/copilot_session_journal.md) |
| `antigravity` | [Antigravity transcript JSONL](sources/antigravity_transcript.md) |
| `mcode` | [MiniMax Code session log](sources/minimax_code_session_jsonl.md) |
| `zcode` | [ZCode session store](sources/zcode_session_store.md) |
| `opencode` | [OpenCode session store](sources/opencode_session_store.md) |

For a direct Codex launch with independently observed process boundaries,
check [verified process metering](sources/codex_cli_jsonl.md#verified-process-metering)
before importing stdout or a matching rollout. Keep the other file local
until the primary has been registered.

## Hosted T3 requests

Verify the installed release and the data repository pin. Check the
actual engine for each segment. This example uses Codex.

```sh
art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex
```

- Use [the task timeline](#collect-a-t3-task-across-engines) for a sequence
  of launches or a Claude Code segment. For Claude Code use the main
  transcript. For Antigravity, match planner tool IDs or supply the
  authorized full transcript and ACP server log.
- For one Codex turn, [match a completed item](#collect-a-t3-codex-turn).
  For independent launch or delegation evidence, use
  [the guarded procedure](#other-hosted-launches).

Keep `--repo`, `--data-repo` and all verified Run IDs the same for preview
and confirmation. Specify `--year-month` for earlier months. T3 has no
automatic directory search. Get permission to read the full file,
including the prefix and any later records used to correlate results.

### Collect a T3 task across engines

Check `sources[].timeline.schema_version = 5` for each engine. Use the
same verified work item throughout the task. Keep the Run when
only the model changes in the same session. When the root engine,
provider instance or native session changes, use a new Run. If the previous executor
has released control but still owns the active pointer, [hand off the
worktree](#transfer-control-or-register-missed-work).
Returning to Codex after Claude Code is another segment. If an ordinal
is missing or an intermediate file has never been verified, start a new
ART Run for the next verified segment. Even identical session IDs on
both sides cannot rule out a switch in between. Keep both Run IDs for
backfill and replay even when the missing turn later proves to belong
to that same session. A previously measured middle launch remains valid
when the host later omits its file. Preserve the earlier Run IDs and
their months. Only use this procedure for one
continuous task interval on one thread. Never select a thread starting
with `thread:delegated-task:` as an independent root in a single turn
or timeline. Import a delegated Claude Code thread
[on its own Run](#collect-a-delegated-claude-code-thread). For Codex and
Antigravity delegates, [verify the launch](#other-hosted-launches).
Leave a gap when the delegation cannot be verified.

1. From a fresh `t3_thread_read` obtain `thread.threadId`, `thread.runCount`,
   `thread.activeRunId` and `recentRuns`. Set `view: "activity"`,
   `runLimit: 50`, `limit: 100` and `maxCharsPerItem: 1`. Read older
   activity pages using `beforePosition: earlierPosition` as needed.
   Keep only local IDs, types and associations in memory. Never write
   the host response. Paging activity does not extend the recent Run
   list. Collect incrementally before earlier metadata falls out of it.
2. Confirm the first and last T3 ordinals for this work item. Include
   unmeasured turns. Check actual engine switches in ascending ordinal
   order. Do not assign a neighboring task to this one to fill a gap.
   Obtain a separate ART Run ID for each segment, including restarts.
   Use a verified driver for named instances. Do not infer it from
   `model` or from the current thread settings.
3. Supply only authorized native files. Build a local `Map` named
   `bindings`, keyed by T3 ordinal. Each value can contain `fileIndex`
   (zero-based position among the repeated `--file` arguments) and the
   verified `driverKind` if needed. For Codex also set `itemId` to one
   matching completed item as described below. For Claude Code pass
   the main transcript, including messages with only tool or thinking
   blocks and server search results. Check `pending_requests` for an
   unsettled last message. If `missing_compactions` is not zero, ask for
   permission to read the session's compaction log
   (`subagents/model-calls/calls.jsonl.record`). Check for
   `timeline.compaction_file_index`, pass the log as another `--file` and
   set `compactionFileIndex`. Without permission or an unambiguous match
   keep the gap. For Antigravity use the native conversation's transcript
   with matching planner tool IDs. For ACP without matching IDs, use
   `transcript_full.jsonl` and pass the authorized ACP server log as
   another `--file`. Check for `timeline.acp_log_index` and set
   `acpLogIndex` to that file's zero-based index. Check the
   T3 provider's own Antigravity data directory for `brain/` and `log/`.
   ART verifies response IDs using the T3 message step and the ACP send.
   Use one distinct send per launch. If native tool matches contradict
   the receipt, stop and verify the selection. A changed diagnostic
   requires a fresh preview. Alternatively, supply
   independently verified `steps` with native `position` and `created_at_ms` pairs.
   Check that every mapped message step belongs to the same user input
   as the tool matches, explicit steps or ACP responses. Recheck prior
   steps in a fuller transcript. A repeated response ID or a previously
   unseen user input can invalidate the selection. A session ID or
   message alone selects no requests. Withhold `fileIndex` if a
   source cannot be verified. Never copy amounts from T3 usage totals.
   Omit the file for queued, starting, preparing and rolled-back launches.
   Preserve the interval if every launch is missing on a previously
   verified thread. Revisit that interval when native evidence arrives.
4. Use the latest header as `view` and include that page in `pages`.
   This example returns only the private input for the CLI. Do not print
   the returned string. Use it as stdin for both preview and write.

```js
function taskProof(view, pages, artRun, first, last, bindings, previous) {
  const { threadId, activeRunId, runCount } = view.thread
  if (!threadId || !Number.isSafeInteger(runCount) || last > runCount ||
      pages.some(p => p.thread.threadId !== threadId)) throw Error("Check thread")
  const items = [], recentRuns = []
  const all = new Map(), launches = new Map()
  const closed = new Set(["completed", "failed", "cancelled", "interrupted"])
  if (previous) {
    if (previous.run_id !== artRun || previous.fromOrdinal !== first || previous.toOrdinal > last ||
        previous.thread.threadId !== threadId || previous.thread.runCount > runCount)
      throw Error("Check checkpoint")
    for (const r of previous.recentRuns) {
      if (closed.has(r.status)) launches.set(r.ordinal, r)
    }
  }
  for (const r of view.recentRuns) {
    const old = launches.get(r.ordinal)
    if (old && (old.runId !== r.runId || old.providerInstanceId !== r.providerInstanceId ||
                old.status !== r.status)) throw Error("Conflicting launch")
    launches.set(r.ordinal, r)
  }
  for (const page of pages) {
    for (const row of page.items) {
      if (!row.runId || (row.visibility && row.visibility !== "local")) continue
      const { runId, type, itemId } = row
      if (!itemId?.startsWith("turn-item:provider:")) continue
      const old = all.get(itemId)
      if (old && (old.type !== type || old.runId !== runId)) throw Error("Conflicting item")
      all.set(itemId, { runId, type, itemId })
    }
  }
  for (const r of [...launches.values()].sort((a, b) => a.ordinal - b.ordinal)) {
    const { runId, ordinal, status, providerInstanceId } = r
    if (ordinal < first || ordinal > last) continue
    const { driverKind, fileIndex, itemId, steps, acpLogIndex, compactionFileIndex } = bindings.get(ordinal) ?? {}
    const driver = driverKind ?? providerInstanceId
    recentRuns.push({ runId, ordinal, status, providerInstanceId, driverKind, fileIndex, steps, acpLogIndex, compactionFileIndex })
    if (fileIndex === undefined) continue
    const rows = [...all.values()].filter(i => i.runId === runId &&
      i.itemId.startsWith("turn-item:provider:" + driver + ":native-item:"))
    if (driver === "codex") {
      const selected = rows.find(i => i.itemId === itemId)
      if (!selected) throw Error("Check the completed Codex item")
      items.push(selected)
    } else {
      items.push(...rows)
    }
  }
  return JSON.stringify({
    schema_version: 5, run_id: artRun, thread: { threadId, activeRunId, runCount },
    fromOrdinal: first, toOrdinal: last, recentRuns, items
  })
}
```

For example, for Codex, Claude Code and a return to Codex, pass three
ART Runs in order. If the Codex turns use one native file, both can
reference its index. Check the requested scope and the ordered `turns`
array before appending. With `--json`, handle the preview privately.

```sh
art --json --repo "$repo" --data-repo "$data" ingest t3 \
  --run "$cx" --run "$cc" --run "$resumed" \
  --file "$session" --file "$transcript" --evidence-file -
```

Repeat with identical input and `--expect-selection "$selection"`.
Use `--year-month` once for a common month or once per Run, in order.
The preview and commit check all proposed segments together against the
stored history before writing. If two Codex logs cover the same thread,
check that shared response IDs and usage fields agree, including
missing fields, even within one Run. A matching shorter prefix can
replay. A measured owner change ends the earlier segment. A later
turn cannot return to that Run across the boundary. A commit is atomic for one
Run. Re-preview and replay the full interval after an interruption.
Report `missing_t3_turn`, `partial_t3_turn`, any remaining tail and
observed usage. A matched subset is a lower bound. If this capability
is absent, preserve the gaps and report the installed version.

#### Long T3 threads

The agent can collect on an authorized task without asking the user to
record each switch. At task start, note the first ordinal. Recheck on
handoff, periodically while working and at the end. With a 50-Run
window, a practical interval is 25 new launches. There is no background
listener.

Prefer small, overlapping imports. For example, on one continuous task,
collect 1–35 and then 31–60. Reuse the original ART Run for a continuing
segment. Recheck any previously running tail. Use the report after each
write. A launch in both batches counts once. When another task intervenes,
give it its own interval. A measured launch for that task explains a hole
between two imports, never a hole inside an explicitly requested interval.

For a batch yet to be written, keep the parsed result of `taskProof`
privately in memory as `previous`. Pass it as the last argument on the
next call, include it in `pages` for its local items and retain the
verified bindings for the whole requested range. Use only checkpoints
from the same task, starting Run and thread. The example carries forward closed
launches only. It checks overlaps against the fresh header and rebuilds
file indexes from the current bindings. Discard raw activity pages and
file contents. If launch headers were lost, include the missing ordinals
in the requested range. Report the gap until evidence is available.

### Collect a delegated Claude Code thread

Check for `timeline.delegation = "own_run_with_parent"`. If it is absent,
preserve the gap. Register the child with `run start --parent "$parent"`,
runtime `anthropic/claude-code` and its actual role, such as `review`.
Then build `taskProof` from the delegated thread and add this object to the
result:

```js
delegation: { delegationId, parentThreadId, childThreadId: threadId }
```

Use the issuing thread's delegation receipt. Copy its `taskId` as
`delegationId` and check its `childThreadId` and the issuing thread against
the child's `threadId` and `parentThreadId`. Copy every T3 identifier
unchanged, including `%` escapes. Never infer a relation from the thread
name, a model or matching amounts. If evidence is missing, leave the work
out and report the gap.

Check `delegated`, `pending_requests`, `compactions` and `missing_compactions`
in the preview. Verify the same `request_set_sha256` and observed usage
after writing. The requests belong to the child Run. The parent must be
registered in the same dataset and published first or with the child.

### Collect a T3 Codex turn

For a T3 Code Desktop task with root runtime `openai/codex`, first
check for `guarded_import.turn_evidence.schema_version = 4` and the
advertised runtime or `compatible_numbered_records` range. Verify
sampling and Code Mode support separately. A new task needs the ordinary
authorized ART Run with its own task ID, host and runtime. Use the
returned ART Run ID as `$run`. A single ART Run can span more than one
T3 Run in that thread. Only select work belonging to the task.

1. In T3 use `t3_thread_read` on the verified thread. Ask for
   `view: "messages"` and `maxCharsPerItem: 1`. Set `runLimit` and
   `limit` to include the intended Run and item. Use `view: "activity"`
   if you need a command or dynamic tool. Work in memory. Do not save
   the response or print its contents.
2. Match one entry in `recentRuns` and one completed local item in
   `items` by the exact same `runId`. For the current task check
   `thread.activeRunId`. For a past Run verify its ID independently.
   Do not choose by proximity or assume the most recent Run belongs
   to this task. Use an `assistant_message`, `command_execution` or
   `dynamic_tool` with a `turn-item:provider:codex:native-item:` ID.
   A fabricated or inherited item cannot establish a turn.
3. Project the minimum input. This JavaScript example takes the
   structured T3 result as `view`. Supply the observed IDs unchanged.
   Keep the returned JSON private.

```js
function turnProof(view, artRun, hostRun, itemId) {
  const { threadId, activeRunId } = view.thread
  const runs = view.recentRuns.filter(r => r.runId === hostRun)
  const items = view.items.filter(i => i.runId === hostRun && i.itemId === itemId)
  if (runs.length !== 1 || items.length !== 1) throw Error("Ambiguous selection")
  const { runId, ordinal, providerInstanceId, status } = runs[0]
  const { type, visibility } = items[0]
  if (visibility != null && visibility !== "local") throw Error("Nonlocal item")
  return JSON.stringify({
    schema_version: 4, run_id: artRun, thread: { threadId, activeRunId },
    run: { runId, ordinal, providerInstanceId, status },
    item: { runId, type, itemId, visibility }
  })
}
```

4. Verify the original authorized `$log` by its `session_meta` header.
   For a current root, check `id` and `session_id` against the observed
   Codex thread and session. The two must agree. The T3 thread ID is
   separate. A path or an environment variable alone proves no bounds.
5. Feed the same private UTF-8 input to both commands on stdin
   (8192 bytes maximum). Alternatively pass its private local path in
   place of `-`. Omit ordinal bounds. For an earlier month include
   `--year-month` twice.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect codex \
  --run "$run" --harness t3tools/t3code/desktop --runtime openai/codex \
  --file "$log" --evidence-file -
# Only after checking the preview and confirming authorization to write
art --json --repo "$repo" --data-repo "$data" ingest codex \
  --run "$run" --runtime openai/codex --file "$log" \
  --evidence-file - --expect-selection "$selection"
```

Check `binding.basis` for `t3_native_item_and_turn`, the inclusive
`binding.codex_turn` bounds, `binding.observed_usage`, tool results,
gaps and redaction. Use the local selection from that exact preview.
If a match is missing, wait for the completed item and its usage
to persist or leave a gap. Never guess an ID or supply token amounts.

After an earlier disconnect, retry the single-turn or timeline preview
with the full authorized file. A separate root must have started and
closed between the interruption and your target. If ART still reports
`unverified_codex_turn`, keep the gap. Never trim the prefix, renumber
records or insert a terminal event to make a selection pass.

For `failed`, `interrupted` or `cancelled`, check for
`turn_evidence.interrupted_prefix`. Keep the verified usage and report
an open tail even when the source contains `turn_aborted`.
For `running` select a completed item after a usage row. Expect
`active_prefix: true` and a projected `uncollected_tail` gap.
Do not finalize that prefix or add the projected gap to the end by
hand. Once T3 reports `completed`, obtain fresh metadata for the same
host Run, repeat the preview and import with its new selection. This
can be done on a later authorized turn, even after the ART Run ends.
A missing compaction measurement leaves its own gap. Use the task
report for deduplicated usage. Never sum successive previews.

### Other hosted launches

For other `bounded_requests` imports, use an independent, private
launch observation supplied by the operator. For Antigravity tools or
pending requests, require version 2 in `guarded_import.launch_versions`.
Verify the host thread, provider instance and native session separately.
For a child require the observed delegation and both endpoints.
Never construct a launch record
by guessing from a log, chosen model or filename. Keep the evidence file
and the selection out of Git and public receipts.

Check the private launch schema version and selected `run_id`,
`harness_id`, `runtime_id`, `instance_id`, `agent_ref`, `host_thread_id`,
`session_id`, inclusive `from` and `to`, and the ordered `requests` array.
For Codex check `thread_id` and each request's `position` and `response_id`.
For Antigravity check `position` and `created_at_ms`. A host child needs
`delegation` with `delegation_id`, `parent_host_thread_id` and
`child_host_thread_id`. A native Codex child needs `native_delegation`
with `delegation_id`, `parent_thread_id` and `child_thread_id` instead.
The root has neither. Do not add usage or free text.

For a child file with copied parent history, require
`guarded_import.native_child_history.schema_version = 1`. Verify the
parent's launch record separately. Match the first header's
`forked_from_id`, `parent_thread_id` and `session_id` to the second
header's root `id`. Keep both headers. The first selectable child
position is `subagent_history_start_ordinal`, inclusive. Supply only
the child's selected request witnesses at their original ordinals.
Pass the same child reference, bounds and complete file on preview
and import. Compare `binding.members`, `binding.observed_usage` and
`binding.native_tools` with the independent checks. Keep unresolved
compactions as gaps. Stop if any ownership or boundary check fails.

For a mixed Codex range require `guarded_import.native_tools` to be
`scoped_attempts`. For copies also seen by a direct reader, check
`guarded_import.desktop_call` for `codex-desktop-tools-1`. Re-preview
and reimport older T3 selections in their original Runs to add the
digest for moved calls. Within one provider instance, session and thread,
check that each digest refers to one native attempt. Keep the verified
bounds. A call may start before the first usage row. Include only requests
in the launch list. Compare `binding.native_tools` with the expected
initiations. Inspect pending, unknown and conflicting results separately.
Re-preview the same range when an output arrives later, even after a
partial end. Never infer a response link or success from nearby text.

For a Codex revert, require version 3 in the advertised list and verify
the runtime against `guarded_import.history_versions`.
Use it only with a separately verified new `history.rollout_id`.
Compare `history.base` to the native header's `history_base`, including
the predecessor log in `thread_id` and both exclusive positions.
Keep the original session and native thread. Select only explicit
responses after the suffix header. Do not read the predecessor without
separate authorization. If the boundary is uncertain, leave the gap.

For a version 2 planner snapshot with changed usage, review
`binding.usage_observations`. Keep the same step, model and timestamp.
Never add an amount manually. Omit `usage_revision` unless the source
provides an explicit correction and sequence. In that case check its
`replaces` target against `native` or the exact prior observation ID.
Ordinary conflicting readings should remain visible.

1. Run `ingest inspect` with the T3 harness, exact runtime, explicit
   file, inclusive ordinal or step bounds and `--evidence-file`. For a
   child pass its `--agent-ref`. Check `binding`, request identities,
   redaction, requested range and any pending records.
2. Only for an authorized write, repeat the same Run, engine, evidence,
   subject and range with `ingest codex` or `ingest antigravity`. For a
   version 1 planner response require an explicit terminal status and
   no tools. For verified version 2 Antigravity launches, review the
   observed tool slots and unresolved results. Require independent proof
   before enabling `ordered_tool_results`. Omit
   `--harness` and supply the local `--expect-selection` from that preview.
3. If the selection changed, review a fresh preview. If evidence is
   missing, a group is unsupported or another meter overlaps, stop the
   import and retain the gap. Never shorten a group to make it pass.

For evidence validation failures (exit 2), check the JSON `code` or the
localized hint. On `stale_selection`, repeat the preview. On identity,
position or range mismatch, recheck the independent observation. On
`unsupported_hosted_tools` or `conflicting_host_claim`, keep the gap until
the range or ownership can be verified and supported. Never copy native
IDs or private evidence into a public report.

### Independent evidence

Check `ingest evidence --help` on the installed build. Confirm the target
and permission to read each separate export. Keep it outside the data
repository. Verify a complete inventory against the closed T3 Run, or
match an OpenAI response receipt by instance, session, thread and response.
Only an upstream correction can name a previous inventory with
`supersedes`. Verify both inventories cover the same closed Run and
the replacement has its own ID. Do not retire a list just to match a count.
For Gemini, require a separate verified join from the Antigravity instance,
session and planner step to the provider's response ID. Supply only
`binding` and the matching `responseId` and `modelVersion` in `response`
for `source: gemini_generate_content`. Omit this observation if all you
have is the planner label.
For an attempt already observed in a guarded Codex file, use
`attempt_id: "native"` for a matching result, without a response ID.
A separate retry requires an explicit predecessor. For builds supporting
outcomes, use `codex_tool` with the original
thread, call ID and attempt ID. Omit an unverified request link. Reuse
the attempt ID for late results. An ordinal alone is insufficient.
Use `request_retry` or a tool's `previous_attempt_id` only with evidence
of the predecessor. Keep Run redos in `sync links`. Omit full responses,
message text and account details.
Never derive a list from the selected rows or type in a missing counter.

```sh
art --json --repo "$repo" --data-repo "$data" ingest evidence \
  --run "$run" --evidence-file "$export"
```

Check `dry_run`, `observation`, `projected_run.request_coverage`,
`projected_run.outcomes` when supported, `provider_conflicts` and
`usage_conflicts` before writing. An inventory can arrive before the
requests. A receipt must wait for its bound request.
For an authorized write repeat the command with the exact
`--expect-selection "$selection"` from this preview. A stale selection
needs a fresh preview. Validate and re-read the reports. Do not publish
the file or the selection token.

## Fixed members

Use `report task TASK_ID --members --json` to inspect the storage Run,
original key, executor, observed phase and task assignment. Add
`--include-task OTHER_ID` to deduplicate a union. Report pooled work
separately for individual items. A shared member is already included in
each recipient. Never split a counter by the number of tasks.

With independent evidence use `ingest evidence` on the storing Run.
Keep the private v1 observation of source `member_change` outside the
data repository. Copy the exact `record_id` and the current cursor of
each affected axis into each edit. Check the new assignments, delegation
endpoints, cost and links in the preview. Use `--expect-selection` only
for that exact input. Stop on conflicting successors. Recheck the original
evidence before considering a replacement. Never reopen the Run, copy
requests or edit a published file in place.

Before publishing, review the full file list, affected tasks and dependent
Runs in `publish --dry-run`. Obtain permission for everything included.
Confirm the approved `member_scope.selection` with `--expect-scope`.
If a dependency is absent, report it and keep the changes local until
the dependency is available.

## Work results

Use the same two-step evidence command
and a private v1 export. Verify the **storing** Run and item in
`report task TASK_ID --members`. For `source: work_result`, specify
`dataset`, `task_id`, a unique `evidence_id`, a fixed `output_id`,
`occurred_at_ms`, sorted unique `records` and one `claim`. Keep the
original record set fixed. Use a separate receipt for each fact.

- For `delivery` or `adoption`, record only the confirmed status.
- A `handoff` needs the receiving Run and record in `next`. It leaves
  the worktree's active Run unchanged.
- For `acceptance`, verify the `reviewer` Run and record, the verdict
  and any explicit independence attestation. Set `occurred_at_ms` to
  the time the verdict was reached. A reviewer's recheck after starting
  a repair of the item is a self-check. It cannot prove an independent
  pass. Check repair links to individual requests even on a shared
  Run. A verified native child, T3 delegate or root can remain the same
  executor after a partial registration or label withdrawal.
  Check that the reviewer and all contributors have known
  labels before counting an independent pass. A merge cannot supply a
  verdict.

Review `before`, `after` and `publication` under `projected_run` before
confirming. Compare agents and gaps under `member_work.analysis` afterwards.
Check both ends of each reference before approving the full scope.
Keep review text, raw responses and private IDs out of shared files.
Use provider estimates separately from either hypothetical scenario.
Reproduce historical comparisons from the original data and decisions.

## Inspect before writing

1. Get permission to read the selected session and file. Verify the starting
   position of the work item independently; it often lies before `run start`.
   Keep the original file intact. Even a bounded preview can read earlier
   records, to establish context and a cumulative baseline.
2. Run the `art --json ingest inspect` command of the source page. Require exit
   `0`, `ok: true`, `dry_run: true`, no `redaction_violations` and a matching
   `identity.source`. Compare `range.requested` with the first and last
   positions observed. Check missing times, pending counts and incomplete tails.
   Leave `--finalize` off while the source is still being written.
3. Check `identity.observed_models` against the session. Different spellings can
   resolve to one `canonical_id`, and unknown free text is withheld. The request
   counts of the rows plus `identity.unattributed_requests` must add up to
   `requests`. Claude Code session events count turns instead, in fields named
   `turn_usage_records`. Never pick the model of a commit by frequency. If
   `identity.harness_version` is null, read `version_reason`.
4. A successful preview proves neither that the range belongs to the work item
   nor that coverage is complete. An empty selection may have missed a request or
   left it pending: check the boundary and the pending evidence again. For a
   preview-only request, stop here.
5. For authorized collection, [start or resume](../SKILL.md#start-or-resume) and
   verify `art --json run status` before you write. If the source grew, preview
   the final selection again. Import with the same reader, file, session,
   execution ID, bounds and finalization options. For a direct import
   that uses the active destination, add `--expect-run "$run"` to the
   write command only. Use the [older writer procedure](../SKILL.md#record-and-verify)
   if its help lacks the flag. Keep explicit `--run` for T3, Copilot,
   verified process metering and saved Runs.

After the import, verify the returned `run_id`, `events_written` and
`events_skipped_duplicate`. Repeating the same import adds no events, even from a
moved or copied log or under another producer.

On a retry or a later import, keep the same range, execution ID and finalization
options. Never widen or drop the bounds of a shared session: without this Run's
upper bound, a range also selects the requests of the next Run, whose own import
then fails with `record_owned_by_other_run`. That error means that a record
already belongs to another Run. Do not import it twice, and stop on any conflict.

## Transfer control or register missed work

Check the installed subcommand help, data-repository pin and writer versions
before using this procedure. Check the task, worktree, exact Run, storage
month and both upstream sessions. Never assume release from inactivity, a
model change or the host thread. Keep a verified continuation in place.
Keep the initial role. Bind individual review, repair and verification
members only with the corresponding evidence. Parallel work belongs in
separate worktrees. Reserve parent links for actual delegation.

1. Keep a private JSON receipt with `schema_version: 1`, a unique
   `evidence_id`, `dataset`, `task_id`, `source` and `target`. The target
   carries a stable provider-qualified `session_id`, exact `harness_id`,
   `harness_version` (or `unknown`), initial `role` and optionally
   `runtime` with `runtime_id` and any known `runtime_version`.
2. For a confirmed release use `run handoff --evidence-file FILE`.
   The source names `run_id`, `year_month`, `session_id` and
   `released: true`. Add `range` with inclusive `first` and `last`
   only when proven. An unreadable native source can leave the range
   pending. Never widen access to obtain it. If the old executor is
   still working, stop.
3. For missed work without an earlier ID use
   `run backfill --evidence-file FILE --file SOURCE.jsonl`. The source
   specifies one-based inclusive `first` and `last` lines, and `sha256`
   of exactly those bytes including line endings. Verify the session
   identity in the selected JSON objects. Omit unsupported
   `work_started_at_ms`, `work_ended_at_ms`, `base_oid` and `output_oid`.
   Full local commit IDs are required. An output also requires a
   `commit_created` row with matching `oid`, `session_id` and `task_id`.
   Use `run restore` for a verified original identity.
4. Give both commands explicit `--repo`, `--data-repo` and `--json`.
   Check the preview, then repeat with `--expect-selection` and its
   `selection`. Keep the receipt private and unchanged. An interrupted
   handoff reports `handoff_pending` and `resume_selection` in
   `run status`. Repeat the original operation with that selection.
   Verify the successor ID before using its pointer.
5. Use explicit Run IDs and months to collect and close old or
   retrospective Runs. Registration itself adds no usage. Keep late
   results with the initiating Run. For backfills present the same JSONL
   lines at their original positions and only narrow the adapter selection.
   Check that the adapter selects exactly the registered native session.
   For shared Copilot exports pass its `gen_ai.conversation.id` to `--session`.
   For Antigravity verify the conversation directory or supply the same ID
   as `--source-anchor` for a copy outside the native layout. If the session
   is missing, ambiguous or different, stop and verify the original source.
   Check `timing.backfill_coverage.unverified_records` before
   attributing all measured usage to the historical interval.
   Check registration and observation times separately in `report runs`.
   Count each direct request once, including an individual Claude transcript
   request. A metadata update or a summary adds no request. A native Codex
   meter request without a timestamp counts as observed. Leave its timing
   unknown and report any gaps.
   Do not infer effort or delivery from an administrative interval.

## Finish once

Check `art --json run status` in the original worktree again. The destination,
month, Run ID and start time must match the saved values, and `task_ids` must
hold every work item of the Run. Link a missing one with
`run link-task --expect-run "$run" --task "$task"` first.
If the pointer is missing, unreadable or different, **do not end the Run**.
Use the [older writer procedure](../SKILL.md#record-and-verify) if a command
lacks `--expect-run`. If a receipt is missing, [check the saved records](reconciliation.md#recover-a-lost-receipt).

If `art run --help` lists `readiness`, check the Run first. This writes nothing
and exits `0` whatever the answer is:

```sh
art --json run readiness
```

- `run_id`: it must equal `$run`. The check reserves nothing, so keep
  `--expect-run "$run"` on the end.
- `can_end: false`: resolve the `blockers` that prevent the `end`.
- `coverage.measurement.state`: `unmeasured` means unknown usage, never zero.
  Import the log, or declare the gap. `measured` with an exact `0` is a real
  zero, and `covered_by_ancestor` needs no import of its own.
- `needs_confirmation`: establish each point yourself. ART cannot know whether
  all of the work was imported.
- `suggested_declaration`: use it if it agrees with what you know, and add
  `--require-ready` to the end. ART then checks again under its lock and
  refuses to hide a known gap (`run_not_ready`, nothing written).

After the end, compare `declaration` in the receipt with what you meant to
record. With `source: "existing"` the Run had already ended and your arguments
were not saved. `coverage` is the measurement now, not the declaration.

Set `$status` to the actual outcome: `succeeded`, `failed`, `cancelled`,
`aborted` or `incomplete`. Then choose **one** row:

| Situation | Arguments after `art --json run end --expect-run "$run" --status "$status"` |
| --- | --- |
| Coverage is confirmed | `--completeness complete` |
| Only the request that ran a regular import, or the open turn of a cloud session, is still pending | `--completeness partial --gap-reason uncollected_tail` |
| A direct Codex Desktop or guarded tool attempt is pending, unknown or disputed | `--completeness partial --gap-reason unresolved_tool_results` |
| The confirmed import ranges have only unpublished tools pending | `--completeness partial --gap-reason pending_tool_result` |
| An import still lacks model responses, or a range is stale or unconfirmed | `--completeness partial --gap-reason missing_response_records` |
| No reader supports the export | `--completeness partial --gap-reason unsupported_harness_adapter` |
| Another known gap | `--completeness partial` with a specific code, such as `missing_usage` or `uncertain_run_boundary` |
| Coverage cannot be assessed | `--completeness unknown` with a reason |

Combine simultaneous gaps in one comma-separated `--gap-reason`.
Check `run end --help` on the installed release. Upgrade report readers,
validators and the data repository's pin before sharing a scoped
`run_ended.tool_gaps`. Reimport late results against the original attempt
in its owning Run. Preserve the first end declaration. A tool status
alone cannot prove or disprove model usage.

Always pass `--completeness`. The default is `complete`, even when no usage was
imported. Leave unknown counts and costs `null`. For an unsupported export, keep
the Run and any real commit links.

### Pending records of a Claude Code Run

A Run that imports its own session always leaves something in flight: the
request that runs the import or, in a cloud session, the whole open turn. ART
compares the end with the imports recorded in the same worktree:

- It refuses `complete` while a recorded import still reports pending records.
- It accepts `uncollected_tail` only if something is pending, every imported
  file and range last reported either nothing pending or
  `pending_tail_only: true`, and each was read at the current content of its
  file. If ART says that a range is unconfirmed,
  import it again.

After the end, you can still collect the range as
[saved-run recovery](reconciliation.md#recover-a-saved-run) describes. The
declared gap stays.

### Defer the end

If something runs after the session stops, such as a session-end hook or the
next session in the repository, defer the end instead of declaring a gap. The
Run must hold only Claude Code transcript imports from this worktree:

```sh
art --json run defer --expect-run "$run" --status "$status"
```

This closes every imported range at that moment, records it and releases the
pointer. Once the session has stopped writing, finish from any worktree of the
same repository:

```sh
art --json run finalize --run "$run"
```

This imports each range again with `--finalize`, and ends the Run as `complete`
when nothing stays pending or lacks a terminal record. It does not publish.

- `finalize_unstable`: retry once the session has stopped writing.
- `finalize_incomplete`: retry later, or add `--allow-partial` to end the Run as
  `partial`. Current writers add `missing_tool_result` for unresolved tools
  and `missing_response_records` for missing requests or unread ranges.

Do not import into a deferred Run or end it as complete with `art run end`; ART
refuses both. `art run deferred` lists the Runs that still wait.

### After the end

Verify that `art --json run status` shows `active: null`. If it does not, inspect
the record before you act. [Validate and report](reconciliation.md) even for a
Run without commits.
