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

## Check a workflow offline

Run the ordinary JSON capability query first. With
`workflow_schema_version: 1`, narrow it to the operation and, if known,
the actual native engine version. For T3 always specify the runtime
when comparing versions.

```sh
art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex --workflow inherited-history
art --json ingest capabilities --harness t3tools/t3code/desktop --runtime openai/codex --workflow incremental-replay --native-version 0.180.0
art --json ingest capabilities --harness anthropic/claude-code/desktop --workflow defer
```

Match `sources[].source`, then a single row of its `workflows` by
`workflow`, `via` and the applicable `schema_version`. Read that row's
`requires` and `limits`. Omit `--json` for an explanation in the display
language. A null `native_version_match` means no comparison was made.
Never treat `first_observed` as a guarantee that a file exists.

- For `requires_evidence`, independently verify the specified evidence.
  For `check_input`, check the records in the actual source. Both need
  authorization and a matching preview before a write.
- For `preview_only`, use only the authorized native
  `ingest inspect <preview_adapter>` preview. It cannot establish a hosted
  binding. For `unsupported` or `native_version_match: false`, stop on
  that route.
- Treat `undeclared`, missing rows and unknown schema versions or statuses
  as unknown. On an older binary, rely only on an explicit declaration
  for the same operation. ART 0.12.1 reports T3 Codex reader support
  without declaring inherited history. Retain the gap.

