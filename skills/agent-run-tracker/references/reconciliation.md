# Reconcile and verify

Keep the original `$repo`, `$data` and `$task` after the active pointer clears.
Use only verified, non-sensitive identifiers. Sync writes local records and
can replace an existing PR or task file. Review an existing record first.
Omit free-text notes and never infer a merge or closure from a successful run.

## Record a verified link

Skip ordinary work. Require permission to record and a verified external
reference. Check `art sync links --help` and `art report links --help`.
Supply the verified `--repo` and `--data-repo` on every command.

1. For a dedicated repair or retry use the ended Run directly. Use
   `report links "$task" --run "$run" --json --minify` only for a mixed
   Run. Copy complete candidate references for independently confirmed
   requests. Never select by token count, timestamps or output order alone.
   Keep a verified relationship with uncertain scope as `unmeasured`.
2. Prepare a private batch outside the data tree following the
   [link contract](https://github.com/illusion-tech/agent-run-tracker/blob/v0.8.0/docs/cli-design.md#repair-and-retry-evidence).
   Use an explicit review ID and round or an independent review Run.
   A retry needs a distinct previous Run. Keep the source and decision
   separate. Exclude comments, private paths, prompts and usage totals.
3. Check `sync links --file "$file" --dry-run --json` for conflicts and
   expected subtotals. Confirm with `sync links --file "$file" --expect "$preview"`
   using the returned digest. On mismatch recheck the original evidence.
4. Re-read `report links "$task" --json --minify` and validate locally.
   Preserve stale history and use explicit revocation for a correction.
   Review the complete publication scope and obtain separate permission
   before sharing association records.

## Record an observed outcome

After a rebase merge, work in the business repository. Use the final PR
base and head OIDs and the mainline OIDs immediately before and after the
merge. Preserve access to both histories. Set `$prRange` and `$mainRange`
to the corresponding `before..after` ranges.

Check `art sync pr --help` and the review history. Add `--rework-rounds N`
for the number of feedback rounds that led to revisions, including `0`
when confirmed. Add `--first-review-passed true` or `false` if the first
independent review outcome is known. Supply each known value again on
resync. The offline command below records both as `null` when omitted.
If help shows `[default: 0]` for rounds and the count is unknown, use
a build that supports `null` before syncing. Releases before `v0.3.0` have
the zero default. Check that the data repository's validator accepts
`null` before publishing.

```sh
art --repo "$repo" --data-repo "$data" --json sync pr --pr "$pr" --pr-range "$prRange" --main-range "$mainRange" --task "$task"
```

Require `total_commits` to match the expected nonzero count and `resolved`
to equal it. A successful command can write unresolved mappings. Check
`unresolved_reason` and the final ranges. Leave ambiguous or squashed
commits unresolved. Do not fabricate `main_oid` or review outcomes.

For a confirmed issue closure without a PR, use the actual issue number.

```sh
art --repo "$repo" --data-repo "$data" --json sync task --issue "$issue" --task "$task" --status closed
```

Skip sync if the task is still open or has no applicable PR or issue.

## Check the data and reports

```sh
art --json validate "$data"
```

Always pass the verified root. Bare `validate` ignores `ART_DATA_REPO` in
releases before `v0.3.0`. Later builds may use it ahead of the user default.
Check `ok`, `files_checked` and `events_checked` against the expected records.
Validation covers the whole root. Verify this run under
`data/v1/repos/<repo>/runs/<year_month>/<run_id>.jsonl` as well. Zero checked
files after a write or a missing run is cause to stop.

**Check the cache path before any report, `run list` or `sync rebuild`.**
These commands can delete and recreate an existing SQLite file. When no
`default_db_path` is set, reports and lists use memory. Otherwise pass
`--db "$cache"` to each query with a verified disposable, private path
dedicated to this project. Never point it at source data or a shared database.

Choose the report you need. Omit the task report for an unassigned run.
For a quick read by an agent, use `--compact` when listed in
`art report --help`. Omit it on older builds. For a person reading the
report, omit format flags to get the default view (Pretty on current builds).

```sh
art --repo "$repo" --data-repo "$data" report task "$task" --compact
art --repo "$repo" --data-repo "$data" report summary --compact
art --repo "$repo" --data-repo "$data" report doctor --compact
```

Check the expected Run count, coverage and warnings. A successful Run can
have partial coverage. Keep observations separate from unknown totals.
Model records can include snapshots. Check older zero rework counts against
review history. Pretty and Compact show the same examples and counts.

For a role, Harness, model or execution outcome distribution, check for
`breakdown` in `art report --help`. Pick just one dimension. Keep a verified
`--db "$cache"` if applicable. For example, to measure the failed group use

```sh
art --json --minify --repo "$repo" --data-repo "$data" report breakdown "$task" --by status
```

Use `--by role` (default), `harness` or `model` for those questions.
`--by all` reads all four distributions together when needed. Never add them
or sum linked work item totals that share Runs. Use the whole task as the
denominator only if both values are exact and the total is positive.
Observed amounts are lower bounds. Never subtract two bounds. Model labels
on snapshots cannot establish shares. On builds without this query, use
Task and targeted Run details, keeping overlapping trees separate.

Keep `--same-clock` off unless the caller has verified comparable clocks.
Report wall sum with its record count. Check `timing.unavailable_reason`
and any conflicts before using the timeline. Parallel time counts each
overlap once. Extra coverage counts additional simultaneous Runs. Neither
proves time saved. Read the PR rounds separately from the optional
`linked` subtotals. Use `union` to avoid counting the intersection twice.
Keep nulls, measured zeros and observed lower bounds distinct. Do not
query more Runs to infer missing associations.

When you have the work item and the complete Run ID, check for `runs` in
`art report --help`. Request just that row for exact wall time, Harness,
model evidence or token measurements. A Compact Task summary can supply
the ID when you still need to locate a Run. It shows selected examples,
so absence from the summary does not prove absence from the work item.

```sh
art --json --minify --repo "$repo" --data-repo "$data" report runs "$task" --run "$run"
```

For all failures, cancellations and aborts use `--failed-or-cancelled` in
place of `--run "$run"`. For effective coverage gaps use `--incomplete`.
Combining selectors narrows the result. Check `matched_runs` and the full
ID before acting. Stop on zero matches. Do not silently fetch the whole
report or probe another work item. `total_runs` is the work item size.

Read `direct` and `tree_records` separately. Never sum rows to reconstruct
Task totals. Treat observed counts as lower bounds and nulls as unknown.
Model record counts alone do not establish token shares. On older builds
use `art --json --repo "$repo" --data-repo "$data" run list --task "$task"`
and match the exact ID locally for ordinary Run fields. An exact status can
also be selected with `--status`. This list does not have the new usage
breakdown. Do not assign work item totals to one Run.

For all rows, totals, warnings or one complete snapshot, go straight to
the corresponding full report. Choose one command and preserve any
verified `--db "$cache"` argument.

```sh
art --json --repo "$repo" --data-repo "$data" report task "$task"
art --json --repo "$repo" --data-repo "$data" report summary
art --json --repo "$repo" --data-repo "$data" report doctor
```

When sending the full report to an agent, check `art report --help`.
If it lists `--minify`, add it to the chosen JSON query on the first call,
for example `art --json --minify --repo "$repo" --data-repo "$data" report task "$task"`.
This form removes indentation and keeps all rows and warnings in one JSON
object. Keep any verified `--db "$cache"`. Older builds can use plain `--json`.
Use `--minify` only for reports. Omit `--compact` and `--pretty` in either
JSON form.

Check the exit code before parsing stdout. Even on exit 0 inspect
`completeness_gaps`, `unresolved_commits`, `missing_rework_rounds` and
`unregistered_models` in the doctor report. `lower_bound_runs` lists Runs
whose totals are lower bounds and need no action, such as a Claude Code
transcript Run whose coverage proofs miss a check; `coverage_checks` names
the checks it misses, and importing a missing subagent file or compaction
log into the Run can pass them. `open_runs` lists Runs that started more
than a day ago and never ended, such as a deferred Run nobody closed;
close it with `art run finalize --run <RUN_ID>` where its deferred record
is, or end it. A second query reads the
current files again. For a single snapshot keep the initial JSON.

Only if a persistent index is needed, rebuild at an approved disposable path.

```sh
art --repo "$repo" --data-repo "$data" --json sync rebuild --db "$cache"
```

JSONL and PR/task JSON are authoritative. Keep the SQLite cache private.
Before any authorized publication, review the exact data diff and validate
again. If `art validate --help` lists `--base`, also pass the commit the
publication builds on, such as the fetched default branch of the data
repository.

```sh
art --json validate "$data" --base "$base"
```

Require `base` in the output to name that commit. A violation means that a
published record was rewritten, a published file was removed or moved, or
the dataset declaration changed: restore it from the baseline instead of
publishing. Exit `1` means that the
baseline or the Git working tree could not be checked, which is not a pass.
Local validation does not grant permission to share.

## Publish authorized records

If `art --help` lists `publish` and the project authorized publication,
publish a task after its runs ended and its PR or task record was synced.
Preview first; the preview fetches and writes nothing.

```sh
art --repo "$repo" --data-repo "$data" --json publish --task "$task" --via pr --dry-run
art --repo "$repo" --data-repo "$data" --json publish --task "$task" --via pr --auto-merge
```

Review `files` in the preview: every path must belong to the task, and
`base_current: false` means the remote moved since the last fetch. Use the
`--via` and `--auto-merge` choices of project policy; add
`--merge-method` only where the data repository has no merge queue.
`published: false` with every file `unchanged` means that the baseline
already holds the records; with a `commit`, the branch of the task already
does. Check `pull_request.auto_merge` and `in_merge_queue` as reported, not
as requested: auto-merge that is already on stays on. Exit `2` names a run
that has not ended, a run without a work item, a published record that was
rewritten, or records on the task's branch that the data repository lacks
(`unit_branch_ahead`): fix the cause instead of retrying. On exit `1`, read
the JSON on stderr: `published: true` or a `commit` means the push
happened, and `pull_request` names what is known. If `pull_request` is
absent, publish again, which pushes nothing new and opens or reuses the
pull request; with `pull_request_unknown: true`, check the branch's open
pull requests first. A failed push that names the branch means that another
publication landed first: publish again. The command never changes the
working tree of the data repository and reads no token.

## Handle errors locally

| Exit | Action |
| --- | --- |
| `0` | Check the operation-specific fields above. Success alone proves neither coverage nor a complete PR mapping. |
| `1` | Check configuration, Git context, file access and locks. Inspect current state before retrying a write. |
| `2` | Stop the write or publication. Check stderr for a CLI usage error or `kind: "validation"`. Correct syntax using `--help`. For data violations or conflicting events, fix the source or binding and inspect and validate again. |

Parameter errors can produce plain stderr even with `--json`. Keep diagnostic
text local. Never bypass a failed check by changing an ID.

## Recover a saved run

Locate the original JSONL file under the approved data root. Verify
`$repo`, `$month` and `$run` against its path. Find the single matching
`run_started` event and check its harness and the `task_linked` records of
the Run. Read its `started_at_ms`. Stop if the record is missing or
ambiguous.
Explicit `--run` bypasses the active destination and defaults to the current
UTC month if `--year-month` is omitted.

### Link a commit

Check for an existing link first. Supply the original commit OID explicitly,
from a worktree of the repository where the Run is active (its own, or a
linked worktree), and read back the full `original_oid` that is recorded.
Anywhere else, such as another clone, a fork, or once the Run has ended,
only a full OID is accepted.
Use `--role contributing` for a supporting run.

```sh
art --repo "$repo" --data-repo "$data" --json run link-commit --oid "$oid" --run "$run" --year-month "$month"
```

### Import or replay a log

For a **Codex Desktop session**, keep the original file and producer. Reuse
the saved bounds during [preview and import](ingestion.md#inspect-before-writing).
Use the saved destination, Run and month for the import.

```sh
art --json ingest inspect codex --file "$log" --run "$run" --from-ordinal "$first" --to-ordinal "$last"
art --repo "$repo" --data-repo "$data" --json ingest codex --file "$log" --run "$run" --year-month "$month" --from-ordinal "$first" --to-ordinal "$last"
```

Only run the second command once the preview passes. Restore any original
`--producer-id` and `--finalize` options on both commands. Keep native IDs
private. Stop if the original boundary cannot be established.

For a **dedicated Codex CLI export**, set `$exec` to the execution ID saved
when the output was first imported. Stop if it cannot be recovered: a new
value would publish the same records under new identities. Preserve the
[source boundaries](ingestion.md), including any original Codex
`--counter-start` override.

```sh
art --json ingest inspect codex --file "$log" --run "$run" --execution-id "$exec"
```

Only import after the preview passes the checks in the ingestion guide.

```sh
art --repo "$repo" --data-repo "$data" --json ingest codex --file "$log" --run "$run" --year-month "$month" --execution-id "$exec"
```

For a **Claude Code session transcript**, use the same commands with
`claude-code` and without `--execution-id`. Restore the `--since-ms` and
`--until-ms` saved for this Run and this file on both commands: `--run`
chooses only where records are written, so without them the preview and
import also select the requests of every other Run that shares the
session. Stop if a shared session's original bounds cannot be established.
Add `--finalize` to both only if
the original import used it, or the transcript has stopped growing. A Run
with a `retired_source` notice or warning holds records an earlier version
wrote from stream-json or OTel. They count for nothing; do not delete them.
Import the original session transcript, each subagent file and any
[compaction log](sources/claude_code_transcript.md) separately into that
Run to restore its observed usage. If the transcript is lost or written by
an engine older than 2.1.335, leave the Run as it is: its usage stays
unknown.

```sh
art --json ingest inspect claude-code --file "$log" --run "$run" --since-ms "$start" --until-ms "$end"
art --repo "$repo" --data-repo "$data" --json ingest claude-code --file "$log" --run "$run" --year-month "$month" --since-ms "$start" --until-ms "$end"
```

Drop both bounds only if the original import had none. Check
`pending_requests` and `pending_tools` again: a Run ended with
`missing_response_records` keeps that gap after its pending records are
collected.

The producer and source path never change an identity. For Antigravity, reuse the original range
for preview and import, with the same explicit destination, run and month
on import. For an identical replay, expect zero new events. Verify any
other active pointer stayed unchanged.

### End the run

If `run_ended` already exists, [check for a remaining pointer](#clear-a-pointer-after-end).
Otherwise check
`art --json run status` in the original worktree. Require the original
repository, data root, month, run ID, session and `started_at_ms` to match
before [ending the active run](ingestion.md#finish-once) without `--run`.

**If the pointer is missing, unreadable or mismatched, stop.** Preserve
the record and report the run as unclosed until its original start can be
recovered. Never recreate the pointer or use `run end --run` as a fallback.
Without a matching active ID, releases before `v0.3.0` can write
`run_wall_time_ms = 0` and still pass validation. Explicit ending also
leaves the pointer untouched.

If the local clock is earlier than the saved start, wait for it to catch
up. Before retrying, verify the pointer still matches and no terminal
event was written. Never change the saved timestamps to force an end.

### Clear a pointer after end

Return to the original working directory. Verify one matching start and
one end in the authorized JSONL. If the worktree is idle, cleanup is
complete. If the pointer differs, leave it alone. For a matching pointer,
confirm ownership and check that `art run --help` lists `clear-ended`.
Releases before `v0.3.0` lack this command. Stop if it is unavailable.

For an older Windows pointer such as `C:records`, return to the original
directory on that drive. Verify that the saved path resolves to the
approved absolute `$data`. Include `--data-repo "$data"` in the cleanup
command below, or in implicit end for an open run. Stop if the build
rejects the old pointer, if the root is uncertain or if records were split.

```sh
art --json run clear-ended "$run"
art --json run status
```

Expect `already_ended: true` with the original status and times, then
`active: null`. The command never appends an end or corrects saved metrics.
If a lock is held or a check fails, keep the record and pointer. Ask the
worktree owner to verify no writer is running before removing a stale
lock. Never delete the pointer by hand.
