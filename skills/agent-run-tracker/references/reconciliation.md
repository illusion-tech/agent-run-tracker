# Reconcile and verify

Keep the original `$repo`, `$data` and `$task` after the active pointer clears.
Use only verified, non-sensitive identifiers. Sync writes local records and
can replace an existing PR or task file. Review an existing record first.
Omit free-text notes and never infer a merge or closure from a successful run.

## Record an observed outcome

After a rebase merge, work in the business repository. Use the final PR
base and head OIDs and the mainline OIDs immediately before and after the
merge. Preserve access to both histories. Set `$prRange` and `$mainRange`
to the corresponding `before..after` ranges.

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

Always pass the root. In 0.2.1 bare `validate` ignores `ART_DATA_REPO`.
Check `ok`, `files_checked` and `events_checked` against the expected records.
Validation covers the whole root. Verify this run under
`data/v1/repos/<repo>/runs/<year_month>/<run_id>.jsonl` as well. Zero checked
files after a write or a missing run is cause to stop.

**Check the cache path before any report, `run list` or `sync rebuild`.**
These commands can delete and recreate an existing SQLite file. When no
`default_db_path` is set, reports and lists use memory. Otherwise pass
`--db "$cache"` to each query with a verified disposable, private path
dedicated to this project. Never point it at source data or a shared database.

```sh
art --repo "$repo" --data-repo "$data" --json report task "$task"
art --repo "$repo" --data-repo "$data" --json report summary
art --repo "$repo" --data-repo "$data" --json report doctor
```

Omit the task report for an unassigned run. Verify the run count and coverage.
Inspect `completeness_gaps` and `unresolved_commits` even on exit 0.
Only if a persistent index is needed, rebuild at an approved disposable path.

```sh
art --repo "$repo" --data-repo "$data" --json sync rebuild --db "$cache"
```

JSONL and PR/task JSON are authoritative. Keep the SQLite cache private.
Before any authorized publication, review the exact data diff and validate
again. Local validation does not grant permission to share.

## Handle errors locally

| Exit | Action |
| --- | --- |
| `0` | Check the operation-specific fields above. Success alone proves neither coverage nor a complete PR mapping. |
| `1` | Check configuration, Git context, file access and locks. Inspect current state before retrying a write. |
| `2` | Stop the write or publication. Check stderr for a CLI usage error or `kind: "validation"`. Correct syntax using `--help`. For data violations or conflicting events, fix the source or binding and inspect and validate again. |

Parameter errors can produce plain stderr even with `--json`. Keep diagnostic
text local. Never bypass a failed check by changing an ID.

For a deliberate operation on a saved run, verify the original record first.
Pass both global destination flags and `--run "$run" --year-month "$month"`
to the run-scoped command. Explicit `--run` bypasses the active destination
and otherwise defaults to the current UTC month. In 0.2.1 explicit
`run end --run` leaves the worktree pointer untouched. To finish the verified
active run, use the ordinary end command without `--run`.
