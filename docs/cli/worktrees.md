# Active Run and recovery

[Command reference](../cli-design.md)

Inspect a pointer, guard a write by Run ID and recover a worktree after interruption.

[3. Worktree active Run pointer](#3-worktree-active-run-pointer) ·
[Guard a write to the active Run](#guard-a-write-to-the-active-run) ·
[Git directory discovery](#git-directory-discovery) ·
[If the data branch changes during an import](#if-the-data-branch-changes-during-an-import) ·
[Startup and failure recovery](#startup-and-failure-recovery) ·
[Release a pointer after the run ended](#release-a-pointer-after-the-run-ended) ·
[Migrate an older Run month](#migrate-an-older-run-month) ·
[Recover an older Windows pointer](#recover-an-older-windows-pointer)

## 3. Worktree active Run pointer

`art run start` writes the active Run of a worktree to
`<git-dir>/art/active-run.json`. The pointer stores `run_id`, `role`,
`harness_id`, `harness_version`, `started_at_ms`, `year_month`, `repo` and
`data_repo`. A root declaration adds `declared_root_runtime` to the pointer
and start receipt. The work items of the Run are records of its file, not of the
pointer.

- **Data repository.** Start creates the directory if needed, resolves links
  and `..`, and uses the resulting canonical path for both the JSONL and the
  pointer. Changing a link or removing the original working directory cannot
  redirect the active Run. An optional `--data-repo` must still resolve to the
  saved directory.
- **Windows.** Start rejects drive-relative paths such as `C:records`. Use an
  absolute path or a relative path without a drive letter.

Follow these rules when you work with a Run:

- [Check the destination](preflight.md#workflow-preflight) before starting and check the
  receipt against it afterwards. Use `art --json run status` only when the
  pointer's own destination is authorized. If a Run is active,
  verify who owns it. Resume a proven continuation, use a separate worktree
  for parallel work or [hand over control](runs.md#hand-off-a-worktree) after release. Never end an
  unrelated Run to free the pointer.
- To import into a saved Run or link a commit to it, pass the original
  `--repo`, `--data-repo`, `--run` and `--year-month`. With an explicit
  `--run`, the month defaults to the current UTC month.
- Codex CLI imports need `--execution-id`: one stable value per `exec` or
  `exec resume` output, reused whenever that output is replayed. Keep native
  session IDs private. ART publishes only digests. A replay ID and
  `--counter-start` cannot prove zero initial usage. Check
  [verified process metering](meter.md#verified-codex-process-metering) before
  importing a first turn that needs launch evidence.
- For a normal end, use `art run end --expect-run "$run" --status succeeded`
  in the original worktree with the saved ID and actual status. Check the
  receipt and pointer. An explicit end with `--run` leaves the pointer in place.

Both forms of end require one matching `run_started` in the target JSONL and
compute the elapsed time from its timestamp. Before ART writes a new terminal
event, it checks the system clock against that timestamp. If the clock is
behind, the command exits with code `1` and leaves the JSONL and the pointer
unchanged. Retry once the clock has caught up. Never edit the saved start to
work around a clock error.

An explicit end accepts event keys that a caller of the Rust API assigned,
such as `persist:start`. Clearing a worktree pointer requires the start and
end keys, timestamps and producer identity that the CLI writes.

Releases before `v0.3.0` can record zero elapsed time on an explicit end
without a matching active pointer, and give no warning. The Skill keeps
[safeguards for saved Runs](../../skills/agent-run-tracker/references/recovery.md#recover-a-saved-run)
for these releases.

### Guard a write to the active Run

Save the `run_id` and `year_month` from the start receipt together with the
data directory and dataset. Use that ID on the first write and every retry.
The following commands assume an approved Codex CLI log and the original
worktree.

```sh
art --json run link-task --expect-run "$run" --task "$task"
art --json run link-commit --expect-run "$run" --oid "$oid"
art --json ingest codex --expect-run "$run" --file "$log" --execution-id "$execution"
art --json run end --expect-run "$run" --status succeeded
```

`--expect-run` checks the full ID under the worktree lock and keeps the
lock through the write. A matching end or deferral releases the pointer.
Links and imports leave it in place. The saved destination and month still
apply. An optional `--repo`, `--data-repo` or supported `--year-month` must
agree with the pointer. `--run` and `--expect-run` are mutually exclusive.
Omitting both still selects the current Run. A separate `run status` check
cannot reserve that Run for a later command.

The [local disposition commands](runs.md#local-drafts) always require both
destination flags. For `shelve` and `abandon`, `--expect-run` alone
previews the disposition. Only confirmation takes the write locks
and releases the pointer.

**If a receipt is lost**, first check the original JSONL and
`art --json run status`. Check `art --json run deferred` for a deferral.
If the write is present, verify its contents. For an end, check the status
and times and [clear only a matching leftover pointer](#release-a-pointer-after-the-run-ended).
If still needed, repeat the same guarded command, including the original
OID, source, bounds and execution ID as applicable. Never replace the saved
ID with the one from a later status check. If the pointer still names
the ended Run, a retry with the same status returns `already_ended: true`,
preserves the original end declaration and clears the matching pointer.

Malformed IDs in `--expect-run` return `invalid_expected_run` with exit
code 2 and `retry: "never"`. Correct the ID before trying again.
The following refusals exit with code 1 and return `retry: "verify_target"`
in JSON. They leave Run files and pointer ownership unchanged.

| Code | Recovery |
| --- | --- |
| `no_active_run` | The pointer is absent. Check the saved records for completion and retain any `interrupted_start` notice. |
| `active_run_mismatch` | Another Run owns the worktree. Leave it alone and reconcile the original Run separately. |
| `handoff_pending` | [Resume the handoff](runs.md#hand-off-a-worktree) with its original evidence and `resume_selection`. |
| `active_run_ended` | A guarded link, import or deferral found a terminal record. Verify it before cleanup. Use explicit targeting for authorized late evidence. |
| `run_status_mismatch` | The stored end disagrees with `--status`. Verify the original result before clearing the pointer. |

**Older writers.** Check the specific command's `--help`. ART 0.12.1 and
earlier lack this guard. Where supported, use the verified original
`--data-repo`, `--repo`, `--run` and `--year-month` from the outset.
After an explicit end, verify the record and use `run clear-ended "$run"`
only if the same pointer remains. For `defer` or an older command without
explicit targeting, keep exclusive control of the worktree through
verification and writing, or upgrade. Never retry an unguarded write
after losing control of the worktree.

### Git directory discovery

ART finds the Git directory of the current worktree as
`git rev-parse --is-inside-work-tree --git-dir` does. It rejects bare
repositories and Git metadata directories before any write. It finds the
layouts that `git init`, `git clone` and `git worktree add` create in process,
and asks Git itself (`src/git_dir.rs`) in these cases:

- A discovery variable such as `GIT_DIR` or `GIT_OBJECT_DIRECTORY` is set.
- The start directory passes through a symbolic link.
- The nearest `.git` is not a Git directory by Git's test.
- The repository sets `core.worktree`, sets `core.bare` to anything but
  false, or includes other configuration.
- The repository declares a format version above 1 or an extension other than
  `objectformat`. Whether the Git on `PATH` supports it is for Git to say.
- The walk would cross a file system boundary.

On Unix, the Git directory and the shared directory of a linked worktree may
have names that are not UTF-8. ART preserves the path bytes in `.git` and
`commondir` files and in Git's output. As Git does, it strips trailing CR and
LF bytes from path files and keeps spaces. The Git directory only locates the
pointer on disk. The data repository path stored in the pointer and paths
returned in JSON still have to be valid UTF-8.

### If the data branch changes during an import

Imports and commit links without `--run` require the original JSONL. After
ART has parsed the input, it takes the Run lock and checks the recorded start
against the pointer. It checks the original bytes again before it replaces the
file or reports that all events were duplicates. End and pointer cleanup also
require the original record.

If the file disappears or changes, keep the pointer. Restore the data branch
that holds the original JSONL, verify it against `art --json run status` and
[retry with the original ID](#guard-a-write-to-the-active-run). Do not create
an empty JSONL or add `--run` to bypass the check. An explicit import or
commit link can create a file. A producer ID registered before a failed
commit can be reused on retry.

Do not switch data branches while ART is writing. Git does not honor the Run
lock and can change a path between the final check and the rename.

### Startup and failure recovery

Start, end without `--run`, `defer`, `clear-ended`, confirmed [local
draft operations](runs.md#local-drafts) and writes with `--expect-run` take an exclusive
`<git-dir>/art/active-run.json.lock` before they read the pointer, and then
the Run file lock. Each linked worktree has a pointer lock of its own. Start
exits with code `1` and writes no new Run if the Git directory cannot be
resolved, the lock is held, or a pointer exists or cannot be read.

Start writes the new `run_started` record and then publishes the pointer
atomically. If publication fails, it tries to remove only that new record
while it still holds both locks. Check the diagnostic and `art run status`,
and retry only after you have fixed the cause and confirmed that the record is
gone and the worktree idle. If the removal failed, keep the reported record
for recovery.

Before repeating an interrupted command, [verify the target and the saved result](#guard-a-write-to-the-active-run).
The next command takes over a lock that the
killed process left
([architecture section 6.8](../architecture/local-state.md#lock-files)). It never takes over a
lock that a process still holds, and refuses in two cases with exit code `1`:

| Code | Meaning |
| --- | --- |
| `lock_held` | Another process holds the lock. Retry when it has finished. |
| `lock_unverified` | ART cannot tell whether the holder of the lock file has exited. Check the running processes, the pointer and the JSONL. Delete the named file only after you have confirmed that no ART process is writing. |

A lock file is unverified if it comes from:

- ART 0.10.0 or earlier;
- ART on another system that reaches the same files, such as WSL;
- ART that writes the same records through
  [another data repository directory](configuration.md#linked-record-directories);
- a process killed while it took a lock on a file system without hard links,
  which leaves an empty file.

A start that was killed after it wrote the Run and before it published the
pointer leaves an open Run that no pointer names. The next command that takes
the pointer lock reports it once. Start prints a note on stderr, also with
`--quiet`; with `--json`, it adds `interrupted_start` with `run_id`,
`year_month` and `jsonl_path`. A command that fails, such as an end without an
active Run, adds it to its error. ART keeps the record. Check the original
Run and its work items. If linked, it can be ended with
`art run end --run <RUN_ID> --year-month <YYYY-MM> --status cancelled`.
An unlinked start without a pointer already leaves the worktree free.
Keep the record. Only link it explicitly with `run link-task --run` if
a real work item exists. [Local drafts](runs.md#local-drafts) require an active
pointer for the original release.

If ART cannot read the record at that moment, it reports the Run all the same
and gives the reason, in JSON as `unverified`. A missing file counts as never
written only if the data repository still declares the dataset. Otherwise, as at
the empty mount point of an unmounted disk, the reason is
`data_repo_unavailable`. Whether the start wrote the record is then unknown.
Keep the ID, and check `jsonl_path` when it is readable again: the lock file
that named the Run is gone.

Never bypass a live lock or discard a damaged pointer.

Releases before `v0.3.0` do not honor the worktree lock and can replace a
pointer without warning. Do not mix them with later releases in one worktree.

### Release a pointer after the run ended

An explicit end leaves the pointer in place, and an interrupted end without
`--run` can leave a pointer after it wrote `run_ended`. In the original
worktree, check `art --json run status` and the JSONL at the saved
destination. Confirm who owns the Run and set `$run` to the original ID. For
an older pointer with a relative data repository, return to the directory used
at start.

```sh
art --json run clear-ended "$run"
art --json run status
```

Cleanup requires one matching `run_started` and one later `run_ended` in the
saved Run file, and verifies the ID, role, harness, version and start time. An
open Run, another pointer or an ambiguous record stops it. Success returns
`already_ended: true` with the saved `status`, `ended_at_ms` and
`wall_time_ms`, and leaves the JSONL unchanged. Verify that `active` is null
before you start again.

An end without `--run` and with the same status also recognizes an existing
terminal event and preserves all its fields. Use `clear-ended` for recovery:
it requires the expected ID and can never append a terminal event.

### Migrate an older Run month

If an older build started a Run with a nonstandard month, finish the Run
before you upgrade. Work in the original worktree, with the build and the data
branch that started the Run.

1. Check `art --json run status` and confirm the original Run and JSONL. When
   the work is complete, retain exclusive control of the worktree and run
   `art run end` without `--run`, with the actual status and coverage.
   Verify that `active` is null and that the file has one end event.
2. Stop all writers and move the complete JSONL into the correct `YYYY-MM`
   directory. Stop if another copy exists.
3. Upgrade ART, validate the data and check the rebuilt event count.

If you have already upgraded and moved the intact file from `YYYY/MM` to
`YYYY-MM`:

1. Verify that the old path is absent.
2. If the Run is still open, end it explicitly with the original
   `--data-repo`, `--repo` and `--run`, the corrected `--year-month` and the
   actual outcome.
3. In the original worktree, run `art run clear-ended <RUN_ID>` and check
   `art --json run status`.

Only `clear-ended` accepts the old split month in the pointer. It still checks
the original identity and the terminal event, and refuses to clear while both
files exist. It never moves files or rewrites the JSONL.

### Recover an older Windows pointer

If the pointer stores a drive-relative data repository such as `C:records`,
return to the original working directory on that drive. Verify who owns the Run
and locate the original JSONL. Set `$data` to the absolute path of the data
repository and `$run` to the saved Run ID. For a Run that already has a
terminal event, use:

```sh
art --data-repo "$data" --json run clear-ended "$run"
art --json run status
```

For an open Run that is ready to finish, pass the same absolute `--data-repo`
to `art run end --expect-run "$run"` with the actual outcome and coverage. Both
commands require that the old path resolves to the given directory and that
the original record matches the pointer. Stop if you cannot establish the
directory or if events were split across files. Never edit the pointer to
bypass a check.
