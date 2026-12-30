# Publication

[Architecture](../architecture.md)

Follow selection, baseline validation, branch updates and pull request checks.

[7. Publication (`publish.rs`)](#7-publication-publishrs) ·
[Selection](#selection) ·
[Baseline Checks](#baseline-checks) ·
[One Branch per Unit](#one-branch-per-unit) ·
[Pull Requests and Credentials](#pull-requests-and-credentials)

## 7. Publication (`publish.rs`)

`art publish` sends the records of one work item, or of one Run, to the remote
of the data repository. Collecting, ending a Run and `art sync` never publish;
a project that does not share its records never calls it. The [CLI
contract](../cli/publish.md#publication-art-publish) describes the command.

### Selection

A work item selects every Run file of the dataset that links it, shared Runs
included, with the PR, task and link records whose `task_id` names it. A Run
selects its file. Every selected Run must have ended and link a work item.

The bytes that were selected are the bytes that are compared, checked and
committed. A file is checked at its path through the layout, and compared and
committed at the path that Git tracks. The two differ where a section links to
an archive.

Every changed publication must match its dry-run selection. One digest
covers both paths and the bytes of every selected file in logical path
order, plus the resolved baseline and destination, dataset, unit, merge
options and the PR branch head, including an absent branch. Member graph
checks add constraints to this same selection. The
writer rechecks the remote and baseline before pushing. The selection
establishes neither approval nor validity of the resulting repository.

### Baseline Checks

Several agents may write to one data repository, which also holds records that
are not yet published, so publishing never changes its branch, index or files:

1. Fetch the baseline branch of the remote.
2. Compare the selected files with the baseline. A file equal to it, line ends
   aside, is not published again; when every file is equal, there is nothing to
   publish. A Run file must extend the records that the baseline holds.
3. Add a detached worktree of the baseline commit in the system temporary
   directory, and copy into it only the files that differ.
4. Run the full validation and the baseline check of section 6.1 in that
   worktree, on exactly what the commit would hold.
5. For a push, commit there, remove the worktree and push the commit.
   For reuse, compare the staged tree with the fetched head as described below.

A publication therefore passes the checks that the CI of the data repository
runs, and a rewritten record stops it before anything is pushed.

### One Branch per Unit

Through a pull request, a unit (a work item or a Run) always uses the same
branch, and the open pull request of that branch is reused.

- **Lease.** The head of the branch is fetched before any file is read and is
  the lease of the push. A publication that lands in between makes the older
  push fail instead of being replaced.
- **Nothing is dropped.** Whatever the branch changed since it left the
  baseline must survive. The files published now must extend its Run files, and
  its other files must already be in the baseline, so records pushed from
  another clone are never dropped.
- **Reuse without a push.** Matching records only identify a possible retry.
  Another writer could have committed them without checking ownership across
  Runs. ART repeats the checks above on the reviewed baseline and snapshot,
  then compares the entire staged Git tree ID with the tree ID of the fetched
  head. A mismatch stops the retry before any forge call. After checking
  permissions ART rechecks the destination, baseline and unit head. An earlier
  confirmation can never authorize replacing a different head.

### Pull Requests and Credentials

- **Auto-merge** is turned on only while the head of the pull request is the
  commit of the publication. Once on, it stays on for later pushes of anyone
  with write access, so later publications of the unit merge too once their
  checks pass. The report gives the state that the forge reports, not the one
  requested. GitHub turns it on and reports the merge queue only through
  GraphQL: asking for auto-merge where GraphQL is unavailable stops before the
  push, and a merge queue that cannot be read is reported as unknown, never as
  empty.
- **Before an update.** A push to a branch that already exists changes every
  open pull request from it. Each one in the data repository must be known not
  to merge on its own (auto-merge off and not in the merge queue); asking for
  auto-merge allows that only for the pull request into the baseline, the one
  it is turned on for, and one whose merge queue cannot be read stops the push
  either way. A fork can have pull requests from its branches in other
  repositories of its network, which its list does not show, so an existing
  branch of a fork is never updated. A repository that is not a fork can have
  such pull requests in its own forks. ART does not detect these; finding them
  is part of the review before a publication.
- **The branch's own pull request** is one whose head is that branch of the
  repository itself, never one of the same name in a fork, and the one reused
  or opened must show the commit pushed.
- **One endpoint.** Git must push to the repository the forge is asked about,
  where the forge reaches it: every fetch and push URL of the remote is HTTPS
  at its default port or SSH, since `gh` reaches a host's API only at its
  default HTTPS endpoint, and every push URL names the repository of the fetch
  URL. Messages show these URLs without anything that could authenticate.
- **Errors after the push** keep the report of what was done, and say when it
  is not known whether a pull request is open.
- **Credentials** stay outside ART. `git` pushes. `gh`, behind the `Forge`
  interface, opens pull requests and turns on auto-merge. Each uses the login
  that the user already has, and every `gh` call names the host of the remote.
  The repository check before the push and the lookup, opening and reading of
  pull requests use only the REST API (`gh api`), so a session that may call
  REST alone can publish through a pull request.
- **A dry run** fetches nothing and writes nothing, locally or remotely. It
  compares with the remote-tracking branch and says whether the remote has
  moved since. Remote ref queries remain enabled. The Git subprocesses
  that read the baseline commit, pin and file contents disable lazy fetch.
  A missing pin object leaves the version unconfirmed. A missing object
  needed for the file comparison stops the preview.
