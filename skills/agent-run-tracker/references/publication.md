# Publish authorized records

[Agent workflow](../SKILL.md) · [Reader index](ingestion.md#choose-a-reader)

Preview the exact destination and options. Review all selected files and affected branches before asking for approval.

[Before you publish](#before-you-publish) ·
[Preview the publication](#preview-the-publication) ·
[Check where the push goes](#check-where-the-push-goes) ·
[Check the affected pull requests](#check-the-affected-pull-requests) ·
[Decide whether to continue](#decide-whether-to-continue) ·
[Publish after approval](#publish-after-approval) ·
[If publishing fails](#if-publishing-fails)

## Before you publish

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

## Preview the publication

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

## Check where the push goes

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

## Check the affected pull requests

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

## Decide whether to continue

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

## Publish after approval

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

## If publishing fails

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
