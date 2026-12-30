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
   [link contract](https://github.com/illusion-tech/agent-run-tracker/blob/v0.12.1/docs/cli-design.md#repair-and-retry-evidence).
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
config, reports and lists build their index in memory. Otherwise pass
`--db "$cache"` to every query, with a verified, disposable, private path that
only this project uses. Never point it at source data or a shared database.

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

Check `art report task --help` for `--fields`. With ART 0.12.1 or an older
build that lacks it, use [full results](#read-full-results). For a small
first query on a supported build, select the decision and its evidence
together.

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

### Before you publish

Review the exact data diff, and validate again against the commit that the
publication builds on, such as the fetched default branch of the data repository:

```sh
art --json validate "$data" --base "$base"
```

Require `base` in the output to name that commit. A violation means that a
published record was rewritten, a published file was removed or moved, or the
dataset declaration changed: restore it from the baseline instead of publishing.
Exit `1` means that the baseline or the Git working tree could not be checked,
which is not a pass. Local validation does not grant permission to share.

### Preview the publication

Publish a task after its Runs ended and its PR or task record was synced. Take
`$via` (`pr` or `push`) from project policy. The preview reads remote refs
and compares local Git objects. It fetches no objects and writes nothing.

```sh
art --repo "$repo" --data-repo "$data" --json publish --task "$task" --via "$via" --dry-run
```

In a partial clone, check for `art_pin.reason: pin_unavailable`. If Git
lacks objects needed for comparison, obtain them with authorization and
repeat the preview. Do not publish yet. Save the top-level `selection`
locally as `$selection` for every changed candidate. Older releases can
lack this check. Verify
the pinned CLI before relying on it. Preview with the exact intended
options, including any separately authorized auto-merge and merge method.
Set `$remote` and `$branch` to the `remote` and `branch` of the result, and check:

- `base_current` must be `true`. Otherwise the remote has moved: run
  `git -C "$data" fetch "$remote"` and preview again.
- `files` must hold only what you mean to publish. `--task` selects every Run
  linked to the task, including Runs shared with other tasks, and the PR, task
  and link records; `--run <RUN_ID>` selects one Run file.
- Read the actual change of every file that is not `unchanged`: the whole file if
  it is `added`, otherwise its difference from the commit in `base`.
- Check any `member_scope.affected_tasks` and `required_runs` for work
  outside the requested task. Confirm that `member_scope.selection`, when
  present, matches the top-level selection.

If every file is `unchanged`, the baseline already holds the records and there is
nothing to publish.

### Check where the push goes

`art publish` looks up pull requests in the repository of the first fetch URL, but
Git pushes to every push URL of the remote. List them all:

```sh
git -C "$data" remote get-url --all "$remote"
git -C "$data" remote get-url --push --all "$remote"
```

Each command must print exactly one URL, and both must name the intended data
repository. Without `--all`, Git shows only the first URL. For a repository on
GitHub, set `$host` (such as `github.com`), `$owner` and `$name` from these URLs.
With `--via pr`, `art` also checks the URLs itself before anything is fetched: it
stops unless every URL is HTTPS at the default port or SSH and every push URL names
the repository of the fetch URL.

### Check the affected pull requests

A push to a branch updates every open pull request from it. Leaving out
`--auto-merge` does not turn off auto-merge that is already on, so the push alone
can get the records merged. Reading the state after the push is too late.

List every open pull request whose head is `$branch`, with either `$via`. Always
give `--hostname`, also for github.com: without it, `gh` asks the host in
`GH_HOST` when that is set, which can hold another repository of the same name:

```sh
gh api graphql --hostname "$host" --paginate -f owner="$owner" -f name="$name" -f ref="refs/heads/$branch" -f query='
  query($owner: String!, $name: String!, $ref: String!, $endCursor: String) {
    repository(owner: $owner, name: $name) {
      nameWithOwner
      ref(qualifiedName: $ref) {
        associatedPullRequests(states: OPEN, first: 100, after: $endCursor) {
          totalCount
          pageInfo { hasNextPage endCursor }
          nodes { number url baseRefName isInMergeQueue autoMergeRequest { enabledAt } }
        }
      }
    }
  }'
```

The query starts from the branch, so it also finds pull requests into another
branch, into the upstream repository of a fork, or into another fork. `gh pr list`
and `art publish` do not: they see only pull requests into this repository.
`--paginate` prints one JSON object per page.

With `--via pr`, `art` makes a check of its own before it pushes to a branch that
already exists. It lists every open pull request from the branch
in the data repository through the REST API, into any base, and stops with exit
`1` and nothing pushed when one has auto-merge on or is in the merge queue,
unless `--auto-merge` was given and it is the pull request into `base_branch`, or
when it cannot read the merge queue. It never updates an existing branch of a
fork, whose pull requests can be in other repositories. It does not see a pull
request from the data repository into one of its forks; the query above does. A
refusal is not permission to retry with `--auto-merge`. The query needs GraphQL;
where only the REST API is available, see the next section.

### Decide whether to continue

Continue only if every row holds, or the REST-only case below applies. Otherwise
stop before the push, tell the user what you found, and change no setting of a
remote or pull request without permission.

| Check | Continue | Stop |
| --- | --- | --- |
| Fetch and push URLs | One of each, both of the intended repository | Several URLs, or two repositories |
| Query | Exit code `0`, no `errors`, and `nameWithOwner` is the intended repository | It fails, or names another repository |
| Pages | The last page has `hasNextPage: false`, and all pages together hold `totalCount` pull requests | A page or a pull request is missing |
| Pull requests | None (`ref: null` means that the branch does not exist yet), or `isInMergeQueue: false` and `autoMergeRequest: null` on every one | Any is queued or has auto-merge on, unless the user has approved that this publication may merge; or a state is missing |

**Where only the REST API is available**, the query fails, so the Query, Pages and
Pull requests rows cannot hold. The check that `art publish` makes before the push
stands in for these three rows only if all of these hold:

- You publish with `--via pr` and `art` 0.10.0 or later.
- The data repository is not a fork and has no forks, so no other repository can
  have a pull request from the branch:

  ```sh
  gh api --hostname "$host" "repos/$owner/$name" \
    --jq '{full_name, fork, forks_count, network_count}'
  ```

  `full_name` must be `$owner/$name`, letter case aside, `fork` must be `false`,
  and `forks_count` and `network_count` must both be `0`.
- You make that check twice: before you ask for approval, and again after the
  approval, right before each `art publish`, retries included. A fork can appear in
  between. The second check shortens that time but does not remove it.

If one does not hold, the call fails, or a value is missing or `null`, nothing
stands in for the query: stop, also when the user has already approved. Go on only
where GraphQL is available, from the [preview](#preview-the-publication) and with a
new approval. The Fetch and push URLs row, the review of the preview and the user's
approval of exactly that scope are still required. If `art publish` refuses, stop
and tell the user; never add `--auto-merge` to get past it.

With `--via push`, the records reach `base_branch` at once, without a pull request
of their own. If the remote is not on GitHub, this query does not apply: have the
user confirm which merge requests the push would update.

### Publish after approval

Tell the user the destination, `$via`, the files and Runs, and the affected pull
requests with their state, and publish only after they approve exactly that.
Permission to update a pull request covers neither a merge nor auto-merge. Add
`--auto-merge` only if it was approved too, and `--merge-method` only where the
data repository has no merge queue. Where only the REST API is available, first
repeat the check for forks [above](#decide-whether-to-continue), here and before
every retry.

```sh
art --repo "$repo" --data-repo "$data" --json publish --task "$task" --via "$via" --expect-scope "$selection"
```

Use the selection and options of the approved preview. The command fetches
and reads the files again. On `publication_scope_changed` or
`member_scope_changed`, or if a pull request may have changed, repeat
the preview, diff and permission checks. Never substitute a freshly
computed selection without review. The digest does not authorize a push
or replace candidate validation and branch protections.

The result is a receipt, not a check:

- Compare `base`, `files` and `commit` with what was approved. `published: false`
  with a `commit` means that the branch already held the full validated tree.
- `pull_request.auto_merge` and `in_merge_queue` state what GitHub reports now,
  not what you asked for. If either is `true` without approval, tell the user at
  once. `in_merge_queue: null` with `merge_queue_unknown` means that GraphQL, the
  only API that reports the merge queue, could not be read: look at the pull
  request before you treat it as not queued.

The command never changes the working tree of the data repository and reads no
token.

### If publishing fails

- **Exit `2`** names the cause: a Run that has not ended, a Run without a work
  item, a published record that was rewritten, or records on the task's branch
  that the data repository lacks (`unit_branch_ahead`). On
  `unit_branch_tree_mismatch`, compare the entire branch tree with the reviewed
  baseline and files, including paths, types and modes. Reconcile differences
  with the other writers and review a new preview before retrying.
- **Exit `1`** requires checking what already happened. Read the final
  diagnostic on stderr and [verify the destination](#check-where-the-push-goes).
  - `published: true` confirms a push. A `commit` by itself can also name a
    reused branch. If `steps.push` is `unknown`, compare the remote branch
    with `attempted_commit`. A missing `published` leaves the outcome open.
  - For `pr_lookup_failed`, `pull_request_unknown: true` or an unknown create
    step, check the open PRs and their heads before attempting another write.
    If the head differs from `commit`, confirm who updated it and start again
    from the [preview](#preview-the-publication). Check auto-merge and queue
    state independently. Continue only within the authorized scope.
  - Before the push, `art` may stop on a URL of the remote, a fork, the repository
    check of `gh`, or an open pull request that would merge on its own or whose
    merge queue cannot be read. Fix the cause or ask the user; never add
    `--auto-merge` to get past it without approval.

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

Check `art run --help` for `shelve`, `abandon`, `drafts` and `resume`.
ART 0.12.1 lacks these commands. On an older build, retain the original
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

**Codex Desktop session**

```sh
art --repo "$repo" --data-repo "$data" --json ingest inspect codex \
  --run "$run" --year-month "$month" --file "$log" --from-ordinal "$first" --to-ordinal "$last"
```

If the preview passes:

```sh
art --repo "$repo" --data-repo "$data" --json ingest codex \
  --run "$run" --year-month "$month" --file "$log" --from-ordinal "$first" --to-ordinal "$last" \
  --expect-selection "$selection"
```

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

**Codex CLI export**

Set `$exec` to the execution ID saved at the first import. Stop if it cannot be
recovered: a new value would publish the same records under new identities. Keep
the [bounds of the source](sources/codex_cli_jsonl.md), including any original
`--counter-start`. Neither ID proves a zero origin. Rebuilding may withhold
the first reading from the lower bound. Keep the original files and check
`missing_initial_baseline` before interpreting a changed subtotal.

```sh
art --repo "$repo" --data-repo "$data" --json ingest inspect codex \
  --run "$run" --year-month "$month" --file "$log" --execution-id "$exec"
```

If the preview passes:

```sh
art --repo "$repo" --data-repo "$data" --json ingest codex \
  --run "$run" --year-month "$month" --file "$log" --execution-id "$exec" \
  --expect-selection "$selection"
```

**Claude Code session transcript**

```sh
art --repo "$repo" --data-repo "$data" --json ingest inspect claude-code \
  --run "$run" --year-month "$month" --file "$log" --since-ms "$start" --until-ms "$end"
```

If the preview passes:

```sh
art --repo "$repo" --data-repo "$data" --json ingest claude-code \
  --run "$run" --year-month "$month" --file "$log" --since-ms "$start" --until-ms "$end" \
  --expect-selection "$selection"
```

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
