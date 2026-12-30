# Verify a hosted launch

[Command reference](../cli-design.md)

Check the launch, native owner and selected range before confirming an import.

## Import a verified launch

When verifying an [ended T3 backfill](runs.md#verify-a-t3-backfill), add
`--receipts-only` to both commands below and inspect `binding.backfill`.
Each delegate requires a separate launch and reviewed source.

In this synthetic example, replace the values with independently
verified observations. Keep this local `--evidence-file` outside the data
repository. Unknown fields, private text fields or supplied usage are
rejected. The launch record grants no permission to read a log.

```json
{
  "schema_version": 1,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8s9",
  "harness_id": "t3tools/t3code/desktop",
  "runtime_id": "openai/codex",
  "instance_id": "provider-A",
  "agent_ref": "root",
  "host_thread_id": "host-A",
  "session_id": "session-A",
  "thread_id": "session-A",
  "from": 1,
  "to": 1,
  "requests": [{"position": 1, "response_id": "response-A"}]
}
```

- `from` and `to` are inclusive. Use an explicit Run, dataset and
  data repository for both commands. Supply the same `--year-month` on
  both when the Run is outside the current UTC month.
- Codex requires a numbered log, a matching session header, a native
  thread and an identified response at each selected request ordinal.
  Use the same native session and thread for a root. For a direct native
  child use its own thread, the common host thread and root session, and
  `native_delegation` with `delegation_id`, `parent_thread_id` and
  `child_thread_id`. The header must corroborate the native parent.
  If the child inherited a copy of the parent's history, check for
  `guarded_import.native_child_history`. Keep both headers in the
  [original file](../sources/codex_desktop_jsonl.md#inherited-native-child-history).
  Use version 1 and pass the same `--agent-ref child-1` on both commands
  for that child. Set `from` and `--from-ordinal` no earlier than the
  child's inclusive `subagent_history_start_ordinal`. List only its
  selected responses, using their original positions. Check
  `binding.members`, `binding.observed_usage`, `binding.native_tools`
  and the `codex_child_history` entry in `binding.outcome_observations`.
- For Antigravity set `runtime_id` to `google/antigravity`, omit
  `thread_id`, and use the verified conversation ID for `session_id`.
  Identify each planner response by `position` (step) and `created_at_ms`
  (Unix milliseconds), omitting `response_id`. Version 1 requires an
  explicit terminal status. Version 2 supports [pending tools and
  outcomes](evidence.md#request-outcomes-and-retries). In either version, a supplied
  `source` must be `MODEL`. A transcript
  copy needs the same verified `--source-anchor` in both commands.
- When the launch proves a disjoint native range and the two distinct
  host threads but delegation is still unproven, supply
  `--agent-ref unassigned`, `agent_ref: "unassigned"`, `host_thread_id`
  and `root_host_thread_id`. Omit both delegation objects. Only the engine
  is resolved. Without the independent launch or disjointness proof
  stop at inspection.
- For a T3 delegation to either engine set `agent_ref` to `child-1`
  or another positive decimal child number, use the child's host thread
  and include `delegation` with `delegation_id`, `parent_host_thread_id`
  and `child_host_thread_id`. Use exactly one kind of delegation for a
  child and pass the same `--agent-ref` twice. A host child may use a
  different engine or instance. A native child must share the root engine,
  instance and native session.

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect codex \
  --run "$run" --harness t3tools/t3code/desktop --runtime openai/codex \
  --file "$log" --from-ordinal 1 --to-ordinal 1 --evidence-file "$proof"
# Check binding, range, redaction and request coverage. Keep selection local.
art --json --repo "$repo" --data-repo "$data" ingest codex \
  --run "$run" --runtime openai/codex --file "$log" --from-ordinal 1 --to-ordinal 1 \
  --evidence-file "$proof" --expect-selection "$selection"
```

For example, an Antigravity child launched by the same host could have
this separate observation. Check the delegation independently and keep
the launch records separate even when the two engines run concurrently.

```json
{
  "schema_version": 1,
  "run_id": "run_01k6z8f7q2w9x4m3n5p6q7r8s9",
  "harness_id": "t3tools/t3code/desktop",
  "runtime_id": "google/antigravity",
  "instance_id": "provider-B",
  "agent_ref": "child-1",
  "host_thread_id": "host-B",
  "session_id": "transcript-B",
  "delegation": {
    "delegation_id": "delegation-A",
    "parent_host_thread_id": "host-A",
    "child_host_thread_id": "host-B"
  },
  "from": 3,
  "to": 3,
  "requests": [{"position": 3, "created_at_ms": 1796351970000}]
}
```

```sh
art --json --repo "$repo" --data-repo "$data" ingest inspect antigravity \
  --run "$run" --harness t3tools/t3code/desktop --runtime google/antigravity \
  --file "$transcript" --source-anchor "$session" --from-step 3 --to-step 3 \
  --agent-ref child-1 --evidence-file "$child_proof"
# Use this child's freshly reviewed selection.
art --json --repo "$repo" --data-repo "$data" ingest antigravity \
  --run "$run" --runtime google/antigravity --file "$transcript" \
  --source-anchor "$session" --from-step 3 --to-step 3 --agent-ref child-1 \
  --evidence-file "$child_proof" --expect-selection "$child_selection"
```

The guarded preview reads the target Run and checks published claims
across the data repository without writing a cache. Verify `binding`
and the local `selection`. The selection binds the Run start, root
declaration, task links, range, private proof, native prefix and admitted
facts. Import rechecks the selection and competing meters under the
ingest lock. A changed selection or a conflict exits 2 without appending
any member. An unreadable input exits 1. A compatible tail after the upper
bound can grow. Replaying a committed batch adds zero rows.

Version 1 admits ordered requests. Antigravity needs version 2 to include
tools. For Codex versions 1, 3 and 4, check that `guarded_import.native_tools`
is `scoped_attempts`. Keep the whole range, including tool initiations,
in both commands. The ordered `requests` list names only responses.
Version 4 derives that list. At least one verified request is required.
For calls that may also appear in Desktop snapshots, check that
`guarded_import.desktop_call` is `codex-desktop-tools-1`. The writer
can then compare an identified call across sources even if it moves.
Within a provider instance, session and thread the digest must identify
one native attempt. A new locator can corroborate an older attempt
without changing that assignment.

Review `binding.native_tools` in the preview and write receipt.
The counts for `pending`, `unknown`, `confirmed`, `conflicts` and
`nonterminal_polls` (omitted when zero) sum to `attempts`. The preview's `tools` includes these attempts.
They add no requests or usage. Look in `binding.outcome_observations`
for the individual observations. Check the Run report for the result
after joining other evidence. In a growing log, a missing output stays
pending. A supported Code Mode result can identify script completion,
failure, termination or a wait that returned a running cell. Without
that evidence or a structured result, an output stays unknown. The
direct reader's pending count can therefore differ. Re-preview the original range
for late results and pass the new selection. If a result is unresolved
when closing, use `--completeness partial --gap-reason unresolved_tool_results`.
See [Codex tool joins](../sources/codex_desktop_jsonl.md#guarded-tool-joins).

A usage summary, marked rollback, fork, missing baseline, missing member,
ambiguous revision or unverified delegation must stay in preview. The
private request list does not prove completeness. No independent child
Run is linked by these flags. The binding establishes execution and
measured usage only. In particular, a Codex usage record and its adapter
status do not prove a successful response, delivery or acceptance.

For a verified Codex revert, first query `ingest capabilities`. Require
`3` in `guarded_import.launch_versions` and the native version in
`guarded_import.history_versions` (0.179.0 or 0.180.0). Set the private
launch `schema_version` to `3` and add the following `history` object
alongside the existing native thread and response identifiers.

```json
{
  "rollout_id": "log-after-revert",
  "base": {
    "thread_id": "previous-log",
    "end_ordinal_exclusive": 2,
    "end_byte_offset": 120
  }
}
```

Use the exact predecessor position reported by the source. The new
log starts with `session_meta` at ordinal 2 in this example. Select only
later response ordinals, such as 3 through 3. Check `binding.history`
against the [source rules](../sources/codex_desktop_jsonl.md#reverted-threads).
Leave a gap if the new log cannot be identified. Keep the original
log separate. This operation never opens its predecessor.

## Evidence rejection codes

Guarded launch checks, process metering and `ingest evidence` return exit
2 for invalid evidence. With `--json`, read `code` alongside `ok: false`
and `kind: "validation"`. The human-readable CLI gives the same code with
a localized hint. Neither response echoes the private value or parser
diagnostic. Other commands and earlier argument checks keep their own
error formats. Unreadable files still exit 1.

| Code | What to check |
| --- | --- |
| `invalid_evidence_format`, `unsupported_evidence_version` | Verify the schema, field types and allowed fields for the selected source. |
| `evidence_run_mismatch`, `evidence_harness_mismatch`, `evidence_runtime_mismatch` | Match the target Run, host and engine independently. |
| `evidence_agent_mismatch`, `invalid_delegation` | Verify the subject and both endpoints of a delegation. Use a verified launch for Codex or Antigravity delegates. A delegated Claude Code thread needs timeline `delegation` and a Run registered with `--parent`. |
| `evidence_session_mismatch`, `evidence_thread_mismatch` | Match the native session and thread separately. |
| `evidence_range_mismatch`, `evidence_request_count_mismatch` | Verify inclusive bounds and the complete ordered request list for those bounds. |
| `evidence_position_mismatch`, `evidence_response_mismatch` | Compare each ordinal or step and each response ID with the independent record. |
| `unverified_t3_item` | Copy the T3 identifiers unchanged. Check the T3 thread, launch, provider instance and native item identities. Exclude inherited items. Supply one completed anchor per measured Codex turn. |
| `t3_segment_mismatch` | Supply one distinct ART Run for each verified segment, in order. Check engine, provider instance, native session, missing ordinals, unverified launches and repeated year and month arguments. |
| `invalid_t3_timeline` | Verify the interval, launch identity and owner of every referenced request. Do not reuse an ordinal for another launch or move a request to a different turn. |
| `unverified_codex_turn`, `invalid_codex_turn` | Check the root turn, lifecycle, active prefix and previous assignments. Never reuse a host Run for a different turn. |
| `unsupported_hosted_tools` | Check for missing or ambiguous native call IDs and unsupported tool kinds. Preserve the original range. |
| `invalid_native_history`, `invalid_usage_revision` | Verify the history boundary or the predecessor of a usage correction. |
| `conflicting_history` | Check the original child boundary, copied responses and parent usage against previous imports. |
| `conflicting_host_claim`, `missing_primary_source` | Check the owning Run and primary meter before writing. |
| `invalid_stored_evidence` | Run `art validate` and check the stored Run and its evidence before continuing. |
| `stale_selection`, `stale_member_binding` | Review the current selection or predecessor and preview again. |

A shared record or Run rule can supply its own code, such as
`missing_hosted_member`, `invalid_inventory_scope` or `retry_cycle`.
A failed check does not authorize changing the evidence. If a relationship
cannot be verified, retain the gap.
