# Readiness and closure

[Command reference](../cli-design.md)

Distinguish the task outcome, the saved declaration and the evidence available now.

[Check before the end](#check-before-the-end) ·
[End a Run](#end-a-run) ·
[Defer the end](#defer-the-end) ·
[Finalize a deferred Run](#finalize-a-deferred-run) ·
[List deferred Runs](#list-deferred-runs) ·
[Clear the pointer of an ended Run](#clear-the-pointer-of-an-ended-run) ·
[Restore a Run](#restore-a-run) ·
[List Runs](#list-runs)

## Check before the end

`art run readiness [--run <RUN_ID>] [--year-month <YYYY-MM>] [--checkpoint-source <FILE>]...` answers, without
taking a lock or writing anything, what an end of the Run may declare. It
projects the dataset in memory and leaves the configured cache alone. The exit
code is `0` whatever the answer is, so read the fields of `--json`:

| Field | Meaning |
| --- | --- |
| `state` | `open`, `deferred` or `ended`. |
| `can_end` | `art run end` can write an end with some declaration. |
| `can_declare_complete` | Nothing that ART knows contradicts `complete`. |
| `blockers` | Each `code`, whether it `prevents` the `end` or only `complete`, and whether `art run end` refuses it by default (`enforced`) or only with `--require-ready`. |
| `suggested_declaration` | A completeness and gap reason that the end accepts, `null` when the Run cannot end. |
| `needs_confirmation` | What ART cannot establish and the caller must. |
| `pending` | What the imports of this worktree left pending, with the evidence of each range. `recorded: false` means that this worktree holds no such record. It does not mean that nothing is pending. |
| `tool_gaps` | Recorded tool attempts without a resolved result, by code. |
| `end_declaration` | The saved end, which later imports never change. |
| `coverage` | What the records prove now: `measurement`, the total of tokens and the names of the metrics by state. |
| `metric_coverage` | [Each metric](coverage.md#effective-coverage) of this Run on its own. |

`coverage.measurement.state` separates three cases that a token count alone
cannot:

| State | Meaning |
| --- | --- |
| `measured` | The Run holds a usage record. Genuine zero usage is `measured` with an `exact` value of `0`. |
| `covered_by_ancestor` | The Run holds none, and the subtree summary of the ancestor `run_id` states the usage of its tree. That ancestor, and every Run between, links each work item of this Run. The Run's own metrics stay unknown. |
| `unmeasured` | Nothing states the usage. It is unknown, never zero. |

| Blocker | Prevents | Enforced | Cause |
| --- | --- | --- | --- |
| `run_already_ended` | end | yes | The Run has an end. |
| `run_without_work_item` | end | yes | The Run links no work item. |
| `run_clock` | end | yes | The clock is before the start of the Run. |
| `deferred_run_needs_finalize` | complete | yes | The end is [deferred](#defer-the-end). |
| `unresolved_tools_at_end` | complete | yes | A recorded tool attempt is pending, unknown or conflicting. |
| `pending_units_at_end` | complete | yes | An imported range has pending units, or is stale or unconfirmed. |
| `unmeasured_run` | complete | no | The measurement is `unmeasured`. |
| `incomplete_usage` | complete | no | The Run is measured, and its total of tokens is not exact. |
| `coverage_gaps` | complete | no | The records show a gap, listed in `coverage.gap_reason`. |

| Confirmation | What to establish |
| --- | --- |
| `outcome_status` | How the work ended. |
| `all_work_imported` | Every file and range of the work is imported. ART sees only what was imported. |
| `pending_units_unrecorded` | The Run is measured, and this worktree recorded nothing about pending units. The source may not report them, or another worktree imported it. |
| `ancestor_summary_scope` | The summary of the ancestor includes this Run. |

An unresolved tool does not lower the precision of tokens that are proven on
their own, so the suggestion names `missing_response_records` only for missing
or unconfirmed model responses. It adds `uncollected_tail` only if the imports
of this worktree prove that tail. A tail known only from the records, such as
the prefix of a T3 turn that was still running, stays in `coverage.gap_reason`,
and the suggestion names `missing_response_records` for it. When no reader
supports the harness, declare `unsupported_harness_adapter` in place of the
suggested `missing_usage`.

A Run whose file or local records change during the check is read again, and
`run_changed_during_check` (exit code `1`, retry `wait`) reports one that does
not settle. `run_not_found` (exit code `1`, retry `verify_target`) means that
the selected dataset or month holds no such Run.

## End a Run

```text
art run end --status <STATUS> [--completeness <LEVEL>] [--gap-reason <TEXT>]
            [--known-wait-ms <MS>] [--expect-run <RUN_ID> | --run <RUN_ID>]
            [--year-month <YYYY-MM>] [--require-ready]
            [--checkpoint-source <FILE>]...
```

- The status is `succeeded`, `failed`, `cancelled`, `aborted` or `incomplete`.
- The completeness is `complete`, `partial` or `unknown`. `complete` is the
  default, even without an import. When data is missing, give a gap reason
  without sensitive content.
- The end applies the rules of [`art run readiness`](#check-before-the-end)
  again while it holds the lock of the Run file. By default it refuses only the
  enforced blockers, as earlier releases do.
- `--require-ready` also refuses a declaration that hides a known gap:
  `complete` with any blocker, `partial` without a gap reason, and `partial`
  for an unmeasured or deferred Run without a reason that names missing usage.
  `unknown` hides nothing. The refusal is `run_not_ready` (exit code `2`,
  retry `verify_target`). Its JSON error includes the readiness report with
  `ok: false`. Nothing is written. If the dataset cannot be projected, the
  end fails with exit code `1`.
  New automation should always pass this option. When the Run already has an
  end, the option checks nothing.
- `--require-ready` does not check which Run this is. Combine it with
  [`--expect-run`](worktrees.md#guard-a-write-to-the-active-run), which is checked first,
  so that a retry never ends the Run of a later executor.
- A Run that links no work item cannot end (`run_without_work_item`, exit code
  `2`). Link one with `run link-task` and end again. If no work item exists,
  consider [local drafts](runs.md#local-drafts).
- `run_ended` records how the Run ended, never its usage or cost. Tokens and
  the estimated cost come from `art report task <TASK_ID>`, which adds them up
  from the records of the linked Runs each time. `report summary` gives counts
  across work items and the model distribution, not tokens or cost.

**Receipt.** With `--json`, `declaration` holds the `completeness` and
`gap_reason` as saved, including the reasons that ART added. Its `source` is
`written` for a new end and `existing` when the command only cleared the
pointer of a Run that had already ended. In that case the arguments of this
call were not recorded. `coverage` is what the records prove after the command,
with the fields of the readiness report. It is `null`, with
`coverage_error: "projection_unavailable"`, when the dataset cannot be
projected: the end stands all the same.

**Unresolved tools.** Direct Codex Desktop imports and guarded tool
attempts provide durable evidence. ART checks the Run file under lock.
For pending, unknown or conflicting results, complete the evidence or use
`--completeness partial --gap-reason unresolved_tool_results`. Otherwise
the end fails with `unresolved_tools_at_end` (exit code 2). The end receipt
groups the recorded `tool_gaps` by `pending_tool_result`, `unknown_tool_status`
and `conflicting_tool_results`. A later import can refine the current result
without changing the original end declaration. Repeat the original range in
the owning Run. A result in another Run cannot clear it.

**Pending records.** ART checks a new end against the
[pending records](imports.md#pending-records) of this worktree while it holds the lock
of the Run file, so no import commits between the check and the end. When a
file or range holds pending units, or its record is unconfirmed or stale, the
end is refused with exit code `2` (`pending_units_at_end`) and the Run stays
open. If every range is confirmed and only tools are pending, use
`--completeness partial --gap-reason pending_tool_result`. A range with
pending requests, stale evidence or no confirmation needs
`missing_response_records`. Combine simultaneous gaps in one comma-separated
`--gap-reason`. ART preserves an explicit missing-response declaration and
records a known pending tool separately. A declaration of `uncollected_tail`
must pass the checks below.

**`uncollected_tail`.** This gap reason declares that only the tail of the
session was not collected: the request that ran the import in its own session,
and any request after it until the Run ends. ART checks the declaration
against the pending records and never takes the caller's word. It refuses the
end with exit code `2` in these cases, checked in this order:

| Code | Cause |
| --- | --- |
| `uncollected_tail_not_partial` | The end is not `--completeness partial`. This is checked even outside a Git working tree. |
| `uncollected_tail_unrecorded` | This worktree recorded no import into the Run. |
| `uncollected_tail_unconfirmed` | A record is not confirmed for the current content of its file. Import those ranges again. |
| `uncollected_tail_nothing_pending` | No file or range was left with something pending. |
| `uncollected_tail_not_tail` | In some file or range, something pending is not the tail of its file. Declare `pending_tool_result` for tools alone or `missing_response_records` for missing requests. |

Only the readers of the Claude Code transcript and of the Claude Code session
events can report a tail, and the last import of each file and range counts. For
session events, the tail is the open turn. `run_ended` records the reason as
`missing_response_records,uncollected_tail`. ART adds the first reason when it
is not declared, so a release that does not know the tail still reads the Run
as missing usage.

## Defer the end

A Run that imports its own session cannot end as `complete` while the request
that runs the import is in flight. `defer` records what is needed to close the
Run after its session stops writing, and releases the pointer, so the worktree
can start another Run.

```text
art run defer --status <STATUS> [--gap-reason <TEXT>] [--known-wait-ms <MS>]
              [--until-ms <MS>] [--expect-run <RUN_ID>]
```

- **Work items.** [Link at least one work item](runs.md#link-work-items) with
  `run start --task` or `run link-task --task`. Without one, `defer` fails
  with `run_without_work_item` and leaves the Run active.
- **Sources.** Only a Run that holds nothing but Claude Code transcript
  imports (`art ingest claude-code`) can be deferred. The transcript selects a
  range by where each unit starts, so a request that started before the cutoff
  stays in the Run when its result comes later. The OTel log selects by
  completion and is not supported.
- **Cutoff.** `--until-ms` sets the cutoff `until_ms`, by default the moment of
  deferring. The request that runs `defer` started before that moment and
  stays in the range. What the session does afterwards stays outside the Run.
- **Deferred record.** The record is
  `<git-common-dir>/art/deferred/<RUN_ID>.json`. Every worktree of the
  repository reads it, and it outlives the worktree that wrote it. It holds
  the data repository, repository key and month of the Run, the given status
  and gap reason (an empty one declares none), the cutoff, and every file and
  range of the [pending records](imports.md#pending-records) of this worktree, which
  move into it. Each range keeps its producer and source anchor. It ends at the
  cutoff, or at its own upper bound if that is earlier. The record holds local
  paths and is never published.
- **Files.** Each file must still begin with the content that its import read,
  and that content must name its session. An empty read, or file history alone,
  begins any transcript and identifies nothing. The deferral then binds the
  range to the file by its current length and SHA-256.
- **Written units.** A cutoff cannot take back what the Run holds, so it may
  not precede the start of a transcript unit already written into the Run. A
  request starts at its `api-request` record as the Run holds it, or else at
  the earliest first record of its message in the recorded files, whatever
  order they were imported in. For a unit whose start is unknown, its end or
  recorded time counts. If a unit has no time at all, an explicit `--until-ms`
  is refused.
- **Interrupted deferral.** If `defer` stopped between saving the record and
  releasing the pointer, retry with `--expect-run` and the original ID.
  It completes the deferral with the saved record and cutoff. If the
  pointer has moved, check `run deferred` for the original ID.

`--json` reports `run_id`, `path`, `deferred_at_ms`, `until_ms`, `status` and
the number of `selections`. `defer` refuses with exit code `2` and leaves the
Run active in these cases:

| Code | Cause |
| --- | --- |
| `deferred_without_imports` | The worktree recorded no import into the Run. |
| `deferred_unsupported_source` | The Run holds records of another source. |
| `run_without_work_item` | The Run links no work item. |
| `deferred_run_ended` | The Run has ended. |
| `deferred_until_before_since` | `--until-ms` precedes the start of a recorded range. |
| `deferred_until_before_written` | `--until-ms` precedes a unit already written into the Run. |
| `deferred_import_unbound` | A pending record names no producer or no content read. Import the file again. |
| `deferred_source_changed` | A file no longer begins with the content that its import read. |
| `deferred_source_unidentified` | The content read names no session. Import the file again once the session has written to it. |
| `deferred_uncollected_tail` | The gap reason is `uncollected_tail`. It does not apply, because `finalize` imports the tail. |
| `deferred_record_conflict` | The Run already has a deferred record, and the options differ from it. |

## Finalize a deferred Run

`art run finalize --run <RUN_ID> [--allow-partial]` closes a deferred Run.
Running it states that the session has stopped writing. The command holds the
lock of the deferred record and the lock of the Run file, and takes the data
repository, repository key and month from the record. It works in these steps:

1. It reads every recorded range from its file, in place, and parses it as an
   import with `--finalize` does. A range is read only if its file still begins
   with the `source_len` bytes recorded. The file may have grown; a replaced or
   truncated file, or another file at the same path, fails that range
   (`deferred_source_changed`).
2. It decides how the Run ends. A range is clean when nothing in it is pending
   and nothing is published only because of `--finalize`, without a terminal
   record. Such units are a message without one, an unanswered request that no
   later request passed, and a tool without a result.
3. It checks that the Run holds no transcript unit that starts after the
   cutoff, where a tool counts from the start of its request, and that no file
   has changed or become unreadable since it was read.
4. It writes all ranges with their
   [coverage proofs](../sources/claude_code_transcript.md#coverage-proof), and the
   end with the recorded status, in one transaction of the Run. Either all of
   it is written or nothing.

| Ranges | Result |
| --- | --- |
| All clean, no declared gap reason | The Run ends as `complete`. |
| All clean, with a declared gap reason | The Run ends as `partial` with that reason. |
| Any range not clean or failed | Nothing is written, and the Run stays open with its record (`finalize_incomplete`). |
| The same, with `--allow-partial` | The ranges that could be read are written, units without a terminal record included. The Run ends as `partial`. ART adds `missing_response_records` for missing requests or unread ranges and `missing_tool_result` for missing tool results. It keeps any explicit declaration. |

**Proofs at the cutoff.** Each proof is marked `cutoff` and names, as
`replaces_until_ms`, the upper bound that its range was imported with. The
deferred record keeps these bounds as `imported_until_ms`. When the cutoff
closes imports of one file with different upper bounds to the same range, the
range is read once and writes its proofs once for each of those bounds.

The proof of a main transcript at the cutoff states the compaction calls of
its session only from a log that still holds every call that the earlier
proofs of the Run saw in it. If the log did not hold them, import the
transcript and the log into the ended Run with `--until-ms` at the cutoff once
the log is back. That import settles the calls.

A refusal exits with code `2`:

| Code | Cause |
| --- | --- |
| `finalize_incomplete` | A range is not clean or failed, and `--allow-partial` is not given. |
| `deferred_run_outside_cutoff` | The Run holds a unit that starts after the cutoff. |
| `finalize_unstable` | A file changed or became unreadable since it was read: its session is still writing. |
| `deferred_record_missing` | The repository holds no deferred record of the Run. |
| `deferred_record_invalid` | The record is damaged or names another Run. |
| `deferred_repo_mismatch` | `--repo` is not the repository key of the record. |
| `deferred_data_repo_mismatch` | `--data-repo` resolves to another directory than that of the record. |

`deferred_run_outside_cutoff` and `finalize_unstable` write nothing and leave
the Run open, with or without `--allow-partial`.

- **Already ended.** A Run that has already ended, for example from a worktree
  of another repository, is not imported again. The command removes the record
  and succeeds with `already_ended: true`.
- **Other commands.** Only `finalize` imports into a deferred Run or ends it as
  `complete`. In a worktree of the same repository, `art ingest` into the Run
  fails with `deferred_run_import` until the Run has ended. `art run end` ends
  it only as `partial` or `unknown` (`deferred_run_needs_finalize`).
  `art run end` and `art run clear-ended` take the lock of the record and
  remove the record once the Run has ended.
- **Locks.** The lock of the record is an operating-system file lock, released
  when its holder exits. While one process holds it, a second `finalize` or an
  end of the Run fails at once. The pointer lock and the Run file lock behave as
  for [every other command](worktrees.md#startup-and-failure-recovery). After a crash, run
  the same command again.
- **Publication.** `finalize` never publishes. A trigger that should publish
  runs `art publish` afterwards.

`--json` reports `run_id`, `already_ended`, `status`, `completeness`,
`gap_reason`, the `events_written` and `events_skipped_duplicate` of the
transaction, and `imports`. Each import holds `adapter`, `file`, `since_ms`,
`until_ms` and either `error` or `events`, `pending_requests`,
`pending_tools`, `unterminated`, `events_written` and
`events_skipped_duplicate`. For `finalize_incomplete`,
`deferred_run_outside_cutoff` and `finalize_unstable`, the one error object
also holds `run_id` and `imports`.

## List deferred Runs

`art run deferred` lists the deferred records of the repository. In JSON,
`deferred` holds `run_id`, `repo`, `year_month`, `deferred_at_ms`, `waited_ms`,
`status` and the number of `selections` of each record. `damaged` lists the
records that cannot be read, with `file` and `reason`.

## Clear the pointer of an ended Run

`art run clear-ended <RUN_ID>` clears the matching pointer of a verified ended
Run in this worktree. See
[Release a pointer after the run ended](worktrees.md#release-a-pointer-after-the-run-ended).

## Restore a Run

```text
art run restore --run <RUN_ID> --year-month <YYYY-MM> --task <TASK_ID>...
                --role <ROLE> --harness <ID> --harness-version <VER>
                --started-at-ms <MS> --ended-at-ms <MS> --status <STATUS>
                [--parent <RUN_ID>] [--base-oid <SHA>] [--completeness <LEVEL>]
                [--gap-reason <TEXT>] [--known-wait-ms <MS>]
```

`restore` rebuilds an ended Run under its original identity. A Run whose
records ART no longer reads then keeps, when it is collected again, the ID that
commit trailers and PR records name
([architecture section 6.7](../architecture/formats.md#67-schema-version-and-existing-data)).

- It creates the Run file and writes `run_started`, one `task_linked` record
  for each work item and `run_ended` with the given values in one transaction.
  The start and the end record their own times as `recorded_at_ms`. It reads
  and writes no worktree pointer.
- It exits with code `2` and writes nothing when `--harness` is not registered
  exactly (`unregistered_harness`), the Run file exists, a file of the same Run
  exists in another dataset or month (`run_recorded_elsewhere`), or the end
  precedes the start.
- Requests, tools and commit links follow with `art ingest ... --run` and
  `art run link-commit --run`, as for any ended Run.
- The gap reason is copied as given. Only `art run end` checks
  `uncollected_tail`, so a restored Run carries it on the word of whoever
  restores it, and Doctor reads it as recorded.

## List Runs

`art run list [--task <TASK_ID>] [--status <STATUS>] [--db <PATH>]` lists the
Runs of the dataset from a freshly loaded [cache](configuration.md#cache-file). Each row
carries the `task_ids` of the Run and `shared`, which is true when the Run
links more than one work item. `--task` selects the Runs that link that work
item.
