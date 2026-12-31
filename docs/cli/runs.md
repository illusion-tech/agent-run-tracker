# Start, hand over and link work

[Command reference](../cli-design.md)

Register work once. Transfer ownership, record missed intervals, set aside unlinked work or attach a commit.

[Run lifecycle (`art run`)](#run-lifecycle-art-run) ·
[Run identity and clocks](#run-identity-and-clocks) ·
[Hand off a worktree](#hand-off-a-worktree) ·
[Register missed work](#register-missed-work) ·
[Start a Run](#start-a-run) ·
[Show the active Run](#show-the-active-run) ·
[Local drafts](#local-drafts) ·
[Link work items](#link-work-items) ·
[Link a commit](#link-a-commit)

## Run lifecycle (`art run`)

### Run identity and clocks

One Git worktree has one active pointer. Keep it for a proven continuation of
the same upstream execution, including model or effort changes, a wait, or a
reviewer's subsequent repair. Keep the first role. Bind phases only to proved
request or tool members, leaving the others unassigned. A host thread alone
cannot prove continuity.

- A different executor taking control of the same work item gets a fresh Run
  and a directed predecessor link, even when returning to a previous executor.
  This records control, without asserting delegation, independent review or
  rework.
- Concurrent work needs separate worktrees. Use a parent only for a proved
  delegation. A fork has its own identity and needs separate evidence for any
  ancestry.
- Restore an existing identity only with its original records. An unregistered
  historical segment needs a fresh retrospective identity.

The JSON start receipt includes `registered_at_ms`, `started_at_ms` and
`year_month`. The two times agree on a normal start. The storage month may be
explicitly selected. Keep these separate from provider event times, attested
working limits and administrative closure. A missing boundary stays unknown.
First and last observations bound a sample only. Status and refused starts
expose `pointer_state`, including `ended_pending_cleanup` for a terminal Run
that still owns its pointer.

### Hand off a worktree

Prepare a private JSON file from explicit release evidence. The source
identifies the outgoing execution, the target identifies the incoming
execution. ART checks this assertion against its own records. The host or
operator must first establish that the executor has relinquished control. A
source still flushing output is allowed. An executor still working cannot be
released by this command.

```json
{"schema_version":1,"dataset":"demo","task_id":"gh:example/demo#187","evidence_id":"unique-release",
 "source":{"run_id":"run_01m9t0761tqytddpqpf3y53tbg","year_month":"2026-11","session_id":"old-session","released":true,"range":{"first":1,"last":7}},
 "target":{"session_id":"new-session","harness_id":"t3tools/t3code/desktop","harness_version":"unknown","role":"review","runtime":{"runtime_id":"anthropic/claude-code"}}}
```

```sh
art --json --repo demo --data-repo DATA run handoff --evidence-file release.json
art --json --repo demo --data-repo DATA run handoff --evidence-file release.json --expect-selection SELECTION
```

Preview reads the specified evidence and registered data without opening a
native log. Use stable, provider-qualified session IDs. A known inclusive
source range yields `sealed`. Omit the range for `range_pending` when the
source is unavailable. A terminal predecessor still holding the pointer yields
`ended`. Keep the private file through recovery. Only blinded anchors,
approved metadata and the original bounds enter the new Run. The disposition
describes the time of transfer. Later results stay with the original call. Use
the old `--run` and `--year-month` for guarded imports and explicit closure.
The normal finalization and publication checks still apply.

Confirmation locks the worktree and data repository, records a private ticket
in the old pointer, writes the successor, then replaces the pointer
atomically. On interruption use `run status` and repeat with the same evidence
and `resume_selection`. A pending ticket blocks ordinary pointer changes. A
confirmed retry after publication writes zero additional records. A changed
selection before confirmation requires another preview.

### Register missed work

Use `run restore` for a known original Run. For previously unregistered work,
select an explicit private JSONL file and an independent receipt. Use the same
top-level fields and target as for handoff, with a unique evidence ID and the
following replacement for `source`.

```json
{"first":1,"last":9,"sha256":"<lowercase SHA-256 of the selected bytes>","work_ended_at_ms":1796083186000}
```

```sh
art --json --repo demo --data-repo DATA run backfill --evidence-file receipt.json --file source.jsonl
art --json --repo demo --data-repo DATA run backfill --evidence-file receipt.json --file source.jsonl --expect-selection SELECTION
```

The bounds are inclusive, one-based physical lines, independent of any adapter
ordinals. Hash the selected bytes including their existing line terminators.
Each row must be a JSON object. At least one must identify the target session
by `session_id`, `sessionId`, `payload.session_id` or the ID in a session
metadata row. All such declarations and work item identities must agree.
A private, authorized projection may carry those fields when the native format
lacks them. The caller is responsible for the truth of this evidence and
stable session IDs across snapshots. ART cannot authenticate an operator's
assertion.

Omit unknown `work_started_at_ms`, `work_ended_at_ms`, `base_oid` and
`output_oid` independently. Times must be attested UTC Unix milliseconds. Use
full lowercase commit IDs in the current checkout. To attribute a contribution
without an original trailer, the selected source must additionally contain a
`commit_created` row with the exact `session_id`, `task_id` and `oid`. A
commit object alone establishes existence. ART never changes Git history.

Confirmation registers a fresh Run at the current time and UTC storage month.
It leaves the active pointer untouched and the retrospective Run open for
explicit collection and closure. Import usage with the normal adapter and the
returned `--run` and `--year-month`, then `run end` with that same target.
Registration adds no measured usage.

Ordinary log import checks the original physical lines, including line
endings, against the registered digest. It passes only those bytes to the
adapter. Keep the original file and line positions. Changes outside the
interval do not extend it. A change inside it fails before append.

An ordinary backfill import also requires the adapter to identify exactly
one native session after selection. Its identity must match the registration,
even when no selector is given. ART checks the Codex thread, the session
named by Claude Code transcripts (`sessionId`), OTel logs (`session.id`)
or session events (`session_id`), the Antigravity conversation inferred
from the directory and the conversation on retained Copilot spans.
In a shared Copilot export use `--session` to select the registered
`gen_ai.conversation.id`. Neither that option nor `--source-anchor` can switch
sessions. A mismatch returns `backfill_session_mismatch`. Missing or ambiguous
evidence returns `unverified_backfill_session`. The adapter can reject invalid
or mixed input earlier. No failed selection appends usage or a receipt.

Codex Desktop ordinal bounds must lie within the selected
source ordinals. A slice starting after line one needs explicit original
ordinals to avoid renumbering. Rotated watcher snapshots and database files
cannot serve as registered JSONL. Handoff ranges do not limit late evidence.

Each successful bound import that adds measurements appends a
`backfill_import` receipt. Check `timing.backfill_coverage` for
`verified_records` and `unverified_records`. These count persisted
measurement records, including updates. Request counts and token totals
have their own units. A hosted observation or earlier import without
a matching receipt remains visible with `unverified_backfill_usage`.
The registered interval cannot establish the attribution of those records.
Do not claim a fully verified historical total while any remain unverified.

Keeping the original receipt and selected bytes gives a repeatable result
even after closure. Conflicting evidence IDs and overlapping backfills of
the same stream fail. Correct existing published evidence through the
corresponding append-only evidence path.

### Verify a T3 backfill

Check for `guarded_import.backfill` in `ingest capabilities` for the
selected runtime. A normal [T3 timeline](t3.md) or [guarded launch](launches.md)
can now append `hosted_backfill_import` with the matching Codex or
Antigravity requests. The normal import can also add usage and outcomes.
For **evidence alone** on a closed backfill, include `--receipts-only`
on both commands. Use the original Run, month and independently verified
launch. The following example reviews one timeline segment.

```sh
art --json --repo "$repo" --data-repo "$data" ingest t3 --receipts-only \
  --run "$run" --year-month "$month" --file "$log" --evidence-file "$timeline"
# Check backfill[].review and the selected launches before confirming.
art --json --repo "$repo" --data-repo "$data" ingest t3 --receipts-only \
  --run "$run" --year-month "$month" --file "$log" --evidence-file "$timeline" \
  --expect-selection "$selection"
```

For a child, repeat the [verified launch pair](launches.md#import-a-verified-launch)
with `--receipts-only` on `ingest inspect` and `ingest codex` or
`ingest antigravity`. Read `binding.backfill` in both results. Confirm
one source at a time. A missing sibling need not delay a verified source.
This option does not accept a live Run, a checkpoint or an unregistered
source without native launch evidence.

| Review field | Meaning |
| --- | --- |
| `sources` | Physical line intervals, reader, opaque source and content references, eligible and previously covered counts for this selection. |
| `eligible_records` | Distinct measurements this confirmation can cover for the first time. |
| `already_covered_records` | Previously verified measurements in the Run across all sources. |
| `remaining_records`, `reasons` | Measurements still unverified after confirmation, grouped by cause. Other sources and ranges stay under `outside_reviewed_selection`. |
| `new_measurements`, `excluded_new_records` | Proposed new measurements, and selected requests absent from storage that evidence-only mode skips. |
| `independent_gaps` | When present on a launch, a missing compaction response remains separate from its verified requests. |

Keep the original JSONL, including line endings. For the root, ART
rechecks the registered session and the digest of the full registered
physical interval. For a native child or host delegate, the reviewed
interval spans its selected requests and contributing metadata within the
explicit launch range. Confirm its own digest, request set and delegation.
Parsing a prefix, a copied parent request, a neighboring turn or a late
tool result cannot extend the set. A changed selection requires a fresh
preview. An invalid launch, owner conflict or unreadable file stops that
source.

A Codex request can take its model or effort from a turn context or a
reconnected response. If any contributing row falls outside the reviewed
interval, the preview reports `backfill_metadata_outside_interval`.
ART keeps the merged measurement and withholds its receipt. For example,
if lines 1–2 are registered and line 3 supplies a missing model, the
request on line 2 stays unverified. A later identical repeat that adds
no fields does not prevent verification. For a delegate, review its own
authorized context rows explicitly when choosing the launch bounds.

Inspect `timing.backfill_coverage.hosted_sources` in `report runs` for
counts by native source. Repeating a confirmation skips existing receipts.
The evidence-only path leaves the original end declaration and assignments
intact. Check compaction, tool result and interruption gaps separately.
Claude Code, Codex revert suffixes, unassigned requests, provider receipts
and later usage revisions have no automatic interval proof here.

### Start a Run

```text
art run start --harness <ID> [--role <ROLE>] [--harness-version <VER>]
              [--runtime <ID> [--runtime-version <VER>]]
              [--task <TASK_ID>]... [--parent <RUN_ID>] [--year-month <YYYY-MM>]
```

- The roles are `implementation`, `review`, `research`, `verification` and
  `triage`.
- `--runtime` declares an exact registered engine for the root agent only.
  `--runtime-version` accepts three decimal components of one to six digits
  each. Omit an unknown version. A declaration adds a digest-bound
  `execution_evidence` record in the start transaction. `run status`,
  `run list` and Run rows in reports expose `declared_root_runtime` when
  present. A declared runtime neither grants access to a file nor identifies
  the engine of a child agent.
- The Git worktree must be idle. Start records `run_started`, with the current
  `HEAD` as `base_oid` when available, and one `task_linked` record for each
  distinct `--task`. Link work items that you do not know yet later with
  `run link-task`; the Run needs at least one before it ends.
- Each `--task` is checked as in [Work items](details.md#work-items) before anything is
  created. A malformed or foreign work item, or a dataset without a
  declaration, exits with code `2`.
- `--harness` must be an exact ID of the [harness registry](../registry.md).
  Anything else exits with code `2` and `unregistered_harness` before any
  write. Case variants and hint targets are named as candidates, never
  accepted.
- Start reports a build that does not match the
  [pinned release](setup.md#pinned-release) before it writes the Run; `--json` adds
  `art_pin`.
- Start also reports a Run that an earlier start left without a pointer when it
  was killed; `--json` adds `interrupted_start`
  ([failure recovery](worktrees.md#startup-and-failure-recovery)).

### Show the active Run

`art run status` shows the active Run of the worktree. With `--json`, `active`
holds the pointer and `task_ids` the work items that the Run file links.
`task_ids` is `null` when the file cannot be read. In an idle worktree both
fields are `null`. Check `pointer_state` before taking action. It can be
`idle`, `active`, `unverified`, `ended_pending_cleanup`, `draft_pending` or `handoff_pending`.
For the last case, keep the pointer and use `resume_selection` with the
original release file. Do not run an older writer against a prepared ticket.

For `draft_pending`, keep the pointer. Follow [local draft recovery](#local-drafts).

### Local drafts

When the work produced no issue or pull request, the owner can release a
Run started without `--task`. Choose `shelve` for work put aside or `abandon`
for work cancelled locally. Both retain the original evidence and support
recovery. Neither records a `run_ended` or a formal `cancelled` outcome.

Use the **original worktree**, the saved start ID and both destination flags.
First verify that the executor has stopped working on this Run and has
authorized this specific disposition. The ID alone cannot prove consent.
Check `art run status` and the start receipt. An unreadable task list
(`null`) cannot establish an empty one (`[]`).

```sh
art --json --repo "$repo" --data-repo "$data" run shelve --expect-run "$run"
# Review the preview. Substitute abandon on both calls for local cancellation.
art --json --repo "$repo" --data-repo "$data" run shelve --expect-run "$run" --expect-selection "$selection"
art --json --repo "$repo" --data-repo "$data" run drafts
art --json run status
```

Without `--expect-selection`, the three state-changing commands only
preview. Review `run_id`, `year_month`, `disposition` (`shelved` or
`abandoned`), and `resume_task` when applicable. `records` counts the
original events. `commits` and `requests` count commit links and request
completion events. `pending_imports`, `pending_requests` and `pending_tools`
describe this worktree's import records. These counts do not establish
coverage. Keep the entire `selection` private. On `draft_selection_changed`
(`retry: "preview"`), preview again and review the new selection.
On `retry: "verify_target"`, check the pointer, receipt and matching
original records before any further write.
Release confirmation returns `preview: false` and `released: true`.
Verify that the pointer is idle before starting another Run.

`run drafts` verifies and lists local receipts for this dataset and
worktree in `drafts`. Open drafts are absent from ordinary reporting,
`run list` and publication. They retain their claims after cache rebuild.
Another Run cannot reuse a reserved native request position, including
through the Rust incremental API. A conflict rejects the entire batch.
Even explicit writes to the saved Run are blocked (`run_is_draft`).
Keep its JSONL, the data repository's private `.art/drafts/` directory,
and the original worktree including pending records. Do not stage the
JSONL with Git. Do not use an older reader or writer on this checkout.

A T3 child linked to its own task stays reportable if its parent becomes
a draft, even if the child starts later. Local checks still verify the
parent and thread. Publication requires the parent in the selected files
or at the pinned base. If the parent is only a local draft, publication
of the dependent child stops with `missing_member_endpoint`.

When there is a real work item, verify it belongs to the original work and
repository. ART checks the declaration and syntax offline. It cannot check
that the issue exists. For example, a dataset declaring `gh:example/demo`
accepts `gh:example/demo#7` and rejects `gh:other/demo#7`. Preview in the
idle original worktree, then use the **new** selection.

```sh
art --json --repo "$repo" --data-repo "$data" run resume --run "$run" --task "$task"
art --json --repo "$repo" --data-repo "$data" run resume --run "$run" --task "$task" --expect-selection "$resume_selection"
art --json run status
```

Success returns `resumed: true`. The Run is open with exactly one initial
link. Its original ID, start clock and month remain in effect, including
time spent shelved. Verify the pointer and link. Add other genuine work
items with `link-task` and complete normal import, readiness and end checks.

**Confirmation failures.** Once writing begins, the JSON diagnostic
names the verified `run_id` and `operation` (`shelve`, `abandon` or
`resume`). Read the [exit contract](diagnostics.md#5-exit-code-contract) and the
following `steps` before deciding how to recover.

| Step | Failure code | What to check |
| --- | --- | --- |
| `receipt` | `draft_receipt_failed` | Check whether the original disposition or the confirmed resume task was saved. |
| `task_link` (resume) | `draft_task_link_failed` | Verify the original JSONL and its first task link. Repair write access if necessary. |
| `pointer` | `pointer_cleanup_failed` on release, `activation_failed` on resume | Verify the pointer in the original worktree. |
| `receipt_cleanup` (resume) | `draft_receipt_cleanup_failed` | Verify the matching link and pointer. The receipt still blocks ordinary writes while present. |

A confirmed receipt gives `outcome: "partial"` on a later failure,
including when a retry finds it `already_done`. An unsuccessful first
write gives `failed` if the old state is intact and `unknown` if the
result cannot be established. A later step can be `unknown` within a
partial result. All these write failures require `verify_target`.
Read the private selection from the verified receipt or the original
preview. Diagnostics omit it.

**Recovery.** Check both `run drafts` and `run status` after lost output.
A receipt with no `resume_task` and an idle worktree confirms release.
With the same pointer still present, repeat the original release confirmation.
If `resume_task` is set, repeat the matching resume confirmation, even if
the link or pointer is already visible. Use the saved `selection` of that
receipt. Once the receipt is gone, verify the original Run, link and
active pointer before continuing. A different owner, a prepared handoff,
a changed record or unavailable pending evidence requires investigation.
Never clear another pointer or invent a task to finish recovery.

A missing or shortened draft file stops new Run writes across the data
repository so a catalog refresh cannot free its claims. Restore the exact
original file. If confirmation reports `interrupted_start`, save the
reported Run ID and check that start separately. No draft or pointer was
changed. Recheck the worktree before repeating the confirmation.

### Link work items

`art run link-task --task <TASK_ID>... [--expect-run <RUN_ID> | --run <RUN_ID>] [--year-month <YYYY-MM>]`
links work items to the active Run, or to the Run that `--run` names.

- Links are only added, never removed. A work item that the Run already links
  is the same record and is skipped (`skipped_duplicates`). `task_ids` lists
  every work item of the Run afterwards.
- An ended Run takes no new work item (`work_item_after_end`, exit code `2`).

### Link a commit

```text
art run link-commit [--oid <SHA>] [--role primary-author|contributing] [--pr <N>]
                    [--expect-run <RUN_ID> | --run <RUN_ID>] [--year-month <YYYY-MM>]
```

`link-commit` records the full OID of a commit, which `art sync pr` maps and
the cache matches exactly. `--oid` defaults to the current `HEAD` and `--role`
to `primary-author`.

ART resolves `--oid` only where Git reads the repository in which the Run is
active. Git vouches only for the object database it reads, and a clone or a
fork shares the history of a repository, the `base_oid` of the Run included,
without being that repository. All of these conditions must hold:

1. Without `--run`, the active pointer of the worktree names the Run. With
   `--run`, this worktree or a linked one that shares its Git directory, in
   either direction, holds a pointer to the same target: the same Run, dataset,
   month and data repository.
2. The Run file of the target holds its `run_started` and no `run_ended`. ART
   checks this again under the write lock, because `run end --run` keeps the
   pointer and a pointer vouches only for its own data repository.
3. None of `GIT_DIR`, `GIT_COMMON_DIR`, `GIT_OBJECT_DIRECTORY` and
   `GIT_ALTERNATE_OBJECT_DIRECTORIES` is set, not even to an empty value. Git
   would then read objects that the Git directories holding the pointers do
   not show.

There, `git rev-parse --verify <OID>^{commit}` resolves a full or abbreviated
OID in either object format. A SHA-256 repository reads 40 digits as an
abbreviation. In Git, a ref spelled like the abbreviation takes precedence; a
commit that does not start with the given digits counts as no commit.
In a partial clone Git may fetch an object to determine its type. A refused
link can therefore leave the object in the local store without adding a
commit link to the Run.

Anywhere else nothing can expand an abbreviation. ART then accepts only a full
SHA-1 (40 digits) or SHA-256 (64 digits) hexadecimal OID and records it in
lowercase as given. This applies to:

- another clone or a fork, even one whose remote names the target repository;
- a Run that is active nowhere;
- any repository once the Run has ended, even where its pointer stays;
- another data repository of the dataset, such as one that does not hold the
  Run yet;
- any repository while one of the variables above is set.

A refused `--oid` writes nothing:

| Code | Exit | Cause |
| --- | --- | --- |
| `invalid_oid` | 2 | Not 4 to 64 hexadecimal digits |
| `unknown_commit` | 2 | No commit of the repository has that name |
| `ambiguous_oid` | 2 | The abbreviation names more than one commit |
| `abbreviated_oid_outside_repository` | 2 | An abbreviation outside a Git repository, or where `git` cannot run |
| `abbreviated_oid_unconfirmed_repository` | 2 | An abbreviation in a repository that does not meet the conditions above |
| `oid_resolution_failed` | 1 | Git could not be started to resolve the OID |
