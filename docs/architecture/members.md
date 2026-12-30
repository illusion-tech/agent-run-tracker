# Members and assignments

[Architecture](../architecture.md)

Resolve membership and distinguish a correction from a new claim.

[Fixed members and changes](#fixed-members-and-changes) ·
[Registration and continuity](#registration-and-continuity) ·
[Work analysis](#work-analysis)

## Fixed members and changes

`member_change` is one immutable `execution_evidence` fact per batch.
Its owner is always the original Run. Each edit names one individual
request or tool attempt, the effective evidence key, its digest and
prior value, and the replacement value on the same axis. The initial
cursor binds the native record, owner and original assignment. A later
cursor identifies the preceding edit. Host and native thread references
use distinct namespaces. Source proof identifiers are opaque. The
review captures the original selection. No token, price or counter
is writable through a member edit.

Resolve changes in append order within each Run. Reject a second successor
of a cursor, repeated edits to one axis in a batch, repeated proof IDs,
unknown keys and stale digests. The original transaction can replay
after another change without becoming current again. Resolve edges
across Runs only after loading the dataset. Check the child's immutable
start, declared parent, runtime and any observed host thread against
the delegation and each selected native position. Reject cycles,
cross-dataset references and missing dependencies. Keep revoked endpoints
in the validation graph. Do not use registration time to choose a winner.

A single linked item supplies the default scope. Multiple links without
member evidence supply an unresolved pool. A fixed assignment is immune
to later `task_linked` records. Actor, phase and task bindings advance
independently. A withdrawal leaves that axis unknown. A replacement
needs new evidence. A correction can name an item in the same declared
repository after the Run has ended. It creates no Run link.
When the task cursor is withdrawn, keep the immediately preceding
recipients on that member until it is assigned again. Include its
unallocated amount once for those tasks and the original Run links.

The derived `member_scopes` projection uses only public records.
`member_tasks` indexes the original and corrected items, including
withdrawals. The report joins those records to the existing reconciled
request rows by original owner and key, once per selected population.
An explicit shared request contributes once to each recipient and once
to a union. A pool contributes only when the selection contains all
candidates. Comparison groups keep cross-boundary work separate. The
original Run view, request keys and v1 rework bindings stay intact.
For the current member total, walk the parent links of the owners still
in scope. A Run without a reading leaves the total open unless an ancestor
covers it or an agreed empty inventory proves the empty member set.
This check leaves the assigned subtotal intact. It cannot restore the
historical charge of an owner whose members have all moved away.
See [member attribution](../cli/members.md#member-attribution-and-corrections).

## Registration and continuity

A [transfer](../cli/runs.md#hand-off-a-worktree) writes the successor's
`run_registration` in its creation batch. Its start digest, predecessor
start digest, task, dataset, storage months, opaque session identities
and one-use release anchor bind the edge. There is at most one successor.
Validate both endpoints regardless of replay order. Registration conveys
no delivery, delegation, phase, counter baseline or retry claim. A
`work_result` handoff still requires the specific contributing members.

A prepared ticket in the local pointer reserves the reviewed prefix and
the successor ID before its single-file commit. The old pointer remains
in place until the final replacement. Recovery accepts an unchanged
prefix with later evidence, compares the successor if already durable
and reuses its ID. The data repository never requires two coordinated
file replacements. The pointer and release input stay local.

A [retrospective receipt](../cli/runs.md#register-missed-work) binds a
fresh ID to an inclusive range on a named source. A repeated anchor
with different proof or overlapping ranges on one stream cannot create
another Run. For an ordinary retrospective JSONL import the adapter reads only the
digest-checked slice. Under the writer lock a `backfill_import` fact binds the
original registration digest to the sorted, distinct producer-independent
digests of new measurement records. Each must already exist in this Run and
can be covered once. Replay checks the public record bindings without needing
the private file. It relies on the writer to attest the verified input.
An unrelated or earlier unbound measurement stays unverified until its own
source is checked. [Hosted receipts](execution.md#hosted-backfill-receipts)
can bind existing requests after a guarded replay. Neither rule constrains
the outgoing source of a handoff.

The administrative clock stays separate from the request
sample, attested boundaries, tool intervals and acceptance clock.

## Work analysis

A `work_result` is a claim about one output of an item. Store the
original member keys, their immutable origins, opaque IDs for output
and evidence, and separate occurrence and registration times. The same
item and output must always refer to one storing Run and one set of
records. The evidence ID identifies a single observation. The writer
rechecks the reviewed selection, including the affected assignments.
Replaying an identical claim keeps the first registration time.

Resolve a reviewer or a receiving Run by its start, key and origin.
A historical reference needs a verified assignment to the same item.
An unresolved pool cannot establish that assignment. Rebuild checks
references across files independent of enumeration order. Handoffs form
acyclic chains per item with at most one predecessor and one successor
per Run. A parent and child cannot use a handoff to establish delegation.
Both endpoints must exist in the publication or on its reviewed baseline.

The current report evaluates both ends again. A reassignment can detach
a receipt. Delivery, adoption, review verdict and independence are
separate decisions. Keep opposing decisions visible. Require an explicit
independence attestation and a distinct known review or verification
agent. An agent that contributed to the output counts as a self-check.
Inspect repairs on the same item across all storing Runs, including
delegated work and bound repair links. Track participation in whole-Run
and request-level repairs separately from amount allocation. An active,
unchanged selection on a shared Run still identifies the repairer.
For a request link, check whether the task remains a candidate even
in the default pool. Moving the request away or revoking the link
removes that participation evidence.
Compare current labels as well as verified identities. For a native
Codex child use its provider instance and child thread. For a T3 root
or delegate use the instance, host thread and native session. A member
first recorded as unassigned needs a verified transfer to establish
delegation. Keep that proof for the covered member through later label
withdrawals and separate registrations of the same executor. Independence requires known
labels for the reviewer and all contributors to the output.
A verdict reached once its reviewer had begun such a repair counts as
a self-check. An earlier verdict keeps its standing.

Order the two by native times alone: the start, end and record time
that a source states for a request, and the start and end of a tool
call. Place the verdict at the later of its occurrence time and the
latest time of the cited record. The occurrence time is the operator's
statement on the clock of those records. It can move a verdict later,
never before the cited record. Place the repair at the earliest time
stated by any of its records. A tie is a recheck. So is a cited record
that belongs to the repair. A repair record without a native time leaves
an otherwise earlier verdict unordered. Count that verdict neither as a
self-check nor as independent. Registration time and arrival order never
decide. Historical cohorts retain their frozen acceptance evidence.
Keep the receipt with its original task even if all contributors move
away. Count it as detached in summary and detailed reports without
moving its former members' usage back to that task.

Project the same selected members by agent, phase, runtime, declared
entry surface, verified entry surface and reported model. A missing value
affects its own dimension. Keep request outcomes and tool attempts in
separate populations. Request retries and requests in a Run redo are
subsets of the total. Report their intersection and union separately
from tool retries. Repair links keep their original scope. Intersect
linked repairs with Run redos only when the selected links resolve.
An unresolved link leaves the overlap unknown. Never prorate elapsed
time from token shares.

For hosted work only a joined provider model and supported usage can
supply a reference price. Resolve configured and requested models in
two independent hypothetical estimates. Neither contributes to the
provider estimate or its lower bound. Keep source-reported cost on its
original basis. Reuse the same member population for comparison totals,
prices and per-acceptance rates once any group uses hosted evidence,
corrections, output evidence, explicit runtimes or model layers. Keep
the historical Run fields available. See the [evidence examples](../cli/members.md#work-results-and-handoffs).
