# Reconcile and verify

Keep the original `$repo`, `$data` and `$task` after the active pointer clears,
and use only verified, non-sensitive identifiers. Sync writes local records and
can replace an existing PR or task file, so review an existing record first. Omit
free-text notes. Never infer a merge or a closure from a successful Run.

## Record a verified link

Record a repair or retry link only with permission and a verified external
reference. Skip ordinary work. Pass the verified `--repo` and `--data-repo` on
every command.

1. **Choose the scope.** A Run dedicated to one repair or retry is linked as a
   whole after it ends. For a mixed Run, read
   `report links "$task" --run "$run" --json --minify` and copy the complete
   candidate references of requests that you confirmed independently. Never
   select by token count, timestamps or output order alone. If the relationship
   is verified but its scope is uncertain, record it as `unmeasured`.
2. **Prepare a private batch** outside the data tree, following the
   [link contract](https://github.com/illusion-tech/agent-run-tracker/blob/v0.13.0/docs/cli-design.md#repair-and-retry-evidence).
   Name an explicit review ID and round, or an independent review Run. A retry
   needs a distinct previous Run. Keep the source and the decision separate.
   Leave out comments, private paths, prompts and usage totals.
3. **Check, then record.** Look for conflicts and compare the expected subtotals
   with `sync links --file "$file" --dry-run --json`. Then confirm the returned
   digest with `sync links --file "$file" --expect "$preview"`. On a mismatch, go
   back to the original evidence.
4. **Verify.** Read `report links "$task" --json --minify` again and validate
   locally. Keep stale history, and correct a link with an explicit revocation.
   Before you share association records, review everything that would be
   published and obtain separate permission.

## Record an observed outcome

### A merged pull request

After a rebase merge, work in the business repository, with both histories
available. Set `$prRange` to the final base and head OIDs of the PR, and
`$mainRange` to the mainline OIDs immediately before and after the merge, each
written `before..after`.

```sh
art --repo "$repo" --data-repo "$data" --json sync pr --pr "$pr" --pr-range "$prRange" --main-range "$mainRange" --task "$task"
```

Add what the review history proves:

- `--rework-rounds N`: the number of feedback rounds that led to revisions,
  `0` included when confirmed.
- `--first-review-passed true` or `false`: the outcome of the first independent
  review.

An omitted value is recorded as `null`, also on a resync, so pass each known
value again.

Require `total_commits` to match the expected nonzero count and `resolved` to
equal it: a successful command can write unresolved mappings. Check
`unresolved_reason` and the final ranges. Leave ambiguous or squashed commits
unresolved. Never make up a `main_oid` or a review outcome.

**If the PR branch was itself rebased**, a Run can hold commit names from before
the rebase. The PR counts do not show such a link, so also compare
`run_links.resolved` with `run_links.total`. For example, PR commits 2/2 and Run
links 1/2 with `rewrite_conflict` leave one link open.

Read `art --json report doctor` before adding evidence. In `unresolved_commits`,
match the Run and full OID. Check `rewrite_candidates` for a PR, `first_oid`
and `final_oid`. The candidate PR is a lead only. Keep the link's own
`pr_number` and reason separate. A `chain_reason` identifies a failure of
the whole path. It cannot tell you which step failed. Never append a suffix
to a chain already supplied for the same Run and final commit.

If `chain_reason` is `null`, Git verified the chain. Check `projection_reason`
and restore missing data or resolve competing claims before rebuilding.
With older clients, inspect the PR's `commit_rewrites` directly. For a
missing or incorrect chain, verify that the commit survived the rebase first.

1. Compare the OID that the Run linked with the commits of the final PR, and keep
   the earlier commits available: save the old tips locally before a force-push.
   If a shallow fetch leaves `rewrite_object_missing`, also fetch the tip's parent.
2. Check `art sync pr --help` for `--rewrite`. An older client cannot backfill
   these links.
3. Sync again with one chain per Run and final commit, which names every
   intermediate full OID in order. For a Run linked to both earlier versions, add
   `--rewrite "$run:$old:$middle:$final"`. Resupply the task and the known review
   facts.
4. Add `--keep-base "$old"` only after you have verified that **every** conflicted
   file kept the new parent's contents. Otherwise keep the diagnostic.

On a later sync of the same landing:

- A verified chain persists, even if another PR competes or a Run file is missing.
  Restore the data and rebuild. Only an attempt with a stored Git failure can be
  omitted to discard it.
- If a chain is confirmed to be on the wrong PR, first verify that the old objects
  are still available. Then resync that PR with its correct ranges and
  `--drop-rewrite` plus the exact stored chain, and sync the right PR with
  `--rewrite`.

Never edit the Run or add another link to conceal the gap.

### An issue closed without a pull request

Use the actual issue number, and only for a confirmed closure:

```sh
art --repo "$repo" --data-repo "$data" --json sync task --issue "$issue" --task "$task" --status closed
```

Skip sync while the task is open, or when it has no PR or issue.

## Check the data and reports

### Validate

```sh
art --json validate "$data"
```

Always pass the verified root. Validation covers all of it. Compare `ok`,
`files_checked` and `events_checked` with the records you expect, and check that
this Run is at `data/v1/repos/<repo>/runs/<year_month>/<run_id>.jsonl`. Stop if a
write is followed by zero checked files or a missing Run.

### Choose the cache

**Do this before any report, `run list` or `sync rebuild`.** These commands can
delete and recreate an existing SQLite file. Without a `default_db_path` in the
config, reports and lists need no `--db`: later versions than 0.13.0 keep a
cache in the ignored `.art/projections/` of the data repository and reuse it
while the data is unchanged. Older versions build the index in memory. With a
`default_db_path`, pass `--db "$cache"` to every query, with a verified,
disposable, private path that only this project uses. Never point it at source
data or a shared database.

JSONL and the PR and task JSON files are authoritative. Only if you need a
persistent index, build one at an approved disposable path and keep it private:

```sh
art --repo "$repo" --data-repo "$data" --json sync rebuild --db "$cache"
```

### Read a summary

Omit the task report for a Run without a work item.

```sh
art --repo "$repo" --data-repo "$data" report task "$task" --compact
art --repo "$repo" --data-repo "$data" report summary --compact
art --repo "$repo" --data-repo "$data" report doctor --compact
```

Check the expected Run count, coverage and warnings. A successful Run can have
partial coverage. Keep observed values apart from unknown totals: an observed
amount is a lower bound. Pretty and Compact show the same selection of examples,
so a row that is absent there can still exist.

### Select task fields

Select the decision and its evidence together. If `--fields` is missing
from `art report task --help`, use [full results](#read-full-results).

```sh
art --json --minify --repo "$repo" --data-repo "$data" report task "$task" --db "$cache" \
  --fields total_runs,complete_runs,total_tokens,metric_coverage.total_tokens,uncertain_coverage
```

Read `metric_coverage.total_tokens.state` and `reasons`. A lower bound
of zero with `total_tokens: null` leaves the total unknown. Only
`exact` establishes a total. A metric with `unknown` or `not_applicable`
has no value. An unselected field says nothing.

1. Check warnings with `--fields coverage_warnings --limit 5`.
2. Find a full ID with `--fields runs --limit 5`. Use
   `report runs "$task" --run "$run"` with the same dataset for its
   [Run details](#inspect-one-run).
3. Check attribution with
   `--members --fields member_work.tasks,member_work.members --limit 5`.
   Additional `--include-task` items affect the member union only.

For steps 1 to 3 replace the field list and its flag in the first
query. Page one collection at a time. Check `page.total` and
`page.returned`, then repeat with `--offset` set to `page.next_offset`
until it is null. An empty member list can be absent. Each invocation
reads the data again. Keep the snapshot and build fixed, and never add
whole-task amounts across pages. For changing data, take one full report.

### Read full results

For every row, total and warning in one snapshot, use JSON. `--minify` puts the
whole object on one line. It works only with reports and `--json`, and not
together with `--compact` or `--pretty`.

```sh
art --json --minify --repo "$repo" --data-repo "$data" report task "$task"
art --json --minify --repo "$repo" --data-repo "$data" report summary
art --json --minify --repo "$repo" --data-repo "$data" report doctor
```

Check the exit code before you parse stdout. A second query reads the current
files again, so keep the first JSON if you need one snapshot. In the doctor
report, look at these fields even on exit `0`:

| Field | Meaning and action |
| --- | --- |
| `completeness_gaps` | Runs that miss records. |
| `lower_bound_runs` | Runs whose totals are lower bounds. No action is needed. For a Claude Code transcript Run, `coverage_checks` names the coverage checks it does not pass; importing a missing subagent file or compaction log into the Run can satisfy them. |
| `open_runs` | Runs that started more than a day ago and never ended. Close a deferred Run with `art run finalize --run <RUN_ID>` where its deferred record is, and end any other. |
| `unresolved_commits`, `missing_rework_rounds` | Links and PR records to complete from Git and review history. A `0` recorded by a release before 0.3.0 may be a default, not a confirmed zero. |
| `unregistered_models` | Observed models that the registry does not know. |
| `member_gaps.results` | Check missing delivery, adoption and independent review separately. Recheck detached receipts and conflicts against the original members. |

When the installed release emits `metric_coverage`, inspect it on the
task, Run, breakdown, whole-Run comparison slice or repository you are
reporting. Read `value` only for `exact` or `lower_bound`. Keep `unknown`
and `not_applicable` distinct. Report `measured`, `eligible` and affected
counts in `reasons` for the metric in question. A Run can be partial and
still have an exact token total. A verified zero is a measurement.

For a comparison with `member_scope`, take the sample from
`member_work.analysis.model_quality`. If the installed build omits that
field, report the corrected sample as unavailable. Use
`included.model_quality` for the original whole Runs. Report
`eligible_requests` out of `observed_requests`, the unattributed count
and `excluded` reasons for the same scope as the investment. Use
only confirmed outcomes with a verified model for model success rates.
Keep measured failures and unattributed work in the investment totals.
Read `member_work.assigned` as a subtotal. If `member_work.total_tokens`
is null, check both per-acceptance rates for `lower_bound` before quoting
a group total or comparing costs.

### Compare parts of a work item

```sh
art --json --minify --repo "$repo" --data-repo "$data" report breakdown "$task" --by status
```

Pick `role` (the default), `harness`, `model`, `status`, `runtime`,
`agent` or `reported-model`. Use `--by all` to include the available
execution distributions. An agent key combines the Run ID and local agent reference.
Keep work without an execution binding unassigned even if the Run has a
declared root engine. Never add different distributions together or sum
work item totals that share Runs.

For bound T3 requests read `model_evidence.configured`, `requested`
and `provider_reported` as three views of the same calls. Never add
them together. Use the provider view for execution estimates. Treat
configured and requested estimates as separate hypothetical scenarios.
In a comparison, inspect `member_work.plan_assessment.dimensions` for
coverage and conflicting assignments. A match on one axis alone cannot
establish compliance with the full strategy. Check the token basis
before comparing amounts and verify the frozen outcome denominator.
Check `routing_differences` and `usage_conflicts`. An independently
verified exact request count can coexist with partial usage, and an
exact token total can coexist with an unknown count. A shared Run's
inventory cannot tell you how many requests belong to each work item.

- Use the whole task as the denominator only if both values are exact and the
  total is positive. Never subtract two lower bounds.
- The model label of a snapshot does not establish its share of tokens.
- Add `--same-clock` only for clocks verified to be comparable. Report the wall
  sum with its record count, and check `timing.unavailable_reason` and any
  conflicts before you use the timeline. Parallel time counts each overlap once.
  Extra coverage counts the other Runs active at the same time. Neither proves
  time saved.
- Read PR rework rounds apart from the optional `linked` subtotals, and use
  `union` to count work in both categories once.
- Keep `null`, measured zeros and lower bounds distinct. Do not query more Runs
  to infer missing associations.

### Inspect one Run

With the work item and the complete Run ID, request only that row for exact wall
time, harness, model evidence and token counts:

```sh
art --json --minify --repo "$repo" --data-repo "$data" report runs "$task" --run "$run"
```

Instead of `--run "$run"`, use `--failed-or-cancelled` for all failures,
cancellations and aborts, or `--incomplete` for coverage gaps. A Run without any
usage can declare `complete`, which `--incomplete` leaves out: find it with
`--unmeasured` where `report runs --help` lists it. Combined selectors narrow the result. Check `matched_runs` and the full ID before you act, and stop
on zero matches instead of fetching the whole report or trying another work item.
`total_runs` is the size of the work item.

Read `direct` and `tree_records` separately. Never sum rows to reconstruct task
totals, assign the totals of a work item to one Run, or derive token shares from
model record counts.

## Publish authorized records

<a id="before-you-publish"></a><a id="preview-the-publication"></a><a id="check-where-the-push-goes"></a><a id="check-the-affected-pull-requests"></a><a id="decide-whether-to-continue"></a><a id="publish-after-approval"></a><a id="if-publishing-fails"></a>

Preview the exact destination and options. Review all selected files and affected branches before asking for approval. [Open the procedure](publication.md).

## Handle errors locally

| Exit | Action |
| --- | --- |
| `0` | Check the fields described above. Success alone proves neither coverage nor a complete PR mapping. |
| `1` | Check the configuration, Git context, file access and locks. Inspect the current state before you retry a write. |
| `2` | Stop the write or publication. stderr holds a CLI usage error or `kind: "validation"`. Correct the syntax with `--help`. For data violations or conflicting events, fix the source or binding, then inspect and validate again. |

Keep stdout for detailed checks or earlier watch receipts even on failure.
With `--json`, read one object per stderr line. Warnings carry `warning`.
On failure the last object with `diagnostic_version: 1` gives `phase`,
`kind`, `code`, `retry`, `outcome` and `steps`. Keep diagnostic text local.

- For `retry`, bound retries of the same call. For `wait`, wait for the
  condition to clear. Leave other writers' locks in place.
- For `preview`, repeat the preview and review the selection. For
  `verify_target`, reconcile the intended target and all completed or unknown
  steps. Always do this for `partial` and `unknown` outcomes.
  For `run_not_found`, check the dataset, Run ID and month. For
  `member_destination_mismatch`, check every push URL against the reviewed
  destination. For `missing_member_endpoint`, verify which related Run the
  baseline needs. Review a fresh preview after correcting the target.
  If `run finalize` reports `deferred_cleanup_failed`, check `run_end`.
  Both `completed` and `already_done` mean the end is recorded. Repair the
  cleanup condition and repeat `finalize` for that Run. During publication,
  `other_base_merge_pending` requires checking the other pull request.
  Consent for the requested base cannot authorize that other merge.
- For `authorize`, obtain specific consent before proceeding. For `never`,
  stop automatic retries. Never change an ID to get past a failed check.
- Older releases may return text or an unversioned object. Stop automatic
  retries if the version or guidance is missing or unfamiliar.

## Release an unlinked Run locally

<a id="recover-a-lost-receipt"></a><a id="recover-a-saved-run"></a><a id="link-a-commit"></a><a id="import-or-replay-a-log"></a><a id="end-the-run"></a><a id="clear-a-pointer-after-end"></a>

Distinguish an unlinked draft, a lost receipt and a saved Run. Check the original owner before making a change. [Open the procedure](recovery.md).
