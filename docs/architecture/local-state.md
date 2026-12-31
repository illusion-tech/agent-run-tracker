# Private state and recovery

[Architecture](../architecture.md)

Locate locks, draft receipts and catalog entries. Preserve ownership across rebuilds.

[6.8 Local State: Ingest Lock and Catalog](#68-local-state-ingest-lock-and-catalog) ·
[Local draft receipts](#local-draft-receipts) ·
[Lock Files](#lock-files) ·
[Catalog](#catalog) ·
[Cache Recovery and Ownership](#cache-recovery-and-ownership) ·
[Trust Boundary](#trust-boundary) ·
[Git Directory State](#git-directory-state)

## 6.8 Local State: Ingest Lock and Catalog

Each data repository has a local state directory `.art/` at its root. It
ignores itself through its own `.gitignore`, and nothing in it is published.

- **`ingest.lock`** serializes write transactions. It is an operating-system
  file lock, released when its process exits, even after a crash, so a stale
  lock file never blocks later imports.
- **`metadata.lock`** guards the writes of PR records and work item links of
  all datasets ([Lock files](#lock-files)).
- **`catalog.sqlite`** is a rebuildable cache of which Run file holds each
  claim, each source anchor and each counter stream.
- **`projections/`** holds a rebuildable projection cache for each dataset that
  a report has read without `--db` ([reuse](#cache-recovery-and-ownership)).
- **`checkpoints/`** holds private, versioned progress for opted-in
  [incremental imports](../cli/checkpoints.md#resume-a-checkpointed-collection).
  Each dataset has a separate journal. The writer records hashed source
  identities and content fingerprints, task and Run IDs, a prefix digest
  for each committed Run, bounds, pending counts and gap codes.
  Raw paths, pages, tool arguments, selection tokens
  and conversation text stay out. Deleting the catalog leaves progress
  intact. Publishing or rebuilding JSONL does not transfer the journal.
- **`checkpoint-owners/`** holds a checksummed set of hashed Run IDs per
  dataset. The writer adds owners before recording their first intent.
  If the journal becomes unreadable, the set can exclude unrelated Runs
  from its checks. It cannot prove coverage. If both files are damaged,
  ART cannot exclude any Run.

The ingest lock protects the index and journal updates. After staging,
the writer atomically records the batch intent with the expected Run
length and digest before appending each segment. It advances
the committed segment count under the same lock after each Run commits.
The last update promotes the batch to confirmed ranges. A failed update
leaves the earlier state available. Replaying the interrupted batch uses
the original owners and normal event deduplication, including when a Run
committed just before the process exited. A matching JSONL prefix proves
that a prepared segment reached the Run, even if its confirmation failed.

On an intent write error, ART compares the verified journal with its
original and proposed versions. The owner index alone cannot prove
an intent. Once ART saves an intent, a failed Run commit checks the
original bytes under both locks. A change or read error leaves the
record step unknown. The writer retains the intent for recovery.

Before resuming or declaring a
complete end, ART checks that each owner's JSONL still contains its
committed prefix and that later task links stay within scope. Other
owners can link commits or finish independently. An ended T3 owner can
replay a range within one of its recorded segments, including a segment
of the interrupted batch. Replaying never rewrites a Run's declaration
or reclaims a launch assigned elsewhere.

Each segment distinguishes primary source keys from optional diagnostic
keys. The primary keys stay fixed per owner. The first confirmed
diagnostic file for a launch binds its key to that launch. A replay
that omits the file preserves both its binding and its fingerprint.
After T3 headers expire, a replay may omit leading segments whose
commits ART verifies. The remaining suffix must keep the same order,
owners, ranges and input bindings. A missing launch retains the last
verified state for that owner, including any pending tool result.
Previously unseen launches remain gaps.

If the entire interrupted batch has been written, ART verifies its
prefixes before checking the next T3 window against the recovered
owners. If any writes are unproven, a new window strictly after the
batch can defer them. The preview binds the intent, the verified
prefix and the deferred ranges to the selection. The writer repeats
that decision under the ingest lock and atomically saves it with
the new intent. Recovery by itself never changes progress on disk.

Deferred ranges keep their original owner, source keys and fingerprints
separate from confirmed coverage. They remain in the owner index and
block a complete end, including when an earlier import covered the
same positions. A later backfill can split the outstanding range.
Overlapping windows leave unseen launches deferred. The original
bindings still apply to each remaining piece. Separately bound child
imports use their own evidence and cannot advance the root thread's
launch intervals. The
journal checksum detects accidental damage. It provides no authorization.

### Local draft receipts

A local disposition leaves the original Run JSONL in place. A version 1
receipt in `.art/drafts/<RUN_ID>.json` is the durable local decision to
exclude that Run. **Preserve this directory** when rebuilding a cache.
The receipt holds the original pointer, a digest of the worktree Git
directory, the declared repository, disposition, length and digest of the
original records, a digest of pending evidence, and the confirmation.
A resume in progress also names the verified first task. The receipt
contains local metadata. It never belongs in a published record.

Two walks serve different purposes.

- Validation and the writer's claim catalog see all source records. Moving
  a Run away from that walk would free its request, anchor and counter
  claims on the next refresh. Ordinary transactions check for a receipt
  under the ingest lock, even for an explicit Run in another worktree.
  Before refreshing the catalog, the writer walks the receipts and verifies
  every original Run. A missing file or a valid but shorter prefix would
  otherwise let the catalog drop existing claims. Restore the original
  evidence before retrying.
- Reports, cache projections, comparison evidence, cross-dataset counter
  context, Codex meter context and publication omit drafts. Readers verify
  the original prefix and owner before excluding it. An invalid receipt
  or altered Run stops the read. A new process can reconstruct this view
  from the receipts and JSONL without a warm SQLite catalog.

An independently linked T3 child can precede or follow its parent's
disposition. During the same source walk, extract the start fingerprint,
parent ID, T3 flag, root runtime and thread anchors from each verified
original prefix in this dataset. Keep them in private `projection_state`
for delegation and ancestry checks, including incremental replay after
reopening the cache. Rebuilding replaces these witnesses atomically with
the rest of the projection. They create no Run, member, usage or link rows
and cannot satisfy a work result, registration or publication dependency.
Ownership has a wider scope than delegation. As the reader verifies the
original prefixes across the data repository, it feeds their events into
the same native ownership checks as visible files. It also reserves the
Run IDs and digests of record, message and turn claims. These checks do
not depend on the presence of a visible Run or a delegation edge. The
optional first task link of an interrupted resume is outside the prefix.

The reader checks visible files against those reservations and saves the
combined admission state in the same SQLite transaction. Incremental
batches use that snapshot even after reopening the cache. A draft owner
cannot submit new events. A different owner cannot take a reserved
position, even with a different revision ID. Conflicts roll back the
entire load or batch. The reservations supply no counter readings, usage,
links or publication evidence.

The [local draft commands](../cli/runs.md#local-drafts) preview without
writing. Confirmation rechecks the exact scope under the worktree lock,
data repository ingest lock, Run lock and pending lock, in that order.
A prepared handoff, deferred Run, existing link, terminal event or
nonmatching CLI start prevents release. The operator must verify actual
executor ownership. A filesystem receipt cannot establish that fact.

| Durable state | Next step after interruption |
| --- | --- |
| Release receipt and original pointer | Recheck the same confirmation and clear only that pointer. |
| Release receipt without its pointer | Release is complete. A successor owns its own pointer. |
| Resume receipt with the first task | Append exactly the deterministic task link. Accept only the original bytes or those bytes with that one link. |
| Resume receipt and matching link | Activate the original pointer in an idle worktree or verify the already restored pointer. |
| Resume receipt, link and pointer | Remove the verified receipt last. Ordinary writes and reporting can resume. |

Confirmation tracks the receipt, first link, pointer and final removal
separately. On an I/O error, read back the affected target before calling
that step failed. If the prior state cannot be verified, report an
unknown step. An earlier durable receipt still makes the operation
partial. A retry distinguishes verified earlier steps from new writes.

No operation rewrites published events. An end or publication still
requires a work item. Neither disposition discards pending evidence or
authorizes log access. An abandoned Run can be recovered if the work later
receives a real issue or pull request.

### Lock Files

Four locks have a lock file, which exists only while the lock is held. Its
existence keeps out releases up to 0.10.0, which know no other sign, and ART on
another system that reaches the same files. Each holder also holds a guard, an
operating-system file lock that ends with the process:

| Lock file | Protects | Guard |
| --- | --- | --- |
| `<git-dir>/art/active-run.json.lock` | The active pointer of the worktree | `active-run.json.lock.guard` beside it |
| `<config-dir>/.art-config.lock` | The user configuration and `producers.json` | `.art-config.lock.guard` beside it |
| `.<RUN_ID>.jsonl.lock` beside the Run file | One Run file | `.art/ingest.lock` |
| `.art-metadata.lock` in the directory of the dataset | PR records and work item links | `.art/metadata.lock` |

With [`--expect-run`](../cli/worktrees.md#guard-a-write-to-the-active-run) the
writer takes the worktree lock first, reads the pointer under that lock
and checks that the requested Run owns it without a pending handoff.
For links and imports the resolved target retains the lock across source
processing, the write transaction and local pending updates. The Run
transaction verifies the original start and rejects a terminal Run.
End and defer retain the lock through pointer cleanup. Each linked
worktree has its own lock. Explicit `--run` selects a destination
independently of this check.

- **Take.** ART takes the guard first and then creates the lock file with its
  mark in it: a version, the operating system, the identity of the guard file
  and the process ID. The mark is written to a file with a random name beside
  the guard and then linked into place, so the lock file never appears without
  it. The release removes the lock file first and the guard last.
- **Take over.** If the lock file exists although ART holds the guard, a mark of
  the same operating system and the same guard file proves that a killed process
  left it, and ART takes it over in place. Any other content is refused as
  `lock_unverified`, an empty file included.
- **Operating system.** Windows and WSL do not see each other's file locks, so
  the guard proves nothing about a holder on the other side. The data
  repository, the Git directory and the configuration directory must lie on file
  systems with file locks. Do not write to them from two computers at once.
- **Guard file.** Two data repositories can reach one record directory through
  [links](../cli/configuration.md#linked-record-directories), and each has an ingest lock
  of its own. A lock is therefore taken over only from the data repository that
  its holder used. The identity is the volume and file number. Where a file
  system states none, or gives a file another number after a remount, ART
  refuses the lock instead.
- **File systems without hard links**, and a lock file on another mount than its
  guard. ART creates the lock file there and writes the mark into it. A process
  killed between the two steps leaves an empty file, which has to be
  [deleted by hand](../cli/worktrees.md#startup-and-failure-recovery).
- **Published directories.** The guards lie outside `data/`, and stay in place.
  A write also removes the lock files of other Runs in its directory whose mark
  names the guard it holds. A Run whose start was killed is not written again
  and would keep its lock file otherwise.
- **Interrupted start.** `art run start` adds the pointer it is about to publish
  to the mark of the pointer lock. Until then, nothing else in the worktree
  names the Run ([failure recovery](../cli/worktrees.md#startup-and-failure-recovery)).

A process that is killed while it replaces a file or takes a lock can also leave
its temporary file, `.art-tmp-…` beside the target or `….new` beside the guard.
ART never reads such a file.

### Catalog

The catalog is keyed by the path of a Run file relative to the data repository,
stored losslessly as the platform's native path bytes. A refresh parses a Run
file again when its fingerprint changes and forgets files that are no longer
listed, so it follows Git checkouts, merges and rebases. The fingerprint and
contents of a file are written in one SQLite transaction.

**Version.** The catalog version covers its layout and every rule whose result
it keeps for an unchanged file: what the claims, anchors and streams of a line
are, and whether a line can be read. A writer rebuilds a catalog of another
version and a reader does not use it, so a rule change never leaves results of
the old rule behind. A unit test pins what representative lines are indexed as
under the current version.

**Writers.** Only writers change the catalog. Under the ingest lock, a writer
checks database ownership before making any changes. It commits any reset,
catalog markers, tables and indexes in one SQLite transaction. The subsequent
refresh runs in a separate transaction.

A writer refreshes the catalog when its
transaction begins, while it holds the ingest lock and over a complete view of
the data repository, so the claims it checks stay as it read them until it
commits. A Run file that cannot be read, or a line that no event decoder reads,
fails the write as it fails `art validate`, and the refresh is rolled back.

**Readers.** Content alone cannot tell a file caught while it is replaced from
a real edit, so nothing that a reader sees reaches a writer. A reader opens the
catalog read-only in one transaction, takes the entries of files whose
fingerprint is unchanged and indexes changed files in memory
(`catalog::StreamView`). Its view lists the parts of the data repository that
it could not read or classify. A projection accepts such an incomplete view and
reports the affected streams as partial (section 6.3); it opens no lock.

**Fingerprint.** It consists of the file length, modification time, file
identity and status-change time:

| Platform | File identity | Status-change time |
| --- | --- | --- |
| Unix | Device and inode | `ctime` |
| Windows | Volume serial number and 128-bit file ID | NTFS `ChangeTime` |

Replacing a file, by rename or `ReplaceFile`, changes its identity. Writing in
place advances its change time.

### Cache Recovery and Ownership

Damage to a cache never blocks a write. When a writer that opens, refreshes or
queries the catalog finds the SQLite file damaged or not a database, it removes
the file, rebuilds it from the Run files and runs the operation once more. A
reader that finds the catalog unusable scans the Run files. The projection
cache of a `--db` path applies the same rule.

Only a cache that ART created is removed. Any other file at a cache path, such
as a Run file passed by mistake, keeps its bytes, and the caller gets an error.
Ownership is decided before anything writes, whatever the layout version says
(`cache_file::ownership`):

- **Marked caches.** Each cache kind writes its own SQLite `application_id`,
  `ARTC` for the catalog and `ARTP` for the projection. Recovery reads it from
  the raw file header, which stays readable when other pages are damaged.
- **Unmarked databases.** A database without a mark is reset only when it
  consists of CREATE statements that ART issued for that cache kind before it
  marked its caches, and its tables include every table of at least one
  complete layout. The statements and table sets come from the Git history of
  ART (`cache_layouts.rs`). Statements are compared as SQLite stores them, with
  comments and spacing normalized, so types, keys, constraints and generated
  columns all count. Only SQLite's own objects, whose names start with
  `sqlite_` in any case, are left out of the comparison.

Opening a current projection needs only a reader. To initialize or replace a
layout, ART acquires the SQLite writer lock and checks the version and ownership
again. Another opener may already have created the layout and ingested records.
If a reset is still needed, ART drops the previous objects and commits the
ownership mark, version and new schema together. A failed build rolls back.
The CLI never deletes a `--db` path itself. Loading records replaces the
projection in a separate transaction.

**Reuse of a projection.** A load into a cache file also stores a stamp of its
sources in `projection_state`, in the same transaction (`store::reuse`). The
stamp digests the path and [fingerprint](#catalog) of every file and directory
under `data/v1` and `.art/drafts`, the dataset key and the fingerprint of the
running program, whose rules and registry decide the result. It covers all
datasets because counters and draft claims reach across them. A query whose
sources give the same stamp keeps the projection.

The sources are compared before and after a load. The stamp is stored only if
both give the same digest, so it describes exactly what the load read. A file
that was present only during the load changes the time of its directory. No
stamp is stored when anything changed within two seconds before the load,
because coarse file system times could hide another change, or when a counter
context was unreadable or invalid. A symbolic link or special file prevents a
stamp, also when it is part of the path to the data repository, because it could
lead elsewhere during the load. The times of the data repository's top directory
and of `data` count as well, so a cache file directly in one of them, whose
journal changes the directory, is never reused. Exchanging a directory above the
data repository and back during a load is not noticed. Adding Run events or a
PR record to a loaded projection removes it.
Versions before layout 57 do not know the stamp, and reset such a cache instead
of adding to it. `report compare` always loads, because it also collects the
snapshots before its cutoff, and leaves no stamp.

**Default cache.** Without a chosen cache file, a query uses
`.art/projections/<name>.sqlite`, named by a digest of the dataset key
(`TelemetryDb::query_repo_dir`). The check of the stamp, a load if one is
needed and all queries of the command share one transaction, so another command
cannot replace the projection in between. A load that gets no stamp still
answers, but is rolled back. The database refuses writes while it is queried.

This cache is optional, so no problem with it fails a query. If it is locked
for more than a second, or if its load or a query fails, the command loads the
records in memory and queries them again, which also gives the error of invalid
data. Unlike a `--db` path, a damaged default cache is never removed: other
commands may use it, or may have replaced it since. Queries that meet the damage
use memory until a user deletes the file. The damage of a page that no query
reads stays unnoticed.

No user has chosen this path, so the rules are stricter than for `--db`. ART
initializes only a missing or empty file and resets only a marked cache. It
decides this under the SQLite writer lock without opening the file again, since
closing a second descriptor would release that lock on Unix. It
uses the directory only if that is a real directory whose own `.gitignore` is
the one that ART writes, whatever the rules of `.art/` are.

### Trust Boundary

The catalog defends against concurrent writers and ordinary repository
operations, not against a local user who forges file metadata, for example by
setting a change time through the native NT interface. JSONL stays the sole
source of truth: `art validate` always checks the whole data repository without
the catalog.

### Git Directory State

The Git directories of the business repository hold the local state of open
Runs. Like `.art/`, nothing in them is published. Each file holds local paths.

| File | Content | Lifetime |
| --- | --- | --- |
| `<git-dir>/art/active-run.json` | The active pointer of the worktree; each worktree has its own, so a Run is ended where it started | Until an end, transfer, deferral, verified cleanup or local disposition releases it |
| `<git-dir>/art/pending/<RUN_ID>.json` | What the last import into an open Run left pending, per reader, file and range; `art run end` checks a declared end against it | Belongs to the worktree that imported; retained across local disposition until the Run ends, a deferral takes it or the worktree is removed |
| `<git-common-dir>/art/deferred/<RUN_ID>.json` | The deferred record of a Run whose end waits until its session stops (`art run defer`) | Until the Run ends; it outlives the worktree that wrote it, and every worktree of the repository reads it |

`art run finalize` imports the ranges of a deferred record again and ends the
Run in one transaction. No other import of the repository writes into the Run
meanwhile (`deferred_run_import`).

Each deferred record has its own operating-system file lock. Every end of the
Run in the repository takes it, so one process at a time defers, closes or ends
the Run, and a crash leaves no lock behind. The locks of the pending records
work the same way.
