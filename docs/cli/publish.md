# Publish reviewed records

[Command reference](../cli-design.md)

Inspect each selected file and the destination. Confirm the exact reviewed scope after authorization.

## Publication (`art publish`)

```text
art publish (--task <TASK_ID> | --run <RUN_ID>) --via <pr|push>
            [--auto-merge [--merge-method <merge|rebase|squash>]]
            [--remote <NAME>] [--base-branch <BRANCH>] [--dry-run | --expect-scope <SELECTION>]
```

`art publish` sends the records of one unit to the remote of the data
repository.
[Architecture section 7](../architecture/publication.md#7-publication-publishrs) explains the
design.

**Selection.** `--task` selects every Run file of the dataset that links the
work item, Runs that link other work items too included, and the PR, task and
link records of the work item. `--run` selects one Run file. ART refuses a Run
that has not ended (`run_not_ended`) or links no work item
(`run_without_work_item`), and a unit that selects nothing.

A [local draft](runs.md#local-drafts) is excluded even during an interrupted
resume. Selecting it explicitly by Run ID fails with `run_is_draft`.

**Confirmation.** Preview every changed unit with `--dry-run`. Require
`base_current: true`, read the actual file changes and check the destination
and affected pull requests. After authorization, replace `--dry-run` with
`--expect-scope <selection>` using the top-level result. Repeat the same
dataset, unit, remote, base branch, mode, auto-merge and merge method.
The selection covers every selected logical and tracked path and its exact
bytes, the local data checkout, baseline commit, destination branch and
effective fetch and push URLs. A PR push also requires the reviewed branch
head or its continued absence. A retry can reuse the earlier selection when
the branch already holds the reviewed candidate and needs no push.
Even a file listed as unchanged participates. A missing or stale
confirmation stops a changed publication before push or forge operations
(`publication_scope_changed` or `member_scope_changed`). Review again on
change. An unchanged baseline comparison needs no confirmation.

**Corrections and results.** Task selection follows original links and both
sides of [member changes](members.md#member-attribution-and-corrections), even
after a withdrawal. A file can contain work for several items. Review
`files`, `member_scope.affected_tasks` and `member_scope.required_runs`
with `--dry-run`. All delegation, reviewer and handoff endpoints in the
history must be selected or already present at the baseline. A missing
endpoint stops publication. Review the missing Run separately. When present,
`member_scope.selection` equals the top-level `selection`.

**Steps.** The working tree, index and branch of the data repository do not
change.

1. ART fetches the baseline branch and, with `--via pr`, the branch of the
   unit, after it checked the URLs of the remote as **Remote** describes. The
   remote is `origin` and the baseline its default branch unless `--remote`
   and `--base-branch` name others. Only then does ART read the files.
2. It compares each file with the baseline and stops with exit code `2` when a
   published fact would be lost: a Run file must extend the records the
   baseline holds (`run_record_rewritten`), and a link file must keep its facts
   (`link_record_rewritten`).
3. It copies the files that differ into a temporary worktree of the baseline
   commit and stages them. There, the checks of `art validate` and of `--base`
   run on exactly what will be committed. Any violation exits with code `2`
   before anything is pushed.
4. It commits and pushes unless it can reuse a validated branch as described
   below. With `--via pr` it then opens or reuses the pull request.

**File status.** When every file is `unchanged`, the command reports that there
is nothing to publish and exits with code `0`.

| `status` | Meaning |
| --- | --- |
| `unchanged` | Equal to the baseline, line ends aside. Not published again. |
| `added` | Not in the baseline. |
| `appended` | A Run file with more records than the baseline holds. |
| `updated` | A PR or task record that `sync` rewrote, or a link file with more facts. |

**Archives.** A record directory or PR number range that links to an archive is
published at the path Git tracks, inside the archive. The baseline must hold
the same link, so that its data repository reaches each file where the local
layout does (`layout_differs`). A link that leads out of the temporary worktree
is refused.

**Commit.** The commit message and the title of a pull request are
`data(<dataset>): record <work item or Run ID>`, with the published files in the
body.

**`--via push`** pushes the commit to the baseline branch. A remote that moved
since the fetch rejects the push; run the command again.

**`--via pr`** uses the branch of the unit, `art/<dataset>/task-<number>` or
`art/<dataset>/<run_id>`.

- Everything that the branch changed since it left the baseline must survive
  the publication. The file published now must extend each of its Run files, and
  any other file must already be in the baseline. A branch with records that
  the data repository lacks, for example pushed from another clone, stops the
  publication with exit code `2` (`unit_branch_ahead`). Bring those records
  into the data repository first.
- If the records match, ART still validates the full candidate on the reviewed
  baseline, including ownership across Runs. It reuses the branch without a
  push only if its entire Git tree matches the validated tree, including all
  paths, file types, modes and contents. A mismatch exits with code `2`
  (`unit_branch_tree_mismatch`) before opening a PR or enabling auto-merge.
  Check the full branch diff and reconcile it with the baseline before retrying.
- If the records need updating, ART makes a new commit on the baseline using
  the reviewed branch head. This can happen when a shared Run reached the
  baseline through another work item with more records than the branch holds.
- The new commit replaces the branch only while the branch is still at the head
  fetched before the files were read. If another publication lands in between,
  this push fails, so older files never replace newer ones. Publishing again
  reads the newer files.
- The open pull request from the branch into the baseline branch is reused.
  If there is none, ART opens one. Only a pull request whose head is the branch
  of the data repository itself counts, never one from a branch of the same
  name in another repository, such as a fork. It must show the commit just
  pushed: GitHub is asked again for about seven seconds, and one that still
  shows another head ends the command with exit code `1`, after the push and
  without auto-merge. Publishing again checks it once more.
- Before a push updates a branch that already exists, ART lists every open pull
  request from it in the data repository, into any base, and reads its merge
  state. One with auto-merge on or in the merge queue stops the publication
  with exit code `1` before the push, unless it is the pull request into the
  baseline branch and `--auto-merge` is given: that flag covers only the pull
  request it turns auto-merge on for. One whose merge queue cannot be read
  stops it too, with or without `--auto-merge`. The list does not show pull
  requests in other repositories, which a branch of a fork can have, so ART
  never updates an existing branch when GitHub reports the data repository as
  a fork or does not say that it is none. A new branch, and a branch that
  already holds the files, need no such check. ART does not detect a pull
  request from the data repository into one of its own forks: where the data
  repository has forks,
  [check every pull request of the branch](../../skills/agent-run-tracker/references/publication.md#check-the-affected-pull-requests)
  before you publish.

**Auto-merge.** `--auto-merge`, with `--via pr` only, turns on auto-merge while
the head of the pull request is still the commit of this publication
(`gh pr merge --auto --match-head-commit`). GitHub turns auto-merge on, and
reports the merge queue, only through its GraphQL API. With `--auto-merge`, ART
makes a GraphQL request before anything is pushed. Where GraphQL is unavailable,
it exits with code `1`, pushes nothing and never publishes without auto-merge in
its place.

- That check applies only when auto-merge is turned on. Once on, auto-merge
  stays on for later pushes of anyone with write access, so a later publication
  of the unit merges as well once its checks pass.
- Without `--auto-merge`, the setting of a reused pull request stays as it is:
  ART never turns auto-merge off. The check before an update, under
  `--via pr`, stops a push that a pull request with auto-merge on or in the
  merge queue would merge. Turn auto-merge off with `gh pr merge --disable-auto`
  or take the pull request out of the queue, or give `--auto-merge` for the pull
  request into the baseline branch once the records may merge with it.
- A data repository with a merge queue needs no `--merge-method`. Without a
  queue, give one, or the pull request stays open without auto-merge and the
  command exits with code `1`.
- The rules of the data repository decide whether and when the pull request
  merges.

**Remote.** ART takes the repository of the pull request from the first fetch URL
of the remote, and `git push` sends the commit to every push URL
(`git remote get-url --push --all`). Both modes require every push URL to
name the repository of the fetch URL. With `--via pr`, ART checks them all before
anything is fetched or asked, in a dry run too, and stops with exit code `1`
unless:

- Every URL is HTTPS at its default port, or SSH. `gh` reaches the API of a host
  only at its default HTTPS endpoint, and an endpoint at another port or through
  plain HTTP may be another service. The port of SSH is only the transport of
  Git.
- Every push URL is the fetch URL as written, or names the same GitHub
  repository, case aside. A port other than the default one counts only with
  the same scheme and port in both.

Messages show these URLs without their user part, query or fragment, which can
hold a token.

**Login.** `git` and `gh` use the login you already have; ART reads no token.
`--via pr` supports GitHub remotes only and needs `gh`, installed and logged in
to the host of the remote. Every `gh` call names that host, so `GH_HOST` cannot
send it to another one. Before it pushes anything, ART reads
`gh api repos/<owner>/<repo>`: the call must succeed, and GitHub must report the
repository under the name that the remote gives. Point the remote at the current
address of a renamed or moved repository first. When the publication pushes or
turns on auto-merge, the login must also be able to push, where GitHub reports
that. A retry that only reads back the pull request of a branch that already
holds the files needs no push access.

Finding, opening and reading pull requests use only the REST API through
`gh api` (`GET` and `POST /repos/<owner>/<repo>/pulls`,
`GET /repos/<owner>/<repo>/pulls/<number>`), reading every page of a list, so
`--via pr` also works where GraphQL and the `gh pr` commands built on it are
closed. Only auto-merge and the merge queue need GraphQL.

Publishing from a fork is not supported. Without push access to the data
repository the publication stops before the push, and records have to be
submitted from a fork by hand.

**`--dry-run`** lists the files and how each differs from the baseline. It
fetches nothing, creates no worktree or branch and pushes nothing. It compares
with the local remote-tracking branch and reports in `base_current` whether
that is still what the remote names. For a PR, it reads the unit branch
head without fetching or comparing its contents. If the pin cannot be read,
the preview reports `art_pin.status: unconfirmed` with `pin_unavailable`.
If an object required to compare the selected records is missing, the
preview fails. Obtain the required objects separately and preview again.
The real publication checks the contents and applies the push lease.

**JSON.** `--json` reports:

| Field | Value |
| --- | --- |
| `dataset`, `task` or `run`, `via`, `dry_run`, `remote`, `base_branch` | The request as resolved |
| `base`, `base_current` | The baseline commit; `base_current` in a dry run only |
| `selection` | Local file and destination confirmation for `--expect-scope`. Keep it out of published records. |
| `files` | For each file, `path` relative to the data repository, `git_path` as Git tracks it, `kind` (`run`, `pr`, `task` or `links`) and `status` |
| `published` | Whether a commit was pushed |
| `branch`, `commit` | The branch, and the commit pushed or the head of the branch that already held the files |
| `pull_request` | `number`, `url`, `created`, `auto_merge`, `in_merge_queue` and, when that is `null`, `merge_queue_unknown` |
| `pull_request_unknown` | `true` when a lookup or an attempt to open the pull request failed without an answer, so it is not known whether the branch has an open pull request |
| `art_pin` | Added when this build does not match the [pinned release](setup.md#pinned-release) at `base`, which ART checks before it pushes anything |

`created` is `true` when this publication opened the pull request, `false` when
it reused one, and `null` when the pull request was found open after a failed
attempt to open it. `auto_merge` and `in_merge_queue` are what the forge reports
afterwards. When GraphQL cannot be read, `auto_merge` is read through REST and
`in_merge_queue` is `null`, never `false`, with the reason in
`merge_queue_unknown`; the text output says that the merge queue is unknown.

**Publication failures** still exit with code `1` for runtime errors. The
JSON diagnostic retains all known receipt fields. A failed push can leave the
remote state unknown. In that case `push_outcome_unknown` supplies `branch`
and `attempted_commit`, omits `published` and sets `steps.push` to `unknown`.
Compare the remote head with that commit before deciding what to do.
`fetch_base` and `fetch_branch` track local remote-tracking updates.
They can complete before validation or authorization fails. `local_commit`
tracks preparing the candidate in a temporary worktree. None of these
steps implies a remote write.

After a confirmed push, a failed PR lookup returns `pr_lookup_failed`,
`published: true`, `commit`, `pull_request_unknown: true` and the file receipt.
The steps show a completed push, a failed lookup and no PR creation attempt.
Reusing an existing branch can also return a `commit`, with `published: false`
and `steps.push: "not_started"`. Check the branch, PR head and merge settings
before continuing. A failed PR creation or auto-merge request can itself have
an unknown outcome. Recheck the authorization for any remaining write.
A retry can reuse the branch and open PR without another push only after
ART validates the candidate and verifies the entire tree.
