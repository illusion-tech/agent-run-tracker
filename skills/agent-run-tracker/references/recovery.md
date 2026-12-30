# Recover a Run

[Agent workflow](../SKILL.md) · [Reader index](ingestion.md#choose-a-reader)

Check the original owner and destination before making a change.

| Situation | Next step |
| --- | --- |
| Work has no issue or PR | [Shelve or abandon it locally](#release-an-unlinked-run-locally). |
| A command may have succeeded | [Recover the receipt](#recover-a-lost-receipt) before retrying. |
| The original ID and storage month are known | [Target the saved Run](#recover-a-saved-run) to [link a commit](#link-a-commit), [replay evidence](#import-or-replay-a-log) or [end it](#end-the-run). |
| An ended Run still owns the worktree | [Verify and clear its pointer](#clear-a-pointer-after-end). |

## Release an unlinked Run locally

Check `art run --help` for `shelve`, `abandon`, `drafts` and `resume`.
If a command is missing, retain the original
worktree and pointer. Use a separate worktree for other work. Never edit
the pointer, invent a work item, or move the Run file out of the dataset.

1. In the original worktree verify the start receipt, owner, data root,
   dataset, exact ID and month. Require `run status` to show the intended
   open Run with `task_ids: []`. Stop on an unknown owner, unreadable
   evidence, an existing link, or a handoff in progress. Confirm that
   the executor has stopped and the owner wants this disposition.
2. Choose `shelve` to put the work aside or `abandon` to cancel locally.
   Keep the command identical between preview and confirmation. Both
   retain the original facts and permit recovery.

```sh
art --json --repo "$repo" --data-repo "$data" run shelve --expect-run "$run"
# Review the disposition, ID, month, events, commits and pending evidence.
art --json --repo "$repo" --data-repo "$data" run shelve --expect-run "$run" --expect-selection "$selection"
art --json --repo "$repo" --data-repo "$data" run drafts
art --json run status
```

3. Check `released: true`, the draft receipt and an idle pointer before
   starting new work. Protect the original worktree, its pending records,
   the Run file and `.art/drafts/` in the data repository. Use a compatible
   build everywhere. Never stage these files manually. A draft still owns
   its requests. Its disposition authorizes neither import nor publication.
   If another Run conflicts with a reserved request, verify the original
   owner and import range. Rebuilding the cache preserves that ownership.
   A linked T3 child remains reportable. If publication requires a parent
   that is only a local draft (`missing_member_endpoint`), leave the child
   unpublished. Never invent a task or remove the parent reference.
4. When a real issue or PR exists, verify the work and repository match
   and the original worktree is idle. Review the **new** selection for
   `resume_task` before confirming. For a dataset declaring `gh:example/demo`,
   `gh:example/other#7` fails even if its number matches.

```sh
art --json --repo "$repo" --data-repo "$data" run resume --run "$run" --task "$task"
art --json --repo "$repo" --data-repo "$data" run resume --run "$run" --task "$task" --expect-selection "$resume_selection"
art --json run status
```

Check `resumed: true`, the original pointer and the new link. The original
start time still applies. Resolve pending evidence before normal closure.

On a confirmation error, check `run_id`, `operation` and `steps`.
For `partial`, `unknown` or `verify_target`, stop automated writes.
Check the receipt, first task link, pointer and receipt cleanup as
applicable. Verify the original worktree, Run, task and private selection
before retrying. A completed or previously saved step can survive a failure.

After interruption, compare `run drafts` with `run status`. If the old
pointer remains with `draft_pending`, repeat only the matching confirmation.
A receipt with `resume_task` requires the matching resume command even if
the link is visible. If release succeeded and the worktree is idle, leave
it idle until needed. A different pointer always takes precedence. Stop
on a changed selection or missing evidence. Never clear a successor.
If `interrupted_start` is returned, keep that separate Run ID and check
its record before retrying. Missing or shortened draft files block Run
writes. Recover the original evidence without deleting receipts.

## Recover a lost receipt

Use the original worktree, saved Run ID, month, dataset and data root.
[Check the workflow](../SKILL.md#check-the-workflow) before reading
`art --json run status`. Status can open the pointer's own destination.
Only inspect an authorized destination. [Verify the saved Run](#recover-a-saved-run).
The next Run can have the same month, task and destination.

1. Check whether the requested result is already in the original file.
   Verify the work item, full commit OID, source and imported range, or
   terminal status and timestamps. For a deferral check `art --json run deferred`.
2. If an end is present, [clear only a matching pointer](#clear-a-pointer-after-end).
   If the worktree is idle or another Run owns it, leave it alone.
   On `handoff_pending`, resume with the original transfer evidence and
   `resume_selection`. Keep late evidence with its original owner.
3. If the operation is still needed and the same Run owns the pointer,
   repeat the original command with `--expect-run "$run"`. Keep all
   original options. Preview imports again. On `no_active_run`,
   `active_run_mismatch` or `active_run_ended`, check the saved records
   again. On `run_status_mismatch`, preserve the original end and report
   the discrepancy. Never drop the check or substitute the successor's ID.

On [older writers](../SKILL.md#record-and-verify), plan explicit targeting
before the first write. After a timeout, never repeat a bare end or
deferral merely because a status check found an active Run.

## Recover a saved run

Find the original JSONL file under the approved data root, and verify `$repo`,
`$month` and `$run` against its path. It must hold exactly one matching
`run_started` event: check its harness and the `task_linked` records of the Run,
and read its `started_at_ms`. Stop if the record is missing or ambiguous.

An explicit `--run` bypasses the active destination, and `--year-month` defaults
to the current UTC month, so pass both.

### Link a commit

Check for an existing link first. Pass the original commit OID explicitly from a
worktree of the repository where the Run is active, its own or a linked one, and
read back the full `original_oid` that was recorded. Anywhere else, such as
another clone, a fork, or once the Run has ended, only a full OID is accepted.
Use `--role contributing` for a supporting Run.

```sh
art --repo "$repo" --data-repo "$data" --json run link-commit --oid "$oid" --run "$run" --year-month "$month"
```

### Import or replay a log

Preview first, and import only if the preview passes the
[checks](ingestion.md#inspect-before-writing). Use the saved destination, Run and
month, bounds, `--producer-id` and `--finalize` on both commands. Set
`$selection` from each approved preview. Moving the file requires another
review even when its records still deduplicate. Stop if the original
boundary cannot be established. Keep native IDs private, and verify that any
other active pointer stayed unchanged.

For a saved Run, take the [source's preview and import](ingestion.md#choose-a-reader)
and use `--run "$run" --year-month "$month"` on both. **Replace**
`--expect-run` on the write. Retain `--expect-selection` and any hosted
proofs. Do not redirect an import to the current pointer.

**[Codex Desktop session](sources/codex_desktop_jsonl.md)**

Keep the original selection and the complete source prefix when checking
for missing compaction responses. If a recorded marker is missing, recover
the original file before retrying. A rebuild alone cannot enumerate a
historical reason. Check `metric_coverage.requests.reasons` after each
reimport. The count includes one extra gap per Run with any remaining
historical reasons from these sources. Never widen the range just to
resolve a marker.

If `conflicting_desktop_usage` is reported, stop. Two copies disagree on
the same revision. Preserve both copies, check the published history and
reimport the original range against the authoritative copy. Never edit
or renumber a published revision.

**[Codex CLI export](sources/codex_cli_jsonl.md)**

Set `$exec` to the execution ID saved at the first import. Stop if it cannot be
recovered: a new value would publish the same records under new identities. Keep
the [bounds of the source](sources/codex_cli_jsonl.md), including any original
`--counter-start`. Neither ID proves a zero origin. Rebuilding may withhold
the first reading from the lower bound. Keep the original files and check
`missing_initial_baseline` before interpreting a changed subtotal.

**[Claude Code transcript](sources/claude_code_transcript.md)**

- Restore the bounds saved for this Run and this file. `--run` chooses only where
  records are written: without the bounds, the import also selects the requests
  of every other Run that shares the session. Drop both only if the original
  import had none.
- Add `--finalize` to both commands only if the original import used it, or the
  transcript has stopped growing.
- Check `pending_requests` and `pending_tools` again. A Run that ended with
  `missing_response_records` keeps that gap after its pending records are
  collected. A later terminal can discharge its own scoped tool gap.
  Compare the original `end_declaration` with the current `gap_reason`.
  An unscoped declaration stays open. Never edit a historical end.
- A `retired_source` notice or warning means that the Run holds records that an
  earlier version wrote from stream-json or OTel. They count for nothing. Do not
  delete them. To restore the observed usage, import the original transcript,
  each subagent file and any [compaction log](sources/claude_code_transcript.md)
  separately into that Run. If the transcript is lost, or an engine older than
  2.1.335 wrote it, leave the Run as it is: its usage stays unknown.

**Other sources**

Use the commands of the [source page](ingestion.md#choose-a-reader) with the same
rules. For Antigravity, reuse the original range on both commands.

### End the run

If `run_ended` already exists,
[check for a remaining pointer](#clear-a-pointer-after-end). Otherwise run
`art --json run status` in the original worktree. The repository, data root,
month, Run ID, session and `started_at_ms` must all match before you
[end the active Run](ingestion.md#finish-once) with `--expect-run "$run"`
where supported.

**If the pointer is missing, unreadable or different, stop.** Preserve the record
and report the Run as unclosed until its original start can be recovered. Never
recreate the pointer, or use `run end --run` as a fallback: an explicit end also
leaves the pointer in place. The one exception is a Run that ART itself reports as
`interrupted_start`: its start was killed before the Run became active, so no work
was recorded under it. End it with the reported ID and month:
`art run end --run <run_id> --year-month <year_month> --status cancelled`. If the
report has `unverified`, ART could not read the record. Keep the ID, make
`jsonl_path` readable, and end the Run only if the record is there. ART reports
such a Run once.

If the local clock is earlier than the saved start, wait for it to catch up.
Before you retry, verify that the pointer still matches and that no end was
written. Never change saved timestamps to force an end.

### Clear a pointer after end

Return to the original working directory, and verify one matching start and one
end in the authorized JSONL. If the worktree is idle, cleanup is complete. If the
pointer names something else, leave it alone. For a matching pointer, confirm
ownership and run:

```sh
art --json run clear-ended "$run"
art --json run status
```

Expect `already_ended: true` with the original status and times, then
`active: null`. The command never appends an end or corrects saved metrics.

If a check fails, keep the record and the pointer. Never delete the pointer by
hand. For a lock, act on the code of the error:

- `lock_held`: another process is writing. Wait for it, then
  [check the target and result](#recover-a-lost-receipt) before retrying.
- `lock_unverified`: ART cannot tell whether the holder has exited. The holder can
  be ART 0.10.0 or earlier, ART on another system such as WSL, or ART that writes
  the same records through another data repository directory. Ask the owner of the
  worktree to verify that no writer is running before the named file is removed.

In all other cases ART takes over the lock of a killed process by itself.
Keep the original target on retry and remove nothing.

For an old Windows pointer such as `C:records`, return to the original directory
on that drive, and verify that the saved path resolves to the approved absolute
`$data`. Then add `--data-repo "$data"` to the cleanup command or, for an open
Run, to the implicit end. Stop if ART rejects the pointer, the root is uncertain
or records were split.
