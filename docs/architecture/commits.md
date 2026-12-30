# Commit mapping

[Architecture](../architecture.md)

Match original and rebased commits and preserve the reasons for unresolved links.

[5. Deterministic Rebase SHA Backfill (`git_sync.rs`)](#5-deterministic-rebase-sha-backfill-git_syncrs) ·
[Replay](#replay) ·
[Unresolved Commits](#unresolved-commits) ·
[Run links across branch rebases](#run-links-across-branch-rebases) ·
[Commit Links](#commit-links)

## 5. Deterministic Rebase SHA Backfill (`git_sync.rs`)

A PR merged by rebase gets new commit OIDs on `main`. `art sync pr` maps each
`original_oid` to its `main_oid`, for SHA-1 (40 hex digits) and SHA-256 (64 hex
digits) repositories alike. The evidence is the content of the commits: their
`git patch-id --stable` or, where that differs, a replay of the commit.

1. Read the commits of `--pr-range` (the final queued PR head) and of
   `--main-range` (the commits that landed on `main`), oldest first and without
   merge commits. The two lists must have the same length.
2. Compare the commits at each position by `git patch-id --stable`. A patch-id
   must be unique in its list, and a match at another position is refused.
3. Where the patch-ids differ, replay the original commit onto the landed
   parent and compare the trees.
4. Verify the `Agent-Run:` trailer and the commit message of the pair.
5. Record the mapping with its `main_oid`, or with `main_oid = null` and an
   `unresolved_reason`. The cache backfills it on both `primary_author` and
   `contributing` commit links.

### Replay

A rebase drops a hunk that the new base already contains, so the landed patch
is shorter and its patch-id differs. ART then runs
`git merge-tree --write-tree --merge-base=<original_oid^> <main_oid^> <original_oid>`
and compares the result with the tree of `main_oid`. Equal trees mean the same
change. The merge base must be the parent of that commit: the merge base that
Git finds is the fork point of the whole PR, which yields a different tree for
later commits of the same PR. The command writes only the resulting tree into
the object database and leaves refs, index and working tree untouched.

Replay needs `git merge-tree --write-tree` (Git 2.38) and `--merge-base` (Git
2.40). Without them ART judges by the patch-id alone and says so in its output
and in `unresolved_reason`. A replay that fails at run time, because of a
broken or unwritable object store or a parent or tree that does not resolve,
leaves the commit unresolved too. Both cases count in `replay.unavailable`;
`replay.supported` tells a missing capability from a failure at run time, and
the text output states which one occurred.

### Unresolved Commits

A squash, an ambiguity or a change that is not proven leaves `main_oid = null`.
ART never resolves a commit silently or by position and message alone.
`art report doctor` shows the `unresolved_reason`:

| Reason | Meaning |
| --- | --- |
| `commit_count_mismatch` | The ranges differ in length, possibly a squash; every commit of the PR stays unresolved |
| `missing_patch_id` | A commit has an empty diff or no patch-id |
| `ambiguous_patch_id` | Several commits of one range share the patch-id |
| `commit_order_mismatch` | The patch-id is at another position on `main` |
| `replay_tree_mismatch` | The replay yields a different tree |
| `replay_conflict` | The replay conflicts |
| `patch_id_mismatch` | The patches differ and no replay decided, with `replay unavailable: <reason>` |
| `agent_run_trailer_mismatch` | The `Agent-Run:` trailers differ |
| `commit_message_mismatch` | The commit messages differ |

`<reason>` is a stable classification, with the exit code where it matters,
such as `git merge-tree failed with exit code 128`. Git's own error text may
name local absolute paths, so it goes to local stderr only and never into a
record.

### Run links across branch rebases

The final PR range can start after a Run has already linked its commit.
The optional `commit_rewrites` array in a PR record keeps these earlier
names separate from `commit_mappings`. Each entry records a Run ID, an
ordered chain of full OIDs, the sources of any verified keep-base steps
and a nullable failure code. The last OID must identify a unique final PR
commit with a resolved mapping. The Run must have linked the first OID.
No short OID is expanded by looking at a rewrite.

For each step the caller identifies both commits explicitly. ART checks the
author identity and timestamp, full message, Run trailer if present, single
parents and nonempty changes. It replays the earlier commit on the later
parent and compares the resulting tree even when the patch IDs match.
By default a conflict fails. With an explicit keep-base decision, Git must
identify the conflicted paths. None may differ from the later parent, no
other path may differ from the replay tree, and a nonempty change must
remain. Only the OID of that step enters `kept_base`. Paths and Git stderr
stay local. Rewrite verification uses local objects only. Reading commit
ranges, computing patch IDs and replaying an ordinary landing follow Git's
lazy-fetch policy for partial clones. The same policy applies to baseline
validation, explicit OID resolution by `run link-commit` and the release
pin checks in `run start` and `report doctor`.
The [command description](../cli/preflight.md#offline-command-description)
accounts for both remote reads and writes to the local object store.

At a shallow boundary, Git can hide a commit's parents from history
queries. When Git reports no parents, ART reads the raw commit headers.
A single parent already in the local object store can be used for replay
even across that boundary. A missing parent leaves a new chain unverified.
Roots and merges remain ineligible.

After indexing all PRs and resolving historical abbreviations, the cache
checks Run ownership and competing claims across the repository. The
trailer identifies the primary author. A contributing Run can link the
same commit when the trailer is unchanged across the chain. Only eligible
chains compete for names within a Run. A verified
chain gives its original link the PR number and main OID. The cache folds
other links on that chain into the original within that Run alone. Published
Run files retain every link. Rebuilding uses the persisted PR evidence and
requires no Git checkout.

After applying all successful chains, the cache attaches candidate
diagnostics only to remaining unresolved links with the same Run ID and
an exact full OID before the final name. The final commit keeps its own
landing result. A candidate never sets the link's PR or main OID, removes a
link or displaces an existing reason. Each candidate identifies the PR,
the first and final names and the stored verdict for the whole chain.
Verification stops at the first failure and stores no step number. The
cache also reports a separate obstacle to applying the chain when one
exists. See the [doctor example](../cli/reports.md#diagnose-a-rewrite-chain).

On resync, the stored Git verdict determines which paths must survive.
A null `unresolved_reason` protects a path even if the current checkout
cannot resolve that link. A new chain may cover several older paths only
when it verifies and retains every old name in order for the same Run and
landing. A missing Run can never authorize a new link. An explicit
`--drop-rewrite` selects a mistaken path by Run and complete OID sequence
within the PR being replaced.

| Diagnostic | Action |
| --- | --- |
| `unmapped_commit` | A PR exists for a task on this Run and no chain explains this link. Check the final ranges and whether the commit survived the rebase. |
| `rewrite_object_missing` | Restore the missing commit or its parent. A depth-one fetch of an earlier tip may omit its parent. |
| `rewrite_invalid_commit` | Check for a merge, root, empty change or unchanged parent. |
| `rewrite_metadata_mismatch` | Check the author, timestamp and complete commit message. |
| `rewrite_owner_conflict` | Check the Run, linked PR, task and commit trailers. |
| `rewrite_ambiguous` | Inspect repeated patches, overlapping chains and competing PRs. |
| `rewrite_merge_chains` | List all versions in order in one chain per Run and final commit. |
| `rewrite_evidence_conflict` | Check the accompanying cause. The PR file was left unchanged. For a confirmed wrong PR, resync it with the correct ranges and `--drop-rewrite RUN:OLD:...:FINAL`. |
| `rewrite_chain_changed` | Include every previously verified version in order. |
| `rewrite_landing_changed` | Compare the reported old and new main OIDs and check the main range. |
| `rewrite_target_outside_pr` | Check the PR number and final PR range. |
| `rewrite_drop_not_found` | Copy the exact Run and full ordered OIDs of a verified chain from this PR. |
| `rewrite_drop_conflict` | Do not supply the same chain for removal and verification. |
| `rewrite_replay_unavailable` | Check that Git supports replay and can write objects. |
| `rewrite_conflict` | Inspect the actual conflict resolution before considering `--keep-base`. |
| `rewrite_tree_mismatch` | Inspect changes introduced during replay. Leave unproved edits unresolved. |
| `rewrite_target_unresolved` | Resolve the final PR mapping first. |
| `rewrite_link_missing` | Check the original full OID and Run before syncing. |

### Commit Links

A commit link matches a mapping by its full `original_oid`, which
`art run link-commit` records after it resolves `--oid` in the repository of
the Run. The cache compares full OIDs in lowercase, because Git reads
hexadecimal digits of either case alike. A full link recorded in upper case
therefore matches its commit, and records keep the case they were written in. A
mapping whose `original_oid` is not a full OID matches no link, not even one
that holds the same string.

Older records may hold links with an abbreviated OID. They are never rewritten,
and their writer checked nothing, so a prefix alone proves nothing. When the
cache loads the dataset, after all of its PR records, an abbreviated link
resolves only when all of these hold:

- The abbreviation has at least 7 hexadecimal digits, Git's shortest default.
- Exactly one mapping across all PR records starts with it, case aside, and
  that mapping has a full `original_oid`.
- PR evidence ties that commit to the link: the `primary_run_id` of the
  mapping, read from the commit's `Agent-Run:` trailer, names the Run of the
  link, or the link names the PR of the mapping.
- If the link names a PR, the mapping belongs to that PR.

The link then takes the full `original_oid`, `main_oid`, PR and
`unresolved_reason` of the mapping in the cache, so a full link of the same
commit in the same Run absorbs it and the commit counts once. Different
original commits are never joined, even when they landed as one. Any other
abbreviated link stays unresolved. Unless it already holds a reason, its reason
is
`abbreviated_oid: no single PR commit attributed to this Run or to the linked PR starts with it`.
Forty digits are taken for a full SHA-1 OID unless a longer OID starts with
them.
