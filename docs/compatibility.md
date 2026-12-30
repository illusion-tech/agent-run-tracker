# Compatibility and upgrades

Use the [release notes](../CHANGELOG.md) for the changes in each version.
This guide covers the changes since ART 0.12.1 and upgrades from 0.11.0
and early T3 builds. ART 0.12.1 lets you select
[later Codex turns after a T3 disconnect](sources/codex_desktop_jsonl.md#earlier-disconnects).
It keeps the same record formats and cache layouts.

The next release supports [private checkpoints](cli-design.md#resume-a-checkpointed-collection)
for reviewed Codex Desktop and T3 timeline imports. Check
`sources[].checkpoint.schema_version = 1` before opting in. Use a supporting
CLI and the same local data repository for every subsequent batch and end.
Older binaries and other clones cannot see this local guard. A checkpointed
Run needs verified sources and readiness for a new complete end. The
unavailable Desktop latency remains unknown, even when the collection
itself is verified. Uncheckpointed Runs keep the existing end rules.
An ended T3 owner may replay its recorded segment. A previous partial
declaration and its gap reasons remain in the public records even
after a late import resolves a local checkpoint gap.
Check `steps.intent` on a failed checkpointed write. A saved intent
can require recovery even when the Run file is unchanged. Handle
`partial` and `unknown` with `verify_target`. Event totals may be absent
when ART cannot verify an append.

Check `sources[].checkpoint.verified_prefix_replay` before resuming
with only the remaining T3 segments. Check
`sources[].checkpoint.resume_after_interruption` before previewing a
window beyond an interrupted batch. The local reader accepts earlier
journals without deferred segments. After deferring a write, keep using
a CLI that understands those segments. Keep the local journal and owner
index together. They need no public schema change or cache rebuild.

The next release supports [local drafts](cli-design.md#local-drafts)
for existing open, unlinked CLI Runs and new ones. Drafts require no
public record migration or additional change to layout 56. Upgrade **all** readers and
writers sharing the checkout first. Older builds ignore private receipts,
can count drafts and can write to them. A draft keeps its original JSONL
in the dataset. Preserve the ignored `.art/drafts/` receipts and the
original worktree's pending state together with the data. Copying only
the dataset loses the local disposition. Do not discard the worktree
or change the data root while a receipt is outstanding. Resolve any
`draft_pending` operation with the same build and reviewed inputs.
Rebuilding the cache preserves local T3 parent checks for linked children
while excluding draft usage and links. Publication still requires a
publishable parent or an existing endpoint at the pinned base.
Rust callers must refresh a projection with `TelemetryDb::load_repo_dir`
or `rebuild_repo_dir` after a local disposition or resume. Reopening the
SQLite file retains its last snapshot. `ingest_events` rejects an entire
batch containing a draft owner in that snapshot with `run_is_draft`,
including a replay of the original start. Verified drafts also retain
their native positions and record, message and turn claims across the
data repository. A conflicting batch under another Run fails before
projection. If a development cache has only draft endpoints and returns
`draft_admission_missing`, reload it from the original files and receipts.
On a [draft confirmation failure](cli-design.md#local-drafts), check
`outcome`, `steps` and `retry` even when the process exits without a
success receipt. A partial resume may already be bound to its first task.

The next release can [plan from T3 pages](cli-design.md#plan-from-host-pages).
Check `sources[].timeline.pages.schema_version = 1`. ART 0.12.1
understands existing v4 and v5 projections but cannot read this new
private input. Retain an unverified gap if no checked projection is
available. Refresh contradictory page snapshots before retrying. The
page reader checks each launch against its own page before merging
overlaps and checks native planner identities before registration.
Planning changes no public records, validators or caches.

The next release adds a schema v3 outcome for
[native Codex children with inherited history](sources/codex_desktop_jsonl.md#inherited-native-child-history).
ART 0.12.1 cannot validate or rebuild a Run containing
`codex_child_history`. Upgrade readers, validators and the data
repository pin before sharing such Runs. Existing files require no edits.
Rebuilding a report cannot recover requests that a previous import
refused. Verify the delegation and preview the original file again.

It also adds [`art run readiness`](cli-design.md#check-before-the-end) and
`art run end --require-ready`. Record formats, `art validate` and the defaults
of `art run end` do not change: an end without `--completeness` still declares
`complete`, even for a Run without any usage. Pass `--require-ready` in new
automation. To find such Runs in existing data, use
`art report runs <TASK_ID> --unmeasured`.

**Update publishing scripts before upgrading.** Every changed
[`art publish`](cli-design.md#publication-art-publish) now requires
`--expect-scope` from a fresh `--dry-run`, including ordinary Runs.
Read top-level `selection`. Older member confirmations must be renewed.
Direct pushes also reject push URLs to another repository. A PR retry
without a push repeats full candidate validation and can exit with code
`2` if the branch tree differs (`unit_branch_tree_mismatch`). Units unchanged
against the baseline remain no-ops. Rust callers can preview with `publish` or
`publish_watched` and must send changes through `publish_scoped`
with `Some(&report.selection)`. Add `selection: String` to `Report` literals.

Ordinary imports can opt into [confirmation](cli-design.md#confirm-a-direct-import)
with `--expect-selection`. An explicit file preview naming the data root,
dataset and Run now reads that destination, so counts can include coverage
and usage revisions. Omit the Run for a standalone source preview.
Historical records, validation, reporting and caches need no changes for
either confirmation feature.

The next release also adds [`--expect-run`](cli-design.md#guard-a-write-to-the-active-run)
for writes to the active Run. It requires no record, pointer or cache
migration. Existing commands keep their targeting rules. A conflicting
status on an implicit end adds `code: "run_status_mismatch"` to the JSON
error. Scripts that retry a write should save the start receipt and
pass the same ID on every attempt. Check the command's help before use.
With ART 0.12.1 or earlier, use the original explicit destination, Run
and month where supported.
Verify any end before clearing its matching pointer. Avoid an unguarded
retry if another executor could have taken over.

### Worktree preflight

The [workflow preflight](cli-design.md#workflow-preflight) adds a read-only
command with its own `preflight_schema_version`. Existing commands retain
their destination rules, pin policy and validation behavior. No event, cache
or config migration is needed. A historical Run may be readable yet lack
the runtime or task evidence needed to recommend a continuation.

Probe `art --json describe preflight` on the installed binary. ART 0.12.1
lacks this command. On older builds verify the pointer's destination locally
before using `run status`, which can follow that pointer even with explicit
global flags. Check the dataset declaration, work item, build, readers and
deferred records separately. Pause tracking when any binding is uncertain.

### Offline workflow discovery

[Workflow queries](cli-design.md#check-a-workflow-offline) add
`workflow_schema_version`, `input_checked`, optional `native_version` and
`sources[].workflows` to `ingest capabilities`. Allow those fields in
closed JSON readers. This change needs no record migration or cache rebuild.
The existing `supported` flag still means a reader is present.
Match each workflow by source, `via` and evidence version. Codex CLI
replay has separate direct and process meter rows. Only the latter
checks the process version.

T3 JSON preview and timeline guidance now use the same fixed Chinese
text under both display languages. Use structured fields for decisions.
Terminal output continues to follow `--lang`.

For mixed installations, first run the original command without
`--workflow` or `--native-version`. ART 0.12.1 has neither option.
Treat an absent or unrecognized workflow declaration as `undeclared`,
even if the source supports other guarded imports. Older builds with
`guarded_import.native_child_history` retain that specific declaration.
Its absence leaves copied Codex history unverified. Never substitute
`history_versions`, which applies to reverts.

## Upgrades move forward

1. **Finish interrupted transfers.** Use the same build and private evidence
   to resume a [handoff](cli-design.md#hand-off-a-worktree). An older writer
   can miss a pending ticket. Check `art run status` in each worktree.
2. **Upgrade readers and validators first.** Check `art --json version` and
   the [data repository pin](cli-design.md#pinned-release). After verifying
   the published release, update `art-version.json` in a separate reviewed
   change. Upgrade all writers before sharing new evidence. A reader that
   understands schema v3 can still reject a new event or ignore a new field.
3. **Rebuild local reports.** Select the same dataset and data directory as
   before. Run `art sync rebuild` for SQLite layout 56, which adds
   [rewrite diagnostics](cli-design.md#diagnose-a-rewrite-chain) from existing
   PR records. ART 0.12.1 uses layout 55. Writers refresh
   the claim catalog to version 21 in 0.12.1. The next writer rebuilds it
   at version 22 to reserve compaction request digests across direct and
   hosted imports. Replay needs only the published records.
   Keep any authorized originals you need to [recover missing evidence](#when-to-return-to-the-source).
4. **Check the result.** Run `art validate` and `art report doctor`. Compare
   the same work items before and after the upgrade. For a proposed data
   change also run [baseline validation](cli-design.md#validation) against
   the published base. Review the full scope with `art publish --dry-run`
   before confirming `--expect-scope`.

## Releases may break

A release can change the CLI, identifiers, public Rust types, record formats
and cache layouts. A repository that has moved forward has no supported
downgrade path. Rebuilding a cache never converts the source files.

### The data repository pin

`art report doctor`, `art run start` and `art publish` warn about a mismatch
and continue. CI uses the pinned release. A locally successful command
can still produce records that an older validator rejects.

## What changes in historical reports

Existing Run files, recorded statuses and v1 link digests stay intact.
The same evidence can give a different answer to a question about
coverage, cost, timing or independent review.

| What you see after rebuilding | How to interpret it |
| --- | --- |
| 37 requests become 37 observed, total unknown | A log proves which requests were seen. An exact count requires an independent inventory for that scope. Use `request_coverage.observed_request_count` and `exact_request_count`. Direct imports keep their legacy `single_model_requests`, top-level `request_count_known` and compact `count`. |
| A first Codex CLI reading of 700 contributes zero to the lower bound | The starting counter is unknown. An earlier reading of 400 in the same continuous stream proves 300 of growth. This also applies to cumulative cost. Check `missing_initial_baseline`. |
| Two readings of 400 contribute 400 instead of 800 | An old CLI reading lacks the thread alias needed to rule out overlap with Desktop on the same Run or task. ART retains the Desktop reading and withholds the unverified CLI amount and cost. Check `ambiguous_usage_overlap`. |
| Linked subtotals, breakdowns or retry amounts change | These views use current corrections, supplements and disputed fields. An existing link still verifies against its original measurements. |
| A known subtotal accompanies an unknown total | An uncovered Run, missing launch or unresolved allocation can leave `member_work.assigned` known while `member_work.total_tokens` is null. Per-acceptance rates may be lower bounds. |
| A Run shows additional gaps | Repeated reasons appear once per Run. Earlier tool defaults can be unknown. A missing Antigravity result cannot prove cancellation. A missing agent or assignment does not imply lost usage. |
| Counts or times change | Timing includes Claude Code transcript requests and reconciled Codex process requests. A Desktop metadata revision still counts once. Requests without timestamps contribute no timed observation or duration. Missing Run API readings can leave `run_api_duration_ms` null while `observed_run_api_duration_ms` remains available. |

Use [`metric_coverage`](cli-design.md#effective-coverage) for each metric.
A tool can lack a result even when the token count is exact. Check the
observed sample before comparing success rates. Older numeric timing
fields can still contain zero when no timing was measured.

### Comparisons and review

- Keep the registry, pricelist, comparison manifest, cohort and acceptance
  snapshot fixed when reproducing a result. Use `member_work.analysis.model_quality`
  for corrected members. `included` and legacy `observed` and `plan_deviation`
  retain their whole-Run scope.
- A withdrawn assignment leaves work unresolved for its last recipients.
  Moving the last contributor leaves the original task's evidence visible.
  A gap between two imports can close when another task accounts for the
  intervening launch. A missing launch inside an explicit selection still
  limits the total.
- A repair by the same executor can disqualify a later independent pass,
  even after a label withdrawal or a delayed delegation. A repair link on
  a shared request can establish participation without allocating cost.
  A verdict before the first repair can stand. A tie or later verdict is
  a self-check. Unknown ordering cannot establish independence.
- Native tool times count towards the comparison window. A result at or
  beyond the exclusive cutoff can invalidate a snapshot. See
  [work item comparisons](cli-design.md#comparing-work-items).

## When to return to the source

The [projection changes](architecture.md#64-write-and-projection-transactions)
in #222 preserve the event and cache formats. When upgrading from ART 0.12.1
(layout 55), [run `art sync rebuild`](#upgrades-move-forward) to build SQLite
layout 56 for the rewrite diagnostics in #220. ART uses existing public Run
and PR records. You do not need to import private logs again.

| Situation | Action |
| --- | --- |
| Only the cache layout changed | Rebuild from the public JSONL. No raw logs or private receipts are required. |
| A call, compaction marker or identity was never recorded | Preview the original authorized file and range. Append verified evidence to the original Run where supported. |
| A caller selected the wrong backfill session | Check the original session and selection. The public receipt alone cannot reconstruct the private selection. |
| Owners, revisions or response identities disagree | Reconcile the source copies before combining them. Validation and rebuild cannot safely choose a winner by file order. |
| ART 0.12.0 rejected a later Codex turn after a T3 disconnect | [Check for an intervening closed root](sources/codex_desktop_jsonl.md#earlier-disconnects) and preview the original authorized session again. A rebuild cannot add the missing requests or change an end declaration. |
| An early T3 trial lacks required members or merges disconnected segments | Recollect authorized sources in a fresh trial data root. Use one Run per verified segment. |

### Run handoff and retrospective registration

[Handoff](cli-design.md#hand-off-a-worktree) keeps late results with the
outgoing Run. Publish the predecessor first or include both Runs together.
[Backfill](cli-design.md#register-missed-work) creates a fresh registration
for missed work. A published Run cannot acquire a new registration by
editing its start. Use `run restore` for an existing Run.

For a new ordinary backfill import, supply the registered JSONL lines.
After applying any selectors, the adapter must identify exactly the
registered session. A conflicting selector, a different directory-derived
session or an unresolved session blocks the write. Direct Runs and guarded
host imports keep their own selection rules.

Check `timing.backfill_coverage` for unverified historical measurements.
Registration elapsed time stays separate from observed activity.
Retrospective administrative time contributes no work duration.

### Metric coverage and end declarations

An open Run keeps its initial gaps. A partial `run_ended` can name
attempts in `tool_gaps`. A matching late result can close the current gap
for that attempt. The original end declaration stays in the file.
Unscoped `pending_tool_result` and `unresolved_tool_results` gaps survive.
Tool results cannot clear `missing_response_records`.
See [ending a Run](cli-design.md#end-a-run).

A `codex-desktop-0.4` usage revision replaces the set of
`missing_compaction_responses` even when the token reading stays the same.
Repeated markers for one missing response count once per Run. Older sources
with only a reason contribute one additional gap together. Two known
missing responses plus those sources mean at least three.

Reimport the original range with its markers intact. A matching response
outside the range can clear the gap without contributing its tokens.
A lost or replaced reference can cause `ambiguous_usage_overlap`.

### Direct Codex tool evidence

Check `sources[].direct_tools` for `codex-desktop-tools-1` on
`openai/codex/desktop`. The [native session reader](sources/codex_desktop_jsonl.md#pending-tools-and-the-last-line)
records an attempt at initiation. Its `pending` state and later
`:tool:<stage>` results describe one attempt. An unresolved attempt blocks
complete closure. Historical text-only timings survive. New tool durations
need a verified end. The `codex exec --json` input format is unchanged.

- A late result needs the original call. A published call without the
  required identity digest can replay unchanged. A changed result can
  fail with `unverified_desktop_tool`. A tool without a native ID can
  replay only under its original owner with the same evidence.
- A T3 `codex_tool_position.desktop_call` and a direct `native_item_id`
  can identify the same attempt. One digest has one owner per provider
  instance, session and thread. Reimporting the original T3 selection can
  add a locator. A moved copy without a stable ID can still count twice.
- Verified logs can reuse an ordinal for distinct calls. A direct tool
  has no verified log identity. Its thread and position must be free of
  T3 claims and verified rollback entries. A metadata revision reserves
  the original position. Narrowing a range cannot bypass a conflict.
  A running web search with a terminal flag fails preview.

### Hosted execution declarations

ART 0.11.0 cannot validate T3 Code Desktop or read the new
`execution_evidence` records. Check the [host and engine](adapters.md#hosting-a-native-engine)
before import. Earlier Runs keep any missing root declaration or agent
identity. A model or file format cannot establish either one.

- **T3 timelines.** Use [timeline version 5](cli-design.md#collect-a-t3-task-across-engines)
  for a task. The single-turn and timeline routes both write `t3_run`.
  Keep the same targets on replay, including after filling a gap. Shared
  Codex prefixes must agree on response identity and usage. A shorter
  matching prefix is valid. Retain ordered `codex_turn.members` and any
  `prefix` witnesses. Revert suffixes keep separate response keys and
  `hosted_member.history`. Existing ordinal keys remain valid.
  Both automatic routes reject `thread:delegated-task:` threads as
  independent roots. Use a [verified launch](cli-design.md#import-a-verified-launch)
  for Codex and Antigravity delegates. A Claude Code delegate requires
  [timeline delegation evidence](cli-design.md#delegated-claude-code-threads).
- **Claude Code delegates and compactions.** ART 0.12.1 and earlier reject a
  `hosted_member` whose `root` agent carries a delegation, and one that binds
  a compaction request. Upgrade every reader and the validator of the data
  repository before you publish either. The parent of a delegated Claude
  Code Run must be in the same dataset and present in the publication or
  its baseline. Records of ordinary threads and their replays are unchanged.
- **Ownership.** A T3 request needs its own `hosted_member`. The catalog
  also reserves direct Claude transcript identities. Mixed hosted and
  unbound Desktop usage on one thread, conflicting CLI thread aliases
  and contradictory revert histories fail validation or rebuild.
  Replays must keep the launch version and original owner.
- **Antigravity.** A `planner_binding` can connect a response and ACP send
  to a native step. `planner_origin` and the timeline's `planner` witnesses
  constrain the user-input interval. A fuller transcript can expose a reused
  response or an intervening input. Re-preview the authorized sources to
  check an earlier selection.
- **Models and usage.** Keep `codex_sampling`, `planner_usage`, `run_inventory`
  and its `supersedes` reference separate from `openai_response` and
  `gemini_response`. A configured model, log label or inventory alone
  cannot establish provider pricing on a bound request. Direct imports
  retain their existing pricing rules.
- **Outcomes.** Readers must handle `outcome`, `codex_turn` and
  `nonterminal_poll`. A wait can return while its script is still running.
  Rebuilding cannot infer a missing outcome. Check the
  [source capabilities](adapters.md#hosting-a-native-engine) before replay.
- **Corrections and deliveries.** `member_change` and `work_result` can
  follow closure. They preserve the original Run and task links. Check
  [publication scope](cli-design.md#publication-art-publish) for every
  affected file. Missing delegated endpoints or conflicting successors
  block publication.

The [Codex process meter](cli-design.md#verified-codex-process-metering)
needs a dedicated direct CLI Run with verified launch and continuity
evidence. An old counter reading or absent resume flag cannot establish
a fresh process. Overlap with an existing thread claim fails in either
import order.

## Rust and JSON consumers

### CLI diagnostics and command descriptions

The [JSON process contract](cli-design.md#5-exit-code-contract) keeps the
exit codes, `kind`, `error`, successful output shapes and command-specific
failure fields. Update strict readers to accept additional fields, including
`diagnostic_version`, `phase`, `code`, `retry`, `outcome` and `steps`.
Read stderr line by line for JSON warnings followed by the final failure
object. Keep stdout for completed checks and earlier watch receipts even
on failure. Text-only warning consumers should use `warning` in JSON mode.

Probe with `art --json describe` and check `schema_version` before relying
on the command description. Older binaries can reject the command and emit
unversioned diagnostics. Preserve their existing exit-code handling and
stop automated retries when the effect of a write is unclear. In particular,
absence of `published` does not prove that a push failed to reach the remote.
In a description, combine common result fields with all matching variants.
Use `selected_by` for projected reports. Check the full set of constraints
before assembling a command. For instance, the event names accepted by
`copilot install-hooks` are now listed by the parser. An unknown event still
exits with code 2 and is classified as `invalid_value` at parse time.

Treat [command effects](cli-design.md#offline-command-description) as
possible even when a previous run was offline. A partial clone can populate
its Git object store during `sync pr`, `validate --base`, `run start`,
`run link-commit --oid` or `report doctor`. Apply the `without_base`,
`without_oid` and `without_db` overrides when appropriate. Publication
previews now enforce local-only object reads.
An unreadable pin can report `unconfirmed` with reason `pin_unavailable`.
If the baseline comparison needs missing objects, obtain them before
retrying the preview. No historical records need migration.

Use `scope` to place inherited options. A script that supplies `--minify`
before `report` must omit it from the report arguments. Older builds could
accept both copies for some reports. Repeated copies now consistently fail
with exit code 2 and `argument_conflict`. A single copy still works in either
position. The `values` of `--primary-source` describe the existing meter
check, including its private execution-time error for unknown sources.

Check `retry` even when an unfamiliar `code` replaces a generic
`validation_failed` or `runtime_error`. For example, a missing Run and a
member publication destination mismatch both require target verification.
No additional retry happens inside ART.

Rust callers can use `publish_with_progress` for step details. Existing
publication entry points and receipt types remain available. These CLI
changes require no record migration or changes to historical validation.

### Report and record types

[Task field selection](cli-design.md#select-task-fields) is opt-in.
ART 0.12.1 has no `--fields` option. Check `art report task --help`
before using it. Existing report commands keep their output. A selected
object can omit required fields of the full report and include `page`
metadata. Parse it according to the requested fields. No data or cache
migration is required for field selection.

Readers with closed schemas must accept the new report fields, end receipt
counts and v3 variants before writers emit them. Update struct literals
and exhaustive matches as applicable.

| Rust type | Required change |
| --- | --- |
| `UnresolvedCommit` | Supply `rewrite_candidates: Vec<RewriteCandidate>`. Doctor JSON omits the field when empty. Older reports may suggest `--rewrite` even for intermediate links already covered by a failed chain. |
| `RunFilter`, `RunDetail` | Supply `unmeasured` and `measurement`. Prefer `..RunFilter::default()`. |
| `RunListRow`, `Timing` | Supply `timing` and distinguish verified and unverified records in `backfill_coverage`. |
| `ExecutionFact` | Handle `RunRegistration` and `BackfillImport`. |
| `EventPayload::RunEnded` | Supply `tool_gaps`. Use `Vec::new()` for an unscoped historical end. |
| `EventPayload::DesktopUsage` | Supply sorted, distinct `missing_compaction_responses: Vec<PublicAnchor>`. Use an empty vector for no known IDs. |
| `Fact::CodexToolPosition` | Account for `desktop_call: Option<PublicAnchor>`. |
| `outcomes::Fact::CodexChildHistory` | Handle the child thread, inclusive first position, inherited response and usage digests and compaction references. These supply no usage. |
| Claude transcript `Pending` | `forced_tools` counts tools within `forced`. JSON omits the new count. |
| Member `Analysis`, `DoctorReport` | Supply `model_quality`. USD estimates make `DoctorReport` implement `PartialEq` only. |

### Incremental writes

`TelemetryDb::ingest_events` checks the entire batch against committed
records. A conflict or orphan rolls back the batch. Previously accepted
incomplete batches can fail. Rebuild from complete Run files.

- Submit a registration with its new start, task and any output link.
  Include the predecessor in that batch or commit it first. A backfill
  receipt follows the measurements it covers in the same Run.
- Supply the original call and its source bindings in the same or an
  earlier batch. A hosted tool needs the original request and membership.
  A CLI meter cannot authenticate a T3 tool. A Desktop supplement alone
  cannot prove a call predates a scoped end. A T3 locator with a Desktop
  digest requires the native attempt. A conflicting root runtime rejects
  the batch even when declared later.
- Supply a native child member in the same batch as its first child
  history or an earlier batch. Parent requests and subsequent native
  readings must agree with the usage witnessed in copied history.
  This check applies in either import order.
- For the child's own requests and the parent responses it copied,
  reusing a request ID must preserve the original evidence. Only
  `producer_instance_id` may differ. A mismatch returns
  `conflicting_history` and rolls back the batch, even if the history
  arrives later in that batch. Supply compatible extra fields as a
  separate native reading. Other requests retain their replay rules.
- A Claude Code compaction belongs to one Run across direct and T3
  imports. A second owner fails with `record_owned_by_other_run` on
  incremental import and on rebuild. If the cache lacks these claims,
  the first incremental compaction batch recovers them from the stored
  requests. Exact replays keep their owner.
- An exact replay writes zero events. Reusing a scoped end ID for a
  different declaration, including a change of scope, yields
  `conflicting_run_end`. Two unscoped legacy ends retain ID-only replay.
- Reusing a Desktop revision ID for different evidence yields
  `conflicting_desktop_usage`. Missing identities must agree even when
  counts match. A 0.4 revision needs its own ID. Changing the importing
  producer alone is harmless. Rebuild checks superseded revisions too.

## Published records keep their meaning

Run files are append-only. `art validate --base` rejects changes to
published lines. A [merged PR](cli-design.md#merged-pull-requests) can gain
`commit_rewrites` after a rebase without changing a Run. Earlier PRs
retain direct and short-ID matching. Validators through 0.10.0 reject
the new field.

Adapters accept the [documented source generations](adapters.md#sources).
Published records from retired sources remain readable with missing usage.
See the [execution attribution checks](acceptance-188.md#upgrade-and-privacy)
for examples of mixed-data validation and clean rebuilds.
