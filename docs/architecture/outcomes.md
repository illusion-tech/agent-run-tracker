# Outcomes and retries

[Architecture](../architecture.md)

Bind an outcome or retry to existing evidence without adding usage.

[Outcomes and retry membership](#outcomes-and-retry-membership) ·
[Additional observations](#additional-observations) ·
[Direct Codex process observations](#direct-codex-process-observations)

## Outcomes and retry membership

A v3 `execution_evidence` record of kind `outcome` observes an existing
request, a retry edge, a tool attempt or a result for that attempt.
Validate all references over the complete Run
before projecting it, regardless of arrival order. An attempt belongs
to one scoped call and at most one request. A call and its attempts
have one Run owner. A separate tool retry edge can arrive later. Until
then the attempt counts without an inferred predecessor. Require
matching predecessors and an acyclic graph. Request retry edges connect
separate requests. They cannot supply a missing request or a tool result.

The private [T3 page reader](../cli/t3.md#plan-from-host-pages)
normalizes selected launch headers, local item references and
caller-authorized source names into the v5 timeline. Its pre-registration
plan has no Run identity or access to the store. Both paths use the
same native identity checks and segment boundaries. When targets are
provided, the partition also preserves previously measured owners.
Only the bound preview computes the selection for a write. Pages, paths
and local names stay out of events.

A public `t3_run` observation names one host launch through derived
thread, launch and provider references. The ordinal belongs to the
thread. `first` and `last` bound the expected work interval, including
other ART Runs. The sorted subject set may be empty until a source
becomes available. All measured subjects bind to the same root context.
A change of root engine, provider instance or native session requires
a new ART Run. An observation must
agree with the root declaration and cannot reassign a measured subject.
Both the launch and the thread/ordinal pair are exclusive across ART Runs.
A change of measured owner ends the previous segment even within the
same native session. A later backfill cannot reopen that segment.

An Antigravity launch can carry a sorted `planner` list. Each entry
joins an opaque step subject to its blinded response, tools and input
interval when visible, with the input position for ordering. Join these
observations across all Runs and batches before checking ownership.
A later input cannot fall between two steps of one launch. Two launches
cannot claim the same interval. A visible step without a measured
member supplies no request, owner, outcome or amount.

A task groups these observations by work item and T3 thread. Repeated
observations can fill a missing launch or extend a prefix. A hole between
the earliest and latest bounds, including a tail left by an interrupted
multi-file import, prevents an exact token total. This also covers
independent version 4 imports on either side of a missing turn. Between
disjoint intervals, a measured launch assigned to another work item
accounts for its ordinal alone. It cannot fill an explicitly selected
interval or supply any of its usage. Apply the same usage gaps to task,
member and comparison totals. Timing-only gaps leave token sums intact.
A missing-file observation reserves an interval without claiming its
requests. A later native restart can therefore fill the gap in another
Run for the same work item. The combined launch history must still
keep one consecutive native session segment per Run. A missing ordinal or
unverified intermediate launch breaks the proof of continuity. Check the
combined candidates against stored claims before writing the first file.
Recheck the history on incremental import, validation and rebuild,
including independent data copies. Derive member coverage from current
assignments while keeping the original task interval for each contributor.
No scope can prove what happened before the first bound or after the last one.
The per-Run detail joins unique member subjects to the same reconciled
measurements as the task report. No token count comes from a host summary.

The direct Claude transcript reader reserves an additional claim for
the public message digest. This prevents cross-reader double counting
without changing the original record. The hosted reader folds all blocks
of the same message before replacing its ID and drops the raw usage object.
Compaction calls follow the same rule with a digest of their request ID.
Both file rebuilds and incremental projection bind that digest to one
Run. A conflict rolls back the entire load or batch. The cache persists
the digest and its owner with the other admission checks.
A matched subset cannot prove transcript completeness. Distinct tool-use
IDs in one message cannot multiply the token amount.

A version 4 private T3 observation joins one host Run and provider
instance to a Codex root turn through a unique completed native item.
The CLI derives the ordered request witnesses from that turn and uses
the usual member and position checks. A [closed intervening root](../sources/codex_desktop_jsonl.md#earlier-disconnects)
can establish separation from an earlier interrupted turn. This check
creates no claim or end event for either earlier turn.

A [verified command completion](../sources/codex_desktop_jsonl.md#late-command-completions)
can contribute a `tool_result` after the root closes. It uses the
attempt at the original invocation. Its arrival changes neither the
turn window nor the request witnesses. The outcome participates in
the guarded preview and confirmation alongside other tool evidence.
When the local T3 command identifies a nested process without an outer
call match, only the private selection and preview retain that evidence.
The process exit cannot settle any script attempt.

The public `codex_turn` observation
references its first bound request and the ordered list of all root
requests in the selection. It stores derived host Run and
native turn references, the inclusive window, a closure flag and the
derived response references of any remote compactions. The activity
item and raw identities stay local. For ordinary non-reverted turns,
`prefix` records pairs of digests through the selected end. One digest
identifies the thread and ordinal. The second binds that position to
the blinded response and the presence and value of each usage field.
Use the original observation for a selected request with a subsequent
supplement. A prefix disagreement rejects the combined admission
before writing. Verified reverted histories use their separate branch
and response identities. Within one Run, keep an unchanged pair or
planner witness on the first launch that recorded it. Compare the full
value before reuse so a changed witness still reaches admission.

Reserve both references for the owning ART Run. Within that Run require
a one-to-one host Run and native turn binding, the same first position
and subject, no overlapping turns and no extension beyond closure.
Sort prefixes by end position on validation. Later prefixes must retain
all earlier compaction references and the earlier request sequence as
a prefix. Reconnect duplicates require agreement on usage. Rebuild the tail gap until a matching
closed observation arrives. A compaction gap requires its own measured
response in that Run. Neither observation creates usage or certifies
the population of requests.

For a guarded Codex selection, derive the logical call from the provider
instance, native session, native thread and verified call or item ID.
Use one initial attempt with the local label `native`. An extra attempt of
that call needs a verified retry edge. A `codex_tool_position` observation
reserves the original Desktop position or the verified post-revert log
position for that attempt. Its optional `desktop_call` digest binds the
same private ID and namespace as a direct import. A legacy locator
and its corroboration can coexist for the same attempt. Neither adds
usage. Another position in the same log can identify the same attempt.
Another call cannot occupy
that position. Reject reuse of one call ID across ambiguous branches.
Check the scoped attempt against a bound thread and any suffix boundary
on validation and cold rebuild.

A verified retry can retain the original tool's agent and runtime.
It does not inherit a request, phase or task from that edge. A tool
transfer requires its own position inside the delegation interval.
The parent request's position cannot establish this.

The verified launch supplies the agent and runtime for this thread.
The tool's request reference stays empty without an independent link.
A delegation for a tool must cover its own initiation positions.
A request's position cannot substitute for them. Keep all distinct
structured outcomes for the attempt. Pending or indeterminate observations
do not erase a terminal, and incompatible terminals resolve to conflict.

In a supported [Code Mode result](../sources/codex_desktop_jsonl.md#guarded-tool-joins),
a wait may return a running cell. Record the wait as `nonterminal_poll`.
Its observation is resolved but excluded from terminal counts. The
script stays pending until a terminal is verified. A later wait can
supply the script's result without establishing the script's end time.
This state is valid only on a native Codex attempt and cannot supply a
request outcome or exit code.

When writing a new end, resolve observed tool attempts under the Run
lock. Require an explicit partial end with `unresolved_tool_results`
for pending, unknown or conflicting attempts. Preserve the original end
when late evidence changes the current report. A tool-only gap cannot
withdraw independent usage evidence.

For a scoped partial end, store the unresolved attempts in the optional
`run_ended.tool_gaps` array. Each item holds the opaque `attempt` anchor
and the state `pending`, `unknown` or `conflict`. Sort by anchor and reject
duplicates. A direct anchor binds the original Desktop ordinal entity.
A guarded anchor identifies the original attempt in the same Run. Never
store the native call ID, arguments, output or path. An empty array is
omitted and conveys no authority to release a declaration.

Validate the snapshot against the exact file prefix at the end, including
on a cold rebuild of a direct Desktop file. A supplement alone cannot
establish that the original call preceded the end. Native timestamps
can repeat, so timestamps alone cannot identify later receipts.
The projection binds each scoped end ID to a digest of the complete
typed event in the transaction that admits it. Check the digest before
skipping a duplicate, even after rebuilding or receiving later evidence.
An exact replay adds nothing. A different declaration, including adding
or dropping the scope, rolls back the batch. Keep the historical ID-only
rule when neither end declares a scope.

Keep a digest for each direct Desktop usage revision, even after a later
revision replaces its contribution to the report. Compare the typed record
including the required source anchor, adapter version and complete set of
missing responses. Only the importing producer may differ. A conflict on
any revision rolls back the batch on incremental import or file replay.

The unordered incremental API requires the named initiations and evidence
for each stated gap in the batch or the previous projection. Check the
merged Run's tool graph against the verified hosting records and request
digests or the corresponding meter scope before settling a gap. Both
readers check the native source, request scope, thread and root runtime
against the same hosted graph. A delegated child can use another runtime.
Check Codex meters against the CLI entry and any declared engine version.
Recheck existing attempts when a later declaration arrives. Reject a
contradiction in the same transaction. Recompute current reasons from
the merged attempts on every update. Remove the scoped declaration only
after all its members resolve. A later conflict restores that gap. Retain
the original end time, completeness, reasons and counts separately.
An independent request gap, an unscoped declaration and new outstanding
attempts remain visible.

Resolve distinct confirmed states before computing rates. Identical
evidence is idempotent. A terminal supersedes pending and unknown
observations. Different terminals conflict. Keep one interval per
attempt with consistent endpoints and leave disputed timing out of
the sum. Derive Antigravity planner latency from the first verified
start once every slot has one unambiguous start. This leaves the original
measurement unchanged. Outcome evidence never contributes token measurements.

For task reports, intersect request retry successors with active
Run redo members using the existing request references. Keep the v1
binding unchanged. Withhold an exact overlap if the selection is stale,
shared, indivisible or disagrees with a member amount or subtotal. See
[the evidence formats](../cli/evidence.md#request-outcomes-and-retries).

## Additional observations

Four kinds of `execution_evidence` refine coverage and models. A
`run_inventory` stores the upstream reference, root, closed interval and
sorted set of expected subjects. A `codex_sampling` fact records available
turn and sampling fields from a bound Codex 0.179.0 or 0.180.0 request. An
`openai_response` fact supplies the model or individual counters of an
existing response. A `gemini_response` supplies a model for a bound
Antigravity step after checking a separate response join. Only the
inventory may refer to unseen requests.
The CLI accepts a separate, minimal [private export](../cli/evidence.md#independent-request-evidence).
For Codex the public subject binds the runtime-scoped provider instance,
native session and thread-scoped response. For Antigravity it binds
the instance, session and native planner request key. Raw identifiers
stay local. Different observations retain separate immutable identities
and times of first registration.

The cache indexes observations by Run, keeps the native request bounds
before deduction, and resolves supplements only for reporting. For each
field, take the one disclosed value if all witnesses agree. Omission
provides no value. Explicit zero participates. Conflicting values withdraw
the exact field and retain the largest observed lower bound. Apply subset
constraints again, then derive totals and reference costs. Cache reads
belong to input and reasoning belongs to output. A correction to usage
cannot create a request, change its native counter baseline, rewrite a
Run status or enter a v1 link digest.

Resolve configured, requested and provider-reported labels separately
through the embedded registry. A different selection and report for one
request count as a routing difference. Multiple canonical IDs in a single
layer of that request mean conflict. Neither condition changes another
request's attribution or its token count.

## Direct Codex process observations

For [verified processes](../sources/codex_cli_jsonl.md#verified-processes),
a `codex_meter` fact binds a direct CLI Run to a provider instance,
root thread, primary format and process. The two source anchors
reserve the thread against legacy and T3 overlap. A third anchor
identifies the metering scope across worktrees, business repositories
and Runs. It fixes the primary channel. A verified distinct instance
gets a distinct scope even when thread and response text coincide.
Launch ownership, execution IDs, native ordinals, response references,
the zero origin and each successor are exclusive claims. All cross-file
checks run under the writer lock and again in offline validation.

The append-only log separates exec turns, origin evidence, native
intervals and whole-Run inventories. Only normalized counters and
opaque references cross the evidence boundary. ART rebuilds
derived request rows in causal order. An endpoint from another business
repository enters only as context. Process chains are acyclic. Missing
or regressing fields cannot carry an endpoint forward. Adding a native
interval changes the workload projection independently of the raw CLI
endpoint. A late inventory affects request coverage alone. A CLI
aggregate has no model request identity in reports.
