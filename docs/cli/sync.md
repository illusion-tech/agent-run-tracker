# Sync work items and rebuild reports

[Command reference](../cli-design.md)

Map original commits to landed revisions, refresh work items and rebuild the cache.

[Synchronization (`art sync`)](#synchronization-art-sync) ·
[Merged pull requests](#merged-pull-requests) ·
[Work items without a pull request](#work-items-without-a-pull-request) ·
[Links](#links) ·
[Cache rebuild](#cache-rebuild)

## Synchronization (`art sync`)

`sync pr` and `sync task` write records of merged pull requests and closed
work items, `sync links` writes repair and retry links, and `sync rebuild`
loads the local cache. `sync pr --task`, `sync task --task` and
`sync links` check the work item as in [Work items](details.md#work-items) before they
write.

### Merged pull requests

```text
art sync pr --pr <N> --pr-range <A..B> --main-range <C..D> [--git-repo <PATH>]
            [--task <TASK_ID>] [--rework-rounds <N>] [--first-review-passed <BOOL>]
            [--rewrite <RUN:OLD:...:FINAL>]... [--keep-base <OLD>]...
            [--drop-rewrite <RUN:OLD:...:FINAL>]...
```

`sync pr` maps each commit of the pull request to the commit that landed on
the main branch and writes the `original_oid -> main_oid` mappings to
`data/v1/repos/<repo>/prs/<thousand-bucket>/pr-<N>.json`. ART resolves the
supplied ranges in the local repository. Git may fetch missing objects for
the comparison in a partial clone.

**Mapping.** ART pairs commits by position and `git patch-id --stable`. When
the patch IDs at one position differ, it replays the original commit onto the
parent of the landed commit, which recovers a commit whose hunk the new base
already contained. A pair that cannot be verified keeps `main_oid: null` with
an `unresolved_reason`; ART never resolves one silently.
[Architecture section 5](../architecture/commits.md#5-deterministic-rebase-sha-backfill-git_syncrs)
states the rules. For the replay:

- A replay that yields another tree or a conflict is recorded as
  `replay_tree_mismatch` or `replay_conflict`.
- Replay needs Git 2.40. Without it, or when the replay fails at runtime, only
  the patch IDs count: the pair stays unresolved, with
  `replay unavailable: <reason>` in `unresolved_reason`. `<reason>` is a
  stable classification with the exit code where it matters, for example
  `git merge-tree failed with exit code 128`. Git's raw error text may name
  local absolute paths, so it goes to stderr only and never into a record.
- `--json` adds `replay` with `supported`, `attempted`, `matched` and
  `unavailable`. `unavailable` counts both causes, and `supported` tells a
  missing capability from a runtime failure. The text output says which one
  happened.

Check `resolved` against `total_commits` even on success.

**Run links before a branch rebase.** Save the old tip before force-pushing.
Keep every commit and parent available in the local Git repository. If a Run
linked A before the PR branch was rebased to B and then to C, supply its Run ID
and all three full OIDs. Use the final PR range, even when the Run linked A.
The original link must name this PR or the Run must belong to the supplied
task. Check the history independently before naming a chain.

If you recovered an old tip with `git fetch --depth=1`, its parent may be
missing. Fetch enough history to include that parent and retry. ART can
replay a shallow tip when the parent is already present through another ref.

```sh
art --json sync pr --pr "$pr" --task "$task" \
  --pr-range "$base..$head" --main-range "$before..$after" \
  --rewrite "$run:$old:$middle:$final"
art --json report doctor
```

Give one `--rewrite` per Run and final commit. If that Run linked both A
and B, use one chain A → B → C. Two different chains for that Run and C
cause `rewrite_merge_chains` before the file is written. To correct a failed
Git check, supply the complete chain or omit the failed attempt on resync.

`resolved` still counts final PR commits. `run_links` is null when the
record has no chains. Otherwise it counts the currently resolved and total links,
including retained evidence, and lists failure codes. For example,
`"resolved":2,"total_commits":2` can accompany
`"run_links":{"resolved":1,"total":2,"unresolved":["rewrite_conflict"]}`.
Look up each unresolved OID in [`report doctor`](reports.md#diagnose-a-rewrite-chain).
If a candidate already lists the chain, inspect its verdict before retrying.
Do not append a second chain for a suffix such as B → C.
The [replay rules](../architecture/commits.md#run-links-across-branch-rebases) explain which evidence is required.

When all conflicted files were deliberately kept exactly as on the new
parent, review that decision and pass `--keep-base "$old"` for that step.
ART verifies the conflicted files and every remaining change. A manual edit
to a conflicted file stays unverified. Never append a second link to fix a
missing mapping.

**Review facts.** `--rework-rounds` is the verified number of review rounds
that led to revisions, `0` for confirmed zero rounds. Set
`--first-review-passed` to `true` or `false` from the first independent review.
Each omitted value is written as `null`.

In schema v1, `review_rework_rounds` is a required key whose value is `null` or
an unsigned 32-bit integer. Builds up to and including `v0.2.1` defaulted to
`0`. Reports count a stored zero as zero rounds, and only the review history
can tell an old default from a confirmed zero. Update readers and validators
that require an integer before you share records with `null`.

**Repeated sync.** Supply the ranges, associated task and known review facts again.

- ART retains verified chains for the same landing. You can omit them or
  resubmit the same chain without repeating `--keep-base`. If a commit or
  blob is missing or Git cannot replay a step, only the identical verified
  chain can reuse its evidence. A conflicting result or changed landing stops
  the write with `rewrite_evidence_conflict` and a specific reason.
- A chain with `unresolved_reason: null` in the PR file passed Git verification.
  A competing PR or missing Run file can still leave it unresolved in
  `run_links`. Restore the missing data or correct the competing mapping
  and rebuild the cache. This needs no new Git evidence. Only chains with
  a stored failure code can be omitted to discard them.
- **Wrong PR number.** Check the saved chain and ensure the earlier objects
  are available for verification on the right PR. Resync the mistaken PR
  with its correct ranges and `--drop-rewrite "$run:$old:$middle:$final"`,
  listing exactly the versions in that PR file. Repeat the option for each
  mistaken chain. Then sync the correct PR with `--rewrite`. This removes
  the selected evidence from the mistaken PR and keeps the original Run
  links. Never drop a chain to clear a temporary conflict.
- The existing record must be a readable, writable regular file. ART parses it,
  checks that its repository and PR number match the destination, and checks
  the original bytes again before it replaces the file. Resolve an identity
  conflict or an unreadable record before you retry. Historical spellings of
  the repository key follow the same rules as for reports.
- A new record may not contradict an active
  [repair link](compare.md#repair-and-retry-evidence) to a review round of this pull
  request. If it changes the work item or states fewer rounds than the linked
  one, it is refused with `linked_review_conflict`.
- On Unix, a replacement preserves the owner, group and read, write and execute
  permissions. On Linux, ART also restores and verifies the POSIX access ACL
  before it writes content. If the first lookup reports no ACL (`ENODATA`) or
  no support for it (`EOPNOTSUPP`), ART still verifies ownership and
  permissions. Any other ACL error stops the replacement.

Validation and index rebuild check the repository key, record directory,
thousand-bucket and file name against the recorded PR identity. They also
recognize PR records misplaced under `tasks/`. A conflict reports the actual
and expected paths and stops the PR import.

### Work items without a pull request

`art sync task --issue <N> --task <TASK_ID> [--status closed] [--note <TEXT>]`
records the closure of a work item that has no pull request, such as a research
or review issue, in
`data/v1/repos/<repo>/tasks/<thousand-bucket>/task-<N>.json`.

### Links

`art sync links --file <PATH> [--dry-run | --expect <PREVIEW>]` adds a batch of
repair and retry links to a work item. See
[Repair and retry evidence](compare.md#repair-and-retry-evidence).

### Cache rebuild

`art sync rebuild [--db <PATH>]` loads the local [cache](configuration.md#cache-file) from the
JSONL and JSON files of the dataset, idempotently, and reports `db` and
`events_ingested`. Unlike a report, it also fails when a stored
[link](compare.md#repair-and-retry-evidence) is stale.
