# Compatibility and upgrades

ART 0.13.0 adds reviewed publication, optional guards for active writes
and imports, private drafts and resumable collection. Existing valid
public records need no edits. A cache rebuild cannot recover evidence
that never reached a Run.

## Upgrades move forward

1. **Finish pending operations.** Check the original worktree and data
   root for a [handoff](cli/runs.md#hand-off-a-worktree), draft operation,
   deferred end or checkpoint. Use the original evidence and a supporting
   build for recovery. Keep the private files with the checkout.
2. **Update scripts before switching writers.** In particular, publication
   now requires confirmation for every changed candidate. Update strict
   [JSON readers and Rust callers](#rust-and-json-consumers).
3. **Upgrade readers and validators first.** Verify the released CLI and
   registry. Update `art-version.json` in a separate reviewed change.
   Use the matching release locally and in CI. Upgrade every reader and
   writer sharing a data checkout before enabling drafts.
4. **Rebuild local reports.** Keep the same data directory and dataset.
   Validate the combined inputs and resolve duplicate claims. Run
   `art sync rebuild` for SQLite layout 56. Writers rebuild the local
   claim catalog at version 22. Keep original JSONL files and private
   receipts intact.
5. **Check the result.** Run `art validate` and `art report doctor`.
   Compare the same tasks across versions. For changes to shared records,
   [validate against the published base](cli/setup.md#validation) and
   review the complete candidate before publication.

### Releases may break

The CLI, public Rust types, cache layouts and accepted evidence can
change together. There is no supported downgrade after moving forward.
Schema v3 alone cannot establish reader compatibility.

### The data repository pin

[Check the pinned release](cli/setup.md#pinned-release) even after a
successful local command. `report doctor`, `run start` and `publish` can
warn and continue when the pin differs. CI validates with the pinned
release. An absent pin, an unverified origin and a mismatch are distinct.

### Hosted backfills after 0.13.0

Historical Runs remain readable with their original gaps. Upgrade every
reader and validator before sharing a [hosted receipt](cli/runs.md#verify-a-t3-backfill).
ART 0.13.0 cannot parse the new schema v3 fact. Rust consumers must handle
`ExecutionFact::HostedBackfillImport` and `BackfillCoverage.hosted_sources`.
The latter defaults to an empty map and is omitted when empty. A guarded
import on a backfill can append receipts even on replay. Renew old
selection tokens and check the preview before writing.

### Moving from 0.12.1

| Area | What to change |
| --- | --- |
| [Publication](cli/publish.md) | Preview with the intended options. Pass the top-level `selection` to `--expect-scope` for every changed publication. Renew older member confirmations. Direct pushes need matching fetch and push repositories. A PR retry validates the branch tree even without a push. |
| [Active writes](cli/worktrees.md#guard-a-write-to-the-active-run) | Save the start receipt. Pass `--expect-run` on the first attempt and retries. Explicit `--run` targets a saved Run independently and leaves the active pointer intact. |
| [Import](cli/preview.md#confirm-a-direct-import) | For optional confirmation, preview with the same data root, dataset, Run, month, file and bounds. Pass the returned `selection` to `--expect-selection`. A standalone preview cannot authorize a write. |
| [End](cli/end.md#check-before-the-end) | Use `run readiness` and `run end --require-ready`. The default still declares `complete` without usage. Find those Runs with `report runs <TASK_ID> --unmeasured`. |
| [Drafts](cli/runs.md#local-drafts) | Preserve `.art/drafts/`, the original JSONL and pending worktree state. Older clients can count or mutate drafts. Resolve `draft_pending` before new work. |
| [Checkpoints](cli/checkpoints.md) | Keep the original local repository, journal and owner index. Recheck the source before a complete end. Older clients and other clones cannot enforce a private checkpoint. |
| [T3 plans](cli/t3.md#plan-from-host-pages) | Require `timeline.pages.schema_version = 1` for page input. Existing v4 and v5 projections remain usable. Never invent a missing launch. |
| [New observations](#hosted-execution-declarations) | Upgrade before sharing `codex_child_history`, delegated Claude Code Runs or hosted compactions. The old validator rejects them. Resolve conflicting direct and hosted compaction claims before rebuilding. |

### Worktree preflight

Read the [decision and prerequisites](cli/preflight.md#workflow-preflight)
even after exit 0. Without `preflight`, check the pointer's destination
locally before `run status`, which can follow the pointer even with explicit
global flags. Verify the declaration, pin, reader, original month, task,
ownership and deferred work separately. Pause tracking on any uncertainty.

### Offline workflow discovery

Check `workflow_schema_version` and the source's declared workflows.
An older build can report `supported: true` while a particular route is
undeclared. Check source, engine, evidence version and native version
separately. See [workflow discovery](cli/discovery.md#check-a-workflow-offline)
for the distinction between capability and evidence from the actual file.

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

Use [`metric_coverage`](cli/coverage.md#effective-coverage) for each metric.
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
  [work item comparisons](cli/compare.md#comparing-work-items).

## When to return to the source

Rebuild to recompute from existing records. Reopen private sources only
with authorization and only when the original evidence is missing.

| Situation | Action |
| --- | --- |
| Only the cache layout changed | Rebuild from the public JSONL. No raw logs or private receipts are required. |
| A call, compaction marker or identity was never recorded | Preview the original authorized file and range. Append verified evidence to the original Run where supported. |
| A caller selected the wrong backfill session | Check the original session and selection. The public receipt alone cannot reconstruct the private selection. |
| Owners, revisions or response identities disagree | Reconcile the source copies before combining them. Validation and rebuild cannot safely choose a winner by file order. |
| ART 0.12.0 rejected a later Codex turn after a T3 disconnect | [Check for an intervening closed root](sources/codex_desktop_jsonl.md#earlier-disconnects) and preview the original authorized session again. A rebuild cannot add the missing requests or change an end declaration. |
| An early T3 trial lacks required members or merges disconnected segments | Recollect authorized sources in a fresh trial data root. Use one Run per verified segment. |

### Run handoff and retrospective registration

[Handoff](cli/runs.md#hand-off-a-worktree) keeps late results with the
outgoing Run. Publish the predecessor first or include both Runs together.
[Backfill](cli/runs.md#register-missed-work) creates a fresh registration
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
See [ending a Run](cli/end.md#end-a-run).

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

- **T3 timelines.** Use [timeline version 5](cli/t3.md#collect-a-t3-task-across-engines)
  for a task. The single-turn and timeline routes both write `t3_run`.
  Keep the same targets on replay, including after filling a gap. Shared
  Codex prefixes must agree on response identity and usage. A shorter
  matching prefix is valid. Retain ordered `codex_turn.members` and any
  `prefix` witnesses. Revert suffixes keep separate response keys and
  `hosted_member.history`. Existing ordinal keys remain valid.
  Both automatic routes reject `thread:delegated-task:` threads as
  independent roots. Use a [verified launch](cli/launches.md#import-a-verified-launch)
  for Codex and Antigravity delegates. A Claude Code delegate requires
  [timeline delegation evidence](cli/t3.md#delegated-claude-code-threads).
- **Late Codex commands.** A writer with
  `turn_evidence.late_command_completion` can recheck an earlier refusal
  using the original numbered log and T3 item. Replaying the same range
  can append a [command result](sources/codex_desktop_jsonl.md#late-command-completions)
  to an existing attempt. Historical reads, validation and saved Run
  declarations are unchanged. No rewrite is needed.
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
  [publication scope](cli/publish.md#publication-art-publish) for every
  affected file. Missing delegated endpoints or conflicting successors
  block publication.

The [Codex process meter](cli/meter.md#verified-codex-process-metering)
needs a dedicated direct CLI Run with verified launch and continuity
evidence. An old counter reading or absent resume flag cannot establish
a fresh process. Overlap with an existing thread claim fails in either
import order.

## Rust and JSON consumers

### CLI diagnostics and command descriptions

Use [`art --json describe`](cli/preflight.md#offline-command-description)
to inspect the installed command, matching result variants, inherited
options and possible side effects. Check its schema version first.
When a command may fetch missing Git objects, the local clone matters.
Publication previews use local objects only. Obtain missing baseline
objects with authorization before retrying.

- Keep stdout for completed checks and earlier watch receipts. Read
  stderr one JSON object per line for warnings and a final failure.
- Keep existing exit code and `kind` handling. Allow `diagnostic_version`,
  `phase`, `code`, `retry`, `outcome` and `steps`. Use the
  [stream contract](cli/diagnostics.md#json-streams-and-failures) to
  distinguish a confirmed failure from uncertain remote state.
- Pass `--minify` only once. Duplicates fail with `argument_conflict`.
  Invalid hook events now fail during argument parsing.
- For changed publications use `publish_scoped` with
  `Some(&report.selection)`. Add `selection: String` to `Report` literals.
  Use `publish_with_progress` for step details. A PR branch tree mismatch
  can return `unit_branch_tree_mismatch` even on a retry with no push.

### Report and record types

[Task field selection](cli/reports.md#select-task-fields) is opt-in.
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
| `ExecutionFact` | Handle `RunRegistration`, `BackfillImport` and `HostedBackfillImport`. |
| `EventPayload::RunEnded` | Supply `tool_gaps`. Use `Vec::new()` for an unscoped historical end. |
| `EventPayload::DesktopUsage` | Supply sorted, distinct `missing_compaction_responses: Vec<PublicAnchor>`. Use an empty vector for no known IDs. |
| `Fact::CodexToolPosition` | Account for `desktop_call: Option<PublicAnchor>`. |
| `outcomes::Fact::CodexChildHistory` | Handle the child thread, inclusive first position, inherited response and usage digests and compaction references. These supply no usage. |
| Claude transcript `Pending` | `forced_tools` counts tools within `forced`. JSON omits the new count. |
| Member `Analysis`, `DoctorReport` | Supply `model_quality`. USD estimates make `DoctorReport` implement `PartialEq` only. |

### Incremental writes

After shelving, abandoning or resuming, refresh a Rust projection with
`TelemetryDb::load_repo_dir` or `rebuild_repo_dir`. Reopening a database
retains its previous snapshot. An incremental batch with a draft owner
fails with `run_is_draft`. If draft admission is missing, reload the
original records and receipts before replaying.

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
published lines. A [merged PR](cli/sync.md#merged-pull-requests) can gain
`commit_rewrites` after a rebase without changing a Run. Earlier PRs
retain direct and short-ID matching. Validators through 0.10.0 reject
the new field.

Adapters accept the [documented source generations](adapters.md#sources).
Published records from retired sources remain readable with missing usage.
See the [execution attribution checks](acceptance-188.md#upgrade-and-privacy)
for examples of mixed-data validation and clean rebuilds.
