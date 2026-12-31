# Execution evidence

[Architecture](../architecture.md)

Understand how an observation attaches to an executor and how later evidence revises measurements.

[6. Identity and Write Model (Schema v3)](#6-identity-and-write-model-schema-v3) ·
[6.1 Principles](#61-principles) ·
[Root runtime declarations](#root-runtime-declarations) ·
[Hosted request evidence](#hosted-request-evidence) ·
[Revert history and measurement revisions](#revert-history-and-measurement-revisions)

## 6. Identity and Write Model (Schema v3)

Follow a request from its original source through the Run file, the
projection and the report. Each stage retains its evidence boundary.

### 6.1 Principles

- Event identity derives only from upstream facts. The import path, machine,
  ART producer and import order never change an identity.
- `producer_instance_id` is provenance metadata. No identity, conflict or
  counter-stream comparison reads it.
- Run JSONL is append-only. The writer skips an identical record, rejects a
  different record under the same identity and never rewrites a record.
- A data repository receives Git commits, so the append-only rule is checked
  there by `art validate --base <REV>` (`baseline.rs`) against a baseline
  commit. A Run file that the commit holds must begin with the records it held,
  and a Run file or a PR or task record that it holds must stay at its path.
- Work item links preserve the normalized sets of claims, decisions and
  revocations at their original path. The writer checks the consistency of the
  graph across batches and serializes changes with PR replacements.
- Baselines, coverage and deduplication are decided when reading. The result is
  independent of line order, batch boundaries and database reopening.
- Each invariant has one definition. The writer, `art validate` and the
  projection call the same identity codec and the same rule set; no entry point
  has its own copy of a check.
- Harness-specific rules live in adapters and in the per-source identity
  grammar. The write layer never branches on a `source` name. The rule and
  projection layers do so only for facts of particular sources: Desktop usage,
  the source gaps of section 3.6, transcript coverage proofs, Copilot field
  evidence and hosted request bindings.

#### Root runtime declarations

An optional `execution_evidence` event is staged in the same transaction
as `run_started`. Its typed `fact` has `kind = root_runtime_declared`,
a registered `runtime_id` and an optional numeric `runtime_version`.
Its timestamp equals the Run start. The key
`art_cli:<run>:execution:ctx_<digest>` binds the Run and canonical fact
using the `art-execution-evidence-v1` domain. A changed fact under an old
key, a second declaration, a missing start or a native ID is invalid.
The event carries no usage, source anchor or input path. The writer and
`validate --base` reject a new root declaration appended to an existing
Run, even if the declaration claims the original timestamp.

The local projection stores the declaration separately from the harness.
Rebuild reads published events only. Missing declarations stay absent.
No request, child, model, price or work item is assigned by this
declaration. The v1 binding inputs of existing Runs remain unchanged.

#### Hosted backfill receipts

The schema v3 `execution_evidence` fact `hosted_backfill_import` references
the original registration event digest. Its `interval.source` is the native
request anchor. For a Codex native child this is the child's thread even
though the parent session is shared. The root uses the registered physical
line bounds and content commitment. Each delegated source has a separate
commitment over its own inclusive lines, using the same digest domain.

Each entry in `records` binds the physical `line`, native `position`,
producer-independent request digest and digest of the complete
`hosted_member`. The reader determines whether the position is a Codex
ordinal or an Antigravity step. Both line and position increase strictly.
The T3 launch ordinal belongs to the launch evidence. It never indexes
the source file.

For Codex, optional `records[].dependencies` lists additional physical
line and native position pairs that contributed to the measurement.
The reader retains the original response identity while tracking the
reconnect row that supplied a model, the selected turn context and the
response that linked it. A later turn can also rule out a fallback.
An unchanged duplicate or a late tool outcome adds no dependency.
All contributors must fit inside the same reviewed interval. Several
requests may reference the same context. Contexts are never counted as
requests. The root interval stays fixed. Delegate bounds include only
contributors explicitly selected by the guarded native range.

The guarded reader matches original bytes and private identities. Public
validation checks registration, earlier membership, native key, record
digests and single coverage. It cannot authenticate the operator's private
input. The selection commits to eligible rows before removing overlaps.
Under the writer lock, subtract previously covered records and append only
the remainder. The projection reconstructs coverage from these facts
without changing the measurement, member or Run status.

#### Hosted request evidence

For a T3 Run, admit a native request and its `execution_evidence` fact
of kind `hosted_member` in one transaction. Codex and Antigravity keep the
native reader's key. Hosted Claude Code uses a derived message digest.
Each request remains the only measurement. Its evidence names that key and
binds the canonical event with the producer ID cleared. The same
observation from a second importer reuses the first registration time.
The evidence key uses the same Run-scoped digest as a declaration.

The fact carries the runtime, any safely observed engine version, the
Run-local agent reference, and separate opaque references to the provider
instance, native session and host threads. All agents share one host
root. T3 delegates have distinct host threads. A Claude Code delegate
has its own Run with a declared parent. Its `root` agent keeps the
delegate's own `host_thread`, and `root_thread` names the delegating
thread beside a delegation reference. The launches of that Run use the
delegate's thread. The parent is a required T3 Run in the same dataset.
Its children must agree on the delegating thread, and its own hosted
requests must match that thread, in either arrival order. The parent must
be present in the publication or its baseline. A first-level native
Codex delegate shares the host thread and root session, has its own
native thread and needs an explicit native parent. One agent cannot
silently change instance or thread. The file may establish a child before
the first request by the root. A contradictory parent, a missing member,
two owners or a changed request under a binding invalidates the Run.

For a [child with inherited history](../sources/codex_desktop_jsonl.md#inherited-native-child-history),
verify both headers and the inclusive native boundary before projecting
the child's records. The local selection digest still covers the copied
prefix. Store a `codex_child_history` outcome with its opaque thread,
`first`, sorted `inherited` pairs of parent response and usage digests,
and the distinct child-scoped `compactions` in the selection. This
observation carries no usage or T3 launch. It must have a native child
binding. All of that child's request and tool positions must be at or
after `first`. Snapshots must agree on the boundary and inherited
responses. Within the Run, compare each copied response against its
siblings' copies and the original parent measurement when available.
Reconcile all native `planner_usage` readings of that parent response
before accepting either the copy or another reading. Reject conflicting
counts. A child request bound to this history cannot acquire a different
native reading through a single-header replay. Independent provider
receipts retain their usual reconciliation rules.
Resolve compaction gaps against admitted responses on that thread.

The incremental API retains duplicate Codex requests until it has
seen the entire batch. For a copied parent response or a request on
the inherited child thread, compare each replay with the original
member digest, which excludes the importing producer. Check committed
bindings even when the batch adds no rows. A mismatch rolls back all
writes, including any new bindings and idempotency keys.

For Codex, reserve the corresponding CLI thread anchor for the native
source and claim the response within the native thread. This blocks
ambiguous cross-format overlap and re-keying the same response at a new
ordinal. Matching identifiers alone cannot establish that two sources
are independent. A different provider instance cannot disambiguate a
collision in the native keys. Reject the overlap until it can be resolved.
The same claims apply in the transaction catalog and offline validation.
Independent data copies must pass validation together.
The projection checks each affected Run before rebuilding its member
index. Reports group the existing measurements by these bindings, never
their evidence rows. See [guarded T3 imports](../cli/t3.md#guarded-t3-imports)
for the private evidence boundary and limitations.

#### Revert history and measurement revisions

For a verified Codex revert, keep the original thread and session and
give the suffix an opaque log, predecessor and inheritance boundary.
The boundary binds the source instance, predecessor log and exclusive
ordinal and byte positions. Reserve each log position and reject cycles
and inconsistent origins across all Runs, including separately imported
suffixes. The new request key uses the scoped
response. The older ordinal key remains valid for its original request.
Never carry a cumulative endpoint across that branch. The exact native
evidence required is in [the Codex source contract](../sources/codex_desktop_jsonl.md#reverted-threads).

A `planner_usage` observation carries the subject and six nullable
counters in [usage field order](../../src/usage.rs). Fold active observations
field by field, including the original unless explicitly superseded.
An upstream revision references the original or a specific observation on
the same subject. Require a positive, increasing sequence and retain every
field disclosed by its predecessor. Competing successors both contribute
evidence. A disagreement withdraws the corresponding exact amount and
dependent estimates. It cannot undo the request. Replaying the original
file preserves its identity and the first registration time.

An inventory has one immutable identity in a closed Run. Resolve explicit
supersessions within that Run before comparing every remaining list.
Records targeted by earlier revisions stay in the log and earlier
snapshots. Unknown predecessors, cycles and reused IDs with different
contents invalidate the revision.

For an independently verified aggregate, constrain the same population
and cutoff. Add disjoint main and descendant contributions once and
compare them with the whole tree. Equal amounts cannot establish common
scope. A contradiction retains the maximum proven lower bound and leaves
the exact amount open. Unallocated tokens cannot supply a model, cost,
latency, completion state or request count. The
[coverage reader](../../src/request_coverage/tokens.rs) accepts these constraints
from trusted Rust callers. ART exposes no T3 aggregate import.
