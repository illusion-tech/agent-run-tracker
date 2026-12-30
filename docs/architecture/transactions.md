# Transactions and replay

[Architecture](../architecture.md)

Follow an import through validation, durable writes, projection and replay.

[6.4 Write and Projection Transactions](#64-write-and-projection-transactions) ·
[6.5 Record Kinds and Revisions](#65-record-kinds-and-revisions) ·
[6.6 In-place Range Import](#66-in-place-range-import)

## 6.4 Write and Projection Transactions

The store has a write layer and a projection layer. Both run in explicit
transactions and share the identity codec and the rule set.

**Write transaction.** The data repository has one write entry for Run records,
and a write transaction writes exactly one Run file. Appending to one file is
atomic, while appending to several files is not, so the transaction covers
exactly what can be committed atomically:

- **Begin.** A transaction names its Run (new, existing, or either), takes the
  ingest lock of the data repository, refreshes the local catalog (section 6.8)
  and opens the Run file under its lock. If part of the data repository cannot
  be read, claim uniqueness cannot be proven and the transaction does not
  begin.
- **Handle.** The transaction is the opened Run. Its queries and batches need
  no handle, so nothing that names the Run can outlive the transaction or reach
  another one.
- **Stage.** Staging applies the record rules, compares replays with existing
  records, adds anchor evidence and checks claims against the other Run files.
  Staged batches are private to the transaction.
- **Commit.** Committing consumes the transaction and appends the staged
  records, after it verifies that the file still holds the content read under
  the lock. A transaction commits at most once. A failed commit leaves the file
  as it was, so the same operation can be retried unchanged.
- **Exclusion.** Independent transactions exclude each other. A second
  transaction in the same thread fails at once. Other threads and processes
  wait for the lock, for up to 30 seconds.

**Projection transaction.** Applying a batch to the SQLite projection is
atomic: idempotency keys, facts, counter readings and the recomputed shares of
the affected streams commit together or not at all. The batch takes the
database write lock when it begins, not when it commits. Any failure, including
a failure of the final commit, rolls the batch back and restores the set of
streams awaiting recomputation. A retry on the same connection or after
reopening therefore equals one successful import into a new database.

Loading a dataset replaces the projection with the one that its current files
define, in one transaction. The projection is a function of the files present
at the load, never of what an earlier load saw. Ingesting a batch adds to the
current projection. Both entries apply the same rules, so a load equals
ingesting the same records in any order and in any batches.

## 6.5 Record Kinds and Revisions

The event model separates four kinds of usage record. They take the place of
exemptions keyed by source name:

- **Request record**: one upstream request.
- **Turn record**: the usage of one model in one turn, over a number of requests
  that the source does not state, as in
  [Claude Code session events](../sources/claude_code_session_events.md). It is a
  delta, so turns add up like requests, but it counts toward no request count or
  latency.
- **Run usage summary**: usage that an upstream source reports for a whole Run
  or Run tree, such as a Codex Desktop usage summary. Reports weigh own usage
  against tree usage as section 3.2 describes. `run_ended` carries no usage or
  cost: `art run end` states how the Run ended, and `art report task` adds up
  the usage of the Run from its records.
- **Revision**: a record that supersedes earlier records of the same identity.
  It carries `revision_of` (the record identity) and a monotonic `revision`
  number taken from upstream evidence. The projection uses the highest
  revision. Equal revisions with different content are conflicts.

**Coverage proofs.** A `transcript_coverage` record is no usage record. It
states what one import of a Claude Code transcript file read in the range it
selected, in counts and digests only ([coverage
proof](../sources/claude_code_transcript.md#coverage-proof)). It claims only its
own identity, which names its Run and the digest of what it states. Importing
the same content again therefore writes nothing, while a file that has grown
gets a new proof beside the earlier ones.

**Work item links.** A Run names the work items it works on in `task_linked`
records, one per work item, never in `run_started`. A work item is a GitHub
issue, or a pull request without one, written `gh:<owner>/<repo>#<number>`. A
Run links one or several work items, declared at the start or added later, and
an ended Run links at least one (`run_without_work_item`). Links are only
added, and only before the end (`work_item_after_end`). The record carries no
time, so linking a work item again writes the same record, which the writer
skips. Reports count a Run of several work items whole under each of them and
once in a summary.

**Dataset declaration.** A dataset records the work items of one repository,
which the data repository declares in `data/v1/datasets.json`. Every reader
therefore checks the same rule without configuration of its own:

- A work item of another repository fails in the writer, in `art validate` and
  for the `task_id` of PR and task records alike (`work_item_elsewhere`).
- A dataset without a declaration takes no record at all, linked or not
  (`dataset_undeclared`).

The declaration is maintained by hand and is no record; a change to it is no
appended data (section 6.1). [Work items](../cli/details.md#work-items) describes
the file and every code.

**Sessions.** `run_started` names no session. The harness session that the
records of a Run come from is their source anchor (section 6.2), which binds
records to a Run through claims. A session ID generated by ART would state
nothing more.

## 6.6 In-place Range Import

A source that supports ranges imports a bounded part of its upstream log in
place, by upstream positions such as ordinals or steps, or by upstream times
such as the start of each Claude Code request. [Range
import](../sources/ranges.md) and the source pages state the unit and bounds of
each source. Codex CLI logs and the Copilot sources have no range.

Copying or truncating a log to mark Run boundaries is unsupported. Disjoint
ranges of one log map to disjoint record identities, so importing them into one
or several Runs never double-counts.

Within one source and source anchor, an adapter describes each piece of
upstream usage by one record only.

For a [confirmed direct import](../cli/preview.md#confirm-a-direct-import),
the preview and writer use the same target-aware projection. Its local
digest includes the resolved file and dataset identities, Run declarations,
source selectors, actual boundaries, pending state and sorted event digests
with producer identity removed. Codex Desktop binds the cumulative prefix
through the upper bound. Claude Code session events bind the baseline and
final readings of each selected turn. The writer takes the lock before reading
the source, compares the projection and stages those events. Registration,
cross-Run checks, duplicate handling and the redaction gate still run.
Local digests and private inputs never become events.