Check `native-child` for an engine's own child. For a Codex child with
copied history, also require `inherited-history` and the [v1 guarded
launch fields](#other-hosted-launches). Check `host-delegation` for the
child engine on a distinct T3 thread. A [delegated Claude Code thread](#collect-a-delegated-claude-code-thread)
requires timeline v5, a delegation receipt and a separate Run with
`--parent`. A native Claude subagent file alone allows only a preview
in T3. Check `engine-switch` for each segment on the same thread.
Preserve the exact `threadId` and `runId`, including the host's encoding.
Never select a `thread:delegated-task:` thread as an independent root.
Direct Codex CLI output cannot prove a native child relationship.
For a direct Claude fork or continuation, use `--since-ms` to start at
the new session's first prompt. Check that the range excludes copied
requests even if they carry the new session ID.

For a [MiniMax Code fork](sources/minimax_code_session_jsonl.md), rely on
stable IDs for replay only within the same Run. For a separate Run, verify
its own range by request creation time. Skip the import and keep the gap
if the range might include inherited records.

Query `compaction` separately from the main file. For Claude in T3,
check for `timeline.compaction_file_index = "enclosed_answered_calls"`
before adding a separately authorized log to the timeline. For Copilot
OTel, inspect the whole file and select one complete session for import.
Compactions count as ordinary `chat` spans and cannot be isolated.

Check `incremental-replay` before collecting another batch. For Codex CLI
work collected with the process meter, require the `process_meter` v1 row
and matching version. Reuse the Run, launch and `--primary-source`.
Never fall back to the `direct` row for the same work.
Before another executor takes over, check [`defer`](#defer-the-end)
independently. The active Run must link at least one work item and
contain only bound direct Claude transcript imports.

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

Use the same procedure for a single Codex turn. Check
`sources[].timeline.schema_version = 5` and
`sources[].timeline.pages.schema_version = 1` on **each** engine. If
the second field is absent, the installed CLI cannot plan from pages.
Use an existing, independently verified v5 projection with
`ingest t3 --evidence-file -` and its original `--file` order, or an
existing v4 Codex projection with the guarded commands below. Otherwise
keep the gap and report the version. Do not assemble evidence by hand,
guess missing fields or run conversion code from an older Skill.

1. **Choose the interval.** Verify one work item and one continuous
   interval on one thread. Record the inclusive first and last T3
   ordinals, including missing turns. Never include a nearby task to fill
   a gap. Never select a `thread:delegated-task:` thread as an independent
   root. Use [a separate Claude Code Run](#collect-a-delegated-claude-code-thread)
   or [verified launch evidence](#other-hosted-launches) for Codex and
   Antigravity delegates. Leave a gap when the relation is unverified.
2. **Read the host in memory.** On the verified thread use
   `t3_thread_read` with `view: "activity"`, `runLimit: 50`, `limit: 100`
   and `maxCharsPerItem: 1`. Follow `beforePosition: earlierPosition` for
   older items. Copy IDs exactly, including any `%` escapes.
   Keep only the fields below. Discard the original pages,
   text, command arguments, paths and usage totals.
3. **Name the authorized files.** Pass one `--source NAME PATH` per file.
   Use a short local name consisting of letters, digits, underscores or
   hyphens. Reuse the name when a file covers several turns. Only these
   arguments grant file access. A missing source needs no argument.
4. **Send one private UTF-8 JSON object on stdin** (at most 8 MiB).
   Start with the [synthetic pages](examples/t3-pages.json). Set
   `schema_version` to 1, `fromOrdinal` and `toOrdinal` to the checked
   bounds (at most 10,000 turns), and supply `pages` and `bindings`.

| Input | Keep |
| --- | --- |
| Each page, freshest first | `thread` with `threadId`, `runCount` and `activeRunId` (null when idle). Use consistent snapshots. |
| `recentRuns` on the page | `ordinal`, `runId`, `providerInstanceId`, `status`. Include unmeasured launches. The planner checks overlaps. |
| `items` on the page | `runId`, `itemId`, `type` and `visibility` when present. Only local provider items can match. |
| Each binding | One `ordinal`, the authorized `source` name, and the verified `driverKind` for a named provider instance. If independently known, include the native `sessionId` to check against the file. |

Use only the verified driver (`codex`, `claudeAgent` or `antigravity`).
Neither the model nor the current thread settings establish a past launch.
Omit the binding for a missing launch. Withhold the source for an
unverified, queued, starting, preparing or rolled-back launch. A binding
can supply just the driver of an unmeasured named instance. For
segmentation ART can reuse a verified driver for the same instance in
this input. It leaves launches without a source unmeasured.

Refresh inconsistent pages. Check each page's active launch, run count
and local launch IDs. Copies of a provider item must agree on its type,
launch assignment and whether it is local. Keep the original visibility
and launch ID even when another page would give a usable match.

- **Codex** needs one [completed item](#collect-a-t3-codex-turn) per
  measured launch. Set the binding's `itemId` to its exact T3 item ID.
- **Claude Code** needs the main transcript. Include all matching
  blocks, including tool-only and thinking messages and server search
  results. Check `pending_requests` for unsettled messages. If
  `missing_compactions` is nonzero, seek separate permission for
  `subagents/model-calls/calls.jsonl.record`. Check for
  `timeline.compaction_file_index`, pass the authorized log as a
  second named source and set `compactionLog` to that name in the
  binding. Keep the gap if permission or an unambiguous match is missing.
- **Antigravity** needs a transcript with matching planner tool IDs.
  For ACP without matching IDs check `timeline.acp_log_index`. Supply
  `transcript_full.jsonl` plus the authorized ACP server log as a second
  named source. Set `acpLog` to that name. Alternatively use independently
  verified `steps` with `position` and `created_at_ms` pairs. Check
  [message steps and input intervals](sources/antigravity_transcript.md).
  A session or message alone cannot select a request. Two instances
  cannot claim the same conversation step. Check the native source and
  response IDs if the planner rejects an explicit step.

#### Review the plan and preview

Try the packaged synthetic example from this references directory.
It needs no ART Run, Git checkout or data repository.

```sh
art --json ingest t3 --pages --plan --source cx examples/t3-codex.jsonl < examples/t3-pages.json
```

Expect one Codex segment at ordinal 2, no gaps and no selection.
For real work send the private input directly on stdin each time.
For Codex, Claude Code and a return to Codex using the first file again,
bind the three ordinals to `cx`, `cc` and `cx` respectively.

```sh
art --json ingest t3 --pages --plan --source cx "$session" --source cc "$transcript"
```

Review `required_runs`, `segments` and `gaps`. The plan checks the supplied
sources before registration. It cannot see earlier imports. Obtain one
authorized ART Run per segment for the same work item. Preserve existing
Run IDs and months, including across gap repairs. A change of engine,
provider instance or native session starts another Run. A model change
alone in the same session does not. A missing ordinal or unverified
intermediate source can hide a restart. If the previous executor released
control, [hand off the worktree](#transfer-control-or-register-missed-work).

```sh
art --json --repo "$repo" --data-repo "$data" ingest t3 --pages \
  --run "$cx" --run "$cc" --run "$resumed" \
  --source cx "$session" --source cc "$transcript"
```

Use `--year-month` once for a common month or once per Run in order.
This preview checks stored owners and can preserve more segments than
the initial plan. Review `turns` in order. Check every Run ID, native
range, request count, tool outcome, observed usage and gap. A matched
subset gives a lower bound. On a conflict check the indicated ordinal
and refresh the evidence. Shared Codex snapshots must agree on response
IDs and usage, including missing fields. A matching shorter prefix can
replay. Never move a measured turn to another Run.

Only after review and authorization, repeat the preview with the same
input, sources and targets and add `--expect-selection "$selection"`.
Commit is atomic per Run. Re-preview the entire interval after an
interruption. Read the task report after the write. Report
`missing_t3_turn`, `partial_t3_turn` and any uncollected tail.

#### Long T3 threads

Paging activity does not extend the recent Run list. Check the first
ordinal at task start, on handoff, periodically and at the end. With
a 50-Run window, a practical interval is 25 new launches. There is no
background listener.

Prefer small overlapping imports, for example 1–35 and then 31–60 on
one continuous task. Reuse the original Run for a continuing segment.
Refresh a previously running tail. A launch in both batches counts once.
Keep only minimal headers and item references in memory for pending
batches. Supply the fresh page first. The planner can recover closed
launches from older pages of this task. Refresh inconsistent overlaps.
If headers are lost, retain their ordinals as gaps. An entirely missing
interval requires a Run already verified on that thread. Another task
can explain a gap between imports but cannot fill an explicitly selected
interval.

#### Resume a long collection

1. Ask which task, sources, Runs and inclusive bounds the owner has
   authorized. Query `ingest capabilities --workflow checkpoint` with the
   actual harness and runtime. Verify the route and
   `sources[].checkpoint.schema_version = 1`. A `progress_only` route
   cannot prove a complete end. A different data clone, older CLI or missing
   journal cannot establish prior progress. Keep unresolved gaps visible.
2. In the original local data repository, look up the collection without
   opening any logs. Omit `--run` to list the dataset. Check the work
   items, month and owners before reading a file.

   ```sh
   art --json --repo "$repo" --data-repo "$data" run checkpoints --run "$run"
   ```

3. For a new checkpoint, use the same `--checkpoint FIRST LAST` on each
   preview and its authorized `--expect-selection` write. Use a target-bound
   `ingest inspect codex` and `ingest codex` for Desktop records. Give both
   explicit record ordinals. For T3 use `ingest t3` with pages or a v5
   timeline. For example, keep `--checkpoint 1 60` while selecting 1–35
   and then 31–60. Keep the host projection private. The plan alone
   cannot create progress. Keep the primary transcript for each owner.
   Bind a new Claude compaction or Antigravity ACP log only with explicit
   authorization and a fresh preview. Keep the same diagnostic file
   for a launch once bound, even if a later batch omits it.
   A separately verified child on the
   same T3 root uses its own delegation and selection. Its work cannot
   advance the root's launch range.
4. After an interruption, check that the previous writer has stopped.
   On `partial` or `unknown`, follow `verify_target`. Inspect the affected
   Run and `run checkpoints` first. A completed `steps.intent` can leave
   an interrupted batch even if the Run was read-only. Verify access
   and the original records. If `steps.records` is `unknown`, do not
   infer zero writes from absent totals or retry automatically.
   If `in_flight` is present, preview the batch again. If
   `sources[].checkpoint.verified_prefix_replay` is true, you may omit
   leading T3 segments whose Run prefixes ART verifies. Keep the same
   checkpoint bounds. Replay every remaining segment in order with the
   original range, owner and auxiliary bindings, including ended owners.
   Ended owners can refresh recorded launches only. Their end declarations
   stay intact. ART retains the diagnostic binding of a verified launch
   whose header expired.

   If the entire remaining batch has expired, check
   `sources[].checkpoint.resume_after_interruption`. Preview a legal
   window strictly after the batch with the same authorized bounds.
   Review `checkpoint_recovery.verified` and `checkpoint_recovery.deferred`
   before supplying the new `--expect-selection`. For example, after
   losing headers 1–10, preview 11–60 with `--checkpoint 1 60`.
   Check `run checkpoints` again after confirmation. Backfill any
   deferred ranges with the original owners and files when available.
   They remain unconfirmed and prevent a complete end.

   Check `unconfirmed` and the gaps on each confirmed interval. Replay a
   pending tool's selection after its result arrives. Recheck a running
   T3 turn after it closes, even if ordinary late ingestion already
   appended the records. A returned Code Mode poll needs no additional
   result once the script has finished. Never fill a missing launch from
   another task.
5. Only with renewed access to the same files, pass one
   `--checkpoint-source FILE` per native file to both `run readiness` and
   `run end --require-ready`. Confirm the actual work boundary. A changed
   prefix, inaccessible source, unsupported reader or unverified turn
   requires investigation. Check each closed Desktop turn for usage.
   For `checkpoint_run_changed`, recover the original committed records
   for all owners before retrying. For `checkpoint_unavailable`, check
   access and recover the matching local journal and owner index.
   Keep the earlier evidence and report
   any unresolved gap. Recovery grants no permission to publish.

### Collect a delegated Claude Code thread

Check for `timeline.delegation = "own_run_with_parent"`. If it is absent,
preserve the gap. Register the child with `run start --parent "$parent"`,
runtime `anthropic/claude-code` and its actual role, such as `review`.
Use the [page procedure](#collect-a-t3-task-across-engines) on the
delegated thread. Include a top-level `delegation` object with
`delegationId`, `parentThreadId` and `childThreadId` in the same stdin
input for planning, preview and confirmation.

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

Check `guarded_import.turn_evidence.schema_version = 4` and the supported
runtime or `compatible_numbered_records` range. Check sampling and Code
Mode separately. Verify the authorized original's `session_meta` against
the observed Codex session and thread. The two native IDs must agree.
The T3 thread ID is separate.

Use the [page procedure](#collect-a-t3-task-across-engines) with equal
first and last ordinals and a single ART Run. Verify the launch against
`thread.activeRunId` for current work or its independently known ID for
past work. Choose a completed local `assistant_message`,
`command_execution` or `dynamic_tool` with the same `runId` and a
`turn-item:provider:codex:native-item:` ID. A messages view can supply
the assistant item. Check `turns[0].codex_turn`, `observed_usage`,
`native_tools` and `gap_reasons`. If no anchor matches yet, wait for the
item and its usage to persist or leave a gap.

For a previously verified v4 projection on an older CLI, send that
same private input on stdin twice (8192 bytes maximum). Omit ordinal
bounds. Include `--year-month` on both commands for an earlier month.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect codex \
  --run "$run" --harness t3tools/t3code/desktop --runtime openai/codex \
  --file "$log" --evidence-file -
# Only after checking the preview and confirming authorization to write
art --json --repo "$repo" --data-repo "$data" ingest codex \
  --run "$run" --runtime openai/codex --file "$log" \
  --evidence-file - --expect-selection "$selection"
```

For this older route check `binding.basis = "t3_native_item_and_turn"`
and the same bounds, usage, tools and gaps under `binding`.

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

For Codex, a selected compaction marker with a response ID missing from
the whole file blocks a single-header launch v1 or a revert launch v3.
Wait for the response and preview again.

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
Confirm the approved top-level `selection` with `--expect-scope`.
When present, `member_scope.selection` has the same value.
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
2. Run the `art --json ingest inspect` command of the source page. For a
   standalone preview, omit `--data-repo`, `--repo`, `--run` and
   `--year-month`. Keep the file, session and range options. Require exit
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
   verify `art --json run status` before you write. For an ordinary file
   import, preview again with explicit `--data-repo`, `--repo`, `--run` and
   `--year-month`. Check the resulting Run-specific counts and keep the
   returned `selection` locally as `$selection` for this file. Repeat the same
   reader, file, session, execution ID, bounds and finalization options
   with `--expect-selection`.
6. For a direct import into the active Run, replace `--run "$run"` with
   `--expect-run "$run"` on the write command only. Keep `--expect-selection`.
   Use the [older writer procedure](../SKILL.md#record-and-verify) if the
   command lacks the Run guard. Keep explicit `--run` for saved Runs, T3,
   Copilot and verified process metering. Repeat any Copilot OTel `--session`
   on both commands. Hosted and metered imports retain their evidence steps.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect mcode \
  --run "$run" --year-month "$month" --file "$log" --since-ms "$start" --until-ms "$end"
art --json --repo "$repo" --data-repo "$data" ingest mcode \
  --expect-run "$run" --year-month "$month" --file "$log" --since-ms "$start" --until-ms "$end" \
  --expect-selection "$selection"
```

On `stale_selection`, review the new evidence and confirm permission
for any change. Never retry by removing the check. Out-of-range growth
can leave a selection intact. Late results for selected calls and changes
to a cumulative baseline can affect it. A standalone preview or a
`--located-stdin` result supplies no direct confirmation. If the pinned
CLI lacks this feature, report that limitation before relying on a preview.

After the import, verify the returned `selection`, `run_id`, `events_written` and
`events_skipped_duplicate`. Repeating the same import adds no events, even from a
moved or copied log or under another producer. A moved or copied log needs
a new preview because its path changed.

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
next session in the repository, defer the end instead of declaring a gap.
The Run must hold only bound Claude Code transcript imports from this
worktree. Verify that `art --json run status` lists at least one work item
in `task_ids`. If the list is empty, link the work item with
`art run link-task --expect-run "$run" --task "$task"` before deferring.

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
